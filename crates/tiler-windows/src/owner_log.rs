#![forbid(unsafe_code)]
//! Windows owner logging over the shared `tiler-log` writers.
//!
//! Two lanes, one ownership rule each (see `tiler-log`'s module docs):
//!
//! - **Production routine lane (default run).** One structured
//!   `daemon.log` writer (5 MiB rotation, 5–10 MiB total) under
//!   `%LOCALAPPDATA%\omnitiler\logs\`. Routine lifecycle/status evidence
//!   and core diagnostic records land here as structured records carrying
//!   the bounded opaque-token payload. No per-run files accumulate.
//! - **Opted-in proof lane (`--trace` / `OMNITILER_TRACE=1`).** One
//!   pre-formatted JSON writer (`RawWriter`) at the historical per-run
//!   `run-<creation>.log` path, keeping the exact JSON grammar, the 64 KiB
//!   row cap, and the 16 MiB stop-at-cap file bound that live proof
//!   scripts parse by stable offsets — but asynchronously: producers
//!   enqueue into the shared drop-oldest ring and a single writer thread
//!   owns all file I/O. At the cap the writer emits one `log-capped`
//!   marker and drops later rows; it never creates a `.1` sibling.
//!   Creation still refuses a preexisting path (one owner run never
//!   overwrites another run's file), synchronously at startup only.
//!
//! Hot threads never perform file I/O: routine rows take the in-memory
//! ring briefly, and hook callbacks never log at all. The disabled paths
//! are cheap: with no sink attached core constructs no trace payload, and
//! a non-trace run opens no proof writer.
//!
//! Diagnostic audit (F26): normal-level rows use opaque window tokens and
//! categorical vocabularies, with app identity/pid allowed by decision;
//! titles, content, full paths, SIDs/sessions and raw native handles stay
//! out of normal rows. Trace-only native correlation rows are a separate,
//! explicitly opt-in lane. The sink adds no identity fields of its own.

use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::Value;
#[cfg(windows)]
use std::sync::LazyLock;
use tiler_core::{DiagnosticKind, DiagnosticLevel, DiagnosticRecord, DiagnosticSink};
use tiler_log::panic_hook::PanicDiagGuard;
#[cfg(windows)]
use tiler_log::panic_hook::PanicRole;
use tiler_log::{
    Component, Event, Field, FieldKey, Level, Logger, LoggerHandle, RawWriter, RawWriterHandle,
};

/// Longest single proof row admitted. Bounded diagnostic batches are far
/// below this; an oversized row is replaced by a bounded omission marker.
#[cfg(test)]
const LOG_LINE_CAP_BYTES: usize = tiler_log::RAW_LINE_CAP_BYTES;

/// Resolve the startup level from the same developer switches the broker
/// uses (`OMNITILER_LOG=debug`, legacy `OMNITILER_TRACE=1`) plus the
/// historical Windows `--trace` owner switch.
#[must_use]
pub fn resolve_startup_level(
    cli_trace: bool,
    log_env: Option<&str>,
    trace_env: Option<&str>,
) -> Level {
    if cli_trace
        || log_env.is_some_and(|value| value.eq_ignore_ascii_case("debug"))
        || trace_env == Some("1")
    {
        Level::Debug
    } else {
        Level::Info
    }
}

/// One owner-run logging bundle: the structured daemon writer plus, only in
/// trace mode, the per-run JSON proof writer.
///
/// Cloneable and shared by owner/render/tray producers; clones share one
/// ring and writer thread per lane. The owner holds the handles so
/// shutdown drains and joins both writers; dropping the last clone
/// signals shutdown without joining.
#[derive(Clone)]
pub struct OwnerLog {
    daemon: Logger,
    daemon_path: Option<std::path::PathBuf>,
    proof: Option<RawWriter>,
    proof_path: Option<std::path::PathBuf>,
    // Kept so the shared live level and writer lifetimes outlive clones.
    _keep_alive: Arc<OwnerLogInner>,
}

