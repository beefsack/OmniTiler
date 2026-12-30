//! Per-serving structured logging for the planner broker.
//!
//! One [`BrokerSession`] owns the single [`Logger`] writer for a serving
//! lifetime, its drain handle, and the matching [`PanicDiagGuard`]. Producers
//! receive cheap cloned [`BrokerLog`] handles through the endpoint; there is
//! no process-global logger or level. Tests inject a private directory and may
//! run in parallel without sharing a writer, level, or panic hook.
//!
//! Records carry only closed tokens and safe counters. Owner-signal skips use
//! `op`/`outcome`/`reason`; persistence uses `subject`/`op`/`outcome`/`reason`
//! plus one numeric `count`. Correlations, client ids, paths, bus names, and
//! arbitrary error strings are never passed. Core diagnostic records are the
//! sole payload exception: one `payload` field carrying core's sanitized,
//! bounded line (see [`BrokerDiagnosticSink`]).

use std::fmt;
use std::path::Path;

use tiler_core::{DiagnosticKind, DiagnosticLevel, DiagnosticRecord, DiagnosticSink};
use tiler_log::panic_hook::PanicDiagGuard;
use tiler_log::{Component, Event, Field, FieldKey, Level, Logger, LoggerHandle, Stream};

use crate::host::ServiceSelection;

/// Environment variable opting the broker into DEBUG at startup.
pub(crate) const LOG_LEVEL_ENV: &str = "OMNITILER_LOG";

/// Transitional legacy alias; `1` opts into DEBUG.
pub(crate) const LEGACY_TRACE_ENV: &str = "OMNITILER_TRACE";

/// Resolve the startup threshold from developer switches.
///
/// `--debug` and `OMNITILER_LOG=debug` (ASCII case-insensitive) opt in; the
/// legacy `OMNITILER_TRACE=1` alias is accepted during the transition. Every
/// other value, and every normal restart, starts at [`Level::Info`].
pub(crate) fn resolve_startup_level(
    cli_debug: bool,
    log_env: Option<&str>,
    trace_env: Option<&str>,
) -> Level {
    if cli_debug
        || log_env.is_some_and(|value| value.eq_ignore_ascii_case("debug"))
        || trace_env == Some("1")
    {
        Level::Debug
    } else {
        Level::Info
    }
}

/// Closed fatal-serving reasons; never an arbitrary error string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BrokerFault {
    /// The session bus connection could not be opened.
    SessionBusUnavailable,
    /// The planner object, name, or ordered observer could not be published.
    PublicationFailed,
    /// The serving connection closed under the receive loop.
    ServingConnectionClosed,
    /// The ordered message stream ended.
    ReceiveEnded,
    /// The planner bus name was lost.
    NameLost,
    /// The ordered receive thread panicked.
    ReceiveThreadPanicked,
}

impl BrokerFault {
    const fn reason(self) -> &'static str {
        match self {
            Self::SessionBusUnavailable => "session-bus-unavailable",
            Self::PublicationFailed => "publication-failed",
            Self::ServingConnectionClosed => "connection-closed",
            Self::ReceiveEnded => "receive-ended",
            Self::NameLost => "name-lost",
            Self::ReceiveThreadPanicked => "receive-thread-panicked",
        }
    }
}

/// Cheap cloneable producer handle sharing one serving-lifetime writer.
///
/// An endpoint constructed outside a [`BrokerSession`] carries the disabled
/// handle: records are dropped and level changes are local no-ops, which keeps
/// direct object-server test seams free of file I/O.
#[derive(Clone, Default)]
pub(crate) struct BrokerLog {
    logger: Option<Logger>,
}

impl fmt::Debug for BrokerLog {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BrokerLog")
            .field("enabled", &self.logger.is_some())
            .finish()
    }
}

impl BrokerLog {
    /// Current live threshold; the disabled handle reports the default.
    pub(crate) fn level(&self) -> Level {
        self.logger.as_ref().map_or(Level::DEFAULT, Logger::level)
    }

    /// Change the live threshold without restarting.
    pub(crate) fn set_level(&self, level: Level) {
        if let Some(logger) = &self.logger {
            logger.set_level(level);
        }
    }

