//! Direct safe-Rust access to the effective `kwinrc` KConfig cascade.
//!
//! Replaces the former `kreadconfig6` subprocess reads: the tray now parses
//! the files itself and watches the user file's directory with inotify, so
//! idle tray processes neither spawn helpers nor wake on a timer. The
//! parser is deliberately small — sections, `key=value` entries, comments,
//! and the typed getters the tray needs — rather than a full KConfig clone.
//!
//! Effective reads preserve the former `--include-globals` cascade:
//! user `kwinrc`, user `kdeglobals`, then each `$XDG_CONFIG_DIRS`
//! directory's `kwinrc`, then each directory's `kdeglobals`, with KConfig
//! `[$i]`/`[$d]` marker precedence across the whole chain. Only the
//! user `kwinrc` parent directory is watched (the baseline mtime poll
//! likewise noticed only that file), so a change confined to a global
//! file is picked up on the next user-file event or restart.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

/// `[Windows]` group holding the electric-border settings KWin conflicts
/// with. Other owner: `kwin/native-effect/unifiedsettings_module.cpp`.
pub const WINDOW_CONFLICT_GROUP: &str = "Windows";

const ELECTRIC_BORDER_TILING_KEY: &str = "ElectricBorderTiling";
const ELECTRIC_BORDER_MAXIMIZE_KEY: &str = "ElectricBorderMaximize";
const ELECTRIC_BORDERS_KEY: &str = "ElectricBorders";

/// User `kwinrc` path: `$XDG_CONFIG_HOME/kwinrc`, else
/// `$HOME/.config/kwinrc`. An empty `XDG_CONFIG_HOME` counts as unset.
pub fn user_kwinrc_path() -> PathBuf {
    user_kwinrc_path_for(
        std::env::var("XDG_CONFIG_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
    )
}

pub fn user_kwinrc_path_for(xdg_config_home: Option<&str>, home: Option<&str>) -> PathBuf {
    config_home_dir_for(xdg_config_home, home).join("kwinrc")
}

fn config_home_dir_for(xdg_config_home: Option<&str>, home: Option<&str>) -> PathBuf {
    if let Some(dir) = xdg_config_home.filter(|dir| !dir.is_empty()) {
        return PathBuf::from(dir);
    }
    PathBuf::from(home.unwrap_or_default()).join(".config")
}

/// The effective `kwinrc` cascade, highest priority first: user
/// `kwinrc`, user `kdeglobals`, each global directory's `kwinrc`, then
/// each global directory's `kdeglobals` — the order the former
/// `kreadconfig6 --include-globals` reads resolved. Global directories
/// come from `$XDG_CONFIG_DIRS` (`/etc/xdg` when unset or empty; empty
/// and relative entries are ignored, per the XDG basedir spec).
pub fn kwinrc_cascade_paths() -> Vec<PathBuf> {
    kwinrc_cascade_paths_for(
        std::env::var("XDG_CONFIG_HOME").ok().as_deref(),
        std::env::var("HOME").ok().as_deref(),
        std::env::var("XDG_CONFIG_DIRS").ok().as_deref(),
    )
}

pub fn kwinrc_cascade_paths_for(
    xdg_config_home: Option<&str>,
    home: Option<&str>,
    xdg_config_dirs: Option<&str>,
) -> Vec<PathBuf> {
    let config_home = config_home_dir_for(xdg_config_home, home);
    let global_dirs = global_config_dirs(xdg_config_dirs);
    let mut paths = vec![config_home.join("kwinrc"), config_home.join("kdeglobals")];
    for dir in &global_dirs {
        paths.push(dir.join("kwinrc"));
    }
    for dir in &global_dirs {
        paths.push(dir.join("kdeglobals"));
    }
    paths
}

fn global_config_dirs(xdg_config_dirs: Option<&str>) -> Vec<PathBuf> {
    match xdg_config_dirs.filter(|dirs| !dirs.is_empty()) {
        None => vec![PathBuf::from("/etc/xdg")],
        Some(dirs) => dirs
            .split(':')
            .filter(|dir| !dir.is_empty() && Path::new(dir).is_absolute())
            .map(PathBuf::from)
            .collect(),
    }
}

/// Parsed `kwinrc`: group name → key → value. Later entries override
/// earlier ones, matching KConfig's read semantics.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KwinrcConfig {
    groups: HashMap<String, HashMap<String, String>>,
}

impl KwinrcConfig {
    /// Parse `kwinrc` text as a single-file cascade. Blank lines and
    /// `#`/`;` comments are skipped, unknown or malformed lines are
    /// ignored, and entries before any section header belong to no group.
    /// Inline `#`/`;` inside a value is kept, as KConfig does not strip
    /// it. `[$i]`/`[$d]` markers apply within the file exactly as across
    /// files.
    pub fn parse(text: &str) -> Self {
        config_from_cascade([parse_entries(text)])
    }

    /// Read and parse `path`. A missing file parses as empty (every lookup
    /// then yields its default, as `kreadconfig6 --default` did); other I/O
    /// errors return `None` so callers keep their previous state.
    /// Non-UTF-8 bytes are decoded lossily, like KConfig's text codec.
    pub fn read(path: &Path) -> Option<Self> {
        match std::fs::read(path) {
            Ok(bytes) => Some(Self::parse(&String::from_utf8_lossy(&bytes))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Some(Self::default()),
            Err(_) => None,
        }
    }

    /// Read a priority-ordered cascade (`paths[0]` highest priority, as
    /// from [`kwinrc_cascade_paths`]) into one effective config. Missing
    /// files are skipped; an existing but unreadable file fails the whole
    /// read (`None`). Marker precedence follows KConfig across the chain:
    /// files apply lowest-priority first, a `[$i]` entry locks its key
    /// against every later (higher-priority) entry including `[$d]`, and
    /// `[$d]` deletes lower-priority values so the key reads as absent.
    pub fn read_cascaded(paths: &[PathBuf]) -> Option<Self> {
        let mut files = Vec::with_capacity(paths.len());
        for path in paths.iter().rev() {
            match std::fs::read(path) {
                Ok(bytes) => files.push(parse_entries(&String::from_utf8_lossy(&bytes))),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    files.push(Vec::new());
                }
                Err(_) => return None,
            }
        }
        Some(config_from_cascade(files))
    }

