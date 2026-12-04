//! Bounded non-blocking structured log sink for `tiler-log`.
//!
//! # Ring policy (approved)
//!
//! Producers format one bounded line, then briefly lock a plain `Mutex` that
//! protects only a preallocated `VecDeque` of [`RING_CAPACITY`] lines. When the
//! ring is full the oldest line is evicted; the cumulative overflow total is
//! tracked and the delta since the last marker advances. The writer emits one
//! `WARN | log | lines-dropped` marker per delta before the next batch, naming
//! the stream component and reporting only `dropped` (the delta). The
//! cumulative total is available separately via [`Logger::dropped_total`], not
//! from the log line. The writer swaps the queue with its preallocated drain
//! batch in O(1), releases the lock, and performs all formatting, file I/O,
//! flush, and rotation outside the lock. No value formatting, file operation,
//! or allocation-heavy work happens while the ring lock is held.
//!
//! The writer blocks on `Condvar::wait` with **no timeout**, so it performs zero
//! wakeups and zero disk writes while idle or during fullscreen gaming.
//! `Condvar::wait` wakes only on a push or shutdown.
//!
//! This design is non-blocking with respect to I/O, but it is not lock-free or
//! wait-free: producers can briefly contend on the ring mutex. Hook callbacks
//! (`WH_KEYBOARD_LL`, `CGEventTap`) must never call [`Logger::log`] or take this
//! mutex; they update atomics only and the owner thread emits a batched summary
//! after the callback returns. The panic lane is separate and lock-free.
//!
//! # One owning logger per stream path
//!
//! Create exactly one owning [`Logger`] per stream path and clone it for
//! producers. Clones share one ring and one writer thread. The 5 MiB rotation
//! relies on in-memory byte accounting, so two independent loggers (or two
//! processes) appending to the same path cannot both honor the hard cap; use
//! distinct streams (`broker`, `daemon`, `settings`) as the hosts do. External
//! rotation of a live stream is likewise unsupported: the writer holds the
//! active descriptor, so rotate through the logger, not a separate tool.
//!
//! # Files and failure behavior
//!
//! The active file rotates at [`FILE_CAP_BYTES`] (5 MiB), at the earliest
//! record boundary: before appending a record that would exceed the cap, the
//! writer flushes and closes the active file, renames it over `<name>.1`
//! (never unlinking the old `.1` first), and opens a fresh active file. The
//! buffer stays open between records; a batch flushes once at its end, plus
//! the necessary flush/close before each rename. Files this logger creates
//! never exceed 5 MiB; for them, one stream retains at most 2 x 5 MiB.
//!
//! Pre-existing files are adopted without being read, copied, truncated, or
//! rewritten. Their length is read once from metadata. An active file already
//! at or over the cap is renamed intact to `<name>.1` before any append; a
//! pre-existing `.1` may be replaced by that rename. Thus an externally
//! planted oversized file can remain oversized in `.1` (it is unowned data),
//! but the logger never appends past the cap and never copies it. If rotation
//! cannot complete, the record is dropped (fail open).
//!
//! Existing non-regular occupants (FIFO, socket, device, directory, or symlink)
//! are refused before opening so a bad path cannot block the writer or guard
//! installation. This is a basic check, not a defense against a concurrent
//! path swap.
//!
//! All path and I/O errors fail open: records are dropped rather than
//! panicking a caller or blocking it on a broken disk. The `dropped` marker and
//! [`Logger::dropped_total`] account only ring overflow; records lost to I/O
//! failure or the 4096-byte omission marker are not counted. The writer retries
//! at batch boundaries, so a directory or file that was missing/unwritable at
//! startup is created and used once it becomes available. Existence is checked
//! once per nonempty batch, never per record. New Unix directories are created
//! with mode `0700` and new log files with mode `0600`.
//!
//! `Logger::open` never returns an error. If the default directory cannot be
//! resolved or the writer thread cannot be spawned, the logger is inert.
//! Level and CLI/environment policy live with the host integration; this crate
//! only exposes the live atomic level switch.

use crate::format::{Component, Event, Field, FieldKey, Level, format_line};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::SystemTime;

/// Number of lines retained in the bounded ring.
pub const RING_CAPACITY: usize = 512;

/// Rotate a stream at 5 MiB; the previous generation is replaced.
pub const FILE_CAP_BYTES: u64 = 5 * 1024 * 1024;

/// Suffix of the one previous stream generation.
const ROTATED_SUFFIX: &str = ".1";