struct OwnerLogInner {
    daemon_handle: Mutex<Option<LoggerHandle>>,
    proof_handle: Mutex<Option<RawWriterHandle>>,
    panic_guard: Mutex<Option<PanicDiagGuard>>,
}

impl OwnerLog {
    /// Open the production daemon writer plus, when `trace` holds, the
    /// per-run proof writer at `proof_path`.
    ///
    /// The proof file is created synchronously with the historical
    /// refuse-preexisting rule (failing the run on refusal, exactly like
    /// the previous lifecycle writer); the daemon writer opens lazily on
    /// its writer thread. Panic evidence installs into the shared
    /// `panic.log` lane in the daemon directory. Never errors on daemon
    /// unavailability (fail-open inert writer).
    #[cfg(windows)]
    pub fn open(trace: bool, proof_path: Option<&Path>) -> Result<Self, std::io::Error> {
        // The calling thread is the owner thread for every panic record
        // the shared guard captures from here on.
        set_thread_role(PanicRole::Owner);
        let level = resolve_startup_level(
            trace,
            std::env::var("OMNITILER_LOG").ok().as_deref(),
            std::env::var("OMNITILER_TRACE").ok().as_deref(),
        );
        let (daemon, daemon_handle) = Logger::open(tiler_log::Stream::Daemon);
        daemon.set_level(level);

        let (proof, proof_handle) = match (trace, proof_path) {
            (true, Some(path)) => {
                let (writer, handle) = RawWriter::open_json_file_result(path)?;
                (Some(writer), Some(handle))
            }
            _ => (None, None),
        };

        let panic_guard = tiler_log::default_log_dir()
            .ok()
            .map(|dir| PanicDiagGuard::install(&dir));

        let inner = Arc::new(OwnerLogInner {
            daemon_handle: Mutex::new(Some(daemon_handle)),
            proof_handle: Mutex::new(proof_handle),
            panic_guard: Mutex::new(panic_guard),
        });
        let owner = Self {
            daemon,
            proof,
            proof_path: if trace {
                proof_path.map(Path::to_path_buf)
            } else {
                None
            },
            daemon_path: daemon_log_path(),
            _keep_alive: Arc::clone(&inner),
        };
        Ok(owner)
    }

    /// Test/offline seam: open both lanes under an injected directory with
    /// an explicit level and no process-global panic hook. The proof file
    /// follows the same refuse-preexisting rule under `proof_dir`.
    #[cfg(test)]
    pub fn open_in(
        level: Level,
        dir: &Path,
        proof_path: Option<&Path>,
    ) -> Result<Self, std::io::Error> {
        let (daemon, daemon_handle) = Logger::open_in(tiler_log::Stream::Daemon, dir);
        daemon.set_level(level);
        let (proof, proof_handle) = match proof_path {
            Some(path) => {
                let (writer, handle) = RawWriter::open_json_file_result(path)?;
                (Some(writer), Some(handle))
            }
            None => (None, None),
        };
        let inner = Arc::new(OwnerLogInner {
            daemon_handle: Mutex::new(Some(daemon_handle)),
            proof_handle: Mutex::new(proof_handle),
            panic_guard: Mutex::new(None),
        });
        let owner = Self {
            daemon,
            proof,
            daemon_path: Some(dir.join("daemon.log")),
            proof_path: proof_path.map(Path::to_path_buf),
            _keep_alive: Arc::clone(&inner),
        };
        Ok(owner)
    }

    /// Test seam: proof owner at one exact file path (daemon lane under
    /// its parent directory, Debug level). The file is created with the
    /// refuse-preexisting rule; callers shut the owner down before
    /// reading the file. See also [`Self::open_in_append`].
    #[cfg(all(windows, test))]
    pub fn proof_at(path: &Path) -> Self {
        let dir = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        Self::open_in(Level::Debug, dir, Some(path)).expect("test proof owner log")
    }