    pub fn get(&self, group: &str, key: &str) -> Option<&str> {
        self.groups.get(group)?.get(key).map(String::as_str)
    }

    /// Bool read with the former `kreadconfig6 --type bool` semantics: a
    /// present value is false only for `false`/`0`/`no`/`off`
    /// (case-insensitive) and true for everything else, recognized or
    /// not; a missing key yields `default`.
    pub fn get_bool(&self, group: &str, key: &str, default: bool) -> bool {
        self.get(group, key).map(parse_bool).unwrap_or(default)
    }

    /// KConfig int read: a missing or unparseable value yields `default`.
    pub fn get_int(&self, group: &str, key: &str, default: i64) -> i64 {
        self.get(group, key)
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(default)
    }

    /// Effective `[Windows]` conflict against the KWin defaults
    /// (electric tiling/maximize on, borders 0): any of the three settings
    /// deviating in the conflicting direction is a conflict. Mirrors the
    /// former `kreadconfig6` reads exactly: bools use exit-code semantics
    /// (see [`get_bool`](Self::get_bool)), borders parse the printed
    /// value and an unparseable present value makes the whole read
    /// unavailable (`None`); a missing borders key counts as 0.
    pub fn window_conflicts(&self) -> Option<bool> {
        let borders = match self.get(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDERS_KEY) {
            None => 0,
            Some(value) => value.trim().parse().ok()?,
        };
        Some(
            self.get_bool(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDER_TILING_KEY, true)
                || self.get_bool(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDER_MAXIMIZE_KEY, true)
                || borders != 0,
        )
    }
}

/// Effective `[Windows]` conflict over a cascaded file list (see
/// [`KwinrcConfig::read_cascaded`]): `Some` when the cascade read
/// succeeded, `None` when it did not.
pub fn read_window_conflicts_cascaded(paths: &[PathBuf]) -> Option<bool> {
    KwinrcConfig::read_cascaded(paths).and_then(|config| config.window_conflicts())
}

/// KConfig entry suffix marker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryMarker {
    Plain,
    /// `[$i]` — immutable: locks the key against all later entries.
    Immutable,
    /// `[$d]` — delete: removes lower-priority values for the key.
    Delete,
    /// `[$e]` — encoded value; read like a plain entry here.
    Encoded,
}

struct RawEntry {
    group: String,
    key: String,
    marker: EntryMarker,
    value: String,
}

fn parse_entries(text: &str) -> Vec<RawEntry> {
    let mut entries = Vec::new();
    let mut group: Option<String> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if trimmed.starts_with('[') {
            // A malformed header ends the current group so following
            // keys are never misattributed to the previous section.
            group = parse_group_header(trimmed);
            continue;
        }
        let Some(group) = group.as_deref() else {
            continue;
        };
        match trimmed.find('=') {
            Some(equal) => {
                let (key, marker) = parse_key_marker(trimmed[..equal].trim());
                if key.is_empty() {
                    continue;
                }
                entries.push(RawEntry {
                    group: group.to_owned(),
                    key: key.to_owned(),
                    marker,
                    value: unescape_value(trimmed[equal + 1..].trim()),
                });
            }
            None => {
                // KConfig also writes deletions without a value part:
                // a bare `key[$d]` line.
                let (key, marker) = parse_key_marker(trimmed);
                if marker == EntryMarker::Delete && !key.is_empty() {
                    entries.push(RawEntry {
                        group: group.to_owned(),
                        key: key.to_owned(),
                        marker,
                        value: String::new(),
                    });
                }
            }
        }
    }
    entries
}

/// Effective value of one cascaded key.
#[derive(Default)]
struct EffectiveEntry {
    value: Option<String>,
    immutable: bool,
}

/// Merge entry files given lowest-priority first (see
/// [`KwinrcConfig::read_cascaded`]).
fn config_from_cascade(files: impl IntoIterator<Item = Vec<RawEntry>>) -> KwinrcConfig {
    let mut effective: HashMap<(String, String), EffectiveEntry> = HashMap::new();
    for entries in files {
        for entry in &entries {
            let slot = effective
                .entry((entry.group.clone(), entry.key.clone()))
                .or_default();
            if slot.immutable {
                continue;
            }
            match entry.marker {
                EntryMarker::Delete => slot.value = None,
                EntryMarker::Immutable => {
                    slot.value = Some(entry.value.clone());
                    slot.immutable = true;
                }
                EntryMarker::Plain | EntryMarker::Encoded => {
                    slot.value = Some(entry.value.clone());
                }
            }
        }
    }
    let mut config = KwinrcConfig::default();
    for ((group, key), entry) in effective {
        if let Some(value) = entry.value {
            config.groups.entry(group).or_default().insert(key, value);
        }
    }
    config
}

/// Section header → group name. Consecutive bracketed segments
/// (`[Colors][View]`) join with `\u{1}` so subgroups never merge into
/// their parent group.
fn parse_group_header(line: &str) -> Option<String> {
    let mut rest = line;
    let mut segments = Vec::new();
    while let Some(after_open) = rest.strip_prefix('[') {
        let close = after_open.find(']')?;
        segments.push(after_open[..close].trim());
        rest = after_open[close + 1..].trim_start();
    }
    if segments.is_empty() {
        None
    } else {
        Some(segments.join("\u{1}"))
    }
}

/// Split a trailing KConfig suffix marker (`key[$i]`, `key[$d]`,
/// `key[$e]`) from its plain key.
fn parse_key_marker(key: &str) -> (&str, EntryMarker) {
    if let Some(stripped) = key.strip_suffix("[$i]") {
        (stripped, EntryMarker::Immutable)
    } else if let Some(stripped) = key.strip_suffix("[$d]") {
        (stripped, EntryMarker::Delete)
    } else if let Some(stripped) = key.strip_suffix("[$e]") {
        (stripped, EntryMarker::Encoded)
    } else {
        (key, EntryMarker::Plain)
    }
}