/// One host-managed log stream.
///
/// `Stream` names the file and component, not the platform: Linux hosts use
/// [`Stream::Broker`] (`broker.log`), Windows and macOS hosts use
/// [`Stream::Daemon`] (`daemon.log`), and settings processes use
/// [`Stream::Settings`] (`settings.log`) on every host. Pass an injected
/// directory with [`Logger::open_in`] when the host requires a non-default
/// location.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stream {
    /// Linux broker process stream (`broker.log`).
    Broker,
    /// Windows/macOS daemon process stream (`daemon.log`).
    Daemon,
    /// Settings process stream (`settings.log`).
    Settings,
}

impl Stream {
    /// Every stream in declaration order.
    pub const ALL: &'static [Self] = &[Self::Broker, Self::Daemon, Self::Settings];

    /// Canonical file name for this stream.
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::Broker => "broker.log",
            Self::Daemon => "daemon.log",
            Self::Settings => "settings.log",
        }
    }

    /// Component used by this stream's own records and drop markers.
    pub const fn component(self) -> Component {
        match self {
            Self::Broker => Component::Broker,
            Self::Daemon => Component::Daemon,
            Self::Settings => Component::Settings,
        }
    }

    /// Path of this stream inside an injected log directory.
    pub fn path_in(self, dir: &Path) -> PathBuf {
        dir.join(self.file_name())
    }

    /// Path of this stream inside the host default log directory.
    pub fn default_path(self) -> io::Result<PathBuf> {
        Ok(default_log_dir()?.join(self.file_name()))
    }

    /// The primary host stream for the current platform.
    #[cfg(target_os = "linux")]
    pub const fn host_default() -> Self {
        Self::Broker
    }

    /// The primary host stream for the current platform.
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    pub const fn host_default() -> Self {
        Self::Daemon
    }

    /// The primary host stream for the current platform.
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    pub const fn host_default() -> Self {
        Self::Daemon
    }
}

/// Resolve the standard log directory for the current host.
///
/// - Linux: `${XDG_STATE_HOME:-$HOME/.local/state}/omnitiler/logs`. A relative
///   `XDG_STATE_HOME` is ignored per the XDG base-directory definition.
/// - Windows: `%LOCALAPPDATA%\omnitiler\logs`; missing `LOCALAPPDATA` is
///   `NotFound` (no fallback).
/// - macOS: `~/Library/Logs/OmniTiler`
///
/// Directories are not created here; the writer creates them with owner-only
/// permissions on first use. An unavailable base is reported as `NotFound`, and
/// [`Logger::open`] treats that as an inert logger (fail open).
#[cfg(target_os = "linux")]
pub fn default_log_dir() -> io::Result<PathBuf> {
    if let Some(state_home) = env_path("XDG_STATE_HOME").filter(|path| path.is_absolute()) {
        return Ok(state_home.join("omnitiler").join("logs"));
    }
    let home = env_path("HOME").ok_or_else(log_dir_unavailable)?;
    Ok(home
        .join(".local")
        .join("state")
        .join("omnitiler")
        .join("logs"))
}

/// Resolve the standard log directory for the current host.
#[cfg(target_os = "windows")]
pub fn default_log_dir() -> io::Result<PathBuf> {
    let base = env_path("LOCALAPPDATA").ok_or_else(log_dir_unavailable)?;
    Ok(base.join("omnitiler").join("logs"))
}

/// Resolve the standard log directory for the current host.
#[cfg(target_os = "macos")]
pub fn default_log_dir() -> io::Result<PathBuf> {
    let home = env_path("HOME").ok_or_else(log_dir_unavailable)?;
    Ok(home.join("Library").join("Logs").join("OmniTiler"))
}

/// Resolve the standard log directory for the current host.
#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
pub fn default_log_dir() -> io::Result<PathBuf> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "no default log directory for this platform",
    ))
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn log_dir_unavailable() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "log directory base is unavailable")
}

/// Hot-path structured logger. Cloneable; all clones share one ring and level.
///
/// Create one owning logger per stream path and clone it for producers (see the
/// module's ownership rule). [`LoggerHandle::shutdown`] drains and flushes the
/// queue and joins the writer thread. Dropping the last owner signals shutdown
/// without joining. Logging after shutdown is a no-op.
///
/// # Hot-thread contract
///
/// [`Logger::log`] checks the relaxed atomic level before doing any formatting,
/// allocates only when the record is enabled, and never performs file I/O,
/// `stat`, or blocking disk work. The only shared lock is the bounded in-memory
/// ring. Do not call this from an OS hook callback: hooks must update atomics
/// only, then the owner thread logs a batch off-callback.
pub struct Logger {
    inner: Arc<LoggerInner>,
}