    /// Test seam like [`Self::open_in`], but an existing proof file is
    /// appended to instead of refused. For fixtures that shut the owner
    /// down to read the log mid-test and then keep logging into the same
    /// file: shut down, read, reassign `open_in_append`, and shut down
    /// again before the next read.
    #[cfg(all(windows, test))]
    pub fn open_in_append(
        level: Level,
        dir: &Path,
        proof_path: Option<&Path>,
    ) -> Result<Self, std::io::Error> {
        let (daemon, daemon_handle) = Logger::open_in(tiler_log::Stream::Daemon, dir);
        daemon.set_level(level);
        let (proof, proof_handle) = match proof_path {
            Some(path) => {
                let (writer, handle) = RawWriter::open_raw_json(path);
                (Some(writer), Some(handle))
            }
            None => (None, None),
        };
        let inner = Arc::new(OwnerLogInner {
            daemon_handle: Mutex::new(Some(daemon_handle)),
            proof_handle: Mutex::new(proof_handle),
            panic_guard: Mutex::new(None),
        });
        Ok(Self {
            daemon,
            daemon_path: Some(dir.join("daemon.log")),
            proof,
            proof_path: proof_path.map(Path::to_path_buf),
            _keep_alive: Arc::clone(&inner),
        })
    }

    /// Disabled handle for seams constructed outside a guarded run (direct
    /// test fixtures, detached pager/tray constructions): records are
    /// dropped, level changes are local no-ops, and no file is touched.
    #[cfg(test)]
    #[must_use]
    pub fn disabled() -> Self {
        let (daemon, handle) = Logger::inert();
        drop(handle);
        Self {
            daemon,
            daemon_path: None,
            proof: None,
            proof_path: None,
            _keep_alive: Arc::new(OwnerLogInner {
                daemon_handle: Mutex::new(None),
                proof_handle: Mutex::new(None),
                panic_guard: Mutex::new(None),
            }),
        }
    }

    /// Current live daemon threshold.
    #[must_use]
    pub fn level(&self) -> Level {
        self.daemon.level()
    }

    /// Change the live threshold; clones share the one `Logger` atomic, so
    /// tray/pager producers, the core diagnostic sink, and the structured
    /// gate all observe it on their next record.
    pub fn set_level(&self, level: Level) {
        self.daemon.set_level(level);
    }

    /// Whether this handle carries a proof writer.
    #[must_use]
    pub fn has_proof(&self) -> bool {
        self.proof.is_some()
    }

    /// Append one already-formatted JSON proof row (trace lane only).
    /// Best-effort: dropped when no proof writer is open.
    pub fn append_proof_line(&self, line: &str) {
        if let Some(writer) = &self.proof {
            writer.write_line(line);
        }
    }

    /// Append one JSON proof row (trace lane only), serializing first.
    /// Serialization failure degrades to the bounded marker row, never a
    /// panic.
    pub fn append_proof_json(&self, value: &Value) {
        let line = match serde_json::to_string(value) {
            Ok(line) => line,
            Err(_) => "{\"event\":\"log-serialize-failed\"}".to_owned(),
        };
        self.append_proof_line(&line);
    }

    /// Emit one routine lifecycle/status row to the daemon stream. The row
    /// is the already-built opaque-token JSON object; it is carried as the
    /// `payload` field of a structured `daemon` record so no routine
    /// evidence is dropped by the closed field-key vocabulary, while the
    /// production caps (4 KiB formatted line, drop-oldest ring, rotation)
    /// apply unchanged.
    pub fn append_routine_json(&self, value: &Value) {
        let line = match serde_json::to_string(value) {
            Ok(line) => line,
            Err(_) => "{\"event\":\"log-serialize-failed\"}".to_owned(),
        };
        self.daemon.log(
            Level::Info,
            Component::Daemon,
            Event::WorldCall,
            &[Field::text(FieldKey::Payload, &line)],
        );
    }

