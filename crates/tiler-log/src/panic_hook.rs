//! Sanitized panic records shared by OmniTiler hosts.
//!
//! [`PanicDiagGuard`] opens `<log_dir>/panic.log` at installation and installs
//! a hook that appends one structured row. Debug builds then delegate to the
//! previous hook; release builds suppress it while the guard is installed, so
//! the sanitized record is the only panic report. The previous hook is retained
//! in every profile so a normal drop can restore it.
//!
//! ```text
//! 2026-12-02T04:15:12.880Z | ERROR | panic | thread-panic | role=renderer file=active_border.rs line=214 col=9 payload=string
//! ```
//!
//! The closed record carries a UTC timestamp, fixed tokens, a registered
//! [`PanicRole`], a safe ASCII `.rs` basename (or `unknown`), numeric
//! line/column, and the payload type. Payload bytes and thread names are
//! never read. The recording path uses a pre-opened file, a fixed stack row,
//! non-dropping thread-local state, and atomics: no heap allocation,
//! application lock, or file lock. A process-wide non-waiting atomic
//! turnstile admits one append attempt; a contended panic skips its record
//! instead of waiting.
//!
//! `panic.log` is capped at 64 KiB. A panic reads the current file length,
//! raises the process-local [`AtomicU64`] reserved end to that length, and
//! appends only if one bounded row fits. At most one row is in flight per
//! process, so concurrent processes can race the cap by at most one row each.
//! One `write_all` call writes a row; partial I/O may need multiple OS writes.
//! All formatting and I/O failures are best-effort and never panic.
//!
//! Installation is fail-open: if the directory or file cannot be opened, the
//! guard is inert and the process hook is untouched. Panics before install or
//! after setup failure are not recorded. Install and restore must be
//! serialized by the caller; use one guard per process. A normal drop
//! restores the previous hook, in debug and release builds alike. A drop while
//! the thread is already panicking leaves this hook installed (Rust forbids
//! replacing a hook while panicking). Debug builds call the previous hook at
//! one obvious chaining site; it may allocate, lock, or write to stderr, and no
//! claim is made about its behavior. Release builds do not call it while the
//! guard is installed.

use std::any::Any;
use std::cell::Cell;
use std::fmt::{self, Write as _};
use std::io::{self, Write as _};
use std::panic::PanicHookInfo;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::SystemTime;

/// File name appended under the caller's log directory.
pub const PANIC_LOG_FILE: &str = "panic.log";

/// Shared hard cap for `panic.log`, enforced per append on a best-effort
/// basis across processes.
pub const PANIC_FILE_CAP_BYTES: u64 = 64 * 1024;

/// Longest row this module ever builds, including its trailing newline.
const PANIC_ROW_CAP_BYTES: usize = 512;
const MAX_SOURCE_FILE_BYTES: usize = 96;
const UNKNOWN_SOURCE_FILE: &str = "unknown";

/// Non-waiting admission turnstile: one append attempt per process at a time.
static PANIC_APPEND_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

/// Closed thread-role vocabulary for panic records.
///
/// Host adapters register threads explicitly with [`set_current_thread_role`].
/// The hook never reads a thread name; unregistered threads record `other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanicRole {
    /// Main/owner thread of the host or settings process.
    Owner,
    /// Renderer or presentation thread.
    Renderer,
    /// Log writer thread.
    Logger,
    /// Background worker thread.
    Worker,
    /// Anything not registered by the host.
    Other,
}

impl PanicRole {
    /// Closed token used in panic records.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::Renderer => "renderer",
            Self::Logger => "logger",
            Self::Worker => "worker",
            Self::Other => "other",
        }
    }
}

thread_local! {
    // Const-initialized and non-dropping so role access cannot allocate.
    static CURRENT_PANIC_ROLE: Cell<PanicRole> = const { Cell::new(PanicRole::Other) };
}

/// Register the current thread's role for future panic records.
///
/// Call once at thread startup. A thread that never registers records `other`;
/// calling after thread-local teardown is a no-op.
pub fn set_current_thread_role(role: PanicRole) {
    let _ = CURRENT_PANIC_ROLE.try_with(|current| current.set(role));
}

/// Read the current thread's registered panic role.
#[must_use]
pub fn current_thread_role() -> PanicRole {
    CURRENT_PANIC_ROLE
        .try_with(Cell::get)
        .unwrap_or(PanicRole::Other)
}