impl Clone for Logger {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

/// Non-cloneable lifecycle handle for one [`Logger`] writer.
///
/// Owns the writer thread's join handle so [`LoggerHandle::shutdown`] has one
/// unambiguous owner. The inner state is shared with [`Logger`] clones; the
/// writer signals shutdown when the last owner of that state drops.
pub struct LoggerHandle {
    inner: Arc<LoggerInner>,
    join: Option<JoinHandle<()>>,
}

impl Logger {
    /// Open the host default directory for `stream`.
    ///
    /// Never fails: an unusable default directory or writer-thread spawn
    /// failure produces an inert logger whose records are dropped.
    pub fn open(stream: Stream) -> (Self, LoggerHandle) {
        Self::open_path(stream, stream.default_path().ok())
    }

    /// Open `stream` inside an injected directory, creating it on first write.
    ///
    /// Never fails: an unusable directory or writer-thread spawn failure
    /// produces an inert logger whose records are dropped.
    pub fn open_in(stream: Stream, dir: &Path) -> (Self, LoggerHandle) {
        Self::open_path(stream, Some(stream.path_in(dir)))
    }

    fn open_path(stream: Stream, path: Option<PathBuf>) -> (Self, LoggerHandle) {
        let (shared, join) = match path {
            Some(path) => start_writer(stream, path),
            None => (None, None),
        };
        let inner = Arc::new(LoggerInner {
            level: AtomicU8::new(Level::DEFAULT.as_u8()),
            stopped: AtomicBool::new(false),
            shared,
        });
        (
            Self {
                inner: Arc::clone(&inner),
            },
            LoggerHandle { inner, join },
        )
    }

    /// Emit one structured record if `level` is enabled.
    ///
    /// The level gate runs before any timestamp/value formatting, so disabled
    /// `Display` values are never rendered. Fields must be privacy-filtered by
    /// the caller per [`Field`]'s trust boundary. Never call from a panic hook
    /// or an OS input-hook callback.
    pub fn log(&self, level: Level, component: Component, event: Event, fields: &[Field<'_>]) {
        if !level.is_enabled(self.level()) {
            return;
        }
        if self.inner.stopped.load(Ordering::Relaxed) {
            return;
        }
        let Some(shared) = self.inner.shared.as_ref() else {
            return;
        };

        let line = format_line(level, component, event, fields, SystemTime::now());
        let evicted = {
            let mut state = lock(&shared.state);
            if state.shutdown {
                return;
            }
            let evicted = if state.queue.len() >= RING_CAPACITY {
                state.queue.pop_front()
            } else {
                None
            };
            if evicted.is_some() {
                state.dropped_total = state.dropped_total.saturating_add(1);
                state.dropped_since_marker = state.dropped_since_marker.saturating_add(1);
            }
            state.queue.push_back(line);
            evicted
        };
        // Free an evicted line outside the ring lock.
        drop(evicted);
        shared.ready.notify_one();
    }

    /// Current live filtering threshold.
    pub fn level(&self) -> Level {
        current_level(&self.inner)
    }

    /// Change the live filtering threshold without restarting or reconfiguring
    /// the formatter. Stores a relaxed atomic, as specified.
    pub fn set_level(&self, level: Level) {
        self.inner.level.store(level.as_u8(), Ordering::Relaxed);
    }

    /// Cumulative ring-overflow evictions since this logger was opened.
    ///
    /// Query-only and not on the logging hot path. I/O failures and line-cap
    /// omissions are not counted; the on-disk `lines-dropped` marker carries
    /// only the per-marker delta.
    pub fn dropped_total(&self) -> u64 {
        let Some(shared) = self.inner.shared.as_ref() else {
            return 0;
        };
        lock(&shared.state).dropped_total
    }
}

impl LoggerHandle {
    /// Current live filtering threshold.
    pub fn level(&self) -> Level {
        current_level(&self.inner)
    }

    /// Change the live filtering threshold without restarting. Stores a relaxed
    /// atomic, as specified; the next record observes it.
    pub fn set_level(&self, level: Level) {
        self.inner.level.store(level.as_u8(), Ordering::Relaxed);
    }