/// KConfig value unescaping for the sequences its writer emits; an
/// unrecognized escape yields the escaped character itself.
fn unescape_value(value: &str) -> String {
    if !value.contains('\\') {
        return value.to_owned();
    }
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

fn parse_bool(value: &str) -> bool {
    // Mirrors `kreadconfig6 --type bool`: false only for these spellings.
    !matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "false" | "0" | "no" | "off"
    )
}

/// Outcome of one [`KwinrcWatcher::wait_for_change`] call. The
/// watcher guarantees the loss diagnostics implied by `WatchLost`
/// and `WatchLostTerminal` are reported at most once per loss
/// episode: a later `Terminal` for the same episode is silent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KwinrcWaitOutcome {
    /// Relevant change: rescan silently.
    Changed,
    /// Target watch lost for the first time: log once and rescan
    /// once. A replacement may already be re-armed in the same batch.
    WatchLost,
    /// Target watch (or anchor) lost terminally as the first report
    /// of this episode: log once, rescan once, then stop.
    WatchLostTerminal,
    /// Stop silently: terminal loss already reported as `WatchLost`,
    /// or a wait after a terminal outcome.
    Terminal,
    /// Woken for shutdown: stop silently.
    Shutdown,
}

/// Blocking directory watch on the file's parent directory.
///
/// Watching the directory instead of the file itself covers atomic
/// replacement (KConfig saves via temp file + rename, which lands as
/// `MOVED_TO`), first appearance of a previously missing file, and
/// in-place edits. [`KwinrcWatcher::wait_for_change`] blocks in `poll`
/// with no timeout, so an idle watcher never wakes the process. Only
/// this one file's directory is watched: changes confined to global
/// cascade files do not fire it (see the module docs).
///
/// If that directory is deleted or moved, an anchor watch on its
/// parent (the grandparent directory) reports a replacement
/// directory at the same path; a fresh watch is armed on the
/// replacement before the change is reported, and waiting continues
/// with no polling. Losing the anchor itself (deleted, moved, or
/// removed) is terminal even if the target watch is still set —
/// the target inode may have moved with its parent, so that watch
/// no longer proves the path. With no anchor armed, target-watch
/// loss is likewise terminal. See [`KwinrcWaitOutcome`].
#[cfg(target_os = "linux")]
#[derive(Clone)]
pub struct KwinrcWatcher {
    inner: std::sync::Arc<KwinrcWatcherInner>,
    // Current-watch ownership lives in the waiting clone (`wait` takes
    // `&mut self`); other clones only wake. Descriptors are raw inotify
    // watch numbers (`i32`) from the one shared inotify fd.
    target_wd: Option<i32>,
    anchor_wd: Option<i32>,
    stale_target_wd: Option<i32>,
    awaiting_replacement: bool,
    loss_reported: bool,
    stopped: bool,
}

#[cfg(target_os = "linux")]
struct KwinrcWatcherInner {
    inotify_fd: std::os::fd::OwnedFd,
    wake_read: std::os::fd::OwnedFd,
    wake_write: std::os::fd::OwnedFd,
    file_name: String,
    dir_name: String,
    target_dir: PathBuf,
}

#[cfg(target_os = "linux")]
impl KwinrcWatcher {
    /// Watch `path`'s parent directory for changes to `path`. Create the
    /// watcher before the first read so a change racing startup cannot be
    /// missed between reading and watching.
    pub fn new(path: &Path) -> io::Result<Self> {
        use rustix::fs::inotify;
        let inotify_fd =
            inotify::init(inotify::CreateFlags::CLOEXEC | inotify::CreateFlags::NONBLOCK)?;
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let target_wd = inotify::add_watch(&inotify_fd, parent, target_watch_flags())?;
        // Best-effort anchor: without it the watcher still works until
        // the target watch is lost, then stops (see the type docs).
        let anchor_wd = anchor_watch(&inotify_fd, parent);
        // NONBLOCK on the shutdown pipe: `wake` must never block, even
        // when a previous wake byte is still unread.
        let (wake_read, wake_write) = rustix::pipe::pipe_with(
            rustix::pipe::PipeFlags::CLOEXEC | rustix::pipe::PipeFlags::NONBLOCK,
        )?;
        Ok(Self {
            inner: std::sync::Arc::new(KwinrcWatcherInner {
                inotify_fd,
                wake_read,
                wake_write,
                file_name: path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                dir_name: parent
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                target_dir: parent.to_path_buf(),
            }),
            target_wd: Some(target_wd),
            anchor_wd,
            stale_target_wd: None,
            awaiting_replacement: false,
            loss_reported: false,
            stopped: false,
        })
    }

    fn arm_target(&self) -> io::Result<i32> {
        Ok(rustix::fs::inotify::add_watch(
            &self.inner.inotify_fd,
            &self.inner.target_dir,
            target_watch_flags(),
        )?)
    }