    /// Emit one record through this instance's writer and live level gate.
    pub(crate) fn log(&self, level: Level, event: Event, fields: &[Field<'_>]) {
        if let Some(logger) = &self.logger {
            logger.log(level, Component::Broker, event, fields);
        }
    }

    /// Emit one record as the `core` component through the same writer
    /// and live level gate (core diagnostic sink records).
    pub(crate) fn log_core(&self, level: Level, event: Event, fields: &[Field<'_>]) {
        if let Some(logger) = &self.logger {
            logger.log(level, Component::Core, event, fields);
        }
    }

    /// One lifecycle record for this serving lifetime.
    pub(crate) fn session_started(&self, selection: ServiceSelection) {
        let fields = [
            Field::text(FieldKey::Version, env!("CARGO_PKG_VERSION")),
            Field::text(FieldKey::Host, selection.host.host.token()),
            Field::text(FieldKey::Reason, selection.host.reason.token()),
        ];
        self.log(Level::Info, Event::SessionStarted, &fields);
    }

    /// Terminal record after the serving loop returns. `reason` is the closed
    /// `normal` or `closed` token; the specific fault has its own record.
    pub(crate) fn session_stopped(&self, reason: &'static str) {
        let fields = [Field::text(FieldKey::Reason, reason)];
        self.log(Level::Info, Event::SessionStopped, &fields);
    }

    /// Closed fatal-serving reason, never an arbitrary error.
    pub(crate) fn broker_fault(&self, fault: BrokerFault) {
        let fields = [Field::text(FieldKey::Reason, fault.reason())];
        self.log(Level::Error, Event::BrokerFault, &fields);
    }

    /// A daemon owner signal was skipped before it could change state.
    pub(crate) fn owner_signal_skipped(&self, reason: &'static str) {
        let fields = [
            Field::text(FieldKey::Op, "owner-signal"),
            Field::text(FieldKey::Outcome, "skipped"),
            Field::text(FieldKey::Reason, reason),
        ];
        self.log(Level::Warn, Event::BrokerFault, &fields);
    }

    /// Terminal persistence outcome. `subject` is `intent` or `preimage`;
    /// `count` is the primary safe counter (stored for writes, returned for
    /// reads). No correlation, sender, payload, path, or error is accepted.
    pub(crate) fn persistence_outcome(
        &self,
        subject: &'static str,
        op: &'static str,
        outcome: &'static str,
        count: Option<usize>,
        reason: Option<&'static str>,
    ) {
        let level = match outcome {
            "ok" | "stored" => Level::Debug,
            "degraded" | "unavailable" => Level::Warn,
            _ => Level::Info,
        };
        let mut fields = [
            Field::text(FieldKey::Op, op),
            Field::text(FieldKey::Subject, subject),
            Field::text(FieldKey::Outcome, outcome),
            Field::text(FieldKey::Reason, ""),
            Field::text(FieldKey::Count, ""),
        ];
        let mut len = 3;
        if let Some(reason) = reason {
            fields[len] = Field::text(FieldKey::Reason, reason);
            len += 1;
        }
        if let Some(count) = &count {
            fields[len] = Field::display(FieldKey::Count, count);
            len += 1;
        }
        self.log(level, Event::PersistenceOutcome, &fields[..len]);
    }
}

/// Core diagnostic sink for one prepared capture run. Forwards each core
/// record to this serving lifetime's tiler-log writer as a `core` record
/// whose single `payload` field carries core's already-sanitized,
/// bounded single-line evidence verbatim (percent-escaped by `tiler-log`
/// into one decodable value, so no resize/refusal context is dropped by
/// closed field-key vocabulary). There is no stderr mirror:
/// unstructured process stderr stays with the launcher's fixed
/// stderr log, while core diagnostics live only in this serving
/// lifetime's structured stream as `payload` values.
///
/// `debug_enabled` reads the shared live level on every call, so the
/// existing live log-level toggle gates core trace formatting with no
/// restart and no cached flag: at the default level core constructs no
/// trace payload at all, while `Warn` refusal records pass the live
/// gate whenever a sink is attached. A disabled handle (no session
/// writer) drops the tiler-log record.
pub(crate) struct BrokerDiagnosticSink<'a> {
    log: &'a BrokerLog,
}

impl<'a> BrokerDiagnosticSink<'a> {
    pub(crate) fn new(log: &'a BrokerLog) -> Self {
        Self { log }
    }
}

impl DiagnosticSink for BrokerDiagnosticSink<'_> {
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
        // Refused commands intentionally produce two records, both kept:
        // this core `WARN core command-refused payload=` (bounded refusal
        // evidence) and the broker's `INFO broker command-refused`
        // (gen/cmdseq/reason correlation, see world_broker/capture.rs).
        // Their fields do not overlap.
        self.log.log_core(
            level,
            event,
            &[Field::text(FieldKey::Payload, record.fields)],
        );
    }
}