    /// Request shutdown, drain queued records, flush, and join the writer.
    ///
    /// The handle owns the only join handle. After this call the logger clones
    /// are inert. A writer that never spawned returns immediately.
    pub fn shutdown(self) {
        let Self { inner, join } = self;
        inner.request_shutdown();
        if let Some(join) = join
            && join.thread().id() != std::thread::current().id()
        {
            let _ = join.join();
        }
    }
}

struct LoggerInner {
    level: AtomicU8,
    stopped: AtomicBool,
    shared: Option<Arc<WriterShared>>,
}

impl LoggerInner {
    fn request_shutdown(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        if let Some(shared) = self.shared.as_ref() {
            {
                let mut state = lock(&shared.state);
                state.shutdown = true;
            }
            shared.ready.notify_one();
        }
    }
}

impl Drop for LoggerInner {
    fn drop(&mut self) {
        // The last Logger/LoggerHandle owner signals the writer. The writer
        // thread owns only WriterShared, so this cannot race itself into a
        // missed wakeup.
        self.request_shutdown();
    }
}

fn current_level(inner: &LoggerInner) -> Level {
    Level::from_u8(inner.level.load(Ordering::Relaxed)).unwrap_or(Level::DEFAULT)
}

fn start_writer(
    stream: Stream,
    path: PathBuf,
) -> (Option<Arc<WriterShared>>, Option<JoinHandle<()>>) {
    let shared = Arc::new(WriterShared::new());
    let writer_shared = Arc::clone(&shared);
    let component = stream.component();
    match std::thread::Builder::new()
        .name("omnitiler-log".to_owned())
        .spawn(move || writer_loop(writer_shared, path, component))
    {
        Ok(join) => (Some(shared), Some(join)),
        Err(_) => (None, None),
    }
}

struct WriterShared {
    state: Mutex<RingState>,
    ready: Condvar,
    #[cfg(test)]
    test_gate: TestGate,
}

impl WriterShared {
    fn new() -> Self {
        Self {
            state: Mutex::new(RingState::new()),
            ready: Condvar::new(),
            #[cfg(test)]
            test_gate: TestGate::default(),
        }
    }
}

struct RingState {
    queue: VecDeque<String>,
    shutdown: bool,
    dropped_total: u64,
    dropped_since_marker: u64,
}

impl RingState {
    fn new() -> Self {
        Self {
            // Preallocated for the full ring: pushes never allocate while the
            // lock is held. The writer swaps in an equally preallocated empty
            // queue at each batch boundary.
            queue: VecDeque::with_capacity(RING_CAPACITY),
            shutdown: false,
            dropped_total: 0,
            dropped_since_marker: 0,
        }
    }
}

fn writer_loop(shared: Arc<WriterShared>, path: PathBuf, component: Component) {
    crate::panic_hook::set_current_thread_role(crate::panic_hook::PanicRole::Logger);

    let mut writer = FileWriter::new(path, component);
    let mut batch = VecDeque::with_capacity(RING_CAPACITY);

    loop {
        let (shutdown, dropped) = {
            let mut state = lock(&shared.state);
            while state.queue.is_empty() && !state.shutdown {
                state = shared
                    .ready
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }

            #[cfg(test)]
            if shared.test_gate.should_stall() {
                // Deterministic test hook: release the ring lock before
                // parking so producers can fill the ring while the writer is
                // stalled. Production never compiles this branch.
                drop(state);
                shared.test_gate.wait();
                continue;
            }

            // O(1) swap with the preallocated drain batch. The writer now owns
            // every queued line and all file work below runs without the lock.
            std::mem::swap(&mut state.queue, &mut batch);
            (
                state.shutdown,
                std::mem::take(&mut state.dropped_since_marker),
            )
        };

        if batch.is_empty() && dropped == 0 {
            if shutdown {
                // A prior failed write may have preserved an overflow marker
                // with no later batch to carry it; retry once at shutdown.
                writer.write_batch(&batch, 0);
                break;
            }
            continue;
        }

        writer.write_batch(&batch, dropped);
        batch.clear();
        if shutdown {
            break;
        }
    }
}

struct FileWriter {
    path: PathBuf,
    component: Component,
    file: Option<BufWriter<File>>,
    bytes: u64,
    pending_dropped: u64,
}

impl FileWriter {
    fn new(path: PathBuf, component: Component) -> Self {
        Self {
            path,
            component,
            file: None,
            bytes: 0,
            pending_dropped: 0,
        }
    }

    /// Write one batch, rotating before any record that would cross the cap.
    /// Any I/O failure fails open; a pending overflow marker is preserved for
    /// the next writable batch.
    fn write_batch(&mut self, batch: &VecDeque<String>, dropped: u64) {
        self.pending_dropped = self.pending_dropped.saturating_add(dropped);
        if batch.is_empty() && self.pending_dropped == 0 {
            return;
        }

        // One existence/create check per nonempty batch, never per record.
        if self.refresh().is_err() {
            return;
        }

        if self.pending_dropped > 0 {
            let marker = lines_dropped_line(self.pending_dropped, self.component);
            if self.append_record(&marker).is_err() {
                self.abandon();
                return;
            }
        }

        for line in batch {
            if self.append_record(line).is_err() {
                self.abandon();
                return;
            }
        }

        // Exactly one flush at the batch end. Rotations above may add the
        // necessary flush/close before their rename.
        let flushed = match self.file.as_mut() {
            Some(file) => file.flush(),
            None => Ok(()),
        };
        match flushed {
            Ok(()) => {
                self.pending_dropped = 0;
            }
            Err(_) => self.abandon(),
        }
    }