    /// Block until the watched file changes or [`wake`](Self::wake) is
    /// called; events for other files are consumed silently and the
    /// wait continues. There is no idle timeout. See
    /// [`KwinrcWaitOutcome`] for the return values: callers log on
    /// `WatchLost`/`WatchLostTerminal`, rescan on those and on
    /// `Changed`, and stop on `Terminal`/`Shutdown` (and after a
    /// terminal outcome's rescan).
    pub fn wait_for_change(&mut self) -> KwinrcWaitOutcome {
        use KwinrcWaitOutcome::{Changed, Shutdown, Terminal, WatchLost, WatchLostTerminal};
        use rustix::event::{PollFd, PollFlags};
        use rustix::fs::inotify::Reader;
        use rustix::io::Errno;
        if self.stopped {
            return Terminal;
        }
        loop {
            let mut fds = [
                PollFd::new(&self.inner.inotify_fd, PollFlags::IN),
                PollFd::new(&self.inner.wake_read, PollFlags::IN),
            ];
            match rustix::event::poll(&mut fds, None) {
                Ok(_) => {}
                Err(Errno::INTR) => continue,
                Err(_) => {
                    self.stopped = true;
                    return if self.loss_reported {
                        Terminal
                    } else {
                        WatchLostTerminal
                    };
                }
            }
            if fds[1]
                .revents()
                .intersects(PollFlags::IN | PollFlags::HUP | PollFlags::ERR)
            {
                return Shutdown;
            }
            let events = fds[0].revents();
            if events.intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL) {
                self.stopped = true;
                return if self.loss_reported {
                    Terminal
                } else {
                    WatchLostTerminal
                };
            }
            if !events.contains(PollFlags::IN) {
                continue;
            }
            // Drain the whole queued batch so one save reports one
            // change, however many events it produced, and so events
            // buffered by the reader are never dropped with it.
            // Events are applied in place, in queue order, against
            // the current descriptors; events from any other
            // descriptor are stale and ignored.
            let mut buffer = [std::mem::MaybeUninit::<u8>::uninit(); 8192];
            let mut reader = Reader::new(&self.inner.inotify_fd, &mut buffer);
            use rustix::fs::inotify::ReadFlags;
            let mut report_change = false;
            let mut replacement_seen = false;
            let mut loss_seen = false;
            let mut anchor_loss_seen = false;
            loop {
                match reader.next() {
                    Ok(event) => {
                        let flags = event.events();
                        let name = event.file_name().and_then(|n| n.to_str().ok());
                        if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
                            report_change = true;
                            continue;
                        }
                        if Some(event.wd()) == self.anchor_wd {
                            if name.is_none() && is_watch_loss_event(None, flags) {
                                self.anchor_wd = None;
                                anchor_loss_seen = true;
                            } else if name == Some(self.inner.dir_name.as_str()) {
                                // Tracked whether or not the target is
                                // already lost: an anchor candidate
                                // queued before the target self-event
                                // in this batch must still re-arm.
                                if flags.intersects(ReadFlags::CREATE | ReadFlags::MOVED_TO) {
                                    replacement_seen = true;
                                } else if flags
                                    .intersects(ReadFlags::DELETE | ReadFlags::MOVED_FROM)
                                {
                                    replacement_seen = false;
                                }
                            }
                            continue;
                        }
                        if Some(event.wd()) == self.target_wd {
                            if name.is_none() && is_watch_loss_event(None, flags) {
                                // Detach logically, but keep the kernel
                                // watch allocated as `stale_target_wd`
                                // until a replacement is armed: its
                                // events stay stale-filtered by
                                // descriptor, and arming the replacement
                                // first prevents its descriptor being
                                // reused while stale events are queued.
                                self.stale_target_wd = self.target_wd.take();
                                self.awaiting_replacement = true;
                                loss_seen = true;
                            } else if is_relevant_event(name, flags, &self.inner.file_name) {
                                report_change = true;
                            }
                        }
                    }
                    Err(Errno::AGAIN) => break,
                    Err(Errno::INTR) => continue,
                    Err(_) => break,
                }
            }
            // Anchor self-loss is terminal even with the target watch
            // still set (the target inode may have moved with its
            // parent), as is a lost target with no anchor. A loss
            // already reported as `WatchLost` stops silently here.
            if anchor_loss_seen || (self.awaiting_replacement && self.anchor_wd.is_none()) {
                self.stopped = true;
                return if self.loss_reported && !loss_seen {
                    Terminal
                } else {
                    WatchLostTerminal
                };
            }
            if self.awaiting_replacement && (loss_seen || replacement_seen) {
                // Attempt re-arm after draining, before reporting, so
                // the caller's rescan cannot be overtaken by a write
                // racing the replacement — and so a replacement that
                // already exists is armed even when its anchor event
                // preceded the target self-event or is still queued.
                // The stale watch is removed only after arming
                // succeeds; a same-inode replacement returns the
                // stale descriptor itself, which must be kept.
                match self.arm_target() {
                    Ok(new_wd) => {
                        if let Some(stale) = self.stale_target_wd.take()
                            && stale != new_wd
                        {
                            let _ =
                                rustix::fs::inotify::remove_watch(&self.inner.inotify_fd, stale);
                        }
                        self.target_wd = Some(new_wd);
                        self.awaiting_replacement = false;
                        self.loss_reported = false;
                        return if loss_seen { WatchLost } else { Changed };
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                        ) =>
                    {
                        if loss_seen {
                            self.loss_reported = true;
                            return WatchLost;
                        }
                        // Replacement vanished again before it could
                        // be armed; keep waiting on the anchor.
                    }
                    Err(_) => {
                        self.stopped = true;
                        return if self.loss_reported && !loss_seen {
                            Terminal
                        } else {
                            WatchLostTerminal
                        };
                    }
                }
            }
            if report_change {
                return Changed;
            }
        }
    }

    /// Wake a thread blocked in [`wait_for_change`](Self::wait_for_change)
    /// so it returns [`KwinrcWaitOutcome::Shutdown`]. Harmless when nobody is waiting, and
    /// never blocks: the shutdown pipe is nonblocking, so a write onto
    /// a still-unread wake byte simply fails and is dropped while the
    /// pipe stays readable for the waiter.
    pub fn wake(&self) {
        let _ = rustix::io::write(&self.inner.wake_write, b"x");
    }
}

/// Whether an inotify event concerns the watched file: queue overflow
/// always counts (events may have been lost, so the caller re-reads),
/// named events only for the watched file name, and only
/// content-carrying kinds — never reads, opens, or attribute-only
/// changes. Directory self-events are not changes, they are loss —
/// see [`is_watch_loss_event`].
#[cfg(target_os = "linux")]
fn is_relevant_event(
    file_name: Option<&str>,
    events: rustix::fs::inotify::ReadFlags,
    watched_name: &str,
) -> bool {
    use rustix::fs::inotify::ReadFlags;
    if events.contains(ReadFlags::QUEUE_OVERFLOW) {
        return true;
    }
    let changed = ReadFlags::MOVED_TO
        | ReadFlags::MOVED_FROM
        | ReadFlags::CREATE
        | ReadFlags::DELETE
        | ReadFlags::MODIFY
        | ReadFlags::CLOSE_WRITE;
    match file_name {
        Some(name) => name == watched_name && events.intersects(changed),
        None => false,
    }
}