    /// Emit one routine plain-text row (legacy spike/dev lines) to the
    /// daemon stream as a payload-carrying record.
    #[cfg(windows)]
    pub fn append_routine_line(&self, line: &str) {
        self.daemon.log(
            Level::Info,
            Component::Daemon,
            Event::WorldCall,
            &[Field::text(FieldKey::Payload, line)],
        );
    }

    /// Route one already-formatted row to the lane this run selected:
    /// the proof writer in trace mode, the daemon routine lane otherwise.
    /// Lifecycle/status evidence stays observable in both modes without
    /// opening files a default run does not need.
    #[cfg(windows)]
    pub fn append_line(&self, line: &str) {
        if self.has_proof() {
            self.append_proof_line(line);
        } else {
            self.append_routine_line(line);
        }
    }

    /// Route one JSON row like [`Self::append_line`], serializing first.
    #[cfg(windows)]
    pub fn append_value(&self, value: &Value) {
        if self.has_proof() {
            self.append_proof_json(value);
        } else {
            self.append_routine_json(value);
        }
    }

    /// Reported log path for ready/run-end records: the proof file in
    /// trace mode, the shared daemon log otherwise.
    #[must_use]
    pub fn reported_path(&self) -> Option<std::path::PathBuf> {
        if let Some(path) = &self.proof_path {
            return Some(path.clone());
        }
        match &self.daemon_path {
            Some(path) => Some(path.clone()),
            None => daemon_log_path(),
        }
    }

    /// Drain both writers, flush, join, then restore the panic hook.
    /// Called on every guarded-run return path; safe to call once.
    pub fn shutdown(&self) {
        if let Ok(mut guard) = self._keep_alive.proof_handle.lock()
            && let Some(handle) = guard.take()
        {
            handle.shutdown();
        }
        if let Ok(mut guard) = self._keep_alive.daemon_handle.lock()
            && let Some(handle) = guard.take()
        {
            handle.shutdown();
        }
        if let Ok(mut guard) = self._keep_alive.panic_guard.lock()
            && let Some(guard) = guard.take()
        {
            drop(guard);
        }
    }
}

/// Core diagnostic sink forwarding each record to the daemon stream.
///
/// `debug_enabled` reads the shared live level on every call, so the
/// existing live toggle gates core trace formatting with no restart and no
/// cached flag: at the default level core constructs no trace payload at
/// all, while `Warn` refusal records pass the live gate whenever a sink
/// is attached. Records are `core` component rows whose single `payload`
/// field carries core's already-sanitized, bounded single-line evidence
/// verbatim (percent-escaped by `tiler-log` into one decodable value).
pub struct DaemonDiagnosticSink<'a> {
    log: &'a OwnerLog,
}

impl<'a> DaemonDiagnosticSink<'a> {
    pub fn new(log: &'a OwnerLog) -> Self {
        Self { log }
    }
}

impl DiagnosticSink for DaemonDiagnosticSink<'_> {
    fn debug_enabled(&self) -> bool {
        Level::Debug.is_enabled(self.log.level())
    }

    fn emit(&mut self, record: DiagnosticRecord<'_>) {
        let level = match record.level {
            DiagnosticLevel::Warn => Level::Warn,
            DiagnosticLevel::Info => Level::Info,
            DiagnosticLevel::Debug => Level::Debug,
        };
        let event = match record.kind {
            DiagnosticKind::CommandRefused => Event::CommandRefused,
            DiagnosticKind::CommandNoEffect => Event::CommandNoEffect,
            DiagnosticKind::ResumeProofRefused => Event::ResumeProofRefused,
            DiagnosticKind::ResizeRefused => Event::ResizeRefused,
            DiagnosticKind::FocusTrace
            | DiagnosticKind::SettlementTrace
            | DiagnosticKind::DragPreviewTrace
            | DiagnosticKind::RetainedStateTrace => Event::WorldCall,
        };
        self.log.daemon.log(
            level,
            Component::Core,
            event,
            &[Field::text(FieldKey::Payload, record.fields)],
        );
    }
}