/// Owning lifecycle for one serving lifetime's broker stream.
///
/// Opening installs the panic guard in the same resolved directory as the
/// stream, unless the caller is a test that must not mutate the process-wide
/// panic hook. [`Self::finish`] drains and joins the writer before restoring
/// the previous panic hook.
pub(crate) struct BrokerSession {
    log: BrokerLog,
    writer: Option<LoggerHandle>,
    panic_guard: Option<PanicDiagGuard>,
}

impl BrokerSession {
    /// Production lifetime: resolve the level from the developer switches and
    /// install the panic guard before serving.
    pub(crate) fn start(selection: ServiceSelection, dir: Option<&Path>) -> Self {
        let log_env = std::env::var(LOG_LEVEL_ENV).ok();
        let trace_env = std::env::var(LEGACY_TRACE_ENV).ok();
        let level =
            resolve_startup_level(selection.debug, log_env.as_deref(), trace_env.as_deref());
        Self::open(level, dir, true)
    }

    /// Test lifetime with an injected directory. Tests pass
    /// `install_guard = false`; the child-process probe installs it.
    #[cfg(test)]
    pub(crate) fn start_test(level: Level, dir: &Path, install_guard: bool) -> Self {
        Self::open(level, Some(dir), install_guard)
    }

    fn open(level: Level, dir: Option<&Path>, install_guard: bool) -> Self {
        let resolved = dir
            .map(Path::to_path_buf)
            .or_else(|| tiler_log::default_log_dir().ok());
        let Some(dir) = resolved else {
            // No writable location: keep a fail-open inert logger so the
            // startup and live level still exist for this serving lifetime.
            let (logger, writer) = Logger::open(Stream::Broker);
            logger.set_level(level);
            return Self {
                log: BrokerLog {
                    logger: Some(logger),
                },
                writer: Some(writer),
                panic_guard: None,
            };
        };
        let (logger, writer) = Logger::open_in(Stream::Broker, &dir);
        logger.set_level(level);
        let panic_guard = install_guard.then(|| PanicDiagGuard::install(&dir));
        Self {
            log: BrokerLog {
                logger: Some(logger),
            },
            writer: Some(writer),
            panic_guard,
        }
    }

    /// Producer handle for this lifetime. Clones share one writer and level.
    pub(crate) fn log(&self) -> BrokerLog {
        self.log.clone()
    }

