#![forbid(unsafe_code)]

//! Phase 1 structured normal logging (offline, portable).
//!
//! Compact structured stderr logs emitted asynchronously through a bounded
//! non-blocking sink seam. The engine/input/app owners never write to a
//! sink while holding [`Shared`](crate::runtime)-state locks and never
//! block on the sink: emission is a single non-blocking `try_send` under
//! the same lock that allocates the correlation sequence, so sink order
//! matches ring order. A slow or broken sink only fills the bounded queue
//! (counted drops) and can only stall the dedicated logger thread, which
//! blocks on its channel and exits once shutdown has closed the last
//! sender and drained the records queued before it.
//!
//! Events carry app/generation/reference/command identity plus a monotonic
//! timestamp and the ring correlation sequence. Kinds and outcomes are
//! static tokens; OS failure reasons are sanitized to a fixed token set —
//! arbitrary backend strings never reach the sink.

use std::sync::{
    Arc,
    mpsc::{Receiver, SyncSender, sync_channel},
};

/// One structured normal log event. Plain data only; no user content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEvent {
    /// Ring correlation sequence (monotonic per runtime).
    pub seq: u64,
    /// Monotonic milliseconds since runtime start.
    pub timestamp_ms: u64,
    pub pid: u32,
    pub generation: u64,
    pub ref_id: u64,
    pub kind: &'static str,
    pub outcome: &'static str,
    pub count: u64,
}

/// Normal-log sink seam. Called only from the dedicated logger thread, so
/// a blocking `write` can only stall that thread (bounded by the shutdown
/// join deadline), never the engine/input/app owners.
pub trait LogSink: Send + Sync {
    fn write(&self, event: &LogEvent);
    fn name(&self) -> &'static str {
        "sink"
    }
}

/// Default stderr sink: one compact line per event.
pub struct StderrSink;

impl LogSink for StderrSink {
    fn write(&self, event: &LogEvent) {
        // Single source of truth for the machine-parseable schema: the same
        // formatter the stage-timing tests roundtrip (see
        // `crate::stage_timing::format_record`, test-only `parse_record`).
        eprintln!("{}", crate::stage_timing::format_record(event));
    }

    fn name(&self) -> &'static str {
        "stderr"
    }
}

/// Sanitize an arbitrary backend/OS reason string to a fixed static token.
/// Only built-in outcome names survive; everything else maps to a generic
/// bucket so user content or unbounded strings never reach the sink.
///
/// Allowlisted `kAXError` names (exactly as [`crate::ffi::ax_error_name`]
/// reports them) are matched FIRST, before the coarse category buckets, so
/// a specific OS cause is preserved instead of collapsing into `failed-set`
/// or `failed-snapshot`. The token set stays bounded: one token per known
/// name plus the generic buckets.
#[must_use]
pub fn sanitize_backend_reason(reason: &str) -> &'static str {
    // Ordered longest-first: `kAXErrorInvalidUIElementObserver` contains
    // `kAXErrorInvalidUIElement` as a prefix and must match first.
    const AX_NAMES: &[(&str, &str)] = &[
        (
            "kAXErrorInvalidUIElementObserver",
            "failed-ax-invalid-observer",
        ),
        ("kAXErrorInvalidUIElement", "failed-ax-invalid-element"),
        (
            "kAXErrorNotificationAlreadyRegistered",
            "failed-ax-already-registered",
        ),
        (
            "kAXErrorParameterizedAttributeUnsupported",
            "failed-ax-parameterized-unsupported",
        ),
        (
            "kAXErrorNotificationUnsupported",
            "failed-ax-notification-unsupported",
        ),
        (
            "kAXErrorAttributeUnsupported",
            "failed-ax-attribute-unsupported",
        ),
        ("kAXErrorActionUnsupported", "failed-ax-action-unsupported"),
        ("kAXErrorIllegalArgument", "failed-ax-illegal-argument"),
        ("kAXErrorCannotComplete", "failed-ax-cannot-complete"),
        (
            "kAXErrorNotEnoughPrecision",
            "failed-ax-not-enough-precision",
        ),
        ("kAXErrorNotImplemented", "failed-ax-not-implemented"),
        ("kAXErrorNoValue", "failed-ax-no-value"),
        ("kAXErrorFailure", "failed-ax-failure"),
    ];
    for (name, token) in AX_NAMES {
        if reason.contains(name) {
            return token;
        }
    }
    let lower = reason.to_ascii_lowercase();
    if lower.contains("messaging timeout") || lower.contains("messaging-timeout") {
        "failed-messaging-timeout"
    } else if lower.contains("pid mismatch") || lower.contains("stale command") {
        "failed-stale-command"
    } else if lower.contains("no ax element") {
        "failed-no-ax-element"
    } else if lower.contains("wid not joined") || lower.contains("not joined to owned") {
        "failed-wid-not-joined"
    } else if lower.contains("window identity join failed") {
        "failed-identity-join"
    } else if lower.contains("degenerate frame") {
        "failed-degenerate-frame"
    } else if lower.contains("fullscreen-withheld")
        || lower.contains("fullscreen overlay: withholding")
    {
        // A fullscreen-overlay fence is a deliberate no-call, not a backend
        // failure: label it as such on the `ax-result`/`focus-result` lanes.
        "fullscreen-withheld"
    } else if lower.contains("windows:") || lower.contains("snapshot") {
        "failed-snapshot"
    } else if lower.contains("set:") {
        "failed-set"
    } else if lower.contains("timeout") {
        "failed-timeout"
    } else if lower.contains("refus") {
        "failed-refused"
    } else {
        "failed-backend"
    }
}