/// Closed payload-type vocabulary; the payload value is never read.
fn classify_payload_type(payload: &(dyn Any + Send)) -> &'static str {
    if payload.is::<&str>() {
        "str"
    } else if payload.is::<String>() {
        "string"
    } else {
        "other"
    }
}

/// Basename of a bounded ASCII `.rs` source path, else `unknown`.
fn source_basename(path: &str) -> &str {
    let tail = path.rsplit(['/', '\\']).next().unwrap_or("");
    let safe_ascii = tail
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'));
    if tail.len() <= MAX_SOURCE_FILE_BYTES && tail.ends_with(".rs") && safe_ascii {
        tail
    } else {
        UNKNOWN_SOURCE_FILE
    }
}

/// Fixed-size row assembled on the panicking thread's stack.
struct RowBuffer {
    bytes: [u8; PANIC_ROW_CAP_BYTES],
    len: usize,
}

impl RowBuffer {
    const fn new() -> Self {
        Self {
            bytes: [0; PANIC_ROW_CAP_BYTES],
            len: 0,
        }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

impl fmt::Write for RowBuffer {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let end = self.len.checked_add(text.len()).ok_or(fmt::Error)?;
        if end > PANIC_ROW_CAP_BYTES {
            return Err(fmt::Error);
        }
        self.bytes[self.len..end].copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}

fn write_record(
    row: &mut RowBuffer,
    time: SystemTime,
    role: PanicRole,
    file: &str,
    line: u32,
    column: u32,
    payload_type: &str,
) -> fmt::Result {
    crate::format::write_timestamp(row, time)?;
    writeln!(
        row,
        " | ERROR | panic | thread-panic | role={} file={} line={} col={} payload={}",
        role.as_str(),
        file,
        line,
        column,
        payload_type
    )
}

/// Captured append lane and its process-local reserved end offset.
struct PanicLane {
    file: std::fs::File,
    reserved: AtomicU64,
}

/// Non-waiting admission slot; dropping it releases the process turnstile.
struct AppendTurn;

impl AppendTurn {
    fn acquire() -> Option<Self> {
        PANIC_APPEND_IN_FLIGHT
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for AppendTurn {
    fn drop(&mut self) {
        PANIC_APPEND_IN_FLIGHT.store(false, Ordering::Release);
    }
}

/// Open the lane at installation, never from a panic callback.
fn open_lane(log_dir: &Path) -> io::Result<PanicLane> {
    crate::logger::private_dir(log_dir)?;
    let file = crate::logger::private_append(&log_dir.join(PANIC_LOG_FILE))?;
    let base_len = file.metadata()?.len();
    Ok(PanicLane {
        file,
        reserved: AtomicU64::new(base_len),
    })
}

type PreservedHook = Arc<dyn Fn(&PanicHookInfo<'_>) + Sync + Send + 'static>;

/// Scoped panic-hook guard. Install and restore must be caller-serialized.
///
/// While installed, the hook records a sanitized row and, in debug builds,
/// chains the previous hook; release builds suppress it. A normal drop
/// restores the previous hook in every profile.
#[must_use = "the guard restores the previous panic hook when dropped"]
pub struct PanicDiagGuard {
    previous: Option<PreservedHook>,
}

impl PanicDiagGuard {
    /// Open `<log_dir>/panic.log` and install the sanitized hook.
    ///
    /// Debug builds chain the previous hook after recording; release builds
    /// suppress it. The previous hook is retained for restoration either way.
    /// Fail-open: on setup failure no hook is replaced.
    pub fn install(log_dir: &Path) -> Self {
        let Ok(lane) = open_lane(log_dir) else {
            return Self { previous: None };
        };
        let previous: PreservedHook = Arc::from(std::panic::take_hook());
        #[cfg(debug_assertions)]
        let delegate = Arc::clone(&previous);
        std::panic::set_hook(Box::new(move |info: &PanicHookInfo<'_>| {
            record_panic(&lane, info);
            // Debug builds keep the prior report (including host and test
            // hooks); release builds leave only the sanitized record.
            #[cfg(debug_assertions)]
            delegate(info);
        }));
        Self {
            previous: Some(previous),
        }
    }
}

impl Drop for PanicDiagGuard {
    fn drop(&mut self) {
        // Rust forbids replacing a hook from a panicking thread. Leave this
        // hook and its lane installed when dropped during unwinding.
        if std::thread::panicking() {
            return;
        }
        let Some(previous) = self.previous.take() else {
            return;
        };
        std::panic::set_hook(Box::new(move |info: &PanicHookInfo<'_>| {
            previous(info);
        }));
    }
}

/// Best-effort assembly and append of one sanitized panic row.
fn record_panic(lane: &PanicLane, info: &PanicHookInfo<'_>) {
    let (file, line, column) = match info.location() {
        Some(location) => (
            source_basename(location.file()),
            location.line(),
            location.column(),
        ),
        None => (UNKNOWN_SOURCE_FILE, 0, 0),
    };
    let mut row = RowBuffer::new();
    if write_record(
        &mut row,
        SystemTime::now(),
        current_thread_role(),
        file,
        line,
        column,
        classify_payload_type(info.payload()),
    )
    .is_ok()
    {
        let _ = append_bounded(lane, row.as_bytes(), PANIC_FILE_CAP_BYTES);
    }
}

/// Append one bounded row under `cap`.
///
/// The turnstile admits at most one check-and-append per process. The
/// reservation is not returned after a write failure, keeping partial I/O
/// conservative.
fn append_bounded(lane: &PanicLane, row: &[u8], cap: u64) -> bool {
    let Ok(row_len) = u64::try_from(row.len()) else {
        return false;
    };
    if row_len == 0 || row_len > PANIC_ROW_CAP_BYTES as u64 {
        return false;
    }
    let Some(_turn) = AppendTurn::acquire() else {
        return false;
    };
    let disk_len = match lane.file.metadata() {
        Ok(metadata) => metadata.len(),
        Err(_) => return false,
    };
    let start = lane.reserved.load(Ordering::Relaxed).max(disk_len);
    let Some(end) = start.checked_add(row_len) else {
        return false;
    };
    if end > cap {
        return false;
    }
    lane.reserved.store(end, Ordering::Relaxed);
    let mut file = &lane.file;
    file.write_all(row).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::any::Any;
    use std::time::UNIX_EPOCH;

    const CHILD_ENV: &str = "TILER_LOG_PANIC_HOOK_CHILD";
    const CHILD_DIR_ENV: &str = "TILER_LOG_PANIC_HOOK_CHILD_DIR";
    const E2E_TEST_NAME: &str = "panic_hook::tests::panic_hook_end_to_end";
    const PREVIOUS_HOOK_SENTINEL: &str = "previous-panic-hook-sentinel";
    const HEALTHY_SECRET: &str = "panic-payload-secret-must-not-log";
    const AFTER_RESTORE_SECRET: &str = "after-restore-payload-must-not-log";
    const UNWIND_SECRET: &str = "unwind-payload-secret-must-not-log";
    const POST_UNWIND_SECRET: &str = "post-unwind-payload-must-not-log";

    fn test_root(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "tiler-log-panic-hook-{label}-{}-{nanos}",
            std::process::id()
        ))
    }

    fn append_file(path: &Path) -> std::fs::File {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .expect("open test panic log")
    }

    #[cfg(debug_assertions)]
    fn assert_previous_hook_ran(delegated: &AtomicBool, context: &str) {
        assert!(
            delegated.load(Ordering::SeqCst),
            "debug builds must chain the previous hook {context}"
        );
    }

    #[cfg(not(debug_assertions))]
    fn assert_previous_hook_suppressed(delegated: &AtomicBool, context: &str) {
        assert!(
            !delegated.load(Ordering::SeqCst),
            "release builds must suppress the previous hook {context}"
        );
    }

    #[test]
    fn record_matches_the_structured_schema() {
        let mut row = RowBuffer::new();
        write_record(
            &mut row,
            UNIX_EPOCH,
            PanicRole::Renderer,
            "panic_hook.rs",
            214,
            9,
            "string",
        )
        .expect("bounded panic row fits");
        assert_eq!(
            std::str::from_utf8(row.as_bytes()).expect("row is ASCII"),
            "1970-01-01T00:00:00.000Z | ERROR | panic | thread-panic | \
             role=renderer file=panic_hook.rs line=214 col=9 payload=string\n"
        );
    }

    #[test]
    fn closed_vocabularies_are_closed_and_per_thread() {
        set_current_thread_role(PanicRole::Owner);
        assert_eq!(current_thread_role(), PanicRole::Owner);
        let child = std::thread::spawn(current_thread_role)
            .join()
            .expect("role probe thread");
        assert_eq!(child, PanicRole::Other);
        set_current_thread_role(PanicRole::Other);

        let short: &(dyn Any + Send) = &"secret-short";
        let owned: &(dyn Any + Send) = &String::from("secret-owned");
        let other: &(dyn Any + Send) = &42_u32;
        assert_eq!(classify_payload_type(short), "str");
        assert_eq!(classify_payload_type(owned), "string");
        assert_eq!(classify_payload_type(other), "other");
    }

    #[test]
    fn source_basename_is_bounded_ascii_rust_only() {
        assert_eq!(
            source_basename("C:\\repo\\src\\lifecycle.rs"),
            "lifecycle.rs"
        );
        assert_eq!(source_basename("src/panic_hook.rs"), "panic_hook.rs");
        assert_eq!(source_basename("src/not-rust.txt"), "unknown");
        assert_eq!(source_basename("src/na\u{00ef}ve.rs"), "unknown");
        let long = format!("src/{}.rs", "a".repeat(MAX_SOURCE_FILE_BYTES));
        assert_eq!(source_basename(&long), "unknown");
    }

    #[test]
    fn append_lane_is_non_waiting_and_cap_bounded() {
        let root = test_root("cap");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create cap test directory");
        let path = root.join(PANIC_LOG_FILE);
        let row = b"0000\n";
        let lane = PanicLane {
            file: append_file(&path),
            reserved: AtomicU64::new(0),
        };

        // A contended append is skipped, never queued.
        let held = AppendTurn::acquire().expect("turnstile starts free");
        assert!(!append_bounded(&lane, row, 20));
        assert_eq!(lane.file.metadata().expect("metadata").len(), 0);
        drop(held);

        // Four 5-byte rows fill a 20-byte cap; the fifth is refused.
        for _ in 0..4 {
            assert!(append_bounded(&lane, row, 20));
        }
        assert!(!append_bounded(&lane, row, 20));
        assert_eq!(lane.reserved.load(Ordering::Relaxed), 20);
        assert_eq!(lane.file.metadata().expect("metadata").len(), 20);
        drop(lane);

        // A second lane observes the on-disk length, modelling another
        // process opening the same file.
        let path = root.join("second.log");
        let first = PanicLane {
            file: append_file(&path),
            reserved: AtomicU64::new(0),
        };
        assert!(append_bounded(&first, row, 10));
        let second = PanicLane {
            file: append_file(&path),
            reserved: AtomicU64::new(0),
        };
        assert!(append_bounded(&second, row, 10));
        assert!(!append_bounded(&first, row, 10));
        assert_eq!(first.file.metadata().expect("metadata").len(), 10);
        drop(second);
        drop(first);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn setup_failure_is_fail_open() {
        let root = test_root("setup-failure");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create setup-failure directory");
        let blocked = root.join("not-a-directory");
        std::fs::write(&blocked, b"x").expect("create blocking file");

        let guard = PanicDiagGuard::install(&blocked);
        assert!(guard.previous.is_none(), "failed setup installs no hook");
        drop(guard);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn panic_hook_end_to_end() {
        if std::env::var_os(CHILD_ENV).is_some() {
            panic_hook_child();
            return;
        }

        let root = test_root("e2e");
        let _ = std::fs::remove_dir_all(&root);
        let output =
            std::process::Command::new(std::env::current_exe().expect("current test executable"))
                .args(["--exact", E2E_TEST_NAME, "--test-threads=1", "--nocapture"])
                .env(CHILD_ENV, "1")
                .env(CHILD_DIR_ENV, &root)
                .output()
                .expect("run isolated panic-hook child");

        let healthy =
            std::fs::read_to_string(root.join("healthy").join(PANIC_LOG_FILE)).unwrap_or_default();
        let unwind =
            std::fs::read_to_string(root.join("unwind").join(PANIC_LOG_FILE)).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&root);

        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "isolated panic-hook child failed: {}\nstdout:\n{}\nstderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            stderr
        );
        let chained = stderr.matches(PREVIOUS_HOOK_SENTINEL).count();
        #[cfg(debug_assertions)]
        assert_eq!(
            chained, 4,
            "debug builds must chain all four panics through the previous hook:\n{stderr}"
        );
        #[cfg(not(debug_assertions))]
        assert_eq!(
            chained, 1,
            "release builds must suppress the previous hook while a guard owns it; \
             only the restored hook runs:\n{stderr}"
        );
        // Sanitized file capture is profile-independent; only stderr chaining
        // differs between debug and release.
        let healthy_lines: Vec<&str> = healthy.lines().collect();
        assert_eq!(healthy_lines.len(), 1, "one row per panic: {healthy}");
        assert_structured_row(healthy_lines[0]);
        assert_no_paths(&healthy);
        for secret in [HEALTHY_SECRET, AFTER_RESTORE_SECRET] {
            assert!(!healthy.contains(secret), "payload leaked: {secret}");
        }

        let unwind_lines: Vec<&str> = unwind.lines().collect();
        assert_eq!(
            unwind_lines.len(),
            2,
            "unwinding guard must leave the lane installed: {unwind}"
        );
        for line in unwind_lines {
            assert_structured_row(line);
        }
        assert_no_paths(&unwind);
        for secret in [UNWIND_SECRET, POST_UNWIND_SECRET] {
            assert!(!unwind.contains(secret), "payload leaked: {secret}");
        }
    }

    fn panic_hook_child() {
        let root = std::path::PathBuf::from(
            std::env::var_os(CHILD_DIR_ENV).expect("child log root is set"),
        );
        let saved = std::panic::take_hook();
        let delegated = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&delegated);
        std::panic::set_hook(Box::new(move |_| {
            seen.store(true, Ordering::SeqCst);
            eprintln!("{PREVIOUS_HOOK_SENTINEL}");
        }));
        set_current_thread_role(PanicRole::Renderer);

        // Healthy scope: record, optionally chain, then restore on normal drop.
        let guard = PanicDiagGuard::install(&root.join("healthy"));
        let caught = std::panic::catch_unwind(|| std::panic::panic_any(HEALTHY_SECRET));
        assert!(caught.is_err(), "probe panic must unwind");
        #[cfg(debug_assertions)]
        assert_previous_hook_ran(&delegated, "inside a healthy scope");
        #[cfg(not(debug_assertions))]
        assert_previous_hook_suppressed(&delegated, "inside a healthy scope");
        drop(guard);
        delegated.store(false, Ordering::SeqCst);
        let caught = std::panic::catch_unwind(|| {
            std::panic::panic_any(AFTER_RESTORE_SECRET);
        });
        assert!(caught.is_err(), "after-scope panic must unwind");
        assert!(
            delegated.load(Ordering::SeqCst),
            "healthy drop must restore the previous hook in every profile"
        );
        delegated.store(false, Ordering::SeqCst);

        // Guard dropped while unwinding leaves the lane installed.
        let caught = std::panic::catch_unwind(|| {
            let _guard = PanicDiagGuard::install(&root.join("unwind"));
            std::panic::panic_any(UNWIND_SECRET);
        });
        assert!(caught.is_err(), "unwinding panic must unwind");
        #[cfg(debug_assertions)]
        assert_previous_hook_ran(&delegated, "during unwinding");
        #[cfg(not(debug_assertions))]
        assert_previous_hook_suppressed(&delegated, "during unwinding");
        delegated.store(false, Ordering::SeqCst);
        let caught = std::panic::catch_unwind(|| {
            std::panic::panic_any(POST_UNWIND_SECRET);
        });
        assert!(caught.is_err(), "post-unwind panic must unwind");
        #[cfg(debug_assertions)]
        assert_previous_hook_ran(&delegated, "after a panicking drop");
        #[cfg(not(debug_assertions))]
        assert_previous_hook_suppressed(&delegated, "after a panicking drop");

        std::panic::set_hook(saved);
        set_current_thread_role(PanicRole::Other);
    }