    /// Drain queued records, flush, join the writer, then restore the previous
    /// panic hook. Called on every serving return path.
    pub(crate) fn finish(self) {
        let Self {
            log,
            writer,
            panic_guard,
        } = self;
        if let Some(writer) = writer {
            writer.shutdown();
        }
        drop(log);
        drop(panic_guard);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::PathBuf;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::host::{Host, HostReason};

    const PANIC_CHILD_ENV: &str = "OMNITILER_TEST_PANIC_LOG_CHILD_DIR";

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let unique = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "omnitiler-broker-log-{}-{unique}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).expect("create broker log test dir");
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn selection(debug: bool) -> ServiceSelection {
        ServiceSelection {
            host: crate::host::HostSelection::new(Host::Kde, HostReason::Explicit),
            debug,
        }
    }

    fn read(dir: &Path, file: &str) -> String {
        std::fs::read_to_string(dir.join(file)).unwrap_or_default()
    }

    fn open_test_session(dir: &Path) -> BrokerSession {
        BrokerSession::start_test(Level::Info, dir, false)
    }

    fn probe_fields() -> [Field<'static>; 1] {
        [Field::text(FieldKey::Mode, "probe")]
    }

    #[test]
    fn startup_level_honours_cli_env_and_legacy_alias() {
        assert_eq!(resolve_startup_level(false, None, None), Level::Info);
        assert_eq!(
            resolve_startup_level(false, Some("debug"), None),
            Level::Debug
        );
        assert_eq!(
            resolve_startup_level(false, Some("DEBUG"), None),
            Level::Debug
        );
        assert_eq!(
            resolve_startup_level(false, Some("info"), None),
            Level::Info
        );
        assert_eq!(resolve_startup_level(false, None, Some("1")), Level::Debug);
        assert_eq!(resolve_startup_level(false, None, Some("0")), Level::Info);
        assert_eq!(resolve_startup_level(true, None, None), Level::Debug);
        assert_eq!(
            resolve_startup_level(true, Some("info"), Some("0")),
            Level::Debug
        );
    }

    #[test]
    fn session_started_and_stopped_drain_on_finish() {
        let dir = TestDir::new();
        let session = open_test_session(&dir.0);
        session.log().session_started(selection(false));
        session.log().session_stopped("normal");
        session.finish();

        let text = read(&dir.0, Stream::Broker.file_name());
        assert!(
            text.contains(" | INFO  | broker | session-started | version="),
            "{text}"
        );
        assert!(text.contains("host=kde"), "{text}");
        assert!(!text.contains("mode="), "{text}");
        assert!(text.contains("reason=explicit"), "{text}");
        assert!(
            text.contains(" | INFO  | broker | session-stopped | reason=normal"),
            "{text}"
        );
    }

    #[test]
    fn level_change_is_live_and_a_new_session_resets_to_info() {
        let dir = TestDir::new();
        let session = open_test_session(&dir.0);
        let log = session.log();
        log.log(Level::Debug, Event::WorldCall, &probe_fields());
        log.set_level(Level::Debug);
        assert_eq!(log.level(), Level::Debug);
        log.log(Level::Debug, Event::WorldCall, &probe_fields());
        session.finish();

        let restarted = open_test_session(&dir.0);
        assert_eq!(restarted.log().level(), Level::Info);
        restarted
            .log()
            .log(Level::Debug, Event::WorldCall, &probe_fields());
        restarted.finish();

        let text = read(&dir.0, Stream::Broker.file_name());
        assert_eq!(
            text.matches("| DEBUG | broker | world-call | mode=probe")
                .count(),
            1,
            "{text}"
        );
    }

    #[test]
    fn resize_refused_reaches_broker_log_as_core_warn() {
        let dir = TestDir::new();
        let session = open_test_session(&dir.0);
        let log = session.log();
        let mut sink = BrokerDiagnosticSink::new(&log);
        sink.emit(DiagnosticRecord {
            level: DiagnosticLevel::Warn,
            kind: DiagnosticKind::ResizeRefused,
            fields: "omnitiler:resize-refused req=r1 op=resize subject=win-1 dir=right mode=outwards press=0 internal=unchanged wire=operation-refused rowsTotal=2",
        });
        session.finish();

        let text = read(&dir.0, Stream::Broker.file_name());
        assert!(
            text.contains(
                "| WARN  | core | resize-refused | payload=omnitiler:resize-refused%20req%3Dr1%20op%3Dresize%20subject%3Dwin-1%20dir%3Dright%20mode%3Doutwards%20press%3D0%20internal%3Dunchanged%20wire%3Doperation-refused%20rowsTotal%3D2"
            ),
            "{text}"
        );
    }

    #[test]
    fn proof_and_no_effect_reach_broker_log_as_core_records() {
        let dir = TestDir::new();
        let session = open_test_session(&dir.0);
        let log = session.log();
        let mut sink = BrokerDiagnosticSink::new(&log);
        sink.emit(DiagnosticRecord {
            level: DiagnosticLevel::Warn,
            kind: DiagnosticKind::ResumeProofRefused,
            fields: "omnitiler:resume-proof-refused req=req-1 reqseq=3 reason=birth-window",
        });
        sink.emit(DiagnosticRecord {
            level: DiagnosticLevel::Info,
            kind: DiagnosticKind::CommandNoEffect,
            fields: "omnitiler:command-no-effect req=req-2 reqseq=4 obsseq=4 cmdseq=11 op=focus-directional dir=right outcome=focus-unfocused-retained cause=no-target",
        });
        session.finish();

        let text = read(&dir.0, Stream::Broker.file_name());
        assert!(
            text.contains("| WARN  | core | resume-proof-refused | payload=omnitiler:resume-proof-refused%20req%3Dreq-1%20reqseq%3D3%20reason%3Dbirth-window"),
            "{text}"
        );
        assert!(
            text.contains("| INFO  | core | command-no-effect | payload=omnitiler:command-no-effect%20req%3Dreq-2%20reqseq%3D4%20obsseq%3D4%20cmdseq%3D11%20op%3Dfocus-directional%20dir%3Dright%20outcome%3Dfocus-unfocused-retained%20cause%3Dno-target"),
            "{text}"
        );
    }

    #[test]
    fn seeded_near_cap_active_file_rotates_before_the_next_record() {
        let dir = TestDir::new();
        let path = dir.0.join(Stream::Broker.file_name());
        let seed_len = tiler_log::FILE_CAP_BYTES - 16;
        std::fs::write(&path, vec![b'x'; seed_len as usize]).expect("seed near-cap file");

        let session = open_test_session(&dir.0);
        session.log().session_started(selection(false));
        session.finish();

        let rotated = dir.0.join(format!("{}.1", Stream::Broker.file_name()));
        let rotated_len = std::fs::metadata(&rotated)
            .expect("startup record rotates the seeded generation")
            .len();
        assert_eq!(rotated_len, seed_len, "seeded bytes are preserved intact");
        let active_len = std::fs::metadata(&path).expect("fresh active file").len();
        assert!(active_len > 0);
        assert!(active_len <= tiler_log::FILE_CAP_BYTES);
        assert!(rotated_len + active_len <= 2 * tiler_log::FILE_CAP_BYTES);
        assert!(
            read(&dir.0, Stream::Broker.file_name()).contains("session-started"),
            "the startup record lands in the fresh active file"
        );
    }

    #[test]
    fn owner_skip_and_persistence_records_use_closed_tokens_and_counters() {
        let dir = TestDir::new();
        let session = open_test_session(&dir.0);
        let log = session.log();
        log.set_level(Level::Debug);
        log.owner_signal_skipped("malformed-signal");
        log.persistence_outcome("intent", "read", "degraded", Some(0), Some("corrupt"));
        log.persistence_outcome("intent", "read", "ok", Some(1), None);
        log.broker_fault(BrokerFault::NameLost);
        session.finish();

        let text = read(&dir.0, Stream::Broker.file_name());
        assert!(
            text.contains(
                " | DEBUG | broker | persistence-outcome | op=read subject=intent outcome=ok count=1"
            ),
            "steady persistence success is quiet debug: {text}"
        );
        assert!(
            text.contains(
                " | WARN  | broker | broker-fault | op=owner-signal outcome=skipped reason=malformed-signal"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                " | WARN  | broker | persistence-outcome | op=read subject=intent outcome=degraded reason=corrupt count=0"
            ),
            "{text}"
        );
        assert!(
            text.contains(" | ERROR | broker | broker-fault | reason=name-lost"),
            "{text}"
        );
        assert!(!text.contains("correlation"), "{text}");
        assert!(!text.contains(":1."), "{text}");
    }

    #[test]
    fn panic_hook_child_records_always_and_chains_only_in_debug() {
        let dir = TestDir::new();
        let executable = std::env::current_exe().expect("current test executable");
        let output = Command::new(executable)
            .args([
                "--exact",
                "broker_log::tests::panic_hook_child_probe",
                "--ignored",
                "--nocapture",
            ])
            .env(PANIC_CHILD_ENV, &dir.0)
            .output()
            .expect("spawn the panic-hook child probe");

        assert!(
            !output.status.success(),
            "the child probe must panic and fail its test"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        #[cfg(debug_assertions)]
        assert!(
            stderr.contains("panic hook child probe payload"),
            "debug builds must chain the previous panic hook so the panic reaches stderr: {stderr}"
        );
        #[cfg(not(debug_assertions))]
        assert!(
            !stderr.contains("panic hook child probe payload"),
            "release builds must suppress the previous panic hook, leaving only the sanitized \
             record: {stderr}"
        );
        let text = read(&dir.0, "panic.log");
        assert_eq!(text.lines().count(), 1, "one sanitized panic row: {text}");
        assert!(text.contains(" | ERROR | panic | thread-panic |"), "{text}");
        assert!(text.contains("payload=str"), "{text}");
        assert!(
            !text.contains("panic hook child probe payload"),
            "panic payload bytes must never enter panic.log: {text}"
        );
    }

    #[test]
    #[ignore = "invoked as a child process by panic_hook_child_records_always_and_chains_only_in_debug"]
    fn panic_hook_child_probe() {
        let Some(dir) = std::env::var_os(PANIC_CHILD_ENV) else {
            return;
        };
        let session = BrokerSession::start_test(Level::Info, Path::new(&dir), true);
        session.log().session_started(selection(false));
        panic!("panic hook child probe payload");
    }
}