/// Register the current thread's panic role under the shared closed
/// vocabulary (owner main thread, renderer, log writer, worker). Host
/// adapters call this once at thread startup; the hook never reads a
/// thread name.
#[cfg(windows)]
pub fn set_thread_role(role: PanicRole) {
    tiler_log::panic_hook::set_current_thread_role(role);
}

#[cfg(windows)]
static OWNER_SINGLETON: LazyLock<Mutex<Option<OwnerLog>>> = LazyLock::new(|| Mutex::new(None));

#[cfg(windows)]
fn owner_singleton() -> &'static Mutex<Option<OwnerLog>> {
    &OWNER_SINGLETON
}

/// Installed current-process owner log, if a guarded run opened one.
/// Producers that run off the owner thread (tray/pager) take this cheap
/// clone; seams outside a guarded run get `None` and drop their records.
#[cfg(windows)]
#[must_use]
pub fn installed() -> Option<OwnerLog> {
    owner_singleton()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .cloned()
}

#[cfg(windows)]
fn install_singleton(owner: OwnerLog) {
    let mut guard = owner_singleton()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *guard = Some(owner);
}

#[cfg(windows)]
fn take_singleton() -> Option<OwnerLog> {
    owner_singleton()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
}

/// Open the current-process owner log bundle for one guarded run.
///
/// `trace` selects the level and the proof lane; `proof_path` is the
/// per-run file (required in trace mode). Refuses a preexisting proof path
/// exactly like the previous lifecycle writer. Installs the shared panic
/// guard in the daemon directory. The returned handle's clones are the
/// producer handles threaded through the run.
#[cfg(windows)]
pub fn open_owner_log(trace: bool, proof_path: Option<&Path>) -> Result<OwnerLog, std::io::Error> {
    let owner = OwnerLog::open(trace, proof_path)?;
    install_singleton(owner.clone());
    Ok(owner)
}

/// Drain/join both writers and restore the panic hook; clears the
/// installed singleton so late producers drop their records.
#[cfg(windows)]
pub fn shutdown_owner_log() {
    if let Some(owner) = take_singleton() {
        owner.shutdown();
    }
}