/// Whether an inotify event is the watched directory itself being
/// deleted or moved, or the kernel removing the watch (`IGNORED`
/// always follows a removal). Self-events carry no file name. A
/// moved directory keeps its watch following the inode, away from
/// the watched path, so it is loss for this watcher just like a
/// deletion.
#[cfg(target_os = "linux")]
fn is_watch_loss_event(file_name: Option<&str>, events: rustix::fs::inotify::ReadFlags) -> bool {
    use rustix::fs::inotify::ReadFlags;
    file_name.is_none()
        && events.intersects(ReadFlags::DELETE_SELF | ReadFlags::MOVE_SELF | ReadFlags::IGNORED)
}

/// Watch flags for the target directory itself.
#[cfg(target_os = "linux")]
fn target_watch_flags() -> rustix::fs::inotify::WatchFlags {
    use rustix::fs::inotify::WatchFlags;
    WatchFlags::ONLYDIR
        | WatchFlags::MOVED_TO
        | WatchFlags::MOVED_FROM
        | WatchFlags::CREATE
        | WatchFlags::DELETE
        | WatchFlags::MODIFY
        | WatchFlags::CLOSE_WRITE
        | WatchFlags::DELETE_SELF
        | WatchFlags::MOVE_SELF
}

/// Watch flags for the anchor (grandparent) directory: only the
/// target directory's own entry leaving or arriving matters, plus
/// the anchor's self-events.
#[cfg(target_os = "linux")]
fn anchor_watch_flags() -> rustix::fs::inotify::WatchFlags {
    use rustix::fs::inotify::WatchFlags;
    WatchFlags::CREATE
        | WatchFlags::DELETE
        | WatchFlags::MOVED_FROM
        | WatchFlags::MOVED_TO
        | WatchFlags::DELETE_SELF
        | WatchFlags::MOVE_SELF
}

/// Best-effort anchor watch on `parent`'s parent for `parent`'s
/// basename. `None` when the parent has no basename (`.`, `/`) or the
/// grandparent cannot be watched; the caller then stops for good if
/// the target watch is ever lost.
#[cfg(target_os = "linux")]
fn anchor_watch(inotify_fd: &std::os::fd::OwnedFd, parent: &Path) -> Option<i32> {
    parent.file_name()?;
    let grandparent = parent
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    rustix::fs::inotify::add_watch(inotify_fd, grandparent, anchor_watch_flags()).ok()
}

#[cfg(not(target_os = "linux"))]
#[derive(Clone)]
pub struct KwinrcWatcher;

#[cfg(not(target_os = "linux"))]
impl KwinrcWatcher {
    pub fn new(_path: &Path) -> io::Result<Self> {
        Err(io::Error::from(io::ErrorKind::Unsupported))
    }

    pub fn wait_for_change(&mut self) -> KwinrcWaitOutcome {
        KwinrcWaitOutcome::Terminal
    }

    pub fn wake(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    #[cfg(target_os = "linux")]
    use std::time::{Duration, Instant};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "omnitiler-kwinrc-test-{tag}-{}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn user_kwinrc_path_prefers_xdg_over_home() {
        assert_eq!(
            user_kwinrc_path_for(Some("/cfg"), Some("/home/u")),
            PathBuf::from("/cfg/kwinrc")
        );
        assert_eq!(
            user_kwinrc_path_for(None, Some("/home/u")),
            PathBuf::from("/home/u/.config/kwinrc")
        );
        assert_eq!(
            user_kwinrc_path_for(Some(""), Some("/home/u")),
            PathBuf::from("/home/u/.config/kwinrc")
        );
    }

    #[test]
    fn parses_windows_keys_with_comments_and_spacing() {
        let config = KwinrcConfig::parse(
            "# kwinrc\n\
             ; another comment\n\
             \n\
             [Other]\n\
             ElectricBorderTiling=false\n\
             [Windows]\n\
             ElectricBorderTiling = false \n\
             ElectricBorderMaximize=false\n\
             ElectricBorders = 0\n",
        );
        assert_eq!(
            config.get(WINDOW_CONFLICT_GROUP, "ElectricBorderTiling"),
            Some("false")
        );
        assert_eq!(config.window_conflicts(), Some(false));
    }

    #[test]
    fn missing_keys_fall_back_to_kwin_defaults() {
        // No [Windows] settings at all: electric tiling/maximize default
        // on, so the effective state conflicts.
        assert_eq!(KwinrcConfig::default().window_conflicts(), Some(true));
        assert_eq!(
            KwinrcConfig::parse("[Windows]\n").window_conflicts(),
            Some(true)
        );
        let config = KwinrcConfig::parse("[Windows]\nElectricBorders=3\n");
        assert_eq!(config.window_conflicts(), Some(true));
    }

    #[test]
    fn later_entries_and_duplicate_groups_win() {
        let config = KwinrcConfig::parse(
            "[Windows]\n\
             ElectricBorderTiling=true\n\
             ElectricBorderMaximize=false\n\
             [Windows]\n\
             ElectricBorders=0\n\
             ElectricBorderTiling=false\n",
        );
        assert!(!config.get_bool(WINDOW_CONFLICT_GROUP, "ElectricBorderTiling", true));
        assert_eq!(config.window_conflicts(), Some(false));
    }

    #[test]
    fn bool_presence_semantics_match_kreadconfig_type_bool() {
        // Verified against host `kreadconfig6 --type bool`: a present
        // value is false only for these spellings (case-insensitive),
        // and true for everything else, even with a false default.
        for value in [
            "false", "FALSE", "False", "0", "no", "No", "NO", "off", "Off", "OFF",
        ] {
            let config = KwinrcConfig::parse(&format!("[Windows]\nElectricBorderTiling={value}\n"));
            assert!(
                !config.get_bool(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDER_TILING_KEY, true),
                "{value} must read false"
            );
        }
        for value in [
            "true", "TRUE", "1", "yes", "Yes", "on", "ON", "invalid", "2", "", "f",
        ] {
            let config = KwinrcConfig::parse(&format!("[Windows]\nElectricBorderTiling={value}\n"));
            assert!(
                config.get_bool(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDER_TILING_KEY, false),
                "{value} must read true"
            );
        }
        // Only a missing key falls back to the caller's default.
        let config = KwinrcConfig::parse("[Windows]\n");
        assert!(config.get_bool(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDER_TILING_KEY, true));
        assert!(!config.get_bool(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDER_TILING_KEY, false));
    }