    /// Append one complete record, rotating first if it would cross the cap.
    fn append_record(&mut self, record: &str) -> io::Result<()> {
        let len = record.len() as u64;
        if len > FILE_CAP_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "log record exceeds the file cap",
            ));
        }
        if self.bytes.saturating_add(len) > FILE_CAP_BYTES {
            self.rotate()?;
            // A fresh active file is normally empty; refuse to exceed the cap
            // if a concurrent creator planted an oversized file.
            if self.bytes.saturating_add(len) > FILE_CAP_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "fresh log file exceeds the cap",
                ));
            }
        }
        let Some(file) = self.file.as_mut() else {
            return Err(io::Error::other("log file is not open"));
        };
        file.write_all(record.as_bytes())?;
        self.bytes = self.bytes.saturating_add(len);
        Ok(())
    }

    fn refresh(&mut self) -> io::Result<()> {
        if self.file.is_some() {
            // `symlink_metadata` refuses a symlink; `is_file` refuses FIFOs,
            // sockets, devices, and directories.
            let present = std::fs::symlink_metadata(&self.path)
                .map(|metadata| metadata.is_file())
                .unwrap_or(false);
            if present {
                return Ok(());
            }
            self.abandon();
        }

        if let Some(parent) = self.path.parent() {
            private_dir(parent)?;
        }
        let file = private_append(&self.path)?;
        let bytes = file.metadata()?.len();
        self.file = Some(BufWriter::new(file));
        self.bytes = bytes;
        Ok(())
    }

    /// Flush, close, replace `<name>.1` by rename (never unlink first), and
    /// open a fresh active file. The previous contents are not read, copied,
    /// truncated, or appended to.
    fn rotate(&mut self) -> io::Result<()> {
        if let Some(mut file) = self.file.take() {
            let flushed = file.flush();
            drop(file);
            self.bytes = 0;
            flushed?;
        }

        std::fs::rename(&self.path, rotated_path(&self.path))?;
        self.bytes = 0;
        let file = private_append(&self.path)?;
        let bytes = file.metadata()?.len();
        self.file = Some(BufWriter::new(file));
        self.bytes = bytes;
        Ok(())
    }

    fn abandon(&mut self) {
        self.file = None;
        self.bytes = 0;
    }
}

fn rotated_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(ROTATED_SUFFIX);
    PathBuf::from(name)
}

fn lines_dropped_line(dropped: u64, component: Component) -> String {
    let fields = [
        Field::text(FieldKey::Component, component.as_str()),
        Field::display(FieldKey::Dropped, &dropped),
    ];
    format_line(
        Level::Warn,
        Component::Log,
        Event::LinesDropped,
        &fields,
        SystemTime::now(),
    )
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Create a private directory tree.
///
/// Recursive on every platform; on Unix every directory this call creates gets
/// mode `0700`. Existing directories are left untouched. An empty path is a
/// no-op (a relative stream file in the current directory).
#[cfg(unix)]
pub(crate) fn private_dir(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;

    if path.as_os_str().is_empty() {
        return Ok(());
    }
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true).mode(0o700);
    builder.create(path)
}

/// Create a private directory tree (non-Unix).
#[cfg(not(unix))]
pub(crate) fn private_dir(path: &std::path::Path) -> std::io::Result<()> {
    if path.as_os_str().is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(path)
}