    fn assert_structured_row(line: &str) {
        assert!(line.is_ascii(), "panic row must be ASCII: {line}");
        let columns: Vec<&str> = line.split(" | ").collect();
        assert_eq!(columns.len(), 5, "five structured columns: {line}");
        assert!(columns[0].ends_with('Z'), "UTC timestamp: {line}");
        assert_eq!(columns[1], "ERROR");
        assert_eq!(columns[2], "panic");
        assert_eq!(columns[3], "thread-panic");
        let fields: Vec<&str> = columns[4].split(' ').collect();
        assert!(fields.contains(&"role=renderer"), "registered role: {line}");
        assert!(
            fields.contains(&"file=panic_hook.rs"),
            "safe source basename: {line}"
        );
        assert!(
            fields.contains(&"payload=str"),
            "closed payload type: {line}"
        );
        for key in ["line=", "col="] {
            let field = fields
                .iter()
                .copied()
                .find(|field| field.starts_with(key))
                .unwrap_or_else(|| panic!("missing {key}: {line}"));
            let number: u32 = field[key.len()..]
                .parse()
                .unwrap_or_else(|_| panic!("non-numeric {key}: {line}"));
            assert!(number > 0, "numeric {key} from panic location: {line}");
        }
    }

    fn assert_no_paths(text: &str) {
        assert!(
            !text.contains('/') && !text.contains('\\'),
            "panic log must not carry a path: {text}"
        );
    }
}