    #[test]
    fn int_parsing_uses_default_for_invalid_values() {
        let config = KwinrcConfig::parse("[Windows]\nElectricBorders=wide\n");
        assert_eq!(
            config.get_int(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDERS_KEY, 7),
            7
        );
        let config = KwinrcConfig::parse("[Windows]\nElectricBorders=-2\n");
        assert_eq!(
            config.get_int(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDERS_KEY, 7),
            -2
        );
        // The tray conflict read mirrors the former printed-value parse:
        // an unparseable borders value is unavailable, not zero.
        let config = KwinrcConfig::parse("[Windows]\nElectricBorders=wide\n");
        assert_eq!(config.window_conflicts(), None);
    }

    #[test]
    fn immutable_marker_keys_read_under_plain_key() {
        let config = KwinrcConfig::parse("[Windows]\nElectricBorders[$i]=2\n");
        assert_eq!(
            config.get_int(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDERS_KEY, 0),
            2
        );
        assert_eq!(config.window_conflicts(), Some(true));
        // Immutable also locks against later entries in the same file.
        let config = KwinrcConfig::parse("[Windows]\nElectricBorders[$i]=2\nElectricBorders=9\n");
        assert_eq!(
            config.get_int(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDERS_KEY, 0),
            2
        );
    }

    #[test]
    fn entries_before_any_group_and_malformed_headers_are_ignored() {
        let config = KwinrcConfig::parse(
            "ElectricBorderTiling=false\n\
             [Windows\n\
             ElectricBorderMaximize=false\n\
             [Windows]\n\
             ElectricBorders=0\n",
        );
        // Only the well-formed final section contributes; the earlier
        // tiling/maximize lines never reach a group.
        assert_eq!(
            config.get(WINDOW_CONFLICT_GROUP, "ElectricBorderTiling"),
            None
        );
        assert_eq!(
            config.get(WINDOW_CONFLICT_GROUP, "ElectricBorderMaximize"),
            None
        );
        assert_eq!(
            config.get_int(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDERS_KEY, 9),
            0
        );
    }

    #[test]
    fn values_keep_equals_and_inline_comment_characters() {
        let config = KwinrcConfig::parse("[Windows]\nNote=a=b # not a comment\n");
        assert_eq!(config.get("Windows", "Note"), Some("a=b # not a comment"));
    }

