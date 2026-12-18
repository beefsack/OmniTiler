#![forbid(unsafe_code)]
use super::*;

use super::owner_work::OwnerWorkGuard;

/// Process-relative monotonic start for the `mono_ms` stamp below.
static LOG_START: OnceLock<Instant> = OnceLock::new();

/// Milliseconds since the first tiling log row of this process. Common
/// monotonic time across normal log records; ticks order work, this measures
/// delays. Never overwrites an existing field.
pub(crate) fn log_mono_ms() -> u64 {
    LOG_START
        .get_or_init(Instant::now)
        .elapsed()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

/// Trace-only monotonic-to-wall calibration sample: one Unix-ms reading
/// bracketed by `log_mono_ms` lower/upper bounds on the shared log
/// basis, for the daemon `tile-start` row. A live fixture records its
/// own controller UTC around daemon start and proves the daemon
/// interval against this bracket with margin; consumer code must error
/// when the calibration is absent rather than guess an offset. `None`
/// only when the wall clock reads before the Unix epoch. Std
/// `SystemTime` only: no new FFI, no clock when trace is off (callers
/// gate on trace).
pub(crate) fn wall_clock_calibration() -> Option<(u64, u64, u64)> {
    let lo = log_mono_ms();
    let unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis()
        .min(u128::from(u64::MAX)) as u64;
    let hi = log_mono_ms();
    Some((lo, unix_ms, hi))
}

pub(super) fn log_json_at(owner: &crate::owner_log::OwnerLog, mut value: serde_json::Value) {
    if let Some(row) = value.as_object_mut()
        && row.get("mono_ms").is_none()
    {
        row.insert("mono_ms".to_owned(), serde_json::json!(log_mono_ms()));
    }
    owner.append_value(&value);
}

/// Fresh-border refresh (foreground query plus overlay presentation together)
/// with trace-only timing into the owner-work guard. `refresh_active_border`
/// itself is unchanged: no paint-API signature churn.
pub(super) fn refresh_border_timed(
    state: &mut TileLoop,
    me: &ProcessIdentity,
    fulls: &[Rect],
    guard: &mut OwnerWorkGuard<'_>,
) {
    if guard.timing_active() {
        let started = Instant::now();
        refresh_active_border(state, me, fulls);
        guard.add_border_refresh(started.elapsed());
    } else {
        refresh_active_border(state, me, fulls);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn temp_log(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("omnitiler-trace-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("trace log dir");
        dir.join("run.log")
    }

    #[test]
    fn wall_clock_calibration_brackets_one_unix_reading() {
        let unix_ms_of = |at: std::time::SystemTime| {
            at.duration_since(std::time::UNIX_EPOCH)
                .expect("wall clock after epoch")
                .as_millis() as u64
        };
        let before = unix_ms_of(std::time::SystemTime::now());
        let (lo, unix_ms, hi) = wall_clock_calibration().expect("calibration sample");
        let after = unix_ms_of(std::time::SystemTime::now());
        assert!(lo <= hi, "mono bracket ordered: {lo}..{hi}");
        assert!(
            before <= unix_ms && unix_ms <= after,
            "unix reading inside surrounding reads: {before} <= {unix_ms} <= {after}"
        );
        // Same basis as the log stamp: the bracket sits on the shared
        // process-relative clock, never a wall-derived value.
        assert!(hi >= log_mono_ms().saturating_sub(1));
    }

    #[test]
    fn trace_log_json_injects_mono_ms_and_writes_one_row() {
        let path = temp_log("mono");
        let owner = crate::owner_log::OwnerLog::proof_at(&path);
        log_json_at(&owner, serde_json::json!({"event": "probe"}));
        owner.shutdown();
        let text = std::fs::read_to_string(&path).expect("read log");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 1);
        let value: serde_json::Value = serde_json::from_str(lines[0]).expect("row parses");
        assert_eq!(value["event"], serde_json::json!("probe"));
        assert!(value["mono_ms"].is_u64(), "common clock stamp is present");
        let _ = std::fs::remove_dir_all(path.parent().expect("parent"));
    }

    /// Diagnostic audit: every run-log append site shares the bounded sink.
    /// A new direct append-mode open fails here unless it is the sink itself
    /// or a test-only fixture, which keeps the F26 bound from regressing.
    #[test]
    fn trace_run_log_append_sites_share_the_bounded_sink() {
        let needle = concat!(".append", "(true)");
        fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    collect(&path, out);
                } else if path
                    .extension()
                    .and_then(std::ffi::OsStr::to_str)
                    .is_some_and(|ext| ext == "rs")
                {
                    out.push(path);
                }
            }
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        collect(&root, &mut files);
        let mut direct = Vec::new();
        for path in files {
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            if !text.contains(needle) {
                continue;
            }
            let relative = path
                .strip_prefix(&root)
                .unwrap_or(path.as_path())
                .to_string_lossy()
                .replace('\\', "/");
            let test_fixture = relative
                .rsplit('/')
                .next()
                .is_some_and(|name| name.starts_with("tests_"));
            if relative != "owner_log.rs" && !test_fixture {
                direct.push(relative);
            }
        }
        assert!(
            direct.is_empty(),
            "unbounded run-log append sites bypass owner_log: {direct:?}"
        );
    }

    /// Diagnostic audit: these rows identify windows by opaque token only.
    /// App identity and pid are allowed by decision, but these rows need
    /// neither; titles, content, paths, SIDs/sessions and raw native handles
    /// never appear in them. Trace-only native correlation rows are the
    /// separate opt-in lane documented in `owner_log.rs`.
    #[test]
    fn trace_normal_diagnostic_payloads_stay_redacted() {
        let payloads = [
            crate::tiling_sys::visibility_diag::reveal_log_line(
                7,
                "op-1",
                Some("w1"),
                "revealed",
                Some("hide-claim"),
                None,
                12,
            ),
            crate::tiling_sys::visibility_diag::hide_log_line(
                7,
                "op-1",
                Some("w1"),
                "hidden",
                None,
                false,
                12,
            ),
            crate::tiling_sys::adoption_baseline::trace_line(
                "w1",
                crate::tiling_sys::adoption_baseline::CaptureOutcome::Captured,
            ),
            crate::panic_diag::panic_event("owner", "trace.rs", Some(1), Some(2), "str"),
        ];
        for value in payloads {
            let line = serde_json::to_string(&value).expect("payload serializes");
            let lower = line.to_ascii_lowercase();
            for forbidden in [
                "hwnd",
                "handle",
                "title",
                "content",
                "exe_path",
                "full_path",
                "user_sid",
                "session_id",
                "creation",
                "pid",
            ] {
                assert!(
                    !lower.contains(forbidden),
                    "diagnostic payload leaks {forbidden}: {line}"
                );
            }
        }
    }
}