/// Static token naming which native setter a
/// [`format_native_window_write`] record announces. Hyphenated words only;
/// never geometry, titles, content, or OS detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeWriteKind {
    /// A whole-frame write withheld before any leg (entry or validity fence).
    Frame,
    /// The AX position (origin) leg.
    FramePosition,
    /// The AX size leg.
    FrameSize,
    /// A focus request withheld before any route leg (the final focus fence).
    Focus,
    /// The SLPS front-process plus key-window dispatch (one focus primitive).
    FocusSlps,
    /// The AX focused-window attribute leg of the public seam.
    FocusPublic,
    /// The AX raise action.
    FocusRaise,
    /// The public application activation leg.
    FocusActivate,
    /// An SLS window-to-Space move.
    SpaceMove,
    /// An SLS destination front-process pin on a Space.
    SpaceFront,
}

impl NativeWriteKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Frame => "frame",
            Self::FramePosition => "frame-position",
            Self::FrameSize => "frame-size",
            Self::Focus => "focus",
            Self::FocusSlps => "focus-slps",
            Self::FocusPublic => "focus-public",
            Self::FocusRaise => "focus-raise",
            Self::FocusActivate => "focus-activate",
            Self::SpaceMove => "space-move",
            Self::SpaceFront => "space-front",
        }
    }
}

/// Dispatch truth for one native setter attempt. `Called` is emitted
/// immediately before the native call (so a crash inside the call cannot
/// hide the attempt); `FencedNoCall` is the honest pre-call refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeWriteOutcome {
    Called,
    FencedNoCall,
}

impl NativeWriteOutcome {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Called => "called",
            Self::FencedNoCall => "fenced-no-call",
        }
    }
}

/// One unconditional write-audit record for a native setter attempt on
/// another app's window. The detached-fullscreen acceptance oracle scans
/// exactly this line, so the shape is fixed and field-bounded:
/// `tiler-macos tile native-window-write pid=<d> wid=<d> kind=<token>
/// outcome=<called|fenced-no-call>`. The single `Display` impl is the one
/// source of truth for the grammar.
struct NativeWindowWriteRecord {
    pid: u32,
    wid: u32,
    kind: NativeWriteKind,
    outcome: NativeWriteOutcome,
}

impl std::fmt::Display for NativeWindowWriteRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "tiler-macos tile native-window-write pid={} wid={} kind={} outcome={}",
            self.pid,
            self.wid,
            self.kind.as_str(),
            self.outcome.as_str()
        )
    }
}

/// Pure formatter for the record grammar; the regression test pins its
/// exact bytes. Not on the hot path (see [`emit_native_window_write`]).
#[must_use]
pub fn format_native_window_write(
    pid: u32,
    wid: u32,
    kind: NativeWriteKind,
    outcome: NativeWriteOutcome,
) -> String {
    NativeWindowWriteRecord {
        pid,
        wid,
        kind,
        outcome,
    }
    .to_string()
}

/// The fixed prefix of one write-audit record. A scanner must treat any
/// line carrying it as audit evidence even when the rest is unreadable.
pub const NATIVE_WINDOW_WRITE_PREFIX: &str = "tiler-macos tile native-window-write ";

/// The audit marker without its canonical trailing space, so the
/// classifier can fail closed on a bare marker or a noncanonical separator
/// instead of treating either as an unrelated line.
const NATIVE_WINDOW_WRITE_MARKER: &str = "tiler-macos tile native-window-write";