/// Open an append-only regular log file, creating it private on Unix (`0600`).
///
/// An existing non-regular occupant (FIFO, socket, device, directory) or
/// symlink is refused before opening, so callers cannot block indefinitely on
/// a planted path. This is a basic check, not a defense against a concurrent
/// path swap. Existing regular files are opened as-is; only creation applies
/// the mode. Used by the main stream writer and by the lock-free panic lane.
pub(crate) fn private_append(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if !metadata.is_file() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "log path is not a regular file",
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

#[cfg(test)]
#[derive(Default)]
struct TestGate {
    state: Mutex<TestGateState>,
    wake: Condvar,
}

#[cfg(test)]
#[derive(Default)]
struct TestGateState {
    enabled: bool,
    released: bool,
    entered: bool,
}

#[cfg(test)]
impl TestGate {
    fn enable(&self) {
        let mut state = lock(&self.state);
        state.enabled = true;
        state.released = false;
        state.entered = false;
    }

    fn should_stall(&self) -> bool {
        let state = lock(&self.state);
        state.enabled && !state.released
    }

    fn wait(&self) {
        let mut state = lock(&self.state);
        if !state.enabled || state.released {
            return;
        }
        if !state.entered {
            state.entered = true;
            self.wake.notify_all();
        }
        while state.enabled && !state.released {
            state = self
                .wake
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    fn wait_entered(&self) {
        let mut state = lock(&self.state);
        while !state.entered {
            state = self
                .wake
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    fn release(&self) {
        let mut state = lock(&self.state);
        state.released = true;
        self.wake.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fmt;
    use std::sync::atomic::{AtomicU64, AtomicUsize};

    struct TestDir {
        path: PathBuf,
    }

    impl TestDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let unique = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "omnitiler-tiler-log-{}-{unique}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self { path }
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn read(path: &Path) -> String {
        std::fs::read_to_string(path).unwrap_or_default()
    }

    fn writer_shared(logger: &Logger) -> &WriterShared {
        logger.inner.shared.as_ref().expect("writer thread")
    }

    fn batch_of(line: &str, count: usize) -> VecDeque<String> {
        (0..count).map(|_| line.to_owned()).collect()
    }

    fn padded_line(len: usize) -> String {
        assert!((2..=4096).contains(&len));
        let mut line = "p".repeat(len - 1);
        line.push('\n');
        line
    }

    #[test]
    fn drains_and_flushes_on_shutdown() {
        let dir = TestDir::new();
        let (logger, handle) = Logger::open_in(Stream::Daemon, &dir.path);
        assert_eq!(logger.level(), Level::Info);
        let fields = [Field::text(FieldKey::Mode, "host-owned")];
        for _ in 0..3 {
            logger.log(
                Level::Info,
                Component::Daemon,
                Event::SessionStarted,
                &fields,
            );
        }
        handle.shutdown();

        let text = read(&dir.path.join("daemon.log"));
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3);
        for line in lines {
            assert!(line.contains(" | INFO  | daemon | session-started | mode=host-owned"));
        }
    }

    struct CountingDisplay(Arc<AtomicUsize>);

    impl fmt::Display for CountingDisplay {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            self.0.fetch_add(1, Ordering::SeqCst);
            formatter.write_str("counted")
        }
    }

    #[test]
    fn level_gate_is_live_and_disabled_values_are_not_formatted() {
        let dir = TestDir::new();
        let (logger, handle) = Logger::open_in(Stream::Daemon, &dir.path);
        let counter = Arc::new(AtomicUsize::new(0));
        let value = CountingDisplay(Arc::clone(&counter));
        let fields = [Field::display(FieldKey::Count, &value)];

        logger.log(
            Level::Debug,
            Component::Daemon,
            Event::SettingsReloaded,
            &fields,
        );
        assert_eq!(counter.load(Ordering::SeqCst), 0);

        handle.set_level(Level::Debug);
        assert_eq!(handle.level(), Level::Debug);
        logger.log(
            Level::Debug,
            Component::Daemon,
            Event::SettingsReloaded,
            &fields,
        );
        assert_eq!(counter.load(Ordering::SeqCst), 1);

        handle.set_level(Level::Info);
        logger.log(
            Level::Debug,
            Component::Daemon,
            Event::SettingsReloaded,
            &fields,
        );
        assert_eq!(counter.load(Ordering::SeqCst), 1);

        logger.log(
            Level::Info,
            Component::Daemon,
            Event::SessionStarted,
            &fields,
        );
        assert_eq!(counter.load(Ordering::SeqCst), 2);
        handle.shutdown();

        let text = read(&dir.path.join("daemon.log"));
        assert_eq!(text.lines().count(), 2);
        assert!(text.contains(" | DEBUG | daemon | settings-reloaded | count=counted"));
        assert!(text.contains(" | INFO  | daemon | session-started | count=counted"));
    }

    #[test]
    fn stalled_writer_drop_oldest_and_one_marker_per_delta() {
        let dir = TestDir::new();
        let (logger, handle) = Logger::open_in(Stream::Daemon, &dir.path);
        let gate = &writer_shared(&logger).test_gate;
        gate.enable();

        logger.log(
            Level::Info,
            Component::Daemon,
            Event::SessionStarted,
            &[Field::display(FieldKey::Count, &0_u64)],
        );
        // The writer parks before swapping, so the queue is observed exactly.
        gate.wait_entered();
        // 515 emitted in total (counts 0..=514): the ring holds the newest 512,
        // so counts 3..=514 survive and 0..=2 are evicted oldest-first.
        for sequence in 1..=(RING_CAPACITY as u64 + 2) {
            logger.log(
                Level::Info,
                Component::Daemon,
                Event::SessionStarted,
                &[Field::display(FieldKey::Count, &sequence)],
            );
        }
        gate.release();
        handle.shutdown();

        let text = read(&dir.path.join("daemon.log"));
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), RING_CAPACITY + 1);
        assert_eq!(logger.dropped_total(), 3);
        assert!(
            lines[0].ends_with(" | WARN  | log | lines-dropped | component=daemon dropped=3"),
            "marker is not schema-exact: {}",
            lines[0]
        );
        assert!(!lines[0].contains("dropped_total"));
        for (index, line) in lines[1..].iter().enumerate() {
            let sequence = index as u64 + 3;
            assert!(
                line.ends_with(&format!(
                    " | INFO  | daemon | session-started | count={sequence}"
                )),
                "retained line out of sequence: {line}"
            );
        }
        assert!(lines[1].ends_with("count=3"));
        assert!(lines[RING_CAPACITY].ends_with("count=514"));
    }

    #[test]
    fn oversized_line_is_replaced_with_bounded_marker() {
        let dir = TestDir::new();
        let (logger, handle) = Logger::open_in(Stream::Daemon, &dir.path);
        let long = "x".repeat(10_000);
        let fields = [Field::text(FieldKey::App, &long)];
        logger.log(
            Level::Info,
            Component::Daemon,
            Event::SessionStarted,
            &fields,
        );
        handle.shutdown();

        let text = read(&dir.path.join("daemon.log"));
        assert!(text.len() <= 4096);
        let line = text.lines().next().unwrap();
        assert!(line.contains(" | WARN  | log | line-omitted | bytes="));
        assert!(line.contains(" cap=4096"));
        let reported = line
            .split("bytes=")
            .nth(1)
            .unwrap()
            .split(' ')
            .next()
            .unwrap()
            .parse::<usize>()
            .unwrap();
        assert!(reported > 4096);
        assert!(line.is_ascii());
    }

    #[test]
    fn blocked_path_fails_open() {
        let dir = TestDir::new();
        let blocked = dir.path.join("blocked");
        std::fs::write(&blocked, b"not a directory").unwrap();
        let (logger, handle) = Logger::open_in(Stream::Daemon, &blocked);
        let fields = [Field::text(FieldKey::Mode, "host-owned")];
        logger.log(
            Level::Info,
            Component::Daemon,
            Event::SessionStarted,
            &fields,
        );
        handle.shutdown();
        assert!(!blocked.join("daemon.log").exists());
    }

    #[test]
    fn file_writer_rotates_at_record_boundaries_and_replaces_generation() {
        let dir = TestDir::new();
        let path = dir.path.join("daemon.log");
        let mut writer = FileWriter::new(path.clone(), Component::Daemon);
        let line = padded_line(4_000);
        let batch = batch_of(&line, RING_CAPACITY);
        let batch_bytes = (RING_CAPACITY * 4_000) as u64;

        // Two batches fit; the third fills the active file to the last record
        // that still fits, then rotates mid-batch.
        for _ in 0..3 {
            writer.write_batch(&batch, 0);
        }
        let records_fit = ((FILE_CAP_BYTES - batch_bytes * 2) / 4_000) as usize;
        let rotated_len = batch_bytes * 2 + records_fit as u64 * 4_000;
        let active_len = (RING_CAPACITY - records_fit) as u64 * 4_000;
        let rotated = rotated_path(&path);
        assert_eq!(std::fs::metadata(&rotated).unwrap().len(), rotated_len);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), active_len);
        assert!(rotated_len > batch_bytes * 2);
        assert!(rotated_len <= FILE_CAP_BYTES);
        assert!(active_len <= FILE_CAP_BYTES);

        // Three more batches force another rotation. The previous generation
        // must be replaced by rename, not appended to: total written exceeds
        // the two-file budget while each generation stays under the cap.
        for _ in 0..3 {
            writer.write_batch(&batch, 0);
        }
        drop(writer);
        assert!(std::fs::metadata(&rotated).unwrap().len() <= FILE_CAP_BYTES);
        assert!(std::fs::metadata(&path).unwrap().len() <= FILE_CAP_BYTES);
        assert!(
            std::fs::metadata(&rotated).unwrap().len() + std::fs::metadata(&path).unwrap().len()
                <= 2 * FILE_CAP_BYTES
        );
        assert!(!rotated_path(&rotated).exists());
    }

    #[test]
    fn oversized_preexisting_active_file_is_rotated_intact() {
        let dir = TestDir::new();
        let path = dir.path.join("daemon.log");
        let oversized = FILE_CAP_BYTES + 100;
        std::fs::write(&path, vec![b'x'; oversized as usize]).unwrap();
        let mut writer = FileWriter::new(path.clone(), Component::Daemon);
        let line = padded_line(100);
        let batch = batch_of(&line, 1);
        writer.write_batch(&batch, 0);
        drop(writer);

        // The unowned oversized file is renamed intact, never truncated or
        // copied; the fresh active file obeys the cap.
        assert_eq!(
            std::fs::metadata(rotated_path(&path)).unwrap().len(),
            oversized
        );
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 100);
        assert_eq!(read(&path), line);
    }

    #[test]
    fn file_writer_recovers_missing_paths_and_pending_marker() {
        let dir = TestDir::new();
        let blocked = dir.path.join("blocked");
        std::fs::write(&blocked, b"not a directory").unwrap();
        let path = blocked.join("daemon.log");
        let mut writer = FileWriter::new(path.clone(), Component::Daemon);
        let line = padded_line(100);
        let batch = batch_of(&line, 1);

        // Unwritable parent: fail open, remember the overflow delta.
        writer.write_batch(&batch, 2);
        assert!(!path.exists());

        // Recovery: create the path and emit the pending marker before the batch.
        std::fs::remove_file(&blocked).unwrap();
        writer.write_batch(&batch, 0);
        let recovered = read(&path);
        let lines: Vec<&str> = recovered.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(
            lines[0].ends_with(" | WARN  | log | lines-dropped | component=daemon dropped=2"),
            "marker is not schema-exact: {}",
            lines[0]
        );
        assert!(!lines[0].contains("dropped_total"));
        assert_eq!(lines[1], line.trim_end());

        // Deleting the active file after it was opened is detected at the next
        // batch boundary without a per-record stat.
        #[cfg(unix)]
        {
            std::fs::remove_file(&path).unwrap();
            writer.write_batch(&batch, 0);
            assert_eq!(read(&path), line);
        }

        // A missing directory is recreated on the next batch.
        writer.abandon();
        std::fs::remove_dir_all(&blocked).unwrap();
        writer.write_batch(&batch, 0);
        assert_eq!(read(&path), line);
    }

    #[test]
    fn stream_names_components_and_paths_are_stable() {
        assert_eq!(Stream::Broker.file_name(), "broker.log");
        assert_eq!(Stream::Daemon.file_name(), "daemon.log");
        assert_eq!(Stream::Settings.file_name(), "settings.log");
        assert_eq!(Stream::Broker.component(), Component::Broker);
        assert_eq!(Stream::Daemon.component(), Component::Daemon);
        assert_eq!(Stream::Settings.component(), Component::Settings);
        let dir = Path::new("state");
        assert_eq!(Stream::Settings.path_in(dir), dir.join("settings.log"));
        #[cfg(target_os = "linux")]
        assert_eq!(Stream::host_default(), Stream::Broker);
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        assert_eq!(Stream::host_default(), Stream::Daemon);
    }

    #[cfg(unix)]
    #[test]
    fn private_append_refuses_symlinks_and_non_regular_files() {
        use std::os::unix::fs::symlink;

        let dir = TestDir::new();
        let target = dir.path.join("target.log");
        std::fs::write(&target, b"data").unwrap();
        let link = dir.path.join("linked.log");
        symlink(&target, &link).unwrap();
        assert!(private_append(&link).is_err());

        // A UNIX socket exercises the same non-regular branch as a FIFO.
        let socket = dir.path.join("socket.log");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        assert!(private_append(&socket).is_err());
        drop(listener);
    }

    #[cfg(unix)]
    #[test]
    fn file_writer_fails_open_on_non_regular_active_path() {
        use std::os::unix::fs::FileTypeExt;

        let dir = TestDir::new();
        let socket = dir.path.join("daemon.log");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let mut writer = FileWriter::new(socket.clone(), Component::Daemon);
        let batch = batch_of(&padded_line(100), 1);
        writer.write_batch(&batch, 0);
        assert!(std::fs::metadata(&socket).unwrap().file_type().is_socket());
        drop(listener);
    }

    #[cfg(unix)]
    #[test]
    fn unix_created_directories_and_files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TestDir::new();
        let nested = dir.path.join("private").join("logs");
        private_dir(&nested).unwrap();
        assert_eq!(
            std::fs::metadata(&nested).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let probe = nested.join("probe.log");
        drop(private_append(&probe).unwrap());
        assert_eq!(
            std::fs::metadata(&probe).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let base = dir.path.join("logger-logs");
        let (logger, handle) = Logger::open_in(Stream::Settings, &base);
        logger.log(
            Level::Info,
            Component::Settings,
            Event::SettingsReloaded,
            &[],
        );
        handle.shutdown();
        assert_eq!(
            std::fs::metadata(&base).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(base.join("settings.log"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}
