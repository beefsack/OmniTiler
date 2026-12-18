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

/// Trace-only owner-cost buckets for one armed turn, aggregated locally
/// (never per-window events) and drained by `OwnerWorkGuard` at commit
/// into the `owner-work-turn` row. Hierarchy (children are subsets of
/// their parent, never additive with it):
///
/// - Turn: `busy_us` (existing inclusive guard span).
///   Disjoint top-level slices: `reconcile_us`, `maintenance_us`,
///   border refresh (existing `border_refresh_us`), `underlay_us`, and
///   the observe/world work outside those passes (`observe_other_us`,
///   `world_other_us`); `cost_remainder_us` is what is left.
/// - `reconcile_us` / `maintenance_us`: inclusive paired passes.
///   Children: the observe/world slices taken inside them
///   (`observe_reconcile_us` + `world_reconcile_us`, likewise for
///   maintenance); each pass remainder is the rest (preamble, rehide
///   sweep, foreground poll).
/// - `world_us` (observation + command outermost passes): children
///   `admission_us` (incl. `baseline_us`, incl. `baseline_write_us`
///   durable-write subset), `intent_us`,
///   `hints_us` (incl. `lane_us`, which incl. `lane_base_us` and
///   `lane_frame_us`), `fullscreen_meta_us`, and `apply_us` (incl.
///   `hide_batch_us`, which incl. `hide_prepare_us`, `hide_gate_us`,
///   `hide_recheck_us`, and `hide_finish_us`); `world_remainder_us`
///   is capture/dispatch/deliver/receipts/diag/ack.
/// - Turn-aggregate proof/observe slices (subsets of whichever parent
///   slice ran them this turn, split by apply context where noted):
///   `observe_window_*` (apply re-observes vs arrival enumeration),
///   `intent_proof_*` (every `read_intent_slot_for`; `_apply_us` is
///   the part inside apply, the rest is mostly the intent refresh),
///   `intent_process_us` (every `verified_slot_lifetime`, incl. the
///   intent-write proof), `hide_process_us` (process
///   open/identity/integrity proofs on hide/reveal lanes), and
///   `hide_above_us` (durable above-preimage load/persist I/O).
///   Subtract a slice only from its own parent (`intent_us` for the
///   refresh portion, `apply_us` for the apply portion), never
///   turn-total minus turn-total across contexts.
/// - Existing `world-apply` per-post rows (frame setter durations,
///   visibility poll/ledger times) are subsets of `apply_us`, joined
///   by tick/seq, never added to it.
///
/// No clock runs while inactive: `cost_span` checks the thread-local
/// active flag first and returns an inert guard, and the guard only
/// activates the accumulator on an armed (trace) turn. Owner-thread
/// only in production; the flag is thread-local so concurrent test
/// threads never activate each other's spans.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CostBucket {
    Reconcile,
    Maintenance,
    Observe,
    WorldObs,
    WorldCmd,
    Admission,
    Baseline,
    Intent,
    Hints,
    Lane,
    LaneBase,
    LaneFrame,
    FullscreenMeta,
    Apply,
    HideBatch,
    HidePrepare,
    HideGate,
    HideRecheck,
    HideFinish,
    Underlay,
    ObserveWindow,
    IntentProof,
    IntentProcess,
    HideProcess,
    HideAbove,
    BaselineWrite,
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct OwnerCost {
    pub(crate) reconcile_us: u64,
    pub(crate) reconcile_passes: u64,
    pub(crate) maintenance_us: u64,
    pub(crate) maintenance_passes: u64,
    pub(crate) observe_us: u64,
    pub(crate) observe_passes: u64,
    pub(crate) observe_reconcile_us: u64,
    pub(crate) observe_reconcile_passes: u64,
    pub(crate) observe_maintenance_us: u64,
    pub(crate) observe_maintenance_passes: u64,
    pub(crate) observe_other_us: u64,
    pub(crate) observe_other_passes: u64,
    pub(crate) world_us: u64,
    pub(crate) world_obs_passes: u64,
    pub(crate) world_cmd_passes: u64,
    pub(crate) world_reconcile_us: u64,
    pub(crate) world_reconcile_passes: u64,
    pub(crate) world_maintenance_us: u64,
    pub(crate) world_maintenance_passes: u64,
    pub(crate) world_other_us: u64,
    pub(crate) world_other_passes: u64,
    pub(crate) admission_us: u64,
    pub(crate) baseline_us: u64,
    pub(crate) intent_us: u64,
    pub(crate) hints_us: u64,
    pub(crate) lane_us: u64,
    pub(crate) lane_base_us: u64,
    pub(crate) lane_frame_us: u64,
    pub(crate) fullscreen_meta_us: u64,
    pub(crate) apply_us: u64,
    pub(crate) hide_batch_us: u64,
    pub(crate) hide_batch_passes: u64,
    pub(crate) hide_prepare_us: u64,
    pub(crate) hide_gate_us: u64,
    pub(crate) hide_recheck_us: u64,
    pub(crate) hide_finish_us: u64,
    pub(crate) underlay_us: u64,
    pub(crate) observe_window_us: u64,
    pub(crate) observe_window_apply_us: u64,
    pub(crate) observe_window_apply_calls: u64,
    pub(crate) observe_window_arrival_us: u64,
    pub(crate) observe_window_arrival_calls: u64,
    pub(crate) intent_proof_us: u64,
    pub(crate) intent_proof_calls: u64,
    pub(crate) intent_proof_apply_us: u64,
    pub(crate) intent_proof_apply_calls: u64,
    pub(crate) intent_process_us: u64,
    pub(crate) intent_process_calls: u64,
    pub(crate) hide_process_us: u64,
    pub(crate) hide_process_calls: u64,
    pub(crate) hide_above_us: u64,
    pub(crate) hide_above_calls: u64,
    pub(crate) baseline_write_us: u64,
    pub(crate) baseline_write_calls: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CostContext {
    Reconcile,
    Maintenance,
    Other,
    Apply,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CostGate {
    World,
    Reconcile,
    Maintenance,
    Observe,
    Apply,
}

#[derive(Debug, Default)]
struct CostState {
    active: bool,
    acc: OwnerCost,
    world_depth: u32,
    reconcile_depth: u32,
    maintenance_depth: u32,
    observe_depth: u32,
    apply_depth: u32,
}

thread_local! {
    static OWNER_COST: std::cell::RefCell<CostState> =
        std::cell::RefCell::new(CostState::default());
}

/// RAII trace-only span: created at a phase entry, drops at scope exit
/// (so early returns still record). Inert (no clock) while inactive or
/// when nested inside the same outermost-gated family (world passes
/// inside a command/world pass, a pass inside itself): the outermost
/// span's elapsed already includes the nested work.
pub(crate) struct CostSpan {
    bucket: CostBucket,
    started: Option<Instant>,
    context: CostContext,
    gate: Option<CostGate>,
}

/// Begin one armed turn's accumulation (reset). Trace-only: the owner
/// guard calls this from `arm`, never on a trace-off turn.
pub(crate) fn cost_begin() {
    OWNER_COST.with(|cell| {
        let mut state = cell.borrow_mut();
        *state = CostState::default();
        state.active = true;
    });
}

/// Drain this turn's accumulation and deactivate. Missing spans after
/// this point stay inert until the next `cost_begin`.
pub(crate) fn cost_take() -> OwnerCost {
    OWNER_COST.with(|cell| {
        let mut state = cell.borrow_mut();
        state.active = false;
        std::mem::take(&mut state.acc)
    })
}

/// Open a span for `bucket`. No clock is read while inactive.
pub(crate) fn cost_span(bucket: CostBucket) -> CostSpan {
    let (started, context, gate) = OWNER_COST.with(|cell| {
        let mut state = cell.borrow_mut();
        if !state.active {
            return (None, CostContext::Other, None);
        }
        let gate = match bucket {
            CostBucket::WorldObs | CostBucket::WorldCmd => {
                if state.world_depth > 0 {
                    return (None, CostContext::Other, None);
                }
                Some(CostGate::World)
            }
            CostBucket::Reconcile => {
                if state.reconcile_depth > 0 {
                    return (None, CostContext::Other, None);
                }
                Some(CostGate::Reconcile)
            }
            CostBucket::Maintenance => {
                if state.maintenance_depth > 0 {
                    return (None, CostContext::Other, None);
                }
                Some(CostGate::Maintenance)
            }
            CostBucket::Observe => {
                if state.observe_depth > 0 {
                    return (None, CostContext::Other, None);
                }
                Some(CostGate::Observe)
            }
            CostBucket::Apply => Some(CostGate::Apply),
            _ => None,
        };
        // Apply-context buckets split by whether an apply span is open;
        // pass-context buckets split by the enclosing paired pass.
        let context = if matches!(bucket, CostBucket::ObserveWindow | CostBucket::IntentProof)
            && state.apply_depth > 0
        {
            CostContext::Apply
        } else if state.reconcile_depth > 0 {
            CostContext::Reconcile
        } else if state.maintenance_depth > 0 {
            CostContext::Maintenance
        } else {
            CostContext::Other
        };
        match gate {
            Some(CostGate::World) => state.world_depth += 1,
            Some(CostGate::Reconcile) => state.reconcile_depth += 1,
            Some(CostGate::Maintenance) => state.maintenance_depth += 1,
            Some(CostGate::Observe) => state.observe_depth += 1,
            Some(CostGate::Apply) => state.apply_depth += 1,
            None => {}
        }
        (Some(Instant::now()), context, gate)
    });
    CostSpan {
        bucket,
        started,
        context,
        gate,
    }
}

impl CostState {
    fn add(&mut self, bucket: CostBucket, context: CostContext, us: u64) {
        let acc = &mut self.acc;
        macro_rules! add {
            ($field:ident) => {
                acc.$field = acc.$field.saturating_add(us)
            };
        }
        macro_rules! add_count {
            ($field:ident) => {
                acc.$field = acc.$field.saturating_add(1)
            };
        }
        match bucket {
            CostBucket::Reconcile => {
                add!(reconcile_us);
                add_count!(reconcile_passes);
            }
            CostBucket::Maintenance => {
                add!(maintenance_us);
                add_count!(maintenance_passes);
            }
            CostBucket::Observe => {
                add!(observe_us);
                add_count!(observe_passes);
                match context {
                    CostContext::Reconcile => {
                        add!(observe_reconcile_us);
                        add_count!(observe_reconcile_passes);
                    }
                    CostContext::Maintenance => {
                        add!(observe_maintenance_us);
                        add_count!(observe_maintenance_passes);
                    }
                    CostContext::Other | CostContext::Apply => {
                        add!(observe_other_us);
                        add_count!(observe_other_passes);
                    }
                }
            }
            CostBucket::WorldObs | CostBucket::WorldCmd => {
                add!(world_us);
                if bucket == CostBucket::WorldObs {
                    add_count!(world_obs_passes);
                } else {
                    add_count!(world_cmd_passes);
                }
                match context {
                    CostContext::Reconcile => {
                        add!(world_reconcile_us);
                        add_count!(world_reconcile_passes);
                    }
                    CostContext::Maintenance => {
                        add!(world_maintenance_us);
                        add_count!(world_maintenance_passes);
                    }
                    CostContext::Other | CostContext::Apply => {
                        add!(world_other_us);
                        add_count!(world_other_passes);
                    }
                }
            }
            CostBucket::Admission => add!(admission_us),
            CostBucket::Baseline => add!(baseline_us),
            CostBucket::Intent => add!(intent_us),
            CostBucket::Hints => add!(hints_us),
            CostBucket::Lane => add!(lane_us),
            CostBucket::LaneBase => add!(lane_base_us),
            CostBucket::LaneFrame => add!(lane_frame_us),
            CostBucket::FullscreenMeta => add!(fullscreen_meta_us),
            CostBucket::Apply => add!(apply_us),
            CostBucket::HideBatch => {
                add!(hide_batch_us);
                add_count!(hide_batch_passes);
            }
            CostBucket::HidePrepare => add!(hide_prepare_us),
            CostBucket::HideGate => add!(hide_gate_us),
            CostBucket::HideRecheck => add!(hide_recheck_us),
            CostBucket::HideFinish => add!(hide_finish_us),
            CostBucket::Underlay => add!(underlay_us),
            CostBucket::ObserveWindow => {
                add!(observe_window_us);
                if context == CostContext::Apply {
                    add!(observe_window_apply_us);
                    add_count!(observe_window_apply_calls);
                } else {
                    add!(observe_window_arrival_us);
                    add_count!(observe_window_arrival_calls);
                }
            }
            CostBucket::IntentProof => {
                add!(intent_proof_us);
                add_count!(intent_proof_calls);
                if context == CostContext::Apply {
                    add!(intent_proof_apply_us);
                    add_count!(intent_proof_apply_calls);
                }
            }
            CostBucket::IntentProcess => {
                add!(intent_process_us);
                add_count!(intent_process_calls);
            }
            CostBucket::HideProcess => {
                add!(hide_process_us);
                add_count!(hide_process_calls);
            }
            CostBucket::HideAbove => {
                add!(hide_above_us);
                add_count!(hide_above_calls);
            }
            CostBucket::BaselineWrite => {
                add!(baseline_write_us);
                add_count!(baseline_write_calls);
            }
        }
    }
}

impl Drop for CostSpan {
    fn drop(&mut self) {
        let Some(started) = self.started else {
            return;
        };
        let us: u64 = started.elapsed().as_micros().try_into().unwrap_or(u64::MAX);
        let bucket = self.bucket;
        let context = self.context;
        let gate = self.gate;
        let _ = OWNER_COST.try_with(|cell| {
            let mut state = cell.borrow_mut();
            match gate {
                Some(CostGate::World) => state.world_depth = state.world_depth.saturating_sub(1),
                Some(CostGate::Reconcile) => {
                    state.reconcile_depth = state.reconcile_depth.saturating_sub(1);
                }
                Some(CostGate::Maintenance) => {
                    state.maintenance_depth = state.maintenance_depth.saturating_sub(1);
                }
                Some(CostGate::Observe) => {
                    state.observe_depth = state.observe_depth.saturating_sub(1);
                }
                Some(CostGate::Apply) => {
                    state.apply_depth = state.apply_depth.saturating_sub(1);
                }
                None => {}
            }
            if state.active {
                state.add(bucket, context, us);
            }
        });
    }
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
    fn owner_cost_spans_stay_inert_while_inactive() {
        let _ = cost_take();
        {
            let _span = cost_span(CostBucket::Observe);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let drained = cost_take();
        assert_eq!(drained.observe_passes, 0, "inactive span must not count");
        assert_eq!(drained.observe_us, 0, "inactive span must not time");
    }

    #[test]
    fn owner_cost_attributes_context_and_outermost_world_only() {
        let _ = cost_take();
        cost_begin();
        {
            let _observed = cost_span(CostBucket::Observe);
        }
        {
            let _reconcile = cost_span(CostBucket::Reconcile);
            {
                let _observe = cost_span(CostBucket::Observe);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            {
                // Nested world pass inside the command pass: inert, the
                // outermost span already includes this time.
                let _cmd = cost_span(CostBucket::WorldCmd);
                let _nested = cost_span(CostBucket::WorldObs);
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        {
            // Apply-context slices split from arrival/other context:
            // spans opened inside an apply span route to apply, spans
            // outside it route to arrival/other.
            let _apply = cost_span(CostBucket::Apply);
            {
                let _ow = cost_span(CostBucket::ObserveWindow);
            }
            {
                let _proof = cost_span(CostBucket::IntentProof);
            }
        }
        {
            let _ow = cost_span(CostBucket::ObserveWindow);
        }
        let drained = cost_take();
        assert_eq!(drained.observe_window_apply_calls, 1);
        assert_eq!(drained.observe_window_arrival_calls, 1);
        assert_eq!(drained.intent_proof_calls, 1);
        assert_eq!(drained.intent_proof_apply_calls, 1);
        assert_eq!(drained.observe_passes, 2);
        assert_eq!(drained.observe_other_passes, 1);
        assert_eq!(drained.observe_reconcile_passes, 1);
        assert!(drained.observe_reconcile_us > 0, "reconcile observe timed");
        assert_eq!(drained.world_cmd_passes, 1);
        assert_eq!(
            drained.world_obs_passes, 0,
            "nested observation pass must not double-count"
        );
        assert_eq!(drained.world_reconcile_passes, 1);
        assert!(
            drained.world_reconcile_us > 0,
            "world slice inside reconcile timed (outermost includes nested)"
        );
        assert_eq!(drained.reconcile_passes, 1);
        // Drained means inactive again: later spans record nothing.
        {
            let _span = cost_span(CostBucket::Reconcile);
        }
        assert_eq!(cost_take().reconcile_passes, 0);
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