    #[test]
    fn read_missing_file_yields_defaults_and_present_file_parses() {
        let dir = temp_dir("read");
        let path = dir.join("kwinrc");
        assert_eq!(
            read_window_conflicts_cascaded(std::slice::from_ref(&path)),
            Some(true)
        );
        std::fs::write(
            &path,
            "[Windows]\nElectricBorderTiling=false\nElectricBorderMaximize=false\nElectricBorders=0\n",
        )
        .unwrap();
        assert_eq!(read_window_conflicts_cascaded(&[path]), Some(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cascade_paths_match_include_globals_order() {
        let paths = kwinrc_cascade_paths_for(Some("/home"), Some("/h"), Some("/g1:/g2"));
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/home/kwinrc"),
                PathBuf::from("/home/kdeglobals"),
                PathBuf::from("/g1/kwinrc"),
                PathBuf::from("/g2/kwinrc"),
                PathBuf::from("/g1/kdeglobals"),
                PathBuf::from("/g2/kdeglobals"),
            ]
        );
        // Unset or empty XDG_CONFIG_DIRS falls back to /etc/xdg; empty
        // and relative entries are ignored.
        for dirs in [None, Some("")] {
            let paths = kwinrc_cascade_paths_for(Some("/home"), None, dirs);
            assert_eq!(paths.len(), 4);
            assert_eq!(paths[2], PathBuf::from("/etc/xdg/kwinrc"));
            assert_eq!(paths[3], PathBuf::from("/etc/xdg/kdeglobals"));
        }
        let paths = kwinrc_cascade_paths_for(Some("/home"), None, Some("rel:/g1:"));
        assert_eq!(
            paths,
            vec![
                PathBuf::from("/home/kwinrc"),
                PathBuf::from("/home/kdeglobals"),
                PathBuf::from("/g1/kwinrc"),
                PathBuf::from("/g1/kdeglobals"),
            ]
        );
    }

    #[test]
    fn cascaded_reads_follow_priority_and_marker_precedence() {
        let dir = temp_dir("cascade");
        let local = dir.join("local");
        let g1 = dir.join("g1");
        let g2 = dir.join("g2");
        for sub in [&local, &g1, &g2] {
            std::fs::create_dir_all(sub).unwrap();
        }
        // Highest priority first, as kwinrc_cascade_paths_for builds it.
        let paths = vec![
            local.join("kwinrc"),
            local.join("kdeglobals"),
            g1.join("kwinrc"),
            g2.join("kwinrc"),
            g1.join("kdeglobals"),
            g2.join("kdeglobals"),
        ];
        let write = |path: &Path, text: &str| std::fs::write(path, text).unwrap();
        let borders = |paths: &[PathBuf]| {
            KwinrcConfig::read_cascaded(paths).unwrap().get_int(
                WINDOW_CONFLICT_GROUP,
                ELECTRIC_BORDERS_KEY,
                0,
            )
        };
        // Peel the cascade: each file in turn outranks every later file.
        for (index, path) in paths.iter().enumerate() {
            write(
                path,
                &format!("[Windows]\nElectricBorders={}\n", index + 11),
            );
        }
        for (index, path) in paths.iter().enumerate() {
            assert_eq!(
                borders(&paths),
                i64::try_from(index).unwrap() + 11,
                "winner must be file {index}"
            );
            std::fs::remove_file(path).unwrap();
        }
        // A global [$i] beats a plain local value.
        write(&paths[0], "[Windows]\nElectricBorders=1\n");
        write(&paths[2], "[Windows]\nElectricBorders[$i]=5\n");
        assert_eq!(borders(&paths), 5);
        // A local [$d] deletes a plain global value back to absence;
        // the no-value `key[$d]` line form deletes the same way.
        write(&paths[2], "[Windows]\nElectricBorders=5\n");
        write(&paths[0], "[Windows]\nElectricBorders[$d]=\n");
        assert_eq!(
            KwinrcConfig::read_cascaded(&paths)
                .unwrap()
                .get(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDERS_KEY),
            None
        );
        write(&paths[0], "[Windows]\nElectricBorders[$d]\n"); // no-value delete form
        assert_eq!(
            KwinrcConfig::read_cascaded(&paths)
                .unwrap()
                .get(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDERS_KEY),
            None
        );
        write(&paths[2], "[Windows]\nElectricBorders[$i]=7\n");
        assert_eq!(borders(&paths), 7);
        // A mid-cascade [$d] suppresses lower-priority globals only.
        std::fs::remove_file(&paths[0]).unwrap();
        std::fs::remove_file(&paths[2]).unwrap();
        write(&paths[2], "[Windows]\nElectricBorders[$d]=\n");
        write(&paths[3], "[Windows]\nElectricBorders=9\n");
        assert_eq!(
            KwinrcConfig::read_cascaded(&paths)
                .unwrap()
                .get(WINDOW_CONFLICT_GROUP, ELECTRIC_BORDERS_KEY),
            None
        );
        write(&paths[0], "[Windows]\nElectricBorders=3\n");
        assert_eq!(borders(&paths), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn relevance_filter_matches_only_watched_file_changes() {
        use rustix::fs::inotify::ReadFlags;
        assert!(is_relevant_event(
            Some("kwinrc"),
            ReadFlags::MOVED_TO,
            "kwinrc"
        ));
        assert!(is_relevant_event(
            Some("kwinrc"),
            ReadFlags::CREATE,
            "kwinrc"
        ));
        assert!(is_relevant_event(
            Some("kwinrc"),
            ReadFlags::MODIFY,
            "kwinrc"
        ));
        assert!(is_relevant_event(
            Some("kwinrc"),
            ReadFlags::CLOSE_WRITE,
            "kwinrc"
        ));
        assert!(is_relevant_event(
            Some("kwinrc"),
            ReadFlags::DELETE,
            "kwinrc"
        ));
        assert!(!is_relevant_event(
            Some("other"),
            ReadFlags::MOVED_TO,
            "kwinrc"
        ));
        assert!(!is_relevant_event(
            Some("kwinrc"),
            ReadFlags::ACCESS,
            "kwinrc"
        ));
        assert!(!is_relevant_event(
            Some("kwinrc"),
            ReadFlags::ATTRIB,
            "kwinrc"
        ));
        assert!(is_relevant_event(None, ReadFlags::QUEUE_OVERFLOW, "kwinrc"));
        // Directory self-events are watch loss, not file changes: the
        // kernel removes the watch after a deletion (`IGNORED`), and a
        // moved directory's watch follows the inode off the watched
        // path, so all three end the watch they arrive on (for the
        // target watch, the anchor may then re-arm a replacement).
        for events in [
            ReadFlags::DELETE_SELF,
            ReadFlags::MOVE_SELF,
            ReadFlags::IGNORED,
        ] {
            assert!(!is_relevant_event(None, events, "kwinrc"));
            assert!(is_watch_loss_event(None, events));
        }
        assert!(!is_watch_loss_event(None, ReadFlags::QUEUE_OVERFLOW));
        assert!(!is_watch_loss_event(Some("kwinrc"), ReadFlags::DELETE));
        assert!(!is_watch_loss_event(Some("kwinrc"), ReadFlags::DELETE_SELF));
    }

    #[cfg(target_os = "linux")]
    fn bounded_watch_change(watcher: &mut KwinrcWatcher) -> KwinrcWaitOutcome {
        let wake = watcher.clone();
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel();
            scope.spawn(move || {
                let _ = tx.send(watcher.wait_for_change());
            });
            match rx.recv_timeout(Duration::from_secs(5)) {
                Ok(change) => change,
                Err(error) => {
                    wake.wake();
                    panic!("watch must report the queued event: {error}");
                }
            }
        })
    }

    /// Outcome of a recursive removal. The kernel queues a directory's
    /// self-delete event only once its last open handle closes, and a
    /// process forked by a parallel test can briefly inherit one, so the
    /// watched file's own removal may be reported separately first.
    #[cfg(target_os = "linux")]
    fn bounded_watch_loss(watcher: &mut KwinrcWatcher) -> KwinrcWaitOutcome {
        match bounded_watch_change(watcher) {
            KwinrcWaitOutcome::Changed => bounded_watch_change(watcher),
            outcome => outcome,
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn watcher_reports_atomic_replacement_and_appearance() {
        let dir = temp_dir("watch-atomic");
        let path = dir.join("kwinrc");
        // Watcher created before the file exists: appearance must report.
        // Each filesystem step completes before the wait, so its
        // events are already queued and one wait drains them all.
        let mut watcher = KwinrcWatcher::new(&path).unwrap();
        std::fs::write(&path, "[Windows]\nElectricBorders=1\n").unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Changed,
            "file appearance must trigger"
        );
        // Atomic replacement: write a sibling temp, rename over kwinrc.
        let tmp = dir.join(".kwinrc.tmp");
        std::fs::write(&tmp, "[Windows]\nElectricBorders=0\n").unwrap();
        std::fs::rename(&tmp, &path).unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Changed,
            "atomic rename replacement must trigger"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn watcher_reports_in_place_edit_but_not_unrelated_files() {
        let dir = temp_dir("watch-edit");
        let path = dir.join("kwinrc");
        std::fs::write(&path, "[Windows]\nElectricBorders=1\n").unwrap();
        // One-shot waiter thread: the unrelated-file step must prove
        // no report arrives, which needs a bounded wait.
        let (tx, rx) = std::sync::mpsc::channel();
        let mut thread_watcher = KwinrcWatcher::new(&path).unwrap().clone();
        std::thread::spawn(move || {
            let _ = tx.send(thread_watcher.wait_for_change());
        });
        std::fs::write(dir.join("unrelated"), "noise").unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(300)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout),
            "events for other files must not report"
        );
        std::fs::write(&path, "[Windows]\nElectricBorders=2\n").unwrap();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(KwinrcWaitOutcome::Changed),
            "in-place edit must trigger"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn watcher_rearms_after_target_directory_is_moved_and_recreated() {
        let root = temp_dir("watch-rearm");
        let target = root.join("cfg");
        std::fs::create_dir(&target).unwrap();
        let path = target.join("kwinrc");
        std::fs::write(&path, "[Windows]\nElectricBorders=1\n").unwrap();
        let mut watcher = KwinrcWatcher::new(&path).unwrap();
        assert!(watcher.target_wd.is_some(), "target watch armed at setup");
        assert!(watcher.anchor_wd.is_some(), "anchor watch armed at setup");
        // Each step completes before its wait, so one wait drains the
        // step's whole batch and returns exactly one outcome.

        // Move the target away: one `WatchLost`, now awaiting a
        // replacement on the anchor, with no target watch armed.
        std::fs::rename(&target, root.join("cfg-moved")).unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::WatchLost
        );
        assert!(watcher.awaiting_replacement && watcher.target_wd.is_none());

        // Recreate it at the same path (anchor CREATE): the fresh
        // watch must be armed before the outcome is reported, so
        // the `Changed` rescan already sees the new file, and a
        // later edit inside the recreated directory is observed
        // through the fresh watch.
        std::fs::create_dir(&target).unwrap();
        std::fs::write(&path, "[Windows]\nElectricBorders=2\n").unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Changed
        );
        assert!(watcher.target_wd.is_some() && !watcher.awaiting_replacement);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[Windows]\nElectricBorders=2\n",
            "rescan after re-arm must see the replacement file"
        );
        std::fs::write(&path, "[Windows]\nElectricBorders=3\n").unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Changed
        );

        // Remove the target entirely, then rename a prepared
        // directory into its place (anchor MOVED_TO): same re-arm,
        // and a later edit must again be observed. The loss is a
        // new episode, so it reports `WatchLost` once more. An open
        // handle holds back the kernel's self-delete event, so the
        // file's own removal is reported first.
        let held = std::fs::File::open(&target).unwrap();
        std::fs::remove_dir_all(&target).unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Changed
        );
        drop(held);
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::WatchLost
        );
        assert!(watcher.awaiting_replacement && watcher.target_wd.is_none());
        let incoming = root.join("cfg-incoming");
        std::fs::create_dir(&incoming).unwrap();
        std::fs::write(incoming.join("kwinrc"), "[Windows]\nElectricBorders=4\n").unwrap();
        std::fs::rename(&incoming, &target).unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Changed
        );
        assert!(watcher.target_wd.is_some() && !watcher.awaiting_replacement);
        std::fs::write(&path, "[Windows]\nElectricBorders=5\n").unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Changed
        );

        watcher.wake();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Shutdown
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn watcher_stops_after_anchor_and_target_are_deleted() {
        let root = temp_dir("watch-anchor-loss");
        let target = root.join("cfg");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("kwinrc"), "[Windows]\nElectricBorders=1\n").unwrap();
        let mut watcher = KwinrcWatcher::new(&target.join("kwinrc")).unwrap();
        // Deleting the anchor (grandparent) recursively also deletes
        // the target in the same batch: one terminal report (log +
        // rescan + stop), then silent `Terminal` — never a block on
        // the dead watches, never a second loss report.
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            bounded_watch_loss(&mut watcher),
            KwinrcWaitOutcome::WatchLostTerminal
        );
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Terminal
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn watcher_anchor_loss_after_reported_target_loss_is_silent_terminal() {
        let root = temp_dir("watch-anchor-after-loss");
        let target = root.join("cfg");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("kwinrc"), "[Windows]\nElectricBorders=1\n").unwrap();
        let mut watcher = KwinrcWatcher::new(&target.join("kwinrc")).unwrap();
        // Target loss first (anchor alive, awaiting): reported once.
        std::fs::remove_dir_all(&target).unwrap();
        assert_eq!(
            bounded_watch_loss(&mut watcher),
            KwinrcWaitOutcome::WatchLost
        );
        assert!(watcher.awaiting_replacement);
        // Then the anchor itself is lost: terminal, but silent — the
        // episode was already reported, so no second loss line.
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Terminal
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn watcher_stops_when_anchor_is_moved_even_if_target_watch_remains() {
        let root = temp_dir("watch-anchor-moved");
        let target = root.join("cfg");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("kwinrc"), "[Windows]\nElectricBorders=1\n").unwrap();
        let mut watcher = KwinrcWatcher::new(&target.join("kwinrc")).unwrap();
        assert!(watcher.target_wd.is_some() && watcher.anchor_wd.is_some());
        // A replacement already in place is watched in the same batch
        // as the loss. A later anchor move is a separate loss episode.
        std::fs::rename(&target, root.join("cfg-old")).unwrap();
        std::fs::create_dir(&target).unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::WatchLost
        );
        assert!(!watcher.awaiting_replacement);
        // Moving the grandparent relocates the target inode without
        // a target self-event even though the target watch is live.
        let moved_root = root.parent().unwrap().join(format!(
            "{}-away",
            root.file_name().unwrap().to_string_lossy()
        ));
        std::fs::rename(&root, &moved_root).unwrap();
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::WatchLostTerminal
        );
        assert_eq!(
            bounded_watch_change(&mut watcher),
            KwinrcWaitOutcome::Terminal
        );
        let _ = std::fs::remove_dir_all(moved_root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn wake_unblocks_wait_for_change() {
        let dir = temp_dir("watch-wake");
        let watcher = KwinrcWatcher::new(&dir.join("kwinrc")).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut thread_watcher = watcher.clone();
        std::thread::spawn(move || {
            let _ = tx.send(thread_watcher.wait_for_change());
        });
        // Give the waiter a moment to block in poll; even if wake lands
        // first, the pipe byte stays readable and the wait still returns.
        std::thread::sleep(Duration::from_millis(50));
        let started = Instant::now();
        watcher.wake();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(KwinrcWaitOutcome::Shutdown)
        );
        assert!(started.elapsed() < Duration::from_secs(5));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