/// Shared daemon log path (`%LOCALAPPDATA%\omnitiler\logs\daemon.log` on
/// Windows), when the default directory resolves.
#[must_use]
pub fn daemon_log_path() -> Option<std::path::PathBuf> {
    tiler_log::default_log_dir()
        .ok()
        .map(|dir| tiler_log::Stream::Daemon.path_in(&dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn test_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("omnitiler-log-sink-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("sink log dir");
        dir
    }

    #[test]
    fn proof_writer_keeps_json_grammar_caps_and_refuses_reuse() {
        let dir = test_dir("proof");
        let proof_path = dir.join("run-1.log");
        let owner =
            OwnerLog::open_in(Level::Debug, &dir, Some(&proof_path)).expect("open proof owner");
        owner.append_proof_json(&serde_json::json!({"event": "probe", "tick": 7}));
        owner.append_proof_line("plain proof row");
        owner.shutdown();

        let text = std::fs::read_to_string(&proof_path).expect("read proof");
        let mut lines = text.lines();
        let first: Value =
            serde_json::from_str(lines.next().expect("first row")).expect("proof row stays JSONL");
        assert_eq!(first["event"], serde_json::json!("probe"));
        assert_eq!(first["tick"], serde_json::json!(7));
        assert_eq!(lines.next(), Some("plain proof row"));

        // One-run rule: the same path refuses a second owner.
        assert!(OwnerLog::open_in(Level::Debug, &dir, Some(&proof_path)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn proof_writer_omits_oversized_row_with_parseable_marker() {
        let dir = test_dir("oversized");
        let proof_path = dir.join("run-2.log");
        let owner =
            OwnerLog::open_in(Level::Debug, &dir, Some(&proof_path)).expect("open proof owner");
        let oversized = "x".repeat(LOG_LINE_CAP_BYTES + 1);
        owner.append_proof_line(&oversized);
        owner.shutdown();

        let text = std::fs::read_to_string(&proof_path).expect("read proof");
        let marker: Value = serde_json::from_str(text.trim_end()).expect("marker parses");
        assert_eq!(marker["event"], serde_json::json!("log-line-omitted"));
        assert_eq!(
            marker["bytes"],
            serde_json::json!(LOG_LINE_CAP_BYTES + 1),
            "the marker names the rejected size, never the content"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn daemon_routine_rows_land_structured_and_core_sink_gates_live() {
        let dir = test_dir("daemon");
        let owner = OwnerLog::open_in(Level::Info, &dir, None).expect("open daemon owner");
        owner.append_routine_json(&serde_json::json!({"event": "run-start", "mode": "product"}));
        let mut sink = DaemonDiagnosticSink::new(&owner);
        assert!(!sink.debug_enabled(), "Info threshold disables core traces");
        sink.emit(DiagnosticRecord {
            level: DiagnosticLevel::Warn,
            kind: DiagnosticKind::CommandRefused,
            fields: "req=c-1 op=resize subject=w-1",
        });
        let clone = owner.clone();
        clone.set_level(Level::Debug);
        assert!(sink.debug_enabled(), "live toggle enables core traces");
        assert_eq!(owner.level(), Level::Debug);
        clone.set_level(Level::Info);
        assert!(!sink.debug_enabled(), "live toggle disables core traces");
        owner.shutdown();

        let text = std::fs::read_to_string(dir.join("daemon.log")).expect("read daemon");
        assert!(
            text.contains(" | INFO  | daemon | world-call | payload="),
            "{text}"
        );
        assert!(text.contains("run-start"), "{text}");
        assert!(
            text.contains(" | WARN  | core | command-refused | payload="),
            "{text}"
        );
        assert!(text.contains("op%3Dresize"), "{text}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn startup_level_resolution_keeps_trace_switches_and_defaults_info() {
        // Default run: Info, so core Debug traces construct no payload.
        assert_eq!(resolve_startup_level(false, None, None), Level::Info);
        assert_eq!(
            resolve_startup_level(false, Some("warn"), Some("0")),
            Level::Info
        );
        // Each opt-in switch alone selects Debug (proof lane + traces).
        assert_eq!(resolve_startup_level(true, None, None), Level::Debug);
        assert_eq!(
            resolve_startup_level(false, Some("debug"), None),
            Level::Debug
        );
        assert_eq!(
            resolve_startup_level(false, Some("DEBUG"), None),
            Level::Debug
        );
        assert_eq!(resolve_startup_level(false, None, Some("1")), Level::Debug);
        // Near-misses stay at the default: the legacy trace switch is exact.
        assert_eq!(
            resolve_startup_level(false, None, Some("true")),
            Level::Info
        );
    }

    #[test]
    fn default_owner_has_no_proof_lane_and_reports_daemon_path() {
        let dir = test_dir("default-lane");
        let owner = OwnerLog::open_in(Level::Info, &dir, None).expect("open daemon owner");
        assert!(!owner.has_proof(), "a default run opens no per-run file");
        assert_eq!(
            owner.reported_path().expect("daemon path resolves"),
            dir.join("daemon.log")
        );
        owner.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disabled_handle_drops_without_files() {
        let owner = OwnerLog::disabled();
        owner.append_proof_json(&serde_json::json!({"event": "probe"}));
        owner.append_routine_json(&serde_json::json!({"event": "probe"}));
        assert!(!owner.has_proof());
    }
}