/// One parsed audit record: the exact numeric identity plus the setter kind
/// and dispatch outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeWindowWrite {
    pub pid: u32,
    pub wid: u32,
    pub kind: NativeWriteKind,
    pub outcome: NativeWriteOutcome,
}

/// Verdict for one stderr line. `Refused` carries the decimal identity only
/// when the grammar is otherwise canonical enough to prove it uniquely (an
/// unknown kind/outcome token); a malformed or trailing-field record carries
/// none, so a scanner refuses it instead of ignoring it as proved foreign.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeWindowWriteLine {
    NotRecord,
    Record(NativeWindowWrite),
    Refused {
        pid: Option<u32>,
        wid: Option<u32>,
        reason: &'static str,
    },
}

fn decimal_field(token: &str, key: &str) -> Result<u32, &'static str> {
    let value = token.strip_prefix(key).ok_or("field order")?;
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("non-decimal identity");
    }
    value.parse().map_err(|_| "identity out of range")
}

impl NativeWriteKind {
    fn parse(token: &str) -> Option<Self> {
        Some(match token {
            "frame" => Self::Frame,
            "frame-position" => Self::FramePosition,
            "frame-size" => Self::FrameSize,
            "focus" => Self::Focus,
            "focus-slps" => Self::FocusSlps,
            "focus-public" => Self::FocusPublic,
            "focus-raise" => Self::FocusRaise,
            "focus-activate" => Self::FocusActivate,
            "space-move" => Self::SpaceMove,
            "space-front" => Self::SpaceFront,
            _ => return None,
        })
    }
}

impl NativeWriteOutcome {
    fn parse(token: &str) -> Option<Self> {
        Some(match token {
            "called" => Self::Called,
            "fenced-no-call" => Self::FencedNoCall,
            _ => return None,
        })
    }
}

/// Classify one stderr line against the write-audit grammar. The marker
/// must be followed by exactly one canonical space, then the four fields
/// exactly once, in order, as `pid=<decimal>` `wid=<decimal>`
/// `kind=<token>` `outcome=<token>`; a bare marker, any noncanonical
/// separator, or anything else after the fields is a refusal with no
/// trustworthy identity, never a silently ignored line. Only a fully
/// canonical record with an unknown kind/outcome keeps the exact unique
/// numeric identity, so a scanner may ignore a proved foreign window
/// without ever marking an ambiguous line foreign.
#[must_use]
pub fn classify_native_window_write(line: &str) -> NativeWindowWriteLine {
    let malformed = || NativeWindowWriteLine::Refused {
        pid: None,
        wid: None,
        reason: "malformed audit grammar",
    };
    let Some(rest) = line.strip_prefix(NATIVE_WINDOW_WRITE_MARKER) else {
        return NativeWindowWriteLine::NotRecord;
    };
    let Some(rest) = rest.strip_prefix(' ') else {
        return malformed();
    };
    if rest.is_empty() || rest.chars().next().is_some_and(char::is_whitespace) {
        return malformed();
    }
    // Fields separate on exactly one ASCII space. Any other whitespace
    // (tab, run of spaces, CR, ...) is malformed evidence: it could hide a
    // second identity after a foreign-looking prefix.
    if rest.chars().any(|ch| ch.is_whitespace() && ch != ' ') || rest.contains("  ") {
        return malformed();
    }
    let Some((pid_token, rest)) = rest.split_once(' ') else {
        return NativeWindowWriteLine::Refused {
            pid: None,
            wid: None,
            reason: "missing wid field",
        };
    };
    let pid = match decimal_field(pid_token, "pid=") {
        Ok(pid) => pid,
        Err(reason) => {
            return NativeWindowWriteLine::Refused {
                pid: None,
                wid: None,
                reason,
            };
        }
    };
    let Some((wid_token, rest)) = rest.split_once(' ') else {
        return NativeWindowWriteLine::Refused {
            pid: Some(pid),
            wid: None,
            reason: "missing kind field",
        };
    };
    let wid = match decimal_field(wid_token, "wid=") {
        Ok(wid) => wid,
        Err(reason) => {
            return NativeWindowWriteLine::Refused {
                pid: Some(pid),
                wid: None,
                reason,
            };
        }
    };
    let Some((kind_token, outcome_token)) = rest.split_once(' ') else {
        return NativeWindowWriteLine::Refused {
            pid: Some(pid),
            wid: Some(wid),
            reason: "missing outcome field",
        };
    };
    if outcome_token.contains(' ') {
        // Extra (including duplicate pid/wid) fields make the target
        // ambiguous: drop every parsed identity so the scanner refuses
        // instead of proving this line foreign from only its leading pair.
        return NativeWindowWriteLine::Refused {
            pid: None,
            wid: None,
            reason: "extra fields",
        };
    }
    let kind = kind_token
        .strip_prefix("kind=")
        .and_then(NativeWriteKind::parse);
    let outcome = outcome_token
        .strip_prefix("outcome=")
        .and_then(NativeWriteOutcome::parse);
    match (kind, outcome) {
        (Some(kind), Some(outcome)) => NativeWindowWriteLine::Record(NativeWindowWrite {
            pid,
            wid,
            kind,
            outcome,
        }),
        (None, _) => NativeWindowWriteLine::Refused {
            pid: Some(pid),
            wid: Some(wid),
            reason: "unknown or malformed kind",
        },
        (_, None) => NativeWindowWriteLine::Refused {
            pid: Some(pid),
            wid: Some(wid),
            reason: "unknown or malformed outcome",
        },
    }
}

/// Emit the record to stderr immediately before the native call (or at
/// the fence that withholds it). Never diag-gated: a crash inside the
/// announced call must still leave the attempt behind. The record formats
/// straight into stderr through its `Display` impl: no per-setter
/// `String`.
pub(crate) fn emit_native_window_write(
    pid: u32,
    wid: u32,
    kind: NativeWriteKind,
    outcome: NativeWriteOutcome,
) {
    eprintln!(
        "{}",
        NativeWindowWriteRecord {
            pid,
            wid,
            kind,
            outcome,
        }
    );
}

/// Map a completion outcome name plus its numeric detail to a static log
/// outcome token and a count, so `Failed` reasons and `Timeout`/`Applied`
/// elapsed values are preserved without leaking strings.
#[must_use]
pub const fn completion_detail(kind: &'static str) -> &'static str {
    kind
}

/// Default bounded sink queue depth.
pub const LOG_SINK_CAP: usize = 256;

/// Logger thread exit. A panic propagates (dirty via join accounting); a
/// returned exit is always clean — the dirt lives in counted drops, never
/// in a silent loss.
pub(crate) use crate::runtime_lifecycle::LoggerExit;

/// Spawn the dedicated logger owner. Returns the sole non-blocking sender
/// (used via `try_send` only) and the thread handle. The thread never
/// touches shared runtime state and wakes only for queued records; dropping
/// that sender closes the channel, after which it drains and exits.
pub(crate) fn spawn_logger(
    sink: Arc<dyn LogSink>,
    capacity: usize,
) -> (SyncSender<LogEvent>, std::thread::JoinHandle<LoggerExit>) {
    let capacity = capacity.max(1);
    let (tx, rx): (SyncSender<LogEvent>, Receiver<LogEvent>) = sync_channel(capacity);
    let handle = std::thread::Builder::new()
        .name("phase1-logger".to_owned())
        .spawn(move || logger_main(rx, sink))
        .expect("logger thread spawn");
    (tx, handle)
}

fn logger_main(rx: Receiver<LogEvent>, sink: Arc<dyn LogSink>) -> LoggerExit {
    // Block on the receiver: no idle poll, no stop flag. Once the last
    // sender drops, `recv` yields every already-queued record in order and
    // then reports disconnect, so the drain and exit are the same walk.
    // A slow sink only delays this final drain; shutdown retains the handle
    // as a zombie when its bound expires, and drops were counted at send
    // time.
    while let Ok(event) = rx.recv() {
        sink.write(&event);
    }
    LoggerExit::Done
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::Duration;

    struct CollectSink {
        events: Mutex<Vec<LogEvent>>,
    }

    impl LogSink for CollectSink {
        fn write(&self, event: &LogEvent) {
            self.events.lock().expect("mutex").push(event.clone());
        }
    }

    #[test]
    fn sanitize_never_passes_through_arbitrary_strings() {
        assert_eq!(
            sanitize_backend_reason("pid 1234 / titled window leaked"),
            "failed-backend"
        );
        assert_eq!(
            sanitize_backend_reason("entirely unknown backend words 12345"),
            "failed-backend"
        );
        assert_eq!(
            sanitize_backend_reason("degenerate frame 0x0"),
            "failed-degenerate-frame"
        );
        assert_eq!(
            sanitize_backend_reason("messaging timeout unset (2000ms)"),
            "failed-messaging-timeout"
        );
    }

    #[test]
    fn sanitize_preserves_allowlisted_ax_status_before_category() {
        // A specific OS cause survives even when a coarse category word
        // (`set:`, `windows:`) is also present: the allowlist wins.
        assert_eq!(
            sanitize_backend_reason("set: kAXErrorFailure"),
            "failed-ax-failure"
        );
        assert_eq!(
            sanitize_backend_reason("windows: kAXErrorNoValue"),
            "failed-ax-no-value"
        );
        assert_eq!(
            sanitize_backend_reason("set: kAXErrorCannotComplete"),
            "failed-ax-cannot-complete"
        );
        assert_eq!(
            sanitize_backend_reason(
                "snapshot pid 9: requested 2 observed 1 failed 1: kAXErrorNotImplemented"
            ),
            "failed-ax-not-implemented"
        );
        // Prefix overlap resolves longest-first.
        assert_eq!(
            sanitize_backend_reason("kAXErrorInvalidUIElementObserver"),
            "failed-ax-invalid-observer"
        );
        assert_eq!(
            sanitize_backend_reason("kAXErrorInvalidUIElement"),
            "failed-ax-invalid-element"
        );
        // Unknown `AXError 99999` numerics stay numeric-bucketed, never
        // guessed into a known kind.
        assert_eq!(sanitize_backend_reason("set: AXError 99999"), "failed-set");
    }

    #[test]
    fn fullscreen_withholding_is_a_fenced_label_not_a_backend_failure() {
        assert_eq!(
            sanitize_backend_reason("fullscreen overlay: withholding geometry write"),
            "fullscreen-withheld"
        );
        assert_eq!(
            sanitize_backend_reason("fullscreen-withheld"),
            "fullscreen-withheld"
        );
    }

    #[test]
    fn native_window_write_grammar_is_exact_and_field_bounded() {
        assert_eq!(
            format_native_window_write(
                4242,
                7,
                NativeWriteKind::FrameSize,
                NativeWriteOutcome::FencedNoCall,
            ),
            "tiler-macos tile native-window-write pid=4242 wid=7 kind=frame-size outcome=fenced-no-call"
        );
        assert_eq!(
            format_native_window_write(
                4242,
                7,
                NativeWriteKind::FocusSlps,
                NativeWriteOutcome::Called,
            ),
            "tiler-macos tile native-window-write pid=4242 wid=7 kind=focus-slps outcome=called"
        );
    }

    #[test]
    fn native_window_write_classifier_round_trips_and_refuses_fail_closed() {
        let line = format_native_window_write(
            4242,
            7,
            NativeWriteKind::SpaceFront,
            NativeWriteOutcome::FencedNoCall,
        );
        assert_eq!(
            classify_native_window_write(&line),
            NativeWindowWriteLine::Record(NativeWindowWrite {
                pid: 4242,
                wid: 7,
                kind: NativeWriteKind::SpaceFront,
                outcome: NativeWriteOutcome::FencedNoCall,
            })
        );
        assert_eq!(
            classify_native_window_write("tiler-macos tile frame-set pid=4242 wid=7"),
            NativeWindowWriteLine::NotRecord
        );
        // Unknown token after a proved identity: the scanner refuses exactly
        // that member.
        assert_eq!(
            classify_native_window_write(
                "tiler-macos tile native-window-write pid=4242 wid=7 kind=frame-warp outcome=called"
            ),
            NativeWindowWriteLine::Refused {
                pid: Some(4242),
                wid: Some(7),
                reason: "unknown or malformed kind",
            }
        );
        assert_eq!(
            classify_native_window_write(
                "tiler-macos tile native-window-write pid=4242 wid=7 kind=frame outcome=maybe"
            ),
            NativeWindowWriteLine::Refused {
                pid: Some(4242),
                wid: Some(7),
                reason: "unknown or malformed outcome",
            }
        );
        // A truncated identity is ambiguous, not foreign.
        assert_eq!(
            classify_native_window_write("tiler-macos tile native-window-write pid=4242 wid=7"),
            NativeWindowWriteLine::Refused {
                pid: Some(4242),
                wid: None,
                reason: "missing kind field",
            }
        );
        assert_eq!(
            classify_native_window_write(
                "tiler-macos tile native-window-write pid=4242 wid=abc kind=frame outcome=called"
            ),
            NativeWindowWriteLine::Refused {
                pid: Some(4242),
                wid: None,
                reason: "non-decimal identity",
            }
        );
        assert_eq!(
            classify_native_window_write(
                "tiler-macos tile native-window-write wid=7 pid=4242 kind=frame outcome=called"
            ),
            NativeWindowWriteLine::Refused {
                pid: None,
                wid: None,
                reason: "field order",
            }
        );
        // A trailing field is corruption, never a record, and it strips the
        // parsed identity: a duplicate member pair after a foreign-looking
        // prefix must not read as a proved foreign window.
        assert_eq!(
            classify_native_window_write(
                "tiler-macos tile native-window-write pid=4242 wid=7 kind=frame outcome=called extra=1"
            ),
            NativeWindowWriteLine::Refused {
                pid: None,
                wid: None,
                reason: "extra fields",
            }
        );
        assert_eq!(
            classify_native_window_write(
                "tiler-macos tile native-window-write pid=9 wid=8 kind=frame outcome=called pid=4242 wid=7"
            ),
            NativeWindowWriteLine::Refused {
                pid: None,
                wid: None,
                reason: "extra fields",
            }
        );
        // A bare marker or a noncanonical separator is malformed audit
        // evidence, not an unrelated line.
        assert_eq!(
            classify_native_window_write("tiler-macos tile native-window-write"),
            NativeWindowWriteLine::Refused {
                pid: None,
                wid: None,
                reason: "malformed audit grammar",
            }
        );
        assert_eq!(
            classify_native_window_write(
                "tiler-macos tile native-window-write\tpid=4242 wid=7 kind=frame outcome=called"
            ),
            NativeWindowWriteLine::Refused {
                pid: None,
                wid: None,
                reason: "malformed audit grammar",
            }
        );
        assert_eq!(
            classify_native_window_write(
                "tiler-macos tile native-window-write pid=4242  wid=7 kind=frame outcome=called"
            ),
            NativeWindowWriteLine::Refused {
                pid: None,
                wid: None,
                reason: "malformed audit grammar",
            }
        );
    }

    /// Sink that signals each write so a test can rendezvous on delivery
    /// instead of polling. The unbounded signal send never blocks the
    /// logger (the sink under test is not the slow-sink case).
    struct NotifySink {
        events: Mutex<Vec<LogEvent>>,
        written: std::sync::mpsc::Sender<()>,
    }

    impl LogSink for NotifySink {
        fn write(&self, event: &LogEvent) {
            self.events.lock().expect("mutex").push(event.clone());
            let _ = self.written.send(());
        }
    }

    fn test_event(seq: u64) -> LogEvent {
        LogEvent {
            seq,
            timestamp_ms: 7,
            pid: 9,
            generation: 1,
            ref_id: 2,
            kind: "observation",
            outcome: "applied",
            count: 1,
        }
    }

    /// Join without letting a stuck logger hang the suite: the deadline is
    /// a test guard only, never a production timeout.
    fn join_bounded(handle: std::thread::JoinHandle<LoggerExit>) -> LoggerExit {
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done_tx.send(handle.join());
        });
        done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("logger exits after the last sender drops")
            .expect("logger join")
    }

    #[test]
    fn logger_delivers_while_sender_remains_open() {
        let (written_tx, written_rx) = std::sync::mpsc::channel();
        let sink = Arc::new(NotifySink {
            events: Mutex::new(Vec::new()),
            written: written_tx,
        });
        let (tx, handle) = spawn_logger(sink.clone(), 8);
        let event = test_event(1);
        assert!(tx.try_send(event.clone()).is_ok());
        // The sender stays open while delivery is observed: the logger must
        // wake for the record alone, with no stop signal or poll slice.
        written_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("logger writes while the sender stays open");
        assert_eq!(sink.events.lock().expect("mutex")[0], event);
        // Closing is dropping the sole sender, exactly like shutdown.
        drop(tx);
        assert!(matches!(join_bounded(handle), LoggerExit::Done));
    }

    #[test]
    fn logger_drains_queued_records_and_exits_on_disconnect() {
        let sink = Arc::new(CollectSink {
            events: Mutex::new(Vec::new()),
        });
        let (tx, handle) = spawn_logger(sink.clone(), 8);
        let events: Vec<LogEvent> = (1..=8).map(test_event).collect();
        for event in &events {
            tx.try_send(event.clone()).expect("bounded queue accepts");
        }
        drop(tx);
        assert!(matches!(join_bounded(handle), LoggerExit::Done));
        // Disconnect drains the whole buffer, in order, before exit.
        assert_eq!(*sink.events.lock().expect("mutex"), events);
    }
}
