#![forbid(unsafe_code)]

//! Phase 1 runtime owners and per-owner machinery (implementation).
//!
//! This module holds the thread bodies plus the machinery they own: the
//! wake-driven [`Inbox`] and per-app latest-wins [`FrameSlot`]. Retained
//! core state and the [`tiler_core`] event constructor live in
//! [`crate::runtime_core`]; the public typed surface lives in
//! [`crate::runtime`], which alone spawns and supervises these owners.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Instant;

use tiler_core::directional::WindowId;

use crate::cursor_observer::CoreCursorGate;
use crate::runtime::{
    AxCompletion, FocusCommand, FocusRequest, FrameCommand, InputSemanticAction, ObservedWindow,
    Shared, emit, lock_shared, window_id,
};
use crate::runtime_lifecycle::EngineExit;
use crate::runtime_log::sanitize_backend_reason;
use crate::runtime_types::{ScopedBackendSnapshot, SelectPhysical};
use crate::world_command_map::{
    OP_CURSOR, OP_DRAG_GESTURE, OP_RECONCILE, OP_SELECT, OP_SEND, OP_TERMINATE,
    OP_TOGGLE_WORKSPACE_TILING, operation_command, select_command, select_output,
    toggle_workspace_tiling_command,
};
use crate::world_dispatch::{DispatchVerdict, dispatch_gesture_report, dispatch_report};
use crate::world_runtime::{
    DispatchContext, WorldSession, forget_world_members, stage_write_feedback,
};

// -- Wake-driven inbox ---------------------------------------------------------

/// Engine-owner job. Control jobs (lifecycle, barriers, fault injection)
/// bypass the bounded data queue; data jobs (observations, input actions,
/// worker results) are bounded and drop counted when full.
pub(crate) enum EngineJob {
    Launch {
        pid: u32,
        generation: u64,
    },
    Terminate {
        pid: u32,
        generation: u64,
    },
    /// Pointer/hover sample from the bounded cursor observer (the only
    /// thread performing AX hit tests on a cadence): the pointer point plus
    /// the AX hit owner read at sample time (`None` = honest miss: chrome/
    /// desk, foreign app, or unreadable). The engine attributes the owner to
    /// a live homed member at JOB time, stores the sample on the session
    /// (persisting across dispatches, never re-read at build time), acks the
    /// sequence, and dispatches one report so focus-follows-cursor can
    /// mint. Hover is observation, never a focus claim. Data lane (drops
    /// counted when full, never blocking); the observer retries one pending
    /// sample until delivery is acknowledged. A missing point clears the
    /// sample. Only the macOS observer submits this on a live host; tests
    /// still match/construct it, so the non-macOS lib gets a scoped allowance.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    CursorSample {
        seq: u64,
        point: Option<(i32, i32)>,
        owner: Option<(u32, u32)>,
    },
    Observation {
        pid: u32,
        generation: u64,
        seq: u64,
        windows: Vec<ObservedWindow>,
        focused_wid: Option<u32>,
    },
    /// Native-mode scoped observation: per-window Space membership plus the
    /// context revision and worker-stamped focus evidence ride along, so the
    /// engine admits exactly-homed retained-domain members per domain
    /// without ever inferring Space from geometry.
    ScopedObservation {
        pid: u32,
        generation: u64,
        seq: u64,
        snapshot: ScopedBackendSnapshot,
        /// Stage-timing correlation for host-driven polls: opaque trace id
        /// minted at poll-result receipt plus the receipt stamp
        /// (`intake_us`) and the admission enqueue stamp (`enqueue_us`),
        /// microseconds since the stage-timing clock origin. Zero when
        /// timing is disabled; the engine treats 0 as untraced (no records,
        /// no clock reads). There is no tap/notification callback on this
        /// path, so poll-result receipt IS intake.
        trace_id: u64,
        intake_us: u64,
        enqueue_us: u64,
    },
    InputAction {
        action: InputSemanticAction,
        /// Stage-timing correlation: opaque trace id minted at intake plus
        /// the callback receipt stamp (`intake_us`) and the admission
        /// enqueue stamp (`enqueue_us`), both microseconds since the
        /// stage-timing clock origin. Zero when timing is disabled; the
        /// engine treats 0 as untraced (no records, no clock reads).
        trace_id: u64,
        intake_us: u64,
        enqueue_us: u64,
    },
    /// Menu-bar segment click: the armed action plus its immutable
    /// render-time binding (expected SID, UI generation, topology
    /// revision). Admitted under the exact same gates as [`EngineJob::InputAction`];
    /// the binding rides into the pending [`ClaimedSelect`] so the
    /// main-thread drain refuses it against the fresh row instead of
    /// interpreting the ordinal against a different generation. Control
    /// lane (never silently dropped: every authorized command reaches the
    /// core FIFO in order; only the drain serializes actuation, never
    /// blocks AppKit).
    IndicatorSelect {
        action: InputSemanticAction,
        expected_sid: u64,
        ui_generation: u64,
        topology_revision: u64,
        /// Stage-timing correlation, as for [`EngineJob::InputAction`].
        trace_id: u64,
        intake_us: u64,
        enqueue_us: u64,
    },
    /// Read-only managed-facts query for the dedicated send-effect owner:
    /// publish the engine's current [`EngineManagedFacts`](
    /// crate::runtime_core::EngineManagedFacts) for one runtime window
    /// identity, or `None` when the engine no longer manages it. Control
    /// lane (never silently dropped - the owner always gets its reply or
    /// an engine-dead refusal), strict FIFO with observations, so the reply
    /// reflects every observation submitted before the query. The owner
    /// treats a missing/late reply as unknown facts and refuses without
    /// actuation - native OS reads supplement these facts, never replace
    /// them.
    ManagedFactsQuery {
        window: String,
        reply: mpsc::Sender<Option<crate::runtime_core::EngineManagedFacts>>,
    },
    /// Read-only retained occupancy query for the menu-bar indicator:
    /// snapshot the engine's per-domain managed membership (current and
    /// hidden alike) plus the context revision it was homed under, and
    /// reply with the pure report. Stages nothing, plans nothing, touches
    /// no reconciler state. Control lane (never silently dropped - the
    /// main thread always gets its reply or an engine-dead refusal),
    /// strict FIFO with observations, so the reply reflects every
    /// observation submitted before the query.
    WorkspaceOccupancyQuery {
        reply: mpsc::Sender<crate::runtime::WorkspaceOccupancyReport>,
    },
    /// Meta+left drag gesture ingress for the tile route: one
    /// [`tiler_core::gesture::GestureIngress`] phase (Started, Updated,
    /// Released, or Cancelled) dispatched through the SAME world gesture
    /// lifecycle the offline harness traverses, with the requester-
    /// correlated transient reply (preview outcome plus the incorporated
    /// terminal, if any). Control lane (never silently dropped - the main
    /// thread always gets its reply or an engine-dead refusal), strict
    /// FIFO with observations. A dropped/closed inbox or a dead engine
    /// surfaces as `None` main-side, which cancels the gesture stale.
    /// `press_revision` is the topology revision proven at press time;
    /// a drifted revision refuses stale before dispatch (never a late
    /// commit). Core owns targeting, preview, and commit; the adapter
    /// never mints hover priors or drop targets.
    DragGesture {
        ingress: tiler_core::gesture::GestureIngress,
        press_revision: Option<u64>,
        reply: mpsc::Sender<DragGestureReply>,
    },
    AxResult {
        pid: u32,
        generation: u64,
        cmd_id: u64,
        /// Core window identity and feedback lane. Carried only so the
        /// bounded inbox and worker retention can coalesce latest-wins rows
        /// before admission; the core still stages from its own write
        /// correlations. Explicit placements and controlled layouts live in
        /// separate core maps keyed by the exact `"<pid>_<wid>"` window
        /// string, so a correlated buffered key is `(wid, lane)`. Both the
        /// worker and this buffer belong to one app lifetime (one
        /// generation), where that key is equivalent to the core's window
        /// string plus lane.
        wid: u32,
        /// Feedback lane marker: `Some(true)` for an explicit placement
        /// token, `Some(false)` for a controlled layout, and `None` for a
        /// tokenless deferred reveal (or any other uncorrelated
        /// completion). A non-fenced completion with a lane key is
        /// correlated; uncorrelated rows and pre-call refusals are
        /// ancillary and never displace correlated feedback, while a
        /// non-fenced uncorrelated row still counts as real for fresh-read
        /// and drop accounting.
        lane: Option<bool>,
        completion: AxCompletion,
        /// Process-monotonic stamp of the native frame call, on the same
        /// arbitrary epoch as the report `monotonic_ms`
        /// (`input_eligibility::now_ms`). `None` only while clockless. It
        /// becomes the staged `FrameAttempt.attempt_ms`: never the per-call
        /// duration, which the core's burst quiet-gap and transient backoff
        /// comparison would read as a different epoch.
        attempt_ms: Option<u64>,
    },
    /// One explicit placement token was cancelled by the owning worker
    /// before any native call (the latest accepted reply no longer
    /// authorized it). Releases the spend so a later eligible republish
    /// still gets its first attempt, and drops the write correlation. Never
    /// sent after a backend call: that attempt is owed to the core.
    FrameOpReleased {
        pid: u32,
        generation: u64,
        cmd_id: u64,
        operation: String,
    },
    /// Honest focus-dispatch completion from the owning AX worker (the SAME
    /// owner that observed the window). `cmd_id` carries the focus
    /// `request_id`; dispatch truth only - arrival is verified by later
    /// observations, never claimed here.
    FocusResult {
        pid: u32,
        generation: u64,
        cmd_id: u64,
        completion: AxCompletion,
    },
    /// Narrowly typed close-focus result from the owning AX worker (the
    /// SAME owner that observed the window): the frozen close stamp
    /// (`close_id`, `target`, `issued_rev`) plus the honest mechanical
    /// outcome. Sent only after the actual owner attempt or owner no-call
    /// (never pre-dispatch, never on queueing): the engine stages it as
    /// the next report's raw close-focus feedback row. No verdict ingress —
    /// the core settles from the row. Data lane (drops counted when full,
    /// never blocking).
    CloseFocusResult {
        pid: u32,
        generation: u64,
        cmd_id: u64,
        close_id: String,
        target: WindowId,
        issued_rev: u64,
        adapter_incarnation: String,
        core_generation: String,
        disposition: tiler_core::world_report::FocusDisposition,
        pre: Option<WindowId>,
        post: Option<WindowId>,
        foreground_proven: bool,
        arrival: Vec<tiler_core::world_report::ArrivalBracket>,
        attempt_ms: u64,
    },
    /// Owner-side selection-proof deferral (internal, never a verdict): the
    /// owning worker's pre-setter gate found the frozen proof rows
    /// incomplete or the original proof stamp moved, so no setter ran and
    /// no feedback stages. Carries the immutable request tuple, the owning
    /// app lifetime, and the exact queued command identity (no new wire
    /// id). The engine accepts only the exact still-current queued pending
    /// tuple: it resets `owner_queued` plus the stamp and retains the
    /// original deps and baselines, so evidence refresh or engine
    /// reevaluation can queue the same unstarted work again. Data lane
    /// (drops counted when full, never blocking); a dropped notification
    /// merely defers.
    SelectionFocusDeferred {
        pid: u32,
        generation: u64,
        focus_id: String,
        issued_revision: u64,
        adapter_incarnation: String,
        core_generation: String,
        cmd_id: u64,
        target: WindowId,
    },
    /// Raw mechanical view-attempt evidence from one proven select-drain
    /// outcome (never a verdict): the setter disposition plus the drain's
    /// native Space reads around the actuation. The engine resolves the
    /// retained transfer target by operation identity and stages the raw
    /// native SIDs on the report's dedicated native attempt keys (logical
    /// pre/post/baseline stay absent); the core translates them through
    /// its own adoption mapping at settle time (a live core lookup, never
    /// adapter mapping). `pre_sid`/`post_sid` are the real write-time
    /// reads; `baseline_sid` is the observation-time native current
    /// captured in the reply plan at dispatch. Unknown operations drop
    /// without evidence.
    /// Staged into the next world report so the core settles its retained
    /// planner-owned view target.
    /// Data lane (drops counted when full, never blocks); a dropped row
    /// merely delays settlement - retained core targets never re-actuate
    /// without fresh proof. No-call completions never stage here (park,
    /// retire, and abandon own them without synthetic evidence); this
    /// lane carries genuine read-carrying feedback only.
    ViewAttempt {
        operation_id: String,
        /// Exact core-owned output the attempt correlates on; `None` when no
        /// plan bound (the stage drops without a row).
        target_output: Option<tiler_core::directional::OutputId>,
        setter: tiler_core::world_report::FrameSetter,
        /// Typed physical current read immediately before the drain
        /// actuated (`None` unread).
        pre: Option<crate::runtime_types::SelectPhysical>,
        /// Typed physical current read immediately after the drain actuated
        /// (`None` unread/unproven).
        post: Option<crate::runtime_types::SelectPhysical>,
        /// Observation-time typed physical current for the target output
        /// captured at dispatch (`None` unread).
        baseline: Option<crate::runtime_types::SelectPhysical>,
        /// Adapter-bracketed membership read for an accepted exact detached
        /// post (`None` withholds proof; never focus evidence).
        post_member: Option<tiler_core::directional::WindowId>,
    },
    /// Raw mechanical membership-attempt evidence from one proven
    /// send-drain outcome (never a verdict): the setter disposition plus
    /// the drain-verified arrival Space. The engine resolves the retained
    /// transfer target (window plus target) by operation identity and
    /// stages the raw arrival SID on the report's dedicated native post
    /// key; the core translates it through its own adoption mapping at
    /// settle time (a live core lookup, never adapter mapping). Only
    /// unknown operations drop without evidence (raw native ids are
    /// core-owned: the adapter never drops an unmapped id). Staged
    /// into the next world report so the core settles its retained window
    /// transfer.
    MemberAttempt {
        operation_id: String,
        setter: tiler_core::world_report::FrameSetter,
        /// Native Space id read immediately before the drain actuated
        /// (`None` unread). Proven refusal needs this unchanged-readable
        /// preimage; anything else holds ambiguous.
        pre_sid: Option<u64>,
        /// Native Space id of the drain-verified arrival (`None` unless
        /// the drain proved arrival there).
        post_sid: Option<u64>,
    },
    /// Dedicated no-call membership evidence from one proved pre-call
    /// display refusal: zero native calls ran, so this never carries a
    /// setter disposition. `window` plus `operation_id` correlate
    /// exactly against the retained window transfer the engine resolves
    /// them by; `post_output`/`post_sid` are the effect owner's freshly
    /// observed native home (the pinned source), staged verbatim as the
    /// row's `post` with `pre` absent. Only the proved (`Observed`)
    /// refusal sends this job - an `Unknown` refusal stages nothing.
    /// Data lane (drops counted when full, never blocks); staged into
    /// the next world report like every member row.
    MemberRefusedBeforeCall {
        operation_id: String,
        window: String,
        post_output: tiler_core::directional::OutputId,
        post_sid: u64,
    },
    /// Raw mechanical native-creation evidence from one select-drain
    /// creation leg (never a verdict): the create leg's setter disposition
    /// plus the genuine native orders around it and, only on a verified
    /// exact append, the host-correlated created desktop id. Correlated by
    /// the desire's operation id plus logical plus output exactly - the
    /// core consumes only the first exact-correlated attempt per op and
    /// latches ambiguity on changed replays, so the drain reports once
    /// under the desire's identity. `order_after` repeats `order_before`
    /// when no verified delta was observed (never a fabricated empty
    /// after-order); `created_sid` is `Some` only for a verified append
    /// (never guessed). Staged into the next world report so the core
    /// binds the appended native to its retained trailing logical.
    /// Data lane (drops counted when full, never blocks).
    NativeCreation {
        operation_id: String,
        logical: String,
        output: tiler_core::directional::OutputId,
        setter: tiler_core::world_report::FrameSetter,
        order_before: Vec<u64>,
        order_after: Vec<u64>,
        created_sid: Option<u64>,
        attempt_ms: u64,
        /// Causal witness from the completed read that proved the
        /// after-image (plus the exact supplier publication on the delayed
        /// tile lane). Required evidence for deferring changed `Accepted`
        /// receipts; verdict-less rows otherwise stage directly.
        witness: crate::runtime_types::CreationWitness,
    },
    /// Scope-limited post-publication receipt reconcile: dispatch one report
    /// only when a pending creation receipt owes the next build or the
    /// current captured publication can promote a deferred one. Queued by
    /// the main-thread publisher after a native publication while the
    /// engine holds creation receipts; never a speculative wake and never
    /// a substitute for a real observation.
    CreationReceiptReconcile,
    /// One discarded deferred switch focus staged its terminal no-call
    /// row while idle: dispatch one observation-only report over
    /// retained truth so the build drains the row and core retires the
    /// retained focus request. Control lane (never dropped, strict
    /// FIFO with reports and actions, so causal order is preserved);
    /// queued once per staged row by the discard path. A no-op when an
    /// earlier queued report already drained the row. Never wakes app
    /// workers or rereads AX/CG state.
    DiscardedFocusReconcile,
    /// Owner arrival-capture readiness notification (evidence only, never a
    /// verdict): one owning per-app worker's ordered bracket reads for the
    /// frozen members it owns, sampled around one agreed watermark. The
    /// sender never bumps the shared clock for this job (it carries raw
    /// reads of a fixed sampled watermark), so multi-pid captures sharing
    /// one watermark stay jointly current. Data lane (drops counted when
    /// full, never blocking); a dropped notification merely defers — the
    /// pending intent stays bound for a later publication. The engine
    /// validates the exact current request tuple, app generation, watermark,
    /// and revision before retaining, then reevaluates the latest same-id
    /// deferred intent from the current reply.
    ArrivalCaptureReady {
        pid: u32,
        generation: u64,
        focus_id: String,
        issued_revision: u64,
        adapter_incarnation: String,
        core_generation: String,
        obs: u64,
        revision: u64,
        context_generation: u64,
        captures: Vec<crate::runtime_types::ArrivalCapture>,
    },
    /// Rendezvous for deterministic tests: processed in FIFO order, so a
    /// completed barrier proves every earlier job was processed.
    Barrier(mpsc::Sender<()>),
    /// Offline fault injection only: makes the engine thread panic to prove
    /// panic handling. Never sent by production paths.
    TestPanic,
}

/// Coherence-relevant pending input: a queued job whose truth the next
/// report may not incorporate. Only observations (legacy/scoped) and
/// terminates qualify - commands and feedback change planned state, not
/// observed truth, and launches register empty apps that change no plan.
/// Cloned out of the inbox under one lock for the emission gate to
/// classify (see `emission_coherent` in [`crate::world_runtime`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CoherencePending {
    Observation {
        pid: u32,
        generation: u64,
        seq: u64,
    },
    ScopedObservation {
        pid: u32,
        generation: u64,
        seq: u64,
        revision: u64,
    },
    Terminate {
        pid: u32,
        generation: u64,
    },
}

impl EngineJob {
    /// Data jobs share the bounded lane; control jobs (lifecycle, barriers,
    /// fault injection, user intent, read-only queries, gestures) bypass
    /// saturation but keep FIFO order with data. User intent
    /// ([`Self::InputAction`], [`Self::IndicatorSelect`]) rides the control
    /// lane so a saturated observation queue can never discard an
    /// authorized command before the core: every admitted command reaches
    /// the core FIFO in order, and only the drain serializes actuation.
    /// Observations and drain-evidence feedback stay bounded (drops
    /// counted, never blocking producers).
    fn is_data(&self) -> bool {
        matches!(
            self,
            Self::Observation { .. }
                | Self::ScopedObservation { .. }
                | Self::CursorSample { .. }
                | Self::ViewAttempt { .. }
                | Self::MemberAttempt { .. }
                | Self::MemberRefusedBeforeCall { .. }
                | Self::NativeCreation { .. }
                | Self::ArrivalCaptureReady { .. }
                | Self::AxResult { .. }
                | Self::FocusResult { .. }
                | Self::CloseFocusResult { .. }
                | Self::SelectionFocusDeferred { .. }
        )
    }
}

struct InboxState {
    queue: VecDeque<EngineJob>,
    data_len: usize,
    data_capacity: usize,
    closed: bool,
}

/// True when one buffered completion proves a native frame call actually
/// ran. A pre-call refusal stages no attempt and therefore owes no paired
/// read.
pub(crate) fn is_real_frame_result(job: &EngineJob) -> bool {
    matches!(job, EngineJob::AxResult { completion, .. }
        if !matches!(completion, crate::runtime_types::AxCompletion::FencedNoCall { .. }))
}

/// Coalescing identity of one buffered correlated frame result: the core
/// window plus its feedback lane. The core stages explicit placements and
/// controlled layouts in separate maps keyed by the exact `"<pid>_<wid>"`
/// window string, so a newer attempt supersedes an older one only within
/// its own lane. Buffered results belong to one worker (one app lifetime,
/// one generation), where `(wid, lane)` is equivalent to the core's window
/// string plus lane. Uncorrelated rows (lane `None`) and pre-call refusals
/// have no key: they stage on neither map and are ancillary.
fn frame_feedback_key(job: &EngineJob) -> Option<(u32, bool)> {
    match job {
        EngineJob::AxResult {
            wid,
            lane: Some(lane),
            ..
        } if is_real_frame_result(job) => Some((*wid, *lane)),
        _ => None,
    }
}

/// Retain at most `budget` buffered frame results, preferring correlated
/// real feedback, and reuse `results` as the storage: selected rows are
/// stably partitioned to the front in arrival order and the kept count is
/// returned, with discarded rows left after them.
///
/// A correlated attempt is latest-wins per core window and lane, so only its
/// newest occurrence can stage. On overflow a reverse scan finds the cutoff
/// after which the newest distinct correlated keys fit the budget, then a
/// forward pass keeps those last occurrences and fills leftover slots with
/// the newest ancillary rows (uncorrelated tokenless reveals and pre-call
/// refusals). Ancillary rows stage nothing and can never displace
/// correlated feedback. When the whole batch fits (`len <= budget`) it is
/// admitted as-is: the core's own latest-wins staging settles duplicates.
pub(crate) fn select_frame_feedback(results: &mut [EngineJob], budget: usize) -> usize {
    debug_assert!(
        results
            .iter()
            .all(|job| matches!(job, EngineJob::AxResult { .. })),
        "only buffered frame results are selectable"
    );
    let len = results.len();
    if len == 0 || budget == 0 {
        return 0;
    }
    if len <= budget {
        return len;
    }
    // Overflow: locate the oldest retained last occurrence of each
    // correlated key. Each suffix duplicate check is one scan, so the whole
    // selection stays quadratic, allocation-free, and under one inbox lock.
    let mut correlated_last = 0usize;
    let mut cutoff = 0usize;
    for index in (0..len).rev() {
        let Some(key) = frame_feedback_key(&results[index]) else {
            continue;
        };
        if results[index + 1..]
            .iter()
            .any(|newer| frame_feedback_key(newer) == Some(key))
        {
            continue;
        }
        correlated_last += 1;
        cutoff = index;
        if correlated_last == budget {
            break;
        }
    }
    let remaining = budget - correlated_last;
    let ancillary_total = results
        .iter()
        .filter(|job| frame_feedback_key(job).is_none())
        .count();
    let ancillary_cutoff = ancillary_total.saturating_sub(remaining);
    let mut kept = 0;
    let mut ancillary_seen = 0;
    let mut index = 0;
    while index < len {
        let selected = if let Some(key) = frame_feedback_key(&results[index]) {
            index >= cutoff
                && !results[index + 1..]
                    .iter()
                    .any(|newer| frame_feedback_key(newer) == Some(key))
        } else {
            // Ancillary rows keep only the newest `remaining` arrivals.
            let selected = ancillary_seen >= ancillary_cutoff;
            ancillary_seen += 1;
            selected
        };
        if selected {
            // Stable in-place partition: move the selected row to the front
            // without disturbing the order of already selected rows.
            results[kept..=index].rotate_right(1);
            kept += 1;
        }
        index += 1;
    }
    kept
}

/// Wake-driven bounded inbox: one `Mutex` plus one `Condvar`, no polling.
/// One strict FIFO queue keeps submission order (a barrier proves every
/// earlier job was processed); only observation/feedback data admission is
/// bounded (`try_send_data` drops counted when full) while user intent,
/// lifecycle, queries, gestures, barriers, and stop admission bypass
/// saturation (`send_control` fails only when closed). A paired publication
/// (frame results plus their fresh owner read) is one admission, so the
/// supported depth of one still fits both.
pub(crate) struct Inbox {
    state: Mutex<InboxState>,
    wake: Condvar,
    /// Owner-worker runloop signals waiting for data capacity. A worker
    /// registers (with a token) only while it retains unsent observation
    /// work and the lane is full; the engine wakes every registration
    /// AFTER a data dequeue frees a slot. This keeps capacity recovery
    /// event-driven: no worker parks forever on a drained inbox, and idle
    /// workers pay nothing.
    backpressure: Mutex<BackpressureState>,
}

#[derive(Debug, Default)]
struct BackpressureState {
    next_token: u64,
    waiters: Vec<(u64, crate::ffi::MainWakeSignal)>,
}

impl Inbox {
    pub(crate) fn new(data_capacity: usize) -> Self {
        Self {
            state: Mutex::new(InboxState {
                queue: VecDeque::new(),
                data_len: 0,
                data_capacity,
                closed: false,
            }),
            wake: Condvar::new(),
            backpressure: Mutex::new(BackpressureState::default()),
        }
    }

    /// Register one owner worker's runloop signal as waiting for data
    /// capacity. Call AFTER a refused data send and BEFORE re-checking
    /// capacity, so a dequeue that lands in between is either seen by the
    /// check or wakes the registration; the caller clears it on every
    /// return and re-registers only while still blocked.
    pub(crate) fn note_backpressure(&self, signal: crate::ffi::MainWakeSignal) -> u64 {
        let mut state = self
            .backpressure
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state.next_token = state.next_token.wrapping_add(1).max(1);
        let token = state.next_token;
        state.waiters.push((token, signal));
        token
    }

    pub(crate) fn clear_backpressure(&self, token: u64) {
        self.backpressure
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .waiters
            .retain(|(registered, _)| *registered != token);
    }

    /// Whether one more data admission could succeed now. Closed lanes
    /// report false (no capacity can recover after teardown).
    pub(crate) fn data_capacity_available(&self) -> bool {
        let state = self.state.lock().expect("inbox mutex");
        !state.closed && state.data_len < state.data_capacity
    }

    /// Whether a native creation receipt is still queued behind the job
    /// the engine is processing. Called only from engine settles of the
    /// shared creation-receipt hint, which hold Shared across this scan
    /// (Shared -> Inbox; inbox code never locks Shared) so a receipt
    /// admitted concurrently cannot slip between scan and settle. Reads
    /// only; the queue is untouched.
    pub(crate) fn has_queued_native_creation(&self) -> bool {
        let state = self.state.lock().expect("inbox mutex");
        state
            .queue
            .iter()
            .any(|job| matches!(job, EngineJob::NativeCreation { .. }))
    }

    /// Wake every capacity-starved owner after a data dequeue. Called with
    /// no inbox lock held; registrations are consumed (a still-blocked
    /// worker re-registers before its next park).
    fn wake_backpressured(&self) {
        let waiters: Vec<(u64, crate::ffi::MainWakeSignal)> = std::mem::take(
            &mut self
                .backpressure
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .waiters,
        );
        for (_, signal) in waiters {
            signal.signal();
        }
    }

    /// Retained feedback bound for one owning worker: the number of results
    /// a fresh lane admits alongside its paired read. One slot always
    /// reserves the read, and the depth-one floor still carries its newest
    /// result, so the supported depth of one retains one.
    pub(crate) fn frame_feedback_capacity(&self) -> usize {
        let capacity = self.state.lock().expect("inbox mutex").data_capacity;
        capacity.saturating_sub(1).max(1)
    }

    pub(crate) fn send_control(&self, job: EngineJob) -> bool {
        debug_assert!(!job.is_data());
        let mut state = self.state.lock().expect("inbox mutex");
        if state.closed {
            return false;
        }
        state.queue.push_back(job);
        self.wake.notify_one();
        true
    }

    pub(crate) fn try_send_data(&self, job: EngineJob) -> bool {
        debug_assert!(job.is_data());
        let mut state = self.state.lock().expect("inbox mutex");
        if state.closed || state.data_len >= state.data_capacity {
            return false;
        }
        state.data_len += 1;
        state.queue.push_back(job);
        self.wake.notify_one();
        true
    }

    /// Publish completed frame writes immediately before their owner snapshot.
    /// The pair is one data admission: the selected results and the fresh
    /// owner read enter under one lock, so a report can never drain their
    /// attempts against pre-write facts in between.
    ///
    /// Admission spends the remaining slot budget instead of accepting every
    /// queued result: one slot is reserved for the read (except at the
    /// depth-one floor, where the single free slot still carries one result
    /// plus the read). Within that budget the newest correlated real attempts
    /// win, coalescing latest-per-window and lane, while uncorrelated rows
    /// and pre-call refusals only fill leftover slots. A batch that fits is
    /// admitted as-is. Discarded rows stay in `preceding` for the caller's
    /// existing drop accounting, and a saturated lane refuses the pair
    /// intact.
    pub(crate) fn try_send_observation(
        &self,
        observation: EngineJob,
        preceding: &mut Vec<EngineJob>,
    ) -> bool {
        if preceding.is_empty() {
            return self.try_send_data(observation);
        }
        let mut state = self.state.lock().expect("inbox mutex");
        if state.closed {
            return false;
        }
        let free = state.data_capacity.saturating_sub(state.data_len);
        if free == 0 {
            return false;
        }
        let budget = if free == 1 { 1 } else { free - 1 };
        let admitted = select_frame_feedback(preceding, budget);
        state.queue.extend(preceding.drain(..admitted));
        state.queue.push_back(observation);
        state.data_len += admitted + 1;
        self.wake.notify_one();
        true
    }

    /// Block until a job arrives or stop/close is signalled. Strict FIFO.
    pub(crate) fn recv(&self, stop: &AtomicBool) -> Option<EngineJob> {
        let mut state = self.state.lock().expect("inbox mutex");
        loop {
            if state.closed || stop.load(Ordering::SeqCst) {
                return None;
            }
            if let Some(job) = state.queue.pop_front() {
                let freed_data = job.is_data();
                if freed_data {
                    state.data_len -= 1;
                }
                drop(state);
                if freed_data {
                    // Data capacity committed above; wake workers that were
                    // waiting for a slot second, outside the inbox lock.
                    self.wake_backpressured();
                }
                return Some(job);
            }
            state = self.wake.wait(state).expect("inbox mutex");
        }
    }

    /// Close admission and invalidate queued work. Returns
    /// `(control_dropped, data_dropped)`.
    pub(crate) fn close_and_drain(&self) -> (u64, u64) {
        let mut state = self.state.lock().expect("inbox mutex");
        state.closed = true;
        let mut control = 0u64;
        let mut data = 0u64;
        for job in state.queue.drain(..) {
            if job.is_data() {
                data += 1;
            } else {
                control += 1;
            }
        }
        state.data_len = 0;
        self.wake.notify_all();
        drop(state);
        // Capacity is closed, never recovered; still wake every registered
        // owner so none remains parked waiting for a slot that cannot free.
        self.wake_backpressured();
        (control, data)
    }

    pub(crate) fn wake_all(&self) {
        self.wake.notify_all();
    }

    /// Snapshot the queued coherence-relevant inputs (observations and
    /// terminates) as small descriptors under one lock. The engine-thread
    /// emission gate classifies each as will-incorporate (blocks actuation)
    /// or will-drop (ignored): stale queued truth must never suppress an
    /// honest snapshot, and a drop never dispatches a successor - so
    /// blocking on it would stall convergence with no recovery. Reads only;
    /// the queue is untouched.
    pub(crate) fn coherence_pending(&self) -> Vec<CoherencePending> {
        let state = self.state.lock().expect("inbox mutex");
        state
            .queue
            .iter()
            .filter_map(|job| match job {
                EngineJob::Observation {
                    pid,
                    generation,
                    seq,
                    ..
                } => Some(CoherencePending::Observation {
                    pid: *pid,
                    generation: *generation,
                    seq: *seq,
                }),
                EngineJob::ScopedObservation {
                    pid,
                    generation,
                    seq,
                    snapshot,
                    ..
                } => Some(CoherencePending::ScopedObservation {
                    pid: *pid,
                    generation: *generation,
                    seq: *seq,
                    revision: snapshot.revision,
                }),
                EngineJob::Terminate { pid, generation } => Some(CoherencePending::Terminate {
                    pid: *pid,
                    generation: *generation,
                }),
                _ => None,
            })
            .collect()
    }
}

/// Test-only worker drain mark: one owning worker's end-of-pass proof that
/// every frame batch through `drained_rev` is terminally accounted (actuated
/// or fenced, including superseded, stale, redundant, and stop-fenced) for
/// the exact `generation`. `sends_attempted` counts every worker-to-engine
/// inbox send attempt so far (observations plus frame and focus completions,
/// including queue-full drops: a dropped attempt can never arrive late, so
/// send-count equality across two passes still proves quiescence).
/// `pending` names retained unsent observations the next pass will retry.
/// `terminal` marks the final pre-exit mark: the worker sends nothing after
/// it, so one engine barrier after a terminal mark settles the lifetime.
/// `dropped_unsent` is only meaningful with `terminal`: retained observations
/// abandoned at exit. They were never enqueued, so no engine tail exists for
/// them. The engine fence plus the two-mark equality check (or the terminal
/// short-circuit) turns these into causal settlement (see
/// [`crate::runtime::RuntimeHandle::wait_app_settled_for_test`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WorkerDrainMark {
    pub(crate) generation: u64,
    pub(crate) drained_rev: u64,
    pub(crate) sends_attempted: u64,
    pub(crate) pending: bool,
    pub(crate) terminal: bool,
    pub(crate) dropped_unsent: bool,
}

/// Atomic outcome of one worker multiplex drain on a [`FrameSlot`]: a taken
/// batch with its revision, a quiet pass with the revision verifiably
/// observed empty, or teardown. `Quiet` carries the observed revision so the
/// worker never names a revision it did not see drained.
#[derive(Debug)]
pub(crate) enum FrameWait {
    Batch(u64, Vec<FrameCommand>),
    Quiet(u64),
    Stopped,
}

impl WorkerDrainMark {
    pub(crate) fn pass(
        generation: u64,
        drained_rev: u64,
        sends_attempted: u64,
        pending: bool,
    ) -> Self {
        Self {
            generation,
            drained_rev,
            sends_attempted,
            pending,
            terminal: false,
            dropped_unsent: false,
        }
    }

    pub(crate) fn terminal(
        generation: u64,
        drained_rev: u64,
        sends_attempted: u64,
        dropped_unsent: bool,
    ) -> Self {
        Self {
            generation,
            drained_rev,
            sends_attempted,
            pending: false,
            terminal: true,
            dropped_unsent,
        }
    }
}

/// One accepted desired-set update for a [`FrameSlot`].
#[derive(Debug, Default)]
pub(crate) struct FrameSlotUpdate {
    /// Pending ordinary commands the newer set replaced (latest-wins).
    pub(crate) coalesced: usize,
    /// Owed one-shot placements cancelled because the accepted reply no
    /// longer publishes exactly their `(window, token)` (absent, withdrawn,
    /// held, replaced, or an old generation). None started, so the caller
    /// releases their spend.
    pub(crate) withdrawn: Vec<FrameCommand>,
}

/// The checked write identity of the one native frame transaction a slot
/// may have in flight. Stored under the slot lock when the worker binds it
/// immediately before the backend call and dropped when that call returns;
/// newer accepted replies compare only this record (never the drained
/// pending set) and latch the first authority-loss cause. Identical
/// republishes leave the record untouched, so they cannot abort the
/// remaining legs; a later reply that restores the same target after a
/// revocation cannot clear the latched cause either.
#[derive(Debug, PartialEq, Eq)]
struct InFlightFrame {
    ticket: u64,
    write: FrameWrite,
    /// First authority-loss cause latched by an accepted reply. Never
    /// overwritten: revoke-then-restore must stay fenced.
    loss: Option<FrameFenceCause>,
}

/// Copy of one command's write identity. Only the one in-flight command is
/// retained; the window is identified by its numeric id (unique per app),
/// so no window string is cloned.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct FrameWrite {
    pub(crate) wid: u32,
    pub(crate) x: i32,
    pub(crate) y: i32,
    pub(crate) w: i32,
    pub(crate) h: i32,
    pub(crate) topology_revision: u64,
    pub(crate) domain: Option<tiler_core::session::DomainKey>,
    /// Exact explicit-placement token, if the transaction is a one-shot.
    pub(crate) operation: Option<String>,
}

impl FrameWrite {
    fn of(cmd: &FrameCommand) -> Self {
        Self {
            wid: cmd.wid,
            x: cmd.x,
            y: cmd.y,
            w: cmd.w,
            h: cmd.h,
            topology_revision: cmd.topology_revision,
            domain: cmd.domain.clone(),
            operation: cmd.operation.clone(),
        }
    }

    fn same_write(&self, cmd: &FrameCommand) -> bool {
        self.wid == cmd.wid
            && self.x == cmd.x
            && self.y == cmd.y
            && self.w == cmd.w
            && self.h == cmd.h
            && self.topology_revision == cmd.topology_revision
            && self.domain == cmd.domain
            && self.operation == cmd.operation
    }

    /// First changed identity category (fixed order, deterministic).
    fn changed_field(&self, cmd: &FrameCommand) -> FrameChangeField {
        if (self.x, self.y, self.w, self.h) != (cmd.x, cmd.y, cmd.w, cmd.h) {
            FrameChangeField::Rect
        } else if self.topology_revision != cmd.topology_revision {
            FrameChangeField::Topology
        } else if self.domain != cmd.domain {
            FrameChangeField::Domain
        } else {
            FrameChangeField::Placement
        }
    }
}

/// Fixed changed-field category for the bounded frame-set witness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameChangeField {
    Rect,
    Topology,
    Domain,
    Placement,
}

/// Why the accepted desired state no longer authorizes the in-flight
/// transaction. `Copy` so the native gates can re-check it between legs and
/// before a setter rejoin without cloning anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameFenceCause {
    /// A newer accepted command names a different write identity.
    Changed(FrameChangeField),
    /// A newer accepted reply withdrew frame-write authority.
    Withdrawn(FrameWithdrawal),
}

impl FrameFenceCause {
    /// Bounded, title-free `position_fence`/`size_fence` witness token:
    /// static old/new authority categories plus at most one fixed field.
    /// Never window names, titles, bundle text, paths, or formatted ids.
    #[cfg(target_os = "macos")]
    pub(crate) fn witness(self) -> &'static str {
        match self {
            Self::Changed(FrameChangeField::Rect) => "controlled:rect",
            Self::Changed(FrameChangeField::Topology) => "controlled:topology",
            Self::Changed(FrameChangeField::Domain) => "controlled:domain",
            Self::Changed(FrameChangeField::Placement) => "controlled:placement",
            Self::Withdrawn(FrameWithdrawal::Held) => "controlled:held",
            Self::Withdrawn(FrameWithdrawal::Unactuated) => "controlled:unactuated",
            Self::Withdrawn(FrameWithdrawal::Gone) => "controlled:gone",
            Self::Withdrawn(FrameWithdrawal::Placement) => "placement:withdrawn",
        }
    }
}

/// Why an accepted reply stopped authorizing a frame write for one window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameWithdrawal {
    /// Published with a hold or an untouched lane that authorizes no write.
    Held,
    /// Published but not actuated (outside the current scope or no effective
    /// frame to write).
    Unactuated,
    /// Lifetime proven gone by the app's complete authoritative roster.
    Gone,
    /// An explicit placement's exact `(window, token)` is no longer
    /// published.
    Placement,
}

/// Borrowed view of one accepted reply's frame-write authority, used only
/// when a slot actually has a bound transaction whose write no newer
/// command names. It is evaluated on demand (one window), so an accepted
/// reply allocates no per-app roster/withdrawal maps; the engine publishes
/// one full snapshot per report, and the view can consult the reply rows,
/// the retained roster, the accepted explicit-placement authorizations,
/// and the current scope directly.
pub(crate) trait FrameFenceView {
    /// Authority-loss verdict for the bound write of `pid`, or `None` when
    /// the reply still authorizes exactly that write (or proves nothing
    /// about it, e.g. a sparse reply that omits the window).
    fn cause(&self, pid: u32, write: &FrameWrite) -> Option<FrameFenceCause>;
}

/// View for callers with no reply authority context (unit tests and the
/// legacy test-only publication path): never fences.
#[cfg(test)]
pub(crate) struct NoFrameFenceView;

#[cfg(test)]
impl FrameFenceView for NoFrameFenceView {
    fn cause(&self, _pid: u32, _write: &FrameWrite) -> Option<FrameFenceCause> {
        None
    }
}

/// Result of atomically checking a taken command and binding it as the
/// slot's one in-flight transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameStart {
    /// Bound to `ticket`; the backend may apply now.
    Ready(u64),
    /// A newer accepted state no longer names this write.
    Superseded,
    /// The command's one-shot placement authority is gone.
    Withdrawn,
}

/// Inter-leg state of the bound transaction, re-read under the slot lock
/// between native legs. `Copy`.
#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InFlightState {
    /// Still the current intent; no accepted reply has changed it.
    Current,
    /// First latched authority-loss cause (never cleared).
    Lost(FrameFenceCause),
    /// No longer the bound transaction (retired/stopped): fail closed.
    Retired,
}

/// Authority-loss verdict for the one in-flight transaction against a new
/// accepted set. An identical command for the same window (the common
/// republish) keeps it alive; a different command latches the first changed
/// identity field; no command is a sparse no-op unless the reply proves a
/// withdrawal (or the explicit placement token stopped being published).
fn in_flight_loss<V: FrameFenceView>(
    inflight: &InFlightFrame,
    next: &[FrameCommand],
    pid: u32,
    view: &V,
) -> Option<FrameFenceCause> {
    let newer = next
        .iter()
        .find(|candidate| candidate.wid == inflight.write.wid);
    match newer {
        Some(candidate) if inflight.write.same_write(candidate) => None,
        Some(candidate) => Some(FrameFenceCause::Changed(
            inflight.write.changed_field(candidate),
        )),
        // No new command names this window (an identical republish can be
        // suppressed, e.g. a spent one-shot). Ask the reply view only now:
        // an unchanged exact target/authority stays current; a relevant
        // hold/domain/rect/topology/withdrawal fences with a typed cause.
        None => view.cause(pid, &inflight.write),
    }
}

/// Latest-wins frame slot for one app worker. `set_latest` replaces the
/// whole pending desired set so rapid re-plans coalesce but never lose the
/// final desired state - including a whole EMPTY desired set, which
/// supersedes pending desired state when windows are removed/closed.
///
/// One exception: a command carrying an explicit placement token
/// ([`FrameCommand::operation`]) is a one-shot imperative whose token was
/// already spent at handoff. The accepted reply is its only authority, so
/// the slot is told which `(window, token)` pairs that reply still
/// publishes eligible and keeps an owed one-shot only while its exact pair
/// stays authorized - across batches for other windows or a whole empty set.
/// A reply that stops publishing it (dropped, held, withdrawn, replaced, or
/// old generation) cancels the never-started command, which the caller
/// releases for a later eligible republish. A newer row for the same window
/// supersedes it too. Kept one-shots lead the batch, so a revision bump can
/// never fence them.
///
/// Every accepted `set_latest` bumps a revision token so a worker holding a
/// taken batch can drop the desired-state remainder the newer state already
/// superseded. That revision is the *pending* watermark, not the in-flight
/// authority: the slot keeps exactly one [`InFlightFrame`] bound by the
/// worker immediately before a backend call, so an identical republish (or
/// a reply that merely omits the window) never fences that transaction,
/// while a real change or proven withdrawal latches the first cause and
/// withholds its remaining legs. Stopping drops the pending set and the
/// bound transaction (queued work and in-flight legs are invalidated on
/// terminate).
///
/// Public so the scoped effect hook can name it; construction and mutation
/// stay crate-internal.
#[derive(Debug)]
pub struct FrameSlot {
    state: Mutex<FrameSlotState>,
    wake: Condvar,
    /// Owner-worker runloop wake, attached by `app_worker_main` at startup.
    /// Publishers signal it AFTER committing the new latest set (or stop),
    /// so a worker parked on its own runloop returns without polling.
    /// `None` until attach (portable/test slots that never park).
    runloop_wake: Mutex<Option<crate::ffi::MainWakeSignal>>,
    /// Test-only drain-mark gate: unset in production. Only terminal
    /// (pre-exit) marks record unarmed, so a teardown that precedes arming
    /// still proves settlement; ordinary passes early-return on one atomic
    /// load with no lock and no wake. Armed by
    /// [`crate::runtime::RuntimeHandle::wait_app_settled_for_test`] before
    /// waiting; marks never affect scheduling or policy.
    mark_armed: AtomicBool,
}

#[derive(Debug)]
struct FrameSlotState {
    latest: Option<Vec<FrameCommand>>,
    /// Still-authorized explicit placements from the most recent accepted
    /// reply, keyed by runtime window id. This app's windows only.
    authorized: BTreeMap<String, String>,
    /// One native frame transaction in flight (bound immediately before the
    /// backend call, retired when it returns), or `None` between commands.
    inflight: Option<InFlightFrame>,
    /// Monotonic ticket source for [`InFlightFrame::ticket`]; never reused,
    /// so a stale inter-leg check can never match a newer transaction.
    inflight_seq: u64,
    stopped: bool,
    rev: u64,
    mark_seq: u64,
    mark: Option<WorkerDrainMark>,
}

impl FrameSlot {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(FrameSlotState {
                latest: None,
                authorized: BTreeMap::new(),
                inflight: None,
                inflight_seq: 0,
                stopped: false,
                rev: 0,
                mark_seq: 0,
                mark: None,
            }),
            wake: Condvar::new(),
            runloop_wake: Mutex::new(None),
            mark_armed: AtomicBool::new(false),
        }
    }

    /// Attach the owning worker's shareable runloop signal. Signal-before-
    /// attach is retained: an already-stopped slot pokes immediately so the
    /// worker's next park returns instead of sleeping through teardown.
    pub(crate) fn attach_runloop_wake(&self, signal: crate::ffi::MainWakeSignal) {
        let stopped = {
            let state = self.state.lock().expect("frame slot mutex");
            *self.runloop_wake.lock().expect("frame slot wake mutex") = Some(signal.clone());
            state.stopped
        };
        if stopped {
            signal.signal();
        }
    }

    /// Poke the owning worker's runloop park, if one is attached. Called
    /// only AFTER the sticky state (latest set / stopped) is committed.
    fn notify_runloop(&self) {
        let signal = self
            .runloop_wake
            .lock()
            .expect("frame slot wake mutex")
            .clone();
        if let Some(signal) = signal {
            signal.signal();
        }
    }

    /// Replace the pending desired set and record which explicit placements
    /// the accepted reply still authorizes. Returns `None` when stopped
    /// (caller counts the invalidation), else what this set replaced: the
    /// ordinary commands it coalesced and the never-started one-shots it
    /// cancelled (their spend must be released).
    #[cfg(test)]
    pub(crate) fn set_latest(
        &self,
        pid: u32,
        cmds: Vec<FrameCommand>,
        authorized: &BTreeMap<String, String>,
        generation: u64,
    ) -> Option<FrameSlotUpdate> {
        self.set_latest_scoped(pid, cmds, authorized, generation, &NoFrameFenceView)
    }

    /// Replace the pending desired set and check any bound transaction
    /// against a borrowed view of the accepted reply's write authority.
    /// Pending work remains latest-wins, but the bound transaction is fenced only
    /// by what this reply actually proves changed or withdrew - an
    /// identical republish, a sparse no-row reply, or a sibling update
    /// keeps in-flight work alive. The view is evaluated at most once and
    /// only when a transaction is bound and no newer command names it, so
    /// a reply with nothing in flight costs no allocation.
    pub(crate) fn set_latest_scoped<V: FrameFenceView>(
        &self,
        pid: u32,
        cmds: Vec<FrameCommand>,
        authorized: &BTreeMap<String, String>,
        generation: u64,
        view: &V,
    ) -> Option<FrameSlotUpdate> {
        let mut state = self.state.lock().expect("frame slot mutex");
        if state.stopped {
            return None;
        }
        // This app's authorizations only (the reply's map covers every app).
        state.authorized = authorized
            .iter()
            .filter(|(window, _)| {
                crate::runtime_types::parse_window_id(window).is_some_and(|(wpid, _)| wpid == pid)
            })
            .map(|(window, operation)| (window.clone(), operation.clone()))
            .collect();
        // One-shot placements first (see the type docs): they are the only
        // commands a revision bump must never fence.
        let (one_shot, desired): (Vec<FrameCommand>, Vec<FrameCommand>) =
            cmds.into_iter().partition(|cmd| cmd.operation.is_some());
        let targeted: BTreeSet<&str> = one_shot
            .iter()
            .chain(desired.iter())
            .map(|cmd| cmd.window.as_str())
            .collect();
        let mut next = Vec::with_capacity(
            state.latest.as_ref().map_or(0, Vec::len) + one_shot.len() + desired.len(),
        );
        let mut update = FrameSlotUpdate::default();
        for cmd in state.latest.take().unwrap_or_default() {
            let Some(operation) = cmd.operation.as_deref() else {
                update.coalesced += 1;
                continue;
            };
            // Retain only the exact still-authorized pair; the reply is the
            // authority (a spend is not a withdrawal, and a redundant frame
            // is not a withdrawal either).
            let still_authorized = cmd.generation == generation
                && state.authorized.get(&cmd.window).map(String::as_str) == Some(operation);
            if !still_authorized || targeted.contains(cmd.window.as_str()) {
                update.withdrawn.push(cmd);
            } else {
                next.push(cmd);
            }
        }
        next.extend(one_shot);
        next.extend(desired);
        // Compare the single in-flight transaction against this accepted
        // set. Only that command matters: an identical republish (or a
        // sibling/window-other-app update) leaves it untouched, while a
        // changed identity or a proven withdrawal latches the first cause.
        // The latch is never cleared, so revoke-then-identical-restore stays
        // fenced.
        let latched = state
            .inflight
            .as_ref()
            .filter(|inflight| inflight.loss.is_none())
            .and_then(|inflight| in_flight_loss(inflight, &next, pid, view));
        if let Some(cause) = latched
            && let Some(inflight) = state.inflight.as_mut()
        {
            inflight.loss = Some(cause);
        }
        state.latest = Some(next);
        state.rev += 1;
        self.wake.notify_one();
        drop(state);
        // Sticky latest set is committed above; poke the owning worker's
        // runloop park second (the condvar covers test-only blocking takes).
        self.notify_runloop();
        Some(update)
    }

    /// Atomically check one taken command against the latest accepted state
    /// and bind it as the slot's single in-flight transaction. Called by
    /// the worker when the command starts (before stop/generation/topology/
    /// redundant checks, so the original coarse last-wins fence still wins);
    /// the worker retires the ticket on every non-dispatch path.
    ///
    /// The check and the bind share one critical section: no accepted
    /// publication can land between them unseen. After binding, later
    /// publications compare only this record and latch the first cause.
    pub(crate) fn begin_in_flight(&self, cmd: &FrameCommand, taken_rev: u64) -> FrameStart {
        let mut state = self.state.lock().expect("frame slot mutex");
        if state.stopped {
            return FrameStart::Superseded;
        }
        // A slot applies one transaction at a time; a leftover record means
        // the previous call never retired (programming error), so refuse
        // rather than overwrite authority.
        debug_assert!(
            state.inflight.is_none(),
            "frame slot in-flight record not retired"
        );
        if state.inflight.is_some() {
            return FrameStart::Superseded;
        }
        match cmd.operation.as_deref() {
            // A one-shot placement leads the batch (see the slot docs), so
            // a newer accepted set never fences its not-yet-started attempt;
            // only the exact `(window, token)` the latest accepted reply
            // still publishes authorizes it. Cancelled here before any
            // native call, so the caller releases its spend.
            Some(operation) => {
                if state.authorized.get(&cmd.window).map(String::as_str) != Some(operation) {
                    return FrameStart::Withdrawn;
                }
            }
            // Ordinary desired-state rows keep the coarse last-wins fence:
            // any accepted publication since the take supersedes the whole
            // not-yet-started remainder, even an identical republish. This
            // is checked under the same mutex as the bind, so a publication
            // cannot slip between the check and the record that would make
            // it visible later.
            None => {
                if state.rev != taken_rev {
                    return FrameStart::Superseded;
                }
            }
        }
        state.inflight_seq = state.inflight_seq.wrapping_add(1);
        let ticket = state.inflight_seq;
        state.inflight = Some(InFlightFrame {
            ticket,
            write: FrameWrite::of(cmd),
            loss: None,
        });
        FrameStart::Ready(ticket)
    }

    /// Retire the bound transaction after the backend call returns. A stale
    /// ticket never retires a newer transaction.
    pub(crate) fn end_in_flight(&self, ticket: u64) {
        let mut state = self.state.lock().expect("frame slot mutex");
        if state
            .inflight
            .as_ref()
            .is_some_and(|frame| frame.ticket == ticket)
        {
            state.inflight = None;
        }
    }

    /// Inter-leg re-read of the bound transaction: `Retired` (fail closed)
    /// when the ticket is no longer the bound one.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn inflight_state(&self, ticket: u64) -> InFlightState {
        let state = self.state.lock().expect("frame slot mutex");
        match &state.inflight {
            Some(frame) if frame.ticket == ticket => match frame.loss {
                Some(cause) => InFlightState::Lost(cause),
                None => InFlightState::Current,
            },
            _ => InFlightState::Retired,
        }
    }

    /// Whether the most recent accepted reply still publishes exactly this
    /// `(window, token)` placement. A taken one-shot may only start while
    /// this holds: the reply, not the spend, is the authority.
    #[cfg(test)]
    pub(crate) fn op_authorized(&self, window: &str, operation: &str) -> bool {
        self.state
            .lock()
            .expect("frame slot mutex")
            .authorized
            .get(window)
            .is_some_and(|token| token == operation)
    }

    /// Current revision token: bumped by every accepted `set_latest`.
    pub(crate) fn current_rev(&self) -> u64 {
        self.state.lock().expect("frame slot mutex").rev
    }

    /// Arm test-only drain marking (idempotent). Production never arms:
    /// unarmed passes cost one atomic load and never lock or wake.
    pub(crate) fn arm_drain_mark(&self) {
        self.mark_armed.store(true, Ordering::SeqCst);
        // A parked worker may have recorded its last (unarmed) pass before
        // this fence armed. Poke it so it takes one fresh turn and records
        // a post-arm mark: a test-only wake, never a production cadence.
        self.notify_runloop();
    }

    /// Request one fresh owner pass for the settlement fence: poke the
    /// attached owner wake without changing any sticky state. The fence
    /// must not rely on a polling cadence to obtain its post-flush
    /// quiescence mark; the owner otherwise parks as soon as its last pass
    /// ends. Test-only (production never calls it).
    pub(crate) fn request_owner_pass_for_test(&self) {
        self.notify_runloop();
    }

    /// Record one worker end-of-pass drain mark. Terminal (pre-exit) marks
    /// record unconditionally so a teardown that precedes arming still
    /// proves settlement; ordinary nonterminal marks early-return unarmed
    /// (one atomic load, no lock, no wake). Only armed passes wake.
    pub(crate) fn note_drain(&self, mark: WorkerDrainMark) {
        if !mark.terminal && !self.mark_armed.load(Ordering::SeqCst) {
            return;
        }
        let mut state = self.state.lock().expect("frame slot mutex");
        state.mark_seq += 1;
        state.mark = Some(mark);
        self.wake.notify_all();
    }

    /// Current mark sequence (baseline for [`FrameSlot::wait_drain`]).
    pub(crate) fn mark_seq(&self) -> u64 {
        self.state.lock().expect("frame slot mutex").mark_seq
    }

    /// Bounded event wait for a drain mark past `baseline_seq` naming
    /// `generation` drained through at least `want_rev`. Check-then-wait
    /// under the slot lock (no lost wake); never holds shared state.
    /// Returns the mark plus its sequence, or `None` on the deadline.
    pub(crate) fn wait_drain(
        &self,
        baseline_seq: u64,
        generation: u64,
        want_rev: u64,
        deadline: Instant,
    ) -> Option<(u64, WorkerDrainMark)> {
        let mut state = self.state.lock().expect("frame slot mutex");
        loop {
            if state.mark_seq > baseline_seq
                && let Some(mark) = state.mark
                && mark.generation == generation
                && mark.drained_rev >= want_rev
            {
                return Some((state.mark_seq, mark));
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (guard, _) = self
                .wake
                .wait_timeout(state, deadline - now)
                .expect("frame slot mutex");
            state = guard;
        }
    }

    /// Baseline-independent terminal-mark read: the recorded final mark for
    /// `generation` drained through at least `want_rev`, if any. A slot has
    /// at most one teardown, so a terminal mark is never stale: when the
    /// worker parked in teardown before the caller read its baseline, this
    /// (plus one engine barrier) still settles the lifetime.
    pub(crate) fn terminal_mark(
        &self,
        generation: u64,
        want_rev: u64,
    ) -> Option<(u64, WorkerDrainMark)> {
        let state = self.state.lock().expect("frame slot mutex");
        if let Some(mark) = state.mark
            && mark.generation == generation
            && mark.terminal
            && mark.drained_rev >= want_rev
        {
            return Some((state.mark_seq, mark));
        }
        None
    }

    /// Blocking take used by unit tests; production workers drain with
    /// [`FrameSlot::take_batch_or_quiet`] then park on their runloop wake.
    #[cfg_attr(not(test), allow(dead_code))]
    fn take_versioned(&self, stop: &AtomicBool) -> Option<(u64, Vec<FrameCommand>)> {
        let mut state = self.state.lock().expect("frame slot mutex");
        loop {
            if state.stopped || stop.load(Ordering::SeqCst) {
                return None;
            }
            if let Some(cmds) = state.latest.take() {
                return Some((state.rev, cmds));
            }
            state = self.wake.wait(state).expect("frame slot mutex");
        }
    }

    /// Non-blocking multiplex drain with an atomic observation: takes a
    /// pending set or reports the revision observed empty under one guard.
    /// `Quiet(rev)` names a revision observed empty with the lock held from
    /// the check to the read, so no `set_latest` can land between them (a
    /// torn separate `current_rev` could name a queued-but-untaken
    /// revision). The worker parks on its attached runloop wake AFTER this
    /// drain; `set_latest` and `stop` poke that wake after committing
    /// their sticky state, so a missing condvar wake cannot strand the
    /// worker. A quiet pass is the exact drain proof the worker records.
    pub(crate) fn take_batch_or_quiet(&self, stop: &AtomicBool) -> FrameWait {
        let mut state = self.state.lock().expect("frame slot mutex");
        if state.stopped || stop.load(Ordering::SeqCst) {
            return FrameWait::Stopped;
        }
        if let Some(cmds) = state.latest.take() {
            return FrameWait::Batch(state.rev, cmds);
        }
        FrameWait::Quiet(state.rev)
    }

    pub(crate) fn is_stopped(&self) -> bool {
        self.state.lock().expect("frame slot mutex").stopped
    }

    pub(crate) fn stop(&self) {
        let mut state = self.state.lock().expect("frame slot mutex");
        state.stopped = true;
        state.latest = None;
        // Teardown invalidates the bound transaction too: the inter-leg
        // check sees `Retired` and withholds, never writes a dead lifetime.
        state.inflight = None;
        self.wake.notify_all();
        drop(state);
        // Sticky stop committed above; poke the parked owner so teardown is
        // prompt even when no frame command is pending.
        self.notify_runloop();
    }
}

/// Latest-wins focus slot for one app worker: at most one pending focus
/// command (a newer desired focus supersedes - refocusing an already
/// superseded target would fight the plan). Stopping drops the pending
/// command (queued focus is invalidated on terminate). Unlike [`FrameSlot`]
/// there is no revision token or blocking take: the worker drains it once
/// per multiplex turn and parks on its own runloop wake, which
/// `set_latest`/`stop` poke after committing the sticky command, so focus
/// latency needs no polling cadence.
pub(crate) struct FocusSlot {
    state: Mutex<FocusSlotState>,
    /// Owner-worker runloop wake (see [`FocusSlot::attach_runloop_wake`]).
    runloop_wake: Mutex<Option<crate::ffi::MainWakeSignal>>,
}

struct FocusSlotState {
    latest: Option<FocusCommand>,
    stopped: bool,
}

impl FocusSlot {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(FocusSlotState {
                latest: None,
                stopped: false,
            }),
            runloop_wake: Mutex::new(None),
        }
    }

    /// Attach the owning worker's shareable runloop signal. A slot already
    /// stopped pokes immediately so a worker that attaches after teardown
    /// still observes it on the next park return.
    pub(crate) fn attach_runloop_wake(&self, signal: crate::ffi::MainWakeSignal) {
        let stopped = {
            let state = self.state.lock().expect("focus slot mutex");
            *self.runloop_wake.lock().expect("focus slot wake mutex") = Some(signal.clone());
            state.stopped
        };
        if stopped {
            signal.signal();
        }
    }

    /// Poke the owning worker's runloop park, if one is attached. Called
    /// only AFTER the sticky command/stop state is committed.
    fn notify_runloop(&self) {
        let signal = self
            .runloop_wake
            .lock()
            .expect("focus slot wake mutex")
            .clone();
        if let Some(signal) = signal {
            signal.signal();
        }
    }

    /// Overwrite the pending focus command. Returns `None` when stopped
    /// (caller counts the invalidation).
    pub(crate) fn set_latest(&self, cmd: FocusCommand) -> Option<()> {
        let mut state = self.state.lock().expect("focus slot mutex");
        if state.stopped {
            return None;
        }
        state.latest = Some(cmd);
        drop(state);
        self.notify_runloop();
        Some(())
    }

    /// Take the pending command for dispatch, if any.
    pub(crate) fn take(&self) -> Option<FocusCommand> {
        let mut state = self.state.lock().expect("focus slot mutex");
        if state.stopped {
            return None;
        }
        state.latest.take()
    }

    pub(crate) fn stop(&self) {
        let mut state = self.state.lock().expect("focus slot mutex");
        state.stopped = true;
        state.latest = None;
        drop(state);
        self.notify_runloop();
    }
}

use crate::runtime_core::{RetainedApp, RetainedCore};
use crate::runtime_native::handle_scoped_observation;

// -- Engine event wire (world route) -------------------------------------------

/// Store one admitted select claim under its world operation identity.
/// The claim reaches the main-thread drain with the stable `op-<seq>` id
/// plus the reply-derived target plan (logical target, live native
/// binding or explicit creation desire, observation-time baseline) so the
/// drain actuates exactly the core-resolved target and reports its proven
/// native outcome back under the same id. `None` (duplicate path) stores
/// the claim unbound: the drain refuses without actuation. Every store —
/// bound or unbound — appends to the shared claim queue in admission
/// order and sets the shared claim wake (`select_claim_pending`): even a
/// refusal needs its drain-site settlement, so the main pump reconciles on
/// the event instead of the next 250 ms tick. Refusal paths that store
/// nothing set nothing. The queue is the drain order: the main thread
/// pops the front only when no drain is in progress and releases it after
/// the drain settles (see [`claim_select_for_drain`](crate::runtime::RuntimeHandle::claim_select_for_drain)),
/// so a burst of admitted commands drains oldest-first with no loss, no
/// duplication, and no reordering.
pub(crate) fn store_select_claim(
    shared: &Arc<Mutex<Shared>>,
    claim: crate::runtime_types::ClaimedSelect,
    operation_id: Option<&str>,
) {
    store_select_claim_at_epoch(shared, claim, operation_id, None);
}

fn store_select_claim_at_epoch(
    shared: &Arc<Mutex<Shared>>,
    claim: crate::runtime_types::ClaimedSelect,
    operation_id: Option<&str>,
    discard_epoch: Option<u64>,
) {
    let mut stored = claim;
    stored.operation_id = operation_id.map(str::to_owned);
    // One pending queue for both lanes (the send lane shares the select
    // slot): send-shaped claims enqueue under their own token so the ring
    // distinguishes the lanes. Numbered sends enqueue as sends regardless
    // of follow intent (stays transfer too); everything else enqueues as
    // selects.
    let token = if matches!(
        stored.action,
        crate::runtime_types::InputSemanticAction::WorkspaceSend { .. }
    ) {
        "send-enqueued"
    } else {
        "select-enqueued"
    };
    let mut guard = lock_shared(shared);
    if discard_epoch.is_some_and(|epoch| epoch != guard.select_actuator.discard_epoch()) {
        let op = stored.operation_id.clone();
        guard.select_actuator.discard_claim(stored);
        drop(guard);
        // The stale-epoch discard revoked the deferred intent's
        // authority too: retire it with its terminal no-call, once.
        if let Some(op) = op.as_deref() {
            crate::world_dispatch::take_unreleased_selection_focus(
                shared,
                op,
                "discarded-with-select",
                tiler_core::world_report::FocusNoCallReason::Superseded,
            );
        }
        return;
    }
    if guard.select_actuator.claim_is_discarded(&stored) {
        drop(guard);
        crate::world_dispatch::retire_discarded_selection_focus(
            shared,
            "discarded-with-select",
            tiler_core::world_report::FocusNoCallReason::Superseded,
        );
        return;
    }
    let is_send = matches!(
        stored.action,
        crate::runtime_types::InputSemanticAction::WorkspaceSend { .. }
    );
    guard.select_pending.push_back(stored);
    if is_send {
        // Queued sends barrier every new standalone select effect
        // (FIFO among sends themselves is the queue order below).
        guard.select_actuator.send_stored();
    }
    // Depth rides the count (numbers only, never content): a burst that
    // queues behind an in-progress drain is observable as queued depth
    // instead of silent, while immediate (depth-1) stores read delivered.
    let depth = guard.select_pending.len() as u64;
    guard.select_claim_pending = true;
    // Flag-set then signal (race-closed with the main park: the main
    // thread re-takes the sticky flag after every park return, so a parked
    // main returns immediately here instead of waiting out the cadence).
    let wake = guard.main_wake.clone();
    guard.diagnostics.input_select_enqueued += 1;
    drop(guard);
    if let Some(wake) = wake {
        wake.signal();
    }
    emit(shared, 0, 0, 0, "input", token, depth);
}

/// Exact typed observation-time baseline for one core-owned output: the
/// output's current user Desktop Space, else this display's detached
/// fullscreen surface from the same bound context, else unread (`None`).
/// Never guesses an output, never flattens a detached surface to a Desktop.
fn select_baseline_for(
    ctx: &Arc<crate::runtime_types::NativeContext>,
    output: &str,
) -> Option<SelectPhysical> {
    ctx.domains
        .iter()
        .find(|domain| domain.output.0 == output && domain.readable && domain.current)
        .map(|domain| SelectPhysical::Desktop(domain.space))
        .or_else(|| {
            ctx.domains
                .iter()
                .find(|domain| domain.output.0 == output && domain.readable)
                .and_then(|domain| ctx.detached_current(domain.cg_id))
                .map(SelectPhysical::Detached)
        })
}

/// The output/target already bound on a select claim (its reply-bound
/// fields only, borrowed). `None` output means planless (no bound target
/// any exact-row check may assume).
fn bound_select_target(
    claim: &crate::runtime_types::ClaimedSelect,
) -> (Option<&str>, Option<&str>) {
    (
        claim.select_target_output.as_deref(),
        claim.select_target_workspace.as_deref(),
    )
}

/// How one claim's exact standalone View (`kind:"view"`, `follow:false`,
/// `parent:null`) survives among the standalone rows for its operation,
/// matched against the claim's bound fields (planless claims match every
/// row). `HeldOnly`: matching rows exist and every one is held — the
/// descriptor survives ungranted until a later reply publishes the row
/// live or the core drops it. `Live`: a matching row is non-held and may
/// bind. `Superseded`: rows exist but none matches the bound target.
/// `NoStandalone`: no standalone row for the operation (legacy applies).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StandaloneViewSurvival {
    HeldOnly,
    Live,
    Superseded,
    NoStandalone,
}

fn standalone_view_survival(
    rows: &[&tiler_core::world_report::TransferTargetV4],
    claim: &crate::runtime_types::ClaimedSelect,
) -> StandaloneViewSurvival {
    if rows.is_empty() {
        return StandaloneViewSurvival::NoStandalone;
    }
    let (bound_output, bound_workspace) = bound_select_target(claim);
    let mut any_match_live = false;
    let mut any_match_held = false;
    for row in rows {
        if bound_output.is_some_and(|out| row.target_output.0 != out)
            || bound_workspace.is_some_and(|ws| row.target_workspace != ws)
        {
            continue;
        }
        if row.held {
            any_match_held = true;
        } else {
            any_match_live = true;
        }
    }
    if any_match_live {
        StandaloneViewSurvival::Live
    } else if any_match_held {
        StandaloneViewSurvival::HeldOnly
    } else {
        StandaloneViewSurvival::Superseded
    }
}

/// Bind the reply-derived select plan into a claim for one operation id:
/// the retained view target (output plus logical workspace) from the
/// engine, the live native binding for that logical from the accepted
/// reply's workspace rows (live lookup only, never a durable table), the
/// explicit trailing creation desire for that logical when the target is
/// unbound, and the exact typed observation-time physical current for the
/// target output as the attempt baseline. Without a transfer, binds only
/// the core-published exact-current redundant marker under the bound
/// capability; every other missing transfer leaves the plan unbound so
/// the drain refuses without actuation (a prior no-op such as
/// previous-without-history binds nothing). Never invents a binding and
/// never reinterprets ordinals: numbered taps resolve core-side.
/// Call only with the currently applied reply's operation identity - never
/// on a sequencer-stale path, where `last_reply` is not current.
pub(crate) fn bind_select_plan(
    session: &mut WorldSession,
    ctx: &Arc<crate::runtime_types::NativeContext>,
    claim: &mut crate::runtime_types::ClaimedSelect,
    operation_id: &str,
    command_seq: Option<u64>,
) {
    // Already-bound fields narrow the op-only lookup (never a sibling's
    // row when the claim's own output/target is bound); a planless claim
    // keeps the prior first-target semantics in engine order, shared
    // fan-out included — but a held row is never bound: held means the
    // last evidence was possibly-executed or gapped, so the row may
    // keep its descriptor ungranted (`refresh_select_claims` HeldOnly)
    // yet must never become the live plan. In a shared fan-out a held
    // first row (out-a) must not shadow a live sibling (out-b): the
    // lookup skips held rows, and when every matching row is held no
    // plan binds until a later coherent reply publishes one live. No
    // match falls through to the no-flight path.
    let (bound_output, bound_workspace) = bound_select_target(claim);
    let transfer = session
        .engine_mut()
        .retained_transfers()
        .into_iter()
        .find(|target| {
            target.operation_id == operation_id
                && matches!(target.kind, tiler_core::world_report::TransferKind::View)
                && !target.held
                && bound_output.is_none_or(|out| target.target_output.0 == out)
                && bound_workspace.is_none_or(|ws| target.target_workspace == ws)
        });
    let reply = session.sequencer().last_reply();
    let Some(transfer) = transfer else {
        // No retained View flight: the only no-flight selection the adapter
        // may call redundant is the core-published exact-current marker for
        // this command sequence (a selection already exact-current on a
        // detached surface mints no flight). Consumed only under the bound
        // capability, carrying output, SID, and intended member. Every
        // other unbound plan (previous-no-history, trailing refusal,
        // malformed identity) stays generic.
        claim.select_detached_enabled = session.detached_fullscreen_view();
        // The no-flight path publishes no native binding, creation
        // desire, or target workspace: clear any stale fields from an
        // earlier bind before the exact-current marker is consulted,
        // so an unpublished field can never authorize from cache.
        claim.select_native_binding = None;
        claim.select_creation_operation = None;
        claim.select_creation_logical = None;
        claim.select_creation_output = None;
        claim.select_target_workspace = None;
        if !claim.select_detached_enabled {
            claim.select_target_output = None;
            claim.select_detached_surface = None;
            claim.select_detached_member = None;
            claim.select_baseline = None;
            return;
        }
        // Positional lookup by this dispatch's explicit ticket/command
        // sequence only — never by parsing the operation-identity
        // spelling, which is opaque to the adapter.
        let Some(seq) = command_seq else {
            claim.select_target_output = None;
            claim.select_detached_surface = None;
            claim.select_detached_member = None;
            claim.select_baseline = None;
            return;
        };
        // Ordinary positional disposition for this sequence, retained from
        // the dispatch that just applied: the exact redundant-detached
        // destination, when core minted one.
        let marker =
            session
                .last_dispositions
                .iter()
                .find_map(|row| match (&row.disposition, row.seq) {
                    (
                        tiler_core::world_report::CommandDisposition::RedundantDetached(
                            destination,
                        ),
                        row_seq,
                    ) if row_seq == seq => Some(destination.clone()),
                    _ => None,
                });
        let Some(destination) = marker else {
            claim.select_target_output = None;
            claim.select_detached_surface = None;
            claim.select_detached_member = None;
            claim.select_baseline = None;
            return;
        };
        let output = destination.surface.output.0.clone();
        let Some(surface) = crate::runtime_types::detached_sid(&destination.surface) else {
            claim.select_target_output = None;
            claim.select_detached_surface = None;
            claim.select_detached_member = None;
            claim.select_baseline = None;
            return;
        };
        // First same-command pinned generation wins (the claim field is
        // frozen from the grant's own command report): an exact retained
        // (output, surface, member) grant proves the generation even
        // when the session pin map was cleared by an intervening build
        // (commandless refresh) — never inferred from an absent
        // Home/window row. The session pin answers only absent a
        // retained exact grant.
        let retained_exact = claim.select_detached_member.as_ref().filter(|retained| {
            claim.select_target_output.as_deref() == Some(output.as_str())
                && claim.select_detached_surface == Some(surface)
                && retained.window == destination.member
        });
        let member = retained_exact
            .cloned()
            .or_else(|| session.pin_detached_select_member(seq, &destination.member));
        let Some(member) = member else {
            // Output/baseline are published by the marker; the detached
            // grant is unproven this refresh, so its fields clear.
            claim.select_target_output = Some(output.clone());
            claim.select_detached_surface = None;
            claim.select_detached_member = None;
            claim.select_baseline = select_baseline_for(ctx, &output);
            return;
        };
        claim.select_target_output = Some(output.clone());
        claim.select_detached_surface = Some(surface);
        claim.select_detached_member = Some(member);
        claim.select_baseline = select_baseline_for(ctx, &output);
        return;
    };
    let target_output = transfer.target_output.0.clone();
    let target_workspace = transfer.target_workspace.clone();
    let native_binding = reply.as_ref().and_then(|reply| {
        reply
            .workspaces
            .iter()
            .find(|row| row.output.0 == target_output && row.id == target_workspace)
            .and_then(|row| row.native_binding.clone())
    });
    let creation = reply.as_ref().and_then(|reply| {
        reply.native_creations.iter().find(|desire| {
            desire.target_output.0 == target_output && desire.logical_workspace == target_workspace
        })
    });
    let baseline = select_baseline_for(ctx, &target_output);
    // Frozen detached destination of an eligible standalone explicit
    // existing-Space View flight: exactly the reply row shape core
    // publishes (`kind:"view"`, `follow:false`, `parent:null`, non-null
    // `cmdSeq`, surface on this output, and a bound existing Desktop home).
    // Any other shape binds nothing; creation/trailing append/send/swap
    // never carry one.
    let detached_row = reply.as_ref().and_then(|reply| {
        reply.transfers.iter().find(|row| {
            row.operation_id == operation_id
                && row.target_output.0 == target_output
                && matches!(row.kind, tiler_core::world_report::TransferKind::View)
        })
    });
    claim.select_detached_enabled = session.detached_fullscreen_view();
    let detached_destination = detached_row.and_then(|row| {
        row.detached_destination
            .as_ref()
            .map(|destination| (row, destination))
    });
    let detached = match detached_destination {
        Some((row, destination)) => {
            // A homed member needs its bound existing Desktop home. A
            // missing native binding is tolerated only for the exact
            // slot click that minted this transfer: the action must name
            // this transfer's exact output/surface. Absence of a reply
            // window row is never itself evidence of an unhomed member.
            let slot_match = matches!(
                &claim.action,
                crate::runtime_types::InputSemanticAction::IndicatorSelectFullscreenSlot {
                    output,
                    surface,
                    ..
                } if *output == target_output
                    && *surface == destination.surface.surface.as_str()
                    && destination.surface.output.0 == target_output
            );
            let unhomed_slot_proven = slot_match
                && reply.as_ref().is_some_and(|reply| {
                    reply.presentation.pager.iter().any(|screen| {
                        screen.output == target_output
                            && screen
                                .detached
                                .iter()
                                .any(|slot| slot.surface == destination.surface)
                    })
                });
            if !claim.select_detached_enabled
                || row.follow
                || row.parent.is_some()
                || destination.surface.output.0 != target_output
                || (native_binding.is_none() && !unhomed_slot_proven)
            {
                None
            } else {
                let surface = crate::runtime_types::detached_sid(&destination.surface);
                // First same-command pinned generation wins (frozen on
                // the claim from the grant's own report): exact retained
                // (output, workspace, surface, member) proves it on
                // commandless refresh; the session pin answers only
                // absent a retained exact grant. Unproven binds nothing.
                let retained_exact = claim.select_detached_member.as_ref().filter(|retained| {
                    claim.select_target_output.as_deref() == Some(target_output.as_str())
                        && claim.select_target_workspace.as_deref()
                            == Some(target_workspace.as_str())
                        && claim.select_detached_surface == surface
                        && retained.window == destination.member
                });
                let member = retained_exact.cloned().or_else(|| {
                    row.command_seq.and_then(|seq| {
                        session.pin_detached_select_member(seq, &destination.member)
                    })
                });
                match (surface, member) {
                    (Some(surface), Some(member)) => Some((surface, member)),
                    _ => None,
                }
            }
        }
        None => None,
    };
    claim.select_target_output = Some(target_output.clone());
    claim.select_target_workspace = Some(target_workspace.clone());
    // A missing detached proof never turns the same command into a
    // Desktop switch or an append. Keep only its correlation.
    let detached_unproved = detached_destination.is_some() && detached.is_none();
    claim.select_native_binding = native_binding.filter(|_| !detached_unproved);
    if let Some(desire) = creation.filter(|_| detached_destination.is_none()) {
        claim.select_creation_operation = Some(desire.operation_id.clone());
        claim.select_creation_logical = Some(desire.logical_workspace.clone());
        claim.select_creation_output = Some(desire.target_output.0.clone());
    } else {
        // No longer published by this reply: clear, never retain.
        claim.select_creation_operation = None;
        claim.select_creation_logical = None;
        claim.select_creation_output = None;
    }
    match detached {
        Some((surface, member)) => {
            claim.select_detached_surface = Some(surface);
            claim.select_detached_member = Some(member);
        }
        None => {
            claim.select_detached_surface = None;
            claim.select_detached_member = None;
        }
    }
    claim.select_baseline = baseline;
}

/// Project one coherence-proved accepted reply onto the shared select
/// actuator and refresh the queued claims it still names. Called by the
/// receipt consume hook at coherent consumption only — never on a
/// sequencer-stale or coherence-rejected reply, whose Applied commands
/// simply hold (unbound) until the next truthful reply.
///
/// Authorization is rebuilt wholesale from the reply's wire rows: the
/// latest non-held standalone View per output (`follow:false`,
/// `parent:null`, explicit `cmdSeq`) installs or refreshes that output's
/// grant, and every absent output loses its grant (commandless/held/
/// settled revoke, atomic against a concurrent first-effect mark).
/// Queued select claims naming an absent operation — or a standalone
/// target that no longer matches their bound output/target — are
/// dropped without any synthetic attempt. A claim whose exact retained
/// standalone View survives held keeps only its descriptor this reply:
/// no grant is projected from a held row and no plan rebinds, so the
/// gap withholds the write until a later coherent reply publishes the
/// row live (then the claim binds and wakes below) or the core drops
/// it; the core row's lifetime bounds retention — never a timer and
/// never a replay. Live surviving claims refresh their exact baseline,
/// live binding, creation desire, and detached same-command pin from
/// this reply through [`bind_select_plan`] — a painted view or a
/// reply-absent row never counts as proof of anything. Independent
/// outputs' claims and every send claim survive untouched: there is no
/// per-command journal, the queue itself is the surviving set.
/// Parked (guard-deferred) descriptors receive the same survival
/// binding/pruning but never a wake from this refresh — a same-op
/// republication is a generic observation reply, not a release edge;
/// only the explicit host-edge resume releases them.
pub(crate) fn refresh_select_claims(
    session: &mut WorldSession,
    shared: &Arc<Mutex<Shared>>,
    reply: &tiler_core::world_report::WorldReplyV4,
    ctx: Option<&Arc<crate::runtime_types::NativeContext>>,
    publication: Option<crate::runtime_types::NativePublication>,
) {
    use tiler_core::world_report::TransferKind;
    let mut latest: BTreeMap<
        String,
        (
            tiler_core::directional::OutputId,
            String,
            String,
            Option<u64>,
        ),
    > = BTreeMap::new();
    let mut present_ops: BTreeSet<String> = BTreeSet::new();
    let mut standalone_by_op: BTreeMap<String, Vec<&tiler_core::world_report::TransferTargetV4>> =
        BTreeMap::new();
    for row in &reply.transfers {
        present_ops.insert(row.operation_id.clone());
        if !matches!(row.kind, TransferKind::View) || row.follow || row.parent.is_some() {
            continue;
        }
        standalone_by_op
            .entry(row.operation_id.clone())
            .or_default()
            .push(row);
        if row.held {
            continue;
        }
        let Some(seq) = row.command_seq else {
            continue;
        };
        let key = row.target_output.0.clone();
        let replace = match latest.get(&key) {
            None => true,
            Some((_, _, _, Some(previous))) => seq >= *previous,
            Some(_) => true,
        };
        if replace {
            latest.insert(
                key,
                (
                    row.target_output.clone(),
                    row.operation_id.clone(),
                    row.target_workspace.clone(),
                    row.command_seq,
                ),
            );
        }
    }
    let seq_by_op: BTreeMap<String, Option<u64>> = reply
        .transfers
        .iter()
        .map(|row| (row.operation_id.clone(), row.command_seq))
        .collect();
    // Pins are the carrier dispatch's actuals, never live Shared state:
    // the incorporated observation seq rides the reply itself, and the
    // caller passes the captured context/publication that built the
    // incorporated report. Live-but-unincorporated facts are never
    // blessed as authorization or claim baselines here.
    let watermark = reply.based_on_observation_seq;
    let latest_rows: Vec<_> = latest.into_values().collect();
    let mut guard = lock_shared(shared);
    // Snapshot queued descriptors not actionable BEFORE projection:
    // sealed/pin-stale authorized grants AND planless stale claims that
    // have never been authorized (their issuing reply was suppressed,
    // so no grant ever stood for them to be authorized under). If this
    // reply's projection + bind makes any of them actionable, the host
    // must wake after refresh (no new tap needed).
    let blocked_ops: BTreeSet<String> = {
        let live_watermark = guard.clock.get();
        let live_publication = guard.native_publication;
        guard
            .select_pending
            .iter()
            .filter_map(|claim| {
                (!matches!(
                    claim.action,
                    crate::runtime_types::InputSemanticAction::WorkspaceSend { .. }
                ) && !guard.select_actuator.claim_grant_actionable(
                    claim,
                    live_watermark,
                    live_publication,
                ))
                .then(|| claim.operation_id.clone())
                .flatten()
            })
            .collect()
    };
    guard
        .select_actuator
        .project_outputs(&latest_rows, watermark, publication);
    // One survival/binding pass shared by queued and parked
    // descriptors: returns `(keep, dropped_counted)` — the counted
    // leg only drives the queued wake-clear below, never parked
    // pruning (parked drops never touch the claim wake).
    let mut refresh_claim = |claim: &mut crate::runtime_types::ClaimedSelect| -> (bool, bool) {
        if matches!(
            claim.action,
            crate::runtime_types::InputSemanticAction::WorkspaceSend { .. }
        ) {
            return (true, false);
        }
        let Some(op) = claim.operation_id.clone() else {
            // Unbound claims bind nothing here; the drain scan drops
            // them silently (no identity can ever authorize or report).
            return (true, false);
        };
        let standalone_rows: &[&tiler_core::world_report::TransferTargetV4] =
            standalone_by_op.get(&op).map(Vec::as_slice).unwrap_or(&[]);
        match standalone_view_survival(standalone_rows, claim) {
            // Exact retained standalone View held by a selector gap:
            // keep the descriptor only — no grant (projection above
            // already withheld it), no rebind, no actuation.
            StandaloneViewSurvival::HeldOnly => (true, false),
            StandaloneViewSurvival::Live => {
                if let Some(ctx) = ctx {
                    let seq = seq_by_op.get(&op).copied().flatten();
                    bind_select_plan(session, ctx, claim, &op, seq);
                }
                (true, false)
            }
            // Standalone rows for this operation survive, but none for
            // the claim's bound output/target: superseded, drop.
            StandaloneViewSurvival::Superseded => (false, true),
            StandaloneViewSurvival::NoStandalone => {
                if !present_ops.contains(&op) {
                    (false, true)
                } else {
                    if let Some(ctx) = ctx {
                        let seq = seq_by_op.get(&op).copied().flatten();
                        bind_select_plan(session, ctx, claim, &op, seq);
                    }
                    (true, false)
                }
            }
        }
    };
    let mut dropped = false;
    guard.select_pending.retain_mut(|claim| {
        let (keep, drop_counted) = refresh_claim(claim);
        if drop_counted {
            dropped = true;
        }
        keep
    });
    if dropped && guard.select_pending.is_empty() {
        guard.select_claim_pending = false;
    }
    // Parked descriptors get the same survival binding/pruning in
    // place — a live row refreshes the exact descriptor, a held row
    // keeps it unbound, a superseded/absent operation drops it — but
    // deliberately never a wake: a same-op republication is a generic
    // observation reply, not a release edge. Only the explicit
    // host-edge resume (or a fresh user command's own queued claim)
    // releases parked work; parking must not spin refresh cycles. A
    // newer same-output live row supersedes the parked descriptor
    // here, so a later user command is never blocked behind it.
    guard
        .select_actuator
        .retain_parked_claims(|claim| refresh_claim(claim).0);
    // Wake the host when a previously non-actionable queued descriptor
    // (sealed/stale grant, or planless claim awaiting first
    // authorization) became actionable under this projection: its claim
    // stands in the queue with a consumed wake, so without this signal
    // it would wait for an unrelated tap despite standing ready.
    let became_actionable = guard.select_pending.iter().any(|claim| {
        claim
            .operation_id
            .as_deref()
            .is_some_and(|op| blocked_ops.contains(op))
            && guard
                .select_actuator
                .claim_grant_actionable(claim, watermark, publication)
    });
    let wake = if became_actionable {
        guard.select_claim_pending = true;
        guard.main_wake.clone()
    } else {
        None
    };
    drop(guard);
    if let Some(wake) = wake {
        wake.signal();
    }
}

/// Parse one `space-<sid>` reply native binding to its live SID (`None` on
/// any malformed, zero, or unparsable binding - never guessed). The drain
/// converts the bound SID to the current live Desktop-N ordinal at dispatch
/// (the native mechanism posts a Desktop-N chord); targeting itself never
/// resolves from an input index.
fn parse_send_binding(binding: &str) -> Option<u64> {
    binding
        .strip_prefix("space-")?
        .parse::<u64>()
        .ok()
        .filter(|sid| *sid != 0)
}

/// Bind the reply-derived send plan into a claim for one operation id: the
/// retained window transfer target (output plus logical workspace) from the
/// the explicit creation desire for that logical when the target is
/// unbound, the follow view flight identity for `follow=true` transfers,
/// the reply-bound target SID as `expected_sid` for the pinned-target
/// owner, and the observation-time native current for the target output as
/// the attempt baseline. Missing transfers leave every plan field `None` so
/// the drain refuses without actuation. Unbound targets with no creation
/// desire bind no SID (missing bindings never create); unbound targets
/// WITH a desire bind the desire but no SID, and the drain refuses them
/// pending the desire-gated native creation seam (prerequisite blocker,
/// not a settled refusal). Never reinterprets ordinals: the numbered index
/// resolved core-side from the dispatched `SendNumbered` command.
/// Call only with the currently applied reply's operation identity - never
/// on a sequencer-stale path, where `last_reply` is not current.
pub(crate) fn bind_send_plan(
    session: &mut WorldSession,
    ctx: &Arc<crate::runtime_types::NativeContext>,
    claim: &mut crate::runtime_types::ClaimedSelect,
    operation_id: &str,
) {
    let transfer = session
        .engine_mut()
        .retained_transfers()
        .into_iter()
        .find(|target| {
            target.operation_id == operation_id
                && matches!(
                    target.kind,
                    tiler_core::world_report::TransferKind::Window(_)
                )
        });
    let Some(transfer) = transfer else {
        return;
    };
    let target_output = transfer.target_output.0.clone();
    let target_workspace = transfer.target_workspace.clone();
    let reply = session.sequencer().last_reply();
    let native_binding = reply.as_ref().and_then(|reply| {
        reply
            .workspaces
            .iter()
            .find(|row| row.output.0 == target_output && row.id == target_workspace)
            .and_then(|row| row.native_binding.clone())
    });
    let creation = reply.as_ref().and_then(|reply| {
        reply.native_creations.iter().find(|desire| {
            desire.target_output.0 == target_output && desire.logical_workspace == target_workspace
        })
    });
    let baseline = ctx
        .domains
        .iter()
        .find(|domain| domain.output.0 == target_output && domain.current)
        .map(|domain| SelectPhysical::Desktop(domain.space))
        .or_else(|| {
            ctx.domains
                .iter()
                .find(|domain| domain.output.0 == target_output)
                .and_then(|domain| ctx.detached_current(domain.cg_id))
                .map(SelectPhysical::Detached)
        });
    claim.select_target_output = Some(target_output.clone());
    claim.select_target_workspace = Some(target_workspace.clone());
    claim.select_native_binding = native_binding.clone();
    if let Some(desire) = creation {
        claim.select_creation_operation = Some(desire.operation_id.clone());
        claim.select_creation_logical = Some(desire.logical_workspace.clone());
        claim.select_creation_output = Some(desire.target_output.0.clone());
    }
    claim.select_baseline = baseline;
    // Only a distinct follow View explicitly tied to this command
    // receives follow evidence. Same workspace is not correlation.
    claim.send_follow_view_operation = reply.as_ref().and_then(|reply| {
        reply
            .transfers
            .iter()
            .find(|flight| {
                matches!(flight.kind, tiler_core::world_report::TransferKind::View)
                    && flight.follow
                    && flight.parent.is_none()
                    && flight.target_output.0 == target_output
                    && flight.target_workspace == target_workspace
                    && flight.operation_id != operation_id
                    && reply.transfers.iter().any(|parent| {
                        parent.operation_id == operation_id
                            && parent.follow
                            && parent.command_seq.is_some()
                            && parent.command_seq == flight.command_seq
                    })
            })
            .map(|flight| flight.operation_id.clone())
    });
    // Reply-bound target SID for the pinned-target owner: parsed from the
    // live binding only. Unbound targets bind no SID even under a creation
    // desire - the desire-gated creation seam is a prerequisite blocker, so
    // the drain refuses as unbound instead of guessing.
    claim.expected_sid = native_binding.as_deref().and_then(parse_send_binding);
}

/// Pure engine admission verdict for one armed select claim (pure
/// unit-testable core of the product handoff): unarmed actions refuse
/// (trailing stay-0, unsupported sends,
/// outputs), then a missing native context refuses narrowly. There is
/// deliberately no busy or already-pending refusal: every admitted command
/// dispatches to the core in engine-FIFO order and queues its drain claim
/// behind any in-progress drain, so a busy lane delays actuation instead
/// of dropping intent (stale pins still refuse at the drain per T3).
/// Concurrent presses queue behind the in-progress drain instead of
/// overlapping, and a sent press is never replayed. Returns the claim to
/// store on success. Numbered taps bind at
/// dispatch (admission-time SID plus live revision); indicator clicks ride
/// their immutable render-time binding through to the drain; relative and
/// previous taps ride binding-free.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn admit_select_claim(
    native_present: bool,
    claim: crate::runtime_types::ClaimedSelect,
) -> Result<crate::runtime_types::ClaimedSelect, &'static str> {
    admit_select_claim_with(
        native_present,
        claim,
        crate::workspace_input::TRAILING_CAPABILITY_ENABLED,
    )
}

/// Capability-explicit admission verdict: the production route above with
/// `trailing_enabled` threaded from the single capability gate (tests pass
/// an explicit local). Trailing `index 0` admits only when enabled.
pub(crate) fn admit_select_claim_with(
    native_present: bool,
    claim: crate::runtime_types::ClaimedSelect,
    trailing_enabled: bool,
) -> Result<crate::runtime_types::ClaimedSelect, &'static str> {
    use crate::workspace_input::{is_armed_select_with, workspace_unsupported_outcome_with};
    if workspace_unsupported_outcome_with(&claim.action, trailing_enabled).is_some() {
        return Err("refused-select-unarmed");
    }
    if !is_armed_select_with(&claim.action, trailing_enabled) {
        return Err("refused-select-unarmed");
    }
    if !native_present {
        return Err("refused-select-no-topology");
    }
    Ok(claim)
}

/// Pure engine admission verdict for one send-shaped claim (pure
/// unit-testable core of the product send handoff). Unsupported send
/// shapes (relative sends, trailing stay-0) refuse; trailing send-0
/// follow admits through the capability gate; armed
/// send-follow 0..9 plus stay 1..9 refuses without native context only —
/// there is deliberately no busy or already-pending refusal (see
/// [`admit_select_claim`]: admitted commands queue behind the drain).
/// Returns the claim to
/// bind (target SID, revision, subject) on success. The shape check is
/// [`is_armed_send`] (single source with the catalogue `implemented`
/// flags). Test-only shim over [`admit_send_claim_with`]: capability-explicit
/// tests call the `_with` variant directly with a local `trailing_enabled`.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn admit_send_claim(
    native_present: bool,
    claim: crate::runtime_types::ClaimedSelect,
) -> Result<crate::runtime_types::ClaimedSelect, &'static str> {
    admit_send_claim_with(
        native_present,
        claim,
        crate::workspace_input::TRAILING_CAPABILITY_ENABLED,
    )
}

/// Capability-explicit send admission: the production route above with
/// `trailing_enabled` threaded from the single capability gate. Trailing
/// send-0 follow admits only when enabled; stay-0 never admits (out of
/// scope, no approved form).
pub(crate) fn admit_send_claim_with(
    native_present: bool,
    claim: crate::runtime_types::ClaimedSelect,
    trailing_enabled: bool,
) -> Result<crate::runtime_types::ClaimedSelect, &'static str> {
    use crate::workspace_input::is_armed_send_with;
    if !is_armed_send_with(&claim.action, trailing_enabled) {
        return Err("refused-send-unarmed");
    }
    if !native_present {
        return Err("refused-send-no-topology");
    }
    Ok(claim)
}

/// Refuse one select claim narrowly (counted, never dispatched, never
/// replayed). Shared by tap and indicator lanes and by the select dispatch
/// revision fence.
pub(crate) fn refuse_select_claim(shared: &Arc<Mutex<Shared>>, token: &'static str) {
    lock_shared(shared).diagnostics.input_select_refused += 1;
    emit(shared, 0, 0, 0, "input", token, 0);
}

/// Requester-correlated transient reply for one Meta+left gesture
/// ingress: the read-only preview outcome plus the incorporated terminal,
/// if any (committed only on a real core move/resize commit).
pub struct DragGestureReply {
    pub preview: crate::drag_drop::PreviewOutcome,
    pub settled: Option<tiler_core::gesture::GestureSettled>,
}

/// Engine-side Meta+left gesture handoff (engine thread only): fence the
/// press-proven subject against retained truth, then dispatch one gesture
/// report through the world gesture lifecycle and return the correlated
/// transient reply. Unknown-window and hidden-domain subjects cancel dead
/// (the main thread already fenced focus/scope/revision before sending,
/// so these legs are backstops, never the primary gate); a drifted press
/// revision refuses stale (never a late commit, never a replay).
/// Synthetic mode (no native context) resolves over the skeleton report.
#[allow(clippy::too_many_arguments)]
fn handle_drag_gesture(
    session: &mut WorldSession,
    retained: &mut RetainedCore,
    shared: &Arc<Mutex<Shared>>,
    inbox: &Arc<Inbox>,
    focus_queue: &Arc<Mutex<Vec<FocusRequest>>>,
    focus_capacity: usize,
    ingress: tiler_core::gesture::GestureIngress,
    press_revision: Option<u64>,
) -> DragGestureReply {
    use crate::drag_drop::PreviewOutcome;
    let window = ingress.window.0.clone();
    let dispatch = dispatch_context(shared, session);
    if session.is_native() && lock_shared(shared).native_context.is_some() {
        let Some(key) = retained.window_domains.get(&window).cloned() else {
            return DragGestureReply {
                preview: PreviewOutcome::CancelDead {
                    reason: "unknown-window",
                },
                settled: None,
            };
        };
        let current = lock_shared(shared)
            .native_context
            .clone()
            .is_some_and(|ctx| ctx.is_current(&key));
        if !current {
            return DragGestureReply {
                preview: PreviewOutcome::CancelDead {
                    reason: "hidden-domain",
                },
                settled: None,
            };
        }
        if let Some(press_revision) = press_revision
            && press_revision != retained.native_revision
        {
            return DragGestureReply {
                preview: PreviewOutcome::CancelDead {
                    reason: "stale-press",
                },
                settled: None,
            };
        }
        let live = retained
            .window_domains
            .get(&window)
            .is_some_and(|k| k == &key);
        if !live {
            return DragGestureReply {
                preview: PreviewOutcome::CancelDead {
                    reason: "closed-target",
                },
                settled: None,
            };
        }
    } else if let Some(press_revision) = press_revision
        && press_revision != retained.native_revision
    {
        return DragGestureReply {
            preview: PreviewOutcome::CancelDead {
                reason: "stale-press",
            },
            settled: None,
        };
    }
    // At-most-once by stable gesture id: a terminal whose id was already
    // incorporated (transport replay, doubled ingress) never reaches core
    // again, so one gesture can never commit twice. Only a release or a
    // cancel settles; Started/Updated are safe to repeat.
    if matches!(
        ingress.phase,
        tiler_core::gesture::GesturePhase::Released | tiler_core::gesture::GesturePhase::Cancelled
    ) && !session.sequencer().claim_gesture_terminal(ingress.id)
    {
        return DragGestureReply {
            preview: PreviewOutcome::HideTransient {
                reason: "replayed-terminal",
            },
            settled: None,
        };
    }
    {
        let mut guard = lock_shared(shared);
        guard.diagnostics.input_forwarded += 1;
        guard.notify_test_waiters();
    }
    emit(shared, 0, 0, 0, "input", OP_DRAG_GESTURE, 0);
    let (_verdict, preview, settled) = dispatch_gesture_report(
        session,
        retained,
        shared,
        inbox,
        focus_queue,
        focus_capacity,
        dispatch,
        ingress,
        OP_DRAG_GESTURE,
        0,
        0,
        0,
    );
    DragGestureReply { preview, settled }
}

// -- Thread bodies -------------------------------------------------------------

/// Publish the effective core cursor state to the shared observer gate.
/// Clear the stored sample when the core stops sampling. The
/// focused-fullscreen game pause also lands in the
/// native-context cell (sticky, edge-waking registered owners): while
/// it is active owners suspend periodic scoped recovery deadlines and
/// park without polling; the falling edge wakes them to resume overdue
/// recovery. Steady republication wakes nobody.
fn publish_cursor_gate(
    cursor_gate: &CoreCursorGate,
    cell: &crate::runtime_shared::NativeContextCell,
    session: &mut WorldSession,
) {
    let (enabled, game_paused) = {
        let engine = session.engine_mut();
        (engine.focus_follows_cursor(), engine.cursor_game_paused())
    };
    if !enabled || game_paused {
        session.clear_cursor_sample();
    }
    session.sync_focus_follows_edge(enabled);
    cursor_gate.publish(enabled, game_paused);
    cell.publish_game_paused(game_paused);
}

/// Engine owner: the sole owner of the [`WorldSession`] (retained world
/// engine plus adapter-side sequencing) and retained observation state.
/// Never waits for AX; frame emission is a non-blocking slot overwrite
/// and focus emission is a bounded outbox push.
pub(crate) fn engine_main(
    shared: Arc<Mutex<Shared>>,
    inbox: Arc<Inbox>,
    focus_queue: Arc<Mutex<Vec<FocusRequest>>>,
    cursor_gate: Arc<CoreCursorGate>,
    focus_capacity: usize,
    stop: Arc<AtomicBool>,
    ready_tx: mpsc::Sender<()>,
) -> EngineExit {
    // The watermark clock is the shared
    // input mark (submitters advance it; dispatches only stamp it).
    #[cfg(unix)]
    let intent_store_mode;
    let (native_mode, focus_route, clock, core_settings) = {
        let guard = lock_shared(&shared);
        #[cfg(unix)]
        {
            intent_store_mode = guard.config.intent_store.clone();
        }
        (
            matches!(
                guard.config.topology_mode,
                crate::runtime_types::TopologyMode::Native
            ),
            guard.config.focus_route,
            Arc::clone(&guard.clock),
            guard.config.core_settings.clone(),
        )
    };
    let mut session = WorldSession::new(native_mode, focus_route, clock, &core_settings);
    // Attach the configured durable intent store exactly once. Disabled (the
    // default) leaves the session storeless; the published directory is the
    // integration-observable proof of what the engine actually opened.
    #[cfg(unix)]
    {
        let intent_store_dir = session.open_intent_store(&intent_store_mode);
        let mut guard = lock_shared(&shared);
        guard.diagnostics.intent_store_dir =
            intent_store_dir.map(|dir| dir.to_string_lossy().into_owned());
    }
    let reported = session
        .initial_settings_reply()
        .map(crate::world_connection::format_setting_errors)
        .unwrap_or_default();
    if !reported.is_empty() {
        eprintln!("settings: core diagnostics: {reported}");
    }
    // Publish the effective core-owned border numbers to the shared
    // presentation carrier before signalling readiness, so every dispatch
    // sync reads core-effective values (never the adapter-resolved style).
    {
        let style = session.core_border_presentation();
        lock_shared(&shared).presentation_style = style;
    }
    // The observer's gate starts closed (default off): publish the effective
    // settings before readiness so an enabled run samples immediately and a
    // disabled run never touches AX.
    let native_cell = lock_shared(&shared).native_cell.clone();
    publish_cursor_gate(&cursor_gate, &native_cell, &mut session);
    let mut retained = RetainedCore::default();
    let _ = ready_tx.send(());
    loop {
        let Some(job) = inbox.recv(&stop) else {
            break;
        };
        {
            let mut guard = lock_shared(&shared);
            guard.diagnostics.engine_jobs_processed += 1;
        }
        process_job(
            job,
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            focus_capacity,
        );
        // Settings and staged focus change only through engine jobs, so the
        // gate is republished once per job (mutex/condvar gate, no timer:
        // steady republication wakes nobody, a serving edge wakes at once).
        publish_cursor_gate(&cursor_gate, &native_cell, &mut session);
    }
    // An exit that was never asked for (inbox closed without stop) is
    // observable evidence, not a silent idle end: counted, logged, and
    // later folded into the shutdown outcome (unclean, never clean).
    if !stop.load(Ordering::SeqCst) {
        lock_shared(&shared).diagnostics.unexpected_eos += 1;
        emit(&shared, 0, 0, 0, "engine", "eos-unexpected", 0);
    }
    EngineExit::Done
}

/// Read-only retained occupancy answer for the menu-bar indicator (engine
/// owner only): the exact snapshot stamped when the last accepted world
/// reply was CONSUMED, never the current retained state or shared native
/// context sampled at query time. The snapshot carries its own provenance
/// (capture serial, topology revision, observation sequence, core
/// generation, inventory completeness) so the tile main thread can join it
/// with the pager snapshot and live topology and hold a torn pull instead
/// of painting it. Before the first accepted reply the answer is an empty,
/// unproven frame (`provenance: None`): startup gating never ends on it.
fn occupancy_capture(shared: &Arc<Mutex<Shared>>) -> crate::runtime::WorkspaceOccupancyReport {
    let guard = lock_shared(shared);
    guard.last_occupancy_capture.clone().unwrap_or_else(|| {
        crate::runtime::WorkspaceOccupancyReport {
            context_present: false,
            context_revision: guard.topology_revision,
            domains: Vec::new(),
            provenance: None,
        }
    })
}

/// Shared dispatch-truth accounting for [`EngineJob::AxResult`] and
/// [`EngineJob::FocusResult`]: completion tokens counted plus generation
/// freshness fenced, so late results from dead lifetimes never pollute.
/// `kind` names the ring lane (`ax-result` for frames, `focus-result` for
/// owner-dispatched focus).
fn note_completion(
    shared: &Arc<Mutex<Shared>>,
    kind: &'static str,
    pid: u32,
    generation: u64,
    cmd_id: u64,
    completion: &AxCompletion,
) {
    // Preserve dispatch detail without leaking strings: Applied and
    // Timeout carry elapsed millis in the count; Failed maps its
    // reason to a fixed sanitized token.
    let (token, count): (&'static str, u64) = match completion {
        AxCompletion::Applied { elapsed_ms, .. } => ("applied", *elapsed_ms),
        AxCompletion::PartialApplied { elapsed_ms, .. } => ("partial-applied", *elapsed_ms),
        AxCompletion::Failed { reason } => (sanitize_backend_reason(reason), 0),
        // A pre-call fence is an honest refusal for accounting purposes;
        // it stages no attempt (see `stage_write_feedback`).
        AxCompletion::FencedNoCall { reason } => (sanitize_backend_reason(reason), 0),
        AxCompletion::Timeout { timeout_ms } => ("timeout", *timeout_ms),
    };
    lock_shared(shared).count_completion(token);
    let valid = lock_shared(shared)
        .apps
        .get(&pid)
        .is_some_and(|r| r.generation == generation && !r.terminated);
    if valid {
        // Honest completion only: backend dispatch truth is logged
        // here and never substitutes observed truth, which arrives
        // exclusively through observations.
        emit(shared, pid, generation, cmd_id, kind, token, count);
    } else {
        let terminated = lock_shared(shared)
            .apps
            .get(&pid)
            .is_some_and(|r| r.terminated || r.generation != generation);
        if terminated {
            lock_shared(shared).diagnostics.terminated_invalidated += 1;
            emit(
                shared,
                pid,
                generation,
                cmd_id,
                kind,
                "terminated-invalidated",
                0,
            );
        } else {
            lock_shared(shared).diagnostics.stale_dropped += 1;
            emit(shared, pid, generation, cmd_id, kind, "stale-rejected", 0);
        }
    }
}

pub(crate) fn process_job(
    job: EngineJob,
    session: &mut WorldSession,
    retained: &mut RetainedCore,
    shared: &Arc<Mutex<Shared>>,
    inbox: &Arc<Inbox>,
    focus_queue: &Arc<Mutex<Vec<FocusRequest>>>,
    focus_capacity: usize,
) {
    use crate::workspace_input::{is_armed_select, workspace_unsupported_outcome};
    match job {
        EngineJob::Launch { pid, generation } => {
            let valid = {
                let guard = lock_shared(shared);
                guard
                    .apps
                    .get(&pid)
                    .is_some_and(|r| r.generation == generation && !r.terminated)
            };
            if valid {
                let fresh = match retained.apps.get(&pid) {
                    Some(app) => app.generation != generation,
                    None => true,
                };
                if fresh {
                    // Never reuse old-lifetime core state: a new generation
                    // starts with empty retained state, and observed focus
                    // into this PID is authoritatively lost until observed.
                    // Homing, minimized lifetimes, and write correlation
                    // from the dead lifetime drop with it. Stale pending
                    // closes for the old lifetime drop too, or a reused
                    // same-PID/WID would falsely close the new lifetime.
                    retained.apps.insert(
                        pid,
                        RetainedApp {
                            generation,
                            seq_last: 0,
                            cmd_counter: 0,
                            windows: Vec::new(),
                            focused_wid: None,
                            roster: std::collections::BTreeMap::new(),
                            roster_incomplete: false,
                            roster_cause: String::new(),
                        },
                    );
                    forget_world_members(session, retained, pid);
                    let prefix = format!("{pid}_");
                    session
                        .pending_closes
                        .retain(|id| !id.0.starts_with(&prefix));
                }
                emit(shared, pid, generation, 0, "launch", "registered", 0);
            } else {
                lock_shared(shared).diagnostics.stale_dropped += 1;
                emit(shared, pid, generation, 0, "launch", "stale-rejected", 0);
            }
        }
        EngineJob::Terminate { pid, generation } => {
            // Fence PID reuse: a stale terminate from an old lifetime must
            // not close new-lifetime core state.
            let current = retained.apps.get(&pid).map(|app| app.generation);
            if current.is_some_and(|current| current != generation) {
                lock_shared(shared).diagnostics.stale_dropped += 1;
                emit(shared, pid, generation, 0, "terminate", "stale-rejected", 0);
                return;
            }
            let removed = retained.apps.remove(&pid);
            // Lifetime end disarms bounded close recovery for this PID:
            // the published held set dies with the roster it came from.
            // Generation-matched removal only: a stale terminate must
            // not disarm a relaunched owner's fresh hold, and a PID
            // with no hold stores nothing.
            lock_shared(shared)
                .native_cell
                .remove_cg_held(pid, generation);
            let (closed, roster_ids): (Vec<WindowId>, Vec<WindowId>) = removed
                .map(|app| {
                    let members: Vec<WindowId> = app
                        .windows
                        .iter()
                        .map(|w| WindowId(window_id(pid, w.wid)))
                        .collect();
                    let roster: Vec<WindowId> = app
                        .roster
                        .keys()
                        .map(|wid| WindowId(window_id(pid, *wid)))
                        .collect();
                    (members, roster)
                })
                .unwrap_or_default();
            // Flat close authority: every previously known roster id plus
            // minimized entries, no homing needed. Roster ids ride from the
            // removed app (already taken), minimized from retained state.
            let mut flat_set: std::collections::BTreeSet<WindowId> =
                std::collections::BTreeSet::new();
            for id in closed.iter().chain(roster_ids.iter()) {
                flat_set.insert(id.clone());
            }
            let prefix = format!("{pid}_");
            for (id, _) in retained
                .minimized
                .iter()
                .filter(|(id, _)| id.starts_with(&prefix))
            {
                flat_set.insert(WindowId(id.clone()));
            }
            let flat: Vec<WindowId> = flat_set.into_iter().collect();
            let flat_count = flat.len() as u64;
            for id in &flat {
                session.pending_closes.insert(id.clone());
            }
            // Forget homing/minimized/correlation before dispatch so the
            // closed windows ride as explicit closes, never members.
            forget_world_members(session, retained, pid);
            emit(
                shared,
                pid,
                generation,
                0,
                "terminate",
                "retained-removed",
                flat_count,
            ); // Reconcile the survivors so unaffected apps stay operational.
            // Flat ids ride explicitly on both routes; synthetic included.
            let dispatch = dispatch_context(shared, session);
            dispatch_report(
                session,
                retained,
                shared,
                inbox,
                focus_queue,
                focus_capacity,
                dispatch,
                flat.clone(),
                None,
                None,
                false,
                OP_TERMINATE,
                pid,
                generation,
                0,
            );
        }
        EngineJob::CursorSample { seq, point, owner } => {
            {
                let mut guard = lock_shared(shared);
                if seq <= guard.cursor_ack_seq {
                    return;
                }
                guard.cursor_ack_seq = seq;
            }
            if point.is_none() {
                session.clear_cursor_sample();
            }
            let (enabled, game_paused) = {
                let engine = session.engine_mut();
                (engine.focus_follows_cursor(), engine.cursor_game_paused())
            };
            if !enabled || game_paused {
                return;
            }
            // Until a report carries the gap, send it instead of a resumed sample.
            session.arm_startup_separator_if_due(point.is_some());
            let enable_gap = session.cursor_enable_gap_armed();
            if let Some(point) = point.filter(|_| !session.cursor_gap_pending()) {
                let hit = crate::world_runtime::attribute_cursor_hit(retained, owner);
                let sample = crate::world_runtime::CursorSample { seq, point, hit };
                if !session.note_cursor_sample(sample) {
                    return;
                }
            }
            let dispatch = dispatch_context(shared, session);
            dispatch_report(
                session,
                retained,
                shared,
                inbox,
                focus_queue,
                focus_capacity,
                dispatch,
                Vec::new(),
                None,
                None,
                false,
                OP_CURSOR,
                0,
                0,
                seq,
            );
            // Enable-transition follow-up: state_revision advances only
            // when core accepts a report, so !cursor_gap_pending()
            // proves the null landed, even on a post-accept Refused.
            // NoReport/Rejected/Duplicate leave both flags for the
            // next sample; a pointless job has nothing to seed.
            if enable_gap && !session.cursor_gap_pending() {
                session.disarm_cursor_enable_gap();
                if let Some(point) = point {
                    let hit = crate::world_runtime::attribute_cursor_hit(retained, owner);
                    let sample = crate::world_runtime::CursorSample { seq, point, hit };
                    if session.note_cursor_sample(sample) {
                        let dispatch = dispatch_context(shared, session);
                        let _ = dispatch_report(
                            session,
                            retained,
                            shared,
                            inbox,
                            focus_queue,
                            focus_capacity,
                            dispatch,
                            Vec::new(),
                            None,
                            None,
                            false,
                            OP_CURSOR,
                            0,
                            0,
                            seq,
                        );
                    }
                }
            }
        }
        EngineJob::Observation {
            pid,
            generation,
            seq,
            windows,
            focused_wid,
        } => {
            let valid = {
                let guard = lock_shared(shared);
                guard
                    .apps
                    .get(&pid)
                    .is_some_and(|r| r.generation == generation && !r.terminated)
            };
            if !valid {
                let terminated = lock_shared(shared)
                    .apps
                    .get(&pid)
                    .is_some_and(|r| r.terminated || r.generation != generation);
                if terminated {
                    lock_shared(shared).diagnostics.terminated_invalidated += 1;
                    emit(
                        shared,
                        pid,
                        generation,
                        seq,
                        "observation",
                        "terminated-invalidated",
                        0,
                    );
                } else {
                    lock_shared(shared).diagnostics.stale_dropped += 1;
                    emit(
                        shared,
                        pid,
                        generation,
                        seq,
                        "observation",
                        "stale-rejected",
                        0,
                    );
                }
                return;
            }
            // Per-app sequence fence with generation reset on PID reuse.
            let fresh = match retained.apps.get(&pid) {
                Some(app) if app.generation == generation => seq > app.seq_last,
                _ => true,
            };
            if !fresh {
                lock_shared(shared).diagnostics.stale_dropped += 1;
                emit(
                    shared,
                    pid,
                    generation,
                    seq,
                    "observation",
                    "out-of-order-rejected",
                    0,
                );
                return;
            }
            let entry = retained.apps.entry(pid).or_insert(RetainedApp {
                generation,
                seq_last: 0,
                cmd_counter: 0,
                windows: Vec::new(),
                focused_wid: None,
                roster: std::collections::BTreeMap::new(),
                roster_incomplete: false,
                roster_cause: String::new(),
            });
            if entry.generation != generation {
                entry.generation = generation;
                entry.seq_last = 0;
                entry.cmd_counter = 0;
            }
            entry.seq_last = seq;
            entry.windows = windows;
            entry.focused_wid = focused_wid;
            // Observed truth only: focus is set when the reported window is
            // present, and cleared when this app no longer reports it
            // (authoritative loss). Observations from other apps never move
            // focus out from under their owner.
            let observed_target = match focused_wid {
                Some(wid) if entry.windows.iter().any(|w| w.wid == wid) => {
                    Some(WindowId(window_id(pid, wid)))
                }
                _ => None,
            };
            let window_count = entry.windows.len() as u64;
            let homed_windows = entry.windows.clone();
            match observed_target {
                Some(window) => {
                    retained.observed_focus = Some(window);
                    retained.observed_focus_known = true;
                    retained.observed_focus_proving_pid = None;
                }
                None => crate::runtime_core::clear_focus_into(retained, pid),
            }
            // Synthetic homing: every retained window belongs to the
            // skeleton domain (legacy observations carry no Space
            // membership), so reports home, focus, and close exactly.
            crate::runtime_core::note_synthetic_homing(retained, pid, &homed_windows);
            emit(
                shared,
                pid,
                generation,
                seq,
                "observation",
                "applied",
                window_count,
            );
            session.clear_coverage_gap();
            // Legacy (metadataless) observations carry no Space membership:
            // the skeleton report, exactly as the legacy skeleton event.
            dispatch_report(
                session,
                retained,
                shared,
                inbox,
                focus_queue,
                focus_capacity,
                DispatchContext::Synthetic,
                Vec::new(),
                None,
                None,
                false,
                OP_RECONCILE,
                pid,
                generation,
                seq,
            );
        }
        EngineJob::ScopedObservation {
            pid,
            generation,
            seq,
            snapshot,
            trace_id,
            intake_us,
            enqueue_us,
        } => {
            // Host-change correlation: the worker minted the trace at
            // poll-result receipt (intake), so the engine span rejoins it
            // across the inbox queue exactly like the input-tap path.
            // `trace_id` 0 (disabled or manual submit) skips every record
            // below after one flag load each. The INTAKE record is the
            // notification-receipt marker (host-change token, count always
            // 0); QUEUE is pure enqueue-to-dequeue wait. Poll acquisition
            // itself (AX/CG reads inside the poll) is NOT clocked here: the
            // worker accumulation window cannot attribute those reads to the
            // poll, so the host total runs poll-result receipt to dispatch
            // and excludes acquisition. The span
            // installs thread-locally so the synchronous reconcile below
            // records its phases under "host-change" (coalesced outcome:
            // the polled snapshot exposes no create/destroy type).
            let span = (trace_id != 0).then_some(crate::stage_timing::ActionSpan {
                id: trace_id,
                action: "host-change",
                t0_us: intake_us,
            });
            let _trace_guard = span.as_ref().map(|held| crate::stage_timing::enter(*held));
            if let Some(span) = span {
                crate::stage_timing::record(
                    shared,
                    span.id,
                    crate::stage_timing::stage::INTAKE,
                    span.action,
                    0,
                );
                crate::stage_timing::record(
                    shared,
                    span.id,
                    crate::stage_timing::stage::QUEUE,
                    span.action,
                    crate::stage_timing::now_us().saturating_sub(enqueue_us),
                );
            }
            handle_scoped_observation(
                session,
                retained,
                shared,
                inbox,
                focus_queue,
                focus_capacity,
                pid,
                generation,
                seq,
                snapshot,
            );
        }
        EngineJob::InputAction {
            action,
            trace_id,
            intake_us,
            enqueue_us,
        } => {
            // Stage timing rejoins the intake stamp across the inbox queue:
            // `trace_id` 0 (disabled) skips every record below after one
            // flag load each. The span installs thread-locally so the
            // synchronous dispatch path records its phases under it. QUEUE
            // is pure inbox wait (enqueue to dequeue); receipt-to-enqueue
            // rides the input-side `timing-input-map` record.
            let span = (trace_id != 0).then(|| crate::stage_timing::ActionSpan {
                id: trace_id,
                action: crate::stage_timing::action_token(&action),
                t0_us: intake_us,
            });
            let _trace_guard = span.as_ref().map(|held| crate::stage_timing::enter(*held));
            let mapping_clock = crate::stage_timing::PhaseClock::start();
            if let Some(span) = span {
                crate::stage_timing::record(
                    shared,
                    span.id,
                    crate::stage_timing::stage::QUEUE,
                    span.action,
                    crate::stage_timing::now_us().saturating_sub(enqueue_us),
                );
            }
            // Unsupported workspace actions (trailing stay-0,
            // relative sends, outputs) are recognized but
            // undispatched: no unsupported transfer and no output-send
            // route runs from the product tile (see
            // `workspace_unsupported_reason` for the exact seam). Counted
            // and logged with a static token, never faked.
            if let Some(outcome) = workspace_unsupported_outcome(&action) {
                lock_shared(shared).diagnostics.input_refused_unsupported += 1;
                emit(shared, 0, 0, 0, "input", outcome, 0);
                crate::stage_timing::finish(shared, span, outcome);
                return;
            }
            // Armed select actions dispatch with no focused-window
            // subject (empty Spaces navigate): one planner-owned world
            // command plus one pending claim for the main-thread tile
            // drain. Targeting resolves core-side; the accepted reply
            // binds the drain plan.
            if is_armed_select(&action) {
                if let Some(span) = span {
                    crate::stage_timing::record(
                        shared,
                        span.id,
                        crate::stage_timing::stage::MAPPING,
                        span.action,
                        mapping_clock.elapsed(),
                    );
                }
                handle_select_action(
                    session,
                    retained,
                    shared,
                    inbox,
                    focus_queue,
                    focus_capacity,
                    crate::runtime_types::ClaimedSelect::tap(action),
                );
                crate::stage_timing::finish(shared, span, crate::stage_timing::outcome::DISPATCHED);
                return;
            }
            // Armed numbered send-follow 1..9 dispatches through the
            // managed-send lane (see [`admit_send_claim`],
            // [`handle_send_action`]).
            if crate::workspace_input::is_armed_send(&action) {
                if let Some(span) = span {
                    crate::stage_timing::record(
                        shared,
                        span.id,
                        crate::stage_timing::stage::MAPPING,
                        span.action,
                        mapping_clock.elapsed(),
                    );
                }
                handle_send_action(
                    session,
                    retained,
                    shared,
                    inbox,
                    focus_queue,
                    focus_capacity,
                    crate::runtime_types::ClaimedSelect::tap(action),
                );
                crate::stage_timing::finish(shared, span, crate::stage_timing::outcome::DISPATCHED);
                return;
            }
            // Main-thread foreground can move before either AX owner's
            // next observation. Withhold a contradicted observed focus
            // before resolving any input subject so a command can never
            // target the previous app (dispatch rechecks the same proof).
            crate::world_dispatch::withhold_stale_observed_focus(retained, shared);
            // The subject is the execution-time core focus: the command
            // carries the closed current-focus marker and core resolves it
            // from its logical cursor or eligible observed foreground after
            // preceding actions. No observed-focus substitution and no
            // pre-dispatch observed-focus/domain refusal: an unresolved
            // subject surfaces as core's own `focus-unknown`, and an
            // off-current resolved target never reaches native actuation
            // because reply frames only apply in current scopes.
            // The keyboard current-workspace tiling toggle names neither
            // output nor workspace: the approved core command resolves
            // the active display's shown workspace at execution, so the
            // shortcut path clones nothing. The menu/tray toggle is the
            // only action that names a workspace explicitly, so it - and
            // only it - clones the native topology plus the published
            // native→logical binding rows under one acquisition to
            // resolve its exact target. The adapter never caches a
            // tiling mode: the approved core command flips it at
            // execution.
            let resolving_workspace_tiling =
                matches!(&action, InputSemanticAction::IndicatorToggleWorkspaceTiling);
            let (command, op) = if resolving_workspace_tiling {
                let (native_ctx, pager_bindings) = {
                    let guard = lock_shared(shared);
                    (
                        guard.native_context.clone(),
                        guard.last_pager_bindings.clone(),
                    )
                };
                match toggle_workspace_tiling_command(
                    retained,
                    native_ctx.as_deref(),
                    &pager_bindings,
                ) {
                    Some(command) => (command, OP_TOGGLE_WORKSPACE_TILING),
                    None => {
                        // No focused home, no unique current readable
                        // domain, or no applied native→logical binding
                        // yet: refuse honestly with no core contact, no
                        // mutation, and no retry (a later click after
                        // the next observation may resolve).
                        {
                            let mut guard = lock_shared(shared);
                            guard.diagnostics.input_refused_no_focus += 1;
                            guard.notify_test_waiters();
                        }
                        emit(
                            shared,
                            0,
                            0,
                            0,
                            "input",
                            "toggle-workspace-tiling-unresolved",
                            0,
                        );
                        crate::stage_timing::finish(
                            shared,
                            span,
                            crate::stage_timing::outcome::REFUSED,
                        );
                        return;
                    }
                }
            } else {
                let Some(pair) = operation_command(&action, retained) else {
                    // Unarmed workspace actions refuse in the guard above and
                    // armed selects enqueue in their lane too (sends refuse in
                    // the guard as well), so this is unreachable (adding an
                    // action variant fails the guard's exhaustive match first).
                    unreachable!("workspace actions refuse before dispatch");
                };
                pair
            };
            {
                let mut guard = lock_shared(shared);
                guard.diagnostics.input_forwarded += 1;
                guard.notify_test_waiters();
            }
            emit(shared, 0, 0, 0, "input", op, 0);
            let dispatch = dispatch_context(shared, session);
            if let Some(span) = span {
                crate::stage_timing::record(
                    shared,
                    span.id,
                    crate::stage_timing::stage::MAPPING,
                    span.action,
                    mapping_clock.elapsed(),
                );
            }
            dispatch_report(
                session,
                retained,
                shared,
                inbox,
                focus_queue,
                focus_capacity,
                dispatch,
                Vec::new(),
                Some(command),
                None,
                false,
                op,
                0,
                0,
                0,
            );
            crate::stage_timing::finish(shared, span, crate::stage_timing::outcome::DISPATCHED);
        }
        EngineJob::IndicatorSelect {
            action,
            expected_sid,
            ui_generation,
            topology_revision,
            trace_id,
            intake_us,
            enqueue_us,
        } => {
            // Stage timing rejoins the indicator intake stamp across the
            // queue exactly like the tap lane above (pure enqueue-to-dequeue
            // wait).
            let span = (trace_id != 0).then(|| crate::stage_timing::ActionSpan {
                id: trace_id,
                action: crate::stage_timing::action_token(&action),
                t0_us: intake_us,
            });
            let _trace_guard = span.as_ref().map(|held| crate::stage_timing::enter(*held));
            if let Some(span) = span {
                crate::stage_timing::record(
                    shared,
                    span.id,
                    crate::stage_timing::stage::QUEUE,
                    span.action,
                    crate::stage_timing::now_us().saturating_sub(enqueue_us),
                );
            }
            // Indicator segment clicks are select-only by construction:
            // the immutable render-time binding rides through admission
            // into the pending claim (see [`admit_select_claim`]);
            // anything unarmed refuses inside without touching the core.
            handle_select_action(
                session,
                retained,
                shared,
                inbox,
                focus_queue,
                focus_capacity,
                crate::runtime_types::ClaimedSelect::indicator(
                    action,
                    expected_sid,
                    ui_generation,
                    topology_revision,
                ),
            );
            crate::stage_timing::finish(shared, span, crate::stage_timing::outcome::DISPATCHED);
        }
        EngineJob::ViewAttempt {
            operation_id,
            target_output,
            setter,
            pre,
            post,
            baseline,
            post_member,
        } => {
            // Raw drain evidence staged for the next report (never a
            // verdict: the core derives confirmation, refusal, ambiguity,
            // and supersession). Unknown operations drop without evidence.
            // A follow send's view evidence arrives under the core-derived
            // `{op}-follow` identity (the retained follow view flight the
            // reply publishes); the standalone stage below correlates it
            // against that retained View target exactly like any other
            // view, by the exact `(op,out)` pair. The ring line makes
            // staging observable end to end.
            session.stage_view_attempt(
                &operation_id,
                target_output.as_ref(),
                setter,
                pre,
                post,
                baseline,
                post_member,
            );
            emit(shared, 0, 0, 0, "feedback", "staged", 1);
            // Drain settlement is the select per-action TOTAL (trace origin
            // to staging, including the lane's fixed waits unsplit).
            if crate::stage_timing::enabled()
                && let Some(op_seq) = crate::stage_timing::parse_op_seq(&operation_id)
                && let Some((trace, t0_us, _)) = crate::stage_timing::trace_for_op(op_seq)
            {
                crate::stage_timing::record(
                    shared,
                    trace,
                    crate::stage_timing::stage::OP_SETTLE,
                    "view-staged",
                    crate::stage_timing::now_us().saturating_sub(t0_us),
                );
            }
        }
        EngineJob::MemberAttempt {
            operation_id,
            setter,
            pre_sid,
            post_sid,
        } => {
            session.stage_member_attempt(&operation_id, setter, pre_sid, post_sid);
            emit(shared, 0, 0, 0, "feedback", "staged", 1);
            // Drain settlement is the send per-action TOTAL (trace origin to
            // staging, including the drag fallback's fixed holds unsplit).
            if crate::stage_timing::enabled()
                && let Some(op_seq) = crate::stage_timing::parse_op_seq(&operation_id)
                && let Some((trace, t0_us, _)) = crate::stage_timing::trace_for_op(op_seq)
            {
                crate::stage_timing::record(
                    shared,
                    trace,
                    crate::stage_timing::stage::OP_SETTLE,
                    "member-staged",
                    crate::stage_timing::now_us().saturating_sub(t0_us),
                );
            }
        }
        EngineJob::MemberRefusedBeforeCall {
            operation_id,
            window,
            post_output,
            post_sid,
        } => {
            session.stage_member_refused_before_call(
                &operation_id,
                &window,
                &post_output,
                post_sid,
            );
            emit(shared, 0, 0, 0, "feedback", "staged", 1);
            if crate::stage_timing::enabled()
                && let Some(op_seq) = crate::stage_timing::parse_op_seq(&operation_id)
                && let Some((trace, t0_us, _)) = crate::stage_timing::trace_for_op(op_seq)
            {
                crate::stage_timing::record(
                    shared,
                    trace,
                    crate::stage_timing::stage::OP_SETTLE,
                    "member-staged",
                    crate::stage_timing::now_us().saturating_sub(t0_us),
                );
            }
        }
        EngineJob::NativeCreation {
            operation_id,
            logical,
            output,
            setter,
            order_before,
            order_after,
            created_sid,
            attempt_ms,
            witness,
        } => {
            // Raw creation-leg evidence for a report (never a verdict: the
            // core owns binding and settlement). One row per desire op;
            // exact correlation happens core-side. A changed Accepted
            // receipt is held outside the drained lane until a report
            // captures the publication that supplied its after-image or
            // one begun after the completed read that proved it. When the
            // current capture already qualifies, dispatch now so a fresh
            // report that ran first never leaves the receipt waiting for
            // an unrelated later report. The build re-checks the exact
            // captured publication. The ring line keeps queueing
            // observable end to end.
            let dispatch = dispatch_context_arming_receipt(shared, session);
            let native = session.is_native();
            let wake = session.queue_creation_receipt(
                &dispatch,
                witness,
                &operation_id,
                &logical,
                output,
                setter,
                &order_before,
                &order_after,
                created_sid,
                attempt_ms,
            );
            {
                // Shared -> Inbox: the queue is scanned while the hint
                // lock is held, so a producer cannot admit+arm a receipt
                // between the scan and this settle.
                let mut guard = lock_shared(shared);
                guard.creation_receipt_pending = session.has_pending_creations()
                    || session.has_deferred_creations()
                    || inbox.has_queued_native_creation();
            }
            emit(
                shared,
                0,
                0,
                0,
                "feedback",
                match (native, wake) {
                    (false, _) => "staged",
                    (true, true) => "queued",
                    (true, false) => "deferred",
                },
                1,
            );
            if native && wake {
                let _ = dispatch_report(
                    session,
                    retained,
                    shared,
                    inbox,
                    focus_queue,
                    focus_capacity,
                    dispatch,
                    Vec::new(),
                    None,
                    None,
                    false,
                    OP_RECONCILE,
                    0,
                    0,
                    0,
                );
            }
        }
        EngineJob::DragGesture {
            ingress,
            press_revision,
            reply,
        } => {
            // One gesture phase through the world gesture lifecycle
            // (Started/Updated/Released/Cancelled). Every refusal maps to
            // a pure reply - never a dropped reply - so the main thread
            // always unblocks by its timeout.
            let outcome = handle_drag_gesture(
                session,
                retained,
                shared,
                inbox,
                focus_queue,
                focus_capacity,
                ingress,
                press_revision,
            );
            let _ = reply.send(outcome);
        }
        EngineJob::AxResult {
            pid,
            generation,
            cmd_id,
            completion,
            attempt_ms,
            ..
        } => {
            note_completion(shared, "ax-result", pid, generation, cmd_id, &completion);
            // Frame settlement joins the dispatch trace through the bounded
            // cmd map (keyed by the full app lifetime plus `cmd_id`, so two
            // apps reusing one counter never join): `ref` is the trace, the
            // outcome is the honest completion class, `count` is the
            // per-action TOTAL (trace origin to result arrival). Unmapped
            // completions (synthetic traffic, evicted binds) emit nothing.
            // This is the action's native settlement edge - never the engine
            // `timing-done` record, which stops at dispatch return.
            if crate::stage_timing::enabled()
                && let Some((trace, t0_us, _)) =
                    crate::stage_timing::trace_for_cmd(pid, generation, cmd_id)
            {
                crate::stage_timing::record(
                    shared,
                    trace,
                    crate::stage_timing::stage::FRAME_SETTLE,
                    crate::stage_timing::completion_token(&completion),
                    crate::stage_timing::now_us().saturating_sub(t0_us),
                );
            }
            // A staged attempt row changes the next report: advance the
            // shared mark now (the completion itself is already
            // incorporated). A pre-call refusal stages nothing - no mark
            // moves.
            if stage_write_feedback(
                session,
                retained,
                pid,
                generation,
                cmd_id,
                &completion,
                attempt_ms,
            ) {
                crate::runtime::invalidate_clock(shared);
            }
        }
        EngineJob::FrameOpReleased {
            pid,
            generation,
            cmd_id,
            operation,
        } => {
            // A taken explicit placement was cancelled before any native
            // call: release its spend (and drop its write correlation) so a
            // later eligible republish still gets its first attempt. No
            // attempt is staged - nothing ran.
            session.release_frame_op(pid, cmd_id, &operation);
            emit(shared, pid, generation, cmd_id, "frame", "op-released", 1);
        }
        EngineJob::FocusResult {
            pid,
            generation,
            cmd_id,
            completion,
        } => {
            note_completion(shared, "focus-result", pid, generation, cmd_id, &completion);
            // Focus settlement: same per-action TOTAL convention as frame
            // settle above (origin to arrival, never dispatch return).
            if crate::stage_timing::enabled()
                && let Some((trace, t0_us, _)) =
                    crate::stage_timing::trace_for_focus(pid, generation, cmd_id)
            {
                crate::stage_timing::record(
                    shared,
                    trace,
                    crate::stage_timing::stage::FOCUS_SETTLE,
                    crate::stage_timing::completion_token(&completion),
                    crate::stage_timing::now_us().saturating_sub(t0_us),
                );
            }
        }
        EngineJob::CloseFocusResult {
            pid,
            generation,
            cmd_id,
            close_id,
            target,
            issued_rev,
            adapter_incarnation,
            core_generation,
            disposition,
            pre,
            post,
            foreground_proven,
            arrival,
            attempt_ms,
        } => {
            // Narrowly typed close result: diagnostics plus the truthful
            // staged row under the original stamp. First-wins bounded;
            // later rows drop until the next dispatch drains. Diagnostics
            // mirror `note_completion` freshness without inventing a
            // backend completion: the disposition names the token. The row
            // stages only for the exact still-current request: a result
            // whose lifetime died or whose identity no longer names the
            // current record (null/newer supersession, session alias) is
            // stale evidence, counted and never staged. The disposition
            // and pre/post legs stage verbatim: raw facts only, never an
            // adapter verdict.
            let (token, count): (&'static str, u64) = match disposition {
                tiler_core::world_report::FocusDisposition::Called {
                    setter: tiler_core::world_report::FrameSetter::Accepted,
                    ..
                } => ("applied", attempt_ms),
                tiler_core::world_report::FocusDisposition::Called {
                    setter: tiler_core::world_report::FrameSetter::Refused,
                    ..
                } => ("refused", 0),
                tiler_core::world_report::FocusDisposition::Called {
                    setter: tiler_core::world_report::FrameSetter::Threw,
                    ..
                } => ("threw", 0),
                tiler_core::world_report::FocusDisposition::NotCalled { .. } => ("not-called", 0),
            };
            lock_shared(shared).count_completion(token);
            // Focus settlement: same per-action TOTAL convention as frame
            // settle and the legacy focus settle above (origin to arrival,
            // never dispatch return). Joins the dispatch bind under the
            // typed command identity (pid/generation/cmd_id); unmapped
            // completions emit nothing.
            if crate::stage_timing::enabled()
                && let Some((trace, t0_us, _)) =
                    crate::stage_timing::trace_for_focus(pid, generation, cmd_id)
            {
                crate::stage_timing::record(
                    shared,
                    trace,
                    crate::stage_timing::stage::FOCUS_SETTLE,
                    token,
                    crate::stage_timing::now_us().saturating_sub(t0_us),
                );
            }
            // Terminal owner completion (attempt or no-call alike): clear
            // only the exactly matching deferred intent — same request
            // tuple plus the exact queued command identity — before the
            // normal first-feedback staging below. Anything else stays
            // bound; a null/newer publication cancels through the dispatch
            // legs, never here.
            {
                let mut guard = lock_shared(shared);
                let matches = guard
                    .selection_focus_pending
                    .as_ref()
                    .is_some_and(|pending| {
                        pending.focus_id == close_id
                            && pending.issued_revision == issued_rev
                            && pending.adapter_incarnation == adapter_incarnation
                            && pending.core_generation == core_generation
                            && pending.command_seq == cmd_id
                            && pending.window == target
                    });
                if matches {
                    guard.selection_focus_pending = None;
                }
            }
            // Terminal owner completion retires the exact outbox row (or
            // rows, when deferral recovery re-queued the same identity): the
            // terminal result ends the command either way, so a consumed row
            // must never keep occupying the bounded outbox. Runs on the
            // staged and the stale-rejected legs alike; feedback rides the
            // staged row, never the queue, so this drops no core input.
            crate::world_dispatch::retire_focus_request_exact(
                focus_queue,
                cmd_id,
                &target.0,
                &close_id,
            );
            let live = lock_shared(shared)
                .apps
                .get(&pid)
                .is_some_and(|r| r.generation == generation && !r.terminated);
            let current = session.sequencer().is_current_close_request(
                &close_id,
                &target,
                issued_rev,
                &adapter_incarnation,
                &core_generation,
            ) && crate::runtime_shared::close_focus_is_current(
                shared,
                &adapter_incarnation,
                &core_generation,
                &close_id,
                issued_rev,
            );
            if live && current {
                emit(
                    shared,
                    pid,
                    generation,
                    cmd_id,
                    "focus-result",
                    token,
                    count,
                );
                session.stage_close_feedback(tiler_core::world_report::FocusFeedback {
                    id: close_id,
                    target: Some(target),
                    revision: issued_rev,
                    disposition,
                    pre,
                    post,
                    foreground_proven,
                    arrival,
                    attempt_ms,
                });
                emit(shared, 0, 0, 0, "feedback", "staged", 1);
            } else {
                lock_shared(shared).diagnostics.stale_dropped += 1;
                emit(
                    shared,
                    pid,
                    generation,
                    cmd_id,
                    "focus-result",
                    "stale-rejected",
                    0,
                );
            }
        }
        EngineJob::SelectionFocusDeferred {
            pid,
            generation,
            focus_id,
            issued_revision,
            adapter_incarnation,
            core_generation,
            cmd_id,
            target,
        } => {
            // Owner pre-setter deferral: no setter ran, no feedback stages.
            // Accept only the exact still-current queued pending tuple and
            // app lifetime: reset the queue mark plus the stamp and retain
            // the original deps and baselines, so evidence refresh or engine
            // reevaluation can queue the same unstarted work again. No
            // setter is ever retried from here.
            let accept = {
                let guard = lock_shared(shared);
                guard
                    .selection_focus_pending
                    .as_ref()
                    .is_some_and(|pending| {
                        pending.owner_queued
                            && pending.focus_id == focus_id
                            && pending.issued_revision == issued_revision
                            && pending.adapter_incarnation == adapter_incarnation
                            && pending.core_generation == core_generation
                            && pending.command_seq == cmd_id
                            && pending.window == target
                    })
                    && guard
                        .apps
                        .get(&pid)
                        .is_some_and(|record| record.generation == generation && !record.terminated)
            };
            if accept {
                let mut guard = lock_shared(shared);
                if let Some(pending) = guard.selection_focus_pending.as_mut() {
                    pending.owner_queued = false;
                    pending.proven_stamp = None;
                }
                drop(guard);
                emit(
                    shared,
                    pid,
                    generation,
                    cmd_id,
                    "focus",
                    "deferred-owner",
                    1,
                );
            } else {
                lock_shared(shared).diagnostics.stale_dropped += 1;
                emit(
                    shared,
                    pid,
                    generation,
                    cmd_id,
                    "focus-result",
                    "stale-rejected",
                    0,
                );
            }
        }
        EngineJob::ArrivalCaptureReady {
            pid,
            generation,
            focus_id,
            issued_revision,
            adapter_incarnation,
            core_generation,
            obs,
            revision,
            context_generation,
            captures,
        } => {
            // Evidence-only capture completion: validate the exact current
            // tuple, app lifetime, watermark, and revision, retain the
            // bounded per-member rows, then reevaluate the latest same-id
            // deferred intent from the current reply. Never bumps the clock,
            // never reissues a report, never warms or skips publishing: the
            // reevaluation releases only through the existing live legs.
            crate::world_dispatch::apply_arrival_capture(
                session,
                retained,
                shared,
                focus_queue,
                pid,
                generation,
                &focus_id,
                issued_revision,
                &adapter_incarnation,
                &core_generation,
                obs,
                revision,
                context_generation,
                captures,
            );
            emit(shared, pid, generation, 0, "arrival", "captured", 1);
        }
        EngineJob::ManagedFactsQuery { window, reply } => {
            // Current engine-managed truth for one subject window: the
            // dedicated effect owner proves against this per edge. The
            // context rides the shared cell (same-thread read); a missing
            // context withholds actuation inside the publication.
            // Correlated receive/reply pair for the requester's query line:
            // `received` marks the query dequeued on the engine (queue wait
            // over), while `replied-managed` vs `replied-unmanaged` marks a
            // delivered verdict; `reply-dropped` marks the requester went
            // away before delivery. A requester `noreply-timeout` with no
            // matching `received` for the same window suggests queue blocking
            // ahead of the query; `received` without a timely delivered reply
            // suggests engine-side stall instead. The window id rides
            // `ref_id` so the exact subject correlates with the requester's
            // `window=<pid>_<wid>` line. Ring logs only (numbers plus fixed
            // tokens); never window content.
            let (pid, wid) = crate::runtime_types::parse_window_id(&window).unwrap_or((0, 0));
            let wid_ref = u64::from(wid);
            emit(shared, pid, 0, wid_ref, "engine-facts", "received", 0);
            let ctx = lock_shared(shared).native_context.clone();
            let facts = retained.engine_managed_facts_for(&window, ctx.as_deref());
            let (generation, verdict) = match &facts {
                Some(facts) => (facts.generation, "replied-managed"),
                None => (0, "replied-unmanaged"),
            };
            if reply.send(facts).is_ok() {
                emit(shared, pid, generation, wid_ref, "engine-facts", verdict, 0);
            } else {
                emit(
                    shared,
                    pid,
                    generation,
                    wid_ref,
                    "engine-facts",
                    "reply-dropped",
                    0,
                );
            }
        }
        EngineJob::WorkspaceOccupancyQuery { reply } => {
            // Read-only consumed-accepted capture: the occupancy stamped
            // with the exact reply whose presentation the pager snapshot
            // reads. Stages nothing, plans nothing - the main thread joins
            // its provenance with the live topology and pager capture and
            // holds any torn pull instead of painting it.
            let report = occupancy_capture(shared);
            let _ = reply.send(report);
        }
        EngineJob::CreationReceiptReconcile => {
            // A publication landed while an effect owes reconciliation.
            // The report seal adopts actuator receipts independently of
            // an app observation or its bounded data-lane admission.
            let dispatch = dispatch_context(shared, session);
            let actuator_pending = lock_shared(shared).actuator_reconciliation_pending();
            // After topology invalidation a synthetic report would drain
            // the receipt against `space: 0`. Leave it pending so the next
            // native publication queues a reconcile against real topology.
            if (session.is_native() && !matches!(dispatch, DispatchContext::Native(_)))
                || (!actuator_pending
                    && !session.has_pending_creations()
                    && !session.has_eligible_deferred_creations(&dispatch))
            {
                // Shared -> Inbox, as in the NativeCreation settle above.
                let mut guard = lock_shared(shared);
                guard.creation_receipt_pending = session.has_pending_creations()
                    || session.has_deferred_creations()
                    || inbox.has_queued_native_creation();
                return;
            }
            dispatch_report(
                session,
                retained,
                shared,
                inbox,
                focus_queue,
                focus_capacity,
                dispatch,
                Vec::new(),
                None,
                None,
                false,
                OP_RECONCILE,
                0,
                0,
                0,
            );
        }
        EngineJob::DiscardedFocusReconcile => {
            // Idle flush for a staged discarded-switch terminal row:
            // one observation-only report over retained truth drains
            // it at the build, so core retires the retained focus
            // request with no worker reread and no new observation.
            // FIFO placement preserves causal order against queued
            // reports/actions; an earlier queued report may already
            // have drained the row, making this job a no-op (bursts
            // of discards coalesce onto the one seated slot).
            if lock_shared(shared).discarded_focus_feedback.is_some() {
                let dispatch = dispatch_context(shared, session);
                // Topology invalidation clears the native context but
                // neither the close epoch nor this row, so the drain
                // gate would still read current and a synthetic report
                // would carry the row against `space: 0` (the
                // CreationReceiptReconcile hazard). Leave the row
                // seated for the next genuine native report instead;
                // never requeue here, so no retry loop can form.
                if !(session.is_native() && !matches!(dispatch, DispatchContext::Native(_))) {
                    dispatch_report(
                        session,
                        retained,
                        shared,
                        inbox,
                        focus_queue,
                        focus_capacity,
                        dispatch,
                        Vec::new(),
                        None,
                        None,
                        false,
                        OP_RECONCILE,
                        0,
                        0,
                        0,
                    );
                }
            }
        }
        EngineJob::Barrier(tx) => {
            let _ = tx.send(());
        }
        EngineJob::TestPanic => {
            panic!("phase-1 offline fault injection: engine panic");
        }
    }
}

/// Capture a creation receipt's dispatch context while atomically arming the
/// creation-receipt hint in the same `Shared` lock. Pre-arming closes the
/// race where a publisher installs a qualifying publication between an
/// unarmed capture and the post-queue hint write: that publisher now sees
/// the hint and queues the scope-limited reconcile. The post-queue hint
/// write still settles the flag to the session's actual pending-or-deferred
/// truth (queued receipts behind this job keep it set).
fn dispatch_context_arming_receipt(
    shared: &Arc<Mutex<Shared>>,
    session: &WorldSession,
) -> DispatchContext {
    let mut guard = lock_shared(shared);
    guard.creation_receipt_pending = true;
    if session.is_native()
        && let Some(ctx) = guard.native_context.clone()
    {
        return DispatchContext::captured(ctx, guard.native_publication);
    }
    DispatchContext::Synthetic
}

/// Dispatch context for one job: native when the mode is native and a
/// derived context is published; the skeleton otherwise (legacy parity:
/// inputs planned the skeleton before any snapshot published).
fn dispatch_context(shared: &Arc<Mutex<Shared>>, session: &WorldSession) -> DispatchContext {
    if session.is_native() {
        let guard = lock_shared(shared);
        let ctx = guard.native_context.clone();
        let publication = guard.native_publication;
        if let Some(ctx) = ctx {
            return DispatchContext::captured(ctx, publication);
        }
    }
    DispatchContext::Synthetic
}

/// Armed-select lane (tap and indicator): admission gates, planner-owned
/// world command, and — only when the reply applies against the current
/// watermark — one pending claim bound under the stable operation identity
/// for the main-thread drain, carrying the reply-derived target plan.
/// Sequencer-stale refusals still carry the operation identity (the command
/// already executed core-side at-most-once) but bind NO plan: the stored
/// claim keeps the op for feedback while the drain refuses without
/// actuation rather than executing on the previous reply's bindings.
/// Other core refusals drop the claim (never actuated, never replayed).
/// Ordinary tap commands resolve their output core-side (`None`: cursor /
/// focus target); indicator taps that carry an explicit semantic output
/// pass `Some`. The adapter never mints logical ids or re-resolves
/// ordinals.
fn handle_select_action(
    session: &mut WorldSession,
    retained: &mut RetainedCore,
    shared: &Arc<Mutex<Shared>>,
    inbox: &Arc<Inbox>,
    focus_queue: &Arc<Mutex<Vec<FocusRequest>>>,
    focus_capacity: usize,
    claim: crate::runtime_types::ClaimedSelect,
) {
    handle_select_action_with(
        session,
        retained,
        shared,
        inbox,
        focus_queue,
        focus_capacity,
        claim,
        crate::workspace_input::TRAILING_CAPABILITY_ENABLED,
    )
}

/// Capability-explicit select lane: the production route above with
/// `trailing_enabled` threaded from the single capability gate (tests pass
/// an explicit local). Trailing `index 0` admits and dispatches
/// `SelectTrailing` only when enabled. Only the accepted reply's retained
/// view target plus its live native binding (or its explicit creation
/// desire) ride the stored claim, so the drain actuates exactly the
/// core-resolved target through a live SID lookup - never a pre-reply
/// ordinal reinterpretation. No adapter-side ordinal-to-SID pinning
/// happens here: numbered taps ride binding-free like
/// relative/previous/trailing, and the core owns targeting, history, and
/// reuse-vs-create.
#[allow(clippy::too_many_arguments)]
fn handle_select_action_with(
    session: &mut WorldSession,
    retained: &mut RetainedCore,
    shared: &Arc<Mutex<Shared>>,
    inbox: &Arc<Inbox>,
    focus_queue: &Arc<Mutex<Vec<FocusRequest>>>,
    focus_capacity: usize,
    claim: crate::runtime_types::ClaimedSelect,
    trailing_enabled: bool,
) {
    let (verdict, discard_epoch) = {
        let guard = lock_shared(shared);
        (
            admit_select_claim_with(guard.native_context.is_some(), claim, trailing_enabled),
            Some(guard.select_actuator.discard_epoch()),
        )
    };
    let claim = match verdict {
        Ok(claim) => claim,
        Err(token) => {
            refuse_select_claim(shared, token);
            return;
        }
    };
    let (ctx, publication) = {
        let guard = lock_shared(shared);
        (guard.native_context.clone(), guard.native_publication)
    };
    let Some(ctx) = ctx else {
        refuse_select_claim(shared, "refused-select-no-topology");
        return;
    };
    // Unhomed fullscreen slot click: an ordinary select like every other
    // indicator click. The action names the exact rendered surface plus
    // the rendered reply's generation/revision/observation; the command
    // lane below submits `SelectDetached`, the core revalidates against
    // the fresh observation in this dispatch's report (minting the
    // detached transfer, or the redundant disposition when the surface
    // is already current), and `bind_select_plan` carries the frozen
    // destination/member onto the claim for the existing focusless
    // detached drain. Only a malformed surface identity refuses here,
    // before any dispatch: it can never name a core surface.
    if let crate::runtime_types::InputSemanticAction::IndicatorSelectFullscreenSlot {
        surface,
        rendered_generation,
        ..
    } = &claim.action
        && (tiler_core::ids::DetachedSurfaceId::parse(surface).is_none()
            || rendered_generation.is_empty())
    {
        refuse_select_claim(shared, "refused-detached-fullscreen-surface-invalid");
        return;
    }
    // Ordinary taps resolve their output core-side (`None`); indicator
    // taps that already carry a render-time binding keep their explicit
    // semantic output (`Some`). The indicator exact-id action carries its
    // verified core output directly (drain-side side-table, checked
    // against the coherent latest reply before submit). No pre-reply
    // ordinal claims: every armed select dispatches its positional core
    // command and only the accepted reply resolves the target. Indicator
    // taps keep their immutable render-time SID only as a drain-side
    // staleness fence - never as the actuation target.
    let tap = claim.expected_sid.is_none();
    let command_output: Option<tiler_core::directional::OutputId> = match &claim.action {
        crate::runtime_types::InputSemanticAction::IndicatorSelectWorkspace { output, .. }
        | crate::runtime_types::InputSemanticAction::IndicatorSelectFullscreenSlot {
            output, ..
        } => Some(tiler_core::directional::OutputId(output.clone())),
        _ if tap => None,
        _ => {
            let Some(output) = select_output(retained, &ctx) else {
                refuse_select_claim(shared, "refused-select-no-view");
                return;
            };
            Some(output)
        }
    };
    let command = match &claim.action {
        crate::runtime_types::InputSemanticAction::WorkspaceSelect { index: 0 } => {
            match crate::world_command_map::select_command_with_capability(
                &claim.action,
                command_output.clone(),
                trailing_enabled,
            ) {
                Some(command) => command,
                None => {
                    refuse_select_claim(shared, "refused-select-unarmed");
                    return;
                }
            }
        }
        crate::runtime_types::InputSemanticAction::WorkspaceSelect { index }
            if (1..=9).contains(index) =>
        {
            match select_command(&claim.action, command_output.clone()) {
                Some(command) => command,
                None => {
                    refuse_select_claim(shared, "refused-select-unarmed");
                    return;
                }
            }
        }
        _ => match select_command(&claim.action, command_output.clone()) {
            Some(command) => command,
            None => {
                refuse_select_claim(shared, "refused-select-unarmed");
                return;
            }
        },
    };
    match dispatch_report(
        session,
        retained,
        shared,
        inbox,
        focus_queue,
        focus_capacity,
        DispatchContext::captured(Arc::clone(&ctx), publication),
        Vec::new(),
        Some(command),
        None,
        true,
        OP_SELECT,
        0,
        0,
        0,
    ) {
        DispatchVerdict::Applied {
            select_operation,
            command_seq,
        } => {
            // Only the currently applied reply binds a plan: its operation
            // identity plus its retained view target, live native binding
            // (or explicit creation desire), and observation-time baseline
            // ride the stored claim so the drain actuates exactly the
            // core-resolved target through a live SID lookup - never a
            // pre-reply ordinal reinterpretation (raw attempt evidence,
            // never a verdict).
            let mut claim = claim;
            if let Some(op) = select_operation.as_deref() {
                bind_select_plan(session, &ctx, &mut claim, op, command_seq);
            }
            store_select_claim_at_epoch(shared, claim, select_operation.as_deref(), discard_epoch);
        }
        DispatchVerdict::Duplicate => {
            // Identical latest resend (unreachable for fresh command
            // sequences): no new plan binds; the drain refuses without
            // actuation rather than reinterpreting an ordinal.
            store_select_claim_at_epoch(shared, claim, None, discard_epoch);
        }
        DispatchVerdict::Refused {
            token,
            select_operation,
        } => {
            // A sequencer-stale refusal still carries the operation
            // identity (the command already executed core-side
            // at-most-once) but binds NO plan: the sequencer retains the
            // previous reply, so binding here would execute on stale
            // bindings/creations. The claim stores the op for feedback
            // while the drain refuses without actuation; a later honest
            // reply rebinds the plan (see `settle_select_transfers`).
            // Every other refusal binds nothing (the core never ran).
            if let Some(operation) = select_operation {
                store_select_claim_at_epoch(shared, claim, Some(&operation), discard_epoch);
            } else if token == "refused-select-stale-detached-anchor" {
                // The select dispatch revision fence already counted and
                // emitted this distinct structured refusal (never a Home
                // command); do not double-count or reword it.
            } else {
                lock_shared(shared).diagnostics.input_select_refused += 1;
                emit(shared, 0, 0, 0, "input", "select-refused", 0);
                let _ = token;
            }
        }
        DispatchVerdict::NoReport => {
            refuse_select_claim(shared, "refused-select-no-topology");
        }
    }
}

/// Refuse one send claim narrowly (counted on the shared select-refused
/// counter - one pending slot for both lanes - never dispatched, never
/// replayed).
fn refuse_send_claim(shared: &Arc<Mutex<Shared>>, token: &'static str) {
    refuse_send_claim_with_count(shared, token, 0);
}

/// [`refuse_send_claim`] with a numeric rule detail on the existing input
/// feedback ring/log line (count is numbers only; e.g. the proven display
/// row count for the single-display refusal).
fn refuse_send_claim_with_count(shared: &Arc<Mutex<Shared>>, token: &'static str, count: u64) {
    lock_shared(shared).diagnostics.input_select_refused += 1;
    emit(shared, 0, 0, 0, "input", token, count);
}

/// Cached display-row count for the pre-admission single-display send
/// rule, or `None` when the cache is absent or stale and therefore proves
/// nothing. Both the published snapshot and the derived native context
/// must carry the live revision. The count is the SLS display rows - the
/// product's display-row rule used by the effect-side gate - never the
/// per-Space domain count (several domains can live on one display, and a
/// unified row can span several displays).
fn cached_send_display_rows(guard: &Shared) -> Option<usize> {
    let topology = guard.topology.as_ref()?;
    let context = guard.native_context.as_ref()?;
    (context.revision == guard.topology_revision && topology.revision == guard.topology_revision)
        .then_some(topology.rows.len())
}

/// Pin the core-proven post-send source focus into a stay claim after
/// dispatch and before the claim store (pure mapping; the caller queries
/// [`tiler_core::world_engine::WorldEngine::stay_source_focus`] on committed
/// state). `Resident` pins the window, `Empty` binds the proven-empty `None`
/// fallback, and `Unknown` refuses: the drain must never synthesize a
/// fallback from the mover, global focus, or target. Follows never reach
/// here.
pub(crate) fn pin_stay_claim(
    mut claim: crate::runtime_types::ClaimedSelect,
    focus: tiler_core::world_engine::StaySourceFocus,
) -> Result<crate::runtime_types::ClaimedSelect, &'static str> {
    match focus {
        tiler_core::world_engine::StaySourceFocus::Resident(window) => {
            claim.send_source_focus = Some(window.0);
            claim.send_source_focus_empty = false;
            Ok(claim)
        }
        tiler_core::world_engine::StaySourceFocus::Empty => {
            claim.send_source_focus = None;
            claim.send_source_focus_empty = true;
            Ok(claim)
        }
        tiler_core::world_engine::StaySourceFocus::Unknown => {
            Err("refused-send-unknown-source-focus")
        }
    }
}

/// Pin the armed-send claim's subject legs at apply time from the window
/// core actually resolved: the retained window transfer published for
/// `operation_id`. The dispatched `SendNumbered` carries only the closed
/// current-focus marker, so the adapter cannot know the subject before core
/// resolves it; these are the same native gates (managed-current homing,
/// lifetime, fullscreen, minimized, source freshness) applied to the resolved
/// window instead of a substituted observed foreground. A reply without a
/// window transfer for this operation, an unparsable/unknown lifetime, an
/// unmapped subject, an off-current source, a fullscreen or minimized
/// subject, and a missing source SID all refuse with the existing send
/// vocabulary and no claim is stored. On success the subject lifetime,
/// generation, source domain and its admission-topology SID are pinned into
/// the claim; returns the source domain for stay-return pinning.
fn pin_send_subject(
    session: &mut WorldSession,
    retained: &RetainedCore,
    ctx: &crate::runtime_types::NativeContext,
    claim: &mut crate::runtime_types::ClaimedSelect,
    operation_id: &str,
) -> Result<tiler_core::session::DomainKey, &'static str> {
    let window = session
        .engine_mut()
        .retained_transfers()
        .into_iter()
        .find_map(|target| match target.kind {
            tiler_core::world_report::TransferKind::Window(window)
                if target.operation_id == operation_id =>
            {
                Some(window)
            }
            _ => None,
        })
        .ok_or("refused-send-bad-subject")?;
    let (subject_pid, _) =
        crate::runtime_types::parse_window_id(&window.0).ok_or("refused-send-bad-subject")?;
    if !retained.apps.contains_key(&subject_pid) {
        return Err("refused-send-no-lifetime");
    }
    let facts = retained
        .engine_managed_facts_for(&window.0, Some(ctx))
        .ok_or("refused-send-no-domain")?;
    if !facts.source_current {
        return Err("refused-send-hidden-domain");
    }
    // Fullscreen refusal: a fullscreen subject owns its Space - dragging
    // it would tear the Space. A classifier-excluded minimized subject has
    // no input-reaching titlebar. Both read from retained observation
    // truth (the drain re-proves them fresh before any post).
    if facts.fullscreen {
        return Err("refused-send-fullscreen");
    }
    if facts.minimized {
        return Err("refused-send-minimized");
    }
    let Some(source_sid) = ctx
        .domains
        .iter()
        .find(|d| d.output == facts.source.output && d.workspace == facts.source.workspace)
        .map(|d| d.space)
    else {
        return Err("refused-send-no-source");
    };
    claim.send_subject = Some(window.0.clone());
    claim.send_generation = Some(facts.generation);
    claim.send_source = Some(facts.source.clone());
    claim.send_source_sid = Some(source_sid);
    Ok(facts.source)
}

/// Armed-send lane (numbered sends 1..9 product path plus the
/// capability-gated trailing send-0 follow). A fresh cached topology that
/// proves more than one display refuses before any core command
/// submission (the effect owner's single-display send rule would
/// otherwise strand a transfer already admitted core-side). Then
/// admission, a positional planner-owned `SendNumbered` world command for
/// the core-owned implicit source, and when the reply applies, or when a
/// stale-observation refusal
/// proves the command already executed core-side — one bound pending claim
/// for the main-thread send drain. Other core refusals drop the claim (never
/// actuated, never replayed). The subject is core's execution-time focus:
/// the adapter never substitutes observed foreground or refuses before
/// dispatch for a missing local focus. After the reply, the resolved window's
/// lifetime/generation/source freshness and managed-current homing,
/// fullscreen and minimized gates run through [`pin_send_subject`].
/// No admission-time ordinal-to-SID pin and no adapter output decision:
/// the dispatched command resolves the ordinal core-side against the
/// adopted ring for the core-owned implicit source, and the accepted
/// reply's retained window transfer plus its live native binding (or
/// explicit creation desire when unbound) binds the claim plan through
/// [`bind_send_plan`] — the drain actuates exactly that core-resolved
/// target through a live SID lookup, never an input-ordinal
/// reinterpretation. Unbound trailing without a creation desire binds no
/// SID (missing bindings never create); unbound trailing WITH a desire
/// binds the desire but no SID, refused pending the desire-gated native
/// creation seam (prerequisite blocker, not a settled refusal). Stay claims
/// pin the core-proven post-send source focus after dispatch and before the
/// claim store through [`pin_stay_claim`] (unknown refuses and stores
/// nothing); dormant while stays are unarmed in
/// [`crate::workspace_input::is_armed_send`].
fn handle_send_action(
    session: &mut WorldSession,
    retained: &mut RetainedCore,
    shared: &Arc<Mutex<Shared>>,
    inbox: &Arc<Inbox>,
    focus_queue: &Arc<Mutex<Vec<FocusRequest>>>,
    focus_capacity: usize,
    claim: crate::runtime_types::ClaimedSelect,
) {
    handle_send_action_with(
        session,
        retained,
        shared,
        inbox,
        focus_queue,
        focus_capacity,
        claim,
        crate::workspace_input::TRAILING_CAPABILITY_ENABLED,
    )
}

/// Capability-explicit send lane: the production route above with
/// `trailing_enabled` threaded from the single capability gate (tests pass
/// an explicit local). Trailing send-0 follow admits only when enabled;
/// stay-0 never admits (out of scope, no approved form).
#[allow(clippy::too_many_arguments)]
fn handle_send_action_with(
    session: &mut WorldSession,
    retained: &mut RetainedCore,
    shared: &Arc<Mutex<Shared>>,
    inbox: &Arc<Inbox>,
    focus_queue: &Arc<Mutex<Vec<FocusRequest>>>,
    focus_capacity: usize,
    claim: crate::runtime_types::ClaimedSelect,
    trailing_enabled: bool,
) {
    use crate::runtime_types::InputSemanticAction;
    use crate::workspace_input::is_armed_send_with;
    let InputSemanticAction::WorkspaceSend { .. } = claim.action.clone() else {
        refuse_send_claim(shared, "refused-send-unarmed");
        return;
    };
    if !is_armed_send_with(&claim.action, trailing_enabled) {
        refuse_send_claim(shared, "refused-send-unarmed");
        return;
    }
    let verdict = {
        let guard = lock_shared(shared);
        admit_send_claim_with(guard.native_context.is_some(), claim, trailing_enabled)
    };
    let mut claim = match verdict {
        Ok(claim) => claim,
        Err(token) => {
            refuse_send_claim(shared, token);
            return;
        }
    };
    let (ctx, publication, cached_rows) = {
        let guard = lock_shared(shared);
        (
            guard.native_context.clone(),
            guard.native_publication,
            cached_send_display_rows(&guard),
        )
    };
    let Some(ctx) = ctx else {
        refuse_send_claim(shared, "refused-send-no-topology");
        return;
    };
    // Pre-admission single-display send rule: when the fresh cached
    // topology proves more than one display row, the effect owner would
    // refuse after core already admitted a send-and-follow transfer and
    // strand it `transfer-in-flight`. Refuse before any command
    // submission, from the cache alone (no native input-path read). An
    // absent/stale cache proves nothing and keeps the existing route; the
    // effect owner keeps its own fresh display gate.
    if let Some(displays) = cached_rows
        && displays > 1
    {
        refuse_send_claim_with_count(shared, "refused-send-single-display", displays as u64);
        return;
    }
    // The subject is the execution-time core focus: the command below
    // carries the closed current-focus marker and core resolves it from its
    // logical cursor or eligible observed foreground. No observed-focus
    // substitution and no pre-dispatch observed-focus refusal: an
    // unresolved subject surfaces as core's own `focus-unknown` (the claim
    // is never stored, so no native drag runs). The managed-current
    // homing, lifetime, fullscreen/minimized and source-freshness gates run
    // after the reply names the window core actually resolved (see
    // [`pin_send_subject`]).
    // The trailing `index 0` follow binds NO admission SID (the Space may
    // not exist yet): only an accepted reply's retained transfer plus its
    // live binding binds a plan through `bind_send_plan`. Unbound trailing
    // without an explicit creation desire binds nothing (missing bindings
    // never create); unbound trailing WITH a desire binds the desire but no
    // SID, and the drain refuses it pending the desire-gated native creation
    // seam (prerequisite blocker, not a settled refusal — see the drain).
    let Some(command) = crate::world_command_map::send_command_implicit_with_capability(
        &claim.action,
        trailing_enabled,
    ) else {
        refuse_send_claim(shared, "refused-send-unarmed");
        return;
    };
    claim.expected_sid = None;
    claim.topology_revision = Some(ctx.revision);
    // Reserve the send effect lane across acceptance -> queue handoff:
    // this dispatch's coherent projection unseals prepared selects, and
    // no mark may win before the send claim is stored. The reservation
    // converts inside `send_stored` on store and releases exactly on
    // every no-claim exit below.
    lock_shared(shared).select_actuator.send_reserve();
    let release_reservation = || {
        lock_shared(shared)
            .select_actuator
            .send_release_reservation();
    };
    // Stays pin the core-proven post-send source focus after dispatch and
    // before the claim store; follows store directly. Dormant while stays
    // are unarmed (`is_armed_send` refuses above): no product stay reaches
    // dispatch until a reviewed arming.
    let stay = matches!(
        &claim.action,
        InputSemanticAction::WorkspaceSend { follow: false, .. }
    );
    match dispatch_report(
        session,
        retained,
        shared,
        inbox,
        focus_queue,
        focus_capacity,
        DispatchContext::captured(Arc::clone(&ctx), publication),
        Vec::new(),
        Some(command),
        None,
        true,
        OP_SEND,
        0,
        0,
        0,
    ) {
        DispatchVerdict::Applied {
            select_operation, ..
        } => {
            // The applied reply's operation identity plus its retained
            // transfer plan ride the stored claim so the drain actuates
            // exactly the core-resolved target through a live SID lookup
            // and reports its native outcome under that identity (raw
            // attempt evidence, never a verdict). The resolved window names
            // the subject the native gates below run against.
            let Some(op) = select_operation.as_deref() else {
                if !stay {
                    store_select_claim(shared, claim, None);
                } else {
                    release_reservation();
                    refuse_send_claim(shared, "refused-send-unknown-source-focus");
                }
                return;
            };
            let mut claim = claim;
            let key = match pin_send_subject(session, retained, &ctx, &mut claim, op) {
                Ok(key) => key,
                Err(token) => {
                    release_reservation();
                    refuse_send_claim(shared, token);
                    return;
                }
            };
            bind_send_plan(session, &ctx, &mut claim, op);
            if !stay {
                store_select_claim(shared, claim, Some(op));
            } else {
                let focus = session.engine_mut().stay_source_focus(op, &key);
                match pin_stay_claim(claim, focus) {
                    Ok(pinned) => store_select_claim(shared, pinned, Some(op)),
                    Err(token) => {
                        release_reservation();
                        refuse_send_claim(shared, token);
                    }
                }
            }
        }
        DispatchVerdict::Duplicate => {
            if !stay {
                store_select_claim(shared, claim, None);
            } else {
                release_reservation();
                refuse_send_claim(shared, "refused-send-unknown-source-focus");
            }
        }
        DispatchVerdict::Refused {
            token,
            select_operation,
        } => {
            if let Some(operation) = select_operation {
                // The command already executed core-side (at-most-once):
                // the retained transfer still names its resolved window, so
                // the moved subject gates apply here too before any store.
                let mut claim = claim;
                let key = match pin_send_subject(session, retained, &ctx, &mut claim, &operation) {
                    Ok(key) => key,
                    Err(refusal) => {
                        release_reservation();
                        refuse_send_claim(shared, refusal);
                        return;
                    }
                };
                if !stay {
                    store_select_claim(shared, claim, Some(&operation));
                } else {
                    let focus = session.engine_mut().stay_source_focus(&operation, &key);
                    match pin_stay_claim(claim, focus) {
                        Ok(pinned) => store_select_claim(shared, pinned, Some(&operation)),
                        Err(refusal) => {
                            release_reservation();
                            refuse_send_claim(shared, refusal);
                        }
                    }
                }
            } else {
                release_reservation();
                lock_shared(shared).diagnostics.input_select_refused += 1;
                emit(shared, 0, 0, 0, "input", "send-refused", 0);
                let _ = token;
            }
        }
        DispatchVerdict::NoReport => {
            release_reservation();
            refuse_send_claim(shared, "refused-send-no-topology");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inbox_control_bypasses_data_saturation() {
        let inbox = Inbox::new(1);
        let data = || EngineJob::Observation {
            pid: 9,
            generation: 1,
            seq: 1,
            windows: Vec::new(),
            focused_wid: None,
        };
        // Fill the single data slot.
        assert!(inbox.try_send_data(data()));
        assert!(!inbox.try_send_data(data()));
        // Control admission is independent of data saturation, and the
        // queue stays strict FIFO.
        let (ctx, _crx) = mpsc::channel::<()>();
        assert!(inbox.send_control(EngineJob::Barrier(ctx)));
        let stop = AtomicBool::new(false);
        assert!(matches!(
            inbox.recv(&stop),
            Some(EngineJob::Observation { .. })
        ));
        assert!(matches!(inbox.recv(&stop), Some(EngineJob::Barrier(_))));
        // Stop admission is independent too.
        let (control_dropped, data_dropped) = inbox.close_and_drain();
        assert_eq!((control_dropped, data_dropped), (0, 0));
    }
    #[test]
    fn data_dequeue_wakes_capacity_waiter_but_control_does_not() {
        let inbox = Inbox::new(1);
        assert!(inbox.try_send_data(EngineJob::Observation {
            pid: 9,
            generation: 1,
            seq: 1,
            windows: Vec::new(),
            focused_wid: None,
        }));
        let signal = crate::ffi::MainWakeSignal::detached();
        let token = inbox.note_backpressure(signal.clone());
        assert!(!inbox.data_capacity_available());
        let stop = AtomicBool::new(false);
        let seen = signal.generation();
        // FIFO: the filled data slot is dequeued first and frees capacity.
        assert!(matches!(
            inbox.recv(&stop),
            Some(EngineJob::Observation { .. })
        ));
        assert_ne!(
            signal.generation(),
            seen,
            "data dequeue wakes the registered capacity waiter"
        );
        inbox.clear_backpressure(token);
        assert!(inbox.data_capacity_available());
        // A control dequeue frees no data slot, so it must not wake.
        let token = inbox.note_backpressure(signal.clone());
        let (barrier_tx, _barrier_rx) = mpsc::channel::<()>();
        assert!(inbox.send_control(EngineJob::Barrier(barrier_tx)));
        let seen = signal.generation();
        assert!(matches!(inbox.recv(&stop), Some(EngineJob::Barrier(_))));
        assert_eq!(
            signal.generation(),
            seen,
            "control dequeue frees no data slot"
        );
        inbox.clear_backpressure(token);
    }

    #[test]
    fn inbox_depth_one_admits_a_paired_publication() {
        let inbox = Inbox::new(1);
        let result = |cmd_id, wid| EngineJob::AxResult {
            pid: 9,
            generation: 1,
            cmd_id,
            wid,
            lane: Some(false),
            completion: crate::runtime_types::AxCompletion::Applied {
                elapsed_ms: 1,
                readback_xywh: None,
            },
            attempt_ms: Some(1),
        };
        let observation = |seq| EngineJob::Observation {
            pid: 9,
            generation: 1,
            seq,
            windows: Vec::new(),
            focused_wid: None,
        };
        // The depth-one floor is one paired publication: the single free
        // slot still carries the newest result plus the fresh read, while
        // the older result stays with the caller for bounded retention.
        let mut preceding = vec![result(1, 1), result(2, 2)];
        assert!(inbox.try_send_observation(observation(1), &mut preceding));
        assert_eq!(preceding.len(), 1);
        assert!(matches!(
            &preceding[0],
            EngineJob::AxResult { cmd_id: 1, .. }
        ));
        // The lane stays occupied until the whole pair drains, so no
        // unrelated admission can land between the result and the read.
        assert!(!inbox.try_send_data(observation(2)));
        let stop = AtomicBool::new(false);
        assert!(matches!(
            inbox.recv(&stop),
            Some(EngineJob::AxResult { cmd_id: 2, .. })
        ));
        assert!(!inbox.try_send_data(observation(2)));
        assert!(matches!(
            inbox.recv(&stop),
            Some(EngineJob::Observation { seq: 1, .. })
        ));
        assert!(inbox.try_send_data(observation(2)));
        assert_eq!(inbox.close_and_drain(), (0, 1));
    }

    #[test]
    fn inbox_pair_admission_selects_newest_windows_before_the_bound() {
        let result = |cmd_id, wid, lane| EngineJob::AxResult {
            pid: 9,
            generation: 1,
            cmd_id,
            wid,
            lane,
            completion: crate::runtime_types::AxCompletion::Applied {
                elapsed_ms: 1,
                readback_xywh: None,
            },
            attempt_ms: Some(1),
        };
        let refusal = |cmd_id| EngineJob::AxResult {
            pid: 9,
            generation: 1,
            cmd_id,
            wid: 0,
            lane: None,
            completion: crate::runtime_types::AxCompletion::FencedNoCall {
                reason: "withdrawn".to_owned(),
            },
            attempt_ms: None,
        };
        let observation = |seq| EngineJob::Observation {
            pid: 9,
            generation: 1,
            seq,
            windows: Vec::new(),
            focused_wid: None,
        };
        let stop = AtomicBool::new(false);

        // A free lane reserves one slot for the read; within the rest the
        // newest row per window and lane wins. A controlled layout on the
        // same window as an explicit placement is a distinct core lane, so
        // both remain eligible, while a tokenless uncorrelated row is
        // ancillary and can never displace them even when it is newer.
        let inbox = Inbox::new(4);
        let mut preceding = vec![
            result(1, 7, Some(false)), // superseded by the newer layout row 3
            result(2, 8, Some(false)),
            result(3, 7, Some(false)),
            result(4, 7, Some(true)),
            result(5, 9, None),
        ];
        assert!(inbox.try_send_observation(observation(1), &mut preceding));
        assert_eq!(preceding.len(), 2);
        assert!(matches!(
            &preceding[0],
            EngineJob::AxResult { cmd_id: 1, .. }
        ));
        assert!(matches!(
            &preceding[1],
            EngineJob::AxResult {
                cmd_id: 5,
                lane: None,
                ..
            }
        ));
        // Budget 3 (four free slots minus the read) admits the three
        // distinct correlated candidates in arrival order: B, A-new,
        // placement.
        for id in [2, 3, 4] {
            assert!(matches!(
                inbox.recv(&stop),
                Some(EngineJob::AxResult { cmd_id, .. }) if cmd_id == id
            ));
        }
        assert!(matches!(
            inbox.recv(&stop),
            Some(EngineJob::Observation { seq: 1, .. })
        ));
        assert_eq!(inbox.close_and_drain(), (0, 0));

        // No overflow: the whole batch is admitted as-is and the core's own
        // latest-wins staging settles the duplicate window row.
        let inbox = Inbox::new(3);
        let mut preceding = vec![result(10, 7, Some(false)), result(11, 7, Some(false))];
        assert!(inbox.try_send_observation(observation(2), &mut preceding));
        assert!(preceding.is_empty(), "a fitting batch is admitted intact");
        for id in [10, 11] {
            assert!(matches!(
                inbox.recv(&stop),
                Some(EngineJob::AxResult { cmd_id, .. }) if cmd_id == id
            ));
        }
        assert!(matches!(
            inbox.recv(&stop),
            Some(EngineJob::Observation { seq: 2, .. })
        ));
        assert_eq!(inbox.close_and_drain(), (0, 0));

        // At the depth-one floor the single slot still admits one result:
        // a newer refusal never evicts the real attempt, and the refusal is
        // returned instead.
        let inbox = Inbox::new(1);
        let mut preceding = vec![result(5, 11, Some(false)), refusal(6)];
        assert!(inbox.try_send_observation(observation(3), &mut preceding));
        assert_eq!(preceding.len(), 1);
        assert!(matches!(
            &preceding[0],
            EngineJob::AxResult { cmd_id: 6, .. }
        ));
        assert!(matches!(
            inbox.recv(&stop),
            Some(EngineJob::AxResult { cmd_id: 5, .. })
        ));
        assert!(matches!(
            inbox.recv(&stop),
            Some(EngineJob::Observation { seq: 3, .. })
        ));
        assert_eq!(inbox.close_and_drain(), (0, 0));

        // With a larger budget the newest real wins a slot first; only the
        // newest refusal fills the leftover slot, the older one is returned.
        let inbox = Inbox::new(3);
        let mut preceding = vec![refusal(7), result(8, 12, Some(false)), refusal(9)];
        assert!(inbox.try_send_observation(observation(4), &mut preceding));
        assert_eq!(preceding.len(), 1);
        assert!(matches!(
            &preceding[0],
            EngineJob::AxResult { cmd_id: 7, .. }
        ));
        assert!(matches!(
            inbox.recv(&stop),
            Some(EngineJob::AxResult { cmd_id: 8, .. })
        ));
        assert!(matches!(
            inbox.recv(&stop),
            Some(EngineJob::AxResult { cmd_id: 9, .. })
        ));
        assert!(matches!(
            inbox.recv(&stop),
            Some(EngineJob::Observation { seq: 4, .. })
        ));
        assert_eq!(inbox.close_and_drain(), (0, 0));
    }

    fn frame_cmd_at(window: &str, operation: Option<&str>, id: u64) -> FrameCommand {
        FrameCommand {
            pid: 7,
            generation: 1,
            cmd_id: id,
            window: window.to_owned(),
            wid: 1,
            x: 0,
            y: 0,
            w: 10,
            h: 10,
            topology_revision: 0,
            domain: None,
            controlled: operation.is_none(),
            operation: operation.map(str::to_owned),
        }
    }

    #[test]
    fn frame_slot_is_latest_wins() {
        let slot = Arc::new(FrameSlot::new());
        let stop = AtomicBool::new(false);
        let cmd = |id| frame_cmd_at("7_1", None, id);
        let none = BTreeMap::new();
        assert_eq!(
            slot.set_latest(7, vec![cmd(1)], &none, 1)
                .map(|update| update.coalesced),
            Some(0)
        );
        // A whole newer desired set overwrites the pending one; the
        // overwritten command count is reported for diagnostics. An empty
        // set supersedes too (window removal converges to empty).
        let update = slot
            .set_latest(7, vec![cmd(2), cmd(3)], &none, 1)
            .expect("accepted");
        assert_eq!(update.coalesced, 1);
        assert!(update.withdrawn.is_empty());
        let (rev, taken) = slot.take_versioned(&stop).expect("pending set");
        assert_eq!(
            taken.iter().map(|c| c.cmd_id).collect::<Vec<_>>(),
            vec![2, 3]
        );
        assert_eq!(slot.current_rev(), rev);
        assert_eq!(
            slot.set_latest(7, Vec::new(), &none, 1)
                .map(|update| update.coalesced),
            Some(0)
        );
        let (rev2, emptied) = slot.take_versioned(&stop).expect("empty set");
        assert!(emptied.is_empty());
        assert!(rev2 > rev);
        slot.stop();
        assert!(slot.set_latest(7, vec![cmd(4)], &none, 1).is_none());
        assert_eq!(slot.take_versioned(&stop), None);
    }

    #[test]
    fn frame_slot_keeps_only_authorized_one_shots() {
        // An explicit placement token is spent at handoff before the command
        // reaches this slot, so the command it authorized survives later
        // accepted replies exactly while the reply still publishes that exact
        // `(window, token)` eligible. Anything else (absent, held,
        // withdrawn, replaced, old generation, or a newer row for the same
        // window) cancels the never-started command, and the caller releases
        // its spend so a later eligible republish still gets its first
        // attempt.
        let slot = Arc::new(FrameSlot::new());
        let stop = AtomicBool::new(false);
        let placed = frame_cmd_at("7_1", Some("op-2"), 1);
        let mut authorized = BTreeMap::new();
        authorized.insert("7_1".to_owned(), "op-2".to_owned());
        // Another app's authorizations never land in this slot.
        authorized.insert("9_1".to_owned(), "op-9".to_owned());
        let update = slot
            .set_latest(7, vec![placed.clone()], &authorized, 1)
            .expect("accepted");
        assert_eq!(update.coalesced, 0);
        assert!(update.withdrawn.is_empty());
        assert!(slot.op_authorized("7_1", "op-2"));
        assert!(!slot.op_authorized("7_1", "op-3"));
        assert!(
            !slot.op_authorized("9_1", "op-9"),
            "another app's placement is not this slot's authority"
        );
        // A reply that still publishes the placement keeps the owed attempt:
        // the ordinary rows of this set supersede as usual, the one-shot does
        // not.
        let only_subject = |authorized: &mut BTreeMap<String, String>| {
            authorized.clear();
            authorized.insert("7_1".to_owned(), "op-2".to_owned());
        };
        only_subject(&mut authorized);
        let update = slot
            .set_latest(7, Vec::new(), &authorized, 1)
            .expect("accepted");
        assert!(update.withdrawn.is_empty());
        let (rev, taken) = slot.take_versioned(&stop).expect("pending set");
        assert_eq!(taken, vec![placed.clone()]);
        assert_eq!(slot.current_rev(), rev);
        // Absent from the accepted reply is a cancellation, not a wait.
        assert_eq!(
            slot.set_latest(7, vec![placed.clone()], &authorized, 1)
                .map(|update| update.withdrawn.len()),
            Some(0)
        );
        let update = slot
            .set_latest(7, Vec::new(), &BTreeMap::new(), 1)
            .expect("accepted");
        assert_eq!(update.withdrawn, vec![placed.clone()]);
        // A replaced token cancels the old one.
        let mut replaced = BTreeMap::new();
        replaced.insert("7_1".to_owned(), "op-3".to_owned());
        assert_eq!(
            slot.set_latest(7, vec![placed.clone()], &replaced, 1)
                .map(|update| update.withdrawn.len()),
            Some(0)
        );
        let update = slot
            .set_latest(7, Vec::new(), &replaced, 1)
            .expect("accepted");
        assert_eq!(update.withdrawn, vec![placed.clone()]);
        // A newer row for the SAME window supersedes the owed one-shot even
        // while its token is still published: core retargeted that window.
        assert_eq!(
            slot.set_latest(7, vec![placed.clone()], &authorized, 1)
                .map(|update| update.withdrawn.len()),
            Some(0)
        );
        let newer = frame_cmd_at("7_1", Some("op-3"), 4);
        let update = slot
            .set_latest(7, vec![newer.clone()], &replaced, 1)
            .expect("accepted");
        assert_eq!(update.withdrawn, vec![placed.clone()]);
        let (_, retargeted) = slot.take_versioned(&stop).expect("pending set");
        assert_eq!(retargeted, vec![newer]);
        // An old generation's placement is cancelled too: its lifetime is
        // gone, so the token must stay re-spendable for a fresh lifetime.
        let mut stale = frame_cmd_at("7_1", Some("op-2"), 5);
        stale.generation = 0;
        assert_eq!(
            slot.set_latest(7, vec![stale.clone()], &authorized, 1)
                .map(|update| update.withdrawn.len()),
            Some(0)
        );
        let update = slot
            .set_latest(7, Vec::new(), &authorized, 1)
            .expect("accepted");
        assert_eq!(update.withdrawn, vec![stale]);
        // Stopping still invalidates queued work, owed one-shot included.
        assert_eq!(
            slot.set_latest(7, vec![placed], &authorized, 1)
                .map(|update| update.withdrawn.len()),
            Some(0)
        );
        slot.stop();
        assert!(
            slot.set_latest(7, Vec::new(), &authorized, 1).is_none(),
            "a stopped slot never takes a handoff"
        );
        assert_eq!(slot.take_versioned(&stop), None);
    }

    fn focus_cmd(pid: u32, generation: u64, revision: u64) -> FocusCommand {
        FocusCommand {
            pid,
            generation,
            request_id: 1,
            wid: 7,
            window: format!("{pid}_7"),
            revision,
            route: crate::focus_route::FocusRoute::Slps,
            expect_prior: None,
            close: None,
        }
    }

    #[test]
    fn focus_slot_is_latest_wins_and_dies_with_lifetime() {
        let slot = Arc::new(FocusSlot::new());
        // Newer desired focus supersedes: only the latest dispatches, so a
        // refocus never fights the plan.
        assert!(slot.set_latest(focus_cmd(9, 1, 3)).is_some());
        assert!(slot.set_latest(focus_cmd(9, 1, 4)).is_some());
        let taken = slot.take().expect("pending focus");
        assert_eq!(taken.revision, 4);
        assert!(slot.take().is_none(), "take drains");
        // Stop invalidates: queued focus never outlives its lifetime.
        assert!(slot.set_latest(focus_cmd(9, 1, 5)).is_some());
        slot.stop();
        assert!(slot.set_latest(focus_cmd(9, 1, 6)).is_none());
        assert!(slot.take().is_none());
    }

    use crate::runtime_types::{ClaimedSelect, InputSemanticAction};

    fn tap_claim() -> ClaimedSelect {
        ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 })
    }

    fn bound_claim() -> ClaimedSelect {
        ClaimedSelect::indicator(InputSemanticAction::WorkspaceSelect { index: 2 }, 3, 7, 9)
    }

    #[test]
    fn select_admission_gates_unarmed_and_topology() {
        // Sends and outputs refuse on the select lane even with a bound
        // click payload - a forged binding never widens the lane. The
        // armed previous-toggle admits binding-free, and the armed
        // trailing select-0 admits (its binding still fences fresh at the
        // drain).
        {
            let action = InputSemanticAction::WorkspaceSend {
                index: 1,
                follow: true,
            };
            let claim = ClaimedSelect::indicator(action, 3, 7, 9);
            let err = admit_select_claim(true, claim).expect_err("unarmed refuses");
            assert_eq!(err, "refused-select-unarmed");
        }
        assert_eq!(
            admit_select_claim(
                true,
                ClaimedSelect::indicator(
                    InputSemanticAction::WorkspaceSelect { index: 0 },
                    3,
                    7,
                    9
                ),
            )
            .map(|c| c.action),
            Ok(InputSemanticAction::WorkspaceSelect { index: 0 }),
            "armed trailing select-0 admits (drain fences the binding)"
        );
        assert_eq!(
            admit_select_claim(
                true,
                ClaimedSelect::tap(InputSemanticAction::WorkspacePrevious),
            )
            .map(|c| c.action),
            Ok(InputSemanticAction::WorkspacePrevious),
        );
        // No published native context refuses before any claim is stored.
        let err = admit_select_claim(false, tap_claim()).expect_err("no-topology refuses");
        assert_eq!(err, "refused-select-no-topology");
        // No busy or already-pending refusal: admission carries no busy
        // gate. Queued FIFO serialization behind an in-progress drain is
        // covered by the engine-lane tests below; the drain (not
        // admission) orders actuation.
        // Open lane admits both lanes verbatim - the indicator binding
        // rides through untouched for the drain to fence.
        assert_eq!(admit_select_claim(true, tap_claim()), Ok(tap_claim()));
        assert_eq!(admit_select_claim(true, bound_claim()), Ok(bound_claim()));
    }

    #[test]
    fn trailing_select_admission_armed_in_production() {
        use crate::runtime_types::InputSemanticAction;
        let trailing = ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 0 });
        // Production (gate `true`): trailing admits with topology and lane
        // open.
        assert_eq!(
            admit_select_claim(true, trailing.clone()),
            Ok(trailing.clone())
        );
        // Capability-disabled pin through the same production function
        // refuses; topology still fences when armed. There is no busy
        // gate: every armed command admits and queues FIFO.
        assert_eq!(
            admit_select_claim_with(true, trailing.clone(), false),
            Err("refused-select-unarmed")
        );
        assert_eq!(
            admit_select_claim_with(true, trailing.clone(), true),
            Ok(trailing.clone())
        );
        assert_eq!(
            admit_select_claim_with(false, trailing.clone(), true),
            Err("refused-select-no-topology")
        );
        assert_eq!(
            admit_select_claim_with(true, trailing.clone(), true),
            Ok(trailing.clone()),
            "no busy refusal: armed admits regardless of drain state"
        );
    }

    #[test]
    fn stay_pin_maps_resident_empty_and_unknown() {
        use tiler_core::directional::WindowId;
        use tiler_core::world_engine::StaySourceFocus;
        let stay = || {
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSend {
                index: 2,
                follow: false,
            })
        };
        // Resident pins the window with the empty flag clear.
        let pinned = pin_stay_claim(
            stay(),
            StaySourceFocus::Resident(WindowId("4242_9".to_owned())),
        )
        .expect("resident pins");
        assert_eq!(pinned.send_source_focus.as_deref(), Some("4242_9"));
        assert!(!pinned.send_source_focus_empty);
        // Proven-empty binds the None fallback.
        let empty = pin_stay_claim(stay(), StaySourceFocus::Empty).expect("empty binds");
        assert_eq!(empty.send_source_focus, None);
        assert!(empty.send_source_focus_empty);
        // Unknown refuses and pins nothing.
        let err = pin_stay_claim(stay(), StaySourceFocus::Unknown).expect_err("unknown refuses");
        assert_eq!(err, "refused-send-unknown-source-focus");
    }
}

#[cfg(test)]
mod trailing_join_tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use tiler_core::directional::{OutputId, WorkspaceId};
    use tiler_core::geometry::Rect;
    use tiler_core::session::DomainKey;
    use tiler_core::size_hints::WindowSizeHints;
    use tiler_core::world_engine::WorldOutcome;
    use tiler_core::world_report::FrameSetter;

    use crate::focus_route::FocusRoute;
    use crate::runtime::{Shared, lock_shared};
    use crate::runtime_core::{RetainedApp, RetainedCore, RosterEntry};
    use crate::runtime_types::{
        ClaimedSelect, InputSemanticAction, NativeContext, NativeDomain, ObservedWindow,
    };
    use crate::topology::workspace_key;
    use crate::workspace_select::{SelectionBackend, SelectionSnapshot};
    use crate::world_runtime::{WorldSession, build_dispatch_report};
    use crate::world_sequencer::ObservationClock;

    /// Immutable request tuple plus sampled stamps that dedup one capture.
    type ArrivalCaptureAttemptKey = (String, u64, String, String, u64, u64, u64, u64);

    const UUID_1: &str = "A1B2C3D4-E5F6-47A8-B9C0-D1E2F3A4B5C6";
    const UUID_2: &str = "B2C3D4E5-F6A7-48B9-C0D1-E2F3A4B5C6D7";

    fn output() -> OutputId {
        OutputId(crate::topology::output_key(1))
    }

    fn domain(space: u64, current: bool) -> NativeDomain {
        NativeDomain {
            cg_id: 1,
            uuid: Some(UUID_1.to_owned()),
            output: output(),
            workspace: WorkspaceId(crate::topology::workspace_key(space)),
            space,
            current,
            readable: true,
            bounds: Rect {
                x: 0,
                y: 0,
                w: 1440,
                h: 900,
            },
            visible: Rect {
                x: 0,
                y: 25,
                w: 1440,
                h: 875,
            },
        }
    }

    fn ctx() -> Arc<NativeContext> {
        Arc::new(NativeContext {
            revision: 9,
            domains: vec![domain(1, true), domain(277, false)],
            skipped: Vec::new(),
            detached_spaces: std::collections::BTreeMap::new(),
        })
    }

    /// Cached topology shape for the send admission tests: one display row,
    /// or two rows on two displays. The pinned revision matches the test
    /// native context so the cache is fresh; nothing here reads native
    /// state.
    fn display_snapshot(two_displays: bool, revision: u64) -> crate::topology::TopologySnapshot {
        use crate::ffi::{DisplayRect, NsDisplay, SlsDisplayRow};
        let screen = |cg_id: u32, uuid: &str, x: f64| NsDisplay {
            cg_id,
            uuid: Some(uuid.to_owned()),
            frame: DisplayRect {
                x,
                y: 0.0,
                w: 1440.0,
                h: 900.0,
            },
            visible: DisplayRect {
                x,
                y: 25.0,
                w: 1440.0,
                h: 875.0,
            },
            scale: 2.0,
        };
        let row = |uuid: &str, spaces: &[u64], current: u64| SlsDisplayRow {
            identifier: Some(uuid.to_owned()),
            spaces: spaces.to_vec(),
            current: Some(current),
        };
        let mut snapshot = if two_displays {
            crate::topology::build_snapshot(
                &[screen(1, UUID_1, 0.0), screen(2, UUID_2, 1440.0)],
                &[row(UUID_1, &[1], 1), row(UUID_2, &[277], 277)],
                Some(true),
            )
        } else {
            crate::topology::build_snapshot(
                &[screen(1, UUID_1, 0.0)],
                &[row(UUID_1, &[1, 277], 1)],
                Some(true),
            )
        };
        snapshot.revision = revision;
        snapshot
    }

    fn test_shared(ctx: Arc<NativeContext>) -> Arc<Mutex<Shared>> {
        Arc::new(Mutex::new(Shared {
            config: crate::runtime_types::RuntimeConfig::default(),
            handles_live: 0,
            generation_counter: 0,
            log_counter: 0,
            start: Instant::now(),
            apps: BTreeMap::new(),
            clock: Arc::new(ObservationClock::new()),
            cursor_ack_seq: 0,
            midflight_hook: Mutex::new(None),
            post_accept_hook: Mutex::new(None),
            topology: None,
            display_inputs: None,
            select_wake: None,
            main_wake: None,
            topology_revision: ctx.revision,
            native_context: Some(Arc::clone(&ctx)),
            native_publication: None,
            creation_receipt_pending: false,
            native_cell: crate::runtime_shared::NativeContextCell::new(),
            select_pending: VecDeque::new(),
            select_busy: false,
            select_claim_pending: false,
            select_actuator: Default::default(),
            selection_focus_pending: None,
            discarded_focus_feedback: None,
            engine_inbox: None,
            arrival_captures: std::collections::BTreeMap::new(),
            selection_focus_floor_seq: 0,
            close_focus_current: None,
            focus_evidence: None,
            zombies: Vec::new(),
            engine_handle: None,
            input_handle: None,
            logger_handle: None,
            input_thread: None,
            terminal: None,
            admission_closed: false,
            stop_engine: Arc::new(AtomicBool::new(false)),
            stop_input: Arc::new(AtomicBool::new(false)),
            log_tx: None,
            diagnostics: crate::runtime_types::RuntimeDiagnostics::default(),
            log: std::collections::VecDeque::new(),
            last_desired: Vec::new(),
            test_wake: None,
            test_seq: 0,
            last_geometry_key: None,
            last_presentation: crate::runtime::empty_world_presentation_v4(),
            last_pager_bindings: Vec::new(),
            last_workspace_desires: Vec::new(),
            last_detached_currents: Vec::new(),
            last_reply_revision: 0,
            last_reply_observation_seq: 0,
            last_occupancy_capture: None,
            indicator_capture_seq: 0,
            last_native_creations: Vec::new(),
            last_core_generation: String::new(),
            indicator_revision: 0,
            presentation_style: crate::active_border::PresentationStylePx::default(),
            gesture_settlement: None,
            gesture_settlement_seq: 0,
        }))
    }

    #[test]
    fn engine_claim_store_sets_flag_then_signals_wake() {
        // Production engine publisher: `store_select_claim` appends the
        // claim in admission order, sets the sticky slot flag, then signals
        // the published main wake (flag-set then signal) — the exact
        // protocol the parked main thread relies on. Deterministic: no
        // threads, no timing; queue, flag, and generation state are the
        // assertions.
        let wake = crate::ffi::MainWakeSignal::detached();
        let shared = test_shared(ctx());
        lock_shared(&shared).main_wake = Some(wake.clone());
        let before = wake.generation();
        store_select_claim(
            &shared,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 }),
            None,
        );
        let guard = lock_shared(&shared);
        assert!(
            guard.select_claim_pending,
            "claim store sets the sticky flag"
        );
        assert_eq!(guard.select_pending.len(), 1, "claim store enqueues FIFO");
        assert_eq!(
            wake.generation(),
            before + 1,
            "claim store signals exactly once"
        );
        drop(guard);
        // A store racing publication (wake not yet published) still sets
        // the flag and enqueues: the main loop takes the flag before its
        // first park, so nothing is lost.
        let bare = test_shared(ctx());
        store_select_claim(
            &bare,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 3 }),
            None,
        );
        let guard = lock_shared(&bare);
        assert!(guard.select_claim_pending);
        assert_eq!(guard.select_pending.len(), 1);
    }

    #[test]
    fn close_focus_epoch_latest_only_cancels_taken_unstarted() {
        // The dispatch half publishes the latest coherent close envelope;
        // the owning worker refuses a taken-but-unstarted command whose
        // bound id/revision/session no longer matches. A newer publication
        // — or a null one (explicit focus, user command) — cancels the old
        // epoch. The session legs fence handshake aliases reusing the same
        // id/revision.
        let shared = test_shared(ctx());
        assert!(
            !crate::runtime_shared::close_focus_is_current(
                &shared,
                "adapter-1",
                "gen-1",
                "close-focus-3",
                3
            ),
            "empty epoch matches nothing"
        );
        crate::runtime_shared::publish_close_focus_current(
            &shared,
            Some(crate::runtime_shared::CloseFocusEpoch {
                id: "close-focus-3".to_owned(),
                revision: 3,
                adapter_incarnation: "adapter-1".to_owned(),
                core_generation: "gen-1".to_owned(),
            }),
        );
        assert!(crate::runtime_shared::close_focus_is_current(
            &shared,
            "adapter-1",
            "gen-1",
            "close-focus-3",
            3
        ));
        // Same id but a newer issuing revision is a different epoch.
        assert!(
            !crate::runtime_shared::close_focus_is_current(
                &shared,
                "adapter-1",
                "gen-1",
                "close-focus-3",
                4
            ),
            "revision is part of the epoch, never id alone"
        );
        // Same id/revision on a foreign session never matches (handshake
        // alias: a new handshake reusing close-focus-3/3 must not satisfy
        // the old taken command).
        assert!(
            !crate::runtime_shared::close_focus_is_current(
                &shared,
                "adapter-2",
                "gen-1",
                "close-focus-3",
                3
            ),
            "incarnation is part of the epoch"
        );
        assert!(
            !crate::runtime_shared::close_focus_is_current(
                &shared,
                "adapter-1",
                "gen-2",
                "close-focus-3",
                3
            ),
            "generation is part of the epoch"
        );
        // A newer publication supersedes the old taken-but-unstarted one.
        crate::runtime_shared::publish_close_focus_current(
            &shared,
            Some(crate::runtime_shared::CloseFocusEpoch {
                id: "close-focus-4".to_owned(),
                revision: 4,
                adapter_incarnation: "adapter-1".to_owned(),
                core_generation: "gen-1".to_owned(),
            }),
        );
        assert!(
            !crate::runtime_shared::close_focus_is_current(
                &shared,
                "adapter-1",
                "gen-1",
                "close-focus-3",
                3
            ),
            "newer envelope cancels the old command"
        );
        assert!(crate::runtime_shared::close_focus_is_current(
            &shared,
            "adapter-1",
            "gen-1",
            "close-focus-4",
            4
        ));
        // A null publication cancels everything taken-but-unstarted.
        crate::runtime_shared::publish_close_focus_current(&shared, None);
        assert!(
            !crate::runtime_shared::close_focus_is_current(
                &shared,
                "adapter-1",
                "gen-1",
                "close-focus-4",
                4
            ),
            "null cancels the current epoch"
        );
    }

    fn session() -> WorldSession {
        WorldSession::new(
            true,
            FocusRoute::Slps,
            Arc::new(ObservationClock::new()),
            &[],
        )
    }

    /// Capability-false session through the genuine handshake: the core
    /// binds `detached_fullscreen_view` off, so withheld-view lanes keep
    /// their explicit assertions without touching the production constant.
    fn capability_false_session() -> WorldSession {
        WorldSession::new_with_tokens_and_detached_view(
            Some((
                "macos-capability-false".to_owned(),
                "phase-1-capability-false".to_owned(),
            )),
            true,
            FocusRoute::Slps,
            Arc::new(ObservationClock::new()),
            &[],
            false,
        )
    }

    /// Session with the core focus-follows setting enabled, for tests whose
    /// subject is the cursor sample lane.
    fn focus_follows_session() -> WorldSession {
        WorldSession::new(
            true,
            FocusRoute::Slps,
            Arc::new(ObservationClock::new()),
            &[(
                "focusFollowsCursor".to_owned(),
                tiler_core::connection::RawSettingValue::Bool(true),
            )],
        )
    }

    fn close_app(shared: &Arc<Mutex<Shared>>, pid: u32, generation: u64) {
        use crate::runtime_shared::AppRecord;
        lock_shared(shared).apps.insert(
            pid,
            AppRecord {
                generation,
                terminated: false,
                rejected_seq: None,
                stop: Arc::new(AtomicBool::new(false)),
                frames: Arc::new(FrameSlot::new()),
                focus: Arc::new(FocusSlot::new()),
                membership: Arc::new(crate::detached_membership::MembershipProbeSlot::new()),
                ready: Arc::new(Mutex::new(Some(Ok(())))),
                worker: None,
                worker_name: "test-close".to_owned(),
            },
        );
    }

    fn prime_close_current(
        session: &WorldSession,
        shared: &Arc<Mutex<Shared>>,
        id: &str,
        rev: u64,
        wid: u32,
    ) {
        use tiler_core::directional::WindowId;
        let incarnation = session.incarnation().to_owned();
        let generation = session.sequencer().bound_generation();
        session.sequencer().observe_close_envelope(
            Some(&tiler_core::world_report::FocusRequest {
                id: id.to_owned(),
                target: tiler_core::world_report::FocusTarget::Window(WindowId(format!(
                    "4242_{wid}"
                ))),
                issued_revision: rev,
                cause: tiler_core::world_report::FocusRequestCause::PositiveClose,
                output: tiler_core::directional::OutputId("macos-display-1".to_owned()),
                workspace: "ws-a".to_owned(),
                cmd_seq: None,
                after_shown: None,
            }),
            &incarnation,
            &generation,
        );
        assert!(
            session.sequencer().is_current_close_request(
                id,
                &WindowId(format!("4242_{wid}")),
                rev,
                &incarnation,
                &generation,
            ),
            "primed request must read current"
        );
        crate::runtime_shared::publish_close_focus_current(
            shared,
            Some(crate::runtime_shared::CloseFocusEpoch {
                id: id.to_owned(),
                revision: rev,
                adapter_incarnation: incarnation,
                core_generation: generation,
            }),
        );
    }

    fn close_result(
        session: &WorldSession,
        pid: u32,
        generation: u64,
        id: &str,
        rev: u64,
        wid: u32,
    ) -> EngineJob {
        EngineJob::CloseFocusResult {
            pid,
            generation,
            cmd_id: 5,
            close_id: id.to_owned(),
            target: tiler_core::directional::WindowId(format!("4242_{wid}")),
            issued_rev: rev,
            adapter_incarnation: session.incarnation().to_owned(),
            core_generation: session.sequencer().bound_generation(),
            disposition: tiler_core::world_report::FocusDisposition::NotCalled {
                reason: tiler_core::world_report::FocusNoCallReason::IdentityStale,
            },
            pre: None,
            post: None,
            foreground_proven: false,
            arrival: Vec::new(),
            attempt_ms: 0,
        }
    }

    #[test]
    fn close_result_invalid_lifetime_stages_nothing() {
        // Dead lifetimes stage nothing, even for the current request:
        // generation drift first, then termination. The live lifetime
        // for the same request still stages under its original stamp.
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), RetainedCore::default());
        close_app(&shared, 4242, 1);
        prime_close_current(&session, &shared, "close-focus-7", 7, 9);
        let stale_before = lock_shared(&shared).diagnostics.stale_dropped;
        process_job(
            close_result(&session, 4242, 2, "close-focus-7", 7, 9),
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert!(
            session.peek_close_feedback().is_none(),
            "drifted lifetime stages nothing"
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.stale_dropped,
            stale_before + 1
        );
        lock_shared(&shared)
            .apps
            .get_mut(&4242)
            .expect("app")
            .terminated = true;
        process_job(
            close_result(&session, 4242, 1, "close-focus-7", 7, 9),
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert!(
            session.peek_close_feedback().is_none(),
            "terminated lifetime stages nothing"
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.stale_dropped,
            stale_before + 2
        );
        lock_shared(&shared)
            .apps
            .get_mut(&4242)
            .expect("app")
            .terminated = false;
        process_job(
            close_result(&session, 4242, 1, "close-focus-7", 7, 9),
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        let staged = session.peek_close_feedback().expect("live stages");
        assert_eq!(staged.id, "close-focus-7");
        assert_eq!(staged.revision, 7);
    }

    #[test]
    fn close_result_stale_identity_never_supersedes_fresh() {
        // Old result before fresh row: stale identity rejects and the
        // fresh row still stages under its original stamp. A session
        // alias and a superseded predecessor both reject; the first
        // staged row wins and keeps its stamp.
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), RetainedCore::default());
        close_app(&shared, 4242, 1);
        prime_close_current(&session, &shared, "close-focus-7", 7, 9);
        let stale_before = lock_shared(&shared).diagnostics.stale_dropped;
        // Old result arrives first: rejected, nothing staged, so the
        // fresh row is not suppressed.
        process_job(
            close_result(&session, 4242, 1, "close-focus-6", 6, 9),
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert!(
            session.peek_close_feedback().is_none(),
            "old result stages nothing"
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.stale_dropped,
            stale_before + 1
        );
        // Fresh result stages under its original stamp.
        process_job(
            close_result(&session, 4242, 1, "close-focus-7", 7, 9),
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        let staged = session.peek_close_feedback().expect("fresh stages");
        assert_eq!(staged.id, "close-focus-7");
        assert_eq!(staged.revision, 7);
        // Same id/revision on an aliased session: rejected, original kept.
        let mut alias = close_result(&session, 4242, 1, "close-focus-7", 7, 9);
        if let EngineJob::CloseFocusResult {
            ref mut core_generation,
            ..
        } = alias
        {
            *core_generation = "gen-alias".to_owned();
        }
        process_job(
            alias,
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert_eq!(
            session.peek_close_feedback().expect("original kept").id,
            "close-focus-7"
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.stale_dropped,
            stale_before + 2
        );
        // Same-lifetime new request supersedes: the predecessor result
        // rejects, and the first staged row keeps its original stamp even
        // when the current request's own result correlates.
        prime_close_current(&session, &shared, "close-focus-8", 8, 9);
        process_job(
            close_result(&session, 4242, 1, "close-focus-7", 7, 9),
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert_eq!(
            session.peek_close_feedback().expect("original kept").id,
            "close-focus-7"
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.stale_dropped,
            stale_before + 3
        );
        let stale_before_current = lock_shared(&shared).diagnostics.stale_dropped;
        process_job(
            close_result(&session, 4242, 1, "close-focus-8", 8, 9),
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert_eq!(
            session.peek_close_feedback().expect("first wins").id,
            "close-focus-7",
            "original stamp preserved, never re-stamped"
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.stale_dropped,
            stale_before_current,
            "current request correlates: first-wins drops it, not the stale fence"
        );
    }

    #[test]
    fn directional_focus_bare_explicit_dispatches_one_native_call() {
        // Responsiveness-rerun repro: a bare explicit directional focus
        // accepted by the core must bind exactly one native focus call
        // between the two tiled windows. The real `process_job`
        // InputAction path (real codec plus real core) drives the bind;
        // the mocked backend drives the owner leg; the typed result
        // stages the Accepted feedback. A bind-time no-call stages its
        // reason here instead of the capture's reason-less row.
        let ctx = ctx();
        let mut seed = retained_send_subject();
        seed.observed_focus_known = true;
        let mut neighbor = observed(8);
        neighbor.x = 700;
        let subject = seed.apps.get_mut(&4242).expect("subject app retained");
        subject.windows.push(neighbor);
        subject.roster.insert(8, roster_entry(neighbor, vec![1]));
        seed.window_domains.insert(
            crate::runtime::window_id(4242, 8),
            DomainKey {
                output: output(),
                workspace: WorkspaceId(crate::topology::workspace_key(1)),
            },
        );
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), seed);
        lock_shared(&shared).config.topology_mode = crate::runtime_types::TopologyMode::Native;
        close_app(&shared, 4242, 7);
        lock_shared(&shared).focus_evidence = Some(crate::runtime_types::FocusEvidence {
            frontmost_pid: Some(4242),
            frontmost_bundle: None,
            ax_focus: None,
        });
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        assert_fixture_admitted(&session, &retained);
        assert!(
            lock_shared(&shared).native_context.is_some(),
            "native scope present: logical ids must resolve to native"
        );
        process_job(
            EngineJob::InputAction {
                action: InputSemanticAction::FocusStep {
                    direction: crate::runtime_types::InputDirection::Left,
                },
                trace_id: 0,
                intake_us: 0,
                enqueue_us: 0,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        // The core names logical workspaces while the native scope is
        // native-keyed: the applied reply must carry both vocabularies.
        let req = session
            .sequencer()
            .last_reply()
            .and_then(|reply| reply.focus_request.clone())
            .expect("accepted focus mints a request");
        assert_eq!(
            req.target.window_id().expect("window focus target").0,
            "4242_8",
            "Left steps onto the neighbor"
        );
        assert_ne!(
            req.workspace,
            crate::topology::workspace_key(1),
            "request names the logical workspace, never the native key"
        );
        if let Some(staged) = session.peek_close_feedback() {
            panic!(
                "bind-time no-call staged disposition={:?} target={}",
                staged.disposition,
                staged.target.as_ref().map_or("<none>", |w| w.0.as_str())
            );
        }
        assert_eq!(
            crate::runtime_shared::lock_focus(&focus_queue).len(),
            1,
            "accepted focus queues exactly one row"
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.focus_dispatched,
            1,
            "accepted focus dispatches once"
        );
        let cmd = lock_shared(&shared)
            .apps
            .get(&4242)
            .and_then(|app| app.focus.take())
            .expect("owner slot carries the release");
        assert_eq!(
            cmd.window, "4242_8",
            "release names the Left neighbor, distinct from focus 4242_7"
        );
        let close = cmd.close.clone().expect("unified close route");
        let revision = lock_shared(&shared).topology_revision;
        let mut fake = FakeFocusBackend {
            fresh: Some((4242, Some(7))),
            post: Some((4242, Some(8))),
            reads: 0,
            dispatches: 0,
            completion: crate::runtime_types::AxCompletion::Applied {
                elapsed_ms: 1,
                readback_xywh: None,
            },
        };
        let job = crate::runtime_worker::handle_close_focus_command(
            &mut fake, &cmd, &close, 4242, 7, revision, &shared,
        );
        assert_eq!(fake.dispatches, 1, "exactly one native focus call");
        process_job(
            job,
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        let staged = session.peek_close_feedback().expect("accepted stages");
        assert_eq!(
            staged.disposition,
            tiler_core::world_report::FocusDisposition::Called {
                setter: tiler_core::world_report::FrameSetter::Accepted,
                reason: tiler_core::world_report::VisibilityReason::Empty,
            }
        );
    }

    #[test]
    fn workspace_tiling_toggle_real_core_flips_and_restores() {
        // Real-core regression: two Ctrl+Y presses through the genuine
        // `process_job` InputAction route send the implicit active
        // toggle, flipping the retained mode of the workspace shown on
        // the core-active display (Floating, then Tiled). The
        // first (floating) leg authorizes no frame writes at all; the
        // re-enable leg republishes plan geometry.
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) = harness_with_session(
            focus_follows_session(),
            Arc::clone(&ctx),
            retained_send_subject(),
        );
        lock_shared(&shared).config.topology_mode = crate::runtime_types::TopologyMode::Native;
        lock_shared(&shared).focus_evidence = Some(crate::runtime_types::FocusEvidence {
            frontmost_pid: Some(4242),
            frontmost_bundle: None,
            ax_focus: None,
        });
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        assert_fixture_admitted(&session, &retained);
        // The bootstrap reply publishes the adapter's single native→logical
        // translation; the seeded native home must be bound there.
        let logical = {
            let guard = lock_shared(&shared);
            guard
                .last_pager_bindings
                .iter()
                .find(|row| row.output == output().0 && row.native.as_deref() == Some("space-1"))
                .expect("bootstrap binds the seeded native domain")
                .workspace
                .clone()
        };
        assert_ne!(logical, "space-1", "core names logical workspaces");
        // Seed the core-active display the way production reports do:
        // a cursor sample on display 1 settles core's active output
        // there before the implicit toggle resolves at execution.
        process_job(
            EngineJob::CursorSample {
                seq: 1,
                point: Some((10, 20)),
                owner: Some((4242, 7)),
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );

        let forwarded = lock_shared(&shared).diagnostics.input_forwarded;
        process_job(
            EngineJob::InputAction {
                action: InputSemanticAction::ToggleWorkspaceTiling,
                trace_id: 0,
                intake_us: 0,
                enqueue_us: 0,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.input_forwarded,
            forwarded + 1,
            "the resolved toggle dispatches through the core"
        );
        let mode = |session: &WorldSession| {
            session
                .sequencer()
                .last_reply()
                .and_then(|reply| {
                    reply
                        .workspaces
                        .iter()
                        .find(|row| row.output == output() && row.id == logical)
                        .map(|row| row.tiling_mode)
                })
                .expect("the applied reply carries the toggled workspace")
        };
        assert_eq!(
            mode(&session),
            tiler_core::world_report::TilingMode::Floating,
            "first toggle floats the current workspace"
        );
        assert!(
            lock_shared(&shared).last_desired.is_empty(),
            "floating authorizes no frame writes"
        );

        process_job(
            EngineJob::InputAction {
                action: InputSemanticAction::ToggleWorkspaceTiling,
                trace_id: 0,
                intake_us: 0,
                enqueue_us: 0,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.input_forwarded,
            forwarded + 2,
            "the second toggle dispatches through the core"
        );
        assert_eq!(
            mode(&session),
            tiler_core::world_report::TilingMode::Tiled,
            "second toggle re-enables the current workspace"
        );
        assert!(
            !lock_shared(&shared).last_desired.is_empty(),
            "re-enabling republishes plan geometry"
        );
    }

    #[test]
    fn workspace_tiling_shortcut_flips_active_display2_while_focus_on_display1() {
        // Actual fixture evidence for the settled shortcut semantics:
        // focus (frontmost evidence + retained subject) stays on
        // display 1's window, but a cursor sample on display 2 settles
        // core's active output there, so the implicit toggle flips
        // display 2's shown workspace and leaves display 1's untouched.
        let mut two = (*ctx()).clone();
        let mut second = domain(2, true);
        second.cg_id = 2;
        second.output = OutputId(crate::topology::output_key(2));
        second.uuid = Some(UUID_2.to_owned());
        second.bounds.x += second.bounds.w;
        second.visible.x += second.visible.w;
        let output2 = second.output.clone();
        two.domains.push(second);
        let ctx = Arc::new(two);
        let (mut session, mut retained, shared, inbox, focus_queue) = harness_with_session(
            focus_follows_session(),
            Arc::clone(&ctx),
            retained_send_subject(),
        );
        lock_shared(&shared).config.topology_mode = crate::runtime_types::TopologyMode::Native;
        lock_shared(&shared).focus_evidence = Some(crate::runtime_types::FocusEvidence {
            frontmost_pid: Some(4242),
            frontmost_bundle: None,
            ax_focus: None,
        });
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        assert_fixture_admitted(&session, &retained);
        let logical = |shared: &Arc<Mutex<Shared>>, out: &OutputId, native: &str| {
            lock_shared(shared)
                .last_pager_bindings
                .iter()
                .find(|row| row.output == out.0 && row.native.as_deref() == Some(native))
                .unwrap_or_else(|| panic!("bootstrap binds {native}"))
                .workspace
                .clone()
        };
        let logical1 = logical(&shared, &output(), "space-1");
        let logical2 = logical(&shared, &output2, "space-2");
        assert_eq!(
            retained.observed_focus.as_ref().map(|w| w.0.as_str()),
            Some("4242_7"),
            "focus starts on the display-1 window"
        );
        process_job(
            EngineJob::CursorSample {
                seq: 1,
                point: Some((1450, 20)),
                owner: None,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert_eq!(
            retained.observed_focus.as_ref().map(|w| w.0.as_str()),
            Some("4242_7"),
            "focus stays on display 1 while the cursor settles display 2 active"
        );
        process_job(
            EngineJob::InputAction {
                action: InputSemanticAction::ToggleWorkspaceTiling,
                trace_id: 0,
                intake_us: 0,
                enqueue_us: 0,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        let mode = |session: &WorldSession, out: &OutputId, id: &str| {
            session
                .sequencer()
                .last_reply()
                .and_then(|reply| {
                    reply
                        .workspaces
                        .iter()
                        .find(|row| row.output == *out && row.id == id)
                        .map(|row| row.tiling_mode)
                })
                .unwrap_or_else(|| panic!("reply carries {id}"))
        };
        assert_eq!(
            mode(&session, &output2, &logical2),
            tiler_core::world_report::TilingMode::Floating,
            "active display 2's shown workspace flips"
        );
        assert_eq!(
            mode(&session, &output(), &logical1),
            tiler_core::world_report::TilingMode::Tiled,
            "focused display 1's workspace is untouched"
        );
    }

    #[test]
    fn workspace_tiling_menu_toggle_real_core_flips_explicit_workspace() {
        // Menu route through the genuine engine lane: the indicator
        // action resolves adapter-side to the focused window's exact
        // homed workspace and core flips it - no cursor/active seeding
        // needed, unlike the shortcut's implicit active command.
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), retained_send_subject());
        lock_shared(&shared).config.topology_mode = crate::runtime_types::TopologyMode::Native;
        lock_shared(&shared).focus_evidence = Some(crate::runtime_types::FocusEvidence {
            frontmost_pid: Some(4242),
            frontmost_bundle: None,
            ax_focus: None,
        });
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        assert_fixture_admitted(&session, &retained);
        let logical = {
            let guard = lock_shared(&shared);
            guard
                .last_pager_bindings
                .iter()
                .find(|row| row.output == output().0 && row.native.as_deref() == Some("space-1"))
                .expect("bootstrap binds the seeded native domain")
                .workspace
                .clone()
        };
        let forwarded = lock_shared(&shared).diagnostics.input_forwarded;
        process_job(
            EngineJob::InputAction {
                action: InputSemanticAction::IndicatorToggleWorkspaceTiling,
                trace_id: 0,
                intake_us: 0,
                enqueue_us: 0,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.input_forwarded,
            forwarded + 1,
            "the explicit menu toggle dispatches through the core"
        );
        let reply = session
            .sequencer()
            .last_reply()
            .expect("applied reply retained");
        assert_eq!(
            reply
                .workspaces
                .iter()
                .find(|row| row.output == output() && row.id == logical)
                .map(|row| row.tiling_mode),
            Some(tiler_core::world_report::TilingMode::Floating),
            "explicit toggle floats the focused workspace"
        );
    }

    #[test]
    fn directional_focus_repeated_roundtrips_never_exhaust_outbox() {
        // Outbox-exhaustion repro (responsiveness rerun tile-a: 16
        // dispatched-native then no-call-outbox-full-superseded from
        // focus-40): 18 sequential directional explicit focus commands
        // alternating between the two tiled windows. Every round drives the
        // real `process_job` InputAction path (real codec plus real core),
        // the mocked backend actuates exactly once, the typed result stages
        // Accepted, and a genuine target observation settles the core. Each
        // terminal owner completion must retire its exact outbox row, so the
        // bounded queue never counts settled work and no round wedges.
        let ctx = ctx();
        let mut seed = retained_send_subject();
        seed.observed_focus_known = true;
        let mut neighbor = observed(8);
        neighbor.x = 700;
        let subject = seed.apps.get_mut(&4242).expect("subject app retained");
        subject.windows.push(neighbor);
        subject.roster.insert(8, roster_entry(neighbor, vec![1]));
        seed.window_domains.insert(
            crate::runtime::window_id(4242, 8),
            DomainKey {
                output: output(),
                workspace: WorkspaceId(crate::topology::workspace_key(1)),
            },
        );
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), seed);
        lock_shared(&shared).config.topology_mode = crate::runtime_types::TopologyMode::Native;
        close_app(&shared, 4242, 7);
        lock_shared(&shared).focus_evidence = Some(crate::runtime_types::FocusEvidence {
            frontmost_pid: Some(4242),
            frontmost_bundle: None,
            ax_focus: None,
        });
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        assert_fixture_admitted(&session, &retained);
        const ROUNDS: usize = 18;
        const CAPACITY: usize = 16;
        let mut queued_lens: Vec<usize> = Vec::with_capacity(ROUNDS);
        let mut refusals: Vec<bool> = Vec::with_capacity(ROUNDS);
        let mut settled_lens: Vec<usize> = Vec::with_capacity(ROUNDS);
        for round in 0..ROUNDS {
            let before = retained.observed_focus.clone().expect("focus observed");
            let target_wid = if before.0 == crate::runtime::window_id(4242, 7) {
                8u32
            } else {
                7u32
            };
            let target =
                tiler_core::directional::WindowId(crate::runtime::window_id(4242, target_wid));
            let direction = if round % 2 == 0 {
                crate::runtime_types::InputDirection::Left
            } else {
                crate::runtime_types::InputDirection::Right
            };
            process_job(
                EngineJob::InputAction {
                    action: InputSemanticAction::FocusStep { direction },
                    trace_id: 0,
                    intake_us: 0,
                    enqueue_us: 0,
                },
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                CAPACITY,
            );
            let req = session
                .sequencer()
                .last_reply()
                .and_then(|reply| reply.focus_request.clone())
                .expect("accepted focus mints a request");
            assert_eq!(
                req.target,
                tiler_core::world_report::FocusTarget::Window(target.clone()),
                "round {round}: focus steps onto the other window"
            );
            // Record-only per round: a bind-time no-call (outbox full)
            // stages here instead of dispatching, so stop driving and let
            // the terminal assertions below report the refusal round.
            refusals.push(session.peek_close_feedback().is_some());
            queued_lens.push(crate::runtime_shared::lock_focus(&focus_queue).len());
            if session.peek_close_feedback().is_some() {
                break;
            }
            let cmd = lock_shared(&shared)
                .apps
                .get(&4242)
                .and_then(|app| app.focus.take())
                .expect("owner slot carries the release");
            let close = cmd.close.clone().expect("unified close route");
            let revision = lock_shared(&shared).topology_revision;
            let mut fake = FakeFocusBackend {
                fresh: Some((4242, Some(if target_wid == 8 { 7 } else { 8 }))),
                post: Some((4242, Some(target_wid))),
                reads: 0,
                dispatches: 0,
                completion: crate::runtime_types::AxCompletion::Applied {
                    elapsed_ms: 1,
                    readback_xywh: None,
                },
            };
            let job = crate::runtime_worker::handle_close_focus_command(
                &mut fake, &cmd, &close, 4242, 7, revision, &shared,
            );
            assert_eq!(fake.dispatches, 1, "round {round}: exactly one native call");
            process_job(
                job,
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                CAPACITY,
            );
            let staged = session
                .peek_close_feedback()
                .expect("actuated feedback stages");
            assert_eq!(
                staged.disposition,
                tiler_core::world_report::FocusDisposition::Called {
                    setter: tiler_core::world_report::FrameSetter::Accepted,
                    reason: tiler_core::world_report::VisibilityReason::Empty,
                },
                "round {round}: every actuated feedback reports Accepted"
            );
            assert_eq!(
                staged.target,
                Some(target.clone()),
                "round {round}: feedback names target"
            );
            // Genuine target observation: promotes observed focus, drains
            // the staged row through a transacted report, and clears the
            // core pending request via target equality.
            let meta = |wid: u32| crate::runtime_types::ScopedWindowMeta {
                wid,
                spaces: vec![1],
                fullscreen: false,
                minimized: false,
                hidden: false,
                role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
                subrole: Some(crate::classifier::SUBROLE_STANDARD.to_owned()),
                modal: Some(false),
                resizable: Some(true),
                layer: Some(0),
                app_id: Some("com.example.app".to_owned()),
                activation_policy: Some(tiler_core::world_report::ActivationPolicy::Regular),
            };
            let seq_last = retained
                .apps
                .get(&4242)
                .map(|app| app.seq_last)
                .unwrap_or(0);
            let snapshot_windows = [7u32, 8u32]
                .iter()
                .map(|wid| {
                    let mut window = observed(*wid);
                    if *wid == 8 {
                        window.x = 700;
                    }
                    window
                })
                .collect::<Vec<_>>();
            process_job(
                EngineJob::ScopedObservation {
                    pid: 4242,
                    generation: 7,
                    seq: seq_last + 1,
                    snapshot: crate::runtime_types::ScopedBackendSnapshot {
                        windows: snapshot_windows,
                        focused_wid: Some(target_wid),
                        focus_cg_owned: true,
                        focus_evidence: Some(crate::runtime_types::FocusEvidence {
                            frontmost_pid: Some(4242),
                            frontmost_bundle: None,
                            ax_focus: Some((4242, Some(target_wid))),
                        }),
                        sys_focus: Some((4242, Some(target_wid))),
                        global_focus: Some((4242, target_wid)),
                        meta: vec![meta(7), meta(8)],
                        excluded: 0,
                        excluded_reasons: Vec::new(),
                        cg_complete: true,
                        cg_owner_wids: vec![7, 8],
                        cg_alive: Vec::new(),
                        revision,
                    },
                    trace_id: 0,
                    intake_us: 0,
                    enqueue_us: 0,
                },
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                CAPACITY,
            );
            assert_eq!(
                retained.observed_focus,
                Some(target.clone()),
                "round {round}: target observation promotes focus"
            );
            assert!(
                session
                    .sequencer()
                    .last_reply()
                    .expect("settlement keeps the latest reply")
                    .focus_request
                    .is_none(),
                "round {round}: target equality clears the core request"
            );
            assert!(
                session.peek_close_feedback().is_none(),
                "round {round}: settled feedback drains through the report"
            );
            settled_lens.push(crate::runtime_shared::lock_focus(&focus_queue).len());
        }
        assert_eq!(
            lock_shared(&shared).diagnostics.focus_dispatched,
            ROUNDS as u64,
            "every round dispatches once, none refused full"
        );
        assert!(
            queued_lens.iter().all(|len| *len <= 1),
            "per-round queue depths stay bounded: {queued_lens:?}"
        );
        assert!(
            settled_lens.iter().all(|len| *len == 0),
            "every round retires its consumed row: {settled_lens:?}"
        );
        assert!(
            refusals.iter().all(|refused| !refused),
            "no round refuses with a bind-time no-call"
        );
        assert!(
            crate::runtime_shared::lock_focus(&focus_queue).is_empty(),
            "final outbox drains"
        );
    }

    #[test]
    #[ignore]
    fn close_result_emits_focus_settle_joining_typed_command_identity() {
        // Enabled-only (`TILER_MACOS_STAGE_TIMING=1`, run explicitly so the
        // default suite stays untraced): the typed `CloseFocusResult`
        // receipt closes the origin-to-feedback endpoint
        // (`timing-focus-settle`) joining the dispatch bind under the typed
        // command identity (pid/generation/cmd_id) - the same TOTAL
        // convention as the legacy `FocusResult` arm. No live calls: the
        // dispatch bind is simulated with `note_focus`.
        if !crate::stage_timing::enabled() {
            eprintln!("skipped without TILER_MACOS_STAGE_TIMING=1");
            return;
        }
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), RetainedCore::default());
        close_app(&shared, 4242, 1);
        prime_close_current(&session, &shared, "close-focus-7", 7, 9);
        struct SettleSink {
            events: Mutex<Vec<crate::runtime_log::LogEvent>>,
        }

        impl crate::runtime_log::LogSink for SettleSink {
            fn write(&self, event: &crate::runtime_log::LogEvent) {
                self.events.lock().expect("sink").push(event.clone());
            }
        }

        let sink = Arc::new(SettleSink {
            events: Mutex::new(Vec::new()),
        });
        let (tx, logger_handle) = crate::runtime_log::spawn_logger(
            Arc::clone(&sink) as Arc<dyn crate::runtime_log::LogSink>,
            256,
        );
        lock_shared(&shared).log_tx = Some(tx);
        // Simulate the dispatch bind under the typed command identity
        // (`cmd_id: 5` matches `close_result` below).
        let t0_us = crate::stage_timing::now_us();
        crate::stage_timing::note_focus(4242, 1, 5, 778_001, t0_us);
        let mut job = close_result(&session, 4242, 1, "close-focus-7", 7, 9);
        if let EngineJob::CloseFocusResult {
            ref mut disposition,
            ref mut attempt_ms,
            ..
        } = job
        {
            *disposition = tiler_core::world_report::FocusDisposition::Called {
                setter: tiler_core::world_report::FrameSetter::Accepted,
                reason: tiler_core::world_report::VisibilityReason::Empty,
            };
            *attempt_ms = 3;
        }
        process_job(
            job,
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert!(
            session.peek_close_feedback().is_some(),
            "typed result stages"
        );
        lock_shared(&shared).log_tx = None;
        logger_handle.join().expect("logger joins");
        let events = sink.events.lock().expect("sink").clone();
        let mut settle = events.iter().filter_map(|event| {
            let line = crate::stage_timing::format_record(event);
            let parsed = crate::stage_timing::parse_record(&line).expect("sink line parses");
            (parsed.stage == crate::stage_timing::stage::FOCUS_SETTLE).then_some(parsed)
        });
        let parsed = settle
            .next()
            .expect("typed result emits timing-focus-settle");
        assert_eq!(parsed.ref_id, 778_001, "settle joins the dispatch trace");
        assert_eq!(parsed.outcome, "applied", "settle names the setter token");
    }

    fn observed(wid: u32) -> ObservedWindow {
        ObservedWindow {
            wid,
            x: 100,
            y: 100,
            w: 800,
            h: 600,
            floating: false,
            fullscreen: false,
            hints: WindowSizeHints::none(),
        }
    }
    /// Produced-layout frame first, else the retained observed frame.
    fn desired_or_observed_frame(
        by_window: &BTreeMap<String, (i32, i32, i32, i32)>,
        retained: &RetainedCore,
        pid: u32,
        wid: u32,
        window: &str,
    ) -> Option<(i32, i32, i32, i32)> {
        by_window.get(window).copied().or_else(|| {
            retained
                .apps
                .get(&pid)
                .and_then(|app| app.roster.get(&wid))
                .and_then(|entry| entry.observed)
                .map(|live| (live.x, live.y, live.w, live.h))
        })
    }

    /// Retained observed frame first, else the latest desired frame.
    fn observed_or_desired_frame(
        shared: &Mutex<Shared>,
        retained: &RetainedCore,
        pid: u32,
        wid: u32,
        window: &str,
    ) -> Option<(i32, i32, i32, i32)> {
        retained
            .apps
            .get(&pid)
            .and_then(|app| app.roster.get(&wid))
            .and_then(|entry| entry.observed)
            .map(|live| (live.x, live.y, live.w, live.h))
            .or_else(|| {
                lock_shared(shared)
                    .last_desired
                    .iter()
                    .find(|row| row.window == window)
                    .map(|row| (row.x, row.y, row.w, row.h))
            })
    }

    /// Retained truth with window B homed to space-277 (occupied
    /// trailing) so the core mints a pending token on the trailing
    /// command. The roster carries the genuine neutral raw capture
    /// (ordinary AXWindow/AXStandardWindow, non-modal, resizable, base
    /// layer, regular app) so the v4 builder emits a classifiable live
    /// fact; a missing raw entry would report nulls and the core would
    /// refuse `send-window-unknown`.
    fn roster_entry(window: ObservedWindow, spaces: Vec<u64>) -> RosterEntry {
        RosterEntry {
            observed: Some(window),
            spaces,
            fullscreen_meta: false,
            detached_membership: None,
            minimized_meta: false,
            hidden_meta: false,
            excluded: None,
            role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
            subrole: Some(crate::classifier::SUBROLE_STANDARD.to_owned()),
            modal: Some(false),
            resizable: Some(true),
            layer: Some(0),
            app_id: Some("com.example.app".to_owned()),
            activation_policy: Some(tiler_core::world_report::ActivationPolicy::Regular),
        }
    }

    fn retained_occupied_trailing() -> RetainedCore {
        let mut retained = RetainedCore::default();
        let window = observed(9);
        retained.apps.insert(
            4243,
            RetainedApp {
                generation: 1,
                seq_last: 1,
                cmd_counter: 0,
                windows: vec![window],
                focused_wid: None,
                roster: std::collections::BTreeMap::from([(9, roster_entry(window, vec![277]))]),
                roster_incomplete: false,
                roster_cause: String::new(),
            },
        );
        retained.window_domains.insert(
            crate::runtime::window_id(4243, 9),
            DomainKey {
                output: output(),
                workspace: WorkspaceId(crate::topology::workspace_key(277)),
            },
        );
        retained
    }

    #[allow(clippy::type_complexity)]
    fn harness(
        ctx: Arc<NativeContext>,
        retained: RetainedCore,
    ) -> (
        WorldSession,
        RetainedCore,
        Arc<Mutex<Shared>>,
        Arc<Inbox>,
        Arc<Mutex<Vec<FocusRequest>>>,
    ) {
        harness_with_session(session(), ctx, retained)
    }

    #[allow(clippy::type_complexity)]
    fn harness_with_session(
        session: WorldSession,
        ctx: Arc<NativeContext>,
        retained: RetainedCore,
    ) -> (
        WorldSession,
        RetainedCore,
        Arc<Mutex<Shared>>,
        Arc<Inbox>,
        Arc<Mutex<Vec<FocusRequest>>>,
    ) {
        (
            session,
            retained,
            test_shared(ctx),
            Arc::new(Inbox::new(16)),
            Arc::new(Mutex::new(Vec::new())),
        )
    }

    #[test]
    fn cursor_sample_job_stores_acks_and_dispatches_one_report() {
        use tiler_core::directional::WindowId;
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness_with_session(focus_follows_session(), ctx(), retained_occupied_trailing());
        process_job(
            EngineJob::CursorSample {
                seq: 1,
                point: Some((10, 20)),
                owner: Some((4243, 9)),
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            0,
        );
        // The engine acks the sample sequence and stores the sample-time
        // attributed hit on the session (never re-attributed at build time).
        assert_eq!(lock_shared(&shared).cursor_ack_seq, 1);
        assert_eq!(
            session.cursor_sample(),
            Some(&crate::world_runtime::CursorSample {
                seq: 1,
                point: (10, 20),
                hit: Some(WindowId("4243_9".to_owned())),
            })
        );
        // The job dispatched exactly one report through the production reply
        // path: both cursor outcomes are enumerated in `reply_token`, so a
        // live cursor reply can never hit the debug-assert fallback.
        let replies = lock_shared(&shared).diagnostics.core_replies.clone();
        let cursor_replies: u64 = replies
            .iter()
            .filter(|(token, _)| token.starts_with("cursor-"))
            .map(|(_, count)| *count)
            .sum();
        assert_eq!(cursor_replies, 1, "one cursor report: {replies:?}");
        assert!(
            replies.contains_key("cursor-accepted") || replies.contains_key("cursor-consumed"),
            "cursor dispatch takes the enumerated reply path: {replies:?}"
        );
    }

    #[test]
    fn cursor_suspension_clear_seeds_resume_and_ignores_older_delivery() {
        let mut retained = RetainedCore::default();
        for (pid, wid) in [(4241, 7), (4242, 8), (4243, 9)] {
            let window = observed(wid);
            retained.apps.insert(
                pid,
                RetainedApp {
                    generation: 1,
                    seq_last: 1,
                    cmd_counter: 0,
                    windows: vec![window],
                    focused_wid: None,
                    roster: std::collections::BTreeMap::from([(
                        wid,
                        roster_entry(window, vec![1]),
                    )]),
                    roster_incomplete: false,
                    roster_cause: String::new(),
                },
            );
            retained.window_domains.insert(
                crate::runtime::window_id(pid, wid),
                DomainKey {
                    output: output(),
                    workspace: WorkspaceId(crate::topology::workspace_key(1)),
                },
            );
        }
        retained.observed_focus = Some(tiler_core::directional::WindowId("4241_7".to_owned()));
        retained.observed_focus_known = true;
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness_with_session(focus_follows_session(), ctx(), retained);

        let mut send = |seq, point, owner| {
            process_job(
                EngineJob::CursorSample { seq, point, owner },
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
            (
                lock_shared(&shared).cursor_ack_seq,
                session.cursor_sample().map(|sample| sample.seq),
                session.engine_mut().state_revision(),
            )
        };
        // Native attribution of a foreign owner is a sampled miss.
        let (ack, stored, sampled_revision) = send(1, Some((10, 20)), Some((9000, 99)));
        assert_eq!((ack, stored), (1, Some(1)));
        let native = ctx();
        lock_shared(&shared).native_context = Some(Arc::new(NativeContext {
            domains: Vec::new(),
            ..(*native).clone()
        }));
        assert_eq!(send(2, None, None), (2, None, sampled_revision));
        lock_shared(&shared).native_context = Some(native);
        assert_eq!(send(2, None, None), (2, None, sampled_revision));
        assert_eq!(
            send(1, Some((10, 20)), Some((9000, 99))),
            (2, None, sampled_revision),
        );
        let (ack, stored, cleared_revision) = send(3, Some((100, 150)), Some((4242, 8)));
        assert_eq!(
            (ack, stored),
            (3, None),
            "resume must report the unadopted gap"
        );
        assert!(cleared_revision > sampled_revision);
        let (ack, stored, _) = send(4, Some((100, 150)), Some((4242, 8)));
        assert_eq!((ack, stored), (4, Some(4)));
        assert!(
            lock_shared(&shared).close_focus_current.is_none(),
            "resume must only seed"
        );

        let (ack, stored, _) = send(5, Some((200, 150)), Some((4243, 9)));
        assert_eq!((ack, stored), (5, Some(5)));
        assert!(lock_shared(&shared).close_focus_current.is_some());
        let request = session
            .peek_close_feedback()
            .expect("real entry requested focus");
        assert_eq!(
            request.target,
            Some(tiler_core::directional::WindowId("4243_9".to_owned()))
        );
    }

    #[test]
    fn cursor_sample_with_focus_follows_off_acks_without_storing_or_reporting() {
        // Default core setting is off: the observer would not have posted,
        // but a sample racing a settings change (or any stray submit) still
        // must never become a report.
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(ctx(), retained_occupied_trailing());
        process_job(
            EngineJob::CursorSample {
                seq: 1,
                point: Some((10, 20)),
                owner: Some((4243, 9)),
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            0,
        );
        assert_eq!(
            lock_shared(&shared).cursor_ack_seq,
            1,
            "the ack still ends the observer retry"
        );
        assert!(
            session.cursor_sample().is_none(),
            "no sample is stored when sampling is disallowed"
        );
        let replies = lock_shared(&shared).diagnostics.core_replies.clone();
        let cursor_replies: u64 = replies
            .iter()
            .filter(|(token, _)| token.starts_with("cursor-"))
            .map(|(_, count)| *count)
            .sum();
        assert_eq!(cursor_replies, 0, "no OP_CURSOR report: {replies:?}");
    }

    fn fake_off_point() -> Option<(i32, i32)> {
        Some((100, 150))
    }

    static STARTUP_FALLBACK_READS: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(0);

    fn startup_fallback_point() -> Option<(i32, i32)> {
        STARTUP_FALLBACK_READS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some((100, 150))
    }

    #[test]
    fn focus_follows_enable_after_off_point_seeds_without_same_window_focus() {
        let (mut session, mut retained, shared, inbox, focus_queue) = enable_ffc_after_off_point();
        let mut send = |seq, point, owner| {
            process_job(
                EngineJob::CursorSample { seq, point, owner },
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
            (
                lock_shared(&shared).cursor_ack_seq,
                session.cursor_sample().map(|sample| sample.seq),
            )
        };
        // First picking sample after enabling: the null rides, is
        // accepted, and the seed report stores this very sample in
        // the same job - no focus from the move inside win-b.
        assert_eq!(send(1, Some((110, 150)), Some((4242, 8))), (1, Some(1)));
        assert!(
            lock_shared(&shared).close_focus_current.is_none(),
            "seed must not mint same-window focus"
        );
        // A later genuine crossing onto win-c focuses normally.
        assert_eq!(send(2, Some((120, 150)), Some((4243, 9))), (2, Some(2)));
        let request = session
            .peek_close_feedback()
            .expect("real entry requested focus");
        assert_eq!(
            request.target,
            Some(tiler_core::directional::WindowId("4243_9".to_owned()))
        );
    }

    #[test]
    fn ctrl_y_startup_ffc_seeds_before_first_crossing() {
        let mut native = (*ctx()).clone();
        let mut second = native.domains[0].clone();
        second.cg_id = 2;
        second.output = tiler_core::directional::OutputId("macos-display-2".to_owned());
        second.workspace = WorkspaceId(crate::topology::workspace_key(12));
        second.space = 12;
        second.bounds.x += second.bounds.w;
        second.visible.x += second.bounds.w;
        native.domains.push(second);
        let native = Arc::new(native);
        let (mut session, mut retained, shared, inbox, focus_queue) =
            cursor_focus_harness(focus_follows_session(), Arc::clone(&native));
        session.set_off_point_reader(|| Some((1540, 150)));
        // Float display 2's empty workspace, leaving both hover targets tiled
        // on display 1.
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &native,
        );
        let mut job = |job| {
            process_job(
                job,
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
        };
        job(EngineJob::InputAction {
            action: InputSemanticAction::ToggleWorkspaceTiling,
            trace_id: 0,
            intake_us: 0,
            enqueue_us: 0,
        });
        job(EngineJob::CursorSample {
            seq: 1,
            point: Some((110, 150)),
            owner: Some((4242, 8)),
        });
        assert!(
            lock_shared(&shared).close_focus_current.is_none(),
            "same-window motion must only seed"
        );
        job(EngineJob::CursorSample {
            seq: 2,
            point: Some((120, 150)),
            owner: Some((4243, 9)),
        });
        let request = session
            .peek_close_feedback()
            .expect("first crossing requested focus");
        assert_eq!(
            request.target,
            Some(tiler_core::directional::WindowId("4243_9".to_owned()))
        );
    }

    #[allow(clippy::type_complexity)]
    fn cursor_focus_harness(
        session: WorldSession,
        native: Arc<NativeContext>,
    ) -> (
        WorldSession,
        RetainedCore,
        Arc<Mutex<Shared>>,
        Arc<Inbox>,
        Arc<Mutex<Vec<FocusRequest>>>,
    ) {
        let mut retained = RetainedCore::default();
        for (pid, wid) in [(4241, 7), (4242, 8), (4243, 9)] {
            let window = observed(wid);
            retained.apps.insert(
                pid,
                RetainedApp {
                    generation: 1,
                    seq_last: 1,
                    cmd_counter: 0,
                    windows: vec![window],
                    focused_wid: None,
                    roster: std::collections::BTreeMap::from([(
                        wid,
                        roster_entry(window, vec![1]),
                    )]),
                    roster_incomplete: false,
                    roster_cause: String::new(),
                },
            );
            retained.window_domains.insert(
                crate::runtime::window_id(pid, wid),
                DomainKey {
                    output: output(),
                    workspace: WorkspaceId(crate::topology::workspace_key(1)),
                },
            );
        }
        retained.observed_focus = Some(tiler_core::directional::WindowId("4241_7".to_owned()));
        retained.observed_focus_known = true;
        harness_with_session(session, native, retained)
    }

    /// An accepted off-mode report followed by enabling focus-follows.
    #[allow(clippy::type_complexity)]
    fn enable_ffc_after_off_point() -> (
        WorldSession,
        RetainedCore,
        Arc<Mutex<Shared>>,
        Arc<Inbox>,
        Arc<Mutex<Vec<FocusRequest>>>,
    ) {
        let clock = Arc::new(ObservationClock::new());
        let (mut session, mut retained, shared, inbox, focus_queue) = cursor_focus_harness(
            WorldSession::new(true, FocusRoute::Slps, Arc::clone(&clock), &[]),
            ctx(),
        );
        lock_shared(&shared).clock = clock;
        session.set_off_point_reader(fake_off_point);
        assert!(!session.engine_mut().focus_follows_cursor());
        publish_cursor_gate(
            &Arc::new(CoreCursorGate::default()),
            &crate::runtime_shared::NativeContextCell::new(),
            &mut session,
        );
        let dispatch = dispatch_context(&shared, &session);
        let verdict = dispatch_report(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            dispatch,
            Vec::new(),
            None,
            None,
            false,
            OP_RECONCILE,
            0,
            0,
            0,
        );
        assert!(
            matches!(verdict, DispatchVerdict::Applied { .. }),
            "off-mode point report accepted: {verdict:?}"
        );
        assert!(session.cursor_off_point_sent());
        session
            .engine_mut()
            .apply_test_settings(
                2,
                vec![(
                    "focusFollowsCursor".to_owned(),
                    tiler_core::connection::RawSettingValue::Bool(true),
                )],
            )
            .expect("enable accepted");
        assert!(session.engine_mut().focus_follows_cursor());
        publish_cursor_gate(
            &Arc::new(CoreCursorGate::default()),
            &crate::runtime_shared::NativeContextCell::new(),
            &mut session,
        );
        assert!(session.cursor_gap_pending(), "enable arms the null gap");
        assert!(session.cursor_enable_gap_armed());
        (session, retained, shared, inbox, focus_queue)
    }

    fn cursor_replies(shared: &Arc<Mutex<Shared>>) -> u64 {
        lock_shared(shared)
            .diagnostics
            .core_replies
            .iter()
            .filter(|(token, _)| token.starts_with("cursor-"))
            .map(|(_, count)| *count)
            .sum()
    }

    #[test]
    fn focus_follows_enable_post_accept_stale_refusal_still_seeds_same_job() {
        // The null is accepted by core, then refused stale mid-flight:
        // the sample must still be stored and seeded in the same job,
        // or the next crossing is swallowed as the seed.
        let (mut session, mut retained, shared, inbox, focus_queue) = enable_ffc_after_off_point();
        // Skew the topology revision for this job only: emission
        // refuses post-accept and no deferred retry is worthwhile, so
        // the verdict stays Refused even though core accepted.
        let skewed = {
            let mut skewed = (*ctx()).clone();
            skewed.revision += 1;
            Arc::new(skewed)
        };
        lock_shared(&shared).native_context = Some(skewed);
        // One-shot: invalidate only the null's flight, so the same
        // job's seed dispatch stamps a fresh watermark and lands core-side.
        let clock = Arc::clone(&lock_shared(&shared).clock);
        let fired = Arc::new(AtomicBool::new(false));
        *lock_shared(&shared)
            .midflight_hook
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(Arc::new(move || {
            if !fired.swap(true, Ordering::SeqCst) {
                clock.invalidate();
            }
        }));
        process_job(
            EngineJob::CursorSample {
                seq: 1,
                point: Some((110, 150)),
                owner: Some((4242, 8)),
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        *lock_shared(&shared)
            .midflight_hook
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = None;
        lock_shared(&shared).native_context = Some(ctx());
        // engine_main publishes the gate edge after the job.
        publish_cursor_gate(
            &Arc::new(CoreCursorGate::default()),
            &crate::runtime_shared::NativeContextCell::new(),
            &mut session,
        );
        assert_eq!(lock_shared(&shared).cursor_ack_seq, 1);
        assert!(
            lock_shared(&shared)
                .diagnostics
                .core_replies
                .iter()
                .any(|(token, _)| {
                    token.starts_with("cursor-refused-") && token.contains("stale-observation")
                }),
            "null accepted then stale-refused: {:?}",
            lock_shared(&shared).diagnostics.core_replies
        );
        assert_eq!(
            session.cursor_sample().map(|sample| sample.seq),
            Some(1),
            "post-accept refusal must not drop the seed sample"
        );
        assert!(!session.cursor_gap_pending());
        assert!(!session.cursor_enable_gap_armed());
        assert!(
            lock_shared(&shared).close_focus_current.is_none(),
            "seed must not mint same-window focus"
        );
        process_job(
            EngineJob::CursorSample {
                seq: 2,
                point: Some((120, 150)),
                owner: Some((4243, 9)),
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        let request = session
            .peek_close_feedback()
            .expect("later crossing requested focus");
        assert_eq!(
            request.target,
            Some(tiler_core::directional::WindowId("4243_9".to_owned()))
        );
    }

    #[test]
    fn focus_follows_enable_no_report_first_sample_preserves_gap_for_next() {
        // Empty native domains build no report: nothing reaches core,
        // so the gap and armed flag survive. The ack still advanced,
        // so the observer reposts only on motion or HIT_REFRESH_MS;
        // the next sample stands in for that retry.
        let (mut session, mut retained, shared, inbox, focus_queue) = enable_ffc_after_off_point();
        let revision = session.engine_mut().state_revision();
        let native = ctx();
        lock_shared(&shared).native_context = Some(Arc::new(NativeContext {
            domains: Vec::new(),
            ..(*native).clone()
        }));
        process_job(
            EngineJob::CursorSample {
                seq: 1,
                point: Some((110, 150)),
                owner: Some((4242, 8)),
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert_eq!(lock_shared(&shared).cursor_ack_seq, 1, "ack still advances");
        assert_eq!(session.engine_mut().state_revision(), revision);
        assert!(session.cursor_sample().is_none());
        assert!(session.cursor_gap_pending(), "no-report keeps the gap");
        assert!(session.cursor_enable_gap_armed(), "no-report keeps armed");
        lock_shared(&shared).native_context = Some(native);
        // The retry sample sends the null, then seeds in the same job.
        process_job(
            EngineJob::CursorSample {
                seq: 2,
                point: Some((110, 150)),
                owner: Some((4242, 8)),
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert_eq!(
            session.cursor_sample().map(|sample| sample.seq),
            Some(2),
            "retry seeds after its null lands"
        );
        assert!(!session.cursor_gap_pending());
        assert!(
            lock_shared(&shared).close_focus_current.is_none(),
            "seed must not mint same-window focus"
        );
        process_job(
            EngineJob::CursorSample {
                seq: 3,
                point: Some((120, 150)),
                owner: Some((4243, 9)),
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        let request = session
            .peek_close_feedback()
            .expect("later crossing requested focus");
        assert_eq!(
            request.target,
            Some(tiler_core::directional::WindowId("4243_9".to_owned()))
        );
    }

    #[test]
    fn focus_follows_enable_non_cursor_report_spends_null_first_sample_seeds_once() {
        // An accepted non-cursor report carries the null and advances
        // the revision; the next publish spends the history, so the
        // first cursor sample seeds directly with a single dispatch.
        let (mut session, mut retained, shared, inbox, focus_queue) = enable_ffc_after_off_point();
        let dispatch = dispatch_context(&shared, &session);
        let verdict = dispatch_report(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            dispatch,
            Vec::new(),
            None,
            None,
            false,
            OP_RECONCILE,
            0,
            0,
            0,
        );
        assert!(
            matches!(verdict, DispatchVerdict::Applied { .. }),
            "{verdict:?}"
        );
        publish_cursor_gate(
            &Arc::new(CoreCursorGate::default()),
            &crate::runtime_shared::NativeContextCell::new(),
            &mut session,
        );
        assert!(!session.cursor_gap_pending(), "accepted null spent the gap");
        assert!(!session.cursor_enable_gap_armed());
        let before = cursor_replies(&shared);
        process_job(
            EngineJob::CursorSample {
                seq: 1,
                point: Some((110, 150)),
                owner: Some((4242, 8)),
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert_eq!(
            session.cursor_sample().map(|sample| sample.seq),
            Some(1),
            "first sample seeds directly"
        );
        assert_eq!(
            cursor_replies(&shared) - before,
            1,
            "exactly one cursor dispatch, no second null"
        );
        assert!(
            lock_shared(&shared).close_focus_current.is_none(),
            "seed must not mint same-window focus"
        );
    }

    /// Fixture admission gate: the genuine handshake binds the session
    /// (adapter-native incarnation, production macOS caps, minted
    /// generation) and the handbuilt roster carries explicit native-shaped
    /// ordinary raw facts homed to the test context. A report `Accepted`
    /// alone never proves admission; the caller must also observe the
    /// Controlled row (desired window, retained transfer, or preview slot).
    fn assert_fixture_admitted(session: &WorldSession, retained: &RetainedCore) {
        assert!(session.connection_bound(), "genuine handshake binds");
        assert!(
            session.incarnation().starts_with("macos-"),
            "bound incarnation is adapter-native"
        );
        assert!(
            crate::world_connection::macos_capabilities().host_owned,
            "macOS Spaces stay host-owned"
        );
        assert!(
            !session.sequencer().bound_generation().is_empty(),
            "handshake mints a bound generation"
        );
        {
            let (pid, wid, sid) = (4243u32, 9u32, 277u64);
            let app = retained.apps.get(&pid).expect("fixture app retained");
            let entry = app.roster.get(&wid).expect("fixture roster row retained");
            assert_eq!(entry.spaces, vec![sid], "fixture row homed to its Space");
            assert_eq!(entry.role.as_deref(), Some(crate::classifier::ROLE_WINDOW));
            assert_eq!(
                entry.subrole.as_deref(),
                Some(crate::classifier::SUBROLE_STANDARD)
            );
            assert!(!app.roster_incomplete, "fixture holds nothing");
        }
        if let Some(app) = retained.apps.get(&4242) {
            let entry = app
                .roster
                .get(&7)
                .expect("send subject roster row retained");
            assert_eq!(entry.spaces, vec![1], "send subject homed current");
            assert_eq!(entry.role.as_deref(), Some(crate::classifier::ROLE_WINDOW));
        }
    }

    #[test]
    fn trailing_select_dispatch_binds_operation_identity_to_claim() {
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), retained_occupied_trailing());
        handle_select_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 0 }),
            true,
        );
        let guard = lock_shared(&shared);
        let claim = guard.select_pending.front().cloned().expect("claim stored");
        assert!(
            claim
                .operation_id
                .as_deref()
                .is_some_and(|op| op.starts_with("op-")),
            "planner-owned operation identity binds"
        );
        assert_eq!(guard.diagnostics.input_select_enqueued, 1);
    }

    #[test]
    fn published_claim_arms_pump_wake_and_take_consumes_once() {
        // Core 1-8 ms -> claim-drain wait: the engine admission path sets the
        // shared claim wake exactly when it stores an actionable claim, so the
        // main pump drains on the next 50 ms iteration instead of the next
        // 250 ms tick. Fully synchronous (direct engine call plus the real
        // handle take, no sleeps): the flag is the publication signal, not a
        // timing guess. The actual publication flag matters here, not just a
        // gate boolean: this test drives the real `store` and the real take.
        struct RefusingAx;
        impl crate::runtime_backend::AxBackendFactory for RefusingAx {
            fn create(
                &self,
                _pid: u32,
            ) -> Result<Box<dyn crate::runtime_backend::AxBackend>, String> {
                Err("test stub creates nothing".to_owned())
            }
        }
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), retained_occupied_trailing());
        let handle = crate::runtime::RuntimeHandle {
            shared: Arc::clone(&shared),
            inbox: Arc::clone(&inbox),
            focus_queue: Arc::clone(&focus_queue),
            ax_factory: Arc::new(RefusingAx),
            cursor_gate: Arc::new(CoreCursorGate::default()),
        };
        assert!(
            !handle.take_select_claim_pending(),
            "idle slot wakes nothing: steady state runs no extra body"
        );
        handle_select_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 0 }),
            true,
        );
        let first_op = lock_shared(&shared)
            .select_pending
            .front()
            .cloned()
            .expect("claim stored")
            .operation_id
            .clone();
        assert!(
            first_op.as_deref().is_some_and(|op| op.starts_with("op-")),
            "stored claim carries its operation identity"
        );
        assert!(
            handle.take_select_claim_pending(),
            "storing an actionable claim arms the pump wake once"
        );
        assert!(
            !handle.take_select_claim_pending(),
            "wake consumed at most once per publication: no spurious extra body"
        );
        // A concurrent press while the first claim is queued enqueues
        // behind it (never refuses admission), but its coherent reply
        // re-projects authorization: the newest standalone View for the
        // output supersedes the first claim, which drops silently at
        // refresh (absent from the new reply's transfers) — zero
        // attempts, no replay, queue holds only the latest grant.
        handle_select_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 1 }),
            true,
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.input_select_refused,
            0,
            "concurrent press queues: no busy admission loss"
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.input_select_enqueued,
            2,
            "both presses enqueue in admission order"
        );
        let second_op = {
            let guard = lock_shared(&shared);
            assert_eq!(
                guard.select_pending.len(),
                1,
                "superseded first claim dropped silently at refresh"
            );
            let front = guard
                .select_pending
                .front()
                .expect("latest claim queued")
                .operation_id
                .clone();
            assert!(
                front.as_deref().is_some_and(|op| op.starts_with("op-")),
                "queued press carries its own operation identity"
            );
            assert_ne!(front, first_op, "each command mints a unique op id");
            front
        };
        // The latest grant drains; the superseded claim never replays
        // and the consumed wake stays consumed with an empty queue.
        let claimed = handle
            .claim_select_for_drain()
            .expect("latest grant drains");
        assert_eq!(claimed.operation_id, second_op);
        handle.release_select_after_drain();
        assert!(
            !handle.take_select_claim_pending(),
            "empty queue leaves the wake consumed"
        );
        assert!(handle.claim_select_for_drain().is_none(), "no replay");
        handle_select_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 1 }),
            true,
        );
        assert!(
            !lock_shared(&shared).select_pending.is_empty(),
            "lane free after drain admits again"
        );
        assert!(
            handle.take_select_claim_pending(),
            "later publication re-arms the wake"
        );
    }

    #[test]
    fn mixed_burst_true_ingress_queues_fifo_behind_saturated_data_lane() {
        // Ordered-ingress regression: a saturated bounded data lane must
        // never discard authorized user intent. Selects/sends ride the
        // control lane (same strict FIFO queue, bypassing data
        // saturation); observations stay bounded and drop counted. Only
        // the drain serializes actuation. Deterministic: no threads, no
        // sleeps — the real public submit paths enqueue, then jobs drain
        // in FIFO recv order through the real `process_job`.
        struct StubAx;
        impl crate::runtime_backend::AxBackendFactory for StubAx {
            fn create(
                &self,
                _pid: u32,
            ) -> Result<Box<dyn crate::runtime_backend::AxBackend>, String> {
                Err("test stub creates nothing".to_owned())
            }
        }
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), retained_send_subject());
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        // Saturate the bounded data lane with stale observations (unknown
        // app: they will-drop at the emission gate and stale-reject on
        // processing, so they prove saturation without disturbing the
        // burst).
        for seq in 0..16 {
            assert!(inbox.try_send_data(EngineJob::Observation {
                pid: 9999,
                generation: 1,
                seq,
                windows: Vec::new(),
                focused_wid: None,
            }));
        }
        assert!(
            !inbox.try_send_data(EngineJob::Observation {
                pid: 9999,
                generation: 1,
                seq: 999,
                windows: Vec::new(),
                focused_wid: None,
            }),
            "data lane stays bounded: observations drop counted when full"
        );
        let handle = crate::runtime::RuntimeHandle {
            shared: Arc::clone(&shared),
            inbox: Arc::clone(&inbox),
            focus_queue: Arc::clone(&focus_queue),
            ax_factory: Arc::new(StubAx),
            cursor_gate: Arc::new(CoreCursorGate::default()),
        };
        // Mixed burst through the REAL public ingress (the exact functions
        // production calls): a send, taps, a focus step, and a directional
        // move step, in submission order. The send is first so its
        // execution-time subject is still the pre-select canonical focus
        // (later selects move the core cursor); it must reach the core and
        // queue a claim like any tap.
        use crate::runtime_types::SubmitOutcome;
        assert_eq!(
            handle.submit_input_action(InputSemanticAction::WorkspaceSend {
                // Window 4242_7 lives on workspace 1: send-to-2 is the
                // meaningful move for the pre-select subject and covers the
                // real move plus follow-view legs in one FIFO drain.
                index: 2,
                follow: true,
            }),
            SubmitOutcome::Accepted
        );
        assert_eq!(
            handle.submit_input_action(InputSemanticAction::WorkspaceSelect { index: 2 }),
            SubmitOutcome::Accepted
        );
        assert_eq!(
            handle.submit_input_action(InputSemanticAction::FocusStep {
                direction: crate::runtime_types::InputDirection::Left,
            }),
            SubmitOutcome::Accepted
        );
        assert_eq!(
            handle.submit_input_action(InputSemanticAction::MoveStep {
                direction: crate::runtime_types::InputDirection::Right,
            }),
            SubmitOutcome::Accepted
        );
        assert_eq!(
            handle.submit_input_action(InputSemanticAction::WorkspaceSelect { index: 1 }),
            SubmitOutcome::Accepted
        );
        // Drain the saturated observations plus the FIRST claim through
        // the real engine job processor, then pop/hold its claim so the
        // first drain is already in progress (select_busy) while the rest
        // of the burst still arrives. The remainder must still reach the
        // core in FIFO order while busy - the drain serializes actuation
        // only, never admission.
        let stop = AtomicBool::new(false);
        let mut kinds: Vec<&str> = Vec::new();
        for _ in 0..17 {
            let job = inbox.recv(&stop).expect("queued job dequeues");
            kinds.push(match &job {
                EngineJob::Observation { .. } => "obs",
                EngineJob::InputAction { .. } => "input",
                _ => "other",
            });
            process_job(
                job,
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
        }
        assert_eq!(
            kinds,
            vec![
                "obs", "obs", "obs", "obs", "obs", "obs", "obs", "obs", "obs", "obs", "obs", "obs",
                "obs", "obs", "obs", "obs", "input",
            ],
            "first claim arrives FIFO behind the saturated lane"
        );
        assert_eq!(
            lock_shared(&shared).select_pending.len(),
            1,
            "first claim queued before its drain starts"
        );
        // Pop/hold the first claim: the drain is now in progress.
        let held = handle.claim_select_for_drain().expect("first drains");
        let held_op = held.operation_id.clone().expect("operation rides");
        assert!(
            lock_shared(&shared).select_busy,
            "popped claim marks the drain in progress"
        );
        assert!(
            handle.claim_select_for_drain().is_none(),
            "concurrent pop serializes while the first drain is held"
        );
        // Process the remaining mixed inputs WHILE the first drain is
        // held: the real engine path must still deliver every command to
        // the core (selects queue behind the busy lane, steps forward).
        for _ in 0..4 {
            let job = inbox.recv(&stop).expect("queued job dequeues");
            kinds.push(match &job {
                EngineJob::Observation { .. } => "obs",
                EngineJob::InputAction { .. } => "input",
                _ => "other",
            });
            process_job(
                job,
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
        }
        assert_eq!(
            kinds,
            vec![
                "obs", "obs", "obs", "obs", "obs", "obs", "obs", "obs", "obs", "obs", "obs", "obs",
                "obs", "obs", "obs", "obs", "input", "input", "input", "input", "input",
            ],
            "engine processes the burst FIFO behind the saturated lane"
        );
        // No admission loss while busy: every authorized command reached
        // the core even though the first drain never released. Core-side
        // post-dispatch refusals share `input_select_refused`, so admission
        // loss is read from the admission refusal tokens instead.
        {
            let guard = lock_shared(&shared);
            assert!(
                !guard.log.iter().any(|entry| {
                    entry.kind == "input"
                        && matches!(
                            entry.outcome,
                            "refused-send-unarmed"
                                | "refused-send-no-topology"
                                | "refused-select-unarmed"
                                | "refused-select-no-topology"
                        )
                }),
                "no busy admission loss: {:?}",
                guard.diagnostics.core_replies
            );
        }
        assert_eq!(
            lock_shared(&shared).diagnostics.input_select_enqueued,
            3,
            "both taps and the send enqueue in admission order while busy"
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.input_forwarded,
            2,
            "focus and move steps dispatch to core (non-select lane) in FIFO order while busy"
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.data_dropped_full,
            0,
            "direct-inbox saturation proves boundedness via try_send_data=false above; submit-path drop accounting stays untouched"
        );
        // Consumer outcome under the shared actuator: the held send is
        // the FIFO barrier head; both burst selects queue behind it in
        // admission order, but only the latest standalone View per
        // output holds a grant — the earlier select claim is superseded
        // and drops silently at the post-ack claim scan.
        let queued: Vec<ClaimedSelect> = lock_shared(&shared)
            .select_pending
            .iter()
            .cloned()
            .collect();
        assert_eq!(queued.len(), 2, "both burst selects queue behind the send");
        assert_eq!(
            held.action,
            InputSemanticAction::WorkspaceSend {
                index: 2,
                follow: true,
            }
        );
        assert_eq!(
            queued
                .iter()
                .map(|claim| claim.action.clone())
                .collect::<Vec<_>>(),
            vec![
                InputSemanticAction::WorkspaceSelect { index: 2 },
                InputSemanticAction::WorkspaceSelect { index: 1 },
            ],
            "mixed-source FIFO preserves submission order behind the held drain"
        );
        let latest_op = queued[1].operation_id.clone().expect("operation rides");
        let seq_of = |op: &str| {
            op.strip_prefix("op-")
                .expect("op-<seq> identity")
                .parse::<u64>()
                .expect("numeric seq")
        };
        assert!(
            seq_of(&held_op) < seq_of(&latest_op),
            "operation identities increase in admission order"
        );
        // Still busy: no second pop until the held drain releases.
        assert!(
            handle.claim_select_for_drain().is_none(),
            "busy lane holds the remainder until release"
        );
        assert_eq!(
            held.operation_id.as_deref(),
            Some(held_op.as_str()),
            "held first claim preserved while the burst arrived"
        );
        handle.release_select_after_drain();
        assert!(
            !lock_shared(&shared).select_busy,
            "release clears the in-progress drain"
        );
        // The inflight send barriers the select...
        assert!(
            handle.claim_select_for_drain().is_none(),
            "inflight send blocks new standalone effects"
        );
        // ...through its terminal receipt until incorporation ack.
        handle.report_send_outcome(
            &held_op,
            held.select_target_output.as_deref(),
            tiler_core::world_report::FrameSetter::Accepted,
            None,
            None,
            None,
            None,
            None,
            None,
        );
        assert!(
            handle.claim_select_for_drain().is_none(),
            "terminal-unincorporated send still barriers"
        );
        lock_shared(&shared)
            .select_actuator
            .acknowledge_send(&held_op);
        // Barrier released, but neither burst select holds a coherent
        // grant in this topology (their View rows ride held behind the
        // send transfer): the claims HOLD awaiting the next truthful
        // projection — never actuated stale, never dropped, never
        // refused. (Barrier-release drainage under a live grant is
        // covered in select_feedback's barrier test.)
        assert!(
            handle.claim_select_for_drain().is_none(),
            "no coherent grant: claims hold, nothing actuates stale"
        );
        assert_eq!(
            lock_shared(&shared).select_pending.len(),
            2,
            "held claims retained intact awaiting truth"
        );
        assert!(handle.claim_select_for_drain().is_none(), "nothing replays");
    }

    #[test]
    fn saturated_lane_indicator_submit_rides_control_lane() {
        // Saturated data lane must not discard an authorized indicator
        // click: the segment click rides the control lane through the real
        // public submit path, then the real engine job processor enqueues
        // its claim.
        struct StubAx;
        impl crate::runtime_backend::AxBackendFactory for StubAx {
            fn create(
                &self,
                _pid: u32,
            ) -> Result<Box<dyn crate::runtime_backend::AxBackend>, String> {
                Err("test stub creates nothing".to_owned())
            }
        }
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), retained_send_subject());
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        for seq in 0..16 {
            assert!(inbox.try_send_data(EngineJob::Observation {
                pid: 9999,
                generation: 1,
                seq,
                windows: Vec::new(),
                focused_wid: None,
            }));
        }
        assert!(
            !inbox.try_send_data(EngineJob::Observation {
                pid: 9999,
                generation: 1,
                seq: 999,
                windows: Vec::new(),
                focused_wid: None,
            }),
            "data lane stays bounded"
        );
        let handle = crate::runtime::RuntimeHandle {
            shared: Arc::clone(&shared),
            inbox: Arc::clone(&inbox),
            focus_queue: Arc::clone(&focus_queue),
            ax_factory: Arc::new(StubAx),
            cursor_gate: Arc::new(CoreCursorGate::default()),
        };
        use crate::runtime_types::SubmitOutcome;
        assert_eq!(
            handle.submit_indicator_select(
                InputSemanticAction::WorkspaceSelect { index: 2 },
                277,
                1,
                9,
            ),
            SubmitOutcome::Accepted,
            "indicator click bypasses data saturation"
        );
        let stop = AtomicBool::new(false);
        for _ in 0..17 {
            let job = inbox.recv(&stop).expect("queued job dequeues");
            process_job(
                job,
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
        }
        assert_eq!(
            lock_shared(&shared).diagnostics.input_select_refused,
            0,
            "indicator admitted while saturated"
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.input_select_enqueued,
            1,
            "indicator claim queued"
        );
        let queued: Vec<ClaimedSelect> = lock_shared(&shared)
            .select_pending
            .iter()
            .cloned()
            .collect();
        assert_eq!(queued.len(), 1, "one indicator claim stored");
        assert_eq!(
            queued[0].action,
            InputSemanticAction::WorkspaceSelect { index: 2 }
        );
        assert_eq!(queued[0].expected_sid, Some(277));
    }

    #[test]
    fn trailing_select_production_wrapper_armed() {
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), retained_occupied_trailing());
        handle_select_action(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 0 }),
        );
        let guard = lock_shared(&shared);
        assert!(
            !guard.select_pending.is_empty(),
            "armed production stores the trailing claim"
        );
    }

    #[test]
    fn selection_focus_binds_through_real_dispatch_with_live_binding() {
        // Positive real-routing proof: a remembered-leaf view change mints
        // a retained `focusRequest` through the real core, and the real
        // dispatch binds the deferred intent with the genuine expected SID
        // taken from the reply's live native binding (never a guessed
        // Space). The full production cycle runs between the legs: the away
        // select drains through the scripted native row, stages its proven
        // attempt, and settles on the moved observation — then the return
        // mints its own remembered focus and supersedes the away intent.
        use crate::workspace_select::{SelectGates, SelectionState, drain_claimed_select_with};
        use tiler_core::world_report::TransferKind;
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), retained_send_subject());
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        // Fixture admission precedes commands: report Accepted is not
        // enough, the Controlled row below (retained View transfer plus
        // live native binding) proves the core admitted the fixture.
        assert_fixture_admitted(&session, &retained);
        // Away: numbered 2 moves the view to the other adopted workspace.
        // Its sole window is remembered there, so the reply mints the
        // away outcome and the dispatch binds the away intent with the
        // genuine SID. Foreground evidence rides the shared cell exactly
        // like the tile pump publishes it every tick (bind reads it as
        // its stability baseline). The drain + settle below proves the
        // away arrival; the return leg then supersedes this intent
        // (counted) with its own remembered focus.
        lock_shared(&shared).focus_evidence = Some(crate::runtime_types::FocusEvidence {
            frontmost_pid: Some(4242),
            frontmost_bundle: None,
            ax_focus: None,
        });
        handle_select_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 }),
            true,
        );
        let away = lock_shared(&shared)
            .select_pending
            .front()
            .cloned()
            .expect("away select stores its operation");
        let away_op = away.operation_id.clone().expect("operation rides");
        let away_output = away
            .select_target_output
            .clone()
            .map(tiler_core::directional::OutputId);
        let away_pending = lock_shared(&shared)
            .selection_focus_pending
            .clone()
            .expect("away remembered window binds deferred focus");
        assert_eq!(away_pending.operation_id, away_op);
        assert_eq!(away_pending.window.0, "4243_9");
        assert_eq!(away_pending.expected_sid, 277);
        assert_eq!(away_pending.prior_focus.as_deref(), Some("4242_7"));
        assert_eq!(away_pending.prior_frontmost, Some(4242));
        // Drain the away move through the scripted native row and stage the
        // proven raw attempt, exactly like the main-thread drain. An
        // unsettled outstanding flight is not a proven arrival, so the
        // return leg only runs after the settle below.
        let mut backend = FakeBackend::new(&[1, 277], 1, &[]);
        let mut state = SelectionState::default();
        let gates = SelectGates {
            session_unlocked: true,
            secure_active: false,
            lock_screen: false,
        };
        let moved = drain_claimed_select_with(&mut state, &mut backend, away, &gates, true)
            .expect("away drains to its binding");
        assert_eq!(
            (moved.pre, moved.post),
            (
                Some(SelectPhysical::Desktop(1)),
                Some(SelectPhysical::Desktop(277))
            )
        );
        process_job(
            EngineJob::ViewAttempt {
                operation_id: away_op.clone(),
                target_output: away_output,
                setter: FrameSetter::Accepted,
                pre: moved.pre,
                post: moved.post,
                baseline: moved.effect.baseline,
                post_member: moved.post_member,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        // Settle the moved observation through the production dispatch path.
        let moved_ctx = Arc::new(NativeContext {
            revision: 10,
            domains: vec![domain(1, false), domain(277, true)],
            skipped: Vec::new(),
            detached_spaces: std::collections::BTreeMap::new(),
        });
        lock_shared(&shared).native_context = Some(Arc::clone(&moved_ctx));
        lock_shared(&shared).topology_revision = moved_ctx.revision;
        match dispatch_report(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            crate::world_runtime::DispatchContext::native(Arc::clone(&moved_ctx)),
            Vec::new(),
            None,
            None,
            false,
            crate::world_command_map::OP_RECONCILE,
            0,
            0,
            0,
        ) {
            DispatchVerdict::Applied { .. } => {}
            other => panic!("moved observation must apply, got {other:?}"),
        }
        assert!(
            session.engine_mut().retained_transfers().is_empty(),
            "native echo settles the away transfer"
        );
        // The main-thread drain claims the pending select, freeing the lane
        // for the next arm exactly like production. Foreground evidence is
        // unchanged since the away dispatch (same tick shape).
        lock_shared(&shared).select_pending.clear();
        lock_shared(&shared).select_busy = false;
        // Back: numbered 1 returns to the remembered home. The newer
        // switch supersedes the away intent (counted — no completion ever
        // released it in this lane) and binds its own with the genuine
        // home SID.
        handle_select_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 1 }),
            true,
        );
        let pending = lock_shared(&shared)
            .selection_focus_pending
            .clone()
            .expect("remembered-leaf return binds deferred focus");
        assert_eq!(
            lock_shared(&shared).diagnostics.focus_dropped_full,
            1,
            "unreleased away intent superseded by the newer switch"
        );
        // The bound op names a retained View transfer in the live session.
        let _transfer = session
            .engine_mut()
            .retained_transfers()
            .into_iter()
            .find(|target| {
                target.operation_id == pending.operation_id
                    && matches!(target.kind, TransferKind::View)
            })
            .expect("bound op retains its View transfer");
        // The expected SID is exactly the reply's live native binding for
        // the request scope — parsed, never guessed.
        let reply = session
            .sequencer()
            .last_reply()
            .expect("applied reply retained");
        let req = reply
            .focus_request
            .as_ref()
            .expect("reply carries the retained focus request");
        use tiler_core::world_report::FocusRequestCause;
        assert_eq!(req.cause, FocusRequestCause::ExplicitCommand);
        let binding = reply
            .workspaces
            .iter()
            .find(|row| row.output == req.output && row.id == req.workspace)
            .and_then(|row| row.native_binding.clone())
            .expect("reply publishes the live native binding");
        let expected: u64 = binding
            .strip_prefix("space-")
            .expect("space-<sid> vocabulary")
            .parse()
            .expect("numeric SID");
        assert_eq!(pending.expected_sid, expected);
        assert_eq!(
            pending.prior_focus.as_deref(),
            Some("4242_7"),
            "bind-time observed focus rides as the worker baseline"
        );
        assert_eq!(
            pending.prior_frontmost,
            Some(4242),
            "bind-time foreground rides as the stability baseline"
        );
        // The window is exactly the reply's correlated retained request.
        let seq: u64 = pending
            .operation_id
            .strip_prefix("op-")
            .expect("op-<seq> identity")
            .parse()
            .expect("numeric seq");
        assert_eq!(pending.command_seq, seq);
        assert_eq!(req.cmd_seq, Some(seq));
        assert_eq!(
            req.target,
            tiler_core::world_report::FocusTarget::Window(pending.window.clone())
        );
        assert_eq!(pending.focus_id, req.id);
        assert_eq!(pending.issued_revision, req.issued_revision);
        assert_eq!(pending.output, req.output);
        assert_eq!(pending.workspace, req.workspace);
        let after = req
            .after_shown
            .as_ref()
            .expect("selection request carries frozen afterShown");
        assert_eq!(after.op, pending.operation_id);
        assert_eq!(&pending.after_shown, after);
        // The away leg's superseded floor never blocks the newer bind.
        assert!(
            lock_shared(&shared).selection_focus_floor_seq <= seq,
            "floor tracks the binding command"
        );
    }

    struct FakeFocusBackend {
        fresh: Option<(u32, Option<u32>)>,
        post: Option<(u32, Option<u32>)>,
        reads: usize,
        dispatches: usize,
        completion: crate::runtime_types::AxCompletion,
    }

    impl crate::runtime_backend::AxBackend for FakeFocusBackend {
        fn apply_frame(
            &mut self,
            _cmd: &crate::runtime::FrameCommand,
        ) -> crate::runtime_types::AxCompletion {
            crate::runtime_types::AxCompletion::Failed {
                reason: "fake no frames".to_owned(),
            }
        }
        fn snapshot(&mut self) -> Result<Vec<crate::runtime::ObservedWindow>, String> {
            Ok(Vec::new())
        }
        fn selected_focus_evidence(&mut self) -> Option<(u32, Option<u32>)> {
            let value = if self.reads == 0 {
                self.fresh
            } else {
                self.post
            };
            self.reads += 1;
            value
        }
        fn dispatch_focus(
            &mut self,
            _cmd: &crate::runtime_types::FocusCommand,
        ) -> crate::runtime_types::AxCompletion {
            self.dispatches += 1;
            self.completion.clone()
        }
    }

    /// Genuine away-bind fixture for the retained-selection focus tests:
    /// Native config (arms the owner slot) plus the live owner app record
    /// (bind carries `Some` generation so the release matches it) with
    /// bind-time foreground evidence, then one observation bootstrap and
    /// one away select through the production producer (`handle_select_action_with`
    /// into `dispatch_report`, whose typed report enters core admission
    /// directly before the sequencer accepts). Returns the bound away state.
    #[allow(clippy::type_complexity)]
    fn selection_away_fixture() -> (
        WorldSession,
        RetainedCore,
        Arc<Mutex<Shared>>,
        Arc<Inbox>,
        Arc<Mutex<Vec<FocusRequest>>>,
        Arc<NativeContext>,
    ) {
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), retained_send_subject());
        lock_shared(&shared).config.topology_mode = crate::runtime_types::TopologyMode::Native;
        close_app(&shared, 4243, 1);
        lock_shared(&shared).focus_evidence = Some(crate::runtime_types::FocusEvidence {
            frontmost_pid: Some(4242),
            frontmost_bundle: None,
            ax_focus: None,
        });
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        assert_fixture_admitted(&session, &retained);
        handle_select_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 }),
            true,
        );
        (session, retained, shared, inbox, focus_queue, ctx)
    }

    /// Genuine arrival settle for one bound away select: the real claim
    /// drains through the scripted native row, the proven attempt stages
    /// through the production job arm, and the moved observation settles
    /// through the production dispatch path. Returns the away operation id
    /// plus the drain-verified arrival Space.
    fn drain_settle_away(
        session: &mut WorldSession,
        retained: &mut RetainedCore,
        shared: &Arc<Mutex<Shared>>,
        inbox: &Arc<Inbox>,
        focus_queue: &Arc<Mutex<Vec<FocusRequest>>>,
    ) -> (String, Option<SelectPhysical>) {
        use crate::workspace_select::{SelectGates, SelectionState, drain_claimed_select_with};
        use tiler_core::world_report::FrameSetter;
        let away = lock_shared(shared)
            .select_pending
            .front()
            .cloned()
            .expect("away select stored");
        let away_op = away.operation_id.clone().expect("operation rides");
        let target_output = away
            .select_target_output
            .clone()
            .map(tiler_core::directional::OutputId);
        let mut backend = FakeBackend::new(&[1, 277], 1, &[]);
        let mut state = SelectionState::default();
        let gates = SelectGates {
            session_unlocked: true,
            secure_active: false,
            lock_screen: false,
        };
        let moved = drain_claimed_select_with(&mut state, &mut backend, away, &gates, true)
            .expect("away drains to its binding");
        assert_eq!(
            (moved.pre, moved.post),
            (
                Some(SelectPhysical::Desktop(1)),
                Some(SelectPhysical::Desktop(277))
            )
        );
        process_job(
            EngineJob::ViewAttempt {
                operation_id: away_op.clone(),
                target_output,
                setter: FrameSetter::Accepted,
                pre: moved.pre,
                post: moved.post,
                baseline: moved.effect.baseline,
                post_member: moved.post_member,
            },
            session,
            retained,
            shared,
            inbox,
            focus_queue,
            8,
        );
        let moved_ctx = Arc::new(NativeContext {
            revision: 10,
            domains: vec![domain(1, false), domain(277, true)],
            skipped: Vec::new(),
            detached_spaces: std::collections::BTreeMap::new(),
        });
        lock_shared(shared).native_context = Some(Arc::clone(&moved_ctx));
        lock_shared(shared).topology_revision = moved_ctx.revision;
        match dispatch_report(
            session,
            retained,
            shared,
            inbox,
            focus_queue,
            8,
            crate::world_runtime::DispatchContext::native(Arc::clone(&moved_ctx)),
            Vec::new(),
            None,
            None,
            false,
            crate::world_command_map::OP_RECONCILE,
            0,
            0,
            0,
        ) {
            DispatchVerdict::Applied { .. } => {}
            other => panic!("moved observation must apply, got {other:?}"),
        }
        assert!(
            session.engine_mut().retained_transfers().is_empty(),
            "native echo settles the away transfer"
        );
        (away_op, moved.post)
    }

    struct RefusingFocusAx;

    impl crate::runtime_backend::AxBackendFactory for RefusingFocusAx {
        fn create(&self, _pid: u32) -> Result<Box<dyn crate::runtime_backend::AxBackend>, String> {
            Err("test stub creates nothing".to_owned())
        }
    }

    fn release_handle(
        shared: &Arc<Mutex<Shared>>,
        inbox: &Arc<Inbox>,
        focus_queue: &Arc<Mutex<Vec<FocusRequest>>>,
    ) -> crate::runtime::RuntimeHandle {
        crate::runtime::RuntimeHandle {
            shared: Arc::clone(shared),
            inbox: Arc::clone(inbox),
            focus_queue: Arc::clone(focus_queue),
            ax_factory: Arc::new(RefusingFocusAx),
            cursor_gate: Arc::new(CoreCursorGate::default()),
        }
    }

    /// Genuine skipped issuing plus two unchanged publications for the
    /// numbered away select: each report is built plus core-transacted
    /// through typed admission yet never accepted/consumed, so the adapter
    /// binds nothing while the core retains the identical focus request.
    /// Returns the core-issued frozen request. Shared by the latest-only
    /// and settled-parent proofs (exactly these two uses).
    fn skipped_issuing_identical(
        session: &mut WorldSession,
        retained: &mut RetainedCore,
        shared: &Arc<Mutex<Shared>>,
        ctx: &Arc<NativeContext>,
    ) -> tiler_core::world_report::FocusRequest {
        use crate::world_dispatch::typed_transact;
        let action = InputSemanticAction::WorkspaceSelect { index: 2 };
        let command = crate::world_command_map::select_command(&action, None)
            .expect("numbered select maps without an output hint");
        let clock_before = lock_shared(shared).clock.get();
        let cell_gen_before = lock_shared(shared).native_cell.generation();
        let issuing_req = {
            let ticket = session
                .sequencer()
                .try_begin_request(Some(command.clone()))
                .expect("flight opens for the skipped issuing");
            let report = build_dispatch_report(
                &mut *session,
                retained,
                &crate::world_runtime::DispatchContext::native(Arc::clone(ctx)),
                &[],
                ticket.observation_seq,
                ticket.request_seq,
                ticket.command_seq,
                ticket.command.clone(),
                None,
                &ticket.request_id,
            )
            .expect("skipped issuing builds");
            let outcome = typed_transact(&mut *session, &report);
            let reply = match outcome {
                WorldOutcome::Accepted(reply) | WorldOutcome::CommandConsumed(reply) => reply,
                WorldOutcome::Duplicate(reply) => reply,
                WorldOutcome::Rejected { kind, .. } => panic!("skipped issuing rejected: {kind}"),
            };
            let req = reply
                .focus_request
                .clone()
                .expect("issuing reply carries the retained focus request");
            session.sequencer().clear_flight();
            req
        };
        for _ in 0..2 {
            let ticket = session
                .sequencer()
                .try_begin_request(None)
                .expect("flight opens for a skipped unchanged publication");
            let report = build_dispatch_report(
                &mut *session,
                retained,
                &crate::world_runtime::DispatchContext::native(Arc::clone(ctx)),
                &[],
                ticket.observation_seq,
                ticket.request_seq,
                ticket.command_seq,
                ticket.command.clone(),
                None,
                &ticket.request_id,
            )
            .expect("skipped unchanged builds");
            let outcome = typed_transact(&mut *session, &report);
            let reply = match outcome {
                WorldOutcome::Accepted(reply) | WorldOutcome::CommandConsumed(reply) => reply,
                WorldOutcome::Duplicate(reply) => reply,
                WorldOutcome::Rejected { kind, .. } => {
                    panic!("skipped unchanged rejected: {kind}")
                }
            };
            let req = reply
                .focus_request
                .clone()
                .expect("unchanged reply retains the focus request");
            assert_eq!(
                req.id, issuing_req.id,
                "skipped unchanged keeps the identical core focus id"
            );
            assert_eq!(
                req.target, issuing_req.target,
                "skipped unchanged keeps the identical core focus target"
            );
            assert_eq!(
                req, issuing_req,
                "skipped unchanged re-emits the identical retained request"
            );
            session.sequencer().clear_flight();
        }
        assert_eq!(lock_shared(shared).clock.get(), clock_before);
        assert_eq!(
            lock_shared(shared).native_cell.generation(),
            cell_gen_before
        );
        issuing_req
    }

    /// Genuine latest dispatch binding the deferred away intent for
    /// 4243_9 through the real owner path (shared discarded-switch
    /// fixture): bootstrap, skipped identical issuing publication,
    /// then the first real dispatch binds the intent.
    #[allow(clippy::type_complexity)]
    fn discarded_switch_bound() -> (
        WorldSession,
        RetainedCore,
        Arc<Mutex<Shared>>,
        Arc<Inbox>,
        Arc<Mutex<Vec<FocusRequest>>>,
        Arc<NativeContext>,
        crate::runtime_shared::DeferredSelectionFocus,
    ) {
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), retained_send_subject());
        lock_shared(&shared).config.topology_mode = crate::runtime_types::TopologyMode::Native;
        close_app(&shared, 4243, 1);
        lock_shared(&shared).focus_evidence = Some(crate::runtime_types::FocusEvidence {
            frontmost_pid: Some(4242),
            frontmost_bundle: None,
            ax_focus: None,
        });
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        assert_fixture_admitted(&session, &retained);
        let _issuing_req = skipped_issuing_identical(&mut session, &mut retained, &shared, &ctx);
        match dispatch_report(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            crate::world_runtime::DispatchContext::native(Arc::clone(&ctx)),
            Vec::new(),
            None,
            None,
            false,
            crate::world_command_map::OP_RECONCILE,
            0,
            0,
            0,
        ) {
            DispatchVerdict::Applied { .. } => {}
            other => panic!("latest observation must apply, got {other:?}"),
        }
        let pending = lock_shared(&shared)
            .selection_focus_pending
            .clone()
            .expect("latest binds the deferred intent");
        assert_eq!(pending.window.0, "4243_9");
        (session, retained, shared, inbox, focus_queue, ctx, pending)
    }

    /// ToggleMaximize surfaces as the full-domain effective frame on
    /// the acted window (no state-target row in this lane).
    fn assert_shortcut_maximized_visible(reply: &tiler_core::world_report::WorldReplyV4) {
        let maximized_frame = |window: &str| {
            reply.windows.iter().any(|row| {
                row.lifetime.0 == window
                    && row.effective_frame.is_some_and(|frame| {
                        frame.x == 0 && frame.y == 25 && frame.w == 1440 && frame.h == 875
                    })
            })
        };
        assert!(
            maximized_frame("4242_7"),
            "shortcut acts on the visible window; windows: {:?} transfers: {:?} diagnostics: {:?}",
            reply
                .windows
                .iter()
                .map(|row| (
                    row.lifetime.0.as_str(),
                    row.allocation,
                    row.effective_frame,
                    row.frame_operation.clone(),
                    row.state.clone()
                ))
                .collect::<Vec<_>>(),
            reply.transfers,
            reply.diagnostics
        );
        assert!(
            !maximized_frame("4243_9"),
            "shortcut never acts on the discarded destination"
        );
    }

    #[test]
    fn discarded_switch_shortcut_in_same_report_acts_on_visible_window() {
        // Same-report variant: no ordinary observation retires the
        // discarded request first -- the shortcut's own dispatch
        // drains the terminal row at its build and acts in the same
        // report, so the implicit subject is already the visible
        // window when core resolves it.
        let (mut session, mut retained, shared, inbox, focus_queue, ctx, pending) =
            discarded_switch_bound();
        let handle = release_handle(&shared, &inbox, &focus_queue);
        assert!(handle.drop_selection_focus(Some(&pending.operation_id)));
        let visible_before = session
            .sequencer()
            .last_reply()
            .expect("bind reply retained")
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "4242_7")
            .and_then(|row| row.effective_frame);
        match dispatch_report(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            crate::world_runtime::DispatchContext::native(Arc::clone(&ctx)),
            Vec::new(),
            Some(tiler_core::world_report::WorldCommand::ToggleMaximize {
                window: tiler_core::directional::WindowSubject::CurrentFocus,
            }),
            None,
            false,
            crate::world_command_map::OP_RECONCILE,
            0,
            0,
            0,
        ) {
            DispatchVerdict::Applied { .. } => {}
            other => panic!("shortcut observation must apply, got {other:?}"),
        }
        let reply = session
            .sequencer()
            .last_reply()
            .expect("applied reply retained");
        assert_shortcut_maximized_visible(&reply);
        let visible_after = reply
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "4242_7")
            .and_then(|row| row.effective_frame);
        assert_ne!(
            visible_after, visible_before,
            "shortcut changed the visible window (it acted somewhere)"
        );
    }

    #[test]
    fn idle_discarded_switch_flushes_without_worker_reread_or_shortcut() {
        // Idle variant: the dropped switch changes no window state, so
        // a worker reread would stage nothing and core would never see
        // the terminal row. The discard must instead queue exactly one
        // engine reconcile (no native-cell reread wake); driving that
        // job through the real engine path drains the row with no
        // shortcut and no new observation, and the following shortcut
        // then acts on the visible window (retained PendingFocus
        // retired).
        let (mut session, mut retained, shared, inbox, focus_queue, ctx, pending) =
            discarded_switch_bound();
        lock_shared(&shared).engine_inbox = Some(Arc::clone(&inbox));
        let handle = release_handle(&shared, &inbox, &focus_queue);
        let cell_gen_before = lock_shared(&shared).native_cell.generation();
        assert!(handle.drop_selection_focus(Some(&pending.operation_id)));
        assert_eq!(
            lock_shared(&shared).native_cell.generation(),
            cell_gen_before,
            "discard queues no app-worker reread"
        );
        assert!(
            lock_shared(&shared).discarded_focus_feedback.is_some(),
            "terminal row staged for the engine drain"
        );
        // Exact-once, proven before any blocking receive: the discard
        // queued precisely one reconcile behind whatever prefix the
        // fixture already held, so the receives below are bounded by
        // that queued prefix and can never park on an empty inbox.
        {
            let queue = inbox.state.lock().expect("inbox mutex");
            let reconciles = queue
                .queue
                .iter()
                .filter(|job| matches!(job, EngineJob::DiscardedFocusReconcile))
                .count();
            assert_eq!(reconciles, 1, "discard queued exactly one reconcile job");
            assert!(
                !queue.queue.is_empty(),
                "queued prefix plus the reconcile is present to receive"
            );
        }
        // Real engine path: pull jobs in FIFO order (asserting the
        // queue is nonempty before each receive) and process each one
        // until the single reconcile has run.
        let stop = AtomicBool::new(false);
        let mut reconciled = 0;
        loop {
            assert!(
                !inbox.state.lock().expect("inbox mutex").queue.is_empty(),
                "a queued job backs every receive (never park idle)"
            );
            let job = inbox
                .recv(&stop)
                .expect("nonempty queue yields its head job");
            let is_reconcile = matches!(job, EngineJob::DiscardedFocusReconcile);
            process_job(
                job,
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
            if is_reconcile {
                reconciled += 1;
                break;
            }
        }
        assert_eq!(reconciled, 1, "exactly the discard reconcile ran");
        assert!(
            lock_shared(&shared).discarded_focus_feedback.is_none(),
            "idle reconcile drained the row with no shortcut or observation"
        );
        assert!(
            session.peek_close_feedback().is_none(),
            "reconcile report carried (not left staged) the terminal row"
        );
        // Core retired the retained focus request: an implicit shortcut
        // now resolves against the visible window, not the destination.
        match dispatch_report(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            crate::world_runtime::DispatchContext::native(Arc::clone(&ctx)),
            Vec::new(),
            Some(tiler_core::world_report::WorldCommand::ToggleMaximize {
                window: tiler_core::directional::WindowSubject::CurrentFocus,
            }),
            None,
            false,
            crate::world_command_map::OP_RECONCILE,
            0,
            0,
            0,
        ) {
            DispatchVerdict::Applied { .. } => {}
            other => panic!("shortcut observation must apply, got {other:?}"),
        }
        let reply = session
            .sequencer()
            .last_reply()
            .expect("applied reply retained");
        assert_shortcut_maximized_visible(&reply);
    }

    #[test]
    fn idle_discarded_switch_waits_for_native_context_after_invalidation() {
        // Topology loss between the discard and its reconcile job:
        // invalidation clears the native context but neither the
        // close epoch nor the staged row, so without the guard the
        // reconcile would dispatch a synthetic report carrying the
        // row against `space: 0`. The job must instead leave the row
        // seated (no dispatch, no requeue -> no retry loop) until a
        // genuine native report can carry it.
        let (mut session, mut retained, shared, inbox, focus_queue, ctx, pending) =
            discarded_switch_bound();
        lock_shared(&shared).engine_inbox = Some(Arc::clone(&inbox));
        let handle = release_handle(&shared, &inbox, &focus_queue);
        assert!(handle.drop_selection_focus(Some(&pending.operation_id)));
        assert!(
            lock_shared(&shared).discarded_focus_feedback.is_some(),
            "terminal row staged for the engine drain"
        );
        {
            let queue = inbox.state.lock().expect("inbox mutex");
            assert_eq!(
                queue
                    .queue
                    .iter()
                    .filter(|job| matches!(job, EngineJob::DiscardedFocusReconcile))
                    .count(),
                1,
                "discard queued exactly one reconcile job"
            );
        }
        let request_before = session
            .sequencer()
            .last_reply()
            .expect("bind reply retained")
            .focus_request
            .clone();
        assert!(
            request_before.is_some(),
            "bind reply retains the focus request"
        );
        handle.invalidate_topology();
        assert!(lock_shared(&shared).native_context.is_none());
        let stop = AtomicBool::new(false);
        assert!(
            !inbox.state.lock().expect("inbox mutex").queue.is_empty(),
            "queued reconcile backs the receive (never park idle)"
        );
        let job = inbox
            .recv(&stop)
            .expect("nonempty queue yields its head job");
        assert!(matches!(job, EngineJob::DiscardedFocusReconcile));
        process_job(
            job,
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert!(
            lock_shared(&shared).discarded_focus_feedback.is_some(),
            "row stays seated while native context is lost"
        );
        assert!(
            session.peek_close_feedback().is_none(),
            "no synthetic report staged the terminal row"
        );
        assert_eq!(
            session
                .sequencer()
                .last_reply()
                .expect("bind reply retained")
                .focus_request,
            request_before,
            "no synthetic dispatch consumed or retired the request"
        );
        assert!(
            inbox.state.lock().expect("inbox mutex").queue.is_empty(),
            "guarded job requeues nothing (no retry loop)"
        );
        // Recovery must come from the real topology publication, not a
        // hand-queued job: no tracked app remains whose worker could
        // rescue the row, so only `update_topology_with` queueing the
        // reconcile (same revision, after invalidation) can drain it.
        lock_shared(&shared).apps.clear();
        assert!(
            lock_shared(&shared).apps.is_empty(),
            "no tracked apps remain to rescue the seated row"
        );
        // Fullscreen recovery at the same revision derives a context
        // with no domains: it must queue nothing and leave the row
        // seated for a later normal publication.
        let revision = handle.update_topology_with(display_snapshot(false, ctx.revision), &|_| {
            Some(crate::ffi::SlsSpaceType::Fullscreen)
        });
        assert_eq!(revision, ctx.revision, "same-revision fullscreen recovery");
        assert!(
            lock_shared(&shared)
                .native_context
                .as_ref()
                .is_some_and(|recovered| recovered.domains.is_empty()),
            "fullscreen publication derives no domains"
        );
        assert!(
            lock_shared(&shared).discarded_focus_feedback.is_some(),
            "row stays seated while the recovered context has no domains"
        );
        assert_eq!(
            inbox
                .state
                .lock()
                .expect("inbox mutex")
                .queue
                .iter()
                .filter(|job| matches!(job, EngineJob::DiscardedFocusReconcile))
                .count(),
            0,
            "domain-less recovery queues no discarded-focus reconcile"
        );
        // Normal same-revision recovery queues exactly one reconcile
        // automatically; processing it drains the seated row.
        let revision = handle.update_topology_with(display_snapshot(false, ctx.revision), &|_| {
            Some(crate::ffi::SlsSpaceType::User)
        });
        assert_eq!(revision, ctx.revision, "same-revision normal recovery");
        assert!(
            lock_shared(&shared)
                .native_context
                .as_ref()
                .is_some_and(|recovered| !recovered.domains.is_empty()),
            "normal publication derives domains"
        );
        assert_eq!(
            inbox
                .state
                .lock()
                .expect("inbox mutex")
                .queue
                .iter()
                .filter(|job| matches!(job, EngineJob::DiscardedFocusReconcile))
                .count(),
            1,
            "recovery queued exactly one discarded-focus reconcile"
        );
        assert!(
            !inbox.state.lock().expect("inbox mutex").queue.is_empty(),
            "queued reconcile backs the receive (never park idle)"
        );
        let job = inbox
            .recv(&stop)
            .expect("nonempty queue yields its head job");
        assert!(matches!(job, EngineJob::DiscardedFocusReconcile));
        process_job(
            job,
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert!(
            lock_shared(&shared).discarded_focus_feedback.is_none(),
            "restored native context lets the reconcile drain the row"
        );
        assert!(session.peek_close_feedback().is_none());
    }

    #[test]
    fn known_none_prior_binds_lands_focuses_once_and_shortcut_acts_on_target() {
        // Known-no-focus baseline: the frontmost app has no focused
        // window (observed focus none but known, proving PID pinned),
        // so the switch bind must succeed with an empty prior-focus
        // baseline. The switch lands through the real drain, the
        // arrival capture releases exactly one focus command, the
        // real owner handler dispatches it exactly once, and the next
        // implicit shortcut acts on the landed window.
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), retained_send_subject());
        lock_shared(&shared).config.topology_mode = crate::runtime_types::TopologyMode::Native;
        close_app(&shared, 4243, 1);
        lock_shared(&shared).focus_evidence = Some(crate::runtime_types::FocusEvidence {
            frontmost_pid: Some(4242),
            frontmost_bundle: None,
            ax_focus: None,
        });
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        assert_fixture_admitted(&session, &retained);
        // The interim user state: frontmost app (4242) has no focused
        // window, proven by that PID, before the producer select
        // builds its issuing report.
        retained.observed_focus = None;
        retained.observed_focus_known = true;
        retained.observed_focus_proving_pid = Some(4242);
        let _issuing_req = skipped_issuing_identical(&mut session, &mut retained, &shared, &ctx);
        match dispatch_report(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            crate::world_runtime::DispatchContext::native(Arc::clone(&ctx)),
            Vec::new(),
            None,
            None,
            false,
            crate::world_command_map::OP_RECONCILE,
            0,
            0,
            0,
        ) {
            DispatchVerdict::Applied { .. } => {}
            other => panic!("latest observation must apply, got {other:?}"),
        }
        let pending = lock_shared(&shared)
            .selection_focus_pending
            .clone()
            .expect("known-none prior binds the deferred intent");
        assert_eq!(pending.window.0, "4243_9");
        assert_eq!(pending.prior_focus, None, "empty known prior baseline");
        assert_eq!(
            pending.prior_frontmost,
            Some(4242),
            "frontmost PID still required"
        );
        // Land the switch through the real drain + native echo.
        {
            let op = pending.operation_id.clone();
            let mut claim = ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 });
            bind_select_plan(
                &mut session,
                &ctx,
                &mut claim,
                &op,
                Some(pending.command_seq),
            );
            store_select_claim(&shared, claim, Some(&op));
        }
        let (settled_op, post) =
            drain_settle_away(&mut session, &mut retained, &shared, &inbox, &focus_queue);
        assert_eq!(settled_op, pending.operation_id);
        assert_eq!(post, Some(SelectPhysical::Desktop(277)));
        // Genuine arrival capture through the production mapper + apply:
        // stamps and releases exactly one focus command.
        let live_reply = session
            .sequencer()
            .last_reply()
            .expect("settle keeps the latest reply");
        let mut reads = Vec::new();
        for member in &pending.after_shown.members {
            let Some((mpid, mwid)) = crate::runtime_types::parse_window_id(&member.win.0) else {
                panic!("frozen member parses");
            };
            let live_sid = live_reply
                .workspaces
                .iter()
                .find(|ws| ws.output == member.out && ws.id == member.ws)
                .and_then(|ws| ws.native_binding.clone())
                .and_then(|binding| crate::workspace_select::parse_native_binding(binding.as_str()))
                .expect("latest publishes the live member binding");
            let frame = observed_or_desired_frame(&shared, &retained, mpid, mwid, &member.win.0)
                .expect("frozen member has readable live geometry");
            reads.push(crate::runtime_types::BracketRead {
                wid: mwid,
                owner_pid: Some(mpid),
                before_minimized: Some(false),
                before_hidden: Some(false),
                spaces: vec![live_sid],
                frame: Some(frame),
                after_minimized: Some(false),
                after_hidden: Some(false),
            });
        }
        let (obs_now, revision_now, context_generation) = {
            let guard = lock_shared(&shared);
            (
                guard.clock.get(),
                guard.topology_revision,
                guard.native_cell.generation(),
            )
        };
        let captures = crate::runtime_worker::capture_member_brackets(
            &reads,
            &pending.after_shown.members,
            4243,
            1,
            revision_now,
            obs_now,
            obs_now,
            context_generation,
            context_generation,
            &pending.focus_id,
            pending.issued_revision,
            &pending.adapter_incarnation,
            &pending.core_generation,
        );
        assert!(
            !captures.is_empty(),
            "genuine captures map for every member"
        );
        crate::world_dispatch::apply_arrival_capture(
            &mut session,
            &retained,
            &shared,
            &focus_queue,
            4243,
            1,
            &pending.focus_id,
            pending.issued_revision,
            &pending.adapter_incarnation,
            &pending.core_generation,
            obs_now,
            revision_now,
            context_generation,
            captures,
        );
        let queued = crate::runtime_shared::lock_focus(&focus_queue);
        assert_eq!(queued.len(), 1, "exactly one focus command releases");
        assert_eq!(queued[0].close_id, pending.focus_id);
        assert_eq!(queued[0].window, "4243_9");
        drop(queued);
        // Past the queue: take the released command from the owner slot
        // and run the real owner handler against a fake backend whose
        // fresh read still shows the bind-time frontmost app with no
        // focused window. Exactly one native dispatch must fire.
        let cmd = lock_shared(&shared)
            .apps
            .get(&4243)
            .and_then(|app| app.focus.take())
            .expect("owner slot carries the release");
        assert_eq!(cmd.window, "4243_9");
        let close = cmd.close.clone().expect("unified close route");
        assert_eq!(close.close_id, pending.focus_id);
        let revision_now = lock_shared(&shared).topology_revision;
        let mut fake = FakeFocusBackend {
            fresh: Some((4242, None)),
            post: Some((4243, Some(9))),
            reads: 0,
            dispatches: 0,
            completion: crate::runtime_types::AxCompletion::Applied {
                elapsed_ms: 3,
                readback_xywh: None,
            },
        };
        let job = crate::runtime_worker::handle_close_focus_command(
            &mut fake,
            &cmd,
            &close,
            4243,
            1,
            revision_now,
            &shared,
        );
        assert_eq!(fake.dispatches, 1, "owner dispatches exactly once");
        match &job {
            EngineJob::CloseFocusResult {
                disposition,
                pre,
                post,
                foreground_proven,
                close_id,
                target,
                issued_rev,
                ..
            } => {
                assert_eq!(
                    *disposition,
                    tiler_core::world_report::FocusDisposition::Called {
                        setter: tiler_core::world_report::FrameSetter::Accepted,
                        reason: tiler_core::world_report::VisibilityReason::Empty,
                    }
                );
                assert_eq!(*pre, None, "known-none baseline fires with empty pre");
                assert_eq!(
                    *post,
                    Some(tiler_core::directional::WindowId("4243_9".to_owned()))
                );
                assert!(*foreground_proven);
                assert_eq!(close_id, &pending.focus_id);
                assert_eq!(*issued_rev, pending.issued_revision);
                assert_eq!(target, &pending.window);
            }
            _ => panic!("expected CloseFocusResult"),
        }
        process_job(
            job,
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert_eq!(
            session.peek_close_feedback().expect("accepted stages").id,
            pending.focus_id
        );
        // The native setter landed: W is now the observed focused window.
        retained.observed_focus = Some(tiler_core::directional::WindowId("4243_9".to_owned()));
        retained.observed_focus_known = true;
        retained.observed_focus_proving_pid = None;
        // Next implicit shortcut acts on the landed window W.
        let moved_ctx = Arc::new(NativeContext {
            revision: 10,
            domains: vec![domain(1, false), domain(277, true)],
            skipped: Vec::new(),
            detached_spaces: std::collections::BTreeMap::new(),
        });
        match dispatch_report(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            9,
            crate::world_runtime::DispatchContext::native(moved_ctx),
            Vec::new(),
            Some(tiler_core::world_report::WorldCommand::ToggleMaximize {
                window: tiler_core::directional::WindowSubject::CurrentFocus,
            }),
            None,
            false,
            crate::world_command_map::OP_RECONCILE,
            0,
            0,
            0,
        ) {
            DispatchVerdict::Applied { .. } => {}
            other => panic!("shortcut observation must apply, got {other:?}"),
        }
        let reply = session
            .sequencer()
            .last_reply()
            .expect("applied reply retained");
        let maximized = |window: &str| {
            reply.windows.iter().any(|row| {
                row.lifetime.0 == window
                    && row.effective_frame.is_some_and(|frame| {
                        frame.x == 0 && frame.y == 25 && frame.w == 1440 && frame.h == 875
                    })
            })
        };
        assert!(
            maximized("4243_9"),
            "shortcut acts on landed W; windows: {:?} transfers: {:?} diagnostics: {:?}",
            reply
                .windows
                .iter()
                .map(|row| (row.lifetime.0.as_str(), row.effective_frame))
                .collect::<Vec<_>>(),
            reply.transfers,
            reply.diagnostics
        );
        assert!(
            !maximized("4242_7"),
            "shortcut never acts on the prior window"
        );
    }

    #[test]
    fn stale_epoch_store_discards_bound_intent_with_terminal_row() {
        // A claim stored under a superseded discard epoch revokes the
        // bound intent's authority: the intent is taken, never fires,
        // and its terminal row seats in the Shared slot.
        let (_session, _retained, shared, _inbox, _focus_queue, _ctx, pending) =
            discarded_switch_bound();
        let stale_epoch = lock_shared(&shared).select_actuator.discard_epoch() + 1;
        let mut claim = ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 });
        claim.operation_id = Some(pending.operation_id.clone());
        store_select_claim_at_epoch(
            &shared,
            claim,
            Some(&pending.operation_id),
            Some(stale_epoch),
        );
        assert!(
            lock_shared(&shared).selection_focus_pending.is_none(),
            "stale-epoch store takes the bound intent"
        );
        let (seated, reason) = lock_shared(&shared)
            .discarded_focus_feedback
            .clone()
            .expect("terminal row seated");
        assert_eq!(seated.focus_id, pending.focus_id);
        assert_eq!(
            reason,
            tiler_core::world_report::FocusNoCallReason::Superseded
        );
    }

    #[test]
    fn selection_focus_latest_only_releases_once_through_real_owner() {
        // Genuine latest-only proof: the producer select builds issuing plus
        // two unchanged reports as bytes and skips all three (never
        // dispatch_ticket/accept/consume), the first real dispatch binds the
        // deferred intent, a real owner arrival capture stamps it, the
        // production owner route dispatches the mocked setter exactly once
        // from the generated completion, and a target observation settles
        // the truthful feedback.
        use std::sync::atomic::AtomicBool;
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), retained_send_subject());
        lock_shared(&shared).config.topology_mode = crate::runtime_types::TopologyMode::Native;
        close_app(&shared, 4243, 1);
        lock_shared(&shared).focus_evidence = Some(crate::runtime_types::FocusEvidence {
            frontmost_pid: Some(4242),
            frontmost_bundle: None,
            ax_focus: None,
        });
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        assert_fixture_admitted(&session, &retained);
        let issuing_req = skipped_issuing_identical(&mut session, &mut retained, &shared, &ctx);
        assert!(
            lock_shared(&shared).selection_focus_pending.is_none(),
            "skipped publications bind nothing"
        );
        assert!(crate::runtime_shared::lock_focus(&focus_queue).is_empty());
        assert_eq!(lock_shared(&shared).diagnostics.focus_dispatched, 0);
        // First latest delivery: the only publication that ever runs the
        // production accept/consume path (observation-only, no new command).
        match dispatch_report(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            crate::world_runtime::DispatchContext::native(Arc::clone(&ctx)),
            Vec::new(),
            None,
            None,
            false,
            crate::world_command_map::OP_RECONCILE,
            0,
            0,
            0,
        ) {
            DispatchVerdict::Applied { .. } => {}
            other => panic!("latest observation must apply, got {other:?}"),
        }
        // Production claim store for the bound operation so the drain below
        // settles the core-issued parent transfer.
        {
            let pending = lock_shared(&shared)
                .selection_focus_pending
                .clone()
                .expect("latest binds the deferred intent");
            let op = pending.operation_id.clone();
            let mut claim = ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 });
            bind_select_plan(
                &mut session,
                &ctx,
                &mut claim,
                &op,
                Some(pending.command_seq),
            );
            store_select_claim(&shared, claim, Some(&op));
        }
        let away_op = lock_shared(&shared)
            .select_pending
            .front()
            .cloned()
            .expect("away select stored")
            .operation_id
            .expect("operation rides");
        let pending = lock_shared(&shared)
            .selection_focus_pending
            .clone()
            .expect("first dispatch binds the deferred intent");
        assert_eq!(pending.operation_id, away_op);
        assert_eq!(pending.window.0, "4243_9");
        assert_eq!(pending.after_shown.op, away_op);
        assert_eq!(pending.adapter_incarnation, session.incarnation());
        assert_eq!(
            pending.core_generation,
            session.sequencer().bound_generation()
        );
        assert_eq!(lock_shared(&shared).topology_revision, ctx.revision);
        let reply = session
            .sequencer()
            .last_reply()
            .expect("applied reply retained");
        let req = reply
            .focus_request
            .as_ref()
            .expect("reply carries the retained focus request");
        assert_eq!(req.id, pending.focus_id);
        assert_eq!(
            req.target,
            tiler_core::world_report::FocusTarget::Window(pending.window.clone())
        );
        assert_eq!(
            req.id, issuing_req.id,
            "latest delivers the identical core-issued focus id"
        );
        assert_eq!(
            req.target, issuing_req.target,
            "latest delivers the identical core-issued focus target"
        );
        assert_eq!(
            req, &issuing_req,
            "latest delivers the identical core-issued request"
        );
        assert!(reply.based_on_observation_seq >= pending.after_shown.obs);
        // Genuine arrival settle through the real drain plus native echo.
        let (settled_op, post) =
            drain_settle_away(&mut session, &mut retained, &shared, &inbox, &focus_queue);
        assert_eq!(settled_op, away_op);
        assert_eq!(post, Some(SelectPhysical::Desktop(277)));
        // Mock applies the actual produced layout frames, then the
        // production scoped-observation handler observes that mock native
        // geometry so the roster-observed live rects match the frozen
        // actual layout rects for the exact-frame gate. No direct roster
        // mutation: the production `ScopedObservation` path converges the
        // roster, then dispatches the genuine reconciling report.
        {
            let desired = lock_shared(&shared).last_desired.clone();
            let by_window: std::collections::BTreeMap<String, (i32, i32, i32, i32)> = desired
                .into_iter()
                .map(|row| (row.window, (row.x, row.y, row.w, row.h)))
                .collect();
            let live_reply_now = session
                .sequencer()
                .last_reply()
                .expect("settle keeps the latest reply");
            let mut per_pid: std::collections::BTreeMap<u32, Vec<crate::runtime::ObservedWindow>> =
                std::collections::BTreeMap::new();
            let mut meta_per_pid: std::collections::BTreeMap<
                u32,
                Vec<crate::runtime_types::ScopedWindowMeta>,
            > = std::collections::BTreeMap::new();
            for member in &pending.after_shown.members {
                let Some((mpid, mwid)) = crate::runtime_types::parse_window_id(&member.win.0)
                else {
                    panic!("frozen member parses");
                };
                let live_sid = live_reply_now
                    .workspaces
                    .iter()
                    .find(|ws| ws.output == member.out && ws.id == member.ws)
                    .and_then(|ws| ws.native_binding.clone())
                    .and_then(|binding| {
                        crate::workspace_select::parse_native_binding(binding.as_str())
                    })
                    .expect("latest publishes the live member binding");
                let (x, y, w, h) =
                    desired_or_observed_frame(&by_window, &retained, mpid, mwid, &member.win.0)
                        .expect("produced layout carries the frozen geometry");
                per_pid
                    .entry(mpid)
                    .or_default()
                    .push(crate::runtime::ObservedWindow {
                        wid: mwid,
                        x,
                        y,
                        w,
                        h,
                        floating: false,
                        fullscreen: false,
                        hints: WindowSizeHints::none(),
                    });
                meta_per_pid.entry(mpid).or_default().push(
                    crate::runtime_types::ScopedWindowMeta {
                        wid: mwid,
                        spaces: vec![live_sid],
                        fullscreen: false,
                        minimized: false,
                        hidden: false,
                        role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
                        subrole: Some(crate::classifier::SUBROLE_STANDARD.to_owned()),
                        modal: Some(false),
                        resizable: Some(true),
                        layer: Some(0),
                        app_id: Some("com.example.app".to_owned()),
                        activation_policy: Some(
                            tiler_core::world_report::ActivationPolicy::Regular,
                        ),
                    },
                );
            }
            for (mpid, windows) in per_pid {
                let meta = meta_per_pid.remove(&mpid).unwrap_or_default();
                let wids: Vec<u32> = windows.iter().map(|w| w.wid).collect();
                let (generation, seq_last, revision) = {
                    let guard = lock_shared(&shared);
                    let app = guard.apps.get(&mpid).expect("capture owner stays live");
                    (
                        app.generation,
                        retained
                            .apps
                            .get(&mpid)
                            .map(|app| app.seq_last)
                            .unwrap_or(0),
                        guard.topology_revision,
                    )
                };
                process_job(
                    EngineJob::ScopedObservation {
                        pid: mpid,
                        generation,
                        seq: seq_last + 1,
                        snapshot: crate::runtime_types::ScopedBackendSnapshot {
                            windows,
                            focused_wid: None,
                            focus_cg_owned: false,
                            focus_evidence: None,
                            sys_focus: None,
                            global_focus: None,
                            meta,
                            excluded: 0,
                            excluded_reasons: Vec::new(),
                            cg_complete: true,
                            cg_owner_wids: wids,
                            cg_alive: Vec::new(),
                            revision,
                        },

                        trace_id: 0,
                        intake_us: 0,
                        enqueue_us: 0,
                    },
                    &mut session,
                    &mut retained,
                    &shared,
                    &inbox,
                    &focus_queue,
                    8,
                );
            }
        }
        // Real owner arrival capture for every frozen member, through the
        // production worker/engine path.
        struct LocalCaptureBackend {
            reads: Vec<crate::runtime_types::BracketRead>,
        }
        impl crate::runtime_backend::AxBackend for LocalCaptureBackend {
            fn apply_frame(
                &mut self,
                _cmd: &crate::runtime::FrameCommand,
            ) -> crate::runtime_types::AxCompletion {
                crate::runtime_types::AxCompletion::Failed {
                    reason: "capture gate never actuates".to_owned(),
                }
            }
            fn snapshot(&mut self) -> Result<Vec<crate::runtime::ObservedWindow>, String> {
                Ok(Vec::new())
            }
            fn capture_brackets(&mut self, wids: &[u32]) -> Vec<crate::runtime_types::BracketRead> {
                self.reads
                    .iter()
                    .filter(|read| wids.contains(&read.wid))
                    .cloned()
                    .collect()
            }
        }
        let live_reply = session
            .sequencer()
            .last_reply()
            .expect("settle keeps the latest reply");
        let mut reads = Vec::new();
        for member in &pending.after_shown.members {
            let Some((mpid, mwid)) = crate::runtime_types::parse_window_id(&member.win.0) else {
                panic!("frozen member parses");
            };
            let live_sid = live_reply
                .workspaces
                .iter()
                .find(|ws| ws.output == member.out && ws.id == member.ws)
                .and_then(|ws| ws.native_binding.clone())
                .and_then(|binding| crate::workspace_select::parse_native_binding(binding.as_str()))
                .expect("latest publishes the live member binding");
            let frame = observed_or_desired_frame(&shared, &retained, mpid, mwid, &member.win.0)
                .expect("frozen member has readable live geometry");
            reads.push(crate::runtime_types::BracketRead {
                wid: mwid,
                owner_pid: Some(mpid),
                before_minimized: Some(false),
                before_hidden: Some(false),
                spaces: vec![live_sid],
                frame: Some(frame),
                after_minimized: Some(false),
                after_hidden: Some(false),
            });
        }
        let capture_inbox = Arc::new(Inbox::new(16));
        let cell = lock_shared(&shared).native_cell.clone();
        let mut last_attempt: Option<ArrivalCaptureAttemptKey> = None;
        let mut pids: Vec<u32> = reads
            .iter()
            .filter_map(|read| read.owner_pid)
            .collect::<std::collections::BTreeSet<u32>>()
            .into_iter()
            .collect();
        pids.sort();
        let mut notified = 0;
        for pid in pids {
            let generation = lock_shared(&shared)
                .apps
                .get(&pid)
                .map(|record| record.generation)
                .expect("capture owner stays live");
            let mut backend = LocalCaptureBackend {
                reads: reads.clone(),
            };
            if crate::runtime_worker::maybe_send_arrival_capture(
                &mut backend,
                pid,
                generation,
                &shared,
                &cell,
                &capture_inbox,
                &mut last_attempt,
            ) {
                notified += 1;
            }
        }
        assert!(notified > 0, "worker owes at least one genuine capture");
        for _ in 0..notified {
            let stop = AtomicBool::new(false);
            let job = capture_inbox.recv(&stop).expect("capture queued");
            process_job(
                job,
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
        }
        let stamped = lock_shared(&shared)
            .selection_focus_pending
            .clone()
            .expect("capture keeps the intent for release");
        let stamp = stamped.proven_stamp.expect("capture stamps the intent");
        {
            let guard = lock_shared(&shared);
            assert_eq!(stamp.obs, guard.clock.get());
            assert_eq!(stamp.revision, guard.topology_revision);
            assert_eq!(stamp.context_generation, guard.native_cell.generation());
        }
        for member in &pending.after_shown.members {
            assert!(
                lock_shared(&shared)
                    .arrival_captures
                    .contains_key(&member.win.0),
                "every frozen member retains a genuine capture"
            );
        }
        // Arrival capture auto-releases by design (apply_arrival_capture ->
        // reevaluate_selection_release): the bound intent stays with
        // owner_queued set until the real owner result retires it, so the
        // drain-verified callback below must report NoPending, never a
        // second release.
        {
            let auto = lock_shared(&shared)
                .selection_focus_pending
                .clone()
                .expect("auto-release keeps the intent bound");
            assert!(auto.owner_queued, "auto-release marks the intent queued");
            assert_eq!(auto.operation_id, away_op);
            assert_eq!(auto.focus_id, pending.focus_id);
            assert!(
                auto.proven_stamp.is_some(),
                "auto-release keeps the proven stamp"
            );
        }
        {
            let queued = crate::runtime_shared::lock_focus(&focus_queue);
            assert_eq!(queued.len(), 1, "auto-release queues exactly once");
            assert_eq!((queued[0].pid, queued[0].wid), (4243, 9));
            assert_eq!(queued[0].generation, 1);
        }
        // Duplicate drain-verified callback reports NoPending instead of a
        // second release; the queued intent stays bound for the owner leg.
        let handle = release_handle(&shared, &inbox, &focus_queue);
        assert_eq!(
            handle.release_selection_focus(Some(&away_op), post, Some(4242)),
            crate::world_dispatch::SelectionFocusRelease::NoPending
        );
        assert!(
            lock_shared(&shared).selection_focus_pending.is_some(),
            "duplicate never retires the queued intent"
        );
        assert_eq!(
            crate::runtime_shared::lock_focus(&focus_queue).len(),
            1,
            "duplicate queues nothing more"
        );
        let cmd = lock_shared(&shared)
            .apps
            .get(&4243)
            .and_then(|app| app.focus.take())
            .expect("owner slot carries the release");
        assert_eq!(cmd.window, "4243_9");
        let close = cmd.close.clone().expect("unified close route");
        assert_eq!(close.close_id, pending.focus_id);
        assert_eq!(close.issued_revision, pending.issued_revision);
        // Actual mocked owner setter plus its generated completion.
        let revision = lock_shared(&shared).topology_revision;
        let mut fake = FakeFocusBackend {
            fresh: Some((4242, Some(7))),
            post: Some((4243, Some(9))),
            reads: 0,
            dispatches: 0,
            completion: crate::runtime_types::AxCompletion::Applied {
                elapsed_ms: 3,
                readback_xywh: None,
            },
        };
        let job = crate::runtime_worker::handle_close_focus_command(
            &mut fake, &cmd, &close, 4243, 1, revision, &shared,
        );
        assert_eq!(fake.dispatches, 1, "owner dispatches exactly once");
        assert_eq!(fake.reads, 2, "fresh baseline plus post read");
        match &job {
            EngineJob::CloseFocusResult {
                disposition,
                pre,
                post,
                foreground_proven,
                close_id,
                target,
                issued_rev,
                ..
            } => {
                assert_eq!(
                    *disposition,
                    tiler_core::world_report::FocusDisposition::Called {
                        setter: tiler_core::world_report::FrameSetter::Accepted,
                        reason: tiler_core::world_report::VisibilityReason::Empty,
                    }
                );
                assert_eq!(
                    *pre,
                    Some(tiler_core::directional::WindowId("4242_7".to_owned()))
                );
                assert_eq!(
                    *post,
                    Some(tiler_core::directional::WindowId("4243_9".to_owned()))
                );
                assert!(*foreground_proven);
                assert_eq!(close_id, &pending.focus_id);
                assert_eq!(*issued_rev, pending.issued_revision);
                assert_eq!(*target, pending.window);
            }
            _ => panic!("expected CloseFocusResult"),
        }
        process_job(
            job,
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert_eq!(
            session.peek_close_feedback().expect("accepted stages").id,
            pending.focus_id
        );
        // The staged row is truthful generated feedback: exact stamp plus
        // the full frozen arrival set with valid visible rows. This row
        // alone never settles the core (Accepted/Proven retains until
        // target equality); the genuine target observation below does.
        {
            let staged = session
                .peek_close_feedback()
                .expect("accepted stages")
                .clone();
            assert_eq!(staged.target, Some(pending.window.clone()));
            assert_eq!(staged.revision, pending.issued_revision);
            assert_eq!(staged.post, Some(pending.window.clone()));
            assert!(staged.foreground_proven);
            let mut frozen: Vec<String> = pending
                .after_shown
                .members
                .iter()
                .map(|m| m.win.0.clone())
                .collect();
            frozen.sort();
            let mut arrived: Vec<String> =
                staged.arrival.iter().map(|b| b.window.0.clone()).collect();
            arrived.sort();
            assert_eq!(
                arrived, frozen,
                "generated feedback covers the full frozen set"
            );
            assert!(
                !staged.arrival.is_empty(),
                "generated feedback carries valid rows"
            );
            for bracket in &staged.arrival {
                assert!(
                    bracket.before.visibility.visible == Some(true)
                        && bracket.before.lifetime_matched == Some(true),
                    "arrival before leg is valid"
                );
                assert!(
                    bracket.after.visibility.visible == Some(true)
                        && bracket.after.lifetime_matched == Some(true),
                    "arrival after leg is valid"
                );
            }
        }
        // Genuine target observation through the production ScopedObservation
        // path: the owner thread reports the target focused with full
        // workspace+AX+CG agreement on the current domain, so the engine
        // promotes `retained.observed_focus` to the target (the
        // CloseFocusResult handler above never touches observed focus; only
        // this observation does). Its inner dispatch then drains the staged
        // row with `focused_global == target`, which is what actually
        // clears the core pending request via target equality.
        lock_shared(&shared).focus_evidence = Some(crate::runtime_types::FocusEvidence {
            frontmost_pid: Some(4243),
            frontmost_bundle: None,
            ax_focus: None,
        });
        {
            let live_reply = session
                .sequencer()
                .last_reply()
                .expect("settle keeps the latest reply")
                .clone();
            let desired = lock_shared(&shared).last_desired.clone();
            let by_window: std::collections::BTreeMap<String, (i32, i32, i32, i32)> = desired
                .into_iter()
                .map(|row| (row.window, (row.x, row.y, row.w, row.h)))
                .collect();
            let mut windows = Vec::new();
            let mut meta = Vec::new();
            for member in &pending.after_shown.members {
                let Some((mpid, mwid)) = crate::runtime_types::parse_window_id(&member.win.0)
                else {
                    panic!("frozen member parses");
                };
                if mpid != 4243 {
                    continue;
                }
                let live_sid = live_reply
                    .workspaces
                    .iter()
                    .find(|ws| ws.output == member.out && ws.id == member.ws)
                    .and_then(|ws| ws.native_binding.clone())
                    .and_then(|binding| {
                        crate::workspace_select::parse_native_binding(binding.as_str())
                    })
                    .expect("latest publishes the live member binding");
                let (x, y, w, h) =
                    desired_or_observed_frame(&by_window, &retained, mpid, mwid, &member.win.0)
                        .expect("frozen member has readable live geometry");
                windows.push(crate::runtime::ObservedWindow {
                    wid: mwid,
                    x,
                    y,
                    w,
                    h,
                    floating: false,
                    fullscreen: false,
                    hints: WindowSizeHints::none(),
                });
                meta.push(crate::runtime_types::ScopedWindowMeta {
                    wid: mwid,
                    spaces: vec![live_sid],
                    fullscreen: false,
                    minimized: false,
                    hidden: false,
                    role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
                    subrole: Some(crate::classifier::SUBROLE_STANDARD.to_owned()),
                    modal: Some(false),
                    resizable: Some(true),
                    layer: Some(0),
                    app_id: Some("com.example.app".to_owned()),
                    activation_policy: Some(tiler_core::world_report::ActivationPolicy::Regular),
                });
            }
            assert!(!windows.is_empty(), "target owner holds frozen members");
            let wids: Vec<u32> = windows.iter().map(|w| w.wid).collect();
            assert!(wids.contains(&9), "target wid rides the frozen owner set");
            let (generation, seq_last, revision) = {
                let guard = lock_shared(&shared);
                let generation = guard
                    .apps
                    .get(&4243)
                    .expect("capture owner stays live")
                    .generation;
                let seq_last = retained
                    .apps
                    .get(&4243)
                    .map(|app| app.seq_last)
                    .unwrap_or(0);
                (generation, seq_last, guard.topology_revision)
            };
            process_job(
                EngineJob::ScopedObservation {
                    pid: 4243,
                    generation,
                    seq: seq_last + 1,
                    snapshot: crate::runtime_types::ScopedBackendSnapshot {
                        windows,
                        focused_wid: Some(9),
                        focus_cg_owned: true,
                        focus_evidence: Some(crate::runtime_types::FocusEvidence {
                            frontmost_pid: Some(4243),
                            frontmost_bundle: None,
                            ax_focus: Some((4243, Some(9))),
                        }),
                        sys_focus: Some((4243, Some(9))),
                        global_focus: Some((4243, 9)),
                        meta,
                        excluded: 0,
                        excluded_reasons: Vec::new(),
                        cg_complete: true,
                        cg_owner_wids: wids,
                        cg_alive: Vec::new(),
                        revision,
                    },

                    trace_id: 0,
                    intake_us: 0,
                    enqueue_us: 0,
                },
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
        }
        assert_eq!(
            retained.observed_focus,
            Some(pending.window.clone()),
            "target observation promotes the observed focus"
        );
        assert!(
            session
                .sequencer()
                .last_reply()
                .expect("settlement keeps the latest reply")
                .focus_request
                .is_none(),
            "target equality clears the core pending request"
        );
        assert!(
            session.peek_close_feedback().is_none(),
            "target observation settles the staged feedback"
        );
        assert!(
            lock_shared(&shared).selection_focus_pending.is_none(),
            "completion retires the intent"
        );
        assert_eq!(
            handle.release_selection_focus(Some(&away_op), post, Some(4242)),
            crate::world_dispatch::SelectionFocusRelease::NoPending
        );
        assert!(
            lock_shared(&shared)
                .apps
                .get(&4243)
                .and_then(|app| app.focus.take())
                .is_none(),
            "duplicate latest carries no new command"
        );
        // The terminal owner completion retires its outbox row: a consumed
        // round leaves the bounded queue empty instead of leaking one row.
        assert_eq!(crate::runtime_shared::lock_focus(&focus_queue).len(), 0);
        assert_eq!(fake.dispatches, 1);
        assert!(session.peek_close_feedback().is_none());
    }

    #[test]
    fn selection_focus_settled_parent_releases_from_latest_arrival_proof() {
        // Genuine settled-parent proof: skipped issuing plus two unchanged
        // core replies retain the identical frozen request, the parent View
        // settles core-side (truthful staged attempt plus a skipped moved
        // report) BEFORE the first adapter focus dispatch, the first latest
        // then delivers the identical request with no parent transfer and
        // releases immediately from the latest (no old callback/ticket), the
        // mocked owner dispatches exactly once from the generated
        // completion, and a genuine target observation settles the core.
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), retained_send_subject());
        lock_shared(&shared).config.topology_mode = crate::runtime_types::TopologyMode::Native;
        close_app(&shared, 4243, 1);
        lock_shared(&shared).focus_evidence = Some(crate::runtime_types::FocusEvidence {
            frontmost_pid: Some(4242),
            frontmost_bundle: None,
            ax_focus: None,
        });
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        assert_fixture_admitted(&session, &retained);
        let issuing_req = skipped_issuing_identical(&mut session, &mut retained, &shared, &ctx);
        // No prior adapter binding, outbox row, or owner dispatch: the
        // skipped publications bind nothing core-side visible here.
        assert!(
            lock_shared(&shared).selection_focus_pending.is_none(),
            "skipped publications bind nothing"
        );
        assert!(crate::runtime_shared::lock_focus(&focus_queue).is_empty());
        assert_eq!(lock_shared(&shared).diagnostics.focus_dispatched, 0);
        assert!(lock_shared(&shared).select_pending.is_empty());
        assert!(lock_shared(&shared).arrival_captures.is_empty());
        // Parent View operation minted core-side by the skipped issuing.
        let parent_op = {
            let views: Vec<String> = session
                .engine_mut()
                .retained_transfers()
                .into_iter()
                .filter(|t| matches!(t.kind, tiler_core::world_report::TransferKind::View))
                .map(|t| t.operation_id)
                .collect();
            assert_eq!(views.len(), 1, "skipped issuing mints one parent View");
            views.into_iter().next().expect("parent View rides")
        };
        // Truthful settle SIDs read from the fixture contexts: pre/baseline
        // is the bootstrap current, post is the moved current.
        let pre_sid = ctx.domains.iter().find(|d| d.current).map(|d| d.space);
        assert_eq!(pre_sid, Some(1));
        let moved_ctx = Arc::new(NativeContext {
            revision: 10,
            domains: vec![domain(1, false), domain(277, true)],
            skipped: Vec::new(),
            detached_spaces: std::collections::BTreeMap::new(),
        });
        let post_sid = moved_ctx
            .domains
            .iter()
            .find(|d| d.current)
            .map(|d| d.space);
        assert_eq!(post_sid, Some(277));
        // Stage the proven raw attempt through the production job arm.
        process_job(
            EngineJob::ViewAttempt {
                operation_id: parent_op.clone(),
                target_output: Some(output()),
                setter: tiler_core::world_report::FrameSetter::Accepted,
                pre: pre_sid.map(SelectPhysical::Desktop),
                post: post_sid.map(SelectPhysical::Desktop),
                baseline: pre_sid.map(SelectPhysical::Desktop),
                post_member: None,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        // Publish the moved native truth exactly like the main-thread pump
        // before the settling report, then settle core-side via a skipped
        // moved report (typed core admission, never accepted/consumed, so
        // the adapter still binds nothing).
        lock_shared(&shared).native_context = Some(Arc::clone(&moved_ctx));
        lock_shared(&shared).topology_revision = moved_ctx.revision;
        crate::runtime_core::note_dispatch_context(&mut retained, &moved_ctx);
        {
            use crate::world_dispatch::typed_transact;
            let ticket = session
                .sequencer()
                .try_begin_request(None)
                .expect("flight opens for the skipped settle");
            let report = build_dispatch_report(
                &mut session,
                &retained,
                &crate::world_runtime::DispatchContext::native(Arc::clone(&moved_ctx)),
                &[],
                ticket.observation_seq,
                ticket.request_seq,
                ticket.command_seq,
                ticket.command.clone(),
                None,
                &ticket.request_id,
            )
            .expect("skipped settle builds");
            let outcome = typed_transact(&mut session, &report);
            let reply = match outcome {
                WorldOutcome::Accepted(reply) | WorldOutcome::CommandConsumed(reply) => reply,
                WorldOutcome::Duplicate(reply) => reply,
                WorldOutcome::Rejected { kind, .. } => panic!("skipped settle rejected: {kind}"),
            };
            let req = reply
                .focus_request
                .clone()
                .expect("settle reply keeps the frozen focus request");
            assert_eq!(
                req, issuing_req,
                "parent settle keeps the identical frozen request"
            );
            assert!(
                reply.transfers.iter().all(|t| t.operation_id != parent_op),
                "settle reply carries no parent transfer row"
            );
            session.sequencer().clear_flight();
        }
        assert!(
            session.engine_mut().retained_transfers().is_empty(),
            "truthful echo settles the parent core-side"
        );
        // Still no adapter binding, outbox row, or owner dispatch after the
        // core-side settle: the first latest below is the first consumer.
        assert!(
            lock_shared(&shared).selection_focus_pending.is_none(),
            "core settle binds nothing adapter-side"
        );
        assert!(crate::runtime_shared::lock_focus(&focus_queue).is_empty());
        assert_eq!(lock_shared(&shared).diagnostics.focus_dispatched, 0);
        assert!(lock_shared(&shared).select_pending.is_empty());
        // First latest delivery: the only publication that ever runs the
        // production accept/consume path (observation-only, no new command),
        // now over the moved native truth with the parent already settled.
        match dispatch_report(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            crate::world_runtime::DispatchContext::native(Arc::clone(&moved_ctx)),
            Vec::new(),
            None,
            None,
            false,
            crate::world_command_map::OP_RECONCILE,
            0,
            0,
            0,
        ) {
            DispatchVerdict::Applied { .. } => {}
            other => panic!("settled latest observation must apply, got {other:?}"),
        }
        let pending = lock_shared(&shared)
            .selection_focus_pending
            .clone()
            .expect("settled latest binds the deferred intent");
        assert_eq!(pending.operation_id, parent_op);
        assert_eq!(pending.window.0, "4243_9");
        assert_eq!(pending.after_shown.op, parent_op);
        assert_eq!(pending.adapter_incarnation, session.incarnation());
        assert_eq!(
            pending.core_generation,
            session.sequencer().bound_generation()
        );
        assert_eq!(lock_shared(&shared).topology_revision, moved_ctx.revision);
        // The settled latest binds but defers: the frozen proof still needs
        // the arrival-capture legs, so no release yet (never an early
        // dispatch on unproven arrival).
        assert!(
            !pending.owner_queued,
            "settled latest defers until the arrival capture stamps it"
        );
        assert!(
            pending.proven_stamp.is_none(),
            "deferred bind stays unstamped"
        );
        assert_eq!(
            lock_shared(&shared).selection_focus_floor_seq,
            pending.command_seq
        );
        let reply = session
            .sequencer()
            .last_reply()
            .expect("applied reply retained");
        let req = reply
            .focus_request
            .as_ref()
            .expect("reply carries the retained focus request");
        assert_eq!(
            req.id, issuing_req.id,
            "settled latest delivers the identical core focus id"
        );
        assert_eq!(
            req.target, issuing_req.target,
            "settled latest delivers the identical core focus target"
        );
        assert_eq!(
            req, &issuing_req,
            "settled latest delivers the identical core-issued request"
        );
        assert_eq!(req.id, pending.focus_id);
        assert_eq!(
            req.target,
            tiler_core::world_report::FocusTarget::Window(pending.window.clone())
        );
        assert!(
            session.engine_mut().retained_transfers().is_empty(),
            "first latest retains no parent View transfer"
        );
        assert!(
            reply.transfers.iter().all(|t| t.operation_id != parent_op),
            "first latest carries no parent transfer row"
        );
        assert!(
            !reply.windows.is_empty(),
            "production reply proves strictly"
        );
        assert!(reply.based_on_observation_seq >= pending.after_shown.obs);
        // No old callback, ticket, or claim: the adapter never stored a
        // select plan, the outbox stays empty, and the owner never
        // dispatched — the unstamped intent cannot release early.
        assert!(
            lock_shared(&shared).select_pending.is_empty(),
            "deferred latest stores no select claim"
        );
        assert!(crate::runtime_shared::lock_focus(&focus_queue).is_empty());
        assert_eq!(lock_shared(&shared).diagnostics.focus_dispatched, 0);
        let handle = release_handle(&shared, &inbox, &focus_queue);
        assert_eq!(
            handle.release_selection_focus(
                Some(&parent_op),
                post_sid.map(SelectPhysical::Desktop),
                Some(4242),
            ),
            crate::world_dispatch::SelectionFocusRelease::Deferred,
            "unstamped intent never releases early"
        );
        assert_eq!(lock_shared(&shared).diagnostics.focus_dispatched, 0);
        // Mock applies the actual produced layout frames, then the
        // production scoped-observation handler observes that mock native
        // geometry so the roster-observed live rects match the frozen
        // actual layout rects for the exact-frame gate. No direct roster
        // mutation: the production `ScopedObservation` path converges the
        // roster, then dispatches the genuine reconciling report.
        {
            let desired = lock_shared(&shared).last_desired.clone();
            let by_window: std::collections::BTreeMap<String, (i32, i32, i32, i32)> = desired
                .into_iter()
                .map(|row| (row.window, (row.x, row.y, row.w, row.h)))
                .collect();
            let live_reply_now = session
                .sequencer()
                .last_reply()
                .expect("latest keeps the reply");
            let mut per_pid: std::collections::BTreeMap<u32, Vec<crate::runtime::ObservedWindow>> =
                std::collections::BTreeMap::new();
            let mut meta_per_pid: std::collections::BTreeMap<
                u32,
                Vec<crate::runtime_types::ScopedWindowMeta>,
            > = std::collections::BTreeMap::new();
            for member in &pending.after_shown.members {
                let Some((mpid, mwid)) = crate::runtime_types::parse_window_id(&member.win.0)
                else {
                    panic!("frozen member parses");
                };
                let live_sid = live_reply_now
                    .workspaces
                    .iter()
                    .find(|ws| ws.output == member.out && ws.id == member.ws)
                    .and_then(|ws| ws.native_binding.clone())
                    .and_then(|binding| {
                        crate::workspace_select::parse_native_binding(binding.as_str())
                    })
                    .expect("latest publishes the live member binding");
                let (x, y, w, h) =
                    desired_or_observed_frame(&by_window, &retained, mpid, mwid, &member.win.0)
                        .expect("produced layout carries the frozen geometry");
                per_pid
                    .entry(mpid)
                    .or_default()
                    .push(crate::runtime::ObservedWindow {
                        wid: mwid,
                        x,
                        y,
                        w,
                        h,
                        floating: false,
                        fullscreen: false,
                        hints: WindowSizeHints::none(),
                    });
                meta_per_pid.entry(mpid).or_default().push(
                    crate::runtime_types::ScopedWindowMeta {
                        wid: mwid,
                        spaces: vec![live_sid],
                        fullscreen: false,
                        minimized: false,
                        hidden: false,
                        role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
                        subrole: Some(crate::classifier::SUBROLE_STANDARD.to_owned()),
                        modal: Some(false),
                        resizable: Some(true),
                        layer: Some(0),
                        app_id: Some("com.example.app".to_owned()),
                        activation_policy: Some(
                            tiler_core::world_report::ActivationPolicy::Regular,
                        ),
                    },
                );
            }
            for (mpid, windows) in per_pid {
                let meta = meta_per_pid.remove(&mpid).unwrap_or_default();
                let wids: Vec<u32> = windows.iter().map(|w| w.wid).collect();
                let (generation, seq_last, revision) = {
                    let guard = lock_shared(&shared);
                    let app = guard.apps.get(&mpid).expect("capture owner stays live");
                    (
                        app.generation,
                        retained
                            .apps
                            .get(&mpid)
                            .map(|app| app.seq_last)
                            .unwrap_or(0),
                        guard.topology_revision,
                    )
                };
                process_job(
                    EngineJob::ScopedObservation {
                        pid: mpid,
                        generation,
                        seq: seq_last + 1,
                        snapshot: crate::runtime_types::ScopedBackendSnapshot {
                            windows,
                            focused_wid: None,
                            focus_cg_owned: false,
                            focus_evidence: None,
                            sys_focus: None,
                            global_focus: None,
                            meta,
                            excluded: 0,
                            excluded_reasons: Vec::new(),
                            cg_complete: true,
                            cg_owner_wids: wids,
                            cg_alive: Vec::new(),
                            revision,
                        },

                        trace_id: 0,
                        intake_us: 0,
                        enqueue_us: 0,
                    },
                    &mut session,
                    &mut retained,
                    &shared,
                    &inbox,
                    &focus_queue,
                    8,
                );
            }
        }
        // Real owner arrival capture for every frozen member, through the
        // production worker/engine path. The capture stamps the deferred
        // intent; the same-id reevaluation against the settled latest then
        // releases exactly once (no drain callback exists on this path).
        use std::sync::atomic::AtomicBool;
        struct SettledCaptureBackend {
            reads: Vec<crate::runtime_types::BracketRead>,
        }
        impl crate::runtime_backend::AxBackend for SettledCaptureBackend {
            fn apply_frame(
                &mut self,
                _cmd: &crate::runtime::FrameCommand,
            ) -> crate::runtime_types::AxCompletion {
                crate::runtime_types::AxCompletion::Failed {
                    reason: "capture gate never actuates".to_owned(),
                }
            }
            fn snapshot(&mut self) -> Result<Vec<crate::runtime::ObservedWindow>, String> {
                Ok(Vec::new())
            }
            fn capture_brackets(&mut self, wids: &[u32]) -> Vec<crate::runtime_types::BracketRead> {
                self.reads
                    .iter()
                    .filter(|read| wids.contains(&read.wid))
                    .cloned()
                    .collect()
            }
        }
        let live_reply = session
            .sequencer()
            .last_reply()
            .expect("convergence keeps the latest reply")
            .clone();
        let mut reads = Vec::new();
        for member in &pending.after_shown.members {
            let Some((mpid, mwid)) = crate::runtime_types::parse_window_id(&member.win.0) else {
                panic!("frozen member parses");
            };
            let live_sid = live_reply
                .workspaces
                .iter()
                .find(|ws| ws.output == member.out && ws.id == member.ws)
                .and_then(|ws| ws.native_binding.clone())
                .and_then(|binding| crate::workspace_select::parse_native_binding(binding.as_str()))
                .expect("latest publishes the live member binding");
            let frame = observed_or_desired_frame(&shared, &retained, mpid, mwid, &member.win.0)
                .expect("converged roster carries the frozen geometry");
            reads.push(crate::runtime_types::BracketRead {
                wid: mwid,
                owner_pid: Some(mpid),
                before_minimized: Some(false),
                before_hidden: Some(false),
                spaces: vec![live_sid],
                frame: Some(frame),
                after_minimized: Some(false),
                after_hidden: Some(false),
            });
        }
        let capture_inbox = Arc::new(Inbox::new(16));
        let cell = lock_shared(&shared).native_cell.clone();
        let mut last_attempt: Option<ArrivalCaptureAttemptKey> = None;
        let mut pids: Vec<u32> = reads
            .iter()
            .filter_map(|read| read.owner_pid)
            .collect::<std::collections::BTreeSet<u32>>()
            .into_iter()
            .collect();
        pids.sort();
        let mut notified = 0;
        for pid in pids {
            let generation = lock_shared(&shared)
                .apps
                .get(&pid)
                .map(|record| record.generation)
                .expect("capture owner stays live");
            let mut backend = SettledCaptureBackend {
                reads: reads.clone(),
            };
            if crate::runtime_worker::maybe_send_arrival_capture(
                &mut backend,
                pid,
                generation,
                &shared,
                &cell,
                &capture_inbox,
                &mut last_attempt,
            ) {
                notified += 1;
            }
        }
        assert!(notified > 0, "worker owes at least one genuine capture");
        for _ in 0..notified {
            let stop = AtomicBool::new(false);
            let job = capture_inbox.recv(&stop).expect("capture queued");
            process_job(
                job,
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
        }
        // Arrival capture auto-releases by design: the bound intent stays
        // with owner_queued set until the real owner result retires it, so
        // any old-callback duplicate below must report NoPending.
        {
            let auto = lock_shared(&shared)
                .selection_focus_pending
                .clone()
                .expect("capture keeps the intent bound for release");
            assert!(auto.owner_queued, "capture auto-releases the intent");
            assert_eq!(auto.operation_id, parent_op);
            assert_eq!(auto.focus_id, pending.focus_id);
            assert!(auto.proven_stamp.is_some(), "capture stamps the intent");
        }
        {
            let queued = crate::runtime_shared::lock_focus(&focus_queue);
            assert_eq!(queued.len(), 1, "capture release queues exactly once");
            assert_eq!((queued[0].pid, queued[0].wid), (4243, 9));
            assert_eq!(queued[0].generation, 1);
        }
        assert_eq!(lock_shared(&shared).diagnostics.focus_dispatched, 2);
        assert_eq!(
            handle.release_selection_focus(
                Some(&parent_op),
                post_sid.map(SelectPhysical::Desktop),
                Some(4242),
            ),
            crate::world_dispatch::SelectionFocusRelease::NoPending,
            "old callback never duplicates the capture release"
        );
        assert_eq!(lock_shared(&shared).diagnostics.focus_dispatched, 2);
        let cmd = lock_shared(&shared)
            .apps
            .get(&4243)
            .and_then(|app| app.focus.take())
            .expect("owner slot carries the release");
        assert_eq!(cmd.window, "4243_9");
        assert_eq!(
            lock_shared(&shared).selection_focus_floor_seq,
            pending.command_seq
        );
        let close = cmd.close.clone().expect("unified close route");
        assert_eq!(close.close_id, pending.focus_id);
        assert_eq!(close.issued_revision, pending.issued_revision);
        assert_eq!(
            close.after_shown.as_ref().map(|a| a.op.as_str()),
            Some(parent_op.as_str())
        );
        assert_eq!(
            lock_shared(&shared)
                .close_focus_current
                .as_ref()
                .map(|e| e.id.clone()),
            Some(pending.focus_id.clone())
        );
        // Actual mocked owner setter plus its generated completion.
        let revision = lock_shared(&shared).topology_revision;
        let mut fake = FakeFocusBackend {
            fresh: Some((4242, Some(7))),
            post: Some((4243, Some(9))),
            reads: 0,
            dispatches: 0,
            completion: crate::runtime_types::AxCompletion::Applied {
                elapsed_ms: 3,
                readback_xywh: None,
            },
        };
        let job = crate::runtime_worker::handle_close_focus_command(
            &mut fake, &cmd, &close, 4243, 1, revision, &shared,
        );
        assert_eq!(fake.dispatches, 1, "owner dispatches exactly once");
        assert_eq!(fake.reads, 2, "fresh baseline plus post read");
        match &job {
            EngineJob::CloseFocusResult {
                disposition,
                pre,
                post,
                foreground_proven,
                close_id,
                target,
                issued_rev,
                ..
            } => {
                assert_eq!(
                    *disposition,
                    tiler_core::world_report::FocusDisposition::Called {
                        setter: tiler_core::world_report::FrameSetter::Accepted,
                        reason: tiler_core::world_report::VisibilityReason::Empty,
                    }
                );
                assert_eq!(
                    *pre,
                    Some(tiler_core::directional::WindowId("4242_7".to_owned()))
                );
                assert_eq!(
                    *post,
                    Some(tiler_core::directional::WindowId("4243_9".to_owned()))
                );
                assert!(*foreground_proven);
                assert_eq!(close_id, &pending.focus_id);
                assert_eq!(*issued_rev, pending.issued_revision);
                assert_eq!(*target, pending.window);
            }
            _ => panic!("expected CloseFocusResult"),
        }
        process_job(
            job,
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert_eq!(
            session.peek_close_feedback().expect("accepted stages").id,
            pending.focus_id
        );
        // The staged row is truthful generated feedback: exact stamp plus
        // the full frozen arrival set with valid visible rows. This row
        // alone never settles the core (Accepted/Proven retains until
        // target equality); the genuine target observation below does.
        {
            let staged = session
                .peek_close_feedback()
                .expect("accepted stages")
                .clone();
            assert_eq!(staged.target, Some(pending.window.clone()));
            assert_eq!(staged.revision, pending.issued_revision);
            assert_eq!(staged.post, Some(pending.window.clone()));
            assert!(staged.foreground_proven);
            let mut frozen: Vec<String> = pending
                .after_shown
                .members
                .iter()
                .map(|m| m.win.0.clone())
                .collect();
            frozen.sort();
            let mut arrived: Vec<String> =
                staged.arrival.iter().map(|b| b.window.0.clone()).collect();
            arrived.sort();
            assert_eq!(
                arrived, frozen,
                "generated feedback covers the full frozen set"
            );
            assert!(
                !staged.arrival.is_empty(),
                "generated feedback carries valid rows"
            );
            for bracket in &staged.arrival {
                assert!(
                    bracket.before.visibility.visible == Some(true)
                        && bracket.before.lifetime_matched == Some(true),
                    "arrival before leg is valid"
                );
                assert!(
                    bracket.after.visibility.visible == Some(true)
                        && bracket.after.lifetime_matched == Some(true),
                    "arrival after leg is valid"
                );
            }
        }
        // Genuine target observation through the production ScopedObservation
        // path: the owner thread reports the target focused with full
        // workspace+AX+CG agreement on the current domain, so the engine
        // promotes `retained.observed_focus` to the target (the
        // CloseFocusResult handler above never touches observed focus; only
        // this observation does). Its inner dispatch then drains the staged
        // row with `focused_global == target`, which is what actually
        // clears the core pending request via target equality.
        lock_shared(&shared).focus_evidence = Some(crate::runtime_types::FocusEvidence {
            frontmost_pid: Some(4243),
            frontmost_bundle: None,
            ax_focus: None,
        });
        {
            let live_reply = session
                .sequencer()
                .last_reply()
                .expect("settle keeps the latest reply")
                .clone();
            let desired = lock_shared(&shared).last_desired.clone();
            let by_window: std::collections::BTreeMap<String, (i32, i32, i32, i32)> = desired
                .into_iter()
                .map(|row| (row.window, (row.x, row.y, row.w, row.h)))
                .collect();
            let mut windows = Vec::new();
            let mut meta = Vec::new();
            for member in &pending.after_shown.members {
                let Some((mpid, mwid)) = crate::runtime_types::parse_window_id(&member.win.0)
                else {
                    panic!("frozen member parses");
                };
                if mpid != 4243 {
                    continue;
                }
                let live_sid = live_reply
                    .workspaces
                    .iter()
                    .find(|ws| ws.output == member.out && ws.id == member.ws)
                    .and_then(|ws| ws.native_binding.clone())
                    .and_then(|binding| {
                        crate::workspace_select::parse_native_binding(binding.as_str())
                    })
                    .expect("latest publishes the live member binding");
                let (x, y, w, h) =
                    desired_or_observed_frame(&by_window, &retained, mpid, mwid, &member.win.0)
                        .expect("frozen member has readable live geometry");
                windows.push(crate::runtime::ObservedWindow {
                    wid: mwid,
                    x,
                    y,
                    w,
                    h,
                    floating: false,
                    fullscreen: false,
                    hints: WindowSizeHints::none(),
                });
                meta.push(crate::runtime_types::ScopedWindowMeta {
                    wid: mwid,
                    spaces: vec![live_sid],
                    fullscreen: false,
                    minimized: false,
                    hidden: false,
                    role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
                    subrole: Some(crate::classifier::SUBROLE_STANDARD.to_owned()),
                    modal: Some(false),
                    resizable: Some(true),
                    layer: Some(0),
                    app_id: Some("com.example.app".to_owned()),
                    activation_policy: Some(tiler_core::world_report::ActivationPolicy::Regular),
                });
            }
            assert!(!windows.is_empty(), "target owner holds frozen members");
            let wids: Vec<u32> = windows.iter().map(|w| w.wid).collect();
            assert!(wids.contains(&9), "target wid rides the frozen owner set");
            let (generation, seq_last, revision) = {
                let guard = lock_shared(&shared);
                let generation = guard
                    .apps
                    .get(&4243)
                    .expect("capture owner stays live")
                    .generation;
                let seq_last = retained
                    .apps
                    .get(&4243)
                    .map(|app| app.seq_last)
                    .unwrap_or(0);
                (generation, seq_last, guard.topology_revision)
            };
            process_job(
                EngineJob::ScopedObservation {
                    pid: 4243,
                    generation,
                    seq: seq_last + 1,
                    snapshot: crate::runtime_types::ScopedBackendSnapshot {
                        windows,
                        focused_wid: Some(9),
                        focus_cg_owned: true,
                        focus_evidence: Some(crate::runtime_types::FocusEvidence {
                            frontmost_pid: Some(4243),
                            frontmost_bundle: None,
                            ax_focus: Some((4243, Some(9))),
                        }),
                        sys_focus: Some((4243, Some(9))),
                        global_focus: Some((4243, 9)),
                        meta,
                        excluded: 0,
                        excluded_reasons: Vec::new(),
                        cg_complete: true,
                        cg_owner_wids: wids,
                        cg_alive: Vec::new(),
                        revision,
                    },

                    trace_id: 0,
                    intake_us: 0,
                    enqueue_us: 0,
                },
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
        }
        assert_eq!(
            retained.observed_focus,
            Some(pending.window.clone()),
            "target observation promotes the observed focus"
        );
        assert!(
            session
                .sequencer()
                .last_reply()
                .expect("settlement keeps the latest reply")
                .focus_request
                .is_none(),
            "target equality clears the core pending request"
        );
        assert!(
            session.peek_close_feedback().is_none(),
            "target observation settles the staged feedback"
        );
        assert!(
            lock_shared(&shared).selection_focus_pending.is_none(),
            "completion retires the intent"
        );
        assert_eq!(
            handle.release_selection_focus(
                Some(&parent_op),
                post_sid.map(SelectPhysical::Desktop),
                Some(4242),
            ),
            crate::world_dispatch::SelectionFocusRelease::NoPending
        );
        assert!(
            lock_shared(&shared)
                .apps
                .get(&4243)
                .and_then(|app| app.focus.take())
                .is_none(),
            "duplicate latest carries no new command"
        );
        // The terminal owner completion retires its outbox row: a consumed
        // round leaves the bounded queue empty instead of leaking one row.
        assert_eq!(crate::runtime_shared::lock_focus(&focus_queue).len(), 0);
        assert_eq!(fake.dispatches, 1);
        assert!(session.peek_close_feedback().is_none());
    }

    #[test]
    fn selection_focus_frozen_late_admission_excluded() {
        // Frozen-set exclusion: the away intent proves its frozen projection
        // through the genuine production legs (scoped-geometry convergence
        // plus an owner arrival capture with same-id auto-release), releases
        // exactly once, actuates once through the mocked owner while
        // current, and settles on the genuine target observation. A
        // genuinely late-admitted fixed-size window (absent from the frozen
        // members) arrives WHILE the old request is still pending — before
        // the capture stamps it — and is then excluded: the core admits it
        // as an automatic float whose birth spends without emitting, so it
        // mints no new request, arms no new queue row, no new slot
        // command, and no staged feedback, while the frozen set stays
        // byte-identical and the capture plus generated feedback cover
        // only the original set. The capture below reads ONLY the frozen
        // members.
        use std::sync::atomic::AtomicBool;
        let (mut session, mut retained, shared, inbox, focus_queue, _ctx) =
            selection_away_fixture();
        let (away_op, post) =
            drain_settle_away(&mut session, &mut retained, &shared, &inbox, &focus_queue);
        let pending = lock_shared(&shared)
            .selection_focus_pending
            .clone()
            .expect("away binds the deferred intent");
        assert_eq!(pending.operation_id, away_op);
        // Mock applies the actual produced layout frames, then the
        // production scoped-observation handler observes that mock native
        // geometry so the roster-observed live rects match the frozen
        // actual layout rects for the exact-frame gate. No direct roster
        // mutation: the production `ScopedObservation` path converges the
        // roster, then dispatches the genuine reconciling report.
        {
            let desired = lock_shared(&shared).last_desired.clone();
            let by_window: std::collections::BTreeMap<String, (i32, i32, i32, i32)> = desired
                .into_iter()
                .map(|row| (row.window, (row.x, row.y, row.w, row.h)))
                .collect();
            let live_reply_now = session
                .sequencer()
                .last_reply()
                .expect("settle keeps the latest reply");
            let mut per_pid: std::collections::BTreeMap<u32, Vec<crate::runtime::ObservedWindow>> =
                std::collections::BTreeMap::new();
            let mut meta_per_pid: std::collections::BTreeMap<
                u32,
                Vec<crate::runtime_types::ScopedWindowMeta>,
            > = std::collections::BTreeMap::new();
            for member in &pending.after_shown.members {
                let Some((mpid, mwid)) = crate::runtime_types::parse_window_id(&member.win.0)
                else {
                    panic!("frozen member parses");
                };
                let live_sid = live_reply_now
                    .workspaces
                    .iter()
                    .find(|ws| ws.output == member.out && ws.id == member.ws)
                    .and_then(|ws| ws.native_binding.clone())
                    .and_then(|binding| {
                        crate::workspace_select::parse_native_binding(binding.as_str())
                    })
                    .expect("latest publishes the live member binding");
                let (x, y, w, h) =
                    desired_or_observed_frame(&by_window, &retained, mpid, mwid, &member.win.0)
                        .expect("produced layout carries the frozen geometry");
                per_pid
                    .entry(mpid)
                    .or_default()
                    .push(crate::runtime::ObservedWindow {
                        wid: mwid,
                        x,
                        y,
                        w,
                        h,
                        floating: false,
                        fullscreen: false,
                        hints: WindowSizeHints::none(),
                    });
                meta_per_pid.entry(mpid).or_default().push(
                    crate::runtime_types::ScopedWindowMeta {
                        wid: mwid,
                        spaces: vec![live_sid],
                        fullscreen: false,
                        minimized: false,
                        hidden: false,
                        role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
                        subrole: Some(crate::classifier::SUBROLE_STANDARD.to_owned()),
                        modal: Some(false),
                        resizable: Some(true),
                        layer: Some(0),
                        app_id: Some("com.example.app".to_owned()),
                        activation_policy: Some(
                            tiler_core::world_report::ActivationPolicy::Regular,
                        ),
                    },
                );
            }
            for (mpid, windows) in per_pid {
                let meta = meta_per_pid.remove(&mpid).unwrap_or_default();
                let wids: Vec<u32> = windows.iter().map(|w| w.wid).collect();
                let (generation, seq_last, revision) = {
                    let guard = lock_shared(&shared);
                    let app = guard.apps.get(&mpid).expect("capture owner stays live");
                    (
                        app.generation,
                        retained
                            .apps
                            .get(&mpid)
                            .map(|app| app.seq_last)
                            .unwrap_or(0),
                        guard.topology_revision,
                    )
                };
                process_job(
                    EngineJob::ScopedObservation {
                        pid: mpid,
                        generation,
                        seq: seq_last + 1,
                        snapshot: crate::runtime_types::ScopedBackendSnapshot {
                            windows,
                            focused_wid: None,
                            focus_cg_owned: false,
                            focus_evidence: None,
                            sys_focus: None,
                            global_focus: None,
                            meta,
                            excluded: 0,
                            excluded_reasons: Vec::new(),
                            cg_complete: true,
                            cg_owner_wids: wids,
                            cg_alive: Vec::new(),
                            revision,
                        },

                        trace_id: 0,
                        intake_us: 0,
                        enqueue_us: 0,
                    },
                    &mut session,
                    &mut retained,
                    &shared,
                    &inbox,
                    &focus_queue,
                    8,
                );
            }
        }
        // Late fixed-size newcomer admitted WHILE the old request is still
        // pending (before the capture stamps it): window 10 rides plain
        // with fixed-equal hints on the arrival Space through the genuine
        // scoped-observation plus production-dispatch path. The core admits
        // it as an automatic float whose birth spends without emitting, so
        // the old core request survives under its own id and the adapter
        // intent keeps its frozen set byte-identical.
        let focus_before = session
            .sequencer()
            .last_reply()
            .expect("settle keeps the latest reply")
            .focus_request
            .clone();
        assert_eq!(
            focus_before.as_ref().map(|req| req.id.as_str()),
            Some("focus-2"),
            "old explicit request still current while pending"
        );
        {
            let live_reply = session
                .sequencer()
                .last_reply()
                .expect("settle keeps the latest reply")
                .clone();
            let desired = lock_shared(&shared).last_desired.clone();
            let by_window: std::collections::BTreeMap<String, (i32, i32, i32, i32)> = desired
                .into_iter()
                .map(|row| (row.window, (row.x, row.y, row.w, row.h)))
                .collect();
            let live_sid = pending
                .after_shown
                .members
                .iter()
                .find_map(|member| {
                    let (mpid, _) = crate::runtime_types::parse_window_id(&member.win.0)?;
                    if mpid != 4243 {
                        return None;
                    }
                    live_reply
                        .workspaces
                        .iter()
                        .find(|ws| ws.output == member.out && ws.id == member.ws)
                        .and_then(|ws| ws.native_binding.clone())
                        .and_then(|binding| {
                            crate::workspace_select::parse_native_binding(binding.as_str())
                        })
                })
                .expect("latest publishes the live arrival binding");
            let (x, y, w, h) = by_window
                .get("4243_9")
                .copied()
                .expect("produced layout carries the frozen target geometry");
            let windows = vec![
                crate::runtime::ObservedWindow {
                    wid: 9,
                    x,
                    y,
                    w,
                    h,
                    floating: false,
                    fullscreen: false,
                    hints: WindowSizeHints::none(),
                },
                crate::runtime::ObservedWindow {
                    wid: 10,
                    x: 100,
                    y: 100,
                    w: 800,
                    h: 600,
                    floating: false,
                    fullscreen: false,
                    hints: WindowSizeHints {
                        min_w: Some(800),
                        min_h: Some(600),
                        max_w: Some(800),
                        max_h: Some(600),
                    },
                },
            ];
            let meta = vec![
                crate::runtime_types::ScopedWindowMeta {
                    wid: 9,
                    spaces: vec![live_sid],
                    fullscreen: false,
                    minimized: false,
                    hidden: false,
                    role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
                    subrole: Some(crate::classifier::SUBROLE_STANDARD.to_owned()),
                    modal: Some(false),
                    resizable: Some(true),
                    layer: Some(0),
                    app_id: Some("com.example.app".to_owned()),
                    activation_policy: Some(tiler_core::world_report::ActivationPolicy::Regular),
                },
                crate::runtime_types::ScopedWindowMeta {
                    wid: 10,
                    spaces: vec![live_sid],
                    fullscreen: false,
                    minimized: false,
                    hidden: false,
                    role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
                    subrole: Some(crate::classifier::SUBROLE_STANDARD.to_owned()),
                    modal: Some(false),
                    resizable: Some(false),
                    layer: Some(0),
                    app_id: Some("com.example.app".to_owned()),
                    activation_policy: Some(tiler_core::world_report::ActivationPolicy::Regular),
                },
            ];
            let (generation, seq_last, revision) = {
                let guard = lock_shared(&shared);
                (
                    guard
                        .apps
                        .get(&4243)
                        .expect("admission owner stays live")
                        .generation,
                    retained
                        .apps
                        .get(&4243)
                        .map(|app| app.seq_last)
                        .unwrap_or(0),
                    guard.topology_revision,
                )
            };
            process_job(
                EngineJob::ScopedObservation {
                    pid: 4243,
                    generation,
                    seq: seq_last + 1,
                    snapshot: crate::runtime_types::ScopedBackendSnapshot {
                        windows,
                        focused_wid: None,
                        focus_cg_owned: false,
                        focus_evidence: None,
                        sys_focus: None,
                        global_focus: None,
                        meta,
                        excluded: 0,
                        excluded_reasons: Vec::new(),
                        cg_complete: true,
                        cg_owner_wids: vec![9, 10],
                        cg_alive: Vec::new(),
                        revision,
                    },

                    trace_id: 0,
                    intake_us: 0,
                    enqueue_us: 0,
                },
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
        }
        // Order + pending-identity fence: the newcomer is already admitted
        // (latest roster AND latest reply) while the old request is still
        // pending under its original id with its frozen set untouched.
        assert!(
            retained
                .apps
                .get(&4243)
                .and_then(|app| app.roster.get(&10))
                .is_some(),
            "fixed newcomer admitted to the latest roster while pending"
        );
        assert!(
            session
                .sequencer()
                .last_reply()
                .expect("admission publishes")
                .windows
                .iter()
                .any(|row| row.lifetime.0 == "4243_10" && row.floating),
            "fixed newcomer rides the latest reply as an automatic float"
        );
        {
            let focus_after = session
                .sequencer()
                .last_reply()
                .expect("admission publishes")
                .focus_request
                .clone();
            assert_eq!(
                focus_after.as_ref().map(|req| req.id.clone()),
                focus_before.as_ref().map(|req| req.id.clone()),
                "withheld birth mints nothing: the old request id survives"
            );
            assert_eq!(
                focus_after.as_ref().map(|req| req
                    .target
                    .window_id()
                    .expect("window focus target")
                    .0
                    .clone()),
                Some("4243_9".to_owned()),
                "old target undisturbed by the fixed newcomer"
            );
        }
        {
            let current = lock_shared(&shared)
                .selection_focus_pending
                .clone()
                .expect("newcomer never cancels the bound intent");
            assert_eq!(current.operation_id, away_op, "same pending operation");
            assert_eq!(current.focus_id, pending.focus_id, "same pending request");
            assert_eq!(
                current.after_shown.members, pending.after_shown.members,
                "frozen set byte-identical despite the live newcomer"
            );
            assert!(
                !current
                    .after_shown
                    .members
                    .iter()
                    .any(|m| m.win.0 == "4243_10"),
                "late member excluded from the frozen set"
            );
        }
        assert!(
            crate::runtime_shared::lock_focus(&focus_queue).is_empty(),
            "withheld birth dispatches nothing new"
        );
        assert!(
            lock_shared(&shared)
                .apps
                .get(&4243)
                .and_then(|app| app.focus.take())
                .is_none(),
            "withheld birth arms no slot command"
        );
        assert!(
            session.peek_close_feedback().is_none(),
            "withheld birth stages no feedback"
        );
        // Real owner arrival capture for every frozen member, through the
        // production worker/engine path. The reads cover ONLY the frozen
        // members (never the pending-admitted fixed newcomer above, which
        // the release below must not need).
        struct LocalCaptureBackend {
            reads: Vec<crate::runtime_types::BracketRead>,
        }
        impl crate::runtime_backend::AxBackend for LocalCaptureBackend {
            fn apply_frame(
                &mut self,
                _cmd: &crate::runtime::FrameCommand,
            ) -> crate::runtime_types::AxCompletion {
                crate::runtime_types::AxCompletion::Failed {
                    reason: "capture gate never actuates".to_owned(),
                }
            }
            fn snapshot(&mut self) -> Result<Vec<crate::runtime::ObservedWindow>, String> {
                Ok(Vec::new())
            }
            fn capture_brackets(&mut self, wids: &[u32]) -> Vec<crate::runtime_types::BracketRead> {
                self.reads
                    .iter()
                    .filter(|read| wids.contains(&read.wid))
                    .cloned()
                    .collect()
            }
        }
        let live_reply = session
            .sequencer()
            .last_reply()
            .expect("settle keeps the latest reply");
        let mut reads = Vec::new();
        for member in &pending.after_shown.members {
            let Some((mpid, mwid)) = crate::runtime_types::parse_window_id(&member.win.0) else {
                panic!("frozen member parses");
            };
            let live_sid = live_reply
                .workspaces
                .iter()
                .find(|ws| ws.output == member.out && ws.id == member.ws)
                .and_then(|ws| ws.native_binding.clone())
                .and_then(|binding| crate::workspace_select::parse_native_binding(binding.as_str()))
                .expect("latest publishes the live member binding");
            let frame = observed_or_desired_frame(&shared, &retained, mpid, mwid, &member.win.0)
                .expect("frozen member has readable live geometry");
            reads.push(crate::runtime_types::BracketRead {
                wid: mwid,
                owner_pid: Some(mpid),
                before_minimized: Some(false),
                before_hidden: Some(false),
                spaces: vec![live_sid],
                frame: Some(frame),
                after_minimized: Some(false),
                after_hidden: Some(false),
            });
        }
        let capture_inbox = Arc::new(Inbox::new(16));
        let cell = lock_shared(&shared).native_cell.clone();
        let mut last_attempt: Option<ArrivalCaptureAttemptKey> = None;
        let mut pids: Vec<u32> = reads
            .iter()
            .filter_map(|read| read.owner_pid)
            .collect::<std::collections::BTreeSet<u32>>()
            .into_iter()
            .collect();
        pids.sort();
        let mut notified = 0;
        for pid in pids {
            let generation = lock_shared(&shared)
                .apps
                .get(&pid)
                .map(|record| record.generation)
                .expect("capture owner stays live");
            let mut backend = LocalCaptureBackend {
                reads: reads.clone(),
            };
            if crate::runtime_worker::maybe_send_arrival_capture(
                &mut backend,
                pid,
                generation,
                &shared,
                &cell,
                &capture_inbox,
                &mut last_attempt,
            ) {
                notified += 1;
            }
        }
        assert!(notified > 0, "worker owes at least one genuine capture");
        for _ in 0..notified {
            let stop = AtomicBool::new(false);
            let job = capture_inbox.recv(&stop).expect("capture queued");
            process_job(
                job,
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
        }
        let stamped = lock_shared(&shared)
            .selection_focus_pending
            .clone()
            .expect("capture keeps the intent for release");
        let stamp = stamped.proven_stamp.expect("capture stamps the intent");
        {
            let guard = lock_shared(&shared);
            assert_eq!(stamp.obs, guard.clock.get());
            assert_eq!(stamp.revision, guard.topology_revision);
            assert_eq!(stamp.context_generation, guard.native_cell.generation());
        }
        for member in &pending.after_shown.members {
            assert!(
                lock_shared(&shared)
                    .arrival_captures
                    .contains_key(&member.win.0),
                "every frozen member retains a genuine capture"
            );
        }
        // Arrival capture auto-releases by design (apply_arrival_capture ->
        // reevaluate_selection_release): the bound intent stays with
        // owner_queued set until the real owner result retires it, so the
        // drain-verified callback below must report NoPending, never a
        // second release.
        {
            let auto = lock_shared(&shared)
                .selection_focus_pending
                .clone()
                .expect("auto-release keeps the intent bound");
            assert!(auto.owner_queued, "auto-release marks the intent queued");
            assert_eq!(auto.operation_id, away_op);
            assert_eq!(auto.focus_id, pending.focus_id);
            assert!(
                auto.proven_stamp.is_some(),
                "auto-release keeps the proven stamp"
            );
        }
        {
            let queued = crate::runtime_shared::lock_focus(&focus_queue);
            assert_eq!(queued.len(), 1, "auto-release queues exactly once");
            assert_eq!((queued[0].pid, queued[0].wid), (4243, 9));
            assert_eq!(queued[0].generation, 1);
        }
        // Duplicate drain-verified callback reports NoPending instead of a
        // second release; the queued intent stays bound for the owner leg.
        let handle = release_handle(&shared, &inbox, &focus_queue);
        assert_eq!(
            handle.release_selection_focus(Some(&away_op), post, Some(4242)),
            crate::world_dispatch::SelectionFocusRelease::NoPending
        );
        assert!(
            lock_shared(&shared).selection_focus_pending.is_some(),
            "duplicate never retires the queued intent"
        );
        assert_eq!(
            crate::runtime_shared::lock_focus(&focus_queue).len(),
            1,
            "duplicate queues nothing more"
        );
        // The frozen command actuates exactly once through the mocked owner
        // while its release is still current (the pending-admitted fixed
        // newcomer above spent without touching it). Taken once for the
        // owner actuation, so the
        // single-threaded harness observes no interim.
        let cmd = lock_shared(&shared)
            .apps
            .get(&4243)
            .and_then(|app| app.focus.take())
            .expect("owner slot carries the release");
        let close = cmd.close.clone().expect("unified close route");
        assert_eq!(close.close_id, "focus-2");
        assert_eq!(
            close.after_shown.as_ref().map(|a| a.op.as_str()),
            Some(away_op.as_str())
        );
        let revision = lock_shared(&shared).topology_revision;
        let mut fake = FakeFocusBackend {
            fresh: Some((4242, Some(7))),
            post: Some((4243, Some(9))),
            reads: 0,
            dispatches: 0,
            completion: crate::runtime_types::AxCompletion::Applied {
                elapsed_ms: 3,
                readback_xywh: None,
            },
        };
        let job = crate::runtime_worker::handle_close_focus_command(
            &mut fake, &cmd, &close, 4243, 1, revision, &shared,
        );
        assert_eq!(fake.dispatches, 1, "owner dispatches exactly once");
        assert_eq!(fake.reads, 2, "fresh baseline plus post read");
        match &job {
            EngineJob::CloseFocusResult { disposition, .. } => assert!(matches!(
                disposition,
                tiler_core::world_report::FocusDisposition::Called {
                    setter: tiler_core::world_report::FrameSetter::Accepted,
                    ..
                }
            )),
            _ => panic!("expected CloseFocusResult"),
        }
        process_job(
            job,
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert_eq!(
            session.peek_close_feedback().expect("accepted stages").id,
            "focus-2"
        );
        // The staged row is truthful generated feedback: exact stamp plus
        // the full frozen arrival set with valid visible rows. This row
        // alone never settles the core (Accepted/Proven retains until
        // target equality); the genuine target observation below does.
        {
            let staged = session
                .peek_close_feedback()
                .expect("accepted stages")
                .clone();
            assert_eq!(staged.target, Some(pending.window.clone()));
            assert_eq!(staged.revision, pending.issued_revision);
            assert_eq!(staged.post, Some(pending.window.clone()));
            assert!(staged.foreground_proven);
            let mut frozen: Vec<String> = pending
                .after_shown
                .members
                .iter()
                .map(|m| m.win.0.clone())
                .collect();
            frozen.sort();
            let mut arrived: Vec<String> =
                staged.arrival.iter().map(|b| b.window.0.clone()).collect();
            arrived.sort();
            assert_eq!(
                arrived, frozen,
                "generated feedback covers the full frozen set"
            );
            assert!(
                !staged.arrival.is_empty(),
                "generated feedback carries valid rows"
            );
            for bracket in &staged.arrival {
                assert!(
                    bracket.before.visibility.visible == Some(true)
                        && bracket.before.lifetime_matched == Some(true),
                    "arrival before leg is valid"
                );
                assert!(
                    bracket.after.visibility.visible == Some(true)
                        && bracket.after.lifetime_matched == Some(true),
                    "arrival after leg is valid"
                );
            }
        }
        // Genuine target observation through the production ScopedObservation
        // path: the owner thread reports the target focused with full
        // workspace+AX+CG agreement on the current domain, so the engine
        // promotes `retained.observed_focus` to the target (the
        // CloseFocusResult handler above never touches observed focus; only
        // this observation does). The pending-admitted fixed newcomer rides
        // along unfocused with its fixed hints, so it stays live (never a
        // close) without disturbing the settle. Its inner dispatch then
        // drains the staged row with `focused_global == target`, which is
        // what actually clears the core pending request via target equality.
        lock_shared(&shared).focus_evidence = Some(crate::runtime_types::FocusEvidence {
            frontmost_pid: Some(4243),
            frontmost_bundle: None,
            ax_focus: None,
        });
        {
            let live_reply = session
                .sequencer()
                .last_reply()
                .expect("settle keeps the latest reply")
                .clone();
            let desired = lock_shared(&shared).last_desired.clone();
            let by_window: std::collections::BTreeMap<String, (i32, i32, i32, i32)> = desired
                .into_iter()
                .map(|row| (row.window, (row.x, row.y, row.w, row.h)))
                .collect();
            let mut windows = Vec::new();
            let mut meta = Vec::new();
            for member in &pending.after_shown.members {
                let Some((mpid, mwid)) = crate::runtime_types::parse_window_id(&member.win.0)
                else {
                    panic!("frozen member parses");
                };
                if mpid != 4243 {
                    continue;
                }
                let live_sid = live_reply
                    .workspaces
                    .iter()
                    .find(|ws| ws.output == member.out && ws.id == member.ws)
                    .and_then(|ws| ws.native_binding.clone())
                    .and_then(|binding| {
                        crate::workspace_select::parse_native_binding(binding.as_str())
                    })
                    .expect("latest publishes the live member binding");
                let (x, y, w, h) =
                    desired_or_observed_frame(&by_window, &retained, mpid, mwid, &member.win.0)
                        .expect("frozen member has readable live geometry");
                windows.push(crate::runtime::ObservedWindow {
                    wid: mwid,
                    x,
                    y,
                    w,
                    h,
                    floating: false,
                    fullscreen: false,
                    hints: WindowSizeHints::none(),
                });
                meta.push(crate::runtime_types::ScopedWindowMeta {
                    wid: mwid,
                    spaces: vec![live_sid],
                    fullscreen: false,
                    minimized: false,
                    hidden: false,
                    role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
                    subrole: Some(crate::classifier::SUBROLE_STANDARD.to_owned()),
                    modal: Some(false),
                    resizable: Some(true),
                    layer: Some(0),
                    app_id: Some("com.example.app".to_owned()),
                    activation_policy: Some(tiler_core::world_report::ActivationPolicy::Regular),
                });
            }
            // The pending-admitted fixed newcomer rides along unfocused:
            // it stays live with its fixed hints (never a close) while the
            // target focus legs settle the old request.
            let newcomer_sid = meta
                .iter()
                .find(|m| m.wid == 9)
                .and_then(|m| m.spaces.first().copied())
                .expect("target member carries the live arrival Space");
            windows.push(crate::runtime::ObservedWindow {
                wid: 10,
                x: 100,
                y: 100,
                w: 800,
                h: 600,
                floating: false,
                fullscreen: false,
                hints: WindowSizeHints {
                    min_w: Some(800),
                    min_h: Some(600),
                    max_w: Some(800),
                    max_h: Some(600),
                },
            });
            meta.push(crate::runtime_types::ScopedWindowMeta {
                wid: 10,
                spaces: vec![newcomer_sid],
                fullscreen: false,
                minimized: false,
                hidden: false,
                role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
                subrole: Some(crate::classifier::SUBROLE_STANDARD.to_owned()),
                modal: Some(false),
                resizable: Some(false),
                layer: Some(0),
                app_id: Some("com.example.app".to_owned()),
                activation_policy: Some(tiler_core::world_report::ActivationPolicy::Regular),
            });
            assert!(!windows.is_empty(), "target owner holds frozen members");
            let wids: Vec<u32> = windows.iter().map(|w| w.wid).collect();
            assert!(wids.contains(&9), "target wid rides the frozen owner set");
            let (generation, seq_last, revision) = {
                let guard = lock_shared(&shared);
                let generation = guard
                    .apps
                    .get(&4243)
                    .expect("capture owner stays live")
                    .generation;
                let seq_last = retained
                    .apps
                    .get(&4243)
                    .map(|app| app.seq_last)
                    .unwrap_or(0);
                (generation, seq_last, guard.topology_revision)
            };
            process_job(
                EngineJob::ScopedObservation {
                    pid: 4243,
                    generation,
                    seq: seq_last + 1,
                    snapshot: crate::runtime_types::ScopedBackendSnapshot {
                        windows,
                        focused_wid: Some(9),
                        focus_cg_owned: true,
                        focus_evidence: Some(crate::runtime_types::FocusEvidence {
                            frontmost_pid: Some(4243),
                            frontmost_bundle: None,
                            ax_focus: Some((4243, Some(9))),
                        }),
                        sys_focus: Some((4243, Some(9))),
                        global_focus: Some((4243, 9)),
                        meta,
                        excluded: 0,
                        excluded_reasons: Vec::new(),
                        cg_complete: true,
                        cg_owner_wids: wids,
                        cg_alive: Vec::new(),
                        revision,
                    },

                    trace_id: 0,
                    intake_us: 0,
                    enqueue_us: 0,
                },
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
        }
        assert_eq!(
            retained.observed_focus,
            Some(pending.window.clone()),
            "target observation promotes the observed focus"
        );
        assert!(
            session
                .sequencer()
                .last_reply()
                .expect("settlement keeps the latest reply")
                .focus_request
                .is_none(),
            "target equality clears the core pending request"
        );
        assert!(
            session.peek_close_feedback().is_none(),
            "target observation settles the staged feedback"
        );
        assert!(
            lock_shared(&shared).selection_focus_pending.is_none(),
            "completion retires the intent"
        );
        assert_eq!(
            handle.release_selection_focus(Some(&away_op), post, Some(4242)),
            crate::world_dispatch::SelectionFocusRelease::NoPending
        );
        assert!(
            lock_shared(&shared)
                .apps
                .get(&4243)
                .and_then(|app| app.focus.take())
                .is_none(),
            "duplicate latest carries no new command"
        );
        // The terminal owner completion retires its outbox row: a consumed
        // round leaves the bounded queue empty instead of leaking one row.
        assert_eq!(crate::runtime_shared::lock_focus(&focus_queue).len(), 0);
        assert_eq!(fake.dispatches, 1);
        assert!(session.peek_close_feedback().is_none());
        // The pending-admitted fixed newcomer stays live through the settle
        // without ever joining the frozen set or disturbing the release.
        assert!(
            retained
                .apps
                .get(&4243)
                .and_then(|app| app.roster.get(&10))
                .is_some(),
            "excluded newcomer stays admitted after the settle"
        );
    }

    #[test]
    fn selection_focus_null_and_newer_epoch_cancel_without_setter() {
        // Retained-focus publication: a newer non-explicit publication
        // re-publishes the away intent's explicit request (explicit beats
        // admission in same-report precedence), so the deferred intent
        // stays bound and nothing actuates; a genuine null
        // (focus-satisfied) publication then retires the epoch — the old
        // operation never reaches any setter (zero queue rows, zero slot
        // commands, zero dispatches throughout).
        let (mut session, mut retained, shared, inbox, focus_queue, _ctx) =
            selection_away_fixture();
        let away_op = lock_shared(&shared)
            .selection_focus_pending
            .clone()
            .expect("away binds")
            .operation_id;
        let dropped_before = lock_shared(&shared).diagnostics.focus_dropped_full;
        // Newer non-explicit publication: ordinary admission of window 10
        // mints an AutomaticAdmission request for the new window, cancelling
        // the old intent counted while dispatching nothing itself.
        let meta = |wid: u32, minimized: bool| crate::runtime_types::ScopedWindowMeta {
            wid,
            spaces: vec![277],
            fullscreen: false,
            minimized,
            hidden: false,
            role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
            subrole: Some(crate::classifier::SUBROLE_STANDARD.to_owned()),
            modal: Some(false),
            resizable: Some(true),
            layer: Some(0),
            app_id: Some("com.example.app".to_owned()),
            activation_policy: Some(tiler_core::world_report::ActivationPolicy::Regular),
        };
        let scoped = |windows: Vec<ObservedWindow>,
                      focused: Option<u32>,
                      min10: bool,
                      _seq: u64,
                      rev: u64| {
            crate::runtime_types::ScopedBackendSnapshot {
                windows,
                focused_wid: focused,
                focus_cg_owned: false,
                focus_evidence: None,
                sys_focus: None,
                global_focus: None,
                meta: vec![meta(9, false), meta(10, min10)],
                excluded: 0,
                excluded_reasons: Vec::new(),
                cg_complete: true,
                cg_owner_wids: vec![9, 10],
                cg_alive: Vec::new(),
                revision: rev,
            }
        };
        process_job(
            EngineJob::ScopedObservation {
                pid: 4243,
                generation: 1,
                seq: 2,
                snapshot: scoped(vec![observed(9), observed(10)], None, false, 2, 9),

                trace_id: 0,
                intake_us: 0,
                enqueue_us: 0,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        let late_req = session
            .sequencer()
            .last_reply()
            .expect("reply retained")
            .focus_request
            .expect("publication retains one request per cause");
        // Approved same-report cause precedence publishes the explicit
        // request carried by the away selection intent; the newcomer's
        // automatic-admission effect does not override it. The deferred
        // intent therefore stays bound to the published request instead of
        // being cancelled: nothing was actuated and nothing is dropped.
        assert_eq!(late_req.id, "focus-2");
        assert_eq!(
            late_req.cause,
            tiler_core::world_report::FocusRequestCause::ExplicitCommand
        );
        assert_eq!(late_req.cmd_seq, Some(1));
        assert_eq!(
            late_req.target.window_id().expect("window focus target").0,
            "4243_9",
            "{late_req:?}"
        );
        assert_eq!(
            late_req.after_shown.as_ref().map(|shown| shown.op.as_str()),
            Some("op-1")
        );
        {
            let guard = lock_shared(&shared);
            let pending = guard
                .selection_focus_pending
                .as_ref()
                .expect("the deferred intent survives publication");
            assert_eq!(pending.operation_id, "op-1");
            assert_eq!(pending.focus_id, "focus-2");
            assert_eq!(pending.window.0, "4243_9");
            assert_eq!(
                guard.diagnostics.focus_dropped_full, dropped_before,
                "publication drops no deferred intent"
            );
            assert_eq!(
                guard.close_focus_current.as_ref().map(|e| e.id.clone()),
                Some(late_req.id.clone())
            );
            assert_eq!(guard.diagnostics.focus_dispatched, 0);
            assert!(
                guard
                    .apps
                    .get(&4243)
                    .and_then(|app| app.focus.take())
                    .is_none(),
                "a deferred intent arms no slot command"
            );
        }
        assert!(crate::runtime_shared::lock_focus(&focus_queue).is_empty());
        // Focus-satisfaction publication: the owner reports the old target
        // focused, but without a proven foreground leg (`focused_wid` alone
        // is not proof: `focus_evidence`, `sys_focus` and `global_focus`
        // stay unset), so the core keeps the retained request instead of
        // retiring the lane. The historical case retired on observed
        // equality; proven-foreground gating supersedes that premise.
        process_job(
            EngineJob::ScopedObservation {
                pid: 4243,
                generation: 1,
                seq: 3,
                snapshot: scoped(vec![observed(9), observed(10)], Some(9), false, 3, 9),

                trace_id: 0,
                intake_us: 0,
                enqueue_us: 0,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        let still = session
            .sequencer()
            .last_reply()
            .expect("reply retained")
            .focus_request
            .expect("unproven focus keeps the retained request");
        assert_eq!(still.id, "focus-2");
        assert_eq!(
            still.target.window_id().expect("window focus target").0,
            "4243_9"
        );
        assert_eq!(
            lock_shared(&shared)
                .close_focus_current
                .as_ref()
                .map(|e| e.id.clone()),
            Some("focus-2".to_owned())
        );
        {
            // The intent stays deferred while the retained request is
            // unproven: no slot command, no dispatch, no queue row.
            let guard = lock_shared(&shared);
            let pending = guard
                .selection_focus_pending
                .as_ref()
                .expect("unproven retention keeps the deferred intent");
            assert_eq!(pending.operation_id, "op-1");
            assert_eq!(pending.focus_id, "focus-2");
            assert_eq!(guard.diagnostics.focus_dispatched, 0);
        }
        assert!(crate::runtime_shared::lock_focus(&focus_queue).is_empty());
        assert!(session.peek_close_feedback().is_none());
        assert_eq!(away_op, "op-1");
    }

    #[test]
    fn detached_select_without_typed_baseline_refuses_without_posting() {
        use crate::workspace_select::{SelectGates, SelectionState, drain_claimed_select_with};

        let desktop = ctx();
        // The subject is the capability-false guard: bind the genuine
        // handshake with `detached_fullscreen_view` off so the withheld
        // View row and refusal correlation stay exactly asserted.
        let (mut session, mut retained, shared, inbox, focus_queue) = harness_with_session(
            capability_false_session(),
            Arc::clone(&desktop),
            RetainedCore::default(),
        );
        let reconcile = |session: &mut WorldSession, retained: &mut RetainedCore, ctx| {
            dispatch_report(
                session,
                retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
                crate::world_runtime::DispatchContext::native(ctx),
                Vec::new(),
                None,
                None,
                false,
                crate::world_command_map::OP_RECONCILE,
                0,
                0,
                0,
            )
        };
        assert!(matches!(
            reconcile(&mut session, &mut retained, desktop),
            DispatchVerdict::Applied { .. }
        ));
        // The physical current (900) is detached from the user Desktop
        // order. The native report carries no current Desktop, while core
        // retains the last logical view.
        let fullscreen = Arc::new(NativeContext {
            revision: 10,
            domains: vec![domain(1, false), domain(277, false)],
            skipped: Vec::new(),
            detached_spaces: std::collections::BTreeMap::new(),
        });
        {
            let mut guard = lock_shared(&shared);
            guard.native_context = Some(Arc::clone(&fullscreen));
            guard.topology_revision = fullscreen.revision;
        }
        handle_select_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 1 }),
            true,
        );
        let claim = lock_shared(&shared)
            .select_pending
            .pop_front()
            .expect("core retains a redundant host-owned View flight");
        let op = claim.operation_id.clone().expect("correlated operation");
        let target_output = claim
            .select_target_output
            .clone()
            .map(tiler_core::directional::OutputId);
        assert_eq!(claim.select_native_binding.as_deref(), Some("space-1"));
        assert_eq!(claim.select_baseline, None);
        let mut backend = FakeBackend::new(&[1, 277], 900, &[]);
        let failure = drain_claimed_select_with(
            &mut SelectionState::default(),
            &mut backend,
            claim,
            &SelectGates {
                session_unlocked: true,
                secure_active: false,
                lock_screen: false,
            },
            true,
        )
        .expect_err("the detached current fails the user-row preflight");
        assert!(
            failure
                .reason
                .contains("detached fullscreen actuation without a bound typed baseline"),
            "{}",
            failure.reason
        );
        assert_eq!(
            (failure.pre, failure.post),
            (
                Some(SelectPhysical::Detached(900)),
                Some(SelectPhysical::Detached(900))
            )
        );
        assert!(backend.selects.is_empty());
        assert_eq!((backend.creates, backend.current), (0, 900));
        process_job(
            EngineJob::ViewAttempt {
                operation_id: op.clone(),
                target_output,
                setter: failure.setter,
                pre: failure.pre,
                post: failure.post,
                baseline: failure.baseline,
                post_member: None,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        let report = build_dispatch_report(
            &mut session,
            &retained,
            &crate::world_runtime::DispatchContext::native(fullscreen),
            &[],
            3,
            3,
            None,
            None,
            None,
            "req-3",
        )
        .expect("nonempty native context reports");
        let [attempt] = report.view_attempts.as_slice() else {
            panic!("exactly one refusal must reach core");
        };
        assert_eq!(attempt.operation_id, op);
        assert_eq!(attempt.disposition, FrameSetter::Refused);
        // The bound capability keeps detached fullscreen views off, so the
        // typed detached pre/post are withheld at staging: the refusal row
        // carries the exact correlation and verdict but no detached ViewRef.
        assert!(
            attempt.pre.is_none() && attempt.post.is_none(),
            "capability-false withholds detached pre/post"
        );
        assert_eq!(attempt.baseline, None);
        assert!(matches!(
            tiler_protocol::world_admission::handle_report_checked(
                session.engine_mut(),
                &report,
                &[],
            )
            .outcome,
            WorldOutcome::Accepted(_)
        ));
    }

    #[test]
    fn previous_toggle_binds_core_history_and_drains_reply_driven() {
        // Core previous outcome exercised end to end: dispatch numbered 2
        // (moves the view), drain it reply-driven, stage the proven
        // attempt, settle the moved observation (history records the
        // proven arrival - never the dispatch), then dispatch previous
        // (flips back through core history) and drain that too, then
        // previous again (flips forward). No local history, no ordinal
        // reinterpretation - every drain actuates the reply-issued
        // bindings with truthful baselines.
        use crate::workspace_select::{SelectGates, SelectionState, drain_claimed_select_with};
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), RetainedCore::default());
        // Numbered 2 first (binds the second adopted logical).
        handle_select_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 }),
            true,
        );
        let first = lock_shared(&shared)
            .select_pending
            .front()
            .cloned()
            .expect("numbered claim stored");
        let first_op = first.operation_id.clone().expect("operation rides");
        let first_output = first
            .select_target_output
            .clone()
            .map(tiler_core::directional::OutputId);
        assert!(
            first.select_native_binding.is_some(),
            "numbered binds a live native"
        );
        assert_eq!(first.select_baseline, Some(SelectPhysical::Desktop(1)));
        // Drain the numbered move through the scripted native row.
        let mut backend = FakeBackend::new(&[1, 277], 1, &[]);
        let mut state = SelectionState::default();
        let gates = SelectGates {
            session_unlocked: true,
            secure_active: false,
            lock_screen: false,
        };
        let moved = drain_claimed_select_with(&mut state, &mut backend, first, &gates, true)
            .expect("numbered drains to its binding");
        assert_eq!(moved.setter, FrameSetter::Accepted);
        assert!(moved.effect.changed);
        assert_eq!(moved.effect.baseline, Some(SelectPhysical::Desktop(1)));
        assert_eq!(
            (moved.pre, moved.post),
            (
                Some(SelectPhysical::Desktop(1)),
                Some(SelectPhysical::Desktop(277))
            )
        );
        // Stage the proven raw attempt and settle the moved observation
        // through the production dispatch path: the native echo (current
        // 277) confirms the view and records core history. The shared
        // topology publishes first, exactly like the main-thread pump,
        // so the dispatch snapshot is honestly fenced.
        process_job(
            EngineJob::ViewAttempt {
                operation_id: first_op,
                target_output: first_output,
                setter: FrameSetter::Accepted,
                pre: moved.pre,
                post: moved.post,
                baseline: moved.effect.baseline,
                post_member: moved.post_member,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        let moved_ctx = Arc::new(NativeContext {
            revision: 10,
            domains: vec![domain(1, false), domain(277, true)],
            skipped: Vec::new(),
            detached_spaces: std::collections::BTreeMap::new(),
        });
        lock_shared(&shared).native_context = Some(Arc::clone(&moved_ctx));
        lock_shared(&shared).topology_revision = moved_ctx.revision;
        match dispatch_report(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            crate::world_runtime::DispatchContext::native(Arc::clone(&moved_ctx)),
            Vec::new(),
            None,
            None,
            false,
            crate::world_command_map::OP_RECONCILE,
            0,
            0,
            0,
        ) {
            DispatchVerdict::Applied { .. } => {}
            other => panic!("moved observation must apply, got {other:?}"),
        }
        assert!(
            session.engine_mut().retained_transfers().is_empty(),
            "native echo settles the numbered transfer"
        );
        // Previous flips back through proven core history (not local
        // state): the plan binds the original Space with the moved
        // observation-time baseline.
        lock_shared(&shared).select_pending.clear();
        lock_shared(&shared).select_busy = false;
        handle_select_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspacePrevious),
            true,
        );
        let prev = lock_shared(&shared)
            .select_pending
            .front()
            .cloned()
            .expect("previous claim stored with proven history");
        let prev_op = prev.operation_id.clone().expect("operation rides");
        let prev_output = prev
            .select_target_output
            .clone()
            .map(tiler_core::directional::OutputId);
        assert_eq!(
            prev.select_native_binding.as_deref(),
            Some(crate::topology::workspace_key(1).as_str()),
            "previous binds the proven prior Space"
        );
        assert_eq!(prev.select_baseline, Some(SelectPhysical::Desktop(277)));
        let back = drain_claimed_select_with(&mut state, &mut backend, prev, &gates, true)
            .expect("previous drains to its binding");
        assert_eq!((back.effect.from, back.effect.target), (277, 1));
        assert_eq!(back.effect.baseline, Some(SelectPhysical::Desktop(277)));
        // Settle the return arrival, then previous again flips forward -
        // history advances only on proven arrivals, both directions.
        process_job(
            EngineJob::ViewAttempt {
                operation_id: prev_op,
                target_output: prev_output,
                setter: FrameSetter::Accepted,
                pre: back.pre,
                post: back.post,
                baseline: back.effect.baseline,
                post_member: back.post_member,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        let home_ctx = Arc::new(NativeContext {
            revision: 11,
            domains: vec![domain(1, true), domain(277, false)],
            skipped: Vec::new(),
            detached_spaces: std::collections::BTreeMap::new(),
        });
        lock_shared(&shared).native_context = Some(Arc::clone(&home_ctx));
        lock_shared(&shared).topology_revision = home_ctx.revision;
        match dispatch_report(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            crate::world_runtime::DispatchContext::native(Arc::clone(&home_ctx)),
            Vec::new(),
            None,
            None,
            false,
            crate::world_command_map::OP_RECONCILE,
            0,
            0,
            0,
        ) {
            DispatchVerdict::Applied { .. } => {}
            other => panic!("return observation must apply, got {other:?}"),
        }
        assert!(
            session.engine_mut().retained_transfers().is_empty(),
            "native echo settles the previous transfer"
        );
        lock_shared(&shared).select_pending.clear();
        lock_shared(&shared).select_busy = false;
        handle_select_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspacePrevious),
            true,
        );
        let again = lock_shared(&shared)
            .select_pending
            .front()
            .cloned()
            .expect("second previous claim stored");
        assert_eq!(
            again.select_native_binding.as_deref(),
            Some(crate::topology::workspace_key(277).as_str()),
            "previous again binds the forward Space"
        );
        let fwd = drain_claimed_select_with(&mut state, &mut backend, again, &gates, true)
            .expect("second previous drains to its binding");
        assert_eq!((fwd.effect.from, fwd.effect.target), (1, 277));
        assert!(state.take_trailing_proof().is_none());
    }

    /// Pinned keyboard selects drain the exact reply-bound target on any
    /// separate-display count (one, two, or more) through the advertised
    /// pinned route: only the exact target SID is selected, no
    /// creation/trailing proof is taken, and an unadvertised backend keeps
    /// the multi-display refusal with zero native touch. A bound trailing
    /// index-0 reuse rides the route; a creation desire never does. macOS
    /// major is not an admission input.
    #[test]
    fn pinned_keyboard_select_drains_exact_target_on_any_display_count() {
        use crate::workspace_select::{SelectGates, SelectionState, drain_claimed_select_with};
        let gates = SelectGates {
            session_unlocked: true,
            secure_active: false,
            lock_screen: false,
        };
        let claim = || {
            let mut claim = ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 });
            claim.operation_id = Some("op-2d".to_owned());
            claim.select_target_output = Some("macos-display-1".to_owned());
            claim.select_target_workspace = Some("ws-2".to_owned());
            claim.select_native_binding = Some("space-277".to_owned());
            claim.select_baseline = Some(SelectPhysical::Desktop(1));
            claim
        };
        for displays in [1usize, 2, 3] {
            let mut backend = FakeBackend::new(&[1, 277], 1, &[]);
            backend.displays = displays;
            backend.multi_keyboard = true;
            let mut state = SelectionState::default();
            let success =
                drain_claimed_select_with(&mut state, &mut backend, claim(), &gates, true)
                    .unwrap_or_else(|failure| {
                        panic!(
                            "{displays}-display keyboard select drains: {}",
                            failure.reason
                        )
                    });
            assert_eq!(backend.selects, vec![277], "exact reply-bound SID only");
            assert_eq!(
                (success.pre, success.post),
                (
                    Some(SelectPhysical::Desktop(1)),
                    Some(SelectPhysical::Desktop(277))
                )
            );
            assert_eq!(success.effect.created, None);
            assert_eq!(backend.creates, 0);
            assert!(state.take_trailing_proof().is_none());
        }
        // Without the backend advertisement the exact output-pinned
        // admission refuses without actuation.
        let mut backend = FakeBackend::new(&[1, 277], 1, &[]);
        backend.displays = 2;
        let mut state = SelectionState::default();
        let failure = drain_claimed_select_with(&mut state, &mut backend, claim(), &gates, true)
            .expect_err("unadvertised backend refuses");
        assert!(
            failure.reason.contains("output-pinned route"),
            "{}",
            failure.reason
        );
        assert!(backend.selects.is_empty());
        // A core-bound trailing reuse is an existing Space and rides the
        // pinned route with zero creation on one display or several.
        let mut trailing = ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 0 });
        trailing.operation_id = Some("op-trail".to_owned());
        trailing.select_target_output = Some("macos-display-1".to_owned());
        trailing.select_target_workspace = Some("ws-277".to_owned());
        trailing.select_native_binding = Some("space-277".to_owned());
        trailing.select_baseline = Some(SelectPhysical::Desktop(1));
        for displays in [1usize, 2] {
            let mut backend = FakeBackend::new(&[1, 277], 1, &[]);
            backend.displays = displays;
            backend.multi_keyboard = true;
            let mut state = SelectionState::default();
            let success =
                drain_claimed_select_with(&mut state, &mut backend, trailing.clone(), &gates, true)
                    .expect("a bound trailing reuse rides the pinned route");
            assert_eq!(backend.selects, vec![277]);
            assert_eq!(backend.creates, 0);
            assert_eq!(success.effect.created, None);
            assert!(state.take_trailing_proof().is_none());
        }
        // A trailing creation desire never rides the route, even with a
        // malformed simultaneous binding.
        let mut backend = FakeBackend::new(&[1, 277], 1, &[]);
        backend.displays = 2;
        backend.multi_keyboard = true;
        let mut creation = ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 0 });
        creation.operation_id = Some("op-create".to_owned());
        creation.select_target_output = Some("macos-display-1".to_owned());
        creation.select_target_workspace = Some("ws-new".to_owned());
        creation.select_native_binding = Some("space-277".to_owned());
        creation.select_creation_operation = Some("op-native-1".to_owned());
        creation.select_creation_logical = Some("ws-new".to_owned());
        creation.select_creation_output = Some("macos-display-1".to_owned());
        creation.select_baseline = Some(SelectPhysical::Desktop(1));
        let mut state = SelectionState::default();
        let failure = drain_claimed_select_with(&mut state, &mut backend, creation, &gates, true)
            .expect_err("creation stays single-display");
        assert!(
            failure.reason.contains("creation desire never rides"),
            "{}",
            failure.reason
        );
        assert!(backend.selects.is_empty());
        assert_eq!(backend.creates, 0);
        assert!(state.take_trailing_proof().is_none());
    }

    #[test]
    fn stale_dispatch_binds_no_plan_and_drain_touches_nothing() {
        // Watermark-move regression: a racing input advances the shared
        // watermark between acceptance and emission, so the emission gate
        // refuses the reply as stale-observation even though the sequencer
        // applied it. The command already executed core-side, so the claim
        // stores with its operation identity - but binds NO plan from any
        // reply: a stale path must never execute using old (or even fresh
        // but superseded) bindings/creations. The drain then refuses
        // without any native effect or creation, and the staged refusal
        // holds (never a false settle).
        use crate::workspace_select::{SelectGates, SelectionState};
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), RetainedCore::default());
        // Queue a live terminate ahead of the dispatch so the deferred
        // observation-only retry is not worthwhile (its truth is missing
        // from the stale snapshot): the stale refusal stays plain.
        assert!(inbox.send_control(EngineJob::Terminate {
            pid: 4242,
            generation: 1
        }));
        // Between acceptance and emission, a racing input advances the
        // shared watermark: the accepted reply no longer incorporates
        // every submitted input, so emission refuses it as stale even
        // though the sequencer applied it. The command already executed
        // core-side, so the claim stores with its operation identity -
        // but binds NO plan.
        let hook: crate::runtime_shared::PostAcceptHook = Arc::new({
            let shared = Arc::clone(&shared);
            move || {
                crate::runtime::lock_shared(&shared).clock.invalidate();
            }
        });
        lock_shared(&shared)
            .post_accept_hook
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .replace(hook);
        handle_select_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 }),
            true,
        );
        lock_shared(&shared)
            .post_accept_hook
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take();
        let stale = lock_shared(&shared)
            .select_pending
            .front()
            .cloned()
            .expect("stale command still binds its operation identity");
        assert!(
            stale
                .operation_id
                .as_deref()
                .is_some_and(|op| op.starts_with("op-")),
            "at-most-once identity rides for feedback"
        );
        assert!(
            stale.select_target_output.is_none()
                && stale.select_native_binding.is_none()
                && stale.select_creation_operation.is_none(),
            "stale refusal binds no plan from the previous reply: {:?}",
            (
                &stale.select_target_output,
                &stale.select_native_binding,
                &stale.select_creation_operation
            )
        );
        // The plan-less drain refuses before any native touch: no select
        // posts, no Space is created, nothing replays.
        let mut backend = FakeBackend::new(&[1, 277], 1, &[]);
        let mut state = SelectionState::default();
        let gates = SelectGates {
            session_unlocked: true,
            secure_active: false,
            lock_screen: false,
        };
        let failure = crate::workspace_select::drain_claimed_select_with(
            &mut state,
            &mut backend,
            stale.clone(),
            &gates,
            true,
        )
        .expect_err("plan-less stale claim refuses");
        assert!(
            failure.reason.contains("no retained view target"),
            "{}",
            failure.reason
        );
        assert_eq!(failure.setter, FrameSetter::Refused);
        assert!(backend.selects.is_empty(), "no native select posted");
        assert_eq!(backend.creates, 0, "no native creation");
        assert!(state.take_trailing_proof().is_none());
        // Staging the drain's honest refusal (no reads - the drain never
        // touched the desktop) holds the retained transfer: the core
        // settles nothing on unreadable evidence.
        process_job(
            EngineJob::ViewAttempt {
                operation_id: stale.operation_id.clone().expect("operation rides"),
                target_output: None,
                setter: FrameSetter::Refused,
                pre: None,
                post: None,
                baseline: None,
                post_member: None,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        let report = build_dispatch_report(
            &mut session,
            &retained,
            &crate::world_runtime::DispatchContext::native(Arc::clone(&ctx)),
            &[],
            3,
            3,
            None,
            None,
            None,
            "req-3",
        )
        .expect("nonempty context reports");
        match tiler_protocol::world_admission::handle_report_checked(
            session.engine_mut(),
            &report,
            &[],
        )
        .outcome
        {
            WorldOutcome::Accepted(_) => {}
            other => panic!("hold observation must accept, got {other:?}"),
        }
        assert_eq!(
            session.engine_mut().retained_transfers().len(),
            1,
            "unreadable refusal holds the transfer instead of settling it"
        );
    }

    #[test]
    fn raw_attempt_jobs_stage_only_against_retained_operations() {
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), RetainedCore::default());
        // Unknown operations (forged, retired, or never issued) drop
        // without evidence - never fabricated rows, never guessed targets.
        for job in [
            EngineJob::ViewAttempt {
                operation_id: "op-404".to_owned(),
                target_output: None,
                setter: FrameSetter::Accepted,
                pre: Some(SelectPhysical::Desktop(1)),
                post: Some(SelectPhysical::Desktop(277)),
                baseline: Some(SelectPhysical::Desktop(1)),
                post_member: None,
            },
            EngineJob::MemberAttempt {
                operation_id: "op-404".to_owned(),
                setter: FrameSetter::Accepted,
                pre_sid: None,
                post_sid: Some(277),
            },
        ] {
            process_job(
                job,
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
        }
        let report = build_dispatch_report(
            &mut session,
            &retained,
            &crate::world_runtime::DispatchContext::native(Arc::clone(&ctx)),
            &[],
            1,
            1,
            None,
            None,
            None,
            "req-1",
        )
        .expect("nonempty context reports");
        assert!(
            report.view_attempts.is_empty() && report.member_attempts.is_empty(),
            "unknown operations stage no raw evidence"
        );
    }

    /// Production-shaped pre-call refusal round trip: a retained
    /// numbered send's settle carries a constructed
    /// `PreCallDisplayRefusal` through the production staging helper
    /// (`report_send_settle`) into the real engine job lane. The proved
    /// case stages exactly one dedicated no-call member row (exact
    /// operation/window/target correlation, `pre` absent, proved source
    /// home as `post`, no view row), the core settles the window
    /// transfer, and final homing/membership are back at the source.
    /// The `Unknown` control (same helper, unreadable proof) enqueues
    /// nothing, stages no row, and the transfer simply holds at the
    /// optimistic target homing - never settled blind.
    #[test]
    fn refused_before_call_attempt_settles_at_source_and_unknown_holds() {
        use tiler_core::world_report::MemberDisposition;
        for stage_proved in [true, false] {
            let ctx = ctx();
            let (mut session, mut retained, shared, inbox, focus_queue) =
                harness(Arc::clone(&ctx), retained_send_subject());
            bootstrap_observation(
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                &ctx,
            );
            assert_fixture_admitted(&session, &retained);
            let subject = WindowId("4242_7".to_owned());
            let home = session
                .engine_mut()
                .adapter_homing(&subject)
                .expect("subject homed at its source before the send");
            handle_send_action_with(
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
                ClaimedSelect::tap(InputSemanticAction::WorkspaceSend {
                    index: 2,
                    follow: true,
                }),
                true,
            );
            let claim = lock_shared(&shared)
                .select_pending
                .front()
                .cloned()
                .expect("send claim stored");
            let op = claim.operation_id.clone().expect("operation rides");
            let transfer = session
                .engine_mut()
                .retained_transfers()
                .into_iter()
                .find(|target| target.operation_id == op)
                .expect("send transfer retained");
            assert!(
                matches!(&transfer.kind, tiler_core::world_report::TransferKind::Window(w) if w.0 == "4242_7"),
                "retained window transfer for the send subject: {transfer:?}"
            );
            // Originate from a constructed `PreCallDisplayRefusal`
            // fenced by the production adapter-boundary constructor
            // against the pinned target, staged through the same
            // `report_send_settle` helper both tile sites call.
            struct StubAx;
            impl crate::runtime_backend::AxBackendFactory for StubAx {
                fn create(
                    &self,
                    _pid: u32,
                ) -> Result<Box<dyn crate::runtime_backend::AxBackend>, String> {
                    Err("test stub creates nothing".to_owned())
                }
            }
            let handle = crate::runtime::RuntimeHandle {
                shared: Arc::clone(&shared),
                inbox: Arc::clone(&inbox),
                focus_queue: Arc::clone(&focus_queue),
                ax_factory: Arc::new(StubAx),
                cursor_gate: Arc::new(CoreCursorGate::default()),
            };
            let source = DomainKey {
                output: output(),
                workspace: WorkspaceId(workspace_key(1)),
            };
            let target = crate::workspace_send_effect::ManagedSendTarget::bind(
                4242, 7, 7, source, 277, 9, &op,
            )
            .expect("fixture target binds");
            let refusal = crate::workspace_send_effect::PreCallDisplayRefusal::from_observation(
                stage_proved.then_some(crate::workspace_send_effect::OwnerRefusalObservation {
                    window: "4242_7".to_owned(),
                    app_generation: 7,
                    space: 1,
                    output: output(),
                }),
                &target,
            );
            assert_eq!(
                matches!(
                    refusal,
                    crate::workspace_send_effect::PreCallDisplayRefusal::Observed(_)
                ),
                stage_proved,
                "constructor fences the observation against the pinned target"
            );
            let settle = crate::workspace_send::SendSettle {
                target,
                display: "display-a".to_owned(),
                from: 1,
                follow: true,
                outcome: crate::workspace_send_effect::SendEffectOutcome::RefusedProven,
                setter: FrameSetter::Refused,
                display_refusal: Some(refusal),
                follow_view_operation: Some(format!("{op}-follow")),
                trailing: None,
                pre_member: None,
                post_member: None,
                pre_view: None,
                post_view: None,
                baseline: None,
            };
            handle.report_send_settle(&settle);
            let stop = AtomicBool::new(false);
            if stage_proved {
                let job = inbox
                    .recv(&stop)
                    .expect("proved refusal enqueues exactly one job");
                assert!(
                    matches!(&job, EngineJob::MemberRefusedBeforeCall { operation_id, window, post_output, post_sid }
                        if operation_id == &op && window.as_str() == "4242_7" && *post_output == output() && *post_sid == 1),
                    "dedicated job from the production helper, never called/view"
                );
                process_job(
                    job,
                    &mut session,
                    &mut retained,
                    &shared,
                    &inbox,
                    &focus_queue,
                    8,
                );
            } else {
                assert_eq!(
                    inbox.close_and_drain(),
                    (0, 0),
                    "unknown refusal enqueues no feedback at all"
                );
            }
            let report = build_dispatch_report(
                &mut session,
                &retained,
                &crate::world_runtime::DispatchContext::native(Arc::clone(&ctx)),
                &[],
                3,
                3,
                None,
                None,
                None,
                "req-3",
            )
            .expect("nonempty context reports");
            if stage_proved {
                assert_eq!(
                    report.member_attempts.len(),
                    1,
                    "exactly one dedicated row rides the paired report"
                );
                let attempt = &report.member_attempts[0];
                assert_eq!(attempt.operation_id, op);
                assert_eq!(attempt.window.0, "4242_7");
                assert_eq!(attempt.target_output, transfer.target_output);
                assert_eq!(attempt.target_workspace, transfer.target_workspace);
                assert_eq!(
                    attempt.disposition,
                    MemberDisposition::RefusedBeforeCall,
                    "dedicated no-call disposition, never a called row"
                );
                assert!(attempt.pre.is_none(), "no-call row carries no preimage");
                assert!(
                    matches!(&attempt.post, Some(tiler_core::world_report::WorkspaceRef::Native { output: post_output, workspace })
                        if *post_output == output() && workspace.as_str() == workspace_key(1)),
                    "proved source home rides post: {:?}",
                    attempt.post
                );
                assert!(
                    report.view_attempts.is_empty(),
                    "zero-call refusal stages no view row"
                );
            } else {
                assert!(
                    report.member_attempts.is_empty() && report.view_attempts.is_empty(),
                    "unknown refusal stages no feedback row"
                );
            }
            let reply = match tiler_protocol::world_admission::handle_report_checked(
                session.engine_mut(),
                &report,
                &[],
            )
            .outcome
            {
                WorldOutcome::Accepted(reply) => reply,
                other => panic!("refusal report must accept, got {other:?}"),
            };
            let window_retained = session
                .engine_mut()
                .retained_transfers()
                .iter()
                .any(|target| target.operation_id == op);
            assert_eq!(
                window_retained, !stage_proved,
                "proved refusal settles at the source; unknown holds"
            );
            // Final membership/home, not just transfer disappearance:
            // the proved refusal restores the pre-send source homing
            // (engine membership and the reply's logical view agree);
            // the unknown control leaves the send's optimistic target
            // homing untouched.
            let homing = session.engine_mut().adapter_homing(&subject);
            if stage_proved {
                assert_eq!(
                    homing.as_ref(),
                    Some(&home),
                    "homing restored to the source home"
                );
                assert!(
                    session
                        .engine_mut()
                        .logical_members(&home.0, &home.1)
                        .contains(&subject),
                    "subject is a member of its source workspace"
                );
                assert_eq!(
                    reply
                        .outputs
                        .iter()
                        .find(|row| row.output == output())
                        .and_then(|row| row.logical_view.as_ref()),
                    Some(&home.1),
                    "reply view stays on the source workspace"
                );
            } else {
                assert_eq!(
                    homing,
                    Some((output().0, transfer.target_workspace.clone())),
                    "unknown refusal leaves target homing untouched"
                );
            }
        }
    }

    /// No-report dispatches drain nothing: staged raw attempts of every
    /// kind and the automatic-float assertions survive an empty native
    /// context and ride the next real report (latest-wins keys intact).
    /// A dropped row would silently lose proven native actuation, so the
    /// guard runs before any take.
    #[test]
    fn no_report_dispatch_retains_staged_attempts_and_assertions() {
        use tiler_core::world_report::{FrameAttempt, MemberAttempt, ViewAttempt};

        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), RetainedCore::default());
        // Stage one row of every raw kind plus one automatic-float
        // assertion, bypassing resolution (latest-wins keys are what the
        // guard must preserve, not the evidence content).
        session.pending_views.insert(
            ("op-9".to_owned(), output()),
            ViewAttempt {
                operation_id: "op-9".to_owned(),
                target_output: output(),
                target_workspace: "ws-9".to_owned(),
                disposition: FrameSetter::Accepted,
                pre: None,
                post: None,
                baseline: None,
                attempt_ms: 0,
                post_member: None,
            },
        );
        session.pending_members.insert(
            ("op-9".to_owned(), "4242_7".to_owned()),
            MemberAttempt {
                operation_id: "op-9".to_owned(),
                window: WindowId("4242_7".to_owned()),
                target_output: output(),
                target_workspace: "ws-9".to_owned(),
                disposition: tiler_core::world_report::MemberDisposition::Called(
                    FrameSetter::Threw,
                ),
                pre: None,
                post: None,
                attempt_ms: 0,
            },
        );
        session.pending_frames.insert(
            "4242_7".to_owned(),
            FrameAttempt {
                window: WindowId("4242_7".to_owned()),
                target: Rect {
                    x: 0,
                    y: 0,
                    w: 100,
                    h: 100,
                },
                disposition: FrameSetter::Accepted,
                readback: None,
                dpi_before: None,
                dpi_after: None,
                attempt_id: 1,
                attempt_ms: None,
                purpose: tiler_core::world_report::FramePurpose::FloatPlacement {
                    operation_id: "op-7".to_owned(),
                    prewrite: None,
                },
            },
        );
        // Fixed-hint window homed to the live domain: the next real build
        // rides it plain on the wire (the core owns admission).
        retained.apps.insert(
            4242,
            RetainedApp {
                generation: 1,
                seq_last: 1,
                cmd_counter: 0,
                windows: vec![ObservedWindow {
                    wid: 7,
                    x: 0,
                    y: 0,
                    w: 640,
                    h: 480,
                    floating: false,
                    fullscreen: false,
                    hints: tiler_core::size_hints::WindowSizeHints {
                        min_w: Some(640),
                        min_h: Some(480),
                        max_w: Some(640),
                        max_h: Some(480),
                    },
                }],
                focused_wid: None,
                roster: std::collections::BTreeMap::new(),
                roster_incomplete: false,
                roster_cause: String::new(),
            },
        );
        retained.window_domains.insert(
            crate::runtime::window_id(4242, 7),
            DomainKey {
                output: output(),
                workspace: WorkspaceId(crate::topology::workspace_key(1)),
            },
        );
        // Empty native context: nothing to report, nothing drained.
        let empty = Arc::new(NativeContext {
            revision: 1,
            domains: Vec::new(),
            skipped: Vec::new(),
            detached_spaces: std::collections::BTreeMap::new(),
        });
        match dispatch_report(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            crate::world_runtime::DispatchContext::native(empty),
            Vec::new(),
            None,
            None,
            false,
            crate::world_command_map::OP_RECONCILE,
            0,
            0,
            0,
        ) {
            DispatchVerdict::NoReport => {}
            DispatchVerdict::Applied { .. } => panic!("empty context must not apply"),
            DispatchVerdict::Duplicate => panic!("empty context must not duplicate"),
            DispatchVerdict::Refused { token, .. } => {
                panic!("empty context must not refuse, got {token}")
            }
        }
        assert_eq!(session.pending_views.len(), 1, "view row retained");
        assert_eq!(session.pending_members.len(), 1, "member row retained");
        assert_eq!(session.pending_frames.len(), 1, "frame row retained");
        // Next real dispatch carries every staged row; the fixed-hint
        // window rides plain with no adapter automatic echo.
        let report = build_dispatch_report(
            &mut session,
            &retained,
            &crate::world_runtime::DispatchContext::native(Arc::clone(&ctx)),
            &[],
            1,
            1,
            None,
            None,
            None,
            "req-1",
        )
        .expect("nonempty context reports");
        assert_eq!(report.view_attempts.len(), 1, "view row rides next report");
        assert_eq!(
            report.view_attempts[0].operation_id, "op-9",
            "latest-wins identity preserved"
        );
        assert_eq!(
            report.member_attempts.len(),
            1,
            "member row rides next report"
        );
        assert_eq!(report.frames.len(), 1, "frame row rides next report");
        let wire = report
            .windows
            .iter()
            .find(|w| w.window.0 == "4242_7")
            .expect("homed window rides");
        // V4 carries no adapter float verdict: the fixed-hint fact rides
        // plain (exact geometry + hints, no float claim) and the core owns
        // admission. Prove the neutral input plus the core desired-row
        // membership over that same input.
        assert_eq!(
            wire.hints,
            Some(tiler_core::size_hints::WindowSizeHints {
                min_w: Some(640),
                min_h: Some(480),
                max_w: Some(640),
                max_h: Some(480),
            }),
            "fixed hints ride plain; the core owns admission"
        );
        // The prove engine binds to this session's actual
        // incarnation/generation with production macOS caps, so the wire
        // tokens admit core-side.
        let bound_generation = session.sequencer().bound_generation();
        let incarnation = session.incarnation().to_owned();
        let mut prove_engine =
            tiler_core::world_engine::WorldEngine::new_test_bound_with_capabilities(
                &bound_generation,
                &incarnation,
                crate::world_connection::macos_capabilities(),
            )
            .expect("bound test engine");
        match tiler_protocol::world_admission::handle_report_checked(
            &mut prove_engine,
            &report,
            &[],
        )
        .outcome
        {
            tiler_core::world_engine::WorldOutcome::Accepted(reply)
            | tiler_core::world_engine::WorldOutcome::Duplicate(reply) => {
                let desired = reply
                    .windows
                    .iter()
                    .find(|w| w.lifetime.0 == "4242_7")
                    .expect("core desires the homed window");
                assert!(
                    !desired.floating,
                    "fixed hints do not force float; the core owns admission"
                );
            }
            other => panic!("fixed-hint report must accept, got {other:?}"),
        }
    }

    /// Fresh Launch drops the old lifetime's pending closes through the
    /// real engine queue: an old close staged but refused (or never
    /// reported) must not falsely close a reused same-PID/WID after
    /// relaunch. Stage an old close, Launch the new generation, observe
    /// the same WID as a new fact, and prove the report carries no stale
    /// close; a stale old-generation read then mutates nothing.
    #[test]
    fn fresh_launch_drops_stale_pending_closes_for_reused_wid() {
        use crate::runtime_shared::AppRecord;
        use crate::runtime_types::{ScopedBackendSnapshot, ScopedWindowMeta};

        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), RetainedCore::default());
        // Old lifetime: PID 1001 generation 1 owns WID 7; its close was
        // staged (refused/no-report path) but never incorporated.
        lock_shared(&shared).apps.insert(
            1001,
            AppRecord {
                generation: 1,
                terminated: false,
                rejected_seq: None,
                stop: Arc::new(AtomicBool::new(false)),
                frames: Arc::new(FrameSlot::new()),
                focus: Arc::new(FocusSlot::new()),
                membership: Arc::new(crate::detached_membership::MembershipProbeSlot::new()),
                ready: Arc::new(Mutex::new(Some(Ok(())))),
                worker: None,
                worker_name: "test-1001".to_owned(),
            },
        );
        retained.apps.insert(
            1001,
            RetainedApp {
                generation: 1,
                seq_last: 1,
                cmd_counter: 0,
                windows: Vec::new(),
                focused_wid: None,
                roster: BTreeMap::from([(
                    7,
                    crate::runtime_core::RosterEntry {
                        observed: Some(observed(7)),
                        spaces: vec![1],
                        fullscreen_meta: false,
                        detached_membership: None,
                        minimized_meta: false,
                        hidden_meta: false,
                        excluded: None,

                        role: None,

                        subrole: None,
                        modal: None,
                        resizable: None,
                        layer: None,
                        app_id: None,
                        activation_policy: None,
                    },
                )]),
                roster_incomplete: false,
                roster_cause: String::new(),
            },
        );
        session.pending_closes.insert(WindowId("1001_7".to_owned()));
        session.pending_closes.insert(WindowId("1002_8".to_owned()));
        // Relaunch admits generation 2 in shared state, then the engine
        // owns the Launch job (real queue order, not the helper).
        lock_shared(&shared)
            .apps
            .get_mut(&1001)
            .expect("old app")
            .generation = 2;
        process_job(
            EngineJob::Launch {
                pid: 1001,
                generation: 2,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert!(
            !session
                .pending_closes
                .iter()
                .any(|id| id.0.starts_with("1001_")),
            "fresh Launch drops the old lifetime's pending closes"
        );
        assert!(
            session
                .pending_closes
                .contains(&WindowId("1002_8".to_owned())),
            "unrelated PID closes survive another PID relaunch"
        );
        assert!(
            retained
                .apps
                .get(&1001)
                .expect("relaunched app")
                .roster
                .is_empty(),
            "new generation starts with an empty roster"
        );
        // New lifetime observes the same WID as a live homed fact.
        let snapshot = ScopedBackendSnapshot {
            windows: vec![observed(7)],
            focused_wid: None,
            focus_cg_owned: false,
            focus_evidence: None,
            sys_focus: None,
            global_focus: None,
            meta: vec![ScopedWindowMeta {
                wid: 7,
                spaces: vec![1],
                fullscreen: false,
                minimized: false,
                hidden: false,

                role: None,

                subrole: None,
                modal: None,
                resizable: None,
                layer: None,
                app_id: None,
                activation_policy: None,
            }],
            excluded: 0,
            excluded_reasons: Vec::new(),
            cg_complete: true,
            cg_owner_wids: vec![7],
            cg_alive: Vec::new(),
            revision: 9,
        };
        process_job(
            EngineJob::ScopedObservation {
                pid: 1001,
                generation: 2,
                seq: 1,
                snapshot,

                trace_id: 0,
                intake_us: 0,
                enqueue_us: 0,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        let report = build_dispatch_report(
            &mut session,
            &retained,
            &crate::world_runtime::DispatchContext::native(Arc::clone(&ctx)),
            &[],
            2,
            2,
            None,
            None,
            None,
            "req-2",
        )
        .expect("nonempty context reports");
        assert!(
            !report.closed.iter().any(|id| id.0 == "1001_7"),
            "reused WID carries no stale close"
        );
        assert!(
            report.windows.iter().any(|w| w.window.0 == "1001_7"),
            "new lifetime fact rides the report"
        );
        // Stale old-generation read mutates nothing: roster, hold, and
        // pending closes all keep the new lifetime's truth.
        let stale = ScopedBackendSnapshot {
            windows: vec![observed(7)],
            focused_wid: None,
            focus_cg_owned: false,
            focus_evidence: None,
            sys_focus: None,
            global_focus: None,
            meta: vec![ScopedWindowMeta {
                wid: 7,
                spaces: vec![1],
                fullscreen: false,
                minimized: false,
                hidden: false,

                role: None,

                subrole: None,
                modal: None,
                resizable: None,
                layer: None,
                app_id: None,
                activation_policy: None,
            }],
            excluded: 0,
            excluded_reasons: Vec::new(),
            cg_complete: true,
            cg_owner_wids: vec![7],
            cg_alive: Vec::new(),
            revision: 9,
        };
        let pending_before = session.pending_closes.clone();
        let incomplete_before = retained
            .apps
            .get(&1001)
            .expect("new lifetime")
            .roster_incomplete;
        process_job(
            EngineJob::ScopedObservation {
                pid: 1001,
                generation: 1,
                seq: 99,
                snapshot: stale,

                trace_id: 0,
                intake_us: 0,
                enqueue_us: 0,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        let app = retained.apps.get(&1001).expect("new lifetime");
        assert_eq!(app.generation, 2, "stale read never rolls generation back");
        assert!(app.roster.contains_key(&7), "new fact survives stale read");
        assert_eq!(
            app.roster_incomplete, incomplete_before,
            "stale read clears no new-lifetime gap"
        );
        assert_eq!(
            session.pending_closes, pending_before,
            "stale read stages no close"
        );
    }

    /// Blocker end-to-end through the real dispatch path: known window
    /// homed current, then an AX-empty snapshot with the window server
    /// still listing it. The retained id survives with a hold and no
    /// pending close stages (the old fence pruned it as a current loss).
    /// Same-shape CG-absent proof closes it instead.
    #[test]
    fn cg_alive_empty_observation_retains_current_without_pending_close() {
        use crate::runtime_shared::AppRecord;
        use crate::runtime_types::ScopedBackendSnapshot;

        for (cg_complete, cg_owner, retains) in [
            (true, vec![7u32], true),
            (true, Vec::new(), false),
            (false, Vec::new(), true),
        ] {
            let ctx = ctx();
            let mut seed = RetainedCore::default();
            seed.apps.insert(
                1001,
                RetainedApp {
                    generation: 1,
                    seq_last: 1,
                    cmd_counter: 0,
                    windows: Vec::new(),
                    focused_wid: None,
                    roster: BTreeMap::from([(
                        7,
                        crate::runtime_core::RosterEntry {
                            observed: Some(observed(7)),
                            spaces: vec![1],
                            fullscreen_meta: false,
                            detached_membership: None,
                            minimized_meta: false,
                            hidden_meta: false,
                            excluded: None,

                            role: None,

                            subrole: None,
                            modal: None,
                            resizable: None,
                            layer: None,
                            app_id: None,
                            activation_policy: None,
                        },
                    )]),
                    roster_incomplete: false,
                    roster_cause: String::new(),
                },
            );
            seed.window_domains.insert(
                crate::runtime::window_id(1001, 7),
                DomainKey {
                    output: output(),
                    workspace: WorkspaceId(crate::topology::workspace_key(1)),
                },
            );
            let (mut session, mut retained, shared, inbox, focus_queue) =
                harness(Arc::clone(&ctx), seed);
            lock_shared(&shared).apps.insert(
                1001,
                AppRecord {
                    generation: 1,
                    terminated: false,
                    rejected_seq: None,
                    stop: Arc::new(AtomicBool::new(false)),
                    frames: Arc::new(FrameSlot::new()),
                    focus: Arc::new(FocusSlot::new()),
                    membership: Arc::new(crate::detached_membership::MembershipProbeSlot::new()),
                    ready: Arc::new(Mutex::new(Some(Ok(())))),
                    worker: None,
                    worker_name: "test-1001".to_owned(),
                },
            );
            let snapshot = ScopedBackendSnapshot {
                windows: Vec::new(),
                focused_wid: None,
                focus_cg_owned: false,
                focus_evidence: None,
                sys_focus: None,
                global_focus: None,
                meta: Vec::new(),
                excluded: 0,
                excluded_reasons: Vec::new(),
                cg_complete,
                cg_owner_wids: cg_owner,
                cg_alive: Vec::new(),
                revision: 9,
            };
            process_job(
                EngineJob::ScopedObservation {
                    pid: 1001,
                    generation: 1,
                    seq: 2,
                    snapshot,

                    trace_id: 0,
                    intake_us: 0,
                    enqueue_us: 0,
                },
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
            let app = retained.apps.get(&1001).expect("app");
            assert_eq!(
                app.roster.contains_key(&7),
                retains,
                "cg_complete={cg_complete} retains={retains}"
            );
            if retains {
                // Staged nothing: the live id is unknown-held, never an
                // explicit close.
                assert!(
                    !session
                        .pending_closes
                        .contains(&WindowId("1001_7".to_owned())),
                    "CG-alive/unreadable stages no close"
                );
                assert!(app.roster_incomplete, "retained unknown holds the PID");
            } else {
                // Proven absence pruned the roster and staged the flat
                // close (incorporation may already have drained the
                // outbox into the dispatched report, so the covering
                // emission is the stable witness).
                assert!(
                    lock_shared(&shared).log.iter().any(|entry| {
                        entry.kind == "observation"
                            && entry.outcome == "covering-close"
                            && entry.count == 1
                    }),
                    "proven absence emits the covering close"
                );
            }
        }
    }

    /// Retained truth for the trailing send lane: subject window A on the
    /// current Space (observed focus) plus an occupied trailing, so the
    /// core pends the send under a fresh token. Both rosters carry the
    /// genuine neutral raw capture (see `retained_occupied_trailing`) so
    /// the send subject admits instead of refusing `send-window-unknown`.
    fn retained_send_subject() -> RetainedCore {
        let mut retained = retained_occupied_trailing();
        let subject = observed(7);
        retained.apps.insert(
            4242,
            RetainedApp {
                generation: 7,
                seq_last: 1,
                cmd_counter: 0,
                windows: vec![subject],
                focused_wid: Some(7),
                roster: std::collections::BTreeMap::from([(7, roster_entry(subject, vec![1]))]),
                roster_incomplete: false,
                roster_cause: String::new(),
            },
        );
        retained.window_domains.insert(
            crate::runtime::window_id(4242, 7),
            DomainKey {
                output: output(),
                workspace: WorkspaceId(crate::topology::workspace_key(1)),
            },
        );
        retained.observed_focus = Some(tiler_core::directional::WindowId(
            crate::runtime::window_id(4242, 7),
        ));
        retained
    }

    /// Bootstrap one observation-only report through the real dispatch
    /// path: adoption converges and the trailing lifecycle mints the
    /// spare with full staged state, exactly like production observations
    /// precede input. A trailing send dispatched as the very first report
    /// would refuse (the lifecycle-minted spare has no staged domain yet
    /// in the same pass) - reported core gap, not an adapter guess.
    fn bootstrap_observation(
        session: &mut WorldSession,
        retained: &mut RetainedCore,
        shared: &Arc<Mutex<Shared>>,
        inbox: &Arc<Inbox>,
        focus_queue: &Arc<Mutex<Vec<FocusRequest>>>,
        ctx: &Arc<NativeContext>,
    ) {
        match dispatch_report(
            session,
            retained,
            shared,
            inbox,
            focus_queue,
            8,
            crate::world_runtime::DispatchContext::native(Arc::clone(ctx)),
            Vec::new(),
            None,
            None,
            false,
            crate::world_command_map::OP_RECONCILE,
            0,
            0,
            0,
        ) {
            DispatchVerdict::Applied { .. } | DispatchVerdict::Duplicate => {}
            DispatchVerdict::Refused { token, .. } => {
                panic!("bootstrap observation must apply, got {token}")
            }
            DispatchVerdict::NoReport => panic!("bootstrap observation must report"),
        }
    }

    /// One offline accepted v4 observation through the production typed
    /// ingress (`typed_transact`): the handshake's exact adapter incarnation
    /// and bound core generation, a complete single-output inventory, and
    /// the caller's exact window/native rows. This is the core test
    /// template's detached-fullscreen shape, not a product injection.
    fn fullscreen_observation(
        session: &WorldSession,
        seq: u64,
        windows: Vec<tiler_core::world_report::WindowFact>,
        native: Vec<tiler_core::world_report::NativeObservation>,
    ) -> tiler_core::world_report::WorldReportV4 {
        use tiler_core::world_report::{
            PresentationIngressV4, PresentationRowV4, ScreenReport, WORLD_CONTRACT_VERSION,
        };
        let output = output();
        tiler_core::world_report::WorldReportV4 {
            contract_version: WORLD_CONTRACT_VERSION,
            adapter_incarnation: session.incarnation().to_owned(),
            core_generation: session.sequencer().bound_generation().to_owned(),
            observation_seq: seq,
            request_seq: seq,
            request_id: format!("req-unhomed-{seq}"),
            command_seq: None,
            command: None,
            screens: vec![ScreenReport {
                output: output.clone(),
                full_rect: Some(Rect {
                    x: 0,
                    y: 0,
                    w: 1440,
                    h: 900,
                }),
                work_area: Some(Rect {
                    x: 0,
                    y: 25,
                    w: 1440,
                    h: 875,
                }),
                complete: true,
                scale: 1.0,
                identity: tiler_core::world_report::OutputIdentity::unknown(),
            }],
            held_screens: Vec::new(),
            windows,
            held_windows: Vec::new(),
            closed: Vec::new(),
            native,
            held_native: Vec::new(),
            cursor: None,
            pointer_activity: None,
            warp_spent: None,
            cursor_hit: None,
            focused_global: String::new(),
            foreground_known: false,
            focus_changes: None,
            action_foreground: None,
            action_cached: None,
            action_outputs: Vec::new(),
            primary_output: None,
            inventory_complete: true,
            gesture_barrier: false,
            gesture: None,
            monotonic_ms: 0,
            frames: Vec::new(),
            member_attempts: Vec::new(),
            view_attempts: Vec::new(),
            creation_attempts: Vec::new(),
            held_attempts: Vec::new(),
            state_attempts: Vec::new(),
            visibility_attempts: Vec::new(),
            focus_feedback: Vec::new(),
            presentation: PresentationRowV4::Valid(PresentationIngressV4 {
                foreground: String::new(),
                foreground_minimized: Some(false),
                foreground_maximized: Some(false),
                foreground_fullscreen: Some(false),
                foreground_host_hidden: Some(false),
                foreground_hidden_workspace: Some(false),
                foreground_frame: None,
                chord_held: false,
                move_window: String::new(),
                pager_order: Vec::new(),
                pager_frames: Vec::new(),
                witness: None,
                foreground_out: None,
            }),
            intent_records: Vec::new(),
            renderer_input: None,
        }
    }

    fn accept_fullscreen_observation(
        session: &mut WorldSession,
        seq: u64,
        windows: Vec<tiler_core::world_report::WindowFact>,
        native: Vec<tiler_core::world_report::NativeObservation>,
    ) -> tiler_core::world_report::WorldReplyV4 {
        let report = fullscreen_observation(session, seq, windows, native);
        match crate::world_dispatch::typed_transact(session, &report) {
            tiler_core::world_engine::WorldOutcome::Accepted(reply) => reply,
            other => panic!("fullscreen observation {seq} must be accepted, got {other:?}"),
        }
    }

    fn fullscreen_fact(
        window: &str,
        surface: Option<&str>,
    ) -> tiler_core::world_report::WindowFact {
        use tiler_core::world_report::{
            ActivationPolicy, NativeWorkspaceFact, VisibilityFact, WindowType,
        };
        let output = output();
        tiler_core::world_report::WindowFact {
            window: WindowId(window.to_owned()),
            output: Some(output.clone()),
            rect: Some(Rect {
                x: 100,
                y: 0,
                w: 800,
                h: 600,
            }),
            fullscreen: Some(surface.is_some()),
            // macOS declares native sticky/maximize state unsupported; a
            // Some here would grade the whole row into held_windows.
            maximized: None,
            sticky: None,
            minimized: Some(false),
            hints: Some(WindowSizeHints::none()),
            native_workspace: if surface.is_some() {
                NativeWorkspaceFact::Null
            } else {
                NativeWorkspaceFact::Value("space-1".to_owned())
            },
            host_hidden: Some(false),
            // These facts are declared unavailable by the real macOS
            // handshake; reporting them would hold the row and leave the
            // classifier unknown instead of exercising the slot.
            privileged: None,
            managed: None,
            accepts_input: None,
            activation_inhibited: None,
            tool_window: None,
            owned: None,
            transient: None,
            modal: Some(false),
            resizable: Some(true),
            above: None,
            below: None,
            owner: None,
            parent: None,
            role: None,
            app_id: None,
            executable: None,
            process_id: Some("foreign-pid".to_owned()),
            class: None,
            title: None,
            window_type: Some(WindowType::Normal),
            activation_policy: Some(ActivationPolicy::Regular),
            layer: Some(0),
            shell_surface: None,
            fullscreen_owner: None,
            fullscreen_exitable: None,
            suppression_available: None,
            visibility: VisibilityFact {
                visible: Some(true),
                suppression_owned: None,
            },
            detached_surface: surface.map(|surface| tiler_core::world_report::DetachedRef {
                output: output.clone(),
                surface: tiler_core::ids::DetachedSurfaceId::parse(surface)
                    .expect("fullscreen surface id"),
            }),
            home_seed: None,
        }
    }

    fn fullscreen_native_row() -> tiler_core::world_report::NativeObservation {
        tiler_core::world_report::NativeObservation {
            output: output(),
            native_order: vec!["space-1".to_owned(), "space-2".to_owned()],
            current_native: Some("space-1".to_owned()),
            occupancy: vec![
                tiler_core::world_report::NativeOccupancy {
                    native: "space-1".to_owned(),
                    count: None,
                },
                tiler_core::world_report::NativeOccupancy {
                    native: "space-2".to_owned(),
                    count: None,
                },
            ],
            current_known: true,
            detached_current: None,
        }
    }

    fn fullscreen_action(
        reply: &tiler_core::world_report::WorldReplyV4,
        surface: &str,
    ) -> InputSemanticAction {
        let slot = reply
            .presentation
            .pager
            .iter()
            .flat_map(|screen| screen.detached.iter().map(move |slot| (screen, slot)))
            .find(|(_, slot)| slot.surface.surface.as_str() == surface)
            .expect("reply publishes the detached slot");
        InputSemanticAction::IndicatorSelectFullscreenSlot {
            output: slot.0.output.clone(),
            surface: surface.to_owned(),
            rendered_generation: reply.core_generation.clone(),
            rendered_revision: reply.state_revision,
            rendered_observation_seq: reply.based_on_observation_seq,
        }
    }

    fn render_slot_surface(
        reply: &tiler_core::world_report::WorldReplyV4,
    ) -> tiler_core::world_report::DetachedRef {
        reply
            .presentation
            .pager
            .iter()
            .flat_map(|screen| screen.detached.iter())
            .find(|slot| slot.surface.surface.as_str() == "fullscreen-900")
            .expect("reply publishes the detached slot")
            .surface
            .clone()
    }

    fn last_fullscreen_reply(session: &WorldSession) -> tiler_core::world_report::WorldReplyV4 {
        session
            .sequencer()
            .last_reply()
            .expect("accepted observation leaves a reply")
    }

    /// A stale-stamp slot click submits the ordinary command; core mints
    /// no transfer, so at most an unbound claim stages and the drain
    /// refuses it without actuation. The load-bearing assertion is that
    /// no detached destination/member ever binds.
    fn assert_fullscreen_click_unbound_without_detached_binding(
        session: &mut WorldSession,
        retained: &mut RetainedCore,
        shared: &Arc<Mutex<Shared>>,
        inbox: &Arc<Inbox>,
        focus_queue: &Arc<Mutex<Vec<FocusRequest>>>,
        action: InputSemanticAction,
    ) {
        handle_select_action_with(
            session,
            retained,
            shared,
            inbox,
            focus_queue,
            8,
            ClaimedSelect::indicator(action, 900, 1, 10),
            true,
        );
        let mut guard = lock_shared(shared);
        if let Some(claim) = guard.select_pending.pop_front() {
            assert!(
                claim.select_detached_surface.is_none() && claim.select_detached_member.is_none(),
                "a stale click never binds a detached destination: {claim:?}"
            );
        }
        assert!(!guard.select_busy);
    }

    fn assert_fullscreen_click_refused_without_claim(
        session: &mut WorldSession,
        retained: &mut RetainedCore,
        shared: &Arc<Mutex<Shared>>,
        inbox: &Arc<Inbox>,
        focus_queue: &Arc<Mutex<Vec<FocusRequest>>>,
        action: InputSemanticAction,
    ) {
        let refused_before = lock_shared(shared).diagnostics.input_select_refused;
        handle_select_action_with(
            session,
            retained,
            shared,
            inbox,
            focus_queue,
            8,
            ClaimedSelect::indicator(action, 900, 1, 9),
            true,
        );
        let guard = lock_shared(shared);
        assert_eq!(
            guard.diagnostics.input_select_refused,
            refused_before + 1,
            "the click refuses before any dispatch"
        );
        assert!(
            guard.select_pending.is_empty(),
            "no staged owner claim: the native pinned route never runs"
        );
        assert_eq!(
            guard.diagnostics.input_select_enqueued, 0,
            "no claim enqueued, so no Mission Control post is reachable"
        );
        assert!(!guard.select_busy);
    }

    #[test]
    fn unhomed_fullscreen_click_uses_the_render_stamp_not_the_latest_snapshot() {
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(ctx(), RetainedCore::default());
        mount_current_unhomed_fullscreen(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            false,
        );
        let render = last_fullscreen_reply(&session);
        let render_slot = render
            .presentation
            .pager
            .iter()
            .flat_map(|screen| screen.detached.iter())
            .find(|slot| slot.surface.surface.as_str() == "fullscreen-900")
            .expect("accepted reply publishes the detached slot");
        assert!(!render_slot.current, "the slot renders off-current");

        // Positive control: the current render's exact stamp submits the
        // ordinary detached command and stages the native pinned claim
        // with the reply-bound frozen destination.
        let current = fullscreen_action(&render, "fullscreen-900");
        let refused_before = lock_shared(&shared).diagnostics.input_select_refused;
        let enqueued_before = lock_shared(&shared).diagnostics.input_select_enqueued;
        handle_select_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::indicator(current, 900, 1, 10),
            true,
        );
        let mut guard = lock_shared(&shared);
        assert_eq!(
            guard.diagnostics.input_select_refused, refused_before,
            "the current render stamp authorizes without refusal"
        );
        assert_eq!(guard.diagnostics.input_select_enqueued, enqueued_before + 1);
        let claim = guard.select_pending.front().cloned().expect("claim stored");
        let member = claim
            .select_detached_member
            .clone()
            .expect("the frozen member rides the claim");
        assert_eq!(member.window.0, "5000_9");
        assert_eq!(
            claim.select_detached_surface,
            crate::runtime_types::detached_sid(&render_slot_surface(&render)),
            "the claim binds the reply's exact detached surface"
        );
        assert!(claim.select_detached_enabled);
        assert!(claim.operation_id.is_some());
        let output_id = output();
        assert_eq!(
            claim.select_target_output.as_deref(),
            Some(output_id.0.as_str())
        );
        assert_eq!(
            claim.select_baseline,
            Some(crate::runtime_types::SelectPhysical::Desktop(1)),
            "the claim binds the reply's typed source baseline"
        );
        guard.select_pending.pop_front();
        drop(guard);

        // A newer accepted observation over the same mounted topology
        // keeps the same eligible slot (same output/surface/SID); only
        // the accepted reply stamp moves.
        let mounted_ctx = lock_shared(&shared)
            .native_context
            .clone()
            .expect("mounted native context");
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &mounted_ctx,
        );
        let latest = last_fullscreen_reply(&session);
        assert_ne!(
            (latest.state_revision, latest.based_on_observation_seq),
            (render.state_revision, render.based_on_observation_seq),
            "a newer accepted observation advances the render stamp"
        );
        // The click rendered at N submits its rendered stamp through the
        // ordinary command; after N+1 the core's prepare refuses the stale
        // stamp, so no detached destination binds.
        assert_fullscreen_click_unbound_without_detached_binding(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            fullscreen_action(&render, "fullscreen-900"),
        );
        // A click with no rendered generation never dispatches.
        assert_fullscreen_click_unbound_without_detached_binding(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            InputSemanticAction::IndicatorSelectFullscreenSlot {
                output: latest.presentation.pager[0].output.clone(),
                surface: "fullscreen-900".to_owned(),
                rendered_generation: String::new(),
                rendered_revision: latest.state_revision,
                rendered_observation_seq: latest.based_on_observation_seq,
            },
        );
    }

    #[test]
    fn unhomed_fullscreen_click_refuses_after_retirement_or_reuse() {
        // Retirement: the surface leaves fullscreen. The N click still
        // carries the render stamp, but no slot/current evidence remains.
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(ctx(), RetainedCore::default());
        let render = accept_fullscreen_observation(
            &mut session,
            1,
            vec![fullscreen_fact("win-fs", Some("fullscreen-900"))],
            vec![fullscreen_native_row()],
        );
        let exited = accept_fullscreen_observation(
            &mut session,
            2,
            vec![fullscreen_fact("win-fs", None)],
            vec![fullscreen_native_row()],
        );
        assert!(
            exited
                .presentation
                .pager
                .iter()
                .flat_map(|screen| screen.detached.iter())
                .all(|slot| slot.surface.surface.as_str() != "fullscreen-900"),
            "native exit removes the slot from the reply"
        );
        assert_fullscreen_click_refused_without_claim(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            fullscreen_action(&render, "fullscreen-900"),
        );

        // Reuse: the same window lifetime now belongs to a different
        // detached surface, so the old surface identity is gone even under
        // the newest stamp.
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(ctx(), RetainedCore::default());
        let render = accept_fullscreen_observation(
            &mut session,
            1,
            vec![fullscreen_fact("win-fs", Some("fullscreen-900"))],
            vec![fullscreen_native_row()],
        );
        let reused = accept_fullscreen_observation(
            &mut session,
            2,
            vec![fullscreen_fact("win-fs", Some("fullscreen-901"))],
            vec![fullscreen_native_row()],
        );
        assert!(
            reused
                .presentation
                .pager
                .iter()
                .flat_map(|screen| screen.detached.iter())
                .any(|slot| slot.surface.surface.as_str() == "fullscreen-901"),
            "the reused lifetime publishes its new surface"
        );
        assert_fullscreen_click_refused_without_claim(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            fullscreen_action(&render, "fullscreen-900"),
        );
        // Even the newest stamp cannot revive the retired surface identity:
        // the ordinary command names a surface the fresh reply no longer
        // publishes, so no transfer binds.
        assert_fullscreen_click_refused_without_claim(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            InputSemanticAction::IndicatorSelectFullscreenSlot {
                output: reused.presentation.pager[0].output.clone(),
                surface: "fullscreen-900".to_owned(),
                rendered_generation: reused.core_generation.clone(),
                rendered_revision: reused.state_revision,
                rendered_observation_seq: reused.based_on_observation_seq,
            },
        );
    }

    #[test]
    fn current_fullscreen_slot_click_routes_through_the_ordinary_detached_command() {
        // Direct routing coverage: clicking the already-current slot
        // submits the same ordinary SelectDetached command as any slot.
        // Core settles it redundant (no transfer), and the claim binds
        // the exact output/surface/member plus the redundant disposition
        // for the drain's zero-correlated-transfer guard.
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(ctx(), RetainedCore::default());
        mount_current_unhomed_fullscreen(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            true,
        );
        let reply = last_fullscreen_reply(&session);
        let action = fullscreen_action(&reply, "fullscreen-900");
        let refused_before = lock_shared(&shared).diagnostics.input_select_refused;
        handle_select_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::indicator(action, 900, 1, 10),
            true,
        );
        let guard = lock_shared(&shared);
        assert_eq!(
            guard.diagnostics.input_select_refused, refused_before,
            "the current slot authorizes without refusal"
        );
        assert_eq!(guard.diagnostics.input_select_enqueued, 1);
        let claim = guard.select_pending.front().cloned().expect("claim stored");
        assert_eq!(
            claim.select_detached_surface,
            crate::runtime_types::detached_sid(&render_slot_surface(&reply))
        );
        assert!(
            claim.select_detached_member.is_some(),
            "the frozen member rides the claim"
        );
        assert_eq!(
            claim.select_baseline,
            Some(crate::runtime_types::SelectPhysical::Detached(900)),
            "the claim binds the typed detached source baseline"
        );
        assert!(
            claim.select_target_workspace.is_none(),
            "a redundant select mints no view target"
        );
        drop(guard);
        assert!(
            session.last_dispositions.iter().any(|entry| matches!(
                entry.disposition,
                tiler_core::world_report::CommandDisposition::RedundantDetached(_)
            )),
            "core marks the exact-current select redundant: {:?}",
            session.last_dispositions
        );
    }

    /// Observe Desktop 1 first, then a born-fullscreen lifetime with no Home.
    fn mount_current_unhomed_fullscreen(
        session: &mut WorldSession,
        retained: &mut RetainedCore,
        shared: &Arc<Mutex<Shared>>,
        inbox: &Arc<Inbox>,
        focus_queue: &Arc<Mutex<Vec<FocusRequest>>>,
        detached_current: bool,
    ) {
        // First observe the ordinary Desktop 1 topology so the core adopts
        // the logical ring and current view through the production path.
        let desktop = ctx();
        bootstrap_observation(session, retained, shared, inbox, focus_queue, &desktop);
        // Then install the unhomed fullscreen surface: physically current
        // (`detached_current`) or off-current beside Desktop 1, keeping
        // every user Desktop known either way.
        let fullscreen = Arc::new(NativeContext {
            revision: 10,
            domains: vec![domain(1, !detached_current), domain(277, false)],
            skipped: Vec::new(),
            detached_spaces: BTreeMap::from([(900u64, (1u32, detached_current))]),
        });
        let mut window = observed(9);
        window.fullscreen = true;
        window.x = 0;
        window.y = 0;
        window.w = 1440;
        window.h = 900;
        let mut entry = roster_entry(window, Vec::new());
        entry.fullscreen_meta = true;
        entry.detached_membership = Some((fullscreen.revision, 900));
        *retained = RetainedCore::default();
        retained.apps.insert(
            5000,
            RetainedApp {
                generation: 1,
                seq_last: 1,
                cmd_counter: 0,
                windows: vec![window],
                focused_wid: None,
                roster: BTreeMap::from([(9, entry)]),
                roster_incomplete: false,
                roster_cause: String::new(),
            },
        );
        {
            let mut guard = lock_shared(shared);
            guard.native_context = Some(Arc::clone(&fullscreen));
            guard.topology_revision = fullscreen.revision;
        }
        bootstrap_observation(session, retained, shared, inbox, focus_queue, &fullscreen);
    }

    /// Prove the reproduction setup before asserting the select outcome:
    /// the accepted observation names the unhomed fullscreen as the exact
    /// physical current, and the core's logical view is still Desktop 1
    /// (`ws-1`, bound natively to `space-1`).
    fn assert_current_unhomed_desktop1(session: &mut WorldSession) {
        let reply = last_fullscreen_reply(session);
        let slot = reply
            .presentation
            .pager
            .iter()
            .flat_map(|screen| screen.detached.iter())
            .find(|slot| slot.surface.surface.as_str() == "fullscreen-900")
            .expect("the accepted reply publishes the detached slot");
        assert!(
            slot.current,
            "the fullscreen surface is the physically current Space"
        );
        assert_eq!(slot.surface.output, output());
        assert_eq!(
            session.engine_mut().logical_view("macos-display-1"),
            Some("ws-1".to_owned()),
            "the core still treats Desktop 1 as the logical current"
        );
        assert_eq!(
            session.engine_mut().preview_selection(
                &tiler_core::world_report::WorldCommand::SelectNumbered {
                    output: None,
                    index: 1,
                }
            ),
            tiler_core::world_engine::SelectionResolution::Existing {
                output: output(),
                workspace: "ws-1".to_owned(),
            },
            "numbered 1 resolves to the same logical Desktop 1"
        );
        assert_eq!(
            session
                .engine_mut()
                .native_selection_binding(&DomainKey {
                    output: output(),
                    workspace: WorkspaceId("ws-1".to_owned()),
                })
                .as_deref(),
            Some("space-1"),
            "the existing Desktop 1 binding is live"
        );
    }

    /// Two separate displays for the grouped/pinned submit seam. The main
    /// display physically shows the detached fullscreen Space (current 900)
    /// while its user Desktop row still holds Desktop 1; the secondary
    /// display is an ordinary Desktop.
    fn desktop_return_publication() -> (
        crate::runtime_shared::PublishedDisplayInputs,
        Vec<crate::ffi::SlsDisplayRow>,
    ) {
        let published = crate::runtime_shared::PublishedDisplayInputs {
            displays: vec![
                crate::topology::DisplayGeometry {
                    cg_id: 1,
                    uuid: Some("display-a".to_owned()),
                    cg_bounds: None,
                    visible: None,
                    scale: 2.0,
                },
                crate::topology::DisplayGeometry {
                    cg_id: 2,
                    uuid: Some("display-b".to_owned()),
                    cg_bounds: None,
                    visible: None,
                    scale: 2.0,
                },
            ],
            separate: Some(true),
        };
        let rows = vec![
            crate::ffi::SlsDisplayRow {
                identifier: Some("display-a".to_owned()),
                spaces: vec![1, 277, 900],
                current: Some(900),
            },
            crate::ffi::SlsDisplayRow {
                identifier: Some("display-b".to_owned()),
                spaces: vec![11, 12],
                current: Some(11),
            },
        ];
        (published, rows)
    }

    fn assert_current_unhomed_desktop_return(input: ClaimedSelect) {
        use crate::workspace_select::{SelectGates, SelectionState, drain_claimed_select_with};

        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(ctx(), RetainedCore::default());
        mount_current_unhomed_fullscreen(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            true,
        );
        assert_current_unhomed_desktop1(&mut session);

        let indicator = input.expected_sid.is_some();
        handle_select_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            input,
            true,
        );
        let claim = lock_shared(&shared)
            .select_pending
            .pop_front()
            .expect("the explicit selection stages one claim");
        assert!(
            claim.operation_id.is_some(),
            "the applied select carries its operation identity"
        );
        assert_eq!(
            (
                claim.select_target_output.as_deref(),
                claim.select_target_workspace.as_deref(),
                claim.select_native_binding.as_deref(),
                claim.select_baseline,
            ),
            (
                Some("macos-display-1"),
                Some("ws-1"),
                Some("space-1"),
                Some(SelectPhysical::Detached(900)),
            ),
            "the applied claim keeps the exact Desktop 1 target (operation {:?}, expected_sid {:?}, revision {:?})",
            claim.operation_id,
            claim.expected_sid,
            claim.topology_revision,
        );
        assert_current_unhomed_desktop1(&mut session);
        let reply = session.sequencer().last_reply().expect("select reply");
        assert!(
            reply.focus_request.is_none(),
            "same logical view cannot mint focus"
        );
        assert!(
            reply.windows.is_empty(),
            "no Home or writes for the fullscreen window"
        );

        let (published, rows) = desktop_return_publication();
        let pinned = if indicator {
            crate::select_owner::multi_indicator_submit_display(&claim, &published, &rows)
        } else {
            crate::select_owner::multi_keyboard_submit_display(&claim, &published, &rows)
        };
        assert_eq!(pinned, Ok((0, 1, "display-a".to_owned())));
        let mut backend = FakeBackend::new(&[1, 277], 900, &[]);
        backend.revision = 10;
        let success = drain_claimed_select_with(
            &mut SelectionState::default(),
            &mut backend,
            claim,
            &SelectGates {
                session_unlocked: true,
                secure_active: false,
                lock_screen: false,
            },
            true,
        )
        .expect("the pinned route returns from the fullscreen to Desktop 1");
        assert_eq!(success.setter, FrameSetter::Accepted);
        assert_eq!(success.effect.from, 900);
        assert_eq!(success.effect.target, 1);
        assert_eq!(success.pre, Some(SelectPhysical::Detached(900)));
        assert_eq!(success.post, Some(SelectPhysical::Desktop(1)));
        assert_eq!(backend.selects, vec![1]);
        assert_eq!(
            backend.detached_selects, 1,
            "use the pinned fullscreen route"
        );
    }

    #[test]
    fn current_unhomed_verified_desktop_indicator_click_returns_to_bound_desktop() {
        assert_current_unhomed_desktop_return(ClaimedSelect::indicator(
            InputSemanticAction::IndicatorSelectWorkspace {
                output: "macos-display-1".to_owned(),
                workspace: "ws-1".to_owned(),
            },
            1,
            1,
            10,
        ));
    }

    #[test]
    fn current_unhomed_numbered_chord_returns_to_bound_desktop() {
        assert_current_unhomed_desktop_return(ClaimedSelect::tap(
            InputSemanticAction::WorkspaceSelect { index: 1 },
        ));
    }

    #[test]
    fn trailing_send_dispatch_binds_subject_pins() {
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), retained_send_subject());
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        handle_send_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSend {
                index: 0,
                follow: true,
            }),
            true,
        );
        let guard = lock_shared(&shared);
        let claim = guard
            .select_pending
            .front()
            .cloned()
            .expect("send claim stored");
        // Original admitted pins survive verbatim (never re-sampled): the
        // owner binds its prepared target to exactly these.
        assert_eq!(claim.send_subject.as_deref(), Some("4242_7"));
        assert_eq!(claim.send_generation, Some(7));
        assert_eq!(
            claim.send_source,
            Some(DomainKey {
                output: output(),
                workspace: WorkspaceId(crate::topology::workspace_key(1)),
            })
        );
        // No admission SID (the Space may not exist yet) - only the
        // admission revision rides so the owner detects pre-preparation
        // moves.
        assert_eq!(claim.expected_sid, None);
        assert_eq!(claim.topology_revision, Some(9));
        assert_eq!(guard.diagnostics.input_select_enqueued, 1);
    }

    #[test]
    fn trailing_send_production_wrapper_armed() {
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), retained_send_subject());
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        handle_send_action(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSend {
                index: 0,
                follow: true,
            }),
        );
        assert!(
            !lock_shared(&shared).select_pending.is_empty(),
            "armed production stores the trailing send claim"
        );
    }

    #[test]
    fn cached_two_display_topology_refuses_send_before_core_with_one_display_control() {
        // Dev trace 2026-12-01: Ctrl+Shift+2 on two displays was admitted
        // by core as a send-and-follow transfer, then refused by the
        // effect-side single-display rule, stranding it `transfer-in-flight`.
        // The fresh cached display rows must refuse before command
        // submission; one display still sends.
        let send = || InputSemanticAction::WorkspaceSend {
            index: 2,
            follow: true,
        };

        // Positive control: one cached display row reaches the core.
        {
            let ctx = ctx();
            let (mut session, mut retained, shared, inbox, focus_queue) =
                harness(Arc::clone(&ctx), retained_send_subject());
            bootstrap_observation(
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                &ctx,
            );
            lock_shared(&shared).topology = Some(display_snapshot(false, ctx.revision));
            let replies_before = lock_shared(&shared).diagnostics.core_replies.clone();
            process_job(
                EngineJob::InputAction {
                    action: send(),
                    trace_id: 0,
                    intake_us: 0,
                    enqueue_us: 0,
                },
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
            let guard = lock_shared(&shared);
            assert_ne!(
                guard.diagnostics.core_replies, replies_before,
                "one cached display row still submits a core command"
            );
            assert!(
                !guard
                    .log
                    .iter()
                    .any(|entry| entry.outcome == "refused-send-single-display"),
                "the single-display refusal never fires for one row"
            );
        }

        // Two fresh cached display rows: refuse before the core sees the
        // command, and report the rule plus the proven display count.
        {
            let ctx = ctx();
            let (mut session, mut retained, shared, inbox, focus_queue) =
                harness(Arc::clone(&ctx), retained_send_subject());
            bootstrap_observation(
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                &ctx,
            );
            let snapshot = display_snapshot(true, ctx.revision);
            let (two_display_ctx, skipped) =
                NativeContext::derive(&snapshot, &|_| Some(crate::ffi::SlsSpaceType::User));
            assert!(
                skipped.is_empty(),
                "both displays derive usable domains: {skipped:?}"
            );
            {
                let mut guard = lock_shared(&shared);
                guard.topology = Some(snapshot);
                guard.native_context = Some(Arc::new(two_display_ctx));
            }
            let (replies_before, refused_before, enqueued_before, transfers_before) = {
                let guard = lock_shared(&shared);
                (
                    guard.diagnostics.core_replies.clone(),
                    guard.diagnostics.input_select_refused,
                    guard.diagnostics.input_select_enqueued,
                    session.engine_mut().retained_transfers().len(),
                )
            };
            process_job(
                EngineJob::InputAction {
                    action: send(),
                    trace_id: 0,
                    intake_us: 0,
                    enqueue_us: 0,
                },
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
            let guard = lock_shared(&shared);
            assert_eq!(
                guard.diagnostics.core_replies, replies_before,
                "the refusal precedes any core command submission"
            );
            assert_eq!(
                guard.diagnostics.input_select_refused,
                refused_before + 1,
                "the single-display refusal is counted"
            );
            assert_eq!(
                guard.diagnostics.input_select_enqueued, enqueued_before,
                "no send claim is enqueued for the drain"
            );
            assert!(
                guard.select_pending.is_empty(),
                "no claim reaches the drain"
            );
            assert!(!guard.select_claim_pending, "no drain wake is published");
            let entry = guard
                .log
                .iter()
                .rev()
                .find(|entry| entry.outcome == "refused-send-single-display")
                .expect("the specific single-display refusal is logged");
            assert_eq!(entry.kind, "input");
            assert_eq!(
                entry.count, 2,
                "the log carries the proven display-row count"
            );
            drop(guard);
            assert_eq!(
                session.engine_mut().retained_transfers().len(),
                transfers_before,
                "no core transfer starts for the refused send"
            );
        }
    }

    /// The adapter no longer substitutes observed foreground or refuses an
    /// operation row before dispatch when it holds no local focus: the row
    /// dispatches the closed current-focus marker and the core decides. Here
    /// the host reports no foreground, yet the core's retained canonical
    /// subject still owns the cursor, so the operation applies to the
    /// core-resolved window — never an adapter refusal or guess.
    #[test]
    fn operation_without_local_focus_dispatches_and_core_resolves() {
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), retained_send_subject());
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        retained.observed_focus = None;
        retained.observed_focus_known = false;
        process_job(
            EngineJob::InputAction {
                action: InputSemanticAction::ToggleOrientation,
                trace_id: 0,
                intake_us: 0,
                enqueue_us: 0,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        let guard = lock_shared(&shared);
        assert_eq!(guard.diagnostics.input_forwarded, 1);
        assert_eq!(
            guard.diagnostics.input_refused_no_focus, 0,
            "no pre-dispatch observed-focus refusal remains"
        );
        assert_eq!(
            guard
                .diagnostics
                .core_replies
                .get("toggle-orientation-accepted")
                .copied(),
            Some(1),
            "core resolves the retained subject and applies: {:?}",
            guard.diagnostics.core_replies
        );
        assert!(
            !guard
                .diagnostics
                .core_replies
                .keys()
                .any(|k| k == "toggle-orientation-rejected-focus-unknown"),
            "no focus-unknown with a retained canonical subject"
        );
    }

    use crate::input_eligibility::AdmissionRefusal;

    /// Production ingress for one KeyDown: the tile's own chord specs, the
    /// real drain helper with a test verdict, the real channel mapping, and
    /// the real input-owner precomputed chord table. Returns the action the
    /// live source would enqueue, or `None` when the drain refuses.
    fn ingress_action(
        modifier: crate::config::ProbeModifier,
        bindings: &[crate::runtime_types::TileBinding],
        key_code: u32,
        verdict: Result<(), AdmissionRefusal>,
    ) -> Option<InputSemanticAction> {
        use crate::native_input::{drain_received_hit, tap_specs_for};
        let table = crate::runtime_input::chord_table(modifier, bindings);
        let specs = tap_specs_for(modifier, bindings);
        let (flags, _) = crate::input::cg_flag_bits(modifier);
        let hit = crate::ffi::TapHit {
            key_code,
            down: true,
            flags,
            tap_us: 0,
        };
        let event = drain_received_hit(&specs, &hit, || verdict).ok()?;
        crate::runtime_input::action_for_key_down(&table, event.flags, event.key_code)
    }

    #[test]
    fn ctrl_y_empty_space_flips_mode_through_production_ingress_and_core() {
        // The cutover through production: the tile's own Ctrl+Y spec and
        // chord table, owner triage, channel drain, and the real core. The
        // admitted chord dispatches on a known EMPTY current Space (no
        // focused window, no publisher record) and flips the workspace mode;
        // a denied admission never yields an action.
        use crate::input_policy::KEY_Y;
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), retained_send_subject());
        // Fresh launch, no pointer movement, no focus-follows: the
        // pointer is already readable, so each report build carries
        // the current point read directly (the off-mode point read in
        // `build_report`); core resolves the active output from that
        // same-report point. Off-macOS that live read is absent, so
        // install the test reader seam for the already-readable point.
        session.set_off_point_reader(fake_off_point);
        lock_shared(&shared).config.topology_mode = crate::runtime_types::TopologyMode::Native;
        lock_shared(&shared).focus_evidence = Some(crate::runtime_types::FocusEvidence {
            frontmost_pid: Some(4242),
            frontmost_bundle: None,
            ax_focus: None,
        });
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        assert_fixture_admitted(&session, &retained);
        retained.observed_focus = None;
        retained.observed_focus_known = false;
        let catalogue = crate::native_input::tile_catalogue();
        let modifier = crate::config::ProbeModifier::Ctrl;
        assert_eq!(
            ingress_action(
                modifier,
                &catalogue,
                KEY_Y,
                Err(AdmissionRefusal::OutOfScope),
            ),
            None,
            "denied admission never reaches the input owner's action"
        );
        let action = ingress_action(modifier, &catalogue, KEY_Y, Ok(()))
            .expect("admitted Ctrl+Y maps through the production chord table");
        assert_eq!(action, InputSemanticAction::ToggleWorkspaceTiling);
        let logical = {
            let guard = lock_shared(&shared);
            guard
                .last_pager_bindings
                .iter()
                .find(|row| row.output == output().0 && row.native.as_deref() == Some("space-1"))
                .expect("bootstrap binds the seeded native domain")
                .workspace
                .clone()
        };
        let forwarded = lock_shared(&shared).diagnostics.input_forwarded;
        process_job(
            EngineJob::InputAction {
                action,
                trace_id: 0,
                intake_us: 0,
                enqueue_us: 0,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.input_forwarded,
            forwarded + 1
        );
        let mode = |session: &WorldSession| {
            session
                .sequencer()
                .last_reply()
                .and_then(|reply| {
                    reply
                        .workspaces
                        .iter()
                        .find(|row| row.output == output() && row.id == logical)
                        .map(|row| row.tiling_mode)
                })
                .expect("the applied reply carries the toggled workspace")
        };
        assert_eq!(
            mode(&session),
            tiler_core::world_report::TilingMode::Floating,
            "empty-Space Ctrl+Y flips the current workspace"
        );
        assert!(
            lock_shared(&shared).last_desired.is_empty(),
            "floating authorizes no frame writes"
        );
    }

    #[test]
    fn ctrl_y_startup_ffc_first_point_flips_known_focus_stays_put() {
        // Persisted focus-follows on at startup, before the observer's
        // first sample lands: no stored sample, no gap. Known focus
        // stays on 4242_7 while the point lies inside the other
        // retained window's frame (4243_9). The implicit toggle's own
        // report carries the already-readable point (hit `None`); core
        // resolves the active output from it and only seeds its
        // preceding cursor pair. Hitless, it must mint no focus, raise,
        // or warp effect, leave focus put, and flip only space-1's
        // mode. A second press flips back from the latched active
        // output without a repeat point read (no display crossing).
        // (The no-focus default shape stays covered separately by
        // `ctrl_y_empty_space_flips_mode_through_production_ingress_and_core`.)
        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) = harness_with_session(
            focus_follows_session(),
            Arc::clone(&ctx),
            retained_send_subject(),
        );
        assert!(session.engine_mut().focus_follows_cursor());
        session.set_off_point_reader(startup_fallback_point);
        lock_shared(&shared).config.topology_mode = crate::runtime_types::TopologyMode::Native;
        lock_shared(&shared).focus_evidence = Some(crate::runtime_types::FocusEvidence {
            frontmost_pid: Some(4242),
            frontmost_bundle: None,
            ax_focus: None,
        });
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        assert_fixture_admitted(&session, &retained);
        assert_eq!(
            STARTUP_FALLBACK_READS.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "bootstrap consumed no startup point read"
        );
        assert_eq!(
            retained.observed_focus.as_ref().map(|w| w.0.as_str()),
            Some("4242_7"),
            "known focus starts on 4242_7, not the window under the point"
        );
        let logical = |native: &str| {
            lock_shared(&shared)
                .last_pager_bindings
                .iter()
                .find(|row| row.output == output().0 && row.native.as_deref() == Some(native))
                .unwrap_or_else(|| panic!("bootstrap binds {native}"))
                .workspace
                .clone()
        };
        let logical1 = logical("space-1");
        let logical277 = logical("space-277");
        let press = |session: &mut WorldSession,
                     retained: &mut RetainedCore,
                     shared: &Arc<Mutex<Shared>>,
                     inbox: &Arc<Inbox>,
                     focus_queue: &Arc<Mutex<Vec<FocusRequest>>>| {
            process_job(
                EngineJob::InputAction {
                    action: InputSemanticAction::ToggleWorkspaceTiling,
                    trace_id: 0,
                    intake_us: 0,
                    enqueue_us: 0,
                },
                session,
                retained,
                shared,
                inbox,
                focus_queue,
                8,
            );
        };
        let mode = |session: &WorldSession, id: &str| {
            session
                .sequencer()
                .last_reply()
                .and_then(|reply| {
                    reply
                        .workspaces
                        .iter()
                        .find(|row| row.output == output() && row.id == id)
                        .map(|row| row.tiling_mode)
                })
                .unwrap_or_else(|| panic!("reply carries {id}"))
        };
        press(&mut session, &mut retained, &shared, &inbox, &focus_queue);
        assert_eq!(
            STARTUP_FALLBACK_READS.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the first startup toggle reads the point exactly once"
        );
        assert_eq!(
            mode(&session, &logical1),
            tiler_core::world_report::TilingMode::Floating,
            "first-point toggle flips the active workspace"
        );
        assert_eq!(
            mode(&session, &logical277),
            tiler_core::world_report::TilingMode::Tiled,
            "the other workspace is untouched"
        );
        assert!(
            session.cursor_sample().is_none(),
            "the fallback stores no observer sample"
        );
        assert_eq!(
            retained.observed_focus.as_ref().map(|w| w.0.as_str()),
            Some("4242_7"),
            "retained focus stays put on 4242_7"
        );
        {
            let reply = session.sequencer().last_reply().expect("the toggle reply");
            assert!(
                reply.focus_request.is_none(),
                "the reply carries no new focus request"
            );
            assert!(
                reply.warp_request.is_none(),
                "the reply carries no warp request"
            );
        }
        {
            let guard = lock_shared(&shared);
            assert_eq!(guard.diagnostics.focus_dispatched, 0, "no focus effect");
            assert!(
                guard.last_desired.is_empty(),
                "floating authorizes no frame writes or raise"
            );
        }
        assert!(
            crate::runtime_shared::lock_focus(&focus_queue).is_empty(),
            "no focus request is queued"
        );
        press(&mut session, &mut retained, &shared, &inbox, &focus_queue);
        assert_eq!(
            STARTUP_FALLBACK_READS.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "a repeat toggle reads no second point (no display crossing)"
        );
        assert_eq!(
            mode(&session, &logical1),
            tiler_core::world_report::TilingMode::Tiled,
            "the repeat toggle flips back from the latched active output"
        );
        assert_eq!(
            retained.observed_focus.as_ref().map(|w| w.0.as_str()),
            Some("4242_7"),
            "retained focus still stays put after the repeat"
        );
        {
            let reply = session
                .sequencer()
                .last_reply()
                .expect("the repeat toggle reply");
            assert!(reply.focus_request.is_none() && reply.warp_request.is_none());
        }
        assert_eq!(lock_shared(&shared).diagnostics.focus_dispatched, 0);
        assert!(crate::runtime_shared::lock_focus(&focus_queue).is_empty());
    }

    #[test]
    fn absent_or_lagging_ax_focus_reaches_core_without_constructing_focus() {
        // Truthful foreground, no AX subject: the adapter reports only the
        // live frontmost identity (never constructs focus from stale AX)
        // and the chord still reaches the core. With no resolved subject the
        // core refuses the directional step as its own typed
        // `focus-unknown` command refusal (no focus request): no adapter
        // refusal and no native effect.
        for (label, evidence) in [
            ("absent", None),
            (
                "lagging",
                Some(crate::runtime_types::FocusEvidence {
                    frontmost_pid: Some(4242),
                    frontmost_bundle: None,
                    ax_focus: None,
                }),
            ),
        ] {
            let ctx = ctx();
            let mut seed = retained_send_subject();
            seed.observed_focus = None;
            seed.observed_focus_known = false;
            let (mut session, mut retained, shared, inbox, focus_queue) =
                harness(Arc::clone(&ctx), seed);
            lock_shared(&shared).focus_evidence = evidence.clone();
            bootstrap_observation(
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                &ctx,
            );
            let catalogue = crate::native_input::tile_catalogue();
            let action = ingress_action(
                crate::config::ProbeModifier::Ctrl,
                &catalogue,
                crate::input_policy::KEY_H,
                Ok(()),
            )
            .expect("admitted focus chord maps");
            assert_eq!(
                action,
                InputSemanticAction::FocusStep {
                    direction: crate::runtime_types::InputDirection::Left
                }
            );
            let forwarded = lock_shared(&shared).diagnostics.input_forwarded;
            process_job(
                EngineJob::InputAction {
                    action,
                    trace_id: 0,
                    intake_us: 0,
                    enqueue_us: 0,
                },
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
            {
                let reply = session.sequencer().last_reply();
                let guard = lock_shared(&shared);
                assert_eq!(
                    guard.diagnostics.input_forwarded,
                    forwarded + 1,
                    "{label}: the chord reaches the core"
                );
                assert_eq!(
                    guard.diagnostics.input_refused_no_focus, 0,
                    "{label}: no pre-dispatch adapter focus refusal"
                );
                assert!(
                    reply
                        .as_ref()
                        .is_some_and(|reply| reply.focus_request.is_none()),
                    "{label}: no focus request from an unresolved subject: {reply:?}"
                );
                assert!(
                    guard
                        .diagnostics
                        .core_replies
                        .contains_key("focus-accepted"),
                    "{label}: the step enters typed dispatch (reply token): {:?}",
                    guard.diagnostics.core_replies
                );
                assert_eq!(
                    session.last_dispositions.len(),
                    1,
                    "{label}: one typed command outcome"
                );
                assert_eq!(
                    session
                        .last_dispositions
                        .first()
                        .map(|row| &row.disposition),
                    Some(&tiler_core::world_report::CommandDisposition::Refused(
                        tiler_core::world_report::CommandRejectKind::FocusUnknown
                    )),
                    "{label}: the authoritative typed outcome is the focus-unknown refusal, not text or a no-op"
                );
                assert_eq!(guard.diagnostics.focus_dispatched, 0);
                assert_eq!(
                    guard.focus_evidence, evidence,
                    "{label}: foreground truthful"
                );
            }
            assert!(
                retained.observed_focus.is_none(),
                "{label}: no focus constructed from absent/lagging AX"
            );
            assert!(
                crate::runtime_shared::lock_focus(&focus_queue).is_empty(),
                "{label}: no native focus request is minted"
            );
        }
    }

    #[test]
    fn admitted_float_chord_cannot_target_the_previous_frontmost_app() {
        use tiler_core::world_report::{CommandDisposition, CommandRejectKind};

        let ctx = ctx();
        let mut seed = retained_send_subject();
        seed.observed_focus_known = true;
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), seed);
        lock_shared(&shared).config.topology_mode = crate::runtime_types::TopologyMode::Native;
        let publish_frontmost = |pid| {
            lock_shared(&shared).focus_evidence = Some(crate::runtime_types::FocusEvidence {
                frontmost_pid: Some(pid),
                frontmost_bundle: None,
                ax_focus: None,
            });
        };
        publish_frontmost(4242);
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        assert_fixture_admitted(&session, &retained);
        assert_eq!(
            retained.observed_focus,
            Some(WindowId(crate::runtime::window_id(4242, 7))),
        );

        // The workspace changed its foreground PID, but no AX observation
        // from the new frontmost app has reached the engine.
        publish_frontmost(4243);
        let catalogue = crate::native_input::tile_catalogue();
        let action = ingress_action(
            crate::config::ProbeModifier::Ctrl,
            &catalogue,
            crate::input_policy::KEY_G,
            Ok(()),
        )
        .expect("admitted float chord maps");
        assert_eq!(action, InputSemanticAction::ToggleFloat);
        process_job(
            EngineJob::InputAction {
                action,
                trace_id: 0,
                intake_us: 0,
                enqueue_us: 0,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert_eq!(session.last_dispositions.len(), 1);
        assert_eq!(
            session.last_dispositions[0].disposition,
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown),
        );
        assert!(retained.observed_focus.is_none());
        assert!(!retained.observed_focus_known);
    }

    #[test]
    fn focus_effect_on_native_unhomed_target_is_refused_before_actuation() {
        // Admission is not target attestation: the chord is genuine, but
        // the target has no live native domain in the next observation.
        // The core refuses the focus step (`scope-held`) before minting a
        // request, and nothing reaches native actuation.
        let ctx = ctx();
        let mut seed = retained_send_subject();
        seed.observed_focus_known = true;
        let mut neighbor = observed(8);
        neighbor.x = 700;
        let subject = seed.apps.get_mut(&4242).expect("subject app retained");
        subject.windows.push(neighbor);
        subject.roster.insert(8, roster_entry(neighbor, vec![1]));
        seed.window_domains.insert(
            crate::runtime::window_id(4242, 8),
            DomainKey {
                output: output(),
                workspace: WorkspaceId(crate::topology::workspace_key(1)),
            },
        );
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), seed);
        lock_shared(&shared).config.topology_mode = crate::runtime_types::TopologyMode::Native;
        close_app(&shared, 4242, 7);
        lock_shared(&shared).focus_evidence = Some(crate::runtime_types::FocusEvidence {
            frontmost_pid: Some(4242),
            frontmost_bundle: None,
            ax_focus: None,
        });
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        assert_fixture_admitted(&session, &retained);
        let target = crate::runtime::window_id(4242, 8);
        retained.window_domains.remove(&target);
        let catalogue = crate::native_input::tile_catalogue();
        let action = ingress_action(
            crate::config::ProbeModifier::Ctrl,
            &catalogue,
            crate::input_policy::KEY_L,
            Ok(()),
        )
        .expect("admitted focus chord maps");
        process_job(
            EngineJob::InputAction {
                action,
                trace_id: 0,
                intake_us: 0,
                enqueue_us: 0,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert_eq!(session.last_dispositions.len(), 1);
        assert_eq!(
            session.last_dispositions[0].disposition,
            tiler_core::world_report::CommandDisposition::Refused(
                tiler_core::world_report::CommandRejectKind::ScopeHeld
            ),
        );
        let reply = session
            .sequencer()
            .last_reply()
            .expect("the genuine core reply lands");
        assert!(
            reply.focus_request.is_none(),
            "the core refuses the un-homed target before minting a request",
        );
        assert!(session.peek_close_feedback().is_none());
        assert_eq!(
            lock_shared(&shared).diagnostics.focus_dispatched,
            0,
            "no native focus effect is dispatched"
        );
        assert!(
            crate::runtime_shared::lock_focus(&focus_queue).is_empty(),
            "nothing is queued for native actuation"
        );
        assert!(
            lock_shared(&shared)
                .apps
                .get(&4242)
                .is_none_or(|app| app.focus.take().is_none()),
            "no per-app focus command is released"
        );
    }

    /// Production macOS ingress for Ctrl+K / Ctrl+J maps to a vertical
    /// focus step. With a fullscreen origin on one output and a tiled
    /// neighbor on another, the real core must answer with a cross-output
    /// focus request to the other output while leaving the fullscreen
    /// origin's row untouched (no frame authority/operation, no state
    /// targets, no membership transfer) and never emitting an origin frame.
    #[test]
    fn native_vertical_fullscreen_chord_mints_cross_output_focus_without_origin_write() {
        use crate::runtime_types::InputDirection;
        use tiler_core::directional::{OutputId, WorkspaceId};
        use tiler_core::world_report::ScopeAuthority;

        fn out_domain(cg_id: u32, space: u64, y: i32, current: bool) -> NativeDomain {
            NativeDomain {
                cg_id,
                uuid: None,
                output: OutputId(crate::topology::output_key(cg_id)),
                workspace: WorkspaceId(crate::topology::workspace_key(space)),
                space,
                current,
                readable: true,
                bounds: Rect {
                    x: 0,
                    y,
                    w: 1440,
                    h: 900,
                },
                visible: Rect {
                    x: 0,
                    y: y + 25,
                    w: 1440,
                    h: 875,
                },
            }
        }

        /// Origin (4242/7) fullscreen on output 1/space 1 with a tiled
        /// sibling (4242/8); neighbor (4243/9) tiled on output 2/space 2.
        /// Every roster row is a genuine neutral capture so the v4 facts
        /// classify as live. The origin starts tiled in the seed (a
        /// brand-new fullscreen surface is a core hold, not a layout
        /// member); the command report promotes it fullscreen exactly like
        /// a surface that was already known before the user hit Ctrl+K/J.
        fn fullscreen_vertical_seed(
            origin_output: &OutputId,
            neighbor_output: &OutputId,
            origin_y: i32,
            neighbor_y: i32,
        ) -> RetainedCore {
            let mut retained = RetainedCore::default();
            let mut origin_observed = observed(7);
            origin_observed.x = 0;
            origin_observed.y = origin_y;
            origin_observed.w = 1440;
            origin_observed.h = 900;
            origin_observed.fullscreen = false;
            let mut sibling_observed = observed(8);
            sibling_observed.x = 200;
            sibling_observed.y = origin_y + 100;
            sibling_observed.w = 40;
            sibling_observed.h = 90;
            let mut neighbor_observed = observed(9);
            neighbor_observed.x = 100;
            neighbor_observed.y = neighbor_y + 100;
            neighbor_observed.w = 40;
            neighbor_observed.h = 90;
            let origin_windows = vec![origin_observed, sibling_observed];
            let origin_roster = roster_entry(origin_observed, vec![1]);
            retained.apps.insert(
                4242,
                RetainedApp {
                    generation: 7,
                    seq_last: 1,
                    cmd_counter: 0,
                    windows: origin_windows,
                    focused_wid: Some(7),
                    roster: BTreeMap::from([
                        (7, origin_roster),
                        (8, roster_entry(sibling_observed, vec![1])),
                    ]),
                    roster_incomplete: false,
                    roster_cause: String::new(),
                },
            );
            retained.window_domains.insert(
                crate::runtime::window_id(4242, 7),
                DomainKey {
                    output: origin_output.clone(),
                    workspace: WorkspaceId(crate::topology::workspace_key(1)),
                },
            );
            retained.window_domains.insert(
                crate::runtime::window_id(4242, 8),
                DomainKey {
                    output: origin_output.clone(),
                    workspace: WorkspaceId(crate::topology::workspace_key(1)),
                },
            );
            retained.apps.insert(
                4243,
                RetainedApp {
                    generation: 1,
                    seq_last: 1,
                    cmd_counter: 0,
                    windows: vec![neighbor_observed],
                    focused_wid: None,
                    roster: BTreeMap::from([(9, roster_entry(neighbor_observed, vec![2]))]),
                    roster_incomplete: false,
                    roster_cause: String::new(),
                },
            );
            retained.window_domains.insert(
                crate::runtime::window_id(4243, 9),
                DomainKey {
                    output: neighbor_output.clone(),
                    workspace: WorkspaceId(crate::topology::workspace_key(2)),
                },
            );
            // The focused subject is the fullscreen origin: a vertical step
            // must leave it (the screen it owns) for the stacked neighbor.
            retained.observed_focus = Some(WindowId(crate::runtime::window_id(4242, 7)));
            retained.observed_focus_known = true;
            retained
        }

        for (label, key_code, direction, origin_y, neighbor_y) in [
            (
                "Ctrl+K",
                crate::input_policy::KEY_K,
                InputDirection::Up,
                900,
                0,
            ),
            (
                "Ctrl+J",
                crate::input_policy::KEY_J,
                InputDirection::Down,
                0,
                900,
            ),
        ] {
            let origin_output = OutputId(crate::topology::output_key(1));
            let neighbor_output = OutputId(crate::topology::output_key(2));
            let ctx = Arc::new(NativeContext {
                revision: 9,
                domains: vec![
                    out_domain(1, 1, origin_y, true),
                    out_domain(2, 2, neighbor_y, true),
                ],
                skipped: Vec::new(),
                detached_spaces: BTreeMap::new(),
            });
            let seed =
                fullscreen_vertical_seed(&origin_output, &neighbor_output, origin_y, neighbor_y);
            let (mut session, mut retained, shared, inbox, focus_queue) =
                harness(Arc::clone(&ctx), seed);
            lock_shared(&shared).config.topology_mode = crate::runtime_types::TopologyMode::Native;
            close_app(&shared, 4242, 7);
            close_app(&shared, 4243, 1);
            bootstrap_observation(
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                &ctx,
            );
            // The fullscreen overlay appears on the already-known origin
            // (the live transition the chord actually sees), so this
            // command's report carries the fullscreen fact without the
            // brand-new-overlay hold short-circuiting the layout.
            {
                let app = retained.apps.get_mut(&4242).expect("origin app");
                let window = app
                    .windows
                    .iter_mut()
                    .find(|window| window.wid == 7)
                    .expect("origin retained");
                window.fullscreen = true;
                let entry = app.roster.get_mut(&7).expect("origin roster");
                entry.observed.as_mut().expect("origin observed").fullscreen = true;
                entry.fullscreen_meta = true;
            }

            let catalogue = crate::native_input::tile_catalogue();
            let action = ingress_action(
                crate::config::ProbeModifier::Ctrl,
                &catalogue,
                key_code,
                Ok(()),
            )
            .unwrap_or_else(|| panic!("{label}: admitted chord maps"));
            assert_eq!(
                action,
                InputSemanticAction::FocusStep { direction },
                "{label}: production ingress maps the vertical chord"
            );
            let forwarded = lock_shared(&shared).diagnostics.input_forwarded;
            let (stop, origin_frames) = {
                let guard = lock_shared(&shared);
                (
                    AtomicBool::new(false),
                    Arc::clone(&guard.apps.get(&4242).expect("origin app").frames),
                )
            };
            // Drain any bootstrap reconcile command before the chord; the
            // only command left afterwards would be this focus reply's.
            let _ = origin_frames.take_batch_or_quiet(&stop);
            process_job(
                EngineJob::InputAction {
                    action,
                    trace_id: 0,
                    intake_us: 0,
                    enqueue_us: 0,
                },
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
            assert_eq!(
                lock_shared(&shared).diagnostics.input_forwarded,
                forwarded + 1,
                "{label}: the chord reaches the real core"
            );
            let reply = session
                .sequencer()
                .last_reply()
                .expect("accepted ingress publishes a reply");
            let req = reply
                .focus_request
                .clone()
                .unwrap_or_else(|| panic!("{label}: core mints the cross-output focus"));
            assert_eq!(
                req.target.window_id().expect("window focus target").0,
                crate::runtime::window_id(4243, 9),
                "{label}: the request targets the vertical neighbor"
            );
            assert_eq!(
                req.output, neighbor_output,
                "{label}: the request names the other output"
            );
            assert_ne!(
                req.output, origin_output,
                "{label}: never the fullscreen origin's output"
            );
            let origin_id = crate::runtime::window_id(4242, 7);
            let origin_row = reply
                .windows
                .iter()
                .find(|row| row.lifetime.0 == origin_id)
                .unwrap_or_else(|| panic!("{label}: origin row published"));
            assert_eq!(
                origin_row.frame_authority,
                ScopeAuthority::Untouched,
                "{label}: fullscreen origin frame authority untouched"
            );
            assert!(
                origin_row.frame_operation.is_none(),
                "{label}: no origin frame operation"
            );
            assert!(
                origin_row.state.is_empty(),
                "{label}: no origin native-state targets"
            );
            assert!(
                reply.transfers.is_empty(),
                "{label}: no membership transfer for a pure focus step: {:?}",
                reply.transfers
            );
            // Plan truth may still name the fullscreen origin (it is the
            // retained allocation from before the overlay, not a write
            // authorization), so the proof of no setter is the untouched
            // authority/operation above plus the origin app's write slot.
            if let FrameWait::Batch(_, commands) = origin_frames.take_batch_or_quiet(&stop) {
                assert!(
                    !commands.iter().any(|command| command.window == origin_id),
                    "{label}: the origin never receives a frame command"
                );
            }
            let origin_focus = Arc::clone(
                &lock_shared(&shared)
                    .apps
                    .get(&4242)
                    .expect("origin app")
                    .focus,
            );
            assert!(
                origin_focus.take().is_none(),
                "{label}: the origin never receives a focus command"
            );
        }
    }

    /// The moved send subject gates run after the reply resolves the window:
    /// a subject homed to an off-current Space still dispatches (core
    /// resolves the current-focus marker) and then refuses with the existing
    /// hidden-domain vocabulary before any claim is stored. The retired
    /// pre-dispatch gate was keyed on the observed foreground instead.
    #[test]
    fn send_hidden_domain_subject_refuses_at_apply_time() {
        let ctx = ctx();
        let mut seed = retained_send_subject();
        seed.window_domains.insert(
            crate::runtime::window_id(4242, 7),
            DomainKey {
                output: output(),
                workspace: WorkspaceId(crate::topology::workspace_key(277)),
            },
        );
        let app = seed.apps.get_mut(&4242).expect("subject app retained");
        app.roster.insert(7, roster_entry(observed(7), vec![277]));
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), seed);
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &ctx,
        );
        handle_send_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSend {
                index: 0,
                follow: true,
            }),
            true,
        );
        let guard = lock_shared(&shared);
        assert!(
            guard.select_pending.is_empty(),
            "a hidden-domain resolved subject stores no claim"
        );
        assert_eq!(guard.diagnostics.input_select_refused, 1);
        assert!(
            guard.log.iter().any(|entry| {
                entry.kind == "input" && entry.outcome == "refused-send-hidden-domain"
            }),
            "apply-time homing gate uses the existing hidden-domain vocabulary"
        );
    }

    /// Slice-1 ordinary admission regression through the production path:
    /// injected native read (three explicit synthetic ordinary captures)
    /// -> production `build_scoped_snapshot` -> retained roster/raw ->
    /// genuine `WorldSession` handshake -> `process_job` scoped
    /// observation (real `dispatch_report`: typed report straight into core
    /// admission, real core reply, sequencer, mock frame-sink apply) — then
    /// an incomplete-read hold with complete recovery, then close-with-reflow.
    /// No live AX.
    #[test]
    fn ordinary_three_window_admission_close_reflow_through_production_dispatch() {
        use crate::classifier::{ActivationPolicy, ROLE_WINDOW, SUBROLE_STANDARD};
        use crate::ffi::{AxFrame, CgBounds};
        use crate::native_facts::{
            CgWindowEntry, NativeAppFacts, NativeReadOutcome, NativeWindowFacts,
        };
        use crate::native_tile_backend::build_scoped_snapshot;
        use crate::runtime_shared::AppRecord;
        use tiler_protocol::world_protocol::{decode_report_v4, encode_report_v4};

        const PID: u32 = 4242;
        const GENERATION: u64 = 1;

        fn ax_frame(x: i32, y: i32, w: i32, h: i32) -> AxFrame {
            AxFrame {
                x: x as f64,
                y: y as f64,
                w: w as f64,
                h: h as f64,
            }
        }
        // Explicit synthetic ordinary capture: AXWindow/AXStandardWindow,
        // non-modal, resizable, base layer, regular app. `minimized` stays
        // a parameter so the incomplete leg can poison exactly one leg.
        fn window_facts(wid: u32, frame: AxFrame, minimized: Option<bool>) -> NativeWindowFacts {
            NativeWindowFacts {
                wid,
                role: Some(ROLE_WINDOW.to_owned()),
                subrole: Some(SUBROLE_STANDARD.to_owned()),
                fullscreen: Some(false),
                minimized,
                modal: Some(false),
                size_settable: Some(true),
                min_size: None,
                max_size: None,
                frame: Some(frame),
                cg_layer: Some(0),
                cg_onscreen: Some(true),
            }
        }
        fn cg_entry(wid: u32, frame: &AxFrame) -> CgWindowEntry {
            CgWindowEntry {
                wid,
                layer: 0,
                onscreen: true,
                bounds: CgBounds {
                    x: frame.x,
                    y: frame.y,
                    w: frame.w,
                    h: frame.h,
                },
            }
        }
        // Three nonoverlapping ordinary windows inside the 1440x900
        // display, all homed to the current Space (sid 1).
        fn three_frames() -> [AxFrame; 3] {
            [
                ax_frame(10, 30, 450, 800),
                ax_frame(470, 30, 450, 800),
                ax_frame(930, 30, 450, 800),
            ]
        }
        fn complete_outcome() -> NativeReadOutcome {
            let frames = three_frames();
            NativeReadOutcome {
                pid: PID,
                requested: 3,
                observed: 3,
                failed: 0,
                first_cause: String::new(),
                windows: vec![
                    window_facts(1, frames[0], Some(false)),
                    window_facts(2, frames[1], Some(false)),
                    window_facts(3, frames[2], Some(false)),
                ],
                cg_complete: true,
                cg_owner_wids: vec![1, 2, 3],
                cg_entries: vec![
                    cg_entry(1, &frames[0]),
                    cg_entry(2, &frames[1]),
                    cg_entry(3, &frames[2]),
                ],
            }
        }
        fn app_facts() -> NativeAppFacts {
            NativeAppFacts {
                pid: PID,
                hidden: false,
                activation_policy: ActivationPolicy::Regular,
                is_own_bundle: false,
                app_id: Some("com.example.app".to_owned()),
            }
        }
        fn snapshot_of(outcome: &NativeReadOutcome) -> crate::runtime_types::ScopedBackendSnapshot {
            build_scoped_snapshot(
                PID,
                9,
                outcome,
                &app_facts(),
                &|_| Ok(vec![1u64]),
                &[],
                &|_| Some(false),
                None,
                false,
                false,
            )
            .expect("complete ordinary read snapshots")
        }
        fn assert_nonoverlapping(desired: &[crate::runtime_types::DesiredFrame]) {
            for (i, a) in desired.iter().enumerate() {
                assert!(
                    a.w > 0 && a.h > 0,
                    "positive plan geometry for {}",
                    a.window
                );
                for b in &desired[i + 1..] {
                    let disjoint = a.x + a.w <= b.x
                        || b.x + b.w <= a.x
                        || a.y + a.h <= b.y
                        || b.y + b.h <= a.y;
                    assert!(
                        disjoint,
                        "plan geometry overlaps: {} vs {}",
                        a.window, b.window
                    );
                }
            }
        }
        fn desired_ids(desired: &[crate::runtime_types::DesiredFrame]) -> Vec<String> {
            let mut ids: Vec<String> = desired.iter().map(|d| d.window.clone()).collect();
            ids.sort();
            ids
        }
        fn covering_closes(shared: &Arc<Mutex<Shared>>) -> usize {
            lock_shared(shared)
                .log
                .iter()
                .filter(|entry| entry.outcome == "covering-close")
                .count()
        }

        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), RetainedCore::default());
        // Genuine handshake plus initial settings through the protocol
        // connection route with production macOS capabilities (never a
        // test-host-owned all-supported engine).
        assert!(
            session.connection_bound(),
            "genuine handshake binds the session"
        );
        assert!(
            session.incarnation().starts_with("macos-"),
            "bound incarnation is adapter-native"
        );
        assert!(
            crate::world_connection::macos_capabilities().host_owned,
            "macOS Spaces stay host-owned"
        );
        let bound = session.sequencer().bound_generation();
        assert!(!bound.is_empty(), "handshake mints a bound generation");
        let settings = session
            .initial_settings_reply()
            .expect("initial settings ride the handshake");
        assert_eq!(settings.revision, 1);
        assert_eq!(
            settings.status,
            tiler_core::connection::SettingsStatus::Accepted
        );
        assert!(
            crate::world_connection::hard_setting_errors(settings).is_empty(),
            "empty acquisition rides core defaults"
        );
        let frames = Arc::new(FrameSlot::new());
        lock_shared(&shared).apps.insert(
            PID,
            AppRecord {
                generation: GENERATION,
                terminated: false,
                rejected_seq: None,
                stop: Arc::new(AtomicBool::new(false)),
                frames: Arc::clone(&frames),
                focus: Arc::new(FocusSlot::new()),
                membership: Arc::new(crate::detached_membership::MembershipProbeSlot::new()),
                ready: Arc::new(Mutex::new(Some(Ok(())))),
                worker: None,
                worker_name: "test-4242".to_owned(),
            },
        );

        // Leg A: admit windows 1->2->3 as sequential captured snapshots
        // through the exact production read -> snapshot -> roster ->
        // dispatch -> apply path: each leg captures its own complete
        // `NativeReadOutcome`, snapshots via production
        // `build_scoped_snapshot`, and dispatches through `process_job`
        // (real `dispatch_report`: typed report straight into core
        // admission, real core reply, sequencer, mock frame-sink apply).
        fn outcome_of(wids: &[u32]) -> NativeReadOutcome {
            let frames = three_frames();
            NativeReadOutcome {
                pid: PID,
                requested: wids.len(),
                observed: wids.len(),
                failed: 0,
                first_cause: String::new(),
                windows: wids
                    .iter()
                    .copied()
                    .map(|wid| window_facts(wid, frames[(wid - 1) as usize], Some(false)))
                    .collect(),
                cg_complete: true,
                cg_owner_wids: wids.to_vec(),
                cg_entries: wids
                    .iter()
                    .copied()
                    .map(|wid| cg_entry(wid, &frames[(wid - 1) as usize]))
                    .collect(),
            }
        }
        let mut seq = 0u64;
        let mut admitted: Vec<u32> = Vec::new();
        let mut rev_prev = frames.current_rev();
        for wid in [1u32, 2, 3] {
            admitted.push(wid);
            seq += 1;
            let outcome = outcome_of(&admitted);
            let snap = snapshot_of(&outcome);
            assert_eq!(
                snap.windows.len(),
                admitted.len(),
                "leg admits exactly {admitted:?}"
            );
            assert_eq!(snap.excluded, 0);
            assert!(snap.cg_alive.is_empty());
            for meta in &snap.meta {
                assert_eq!(meta.role.as_deref(), Some(ROLE_WINDOW));
                assert_eq!(meta.subrole.as_deref(), Some(SUBROLE_STANDARD));
                assert_eq!(meta.modal, Some(false));
                assert_eq!(meta.resizable, Some(true));
                assert_eq!(meta.layer, Some(0));
                assert_eq!(meta.app_id.as_deref(), Some("com.example.app"));
                assert_eq!(
                    meta.activation_policy,
                    Some(tiler_core::world_report::ActivationPolicy::Regular)
                );
                assert_eq!(meta.spaces, vec![1u64]);
            }
            process_job(
                EngineJob::ScopedObservation {
                    pid: PID,
                    generation: GENERATION,
                    seq,
                    snapshot: snap,

                    trace_id: 0,
                    intake_us: 0,
                    enqueue_us: 0,
                },
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
            let app = retained.apps.get(&PID).expect("roster owner");
            assert_eq!(app.generation, GENERATION);
            assert_eq!(app.roster.len(), admitted.len(), "roster grows by capture");
            assert!(!app.roster_incomplete, "complete capture holds nothing");
            for w in &admitted {
                assert!(app.roster.contains_key(w), "wid {w} retained");
                assert!(
                    retained
                        .window_domains
                        .contains_key(&crate::runtime::window_id(PID, *w)),
                    "wid {w} homed"
                );
            }
            assert!(session.pending_closes.is_empty());
            let desired = lock_shared(&shared).last_desired.clone();
            assert_eq!(
                desired.len(),
                admitted.len(),
                "publication carries {admitted:?}"
            );
            let mut expected: Vec<String> = admitted.iter().map(|w| format!("4242_{w}")).collect();
            expected.sort();
            assert_eq!(desired_ids(&desired), expected);
            assert_nonoverlapping(&desired);
            assert_eq!(
                lock_shared(&shared).last_core_generation,
                bound,
                "publication binds the handshake generation"
            );
            assert!(
                frames.current_rev() > rev_prev,
                "capture {admitted:?} emits a fresh frame"
            );
            rev_prev = frames.current_rev();
            assert_eq!(covering_closes(&shared), 0);
        }
        let desired_a = lock_shared(&shared).last_desired.clone();
        assert_eq!(
            desired_ids(&desired_a),
            vec![
                "4242_1".to_owned(),
                "4242_2".to_owned(),
                "4242_3".to_owned()
            ]
        );
        let rev_a = frames.current_rev();

        // Producer-bytes pin: the same retained truth rebuilds through the
        // production builder and round-trips the genuine v4 codec (wire
        // optionals inferred canonically by the test envelope builder).
        let ticket = session
            .sequencer()
            .try_begin_request(None)
            .expect("sequencer flight free after apply");
        let verify = build_dispatch_report(
            &mut session,
            &retained,
            &crate::world_runtime::DispatchContext::native(Arc::clone(&ctx)),
            &[],
            ticket.observation_seq,
            ticket.request_seq,
            ticket.command_seq,
            ticket.command.clone(),
            None,
            &ticket.request_id,
        )
        .expect("verification report builds from admitted truth");
        session.sequencer().clear_flight();
        let decoded_input = crate::world_dispatch::decoded_report_for_encode(&verify);
        let wire = encode_report_v4(&decoded_input).expect("producer bytes encode");
        let back = decode_report_v4(&wire).expect("producer bytes decode");
        assert_eq!(back.report.windows.len(), 3);
        for row in &back.report.windows {
            assert_eq!(row.role.as_deref(), Some("AXWindow"));
            assert_eq!(
                row.window_type,
                Some(tiler_core::world_report::WindowType::Normal)
            );
            assert_eq!(row.modal, Some(false));
            assert_eq!(row.resizable, Some(true));
            assert_eq!(row.layer, Some(0));
            assert_eq!(row.app_id.as_deref(), Some("com.example.app"));
            assert_eq!(
                row.activation_policy,
                Some(tiler_core::world_report::ActivationPolicy::Regular)
            );
            assert_eq!(row.process_id.as_deref(), Some("4242"));
            assert_eq!(row.host_hidden, Some(false));
        }
        assert_eq!(back.report.adapter_incarnation, session.incarnation());
        assert_eq!(back.report.core_generation, bound);

        // Leg B1: native read fence proof only — an incomplete read
        // (wid 2 minimized unknown) refuses the whole snapshot at the
        // producer, so no snapshot exists and nothing dispatches. The
        // assertions below only prove the refusal path constructs
        // nothing (vacuous for dispatch readiness: no call stages no
        // hold — the real hold proof is Leg B2 below).
        let mut bad = complete_outcome();
        bad.windows[1].minimized = None;
        let err = build_scoped_snapshot(
            PID,
            9,
            &bad,
            &app_facts(),
            &|_| Ok(vec![1u64]),
            &[],
            &|_| Some(false),
            None,
            false,
            false,
        )
        .expect_err("incomplete read refuses whole snapshot");
        assert!(err.contains("refusing whole snapshot"), "{err}");
        assert!(
            session.connection_bound(),
            "refusal path never unbinds (fence only)"
        );
        assert_eq!(
            session.sequencer().bound_generation(),
            bound,
            "refusal mints nothing"
        );
        let app = retained.apps.get(&PID).expect("roster owner");
        assert_eq!(app.generation, GENERATION, "refusal touches no lifetime");
        assert_eq!(app.roster.len(), 3, "refusal retains lifetimes");
        assert!(
            !app.roster_incomplete,
            "refusal stages no hold (it dispatches nothing)"
        );
        assert!(
            session.pending_closes.is_empty(),
            "nothing dispatched, nothing staged"
        );
        assert_eq!(
            lock_shared(&shared).last_desired,
            desired_a,
            "no dispatch writes no geometry"
        );
        assert_eq!(frames.current_rev(), rev_a, "no dispatch emits no frame");
        // Leg B2: actual incomplete inventory through the production
        // dispatch — AX captures wids 1,2 while the window-server oracle
        // is unreadable, so the covering absence of wid 3 proves
        // nothing: `process_job` retains wid 3 under a narrow
        // `cg-unreadable` hold, stages no close, emits no covering
        // close, authorizes no native writes, and never re-handshakes.
        // The whole-report hold (every scope `IncompleteInventory` until
        // complete truth lands) authorizes no native writes and preserves
        // the last stable plan truth — never a guessed close or write.
        let mut partial = outcome_of(&[1, 2]);
        partial.cg_complete = false;
        partial.cg_owner_wids = Vec::new();
        partial.cg_entries = Vec::new();
        let snap_b = snapshot_of(&partial);
        assert!(!snap_b.cg_complete, "unreadable oracle rides the snapshot");
        assert_eq!(snap_b.windows.len(), 2);
        seq += 1;
        let frames_emitted_before = lock_shared(&shared).diagnostics.frames_emitted;
        process_job(
            EngineJob::ScopedObservation {
                pid: PID,
                generation: GENERATION,
                seq,
                snapshot: snap_b,

                trace_id: 0,
                intake_us: 0,
                enqueue_us: 0,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        let app = retained.apps.get(&PID).expect("roster owner");
        assert_eq!(app.generation, GENERATION, "hold changes no lifetime");
        assert_eq!(app.roster.len(), 3, "hold retains every lifetime");
        for wid in [1u32, 2, 3] {
            assert!(app.roster.contains_key(&wid), "hold retains wid {wid}");
        }
        assert!(app.roster_incomplete, "unreadable absence stages the hold");
        assert_eq!(app.roster_cause, "cg-unreadable");
        assert!(session.pending_closes.is_empty(), "hold stages no close");
        assert_eq!(
            session.sequencer().bound_generation(),
            bound,
            "hold never re-handshakes"
        );
        assert_eq!(covering_closes(&shared), 0, "hold closes nothing");
        assert!(
            lock_shared(&shared).log.iter().any(|entry| {
                entry.kind == "scope" && entry.outcome == "held-incomplete-inventory"
            }),
            "incomplete inventory dispatches as a whole-report hold"
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.frames_emitted,
            frames_emitted_before,
            "hold authorizes no native writes"
        );
        assert_eq!(
            lock_shared(&shared).last_desired,
            desired_a,
            "hold preserves stable plan truth (no geometry churn)"
        );
        // Complete recovery re-admits the same lifetimes, unchanged.
        seq += 1;
        process_job(
            EngineJob::ScopedObservation {
                pid: PID,
                generation: GENERATION,
                seq,
                snapshot: snapshot_of(&complete_outcome()),

                trace_id: 0,
                intake_us: 0,
                enqueue_us: 0,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        let app = retained.apps.get(&PID).expect("roster owner");
        assert_eq!(app.generation, GENERATION);
        assert_eq!(app.roster.len(), 3, "recovery keeps the same lifetimes");
        assert_eq!(
            session.sequencer().bound_generation(),
            bound,
            "recovery never re-handshakes"
        );
        assert_eq!(covering_closes(&shared), 0, "recovery closes nothing");
        assert_eq!(
            desired_ids(&lock_shared(&shared).last_desired),
            vec![
                "4242_1".to_owned(),
                "4242_2".to_owned(),
                "4242_3".to_owned()
            ]
        );

        // Leg C: wid 3 vanishes with a complete oracle proving absence
        // (positive capture proof) — close stages, survivors reflow.
        let mut gone = complete_outcome();
        gone.requested = 2;
        gone.observed = 2;
        gone.windows.remove(2);
        gone.cg_owner_wids = vec![1, 2];
        gone.cg_entries.remove(2);
        let snap_c = snapshot_of(&gone);
        assert!(snap_c.cg_complete, "close needs a complete capture oracle");
        assert!(
            !snap_c.cg_owner_wids.contains(&3),
            "positive capture proof: oracle complete without wid 3"
        );
        seq += 1;
        process_job(
            EngineJob::ScopedObservation {
                pid: PID,
                generation: GENERATION,
                seq,
                snapshot: snap_c,

                trace_id: 0,
                intake_us: 0,
                enqueue_us: 0,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        let app = retained.apps.get(&PID).expect("roster owner");
        assert!(!app.roster.contains_key(&3), "proven-gone window drops");
        assert!(
            !retained
                .window_domains
                .contains_key(&crate::runtime::window_id(PID, 3)),
            "proven-gone homing drops"
        );
        assert_eq!(covering_closes(&shared), 1, "exactly one covering close");
        let desired_c = lock_shared(&shared).last_desired.clone();
        assert_eq!(
            desired_ids(&desired_c),
            vec!["4242_1".to_owned(), "4242_2".to_owned()]
        );
        assert_nonoverlapping(&desired_c);
        assert!(
            frames.current_rev() > rev_a,
            "close/reflow emits a fresh frame"
        );
        let area = |d: &[crate::runtime_types::DesiredFrame]| -> i64 {
            d.iter().map(|f| f.w as i64 * f.h as i64).sum()
        };
        assert!(
            area(&desired_c) > area(&desired_a),
            "reflow grows total tiled area into freed space"
        );
        assert!(
            ["4242_1", "4242_2"].iter().any(|id| {
                desired_a.iter().find(|d| &d.window == id)
                    != desired_c.iter().find(|d| &d.window == id)
            }),
            "at least one survivor takes new geometry after the close"
        );
    }

    /// Desktop 3 -> 4 with the sole retained fixture window: the fresh
    /// Desktop's AX read is empty (the worker's `published=0` shape), so the
    /// real `build_scoped_snapshot` -> `handle_scoped_observation` path keeps
    /// the row homed on hidden Desktop 3 under a whole-report `blank-hidden`
    /// hold until fresh native truth grounds it. Complete CG plus a fresh
    /// exact non-current membership re-homes and clears; unknown membership
    /// drops the stale home and holds. A preserved row never proves
    /// completeness.
    ///
    /// The CG inventory is the production shape: alongside the fixture wid
    /// the app owns auxiliary windows (a status item on both user Spaces and
    /// an offscreen IME/backing helper) that AX never enumerates. They are
    /// never retained lifetimes, so they can never fence the hold: only
    /// roster-known absences are held or closed.
    #[test]
    fn desktop_switch_sole_hidden_fixture_window_cg_oracle_matrix() {
        use crate::classifier::{ActivationPolicy, ROLE_WINDOW, SUBROLE_STANDARD};
        use crate::ffi::{AxFrame, CgBounds, SlsDisplayRow, SlsSpaceType};
        use crate::native_facts::{
            CgWindowEntry, NativeAppFacts, NativeReadOutcome, NativeWindowFacts,
        };
        use crate::native_tile_backend::build_scoped_snapshot;
        use crate::runtime_core::preserve_non_covering_hidden;
        use crate::runtime_native::handle_scoped_observation;
        use crate::topology::{DisplayGeometry, PointsRect, TopologySnapshot};

        const PID: u32 = 4242;
        const GEN: u64 = 1;
        const WID: u32 = 1829;
        // Auxiliary CG windows the same app owns that AX never enumerates:
        // an all-Spaces status item at the status window level and an
        // offscreen IME/backing helper with degenerate bounds.
        const AUX_STATUS_WID: u32 = 1830;
        const AUX_HELPER_WID: u32 = 1831;
        const UUID: &str = "deadbeef-dead-4000-8000-deadbeefdead";
        // Synthetic non-degenerate fixture frame inside the single display.
        const FRAME: (f64, f64, f64, f64) = (720.0, 157.0, 1520.0, 1011.0);
        const BOUNDS: (i32, i32, i32, i32) = (720, 157, 1520, 1011);
        // Status-item strip at the top-right of the 2240-wide display; the
        // IME/backing helper is offscreen and degenerate.
        const STATUS_BOUNDS: (f64, f64, f64, f64) = (1980.0, 0.0, 260.0, 25.0);

        fn ctx(current: u64) -> Arc<NativeContext> {
            let displays = vec![DisplayGeometry {
                cg_id: 1,
                uuid: Some(UUID.to_owned()),
                cg_bounds: Some(PointsRect {
                    x: 0.0,
                    y: 0.0,
                    w: 2240.0,
                    h: 1260.0,
                }),
                visible: Some(PointsRect {
                    x: 0.0,
                    y: 25.0,
                    w: 2240.0,
                    h: 1235.0,
                }),
                scale: 2.0,
            }];
            let rows = vec![SlsDisplayRow {
                identifier: Some(UUID.to_owned()),
                spaces: vec![3, 4],
                current: Some(current),
            }];
            let revision = crate::topology::fingerprint_snapshot(&displays, &rows, Some(true));
            let snap = TopologySnapshot {
                displays,
                rows,
                separate_spaces: Some(true),
                revision,
            };
            let (ctx, skipped) = NativeContext::derive(&snap, &|_| Some(SlsSpaceType::User));
            assert!(skipped.is_empty(), "nothing skipped: {skipped:?}");
            let order: Vec<u64> = ctx.domains.iter().map(|d| d.space).collect();
            let live: Vec<u64> = ctx
                .domains
                .iter()
                .filter(|d| d.current)
                .map(|d| d.space)
                .collect();
            assert_eq!((order, live), (vec![3, 4], vec![current]));
            Arc::new(ctx)
        }
        fn read(cg_complete: bool, ax: bool) -> NativeReadOutcome {
            NativeReadOutcome {
                pid: PID,
                requested: ax as usize,
                observed: ax as usize,
                failed: 0,
                first_cause: String::new(),
                windows: if ax {
                    vec![NativeWindowFacts {
                        wid: WID,
                        role: Some(ROLE_WINDOW.to_owned()),
                        subrole: Some(SUBROLE_STANDARD.to_owned()),
                        fullscreen: Some(false),
                        minimized: Some(false),
                        modal: Some(false),
                        size_settable: Some(true),
                        min_size: None,
                        max_size: None,
                        frame: Some(AxFrame {
                            x: FRAME.0,
                            y: FRAME.1,
                            w: FRAME.2,
                            h: FRAME.3,
                        }),
                        cg_layer: Some(0),
                        cg_onscreen: Some(true),
                    }]
                } else {
                    Vec::new()
                },
                cg_complete,
                cg_owner_wids: if cg_complete {
                    vec![WID, AUX_STATUS_WID, AUX_HELPER_WID]
                } else {
                    Vec::new()
                },
                cg_entries: if cg_complete {
                    vec![
                        CgWindowEntry {
                            wid: WID,
                            layer: 0,
                            onscreen: false,
                            bounds: CgBounds {
                                x: FRAME.0,
                                y: FRAME.1,
                                w: FRAME.2,
                                h: FRAME.3,
                            },
                        },
                        CgWindowEntry {
                            wid: AUX_STATUS_WID,
                            layer: 25,
                            onscreen: true,
                            bounds: CgBounds {
                                x: STATUS_BOUNDS.0,
                                y: STATUS_BOUNDS.1,
                                w: STATUS_BOUNDS.2,
                                h: STATUS_BOUNDS.3,
                            },
                        },
                        CgWindowEntry {
                            wid: AUX_HELPER_WID,
                            layer: 0,
                            onscreen: false,
                            bounds: CgBounds {
                                x: 0.0,
                                y: 0.0,
                                w: 0.0,
                                h: 0.0,
                            },
                        },
                    ]
                } else {
                    Vec::new()
                },
            }
        }
        fn snap(
            ctx: &NativeContext,
            cg_complete: bool,
            ax: bool,
            spaces: Option<Vec<u64>>,
        ) -> ScopedBackendSnapshot {
            let app = NativeAppFacts {
                pid: PID,
                hidden: false,
                activation_policy: ActivationPolicy::Regular,
                is_own_bundle: false,
                app_id: None,
            };
            build_scoped_snapshot(
                PID,
                ctx.revision,
                &read(cg_complete, ax),
                &app,
                &|wid| match wid {
                    WID => spaces
                        .clone()
                        .ok_or_else(|| "membership unreadable".to_owned()),
                    // The status item rides every user Space on the display;
                    // the IME/backing helper has no readable membership.
                    // Neither is a retained lifetime, so neither may fence
                    // the roster hold.
                    AUX_STATUS_WID => Ok(vec![3, 4]),
                    AUX_HELPER_WID => Ok(Vec::new()),
                    other => panic!("unexpected wid {other}"),
                },
                &[],
                &|_| Some(false),
                None,
                false,
                false,
            )
            .expect("scoped snapshot")
        }
        fn space_key(space: u64) -> DomainKey {
            DomainKey {
                output: OutputId(crate::topology::output_key(1)),
                workspace: WorkspaceId(crate::topology::workspace_key(space)),
            }
        }

        let ctx3 = ctx(3);
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx3), RetainedCore::default());
        assert!(session.connection_bound(), "genuine handshake binds");
        close_app(&shared, PID, GEN);
        let logged = |seq: u64, kind: &str, outcome: &str| {
            lock_shared(&shared)
                .log
                .iter()
                .find(|e| e.ref_id == seq && e.kind == kind && e.outcome == outcome)
                .map(|e| e.count)
        };
        macro_rules! deliver {
            ($seq:expr, $snap:expr) => {
                handle_scoped_observation(
                    &mut session,
                    &mut retained,
                    &shared,
                    &inbox,
                    &focus_queue,
                    8,
                    PID,
                    GEN,
                    $seq,
                    $snap,
                )
            };
        }

        // Leg 1: home the sole fixture window on current Desktop 3.
        let home = snap(&ctx3, true, true, Some(vec![3]));
        assert_eq!((home.windows.len(), home.excluded), (1, 0));
        assert_eq!(
            home.cg_owner_wids,
            vec![WID, AUX_STATUS_WID, AUX_HELPER_WID],
            "auxiliary CG-owned windows ride the production inventory"
        );
        assert_eq!(
            home.cg_alive.iter().map(|d| d.wid).collect::<Vec<_>>(),
            vec![AUX_STATUS_WID, AUX_HELPER_WID],
            "AX-live fixture wid never rides CG-alive; auxiliary entries do"
        );
        deliver!(1, home);
        assert_eq!(
            retained.window_domains.get(&window_id(PID, WID)),
            Some(&space_key(3))
        );
        assert!(!retained.apps[&PID].roster_incomplete);
        assert!(
            !retained.apps[&PID].roster.contains_key(&AUX_STATUS_WID)
                && !retained.apps[&PID].roster.contains_key(&AUX_HELPER_WID),
            "auxiliary CG windows are never retained lifetimes"
        );

        // Current Desktop switches to 4; shared native context publishes first.
        let ctx4 = ctx(4);
        {
            let mut guard = lock_shared(&shared);
            guard.native_context = Some(Arc::clone(&ctx4));
            guard.topology_revision = ctx4.revision;
        }
        let frames_before = lock_shared(&shared).diagnostics.frames_emitted;

        // Leg 2 (raw-log shape): empty AX on Desktop 4, unreadable CG.
        let unreadable = snap(&ctx4, false, false, None);
        assert!(
            unreadable.windows.is_empty(),
            "published=0: zero AX windows"
        );
        assert!(unreadable.meta.is_empty() && unreadable.excluded == 0);
        assert!(!unreadable.cg_complete && unreadable.cg_alive.is_empty());
        assert_eq!(
            preserve_non_covering_hidden(&retained, PID, &unreadable, &ctx4).len(),
            1,
            "blind preservation keeps the row but is not fresh proof"
        );
        deliver!(2, unreadable);
        assert_eq!(logged(2, "observation", "applied"), Some(1));
        assert_eq!(logged(2, "observation", "non-covering-retained"), Some(1));
        assert_eq!(logged(2, "scope", "held-incomplete-inventory"), Some(0));
        assert_eq!(logged(2, "core-reply", "reconcile-accepted"), Some(0));
        assert!(retained.apps[&PID].roster_incomplete);
        assert_eq!(retained.apps[&PID].roster_cause, "blank-hidden");
        assert_eq!(
            retained.window_domains.get(&window_id(PID, WID)),
            Some(&space_key(3))
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.frames_emitted,
            frames_before
        );
        assert!(session.coverage_gap());

        // Leg 3: complete CG owner + live frame, unknown membership: fresh
        // evidence contradicts the stale home and the hold persists.
        let unknown = snap(&ctx4, true, false, None);
        assert!(
            unknown.cg_complete
                && unknown.cg_owner_wids == vec![WID, AUX_STATUS_WID, AUX_HELPER_WID]
        );
        assert!(unknown.cg_alive[0].spaces.is_empty());
        assert_eq!(unknown.cg_alive[0].bounds, Some(BOUNDS));
        assert_eq!(
            unknown.cg_alive[1].spaces,
            vec![3, 4],
            "status item rides both user Spaces"
        );
        assert!(
            unknown.cg_alive[2].spaces.is_empty(),
            "IME/backing helper membership unreadable"
        );
        assert!(preserve_non_covering_hidden(&retained, PID, &unknown, &ctx4).is_empty());
        deliver!(3, unknown);
        assert_eq!(logged(3, "observation", "applied"), Some(0));
        assert_eq!(logged(3, "observation", "non-covering-retained"), Some(1));
        assert_eq!(logged(3, "scope", "held-incomplete-inventory"), Some(0));
        assert!(retained.apps[&PID].roster_incomplete);
        assert_eq!(retained.apps[&PID].roster_cause, "blank-hidden");
        assert!(retained.apps[&PID].roster[&WID].spaces.is_empty());
        assert!(!retained.window_domains.contains_key(&window_id(PID, WID)));
        assert!(
            !retained.apps[&PID].roster.contains_key(&AUX_STATUS_WID)
                && !retained.apps[&PID].roster.contains_key(&AUX_HELPER_WID),
            "auxiliary CG windows never enter the roster"
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.frames_emitted,
            frames_before
        );

        // Leg 4: same complete CG evidence + fresh exact non-current
        // membership: the hidden row re-homes and the hold/gap clear. The
        // auxiliary CG-owned wids are still in the fresh inventory and are
        // still not retained lifetimes, so they cannot fence the hold: only
        // roster-known absences hold.
        let exact = snap(&ctx4, true, false, Some(vec![3]));
        assert_eq!(exact.cg_alive[0].spaces, vec![3]);
        assert_eq!(
            exact.cg_owner_wids,
            vec![WID, AUX_STATUS_WID, AUX_HELPER_WID]
        );
        deliver!(4, exact);
        assert_eq!(logged(4, "observation", "applied"), Some(1));
        assert_eq!(logged(4, "observation", "non-covering-retained"), Some(1));
        assert_eq!(logged(4, "scope", "held-incomplete-inventory"), None);
        assert_eq!(logged(4, "core-reply", "reconcile-accepted"), Some(0));
        assert!(!retained.apps[&PID].roster_incomplete);
        assert_eq!(retained.apps[&PID].roster_cause, "");
        assert!(retained.apps[&PID].roster.contains_key(&WID));
        assert!(
            !retained.apps[&PID].roster.contains_key(&AUX_STATUS_WID)
                && !retained.apps[&PID].roster.contains_key(&AUX_HELPER_WID),
            "auxiliary CG windows never enter the roster"
        );
        assert_eq!(
            retained.window_domains.get(&window_id(PID, WID)),
            Some(&space_key(3))
        );
        assert_eq!(
            lock_shared(&shared).diagnostics.frames_emitted,
            frames_before
        );
        assert!(!session.coverage_gap());
    }

    /// Durable intent through the production dispatch: explicit synthetic
    /// ordinary captures (production caps) admit three windows, then a real
    /// `ToggleFloat` core command dispatches through genuine
    /// `dispatch_report` typed core admission. The adapter-owned atomic store
    /// persists the changed desire BEFORE dependent native apply; the reply
    /// then applies normally (no permanent `ToggleFloat` freeze). A later
    /// accepted reply carrying the same retained projection writes nothing.
    /// A separate save-free control applies too.
    #[cfg(unix)]
    #[test]
    fn durable_intent_toggle_float_does_not_freeze_the_session() {
        use crate::classifier::{ActivationPolicy, ROLE_WINDOW, SUBROLE_STANDARD};
        use crate::ffi::{AxFrame, CgBounds};
        use crate::native_facts::{NativeAppFacts, NativeReadOutcome, NativeWindowFacts};
        use crate::native_tile_backend::build_scoped_snapshot;
        use crate::runtime_shared::AppRecord;

        const PID: u32 = 4242;
        const GENERATION: u64 = 1;

        fn ax_frame(x: i32, y: i32, w: i32, h: i32) -> AxFrame {
            AxFrame {
                x: x as f64,
                y: y as f64,
                w: w as f64,
                h: h as f64,
            }
        }
        fn window_facts(wid: u32, frame: AxFrame) -> NativeWindowFacts {
            NativeWindowFacts {
                wid,
                role: Some(ROLE_WINDOW.to_owned()),
                subrole: Some(SUBROLE_STANDARD.to_owned()),
                fullscreen: Some(false),
                minimized: Some(false),
                modal: Some(false),
                size_settable: Some(true),
                min_size: None,
                max_size: None,
                frame: Some(frame),
                cg_layer: Some(0),
                cg_onscreen: Some(true),
            }
        }
        fn cg_entry(wid: u32, frame: &AxFrame) -> crate::native_facts::CgWindowEntry {
            crate::native_facts::CgWindowEntry {
                wid,
                layer: 0,
                onscreen: true,
                bounds: CgBounds {
                    x: frame.x,
                    y: frame.y,
                    w: frame.w,
                    h: frame.h,
                },
            }
        }
        fn three_frames() -> [AxFrame; 3] {
            [
                ax_frame(10, 30, 450, 800),
                ax_frame(470, 30, 450, 800),
                ax_frame(930, 30, 450, 800),
            ]
        }
        fn outcome_of(wids: &[u32]) -> NativeReadOutcome {
            let frames = three_frames();
            NativeReadOutcome {
                pid: PID,
                requested: wids.len(),
                observed: wids.len(),
                failed: 0,
                first_cause: String::new(),
                windows: wids
                    .iter()
                    .copied()
                    .map(|wid| window_facts(wid, frames[(wid - 1) as usize]))
                    .collect(),
                cg_complete: true,
                cg_owner_wids: wids.to_vec(),
                cg_entries: wids
                    .iter()
                    .copied()
                    .map(|wid| cg_entry(wid, &frames[(wid - 1) as usize]))
                    .collect(),
            }
        }
        fn app_facts() -> NativeAppFacts {
            NativeAppFacts {
                pid: PID,
                hidden: false,
                activation_policy: ActivationPolicy::Regular,
                is_own_bundle: false,
                app_id: Some("com.example.app".to_owned()),
            }
        }
        fn snapshot_of(outcome: &NativeReadOutcome) -> crate::runtime_types::ScopedBackendSnapshot {
            build_scoped_snapshot(
                PID,
                9,
                outcome,
                &app_facts(),
                &|_| Ok(vec![1u64]),
                &[],
                &|_| Some(false),
                None,
                false,
                false,
            )
            .expect("complete ordinary read snapshots")
        }

        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), RetainedCore::default());
        let (store_root, mut store) = crate::intent_store::test_store_parts();
        let store_dir = store_root.dir();
        // Restart hydration: seed one lifetime-verified row before the first
        // admission. Admission must import it without rewriting the file.
        let seeded_bytes = {
            store
                .apply_changes(std::collections::BTreeMap::from([(
                    "4242_1".to_owned(),
                    Some(crate::intent_store::StoredEntry {
                        win: "4242_1".to_owned(),
                        wid: 1,
                        pid: PID,
                        launch_date_ns: 777,
                        bundle_id: "com.example.app".to_owned(),
                        data: "{\"v\":1,\"float\":true,\"stickyPrior\":null}".to_owned(),
                    }),
                )]))
                .expect("seed durable intent before admission");
            std::fs::read(store_dir.join(store.file_name())).expect("seeded store")
        };
        let store_name = store.file_name();
        session.attach_intent_store(store);
        session.set_intent_identity(Box::new(|pid| {
            (pid == PID).then_some(crate::intent_store::LiveBinding {
                launch_date_ns: 777,
                bundle_id: "com.example.app".to_owned(),
            })
        }));
        assert!(
            session.connection_bound(),
            "genuine handshake binds the session"
        );
        let frames = Arc::new(FrameSlot::new());
        lock_shared(&shared).apps.insert(
            PID,
            AppRecord {
                generation: GENERATION,
                terminated: false,
                rejected_seq: None,
                stop: Arc::new(AtomicBool::new(false)),
                frames: Arc::clone(&frames),
                focus: Arc::new(FocusSlot::new()),
                membership: Arc::new(crate::detached_membership::MembershipProbeSlot::new()),
                ready: Arc::new(Mutex::new(Some(Ok(())))),
                worker: None,
                worker_name: "test-4242".to_owned(),
            },
        );
        // Admit three explicit synthetic ordinary captures through the real
        // scoped observation path (production snapshot + dispatch + codec).
        let mut seq = 0u64;
        for wid in [1u32, 2, 3] {
            seq += 1;
            let outcome = outcome_of(&[1, 2, 3][..wid as usize]);
            process_job(
                EngineJob::ScopedObservation {
                    pid: PID,
                    generation: GENERATION,
                    seq,
                    snapshot: snapshot_of(&outcome),

                    trace_id: 0,
                    intake_us: 0,
                    enqueue_us: 0,
                },
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
        }
        assert_eq!(
            std::fs::read(store_dir.join(&store_name)).expect("store still readable"),
            seeded_bytes,
            "hydration imports the verified row without rewriting it"
        );
        let desired_base = lock_shared(&shared).last_desired.clone();
        assert_eq!(
            desired_base.len(),
            2,
            "the imported float=true keeps 4242_1 out of the tiled plan"
        );
        assert!(
            focus_queue.lock().expect("focus queue").is_empty(),
            "admission moves no focus"
        );

        // First production intent-write reply: real ToggleFloat command for
        // an admitted window through genuine dispatch_report typed admission.
        seq += 1;
        let toggle = tiler_core::world_report::WorldCommand::Operation(
            tiler_core::boundary::CoreCommand::ToggleFloat {
                window: tiler_core::directional::WindowSubject::Window(
                    tiler_core::directional::WindowId("4242_1".to_owned()),
                ),
                float_rect: None,
            },
        );
        match dispatch_report(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            crate::world_runtime::DispatchContext::native(Arc::clone(&ctx)),
            Vec::new(),
            Some(toggle),
            None,
            false,
            crate::world_command_map::OP_TOGGLE_FLOAT,
            PID,
            GENERATION,
            seq,
        ) {
            DispatchVerdict::Applied { .. } => {}
            other => panic!("toggle-float dispatch must persist then apply, got {other:?}"),
        }
        // The changed desire was persisted before apply, and the session is
        // NOT frozen: the tiling publish proceeded.
        let store_path = store_dir.join(&store_name);
        let stored = std::fs::read(&store_path).expect("durable intent written before apply");
        let stored_text = String::from_utf8(stored.clone()).expect("store utf8");
        assert!(stored_text.contains("4242_1"), "{stored_text}");
        let stored_json: serde_json::Value = serde_json::from_slice(&stored).expect("store JSON");
        let stored_data = stored_json["entries"][0]["data"]
            .as_str()
            .expect("persisted intent data string");
        let stored_intent =
            tiler_core::intent_data::decode_intent_data(stored_data).expect("valid intent data");
        assert_eq!(
            stored_intent.float,
            Some(false),
            "ToggleFloat flipped the imported true desire: {stored_text}"
        );
        let stored_mtime = std::fs::metadata(&store_path)
            .expect("store metadata")
            .modified()
            .expect("mtime");

        // A later accepted observation-only reply carries the retained
        // projection: equality costs zero writes, and native apply proceeds.
        seq += 1;
        match dispatch_report(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            crate::world_runtime::DispatchContext::native(Arc::clone(&ctx)),
            Vec::new(),
            None,
            None,
            false,
            crate::world_command_map::OP_RECONCILE,
            PID,
            GENERATION,
            seq,
        ) {
            DispatchVerdict::Applied { .. } => {}
            other => panic!("later accepted reply must apply after persistence, got {other:?}"),
        }
        assert_eq!(
            std::fs::read(&store_path).expect("store still readable"),
            stored,
            "unchanged retained desire writes zero bytes"
        );
        assert_eq!(
            std::fs::metadata(&store_path)
                .expect("store metadata")
                .modified()
                .expect("mtime"),
            stored_mtime,
            "unchanged retained desire touches no mtime"
        );

        // Separate save-free control: ordinary observation stays open.
        let (mut c_session, mut c_retained, c_shared, c_inbox, c_focus) =
            harness(Arc::clone(&ctx), RetainedCore::default());
        match dispatch_report(
            &mut c_session,
            &mut c_retained,
            &c_shared,
            &c_inbox,
            &c_focus,
            8,
            crate::world_runtime::DispatchContext::Synthetic,
            Vec::new(),
            None,
            None,
            false,
            crate::world_command_map::OP_RECONCILE,
            0,
            0,
            0,
        ) {
            DispatchVerdict::Applied { .. } => {}
            other => panic!("save-free control must apply, got {other:?}"),
        }
    }

    /// P6-2 (Accepted + durable-intent hold): core processed the report's
    /// closes before the reply was accepted, so an accepted close must
    /// drain from `pending_closes` even when the reply is held at the
    /// durable-intent gate — and the select that already executed core-side
    /// keeps its operation identity, so the held claim stores for feedback
    /// instead of leaking unbound. Nothing actuates.
    #[cfg(unix)]
    #[test]
    fn accepted_intent_hold_drains_closes_and_keeps_select_identity() {
        use crate::classifier::{ActivationPolicy, ROLE_WINDOW, SUBROLE_STANDARD};
        use crate::ffi::{AxFrame, CgBounds};
        use crate::native_facts::{NativeAppFacts, NativeReadOutcome, NativeWindowFacts};
        use crate::native_tile_backend::build_scoped_snapshot;
        use crate::runtime_shared::AppRecord;
        use tiler_core::directional::WindowId;

        const PID: u32 = 4242;
        const GENERATION: u64 = 1;

        fn ax_frame(x: i32, y: i32, w: i32, h: i32) -> AxFrame {
            AxFrame {
                x: x as f64,
                y: y as f64,
                w: w as f64,
                h: h as f64,
            }
        }
        fn window_facts(wid: u32, frame: AxFrame) -> NativeWindowFacts {
            NativeWindowFacts {
                wid,
                role: Some(ROLE_WINDOW.to_owned()),
                subrole: Some(SUBROLE_STANDARD.to_owned()),
                fullscreen: Some(false),
                minimized: Some(false),
                modal: Some(false),
                size_settable: Some(true),
                min_size: None,
                max_size: None,
                frame: Some(frame),
                cg_layer: Some(0),
                cg_onscreen: Some(true),
            }
        }
        fn frames() -> [AxFrame; 2] {
            [ax_frame(10, 30, 450, 800), ax_frame(470, 30, 450, 800)]
        }
        fn outcome_of(wids: &[u32]) -> NativeReadOutcome {
            let frames = frames();
            NativeReadOutcome {
                pid: PID,
                requested: wids.len(),
                observed: wids.len(),
                failed: 0,
                first_cause: String::new(),
                windows: wids
                    .iter()
                    .copied()
                    .map(|wid| window_facts(wid, frames[(wid - 1) as usize]))
                    .collect(),
                cg_complete: true,
                cg_owner_wids: wids.to_vec(),
                cg_entries: wids
                    .iter()
                    .copied()
                    .map(|wid| {
                        let frame = frames[(wid - 1) as usize];
                        crate::native_facts::CgWindowEntry {
                            wid,
                            layer: 0,
                            onscreen: true,
                            bounds: CgBounds {
                                x: frame.x,
                                y: frame.y,
                                w: frame.w,
                                h: frame.h,
                            },
                        }
                    })
                    .collect(),
            }
        }
        fn app_facts() -> NativeAppFacts {
            NativeAppFacts {
                pid: PID,
                hidden: false,
                activation_policy: ActivationPolicy::Regular,
                is_own_bundle: false,
                app_id: Some("com.example.app".to_owned()),
            }
        }
        fn snapshot_of(outcome: &NativeReadOutcome) -> crate::runtime_types::ScopedBackendSnapshot {
            build_scoped_snapshot(
                PID,
                9,
                outcome,
                &app_facts(),
                &|_| Ok(vec![1u64]),
                &[],
                &|_| Some(false),
                None,
                false,
                false,
            )
            .expect("complete ordinary read snapshots")
        }

        let ctx = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&ctx), RetainedCore::default());
        let (store_root, mut store) = crate::intent_store::test_store_parts();
        let store_dir = store_root.dir();
        // Restart hydration: seed one lifetime-verified float row before the
        // first admission. The byte-identical hydration must not rewrite it.
        let seeded_bytes = {
            store
                .apply_changes(std::collections::BTreeMap::from([(
                    "4242_1".to_owned(),
                    Some(crate::intent_store::StoredEntry {
                        win: "4242_1".to_owned(),
                        wid: 1,
                        pid: PID,
                        launch_date_ns: 777,
                        bundle_id: "com.example.app".to_owned(),
                        data: "{\"v\":1,\"float\":true,\"stickyPrior\":null}".to_owned(),
                    }),
                )]))
                .expect("seed durable intent before admission");
            std::fs::read(store_dir.join(store.file_name())).expect("seeded store")
        };
        let store_name = store.file_name();
        session.attach_intent_store(store);
        session.set_intent_identity(Box::new(|pid| {
            (pid == PID).then_some(crate::intent_store::LiveBinding {
                launch_date_ns: 777,
                bundle_id: "com.example.app".to_owned(),
            })
        }));
        session.set_intent_process_liveness(Box::new(|_| true));
        assert!(
            session.connection_bound(),
            "genuine handshake binds the session"
        );
        lock_shared(&shared).apps.insert(
            PID,
            AppRecord {
                generation: GENERATION,
                terminated: false,
                rejected_seq: None,
                stop: Arc::new(AtomicBool::new(false)),
                frames: Arc::new(FrameSlot::new()),
                focus: Arc::new(FocusSlot::new()),
                membership: Arc::new(crate::detached_membership::MembershipProbeSlot::new()),
                ready: Arc::new(Mutex::new(Some(Ok(())))),
                worker: None,
                worker_name: "test-4242".to_owned(),
            },
        );
        // Admit two ordinary windows through the real scoped observation
        // path: 4242_1 hydrates the seeded float row, 4242_2 is the accepted
        // close target that keeps the intent row out of the closed set.
        process_job(
            EngineJob::ScopedObservation {
                pid: PID,
                generation: GENERATION,
                seq: 1,
                snapshot: snapshot_of(&outcome_of(&[1, 2])),
                trace_id: 0,
                intake_us: 0,
                enqueue_us: 0,
            },
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert_eq!(
            std::fs::read(store_dir.join(&store_name)).expect("store still readable"),
            seeded_bytes,
            "hydration imports the verified row without rewriting it"
        );
        assert!(
            session.pending_closes.is_empty(),
            "admission stages no close"
        );

        // The gone-process hold: the process liveness probe says dead and no
        // durable lifetime is readable, so the next reply's non-empty
        // `intent_desired` cannot be proven equal and the whole reply is
        // held (recoverable, no latch).
        session.set_intent_identity(Box::new(|_| None));
        session.set_intent_process_liveness(Box::new(|_| false));
        // Core is about to process this close on the select report; the
        // drain must run before the held return so it is never re-sent.
        session.pending_closes.insert(WindowId("4242_2".to_owned()));
        handle_select_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 }),
            true,
        );
        assert!(
            session.pending_closes.is_empty(),
            "the accepted close drains before the held return"
        );
        let held = lock_shared(&shared)
            .select_pending
            .front()
            .cloned()
            .expect("held select claim stores for feedback");
        assert!(
            held.operation_id
                .as_deref()
                .is_some_and(|op| op.starts_with("op-")),
            "the executed select keeps its operation identity: {:?}",
            held.operation_id
        );
        {
            let guard = lock_shared(&shared);
            assert_eq!(
                guard.diagnostics.input_select_refused, 0,
                "a held executed select is a stored claim, not a refusal"
            );
            assert!(
                guard
                    .log
                    .iter()
                    .any(|entry| entry.kind == "core-reply" && entry.outcome == "intent-write-held"),
                "the reply is held at the durable-intent gate"
            );
        }
    }

    /// Scripted native leg for the handoff regression below: the ONLY
    /// fake there. Models one display's user-Space row with an
    /// exact-append create and a verified select over explicit proof
    /// sets (same established shape as the producer binding tests).
    struct FakeBackend {
        display: String,
        spaces: Vec<u64>,
        current: u64,
        revision: u64,
        occupied: BTreeSet<u64>,
        next_sid: u64,
        selects: Vec<u64>,
        detached_selects: usize,
        creates: usize,
        /// Scripted native display count for the multi-display admission
        /// tests (production takes fresh rows); 1 keeps every other test
        /// on the single-display rule.
        displays: usize,
        /// Scripted advertisement of the pinned keyboard route.
        multi_keyboard: bool,
    }

    impl FakeBackend {
        fn new(spaces: &[u64], current: u64, occupied: &[u64]) -> Self {
            Self {
                display: "display-1".to_owned(),
                spaces: spaces.to_vec(),
                current,
                revision: 9,
                occupied: occupied.iter().copied().collect(),
                next_sid: spaces.iter().copied().max().unwrap_or(0) + 1,
                selects: Vec::new(),
                detached_selects: 0,
                creates: 0,
                displays: 1,
                multi_keyboard: false,
            }
        }
    }

    impl SelectionBackend for FakeBackend {
        fn snapshot(&mut self) -> Result<SelectionSnapshot, String> {
            let detached = (!self.spaces.contains(&self.current)).then_some(self.current);
            Ok(SelectionSnapshot {
                display: self.display.clone(),
                spaces: self.spaces.clone(),
                current: self.current,
                detached,
            })
        }

        fn display_count(&mut self) -> Result<usize, String> {
            Ok(self.displays)
        }

        fn multi_display_keyboard_select(&mut self) -> bool {
            self.multi_keyboard
        }

        fn revision(&mut self) -> Option<u64> {
            Some(self.revision)
        }

        fn check_output(&mut self, output: &str) -> Result<(), String> {
            if output == "macos-display-1" {
                Ok(())
            } else {
                Err(format!(
                    "product select refuses: reply target output {output} is not the live display macos-display-1; no actuation"
                ))
            }
        }

        fn empty(&mut self, sid: u64) -> Result<bool, String> {
            Ok(!self.occupied.contains(&sid))
        }

        fn create(
            &mut self,
            _before: &SelectionSnapshot,
        ) -> Result<(), crate::workspace_select::DispatchError> {
            self.creates += 1;
            let sid = self.next_sid;
            self.next_sid += 1;
            self.spaces.push(sid);
            self.revision += 1;
            Ok(())
        }

        fn select(
            &mut self,
            _before: &SelectionSnapshot,
            sid: u64,
        ) -> Result<(), crate::workspace_select::DispatchError> {
            if !self.spaces.contains(&sid) {
                return Err(crate::workspace_select::DispatchError::refused(
                    "scripted select of absent Space",
                ));
            }
            self.selects.push(sid);
            self.current = sid;
            self.revision += 1;
            Ok(())
        }

        fn select_detached_view(
            &mut self,
            before: &SelectionSnapshot,
            target: SelectPhysical,
        ) -> Result<(), crate::workspace_select::DispatchError> {
            if !before.detached_selector_target_proven(target) {
                return Err(crate::workspace_select::DispatchError::refused(
                    "scripted detached target is no longer proven",
                ));
            }
            self.detached_selects += 1;
            self.select(before, target.sid())
        }
    }

    /// Post-append settle context: the appended row with the new Space
    /// current (follow arrival for sends, select arrival for selects).
    fn settled_ctx() -> Arc<NativeContext> {
        Arc::new(NativeContext {
            revision: 10,
            domains: vec![domain(1, false), domain(277, false), domain(278, true)],
            skipped: Vec::new(),
            detached_spaces: std::collections::BTreeMap::new(),
        })
    }

    /// Actual producer handoff for one trailing append: the main thread's
    /// same-tick raw-attempt jobs (the `ViewAttempt`/`MemberAttempt` rows
    /// the outcome reporters enqueue) processed through the real
    /// `process_job` arms into the same `WorldSession`, then one real
    /// `build_dispatch_report` observation carrying the staged rows into
    /// the real engine. Covers the select lane (view attempt with the
    /// drain-verified Space reads) and the send lane (member attempt with
    /// the verified arrival Space) with fresh harnesses.
    ///
    /// The select lane settles on the combined report: the host-correlated
    /// creation receipt for the pending core authorization binds the
    /// appended native to the retained trailing logical, so the native echo
    /// of the appended current supersedes the retained view target, the
    /// view follows the new native with no retained transfer and the next
    /// observation-only report stays stable with no replay. The receipt is
    /// exact (operation plus logical plus output, named created desktop):
    /// the scripted backend proves the create, and the staged row carries
    /// that proof here because `build_dispatch_report` still carries no
    /// creation rows (the Stage3 drain reports them). The send lane settles
    /// on proven arrival: the correlated receipt binds the appended native
    /// to the retained target, so the staged arrival homing confirms the
    /// window transfer with no retained hold and the follow view settles to
    /// the native echo with no separate flight. Neither lane invents
    /// a binding or a verdict.
    ///
    /// The native proof rows come from the real select/send preparation
    /// over the scripted backend above (the established injection seam);
    /// job processing, feedback staging, report building, and the core
    /// settle are the production functions, never substitutes. Capability
    /// stays `false` outside the explicit `true` locals: nothing arms.
    #[test]
    fn trailing_jobs_settle_combined_report_through_real_dispatch() {
        // -- Select lane: view attempt plus native echo in one report. --
        {
            let ctx = ctx();
            let (mut session, mut retained, shared, inbox, focus_queue) =
                harness(Arc::clone(&ctx), retained_occupied_trailing());
            // Fixture admission precedes commands: Accepted alone never
            // proves admission; the Controlled row (retained View transfer
            // plus creation desire below) does.
            assert_fixture_admitted(&session, &retained);
            handle_select_action_with(
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
                ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 0 }),
                true,
            );
            let claim = lock_shared(&shared)
                .select_pending
                .front()
                .cloned()
                .expect("trailing select claim stored");
            let op = claim.operation_id.clone().expect("operation rides");
            // Stage1b authorization the trailing dispatch minted: the viewed
            // trailing logical needs a native backing desktop. The combined
            // report must carry the host-correlated receipt for exactly this
            // authorization, or the core holds the unmapped append without
            // adopting it. Read off the public reply surface (never engine
            // internals): the last dispatch reply publishes the desire.
            let desire = session
                .sequencer()
                .last_reply()
                .expect("select dispatch replied")
                .native_creations
                .into_iter()
                .find(|desire| desire.target_output == output())
                .expect("trailing creation desired");

            // Real native leg through the injected backend only, driven by
            // the reply plan the engine just bound (no ordinal
            // reinterpretation, single authorized creation).
            let mut backend = FakeBackend::new(&[1, 277], 1, &[277]);
            let mut select_state = crate::workspace_select::SelectionState::default();
            let success = crate::workspace_select::drain_claimed_select_with(
                &mut select_state,
                &mut backend,
                claim.clone(),
                &crate::workspace_select::SelectGates {
                    session_unlocked: true,
                    secure_active: false,
                    lock_screen: false,
                },
                true,
            )
            .expect("native append+select proves");
            assert_eq!(
                (success.effect.created, success.effect.target),
                (Some(278), 278)
            );
            assert_eq!(success.setter, FrameSetter::Accepted);
            let creation = success.creation.as_ref().expect("creation reported");
            assert_eq!(creation.operation_id, desire.operation_id);
            assert_eq!(creation.created, Some(278));

            // Actual same-tick handoff into the session: the drain-verified
            // before/after native reads ride the raw attempt row, plus the
            // drain's creation report rides the creation row - exactly once
            // under the desire's identity.
            process_job(
                EngineJob::ViewAttempt {
                    operation_id: op.clone(),
                    target_output: Some(output()),
                    setter: success.setter,
                    pre: success.pre,
                    post: success.post,
                    baseline: success.effect.baseline,
                    post_member: success.post_member,
                },
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
            process_job(
                EngineJob::NativeCreation {
                    operation_id: creation.operation_id.clone(),
                    logical: creation.logical.clone(),
                    output: creation.output.clone(),
                    setter: creation.setter,
                    order_before: creation.order_before.clone(),
                    order_after: creation.order_after.clone(),
                    created_sid: creation.created,
                    attempt_ms: creation.attempt_ms,
                    witness: crate::runtime_types::CreationWitness::acquired_now(),
                },
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
            let created = settled_ctx();

            // One dispatched observation carries the staged rows with the
            // drain-verified native reads on the dedicated native keys:
            // the known source read and the not-yet-adopted append ride
            // `native_pre`/`native_post` (logical pre/post stay absent,
            // never translated or guessed adapter-side), and the drain's
            // creation report rides the creation row exactly once under
            // the desire's identity. The core translates them through its
            // own bindings at settle time.
            let report = build_dispatch_report(
                &mut session,
                &retained,
                &crate::world_runtime::DispatchContext::captured(
                    Arc::clone(&created),
                    Some(crate::runtime_types::NativePublication::begun_at(
                        crate::runtime_types::next_causal_stamp(),
                    )),
                ),
                &[],
                3,
                3,
                None,
                None,
                None,
                "req-3",
            )
            .expect("nonempty context reports");
            // The drain's creation report rides the creation row: exactly
            // one exact-correlated receipt for the pending authorization
            // (operation plus logical plus output). M5: the observed
            // appended order alone is not causal proof, so the production
            // v4 attempt keeps `created` null even though the legacy drain
            // exposed the appended candidate.
            assert_eq!(
                report.creation_attempts.len(),
                1,
                "report carries exactly one creation attempt"
            );
            assert_eq!(
                report.creation_attempts[0].operation_id,
                desire.operation_id
            );
            assert_eq!(
                report.creation_attempts[0].logical_workspace, desire.logical_workspace,
                "receipt names the authorized logical, never a guess"
            );
            assert_eq!(
                report.creation_attempts[0].created_native.as_deref(),
                None,
                "appended observed SID never claims causal created identity"
            );
            assert_eq!(
                report.creation_attempts[0].order_before,
                ctx.domains
                    .iter()
                    .map(|domain| domain.workspace.0.clone())
                    .collect::<Vec<_>>(),
            );
            assert_eq!(
                report.creation_attempts[0].order_after,
                created
                    .domains
                    .iter()
                    .map(|domain| domain.workspace.0.clone())
                    .collect::<Vec<_>>(),
            );
            assert_eq!(report.view_attempts.len(), 1, "report carries the attempt");
            assert_eq!(report.view_attempts[0].operation_id, op);
            assert!(
                matches!(
                    report.view_attempts[0].pre.as_ref(),
                    Some(tiler_core::world_report::ViewRef::Native { workspace, .. })
                        if matches!(success.pre, Some(SelectPhysical::Desktop(sid))
                            if workspace.as_str() == workspace_key(sid))
                ),
                "drain-verified before read rides the native pre key"
            );
            assert!(
                matches!(
                    report.view_attempts[0].post.as_ref(),
                    Some(tiler_core::world_report::ViewRef::Native { workspace, .. })
                        if matches!(success.post, Some(SelectPhysical::Desktop(sid))
                            if workspace.as_str() == workspace_key(sid))
                ),
                "drain-verified after read rides the native post key"
            );
            let carried_attempt = report.view_attempts[0].clone();
            let reply = match tiler_protocol::world_admission::handle_report_checked(
                session.engine_mut(),
                &report,
                &[],
            )
            .outcome
            {
                WorldOutcome::Accepted(reply) => reply,
                other => panic!("expected accepted, got {other:?}"),
            };
            assert!(
                session.engine_mut().retained_transfers().is_empty(),
                "native echo supersedes the retained view on the combined report"
            );
            // Production consume acks the carried receipt here (the
            // durable lane clones until then); drive the same ack the
            // harness's direct admission bypasses.
            assert!(session.release_view_receipt(&carried_attempt));
            lock_shared(&shared)
                .select_actuator
                .acknowledge_select(&carried_attempt);
            assert_eq!(
                reply
                    .outputs
                    .first()
                    .and_then(|out| out.logical_view.clone()),
                Some("ws-3".to_owned()),
                "view follows the appended native current"
            );

            // Next observation: stable, nothing pending, nothing replayed.
            let report = build_dispatch_report(
                &mut session,
                &retained,
                &crate::world_runtime::DispatchContext::native(Arc::clone(&created)),
                &[],
                4,
                4,
                None,
                None,
                None,
                "req-4",
            )
            .expect("nonempty context reports");
            assert!(report.view_attempts.is_empty() && report.member_attempts.is_empty());
            let reply = match tiler_protocol::world_admission::handle_report_checked(
                session.engine_mut(),
                &report,
                &[],
            )
            .outcome
            {
                WorldOutcome::Accepted(reply) => reply,
                other => panic!("expected accepted, got {other:?}"),
            };
            assert!(session.engine_mut().retained_transfers().is_empty());
            assert_eq!(
                reply
                    .outputs
                    .first()
                    .and_then(|out| out.logical_view.clone()),
                Some("ws-3".to_owned()),
                "adopted view persists without re-binding"
            );
        }

        // -- Send lane: member attempt with the drain-verified native post. --
        // The bootstrap observation precedes the send (production order):
        // a same-report lifecycle spare has no staged domain yet (reported
        // core gap), so the dispatch runs only once the spare is staged.
        {
            let ctx = ctx();
            let (mut session, mut retained, shared, inbox, focus_queue) =
                harness(Arc::clone(&ctx), retained_send_subject());
            bootstrap_observation(
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                &ctx,
            );
            // Fixture admission precedes the send: Accepted alone never
            // proves it; the Controlled row (retained Window transfer
            // below) does.
            assert_fixture_admitted(&session, &retained);
            handle_send_action_with(
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
                ClaimedSelect::tap(InputSemanticAction::WorkspaceSend {
                    index: 0,
                    follow: true,
                }),
                true,
            );
            let claim = lock_shared(&shared)
                .select_pending
                .front()
                .cloned()
                .expect("trailing send claim stored");
            let op = claim.operation_id.clone().expect("operation rides");
            // Stage1b authorization the send dispatch minted for its trailing
            // target: the combined report must carry the host-correlated
            // receipt, or the core holds the unmapped append without adopting
            // it and the follow view cannot settle to the echo.
            let transfer_target = session
                .engine_mut()
                .retained_transfers()
                .into_iter()
                .find(|target| target.operation_id == op)
                .expect("send transfer retained")
                .target_workspace
                .clone();
            let desire = session
                .sequencer()
                .last_reply()
                .expect("send dispatch replied")
                .native_creations
                .into_iter()
                .find(|desire| {
                    desire.target_output == output() && desire.logical_workspace == transfer_target
                })
                .expect("send trailing creation desired");

            // Real native preparation through the injected backend only.
            let mut backend = FakeBackend::new(&[1, 277], 1, &[277]);
            let prep =
                crate::workspace_send::prepare_trailing_send_target(&mut backend, true, false)
                    .expect("native append proves");
            assert_eq!((prep.target_sid, prep.created), (278, Some(278)));
            // Observed arrival: the mover now homes to the new trailing.
            retained.window_domains.insert(
                crate::runtime::window_id(4242, 7),
                DomainKey {
                    output: output(),
                    workspace: WorkspaceId(crate::topology::workspace_key(278)),
                },
            );

            // Actual same-tick handoff into the session.
            process_job(
                EngineJob::MemberAttempt {
                    operation_id: op.clone(),
                    setter: FrameSetter::Accepted,
                    pre_sid: None,
                    post_sid: Some(prep.target_sid),
                },
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
            let created = settled_ctx();

            // One dispatched observation carries the staged row with the
            // drain-verified arrival Space on the dedicated native post
            // key (the appended Space has no core mapping yet at stage
            // time; the core translates it at settle time once the
            // creation receipt below binds it).
            // The desire-gated creation receipt rides the production
            // staging path (not a hand-built row): the genuine pre row,
            // the owner's verified post-append row, the verified created
            // SID, and a genuine dispatch-time stamp. A zero stamp or a
            // before-echo post-order would fabricate evidence and hold
            // the transfer under ambiguity.
            process_job(
                EngineJob::NativeCreation {
                    operation_id: desire.operation_id.clone(),
                    logical: desire.logical_workspace.clone(),
                    output: output(),
                    setter: FrameSetter::Accepted,
                    order_before: vec![1, 277],
                    order_after: backend.spaces.clone(),
                    created_sid: prep.created,
                    attempt_ms: crate::input_eligibility::now_ms(),
                    witness: crate::runtime_types::CreationWitness::acquired_now(),
                },
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
            let report = build_dispatch_report(
                &mut session,
                &retained,
                &crate::world_runtime::DispatchContext::captured(
                    Arc::clone(&created),
                    Some(crate::runtime_types::NativePublication::begun_at(
                        crate::runtime_types::next_causal_stamp(),
                    )),
                ),
                &[],
                3,
                3,
                None,
                None,
                None,
                "req-3",
            )
            .expect("nonempty context reports");
            assert_eq!(
                report.member_attempts.len(),
                1,
                "report carries the attempt"
            );
            assert_eq!(report.member_attempts[0].operation_id, op);
            assert!(
                matches!(
                    report.member_attempts[0].post.as_ref(),
                    Some(tiler_core::world_report::WorkspaceRef::Native { workspace, .. })
                        if workspace.as_str() == workspace_key(prep.target_sid)
                ),
                "drain-verified arrival rides the native post key"
            );
            let reply = match tiler_protocol::world_admission::handle_report_checked(
                session.engine_mut(),
                &report,
                &[],
            )
            .outcome
            {
                WorldOutcome::Accepted(reply) => reply,
                other => panic!("expected accepted, got {other:?}"),
            };
            // The window transfer settles on proven arrival: the correlated
            // receipt binds the appended native to the retained target, and
            // the staged arrival homing proves the mover there (exact host
            // proof - never a false confirm, never a blind repeat). The
            // follow view settles to the native echo with no separate
            // flight.
            let held: Vec<_> = session
                .engine_mut()
                .retained_transfers()
                .into_iter()
                .filter(|target| target.operation_id == op)
                .collect();
            assert!(held.is_empty(), "window transfer settled on proven arrival");
            assert!(
                reply
                    .transfers
                    .iter()
                    .all(|target| target.operation_id != format!("{op}-follow")),
                "follow view leaves no separate flight"
            );

            // Next observation: stable settle, nothing replayed, no arrival
            // fabricated.
            let report = build_dispatch_report(
                &mut session,
                &retained,
                &crate::world_runtime::DispatchContext::native(Arc::clone(&created)),
                &[],
                4,
                4,
                None,
                None,
                None,
                "req-4",
            )
            .expect("nonempty context reports");
            assert!(report.member_attempts.is_empty() && report.view_attempts.is_empty());
            let reply = match tiler_protocol::world_admission::handle_report_checked(
                session.engine_mut(),
                &report,
                &[],
            )
            .outcome
            {
                WorldOutcome::Accepted(reply) => reply,
                other => panic!("expected accepted, got {other:?}"),
            };
            assert_eq!(
                session
                    .engine_mut()
                    .retained_transfers()
                    .iter()
                    .filter(|target| target.operation_id == op)
                    .count(),
                0,
                "settle persists without re-actuation"
            );
            let _ = reply;
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn burst_trace_joins_real_core_acks_to_guarded_posts_and_verified_current() {
        use crate::stage_timing::{ActionSpan, enter, now_us};
        use tiler_core::world_report::ViewAttempt;

        let native = ctx();
        let shared = test_shared(Arc::clone(&native));
        let clock = Arc::clone(&lock_shared(&shared).clock);
        let mut session = WorldSession::new(true, FocusRoute::Slps, clock, &[]);
        let mut retained = RetainedCore::default();
        let inbox = Arc::new(Inbox::new(1));
        let focus = Arc::new(Mutex::new(Vec::new()));
        let handle = release_handle(&shared, &inbox, &focus);
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus,
            &native,
        );
        let output = output();
        let press = |session: &mut WorldSession, retained: &mut RetainedCore, id, index| {
            let _span = enter(ActionSpan {
                id,
                action: "select",
                t0_us: now_us(),
            });
            handle_select_action_with(
                session,
                retained,
                &shared,
                &inbox,
                &focus,
                8,
                ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index }),
                true,
            );
        };
        let mut issued = Vec::new();
        let trace = crate::mc_presentation_trace::capture_timing(|| {
            press(&mut session, &mut retained, 101, 2);
            let first = handle
                .claim_select_for_drain()
                .expect("first retained grant");
            let permit = handle
                .select_issue_permit(&first)
                .expect("first issue permit");
            let first_op = first.operation_id.unwrap();
            crate::dock_swipe_select_tests::classic_trace_leg(&first_op, &output.0, permit, 1, 277);
            handle.release_select_after_drain();
            issued.push(first_op.clone());
            // The owner verified the native move, but core has yet to
            // incorporate the issued attempt and its covering publication.
            // Both intervening presses execute logically behind this fence.
            for (id, index) in [(102, 1), (103, 2), (104, 1)] {
                press(&mut session, &mut retained, id, index);
                assert!(
                    handle.claim_select_for_drain().is_none(),
                    "no overlapping select"
                );
            }
            let source = SelectPhysical::Desktop(1).to_view(&output);
            let target = SelectPhysical::Desktop(277).to_view(&output);
            handle.stage_terminal_view_attempt(ViewAttempt {
                operation_id: first_op,
                target_output: output.clone(),
                target_workspace: first.select_target_workspace.unwrap(),
                disposition: FrameSetter::Accepted,
                pre: Some(source.clone()),
                post: Some(target),
                baseline: Some(source),
                attempt_ms: 0,
                post_member: None,
            });
            let moved = Arc::new(NativeContext {
                revision: 10,
                domains: vec![domain(1, false), domain(277, true)],
                skipped: Vec::new(),
                detached_spaces: BTreeMap::new(),
            });
            {
                let mut guard = lock_shared(&shared);
                guard.topology_revision = moved.revision;
                guard.native_context = Some(Arc::clone(&moved));
            }
            let publication = handle
                .refresh_publication_read(crate::runtime_types::next_causal_stamp())
                .unwrap();
            let reconcile = inbox.recv(&AtomicBool::new(false)).unwrap();
            assert!(matches!(reconcile, EngineJob::CreationReceiptReconcile));
            process_job(
                reconcile,
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus,
                8,
            );
            assert_eq!(session.seal_capture_pins().1, Some(publication));
            let last = handle
                .claim_select_for_drain()
                .expect("latest retained grant");
            let permit = handle
                .select_issue_permit(&last)
                .expect("last issue permit");
            let last_op = last.operation_id.unwrap();
            crate::dock_swipe_select_tests::classic_trace_leg(&last_op, &output.0, permit, 277, 1);
            handle.release_select_after_drain();
            issued.push(last_op);
        });

        let mut acks = BTreeMap::new();
        let mut stages = BTreeMap::new();
        let mut stale = 0;
        let mut wasted = 0;
        for line in trace.lines() {
            let fields: std::collections::HashMap<_, _> = line
                .split_whitespace()
                .filter_map(|word| word.split_once('='))
                .collect();
            let operation = fields["op"];
            let stamp = fields["us"].parse::<u64>().unwrap();
            let event = fields["event"];
            if event == "core-select-ack" {
                let input = fields["input_us"].parse::<u64>().unwrap();
                assert!(stamp.checked_sub(input).is_some(), "input-to-core join");
                assert!(acks.insert(operation, stamp).is_none());
            } else if fields.get("out") == Some(&output.0.as_str()) {
                match event {
                    "issue" | "arrival-verified" => {
                        assert!(stages.insert((operation, event), stamp).is_none())
                    }
                    "stale-refusal" => stale += 1,
                    "post" if !issued.iter().any(|expected| expected == operation) => wasted += 1,
                    _ => {}
                }
            }
        }
        assert_eq!(acks.len(), 4);
        assert_eq!(stages.len(), 4);
        for operation in &issued {
            let issue = stages[&(operation.as_str(), "issue")];
            let arrival = stages[&(operation.as_str(), "arrival-verified")];
            assert!(
                issue.checked_sub(acks[operation.as_str()]).is_some(),
                "core-to-issue join"
            );
            assert!(
                arrival.checked_sub(issue).is_some(),
                "issue-to-verified join"
            );
        }
        assert!(
            stages[&(issued[1].as_str(), "issue")]
                .checked_sub(stages[&(issued[0].as_str(), "arrival-verified")])
                .is_some(),
            "verified-to-next-issue join"
        );
        assert_eq!((stale, wasted), (0, 0));
    }

    #[test]
    fn stale_previous_select_survives_held_selector_gap_and_posts_once() {
        use tiler_core::world_report::ViewAttempt;

        let native = ctx();
        let shared = test_shared(Arc::clone(&native));
        let clock = Arc::clone(&lock_shared(&shared).clock);
        let mut session = WorldSession::new(true, FocusRoute::Slps, clock, &[]);
        let mut retained = RetainedCore::default();
        let inbox = Arc::new(Inbox::new(16));
        let focus = Arc::new(Mutex::new(Vec::new()));
        let handle = release_handle(&shared, &inbox, &focus);
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus,
            &native,
        );
        let output = output();
        let moved = Arc::new(NativeContext {
            revision: 10,
            domains: vec![domain(1, false), domain(277, true)],
            skipped: Vec::new(),
            detached_spaces: std::collections::BTreeMap::new(),
        });
        let home = Arc::new(NativeContext {
            revision: 11,
            domains: vec![domain(1, true), domain(277, false)],
            skipped: Vec::new(),
            detached_spaces: std::collections::BTreeMap::new(),
        });
        let mut first_op = String::new();
        let mut previous_op = String::new();
        let trace = crate::mc_presentation_trace::capture_timing(|| {
            let reconcile = |session: &mut WorldSession, retained: &mut RetainedCore| {
                let job = inbox.recv(&AtomicBool::new(false)).unwrap();
                assert!(matches!(job, EngineJob::CreationReceiptReconcile));
                process_job(job, session, retained, &shared, &inbox, &focus, 8);
            };
            // First select issued and arrived 1 -> 277; its terminal is
            // staged but not yet incorporated or acked.
            handle_select_action_with(
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus,
                8,
                ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 }),
                true,
            );
            let first = handle
                .claim_select_for_drain()
                .expect("first retained grant");
            first_op = first.operation_id.clone().expect("first op rides");
            let permit = handle
                .select_issue_permit(&first)
                .expect("first issue permit");
            crate::dock_swipe_select_tests::classic_trace_leg(&first_op, &output.0, permit, 1, 277);
            handle.release_select_after_drain();
            let pre_stamp = crate::runtime_types::next_causal_stamp();
            let source = SelectPhysical::Desktop(1).to_view(&output);
            let target = SelectPhysical::Desktop(277).to_view(&output);
            handle.stage_terminal_view_attempt(ViewAttempt {
                operation_id: first_op.clone(),
                target_output: output.clone(),
                target_workspace: first.select_target_workspace.clone().expect("first target"),
                disposition: FrameSetter::Accepted,
                pre: Some(source.clone()),
                post: Some(target),
                baseline: Some(source),
                attempt_ms: 0,
                post_member: None,
            });
            // Previous once, forced stale: a fresh moved context lands
            // between acceptance and emission, so the reply is refused as
            // stale-observation and the claim stores planless under its
            // core-acknowledged operation identity.
            let moved_hook = Arc::clone(&moved);
            let shared_hook = Arc::clone(&shared);
            lock_shared(&shared)
                .post_accept_hook
                .lock()
                .unwrap()
                .replace(Arc::new(move || {
                    let mut guard = lock_shared(&shared_hook);
                    guard.topology_revision = moved_hook.revision;
                    guard.native_context = Some(Arc::clone(&moved_hook));
                }));
            handle_select_action_with(
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus,
                8,
                ClaimedSelect::tap(InputSemanticAction::WorkspacePrevious),
                true,
            );
            lock_shared(&shared).post_accept_hook.lock().unwrap().take();
            let stale_claim = lock_shared(&shared)
                .select_pending
                .back()
                .cloned()
                .expect("stale previous claim queued");
            previous_op = stale_claim
                .operation_id
                .clone()
                .expect("acknowledged op rides");
            assert!(
                stale_claim.select_target_output.is_none(),
                "stale reply binds no plan"
            );
            assert!(
                handle.claim_select_for_drain().is_none(),
                "no grant on the stale claim"
            );
            // Coherent unknown-selector carrier: the publication began
            // before the first terminal, so the selector seals masked and
            // the retained Previous View publishes held. The descriptor
            // must survive with no grant and no post.
            handle
                .refresh_publication_read(pre_stamp)
                .expect("masked carrier publication");
            reconcile(&mut session, &mut retained);
            let held_reply = session
                .sequencer()
                .last_reply()
                .expect("masked carrier applied");
            assert!(
                held_reply.transfers.iter().any(|row| {
                    row.operation_id == previous_op
                        && row.held
                        && matches!(row.kind, tiler_core::world_report::TransferKind::View)
                        && !row.follow
                        && row.parent.is_none()
                }),
                "coherent carrier holds the exact Previous View: {:?}",
                held_reply.transfers
            );
            {
                let guard = lock_shared(&shared);
                let ops: Vec<Option<String>> = guard
                    .select_pending
                    .iter()
                    .map(|claim| claim.operation_id.clone())
                    .collect();
                assert_eq!(
                    ops,
                    vec![Some(previous_op.clone())],
                    "held exact View retains the descriptor"
                );
                assert!(
                    guard
                        .select_pending
                        .front()
                        .expect("retained claim")
                        .select_target_output
                        .is_none(),
                    "no plan bound on held"
                );
            }
            assert!(
                handle.claim_select_for_drain().is_none(),
                "no grant while held"
            );
            // The tile consumed the claim hint while the predecessor slot
            // was still occupied: recovery must re-arm it.
            let _ = handle.take_select_claim_pending();
            // Correlated arrival/known-277 recovery: a covering
            // publication incorporates the first terminal and publishes
            // the Previous View live.
            handle
                .refresh_publication_read(crate::runtime_types::next_causal_stamp())
                .expect("covering publication");
            reconcile(&mut session, &mut retained);
            assert!(
                handle.take_select_claim_pending(),
                "recovery sees the wake after the exact old receipt is incorporated"
            );
            let claim = handle
                .claim_select_for_drain()
                .expect("previous claim authorized after gap");
            assert_eq!(
                claim.operation_id.as_deref(),
                Some(previous_op.as_str()),
                "original op2, never a replay"
            );
            assert_eq!(
                claim.select_native_binding.as_deref(),
                Some(crate::topology::workspace_key(1).as_str()),
                "previous binds the proven prior Space"
            );
            assert_eq!(
                claim.select_baseline,
                Some(SelectPhysical::Desktop(277)),
                "fresh-read baseline from the recovery carrier"
            );
            let permit = handle
                .select_issue_permit(&claim)
                .expect("previous issue permit");
            crate::dock_swipe_select_tests::classic_trace_leg(
                &previous_op,
                &output.0,
                permit,
                277,
                1,
            );
            handle.release_select_after_drain();
            let pre = SelectPhysical::Desktop(277).to_view(&output);
            let post = SelectPhysical::Desktop(1).to_view(&output);
            handle.stage_terminal_view_attempt(ViewAttempt {
                operation_id: previous_op.clone(),
                target_output: output.clone(),
                target_workspace: claim
                    .select_target_workspace
                    .clone()
                    .expect("previous target"),
                disposition: FrameSetter::Accepted,
                pre: Some(pre.clone()),
                post: Some(post),
                baseline: Some(pre),
                attempt_ms: 0,
                post_member: None,
            });
            // Followup incorporating the Previous terminal: no duplicate.
            {
                let mut guard = lock_shared(&shared);
                guard.topology_revision = home.revision;
                guard.native_context = Some(Arc::clone(&home));
            }
            handle
                .refresh_publication_read(crate::runtime_types::next_causal_stamp())
                .expect("followup publication");
            reconcile(&mut session, &mut retained);
            assert!(
                handle.claim_select_for_drain().is_none(),
                "no duplicate claim after followup"
            );
            assert!(lock_shared(&shared).select_pending.is_empty());
        });
        let mut posts: Vec<(String, String)> = Vec::new();
        let mut issues: Vec<String> = Vec::new();
        for line in trace.lines() {
            let fields: std::collections::HashMap<_, _> = line
                .split_whitespace()
                .filter_map(|word| word.split_once('='))
                .collect();
            if fields.get("out") != Some(&output.0.as_str()) {
                continue;
            }
            match fields.get("event").copied() {
                Some("post") => posts.push((fields["op"].to_owned(), fields["target"].to_owned())),
                Some("issue") => issues.push(fields["op"].to_owned()),
                _ => {}
            }
        }
        assert_eq!(
            posts,
            vec![
                (first_op.clone(), "277".to_owned()),
                (previous_op.clone(), "1".to_owned())
            ],
            "native posts exactly [277, 1]: none during stale/held, none duplicated"
        );
        assert_eq!(
            issues,
            vec![first_op, previous_op],
            "each operation issued exactly once"
        );
        assert!(
            !lock_shared(&shared)
                .log
                .iter()
                .any(|entry| entry.outcome == "select-held"),
            "retained held descriptor is never counted as a held drop"
        );
    }

    /// One display domain row for the shared fan-out fixtures below.
    fn fanout_domain(
        cg_id: u32,
        uuid: &str,
        out: &str,
        space: u64,
        current: bool,
        x: i32,
    ) -> NativeDomain {
        NativeDomain {
            cg_id,
            uuid: Some(uuid.to_owned()),
            output: OutputId(out.to_owned()),
            workspace: WorkspaceId(crate::topology::workspace_key(space)),
            space,
            current,
            readable: true,
            bounds: Rect {
                x,
                y: 0,
                w: 1440,
                h: 900,
            },
            visible: Rect {
                x,
                y: 25,
                w: 1440,
                h: 875,
            },
        }
    }

    fn fanout_ctx(revision: u64, domains: Vec<NativeDomain>) -> Arc<NativeContext> {
        Arc::new(NativeContext {
            revision,
            domains,
            skipped: Vec::new(),
            detached_spaces: std::collections::BTreeMap::new(),
        })
    }

    /// Shared-mode two-display harness: out-a (cg 1, spaces 1 current /
    /// 11) and out-b (cg 2, spaces 2 current / 12), bootstrapped through
    /// one applied reconcile so a numbered select fans one operation out
    /// to both outputs core-side.
    #[allow(clippy::type_complexity)]
    fn shared_fanout_harness() -> (
        WorldSession,
        RetainedCore,
        Arc<Mutex<Shared>>,
        Arc<Inbox>,
        Arc<Mutex<Vec<FocusRequest>>>,
        Arc<NativeContext>,
    ) {
        let two = fanout_ctx(
            9,
            vec![
                fanout_domain(1, UUID_1, "out-a", 1, true, 0),
                fanout_domain(1, UUID_1, "out-a", 11, false, 0),
                fanout_domain(2, UUID_2, "out-b", 2, true, 1440),
                fanout_domain(2, UUID_2, "out-b", 12, false, 1440),
            ],
        );
        let session = WorldSession::new(
            true,
            FocusRoute::Slps,
            Arc::new(ObservationClock::new()),
            &[(
                "mode".to_owned(),
                tiler_core::connection::RawSettingValue::String("shared".to_owned()),
            )],
        );
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness_with_session(session, Arc::clone(&two), RetainedCore::default());
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &two,
        );
        (session, retained, shared, inbox, focus_queue, two)
    }

    fn fanout_reconcile(
        session: &mut WorldSession,
        retained: &mut RetainedCore,
        shared: &Arc<Mutex<Shared>>,
        inbox: &Arc<Inbox>,
        focus_queue: &Arc<Mutex<Vec<FocusRequest>>>,
        ctx: &Arc<NativeContext>,
    ) {
        match dispatch_report(
            session,
            retained,
            shared,
            inbox,
            focus_queue,
            8,
            crate::world_runtime::DispatchContext::native(Arc::clone(ctx)),
            Vec::new(),
            None,
            None,
            false,
            crate::world_command_map::OP_RECONCILE,
            0,
            0,
            0,
        ) {
            DispatchVerdict::Applied { .. } | DispatchVerdict::Duplicate => {}
            other => panic!("fan-out reconcile must apply, got {other:?}"),
        }
    }

    #[test]
    fn shared_select_fanout_binds_live_sibling_over_held_first_row() {
        // Review-6 regression: one shared-mode operation fans out to
        // out-a (held behind a selector gap, first in engine order) and
        // out-b (live). Refresh grants only out-b; the planless claim's
        // live bind must skip the held row and bind out-b. Binding
        // out-a instead leaves the claim unactionable (no grant names
        // out-a) and drops it when out-a's row retires.
        let (mut session, mut retained, shared, inbox, focus_queue, two) = shared_fanout_harness();
        let handle = release_handle(&shared, &inbox, &focus_queue);
        let trace = crate::mc_presentation_trace::capture_timing(|| {
            // Force the select dispatch stale so the claim stores
            // planless under its core-acknowledged operation (the exact
            // patch-06 shape), then a coherent carrier publishes the
            // fan-out with out-a held and out-b live.
            let moved = Arc::new(NativeContext {
                revision: 10,
                ..(*two).clone()
            });
            let moved_hook = Arc::clone(&moved);
            let shared_hook = Arc::clone(&shared);
            lock_shared(&shared)
                .post_accept_hook
                .lock()
                .unwrap()
                .replace(Arc::new(move || {
                    let mut guard = lock_shared(&shared_hook);
                    guard.topology_revision = moved_hook.revision;
                    guard.native_context = Some(Arc::clone(&moved_hook));
                }));
            handle_select_action_with(
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
                ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 }),
                true,
            );
            lock_shared(&shared).post_accept_hook.lock().unwrap().take();
            let op = lock_shared(&shared)
                .select_pending
                .front()
                .cloned()
                .expect("stale fan-out claim queued")
                .operation_id
                .expect("acknowledged op rides");
            assert!(
                lock_shared(&shared)
                    .select_pending
                    .front()
                    .expect("queued claim")
                    .select_target_output
                    .is_none(),
                "stale dispatch binds no plan"
            );
            // Selector gap carrier: out-a absent (its retained flight
            // holds), out-b readable and live.
            let gap = fanout_ctx(
                11,
                vec![
                    fanout_domain(2, UUID_2, "out-b", 2, true, 1440),
                    fanout_domain(2, UUID_2, "out-b", 12, false, 1440),
                ],
            );
            {
                let mut guard = lock_shared(&shared);
                guard.topology_revision = gap.revision;
                guard.native_context = Some(Arc::clone(&gap));
            }
            fanout_reconcile(
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                &gap,
            );
            let reply = session.sequencer().last_reply().expect("gap reply applies");
            assert_eq!(
                reply
                    .transfers
                    .iter()
                    .map(|row| (
                        row.operation_id.as_str(),
                        row.target_output.0.as_str(),
                        row.target_workspace.as_str(),
                        row.held,
                    ))
                    .collect::<Vec<_>>(),
                vec![
                    (op.as_str(), "out-a", "ws-2", true),
                    (op.as_str(), "out-b", "ws-2", false),
                ],
                "held out-a ordered before live out-b under one operation"
            );
            let bound = lock_shared(&shared)
                .select_pending
                .front()
                .cloned()
                .expect("claim survives the gap carrier");
            assert_eq!(
                bound.select_target_output.as_deref(),
                Some("out-b"),
                "live bind skips the held first row"
            );
            assert_eq!(bound.select_target_workspace.as_deref(), Some("ws-2"));
            {
                let guard = lock_shared(&shared);
                assert!(
                    guard.select_actuator.claim_grant_actionable(
                        &bound,
                        guard.clock.get(),
                        guard.native_publication,
                    ),
                    "the bound live sibling is actionable under out-b's grant"
                );
            }
            // Out-a retires by arrival proof (its current proves the
            // target): the claim bound to out-b must survive.
            let back = fanout_ctx(
                12,
                vec![
                    fanout_domain(1, UUID_1, "out-a", 1, false, 0),
                    fanout_domain(1, UUID_1, "out-a", 11, true, 0),
                    fanout_domain(2, UUID_2, "out-b", 2, true, 1440),
                    fanout_domain(2, UUID_2, "out-b", 12, false, 1440),
                ],
            );
            {
                let mut guard = lock_shared(&shared);
                guard.topology_revision = back.revision;
                guard.native_context = Some(Arc::clone(&back));
            }
            fanout_reconcile(
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                &back,
            );
            let reply = session
                .sequencer()
                .last_reply()
                .expect("retire reply applies");
            assert_eq!(
                reply
                    .transfers
                    .iter()
                    .map(|row| (row.target_output.0.as_str(), row.held))
                    .collect::<Vec<_>>(),
                vec![("out-b", false)],
                "out-a's row retired, out-b's live row remains"
            );
            let surviving = lock_shared(&shared)
                .select_pending
                .front()
                .cloned()
                .expect("out-a retiring must not drop the claim");
            assert_eq!(
                surviving.select_target_output.as_deref(),
                Some("out-b"),
                "claim still bound to the live sibling"
            );
            // Drain through the real grant gate and post exactly once
            // via the fake-native harness.
            let claim = handle
                .claim_select_for_drain()
                .expect("bound live sibling drains");
            assert_eq!(claim.operation_id.as_deref(), Some(op.as_str()));
            let permit = handle
                .select_issue_permit(&claim)
                .expect("live sibling issue permit");
            crate::dock_swipe_select_tests::classic_trace_leg(&op, "out-b", permit, 1, 277);
            handle.release_select_after_drain();
        });
        let mut posts_b = 0;
        let mut posts_a = 0;
        for line in trace.lines() {
            let fields: std::collections::HashMap<_, _> = line
                .split_whitespace()
                .filter_map(|word| word.split_once('='))
                .collect();
            if fields.get("event") != Some(&"post") {
                continue;
            }
            match fields.get("out").copied() {
                Some("out-b") => posts_b += 1,
                Some("out-a") => posts_a += 1,
                _ => {}
            }
        }
        assert_eq!(posts_b, 1, "exactly one native post, to out-b: {trace}");
        assert_eq!(posts_a, 0, "no native post to the held sibling: {trace}");
    }

    #[test]
    fn shared_select_bind_workspace_mismatch_binds_nothing() {
        // Mismatch permutation: a claim already bound to a workspace the
        // live sibling row does not name must bind nothing (already-
        // bound fields keep narrowing the lookup), never the live row.
        let (mut session, mut retained, shared, inbox, focus_queue, two) = shared_fanout_harness();
        handle_select_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 }),
            true,
        );
        let op = lock_shared(&shared)
            .select_pending
            .front()
            .cloned()
            .expect("fan-out claim queued")
            .operation_id
            .expect("operation rides");
        assert!(
            session.engine_mut().retained_transfers().iter().any(|row| {
                row.operation_id == op && row.target_output.0 == "out-b" && !row.held
            }),
            "a live out-b row stands for the operation"
        );
        let mut claim = ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 });
        claim.operation_id = Some(op.clone());
        claim.select_target_output = Some("out-b".to_owned());
        claim.select_target_workspace = Some("ws-9".to_owned());
        bind_select_plan(&mut session, &two, &mut claim, &op, None);
        assert_eq!(
            claim.select_target_output, None,
            "bound workspace mismatch binds no live sibling row"
        );
        assert_eq!(claim.select_target_workspace, None);
        assert_eq!(claim.select_native_binding, None);
    }

    #[test]
    fn report_seal_fences_a_prepared_owner_until_coherent_projection() {
        let native = ctx();
        let (mut session, mut retained, shared, inbox, focus) =
            harness(Arc::clone(&native), retained_send_subject());
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus,
            &native,
        );
        handle_select_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 }),
            true,
        );
        let handle = release_handle(&shared, &inbox, &focus);
        let claim = handle.claim_select_for_drain().expect("published grant");
        let permit = handle.select_issue_permit(&claim).expect("prepared grant");
        let attempted = Arc::new(AtomicBool::new(false));
        *lock_shared(&shared).post_accept_hook.lock().unwrap() = Some(Arc::new({
            let permit = permit.clone();
            let attempted = Arc::clone(&attempted);
            move || {
                assert!(
                    !permit.mark_issued(),
                    "first effect cannot cross the report seal"
                );
                attempted.store(true, Ordering::Relaxed);
            }
        }));
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus,
            &native,
        );
        assert!(attempted.load(Ordering::Relaxed));
        assert!(
            permit.mark_issued(),
            "coherent projection reauthorizes the unchanged grant"
        );
    }

    #[test]
    fn terminal_receipts_survive_a_full_inbox_and_a_rejected_carrier() {
        for send in [None, Some(true), Some(false)] {
            let native = ctx();
            let shared = test_shared(Arc::clone(&native));
            let clock = Arc::clone(&lock_shared(&shared).clock);
            let mut session = WorldSession::new(true, FocusRoute::Slps, clock, &[]);
            let mut retained = retained_send_subject();
            let focus = Arc::new(Mutex::new(Vec::new()));
            let inbox = Arc::new(Inbox::new(1));
            bootstrap_observation(
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus,
                &native,
            );
            let handle = release_handle(&shared, &inbox, &focus);
            if send.is_some() {
                handle_send_action_with(
                    &mut session,
                    &mut retained,
                    &shared,
                    &inbox,
                    &focus,
                    8,
                    ClaimedSelect::tap(InputSemanticAction::WorkspaceSend {
                        index: 2,
                        follow: true,
                    }),
                    true,
                );
            } else {
                handle_select_action_with(
                    &mut session,
                    &mut retained,
                    &shared,
                    &inbox,
                    &focus,
                    8,
                    ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 }),
                    true,
                );
            }
            let claim = handle
                .claim_select_for_drain()
                .expect("core published the claim");
            let op = claim.operation_id.as_deref().unwrap();
            let permit = if send.is_none() {
                let permit = handle.select_issue_permit(&claim).expect("select grant");
                assert!(permit.mark_issued(), "owner won the first-effect mark");
                Some(permit)
            } else {
                None
            };
            handle.release_select_after_drain();
            assert!(inbox.try_send_data(EngineJob::Observation {
                pid: 9,
                generation: 1,
                seq: 1,
                windows: Vec::new(),
                focused_wid: None,
            }));
            let source = SelectPhysical::Desktop(1).to_view(&output());
            match send {
                None => {
                    assert!(permit.unwrap().was_issued());
                    handle.stage_terminal_view_attempt(tiler_core::world_report::ViewAttempt {
                        operation_id: op.to_owned(),
                        target_output: output(),
                        target_workspace: claim.select_target_workspace.clone().unwrap(),
                        disposition: FrameSetter::Refused,
                        pre: Some(source.clone()),
                        post: Some(source.clone()),
                        baseline: Some(source),
                        attempt_ms: 0,
                        post_member: None,
                    });
                }
                Some(true) => handle.report_send_outcome(
                    op,
                    Some(output().0.as_str()),
                    FrameSetter::Refused,
                    Some(1),
                    Some(1),
                    None,
                    None,
                    None,
                    None,
                ),
                Some(false) => {
                    use crate::workspace_send_effect::{
                        ManagedSendTarget, OwnerRefusalObservation, PreCallDisplayRefusal,
                        SendEffectOutcome,
                    };
                    let target = ManagedSendTarget::bind(
                        4242,
                        7,
                        7,
                        claim.send_source.clone().unwrap(),
                        277,
                        9,
                        op,
                    )
                    .unwrap();
                    let observation = OwnerRefusalObservation {
                        window: target.window().to_owned(),
                        app_generation: 7,
                        space: 1,
                        output: output(),
                    };
                    let refusal =
                        PreCallDisplayRefusal::from_observation(Some(observation), &target);
                    assert!(matches!(refusal, PreCallDisplayRefusal::Observed(_)));
                    handle.report_send_settle(&crate::workspace_send::SendSettle {
                        target,
                        display: "display-a".to_owned(),
                        from: 1,
                        follow: true,
                        outcome: SendEffectOutcome::RefusedProven,
                        setter: FrameSetter::Refused,
                        display_refusal: Some(refusal),
                        follow_view_operation: None,
                        trailing: None,
                        pre_member: None,
                        post_member: None,
                        pre_view: None,
                        post_view: None,
                        baseline: None,
                    });
                }
            }
            assert_eq!(
                lock_shared(&shared).diagnostics.data_dropped_full,
                u64::from(send.is_some())
            );
            assert!(
                handle.has_actuator_reconciliation_pending(),
                "terminal survived ingress"
            );

            let mut carrier = |reject: bool| {
                handle
                    .refresh_publication_read(crate::runtime_types::next_causal_stamp())
                    .unwrap();
                let stop = AtomicBool::new(false);
                if reject {
                    assert!(matches!(
                        inbox.recv(&stop),
                        Some(EngineJob::Observation { .. })
                    ));
                    let clock = Arc::clone(&lock_shared(&shared).clock);
                    *lock_shared(&shared).post_accept_hook.lock().unwrap() =
                        Some(Arc::new(move || {
                            clock.invalidate();
                        }));
                } else {
                    lock_shared(&shared).post_accept_hook.lock().unwrap().take();
                }
                assert!(matches!(
                    inbox.state.lock().unwrap().queue.front(),
                    Some(EngineJob::CreationReceiptReconcile)
                ));
                let job = inbox.recv(&stop).unwrap();
                process_job(job, &mut session, &mut retained, &shared, &inbox, &focus, 8);
                assert_eq!(
                    handle.has_actuator_reconciliation_pending(),
                    reject,
                    "send={send:?}, incorporation={:?}, replies={:?}",
                    session.last_incorporation,
                    lock_shared(&shared).diagnostics.core_replies,
                );
            };
            carrier(true);
            carrier(false);
            assert!(
                session
                    .engine_mut()
                    .retained_transfers()
                    .iter()
                    .all(|row| row.operation_id != op)
            );
        }
    }

    #[test]
    fn unchanged_native_read_reconciles_unknown_send_without_an_input_or_app_report() {
        let native = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&native), retained_send_subject());
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &native,
        );
        let handle = release_handle(&shared, &inbox, &focus_queue);
        let early = crate::runtime_types::next_causal_stamp();
        assert!(handle.refresh_publication_read(early).is_none());
        lock_shared(&shared)
            .select_actuator
            .send_unknown("op-unknown");
        // The first read began before the settle and cannot release the
        // no-row barrier, even though delivery is late.
        for (started, remains_pending) in [
            (early, true),
            (crate::runtime_types::next_causal_stamp(), false),
        ] {
            let clock = lock_shared(&shared).clock.get();
            let publication = handle
                .refresh_publication_read(started)
                .expect("owed reread publishes");
            assert_eq!(publication.begun, started);
            {
                let guard = lock_shared(&shared);
                assert_eq!(guard.clock.get(), clock);
                assert!(Arc::ptr_eq(guard.native_context.as_ref().unwrap(), &native));
            }
            assert_eq!(
                inbox.state.lock().unwrap().queue.len(),
                1,
                "reread schedules commandless reconciliation"
            );
            let job = inbox.recv(&AtomicBool::new(false)).unwrap();
            assert!(matches!(job, EngineJob::CreationReceiptReconcile));
            process_job(
                job,
                &mut session,
                &mut retained,
                &shared,
                &inbox,
                &focus_queue,
                8,
            );
            assert_eq!(
                handle.has_actuator_reconciliation_pending(),
                remains_pending
            );
        }
        assert!(
            handle
                .refresh_publication_read(crate::runtime_types::next_causal_stamp())
                .is_none(),
            "recovery disarms after the covering report incorporates"
        );
    }
    #[test]
    fn same_op_reply_neither_wakes_nor_releases_parked_select() {
        // Parked refresh contract, real dispatch path: a guard-parked
        // select is not pin-stale reconciliation (no owed reread), a
        // same-op commandless reply refreshes/prunes parked
        // descriptors without waking or releasing them, and only the
        // explicit host-edge resume moves the descriptor to the queue.
        let native = ctx();
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(Arc::clone(&native), retained_send_subject());
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &native,
        );
        assert_fixture_admitted(&session, &retained);
        let handle = release_handle(&shared, &inbox, &focus_queue);
        handle_select_action_with(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
            ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 }),
            true,
        );
        let claimed = lock_shared(&shared)
            .select_pending
            .pop_front()
            .expect("away select stores its operation");
        let op = claimed.operation_id.clone().expect("operation rides");
        assert!(
            handle.take_select_claim_pending(),
            "publication wake consumed at the drain site"
        );
        let permit = handle
            .select_issue_permit(&claimed)
            .expect("prepared permit");
        assert!(handle.park_select_claim(claimed, &permit));
        assert!(
            !handle.has_actuator_reconciliation_pending(),
            "guard park is not owed reconciliation: no refresh cycle"
        );
        assert!(!handle.take_select_claim_pending());
        // Same-op commandless reply through the production consume
        // hook (refresh_select_claims): binds/prunes, never wakes.
        bootstrap_observation(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            &native,
        );
        assert!(
            lock_shared(&shared).select_actuator.has_parked(),
            "parked descriptor survives the same-op reply"
        );
        assert!(
            !handle.take_select_claim_pending(),
            "same-op reply does not rearm a parked claim"
        );
        assert!(
            handle.claim_select_for_drain().is_none(),
            "parked claim stays out of the drain after the reply"
        );
        assert!(handle.resume_parked_selects(), "explicit resume releases");
        assert!(!lock_shared(&shared).select_actuator.has_parked());
        let queued = lock_shared(&shared).select_pending.clone();
        assert_eq!(queued.len(), 1, "resumed descriptor queued exactly once");
        assert_eq!(queued[0].operation_id.as_deref(), Some(op.as_str()));
    }

    #[test]
    fn select_admission_straddling_session_discard_cannot_store_a_claim() {
        let (_, _, shared, inbox, focus_queue) = harness(ctx(), retained_send_subject());
        let handle = release_handle(&shared, &inbox, &focus_queue);
        let epoch = lock_shared(&shared).select_actuator.discard_epoch();
        handle.discard_select_pending();

        // The command reply arrived after the session boundary, before the
        // command stores its descriptor. Drop both its descriptor and grant.
        let output = output();
        let mut late = ClaimedSelect::tap(InputSemanticAction::WorkspaceSelect { index: 2 });
        late.select_target_output = Some(output.0.clone());
        lock_shared(&shared).select_actuator.project_outputs(
            &[(
                output.clone(),
                "op-1".to_owned(),
                "ws-2".to_owned(),
                Some(1),
            )],
            0,
            None,
        );
        store_select_claim_at_epoch(&shared, late, Some("op-1"), Some(epoch));
        assert!(!handle.take_select_claim_pending());
        assert!(handle.claim_select_for_drain().is_none());
        assert!(
            lock_shared(&shared)
                .select_actuator
                .authorized_for("op-1", &output.0)
                .is_none()
        );
    }

    /// A creation reconcile that lands after topology
    /// invalidation (native mode, no published native context) must never
    /// fall back to a Synthetic dispatch, whose skeleton build would drain
    /// the pending receipt against `space: 0` truth. The receipt lane and
    /// the shared pending hint stay armed until a genuine native context
    /// republishes and a native reconcile carries the receipt.
    #[test]
    fn creation_receipt_reconcile_without_native_context_keeps_receipt_pending() {
        let (mut session, mut retained, shared, inbox, focus_queue) =
            harness(ctx(), retained_occupied_trailing());
        // The unconditional pending lane (unchanged Accepted leg), armed
        // exactly as the NativeCreation settle arms the shared hint.
        let wake = session.queue_creation_receipt(
            &crate::world_runtime::DispatchContext::native(ctx()),
            crate::runtime_types::CreationWitness::acquired_now(),
            "op-receipt-stranded",
            "ws-3",
            output(),
            FrameSetter::Accepted,
            &[1, 277],
            &[1, 277],
            None,
            crate::input_eligibility::now_ms(),
        );
        assert!(wake && session.has_pending_creations());
        lock_shared(&shared).creation_receipt_pending = true;

        // Topology invalidation clears the published context and its
        // publication while the receipt is still owed.
        {
            let mut guard = lock_shared(&shared);
            guard.native_context = None;
            guard.native_publication = None;
        }
        let revision_before = session.engine_mut().state_revision();
        process_job(
            EngineJob::CreationReceiptReconcile,
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert!(
            session.has_pending_creations(),
            "invalidated native reconcile must not drain the receipt into a synthetic report"
        );
        assert!(
            lock_shared(&shared).creation_receipt_pending,
            "pending hint stays armed so republication queues the covering reconcile"
        );
        assert_eq!(
            session.engine_mut().state_revision(),
            revision_before,
            "no report is dispatched without a native context"
        );

        // Republication recovers: the next reconcile runs against a real
        // native context and its build drains the stranded receipt.
        lock_shared(&shared).native_context = Some(ctx());
        process_job(
            EngineJob::CreationReceiptReconcile,
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            8,
        );
        assert!(
            !session.has_pending_creations(),
            "republished native context drains the stranded receipt"
        );
    }
}

#[cfg(test)]
mod drag_gesture_handoff_tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    use std::time::Instant;

    use tiler_core::directional::{OutputId, WorkspaceId};
    use tiler_core::geometry::Rect;
    use tiler_core::gesture::GesturePhase;
    use tiler_core::session::DomainKey;
    use tiler_core::size_hints::WindowSizeHints;

    use crate::config::ProbeModifier;
    use crate::drag_drop::{DragFences, DragOptions, PreviewOutcome};
    use crate::drag_session::{DragSession, PressOwner, gesture_ingress};
    use crate::focus_route::FocusRoute;
    use crate::runtime::Shared;
    use crate::runtime_core::{RetainedApp, RetainedCore};
    use crate::runtime_types::{NativeContext, NativeDomain, ObservedWindow, window_id};
    use crate::world_runtime::WorldSession;
    use crate::world_sequencer::ObservationClock;

    const UUID_1: &str = "A1B2C3D4-E5F6-47A8-B9C0-D1E2F3A4B5C6";

    fn output() -> OutputId {
        OutputId(crate::topology::output_key(1))
    }

    fn domain_key() -> DomainKey {
        DomainKey {
            output: output(),
            workspace: WorkspaceId(crate::topology::workspace_key(11)),
        }
    }

    fn ctx_current() -> Arc<NativeContext> {
        Arc::new(NativeContext {
            revision: 9,
            domains: vec![NativeDomain {
                cg_id: 1,
                uuid: Some(UUID_1.to_owned()),
                output: output(),
                workspace: WorkspaceId(crate::topology::workspace_key(11)),
                space: 11,
                current: true,
                readable: true,
                bounds: Rect {
                    x: 0,
                    y: 0,
                    w: 1200,
                    h: 800,
                },
                visible: Rect {
                    x: 0,
                    y: 0,
                    w: 1200,
                    h: 800,
                },
            }],
            skipped: Vec::new(),
            detached_spaces: std::collections::BTreeMap::new(),
        })
    }

    fn observed_a() -> ObservedWindow {
        ObservedWindow {
            wid: 7,
            x: 100,
            y: 100,
            w: 400,
            h: 300,
            floating: false,
            fullscreen: false,
            hints: WindowSizeHints::none(),
        }
    }

    fn observed_b() -> ObservedWindow {
        ObservedWindow {
            wid: 9,
            x: 0,
            y: 400,
            w: 400,
            h: 300,
            floating: false,
            fullscreen: false,
            hints: WindowSizeHints::none(),
        }
    }

    fn retained_two_windows() -> RetainedCore {
        let window_a = observed_a();
        let window_b = observed_b();
        let mut retained = RetainedCore::default();
        retained.apps.insert(
            4242,
            RetainedApp {
                generation: 1,
                seq_last: 1,
                cmd_counter: 0,
                windows: vec![window_a],
                focused_wid: Some(7),
                roster: std::collections::BTreeMap::from([(
                    7,
                    crate::runtime_core::RosterEntry {
                        observed: Some(window_a),
                        spaces: vec![11],
                        fullscreen_meta: false,
                        detached_membership: None,
                        minimized_meta: false,
                        hidden_meta: false,
                        excluded: None,
                        role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
                        subrole: Some(crate::classifier::SUBROLE_STANDARD.to_owned()),
                        modal: Some(false),
                        resizable: Some(true),
                        layer: Some(0),
                        app_id: Some("com.example.app".to_owned()),
                        activation_policy: Some(
                            tiler_core::world_report::ActivationPolicy::Regular,
                        ),
                    },
                )]),
                roster_incomplete: false,
                roster_cause: String::new(),
            },
        );
        retained.apps.insert(
            4243,
            RetainedApp {
                generation: 1,
                seq_last: 1,
                cmd_counter: 0,
                windows: vec![window_b],
                focused_wid: None,
                roster: std::collections::BTreeMap::from([(
                    9,
                    crate::runtime_core::RosterEntry {
                        observed: Some(window_b),
                        spaces: vec![11],
                        fullscreen_meta: false,
                        detached_membership: None,
                        minimized_meta: false,
                        hidden_meta: false,
                        excluded: None,
                        role: Some(crate::classifier::ROLE_WINDOW.to_owned()),
                        subrole: Some(crate::classifier::SUBROLE_STANDARD.to_owned()),
                        modal: Some(false),
                        resizable: Some(true),
                        layer: Some(0),
                        app_id: Some("com.example.app".to_owned()),
                        activation_policy: Some(
                            tiler_core::world_report::ActivationPolicy::Regular,
                        ),
                    },
                )]),
                roster_incomplete: false,
                roster_cause: String::new(),
            },
        );
        retained
            .window_domains
            .insert(window_id(4242, 7), domain_key());
        retained
            .window_domains
            .insert(window_id(4243, 9), domain_key());
        retained.observed_focus = Some(tiler_core::directional::WindowId(window_id(4242, 7)));
        retained.native_revision = 9;
        retained
    }

    fn test_shared(ctx: Arc<NativeContext>) -> Arc<Mutex<Shared>> {
        Arc::new(Mutex::new(Shared {
            config: crate::runtime_types::RuntimeConfig::default(),
            handles_live: 0,
            generation_counter: 0,
            log_counter: 0,
            start: Instant::now(),
            apps: BTreeMap::new(),
            clock: Arc::new(ObservationClock::new()),
            cursor_ack_seq: 0,
            midflight_hook: Mutex::new(None),
            post_accept_hook: Mutex::new(None),
            topology: None,
            display_inputs: None,
            select_wake: None,
            main_wake: None,
            topology_revision: ctx.revision,
            native_context: Some(Arc::clone(&ctx)),
            native_publication: None,
            creation_receipt_pending: false,
            native_cell: crate::runtime_shared::NativeContextCell::new(),
            select_pending: VecDeque::new(),
            select_busy: false,
            select_claim_pending: false,
            select_actuator: Default::default(),
            selection_focus_pending: None,
            discarded_focus_feedback: None,
            engine_inbox: None,
            arrival_captures: std::collections::BTreeMap::new(),
            selection_focus_floor_seq: 0,
            close_focus_current: None,
            focus_evidence: None,
            zombies: Vec::new(),
            engine_handle: None,
            input_handle: None,
            logger_handle: None,
            input_thread: None,
            terminal: None,
            admission_closed: false,
            stop_engine: Arc::new(AtomicBool::new(false)),
            stop_input: Arc::new(AtomicBool::new(false)),
            log_tx: None,
            diagnostics: crate::runtime_types::RuntimeDiagnostics::default(),
            log: std::collections::VecDeque::new(),
            last_desired: Vec::new(),
            test_wake: None,
            test_seq: 0,
            last_geometry_key: None,
            last_presentation: crate::runtime::empty_world_presentation_v4(),
            last_pager_bindings: Vec::new(),
            last_workspace_desires: Vec::new(),
            last_detached_currents: Vec::new(),
            last_reply_revision: 0,
            last_reply_observation_seq: 0,
            last_occupancy_capture: None,
            indicator_capture_seq: 0,
            last_native_creations: Vec::new(),
            last_core_generation: String::new(),
            indicator_revision: 0,
            presentation_style: crate::active_border::PresentationStylePx::default(),
            gesture_settlement: None,
            gesture_settlement_seq: 0,
        }))
    }

    type Harness = (
        WorldSession,
        RetainedCore,
        Arc<Mutex<Shared>>,
        Arc<Inbox>,
        Arc<Mutex<Vec<FocusRequest>>>,
    );

    struct CollectSink {
        events: Mutex<Vec<crate::runtime_log::LogEvent>>,
    }

    impl crate::runtime_log::LogSink for CollectSink {
        fn write(&self, event: &crate::runtime_log::LogEvent) {
            self.events.lock().expect("sink").push(event.clone());
        }
    }

    #[test]
    #[ignore]
    fn enabled_shared_join_smoke_through_async_sink() {
        // Enabled-only (`TILER_MACOS_STAGE_TIMING=1`, run explicitly so the
        // default suite stays untraced): end-to-end join through the real
        // shared registries plus the real bounded async sink, with no native
        // calls. A worker thread notes all three maps (the production write
        // side); the main thread joins them (the engine-feedback plus
        // main-lane read side), emits bind/settle/lane-split records through
        // `emit`, and asserts the async sink observes machine-parseable
        // lines joining on one trace with input-to-feedback-arrival totals.
        // Durations mix measured clock deltas with synthetic lane counters
        // (labelled below), never native work.
        if !crate::stage_timing::enabled() {
            eprintln!("skipped without TILER_MACOS_STAGE_TIMING=1");
            return;
        }
        let ctx = ctx_current();
        let shared = test_shared(ctx);
        let sink = Arc::new(CollectSink {
            events: Mutex::new(Vec::new()),
        });
        let (tx, logger_handle) = crate::runtime_log::spawn_logger(
            Arc::clone(&sink) as Arc<dyn crate::runtime_log::LogSink>,
            256,
        );
        lock_shared(&shared).log_tx = Some(tx);
        let t0_us = crate::stage_timing::now_us();
        std::thread::spawn(move || {
            crate::stage_timing::note_op(11, 9001, t0_us);
            crate::stage_timing::note_cmd(4242, 1, 31, 9001, t0_us);
            crate::stage_timing::note_focus(4242, 1, 41, 9001, t0_us);
        })
        .join()
        .expect("notes join");
        let (_, op_t0, _) = crate::stage_timing::trace_for_op(11).expect("op join");
        let (_, cmd_t0, _) = crate::stage_timing::trace_for_cmd(4242, 1, 31).expect("cmd join");
        let (_, focus_t0, _) =
            crate::stage_timing::trace_for_focus(4242, 1, 41).expect("focus join");
        assert_eq!(
            (op_t0, cmd_t0, focus_t0),
            (t0_us, t0_us, t0_us),
            "shared maps reuse the intake origin across threads"
        );
        crate::stage_timing::record(
            &shared,
            9001,
            crate::stage_timing::stage::OP_BIND,
            "select",
            11,
        );
        crate::stage_timing::record_for(
            &shared,
            4242,
            1,
            31,
            crate::stage_timing::stage::FRAME_BIND,
            "frame",
            9001,
        );
        crate::stage_timing::record_for(
            &shared,
            4242,
            1,
            41,
            crate::stage_timing::stage::FOCUS_BIND,
            "focus",
            9001,
        );
        // Intake-to-report stages under the SAME trace with the real
        // action-class token (schema/join exercise only: synthetic stage
        // times below are not comparable to the real elapsed totals).
        // One class (`focus-step`) is sufficient for the join.
        for (stage, us) in [
            (crate::stage_timing::stage::INTAKE, 0),
            (crate::stage_timing::stage::INPUT_MAP, 17),
            (crate::stage_timing::stage::QUEUE, 23),
            (crate::stage_timing::stage::REPORT, 31),
        ] {
            crate::stage_timing::record(&shared, 9001, stage, "focus-step", us);
        }
        // Worker apply + post-batch observe under the command identity
        // (synthetic durations, same join exercise), plus the readback
        // total under the trace.
        crate::stage_timing::record_for(
            &shared,
            4242,
            1,
            31,
            crate::stage_timing::stage::FRAME_APPLY,
            "applied",
            180,
        );
        crate::stage_timing::record_for(
            &shared,
            4242,
            1,
            31,
            crate::stage_timing::stage::OBSERVE,
            "snapshot",
            90,
        );
        crate::stage_timing::record(
            &shared,
            9001,
            crate::stage_timing::stage::READBACK_TOTAL,
            "snapshot",
            310,
        );
        // Honest completion classes with measured input-to-feedback-arrival
        // totals (synthetic workload, real clock): settle ref is the trace,
        // count is origin-to-settle.
        let settle_us = crate::stage_timing::now_us().saturating_sub(t0_us);
        crate::stage_timing::record(
            &shared,
            9001,
            crate::stage_timing::stage::FRAME_SETTLE,
            "applied",
            settle_us,
        );
        crate::stage_timing::record(
            &shared,
            9001,
            crate::stage_timing::stage::FOCUS_SETTLE,
            "applied",
            settle_us,
        );
        crate::stage_timing::record(
            &shared,
            9001,
            crate::stage_timing::stage::OP_SETTLE,
            "view-staged",
            settle_us,
        );
        // Select-lane split under the same trace (synthetic counters, no
        // native calls): accumulation plus the lane exec record.
        crate::stage_timing::emit_native_agg_for_trace(
            &shared,
            9001,
            crate::stage_timing::NativeTimingSummary {
                ax_read_us: 120,
                ax_read_n: 2,
                wait_us: [0, 0, 0, 400],
                wait_n: [0, 0, 0, 1],
                ..Default::default()
            },
        );
        crate::stage_timing::record(
            &shared,
            9001,
            crate::stage_timing::stage::LANE_EXEC,
            "select-exec",
            520,
        );
        lock_shared(&shared).log_tx = None;
        logger_handle.join().expect("logger joins");
        let events = sink.events.lock().expect("sink").clone();
        assert!(
            events.len() >= 16,
            "sink observes every emitted record, got {}",
            events.len()
        );
        let mut kinds = std::collections::BTreeSet::new();
        for event in &events {
            let line = crate::stage_timing::format_record(event);
            let parsed = crate::stage_timing::parse_record(&line).expect("sink line parses");
            // Worker-side bind lines join by command identity (ref is the
            // cmd/request id, count carries the trace); every other line
            // joins by trace ref directly.
            if parsed.stage == crate::stage_timing::stage::FRAME_BIND
                || parsed.stage == crate::stage_timing::stage::FOCUS_BIND
                || parsed.stage == crate::stage_timing::stage::FRAME_APPLY
                || parsed.stage == crate::stage_timing::stage::OBSERVE
            {
                assert_eq!((parsed.pid, parsed.generation), (4242, 1));
                if parsed.stage == crate::stage_timing::stage::FRAME_BIND
                    || parsed.stage == crate::stage_timing::stage::FOCUS_BIND
                {
                    assert_eq!(parsed.count, 9001, "bind maps to the trace: {line}");
                } else {
                    assert_eq!(
                        parsed.ref_id, 31,
                        "worker record keeps cmd identity: {line}"
                    );
                }
            } else {
                assert_eq!(parsed.ref_id, 9001, "line joins the trace: {line}");
            }
            // Intake-to-report stages carry the real action-class token.
            if parsed.stage == crate::stage_timing::stage::INTAKE
                || parsed.stage == crate::stage_timing::stage::INPUT_MAP
                || parsed.stage == crate::stage_timing::stage::QUEUE
                || parsed.stage == crate::stage_timing::stage::REPORT
            {
                assert_eq!(
                    parsed.outcome, "focus-step",
                    "stage names the class: {line}"
                );
            }
            kinds.insert(parsed.stage.clone());
            eprintln!("smoke {line}");
        }
        eprintln!("smoke sample is a schema/join exercise only; stage times are synthetic");
        for want in [
            crate::stage_timing::stage::INTAKE,
            crate::stage_timing::stage::INPUT_MAP,
            crate::stage_timing::stage::QUEUE,
            crate::stage_timing::stage::REPORT,
            crate::stage_timing::stage::OP_BIND,
            crate::stage_timing::stage::FRAME_BIND,
            crate::stage_timing::stage::FOCUS_BIND,
            crate::stage_timing::stage::FRAME_APPLY,
            crate::stage_timing::stage::OBSERVE,
            crate::stage_timing::stage::READBACK_TOTAL,
            crate::stage_timing::stage::FRAME_SETTLE,
            crate::stage_timing::stage::FOCUS_SETTLE,
            crate::stage_timing::stage::OP_SETTLE,
            crate::stage_timing::stage::NATIVE_AX,
            crate::stage_timing::stage::NATIVE_WAIT,
            crate::stage_timing::stage::NATIVE_WAIT_N,
            crate::stage_timing::stage::LANE_EXEC,
        ] {
            assert!(kinds.contains(want), "sink observes {want}");
        }
    }

    fn harness() -> Harness {
        let ctx = ctx_current();
        let shared = test_shared(ctx);
        // The session must share the submitter watermark clock (the
        // production route): invalidating input and the dispatch ticket
        // stamp the SAME current mark, or every reply refuses as stale.
        let clock = Arc::clone(&lock_shared(&shared).clock);
        (
            WorldSession::new(true, FocusRoute::Slps, clock, &[]),
            retained_two_windows(),
            shared,
            Arc::new(Inbox::new(16)),
            Arc::new(Mutex::new(Vec::new())),
        )
    }

    /// Fixture admission gate: the genuine handshake binds the session
    /// (adapter-native incarnation, production macOS caps, minted
    /// generation) and both handbuilt rosters carry explicit native-shaped
    /// ordinary raw facts homed to space-11. A report `Accepted` alone
    /// never proves admission; the caller must also observe the Controlled
    /// row (preview `Show` slot or committed terminal below).
    fn assert_fixture_admitted(session: &WorldSession, retained: &RetainedCore) {
        assert!(session.connection_bound(), "genuine handshake binds");
        assert!(
            session.incarnation().starts_with("macos-"),
            "bound incarnation is adapter-native"
        );
        assert!(
            crate::world_connection::macos_capabilities().host_owned,
            "macOS Spaces stay host-owned"
        );
        assert!(
            !session.sequencer().bound_generation().is_empty(),
            "handshake mints a bound generation"
        );
        for (pid, wid) in [(4242u32, 7u32), (4243u32, 9u32)] {
            let app = retained.apps.get(&pid).expect("fixture app retained");
            let entry = app.roster.get(&wid).expect("fixture roster row retained");
            assert_eq!(entry.spaces, vec![11], "fixture row homed to space-11");
            assert_eq!(entry.role.as_deref(), Some(crate::classifier::ROLE_WINDOW));
            assert_eq!(
                entry.subrole.as_deref(),
                Some(crate::classifier::SUBROLE_STANDARD)
            );
            assert!(!app.roster_incomplete, "fixture holds nothing");
        }
    }

    fn fences_ok() -> DragFences {
        DragFences {
            enabled: true,
            session_unlocked: true,
            secure_input_active: false,
            scope_allowed: true,
            fullscreen_active: false,
            revision_fresh: true,
            focus_matches: true,
        }
    }

    const CONTROL_FLAGS: u64 = 0x0004_0000;

    fn press_owner() -> PressOwner {
        PressOwner {
            pid: 4242,
            wid: 7,
            window: window_id(4242, 7),
            fullscreen: false,
            revision: 9,
            start_frame: Rect {
                x: 100,
                y: 100,
                w: 400,
                h: 300,
            },
        }
    }

    fn down_hit(x: i32, y: i32) -> crate::ffi::DragMouseHit {
        crate::ffi::DragMouseHit {
            kind: crate::ffi::DragMouseKind::Down,
            x,
            y,
            flags: CONTROL_FLAGS,
        }
    }

    fn arm(session: &DragSession) {
        match session.on_down(down_hit(300, 250), &Ok(press_owner()), fences_ok()) {
            crate::drag_session::HitIntent::Down(crate::drag_session::Downcome::Armed {
                window,
            }) => {
                assert_eq!(window, "4242_7");
            }
            other => panic!("press must arm, got {other:?}"),
        }
    }

    /// Mirror the product submit bump: each gesture ingress is invalidating
    /// input, so the ticket stamps the bumped watermark.
    fn submit(
        session: &mut WorldSession,
        retained: &mut RetainedCore,
        shared: &Arc<Mutex<Shared>>,
        inbox: &Arc<Inbox>,
        focus_queue: &Arc<Mutex<Vec<FocusRequest>>>,
        ingress: tiler_core::gesture::GestureIngress,
        press_revision: Option<u64>,
    ) -> DragGestureReply {
        crate::runtime_shared::invalidate_clock(shared);
        handle_drag_gesture(
            session,
            retained,
            shared,
            inbox,
            focus_queue,
            8,
            ingress,
            press_revision,
        )
    }

    #[test]
    fn gesture_start_binds_then_update_previews_core_slot() {
        let (mut session, mut retained, shared, inbox, focus_queue) = harness();
        // Fixture admission precedes the gesture: Accepted alone never
        // proves it; the Controlled row (preview Show slot below) does.
        assert_fixture_admitted(&session, &retained);
        let drag = DragSession::new(DragOptions::default(), ProbeModifier::Ctrl);
        arm(&drag);
        // Started binds only: no overlay at the down point itself.
        let started = drag.start_ingress().expect("armed gesture offers Started");
        assert_eq!(started.phase, GesturePhase::Started);
        let reply = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            started,
            Some(9),
        );
        assert!(matches!(
            reply.preview,
            PreviewOutcome::HideTransient { .. }
        ));
        assert!(reply.settled.is_none(), "start never settles");
        // Moved sample resolves the core insertion slot through the SAME
        // gesture lifecycle the offline harness traverses.
        match drag.on_drag(10, 450, fences_ok()) {
            crate::drag_session::HitIntent::Sample(
                crate::drag_session::SampleIntent::Preview { ingress },
            ) => {
                assert_eq!(ingress.phase, GesturePhase::Updated);
                let reply = submit(
                    &mut session,
                    &mut retained,
                    &shared,
                    &inbox,
                    &focus_queue,
                    ingress,
                    Some(9),
                );
                match reply.preview {
                    PreviewOutcome::Show { rect, target, .. } => {
                        assert!(rect.w > 0 && rect.h > 0, "slot rect is real geometry");
                        assert_eq!(target.0, "4243_9", "core-resolved neighbor, never a guess");
                        assert_ne!(target.0, "4242_7", "target is never the mover");
                        drag.note_preview(&PreviewOutcome::Show {
                            rect,
                            hover_prior: None,
                            target: target.clone(),
                        });
                        // Above-target carrier order verifies against the
                        // fake window-server order (carrier above target).
                        let overlay = drag.overlay_for(rect);
                        match overlay {
                            crate::drag_drop::DragOverlay::ShowFillAbove { ordering, .. } => {
                                assert_eq!(ordering, crate::drag_drop::DragOrdering::AboveTarget);
                            }
                            other => panic!("preview must show above, got {other:?}"),
                        }
                        assert!(
                            crate::drag_session::carrier_above_verified(&[55, 9, 7], 55, 9),
                            "carrier above the joined target"
                        );
                    }
                    other => panic!("moved pointer must resolve a slot, got {other:?}"),
                }
                assert!(reply.settled.is_none(), "update never settles");
                let latest = session.sequencer().last_reply().expect("accepted preview");
                let id = latest.drag_preview.as_ref().expect("retained slot").id;
                assert!(matches!(
                    crate::world_runtime::map_gesture_preview(&latest, id + 1),
                    PreviewOutcome::HideTransient { .. }
                ));
            }
            other => panic!("moved sample must preview, got {other:?}"),
        }
        assert!(drag.active());
    }

    #[test]
    fn gesture_release_commits_once_and_replay_stays_dead() {
        gesture_release_journey(false);
    }

    #[test]
    fn gesture_release_settles_from_later_accepted_report_without_gesture_ticket() {
        gesture_release_journey(true);
    }

    fn gesture_release_journey(skip_issuing_reply: bool) {
        let (mut session, mut retained, shared, inbox, focus_queue) = harness();
        assert_fixture_admitted(&session, &retained);
        let drag = DragSession::new(DragOptions::default(), ProbeModifier::Ctrl);
        arm(&drag);
        let started = drag.start_ingress().expect("Started");
        let _ = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            started,
            Some(9),
        );
        match drag.on_drag(10, 450, fences_ok()) {
            crate::drag_session::HitIntent::Sample(
                crate::drag_session::SampleIntent::Preview { ingress },
            ) => {
                let _ = submit(
                    &mut session,
                    &mut retained,
                    &shared,
                    &inbox,
                    &focus_queue,
                    ingress,
                    Some(9),
                );
            }
            other => panic!("preview expected, got {other:?}"),
        }
        // Native post-gesture observation: the window server moved the
        // window with the gesture (same size, new origin), exactly like the
        // live AX readback the release intent derives from.
        retained.apps.get_mut(&4242).expect("mover").windows[0].x = 100;
        retained.apps.get_mut(&4242).expect("mover").windows[0].y = 400;
        let (ingress, press_revision) = match drag.on_up(10, 450) {
            crate::drag_session::HitIntent::Release(crate::drag_session::ReleaseIntent::Drop {
                ingress,
                press_revision,
            }) => (ingress, press_revision),
            other => panic!("release must drop, got {other:?}"),
        };
        assert_eq!(press_revision, 9);
        if skip_issuing_reply {
            let clock = Arc::clone(&lock_shared(&shared).clock);
            *lock_shared(&shared)
                .midflight_hook
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = Some(Arc::new(move || {
                clock.invalidate();
            }));
        }
        let reply = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            ingress.clone(),
            Some(press_revision),
        );
        if skip_issuing_reply {
            assert!(reply.settled.is_none(), "the issuing reply did not apply");
            assert!(lock_shared(&shared).gesture_settlement.is_none());
            *lock_shared(&shared)
                .midflight_hook
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = None;
            for _ in 0..2 {
                let context = dispatch_context(&shared, &session);
                assert!(matches!(
                    crate::world_dispatch::dispatch_report(
                        &mut session,
                        &mut retained,
                        &shared,
                        &inbox,
                        &focus_queue,
                        8,
                        context,
                        Vec::new(),
                        None,
                        None,
                        false,
                        "reconcile",
                        0,
                        0,
                        0,
                    ),
                    crate::world_dispatch::DispatchVerdict::Applied { .. }
                ));
                let guard = lock_shared(&shared);
                let settled = guard.gesture_settlement.expect("retained terminal");
                assert_eq!(settled.id, ingress.id);
                assert!(settled.committed, "a moved release commits");
                assert_eq!(guard.gesture_settlement_seq, 1, "redelivery is inert");
            }
        } else {
            let settled = reply.settled.expect("release incorporates a terminal");
            assert!(settled.committed, "a moved release commits");
        }
        // Exactly-once main-side: the trailing release ignores.
        assert!(matches!(
            drag.on_up(10, 450),
            crate::drag_session::HitIntent::Release(crate::drag_session::ReleaseIntent::Ignore)
        ));
        // Replay of the same terminal never commits again (at-most-once by
        // stable gesture id).
        let replay = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            ingress,
            Some(press_revision),
        );
        assert!(
            replay.settled.is_none(),
            "a resubmitted release never re-settles: at-most-once by stable gesture id ({:?})",
            replay.settled
        );
        assert!(matches!(
            replay.preview,
            PreviewOutcome::HideTransient { .. }
        ));
    }

    #[test]
    fn gesture_cancel_clears_without_commit() {
        let (mut session, mut retained, shared, inbox, focus_queue) = harness();
        let drag = DragSession::new(DragOptions::default(), ProbeModifier::Ctrl);
        arm(&drag);
        let started = drag.start_ingress().expect("Started");
        let _ = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            started,
            Some(9),
        );
        let cancelled = drag.on_escape().expect("Escape cancels the held gesture");
        assert_eq!(cancelled.phase, GesturePhase::Cancelled);
        let reply = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            cancelled,
            None,
        );
        if let Some(settled) = reply.settled {
            assert!(!settled.committed, "cancel clears with no commit");
        }
        assert!(!drag.active());
        assert!(matches!(
            drag.on_up(10, 450),
            crate::drag_session::HitIntent::Release(crate::drag_session::ReleaseIntent::Ignore)
        ));
    }

    #[test]
    fn stale_press_hidden_domain_and_unknown_window_cancel_dead() {
        let (mut session, mut retained, shared, inbox, focus_queue) = harness();
        let drag = DragSession::new(DragOptions::default(), ProbeModifier::Ctrl);
        arm(&drag);
        let started = drag.start_ingress().expect("Started");
        // Drifted press revision refuses stale before dispatch (never a
        // late commit, never a replay).
        let stale = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            started.clone(),
            Some(8),
        );
        assert!(matches!(stale.preview, PreviewOutcome::CancelDead { .. }));
        assert!(stale.settled.is_none());
        // Hidden-domain subject cancels dead: the current Space proof is
        // valid and current, never a guessed target.
        let mut hidden_ctx = (*ctx_current()).clone();
        hidden_ctx.domains[0].current = false;
        let hidden_shared = test_shared(Arc::new(hidden_ctx));
        let hidden = submit(
            &mut session,
            &mut retained,
            &hidden_shared,
            &inbox,
            &focus_queue,
            started,
            Some(9),
        );
        assert!(matches!(
            hidden.preview,
            PreviewOutcome::CancelDead {
                reason: "hidden-domain"
            }
        ));
        assert!(hidden.settled.is_none());
        // Unknown window cancels dead without touching the core.
        let unknown = gesture_ingress(
            999,
            "9999_1",
            GesturePhase::Updated,
            Some((10, 450)),
            (300, 250),
            Rect {
                x: 100,
                y: 100,
                w: 400,
                h: 300,
            },
        );
        let reply = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            unknown,
            Some(9),
        );
        assert!(matches!(
            reply.preview,
            PreviewOutcome::CancelDead {
                reason: "unknown-window"
            }
        ));
        assert!(reply.settled.is_none());
    }

    #[test]
    fn stale_watermark_suppresses_preview_and_new_generation_refuses() {
        let (mut session, mut retained, shared, inbox, focus_queue) = harness();
        let drag = DragSession::new(DragOptions::default(), ProbeModifier::Ctrl);
        arm(&drag);
        let started = drag.start_ingress().expect("Started");
        let _ = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            started,
            Some(9),
        );
        // Racing input lands mid-flight: the in-flight preview refuses as
        // stale-observation and actuates nothing (no slot, no commit).
        let clock = Arc::clone(&lock_shared(&shared).clock);
        *lock_shared(&shared)
            .midflight_hook
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(Arc::new(move || {
            clock.invalidate();
        }));
        let ingress = match drag.on_drag(10, 450, fences_ok()) {
            crate::drag_session::HitIntent::Sample(
                crate::drag_session::SampleIntent::Preview { ingress },
            ) => ingress,
            other => panic!("preview expected, got {other:?}"),
        };
        let stale = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            ingress,
            Some(9),
        );
        assert!(
            matches!(stale.preview, PreviewOutcome::HideTransient { .. }),
            "stale preview hides, never shows a stale slot"
        );
        assert!(stale.settled.is_none());
        *lock_shared(&shared)
            .midflight_hook
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = None;
        // A new generation refuses without actuation (no late commit on a
        // superseded generation).
        session.sequencer().bind_generation("gen-2");
        let fresh = gesture_ingress(
            4242,
            "4242_7",
            GesturePhase::Updated,
            Some((10, 450)),
            (300, 250),
            Rect {
                x: 100,
                y: 100,
                w: 400,
                h: 300,
            },
        );
        let refused = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            fresh,
            Some(9),
        );
        assert!(refused.settled.is_none(), "new generation settles nothing");
    }

    #[test]
    fn orphan_cancelled_consumes_without_influence_and_new_gesture_binds_clean() {
        let (mut session, mut retained, shared, inbox, focus_queue) = harness();
        assert_fixture_admitted(&session, &retained);
        let frame = Rect {
            x: 100,
            y: 100,
            w: 400,
            h: 300,
        };
        // Started never reached core: the orphan Cancelled for a fresh id
        // consumes its identity and records an uncommitted
        // terminal with no retained session, no slot, and no commit.
        let orphan = gesture_ingress(
            50,
            "4242_7",
            GesturePhase::Cancelled,
            Some((300, 250)),
            (300, 250),
            frame,
        );
        let reply = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            orphan.clone(),
            Some(9),
        );
        assert!(
            matches!(reply.preview, PreviewOutcome::HideTransient { .. }),
            "orphan cancel hides, never shows a stale slot"
        );
        match reply.settled {
            Some(settled) => {
                assert_eq!(settled.id, 50);
                assert!(!settled.committed, "orphan cancel never commits");
            }
            None => panic!("orphan cancel records its uncommitted terminal"),
        }
        // Replay of the consumed orphan stays dead with no second terminal.
        let replay = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            orphan,
            Some(9),
        );
        assert!(
            replay.settled.is_none(),
            "a resubmitted cancel never re-settles: at-most-once by stable gesture id ({:?})",
            replay.settled
        );
        assert!(matches!(
            replay.preview,
            PreviewOutcome::HideTransient { .. }
        ));
        // A later real gesture binds clean on a fresh id: no stale preview,
        // commit, or influence from the orphan.
        let started = gesture_ingress(
            51,
            "4242_7",
            GesturePhase::Started,
            Some((300, 250)),
            (300, 250),
            frame,
        );
        let reply = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            started,
            Some(9),
        );
        assert!(
            matches!(reply.preview, PreviewOutcome::HideTransient { .. }),
            "start binds only, never previews"
        );
        assert!(reply.settled.is_none(), "start never settles");
        let updated = gesture_ingress(
            51,
            "4242_7",
            GesturePhase::Updated,
            Some((10, 450)),
            (300, 250),
            frame,
        );
        let reply = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            updated,
            Some(9),
        );
        match reply.preview {
            PreviewOutcome::Show { target, .. } => {
                assert_eq!(target.0, "4243_9", "slot resolves the live neighbor");
            }
            other => panic!("moved sample must preview, got {other:?}"),
        }
        assert!(reply.settled.is_none(), "update never settles");
    }

    #[test]
    fn late_old_terminal_cannot_mutate_newer_gesture_and_capture_releases() {
        let (mut session, mut retained, shared, inbox, focus_queue) = harness();
        assert_fixture_admitted(&session, &retained);
        let frame = Rect {
            x: 100,
            y: 100,
            w: 400,
            h: 300,
        };
        // Old gesture binds and previews its slot.
        let old_started = gesture_ingress(
            61,
            "4242_7",
            GesturePhase::Started,
            Some((300, 250)),
            (300, 250),
            frame,
        );
        let _ = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            old_started,
            Some(9),
        );
        let old_updated = gesture_ingress(
            61,
            "4242_7",
            GesturePhase::Updated,
            Some((10, 450)),
            (300, 250),
            frame,
        );
        let _ = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            old_updated,
            Some(9),
        );
        // A newer gesture supersedes the old session before any old
        // terminal arrives.
        let new_started = gesture_ingress(
            62,
            "4242_7",
            GesturePhase::Started,
            Some((300, 250)),
            (300, 250),
            frame,
        );
        let reply = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            new_started,
            Some(9),
        );
        assert!(
            matches!(reply.preview, PreviewOutcome::HideTransient { .. }),
            "superseding start binds only"
        );
        assert!(reply.settled.is_none(), "superseding start settles nothing");
        // Native post-gesture observation: the window server moved the
        // window with the gesture (same size, new origin).
        retained.apps.get_mut(&4242).expect("mover").windows[0].x = 100;
        retained.apps.get_mut(&4242).expect("mover").windows[0].y = 400;
        // Late terminal for the OLD id while the newer session is
        // retained: held with an uncommitted drain record, never a commit
        // and never a stale slot. The newer session is untouched.
        let late = gesture_ingress(
            61,
            "4242_7",
            GesturePhase::Released,
            Some((10, 450)),
            (300, 250),
            frame,
        );
        let reply = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            late,
            Some(9),
        );
        // A late old press revision is fenced before dispatch (same drift
        // rule as every stale press): no terminal is minted at all, so the
        // late gesture can never commit or actuate.
        assert!(
            reply.settled.is_none(),
            "late old press is refused pre-dispatch: {:?}",
            reply.settled
        );
        assert!(
            matches!(reply.preview, PreviewOutcome::HideTransient { .. }),
            "late old terminal shows no stale slot"
        );
        // The newer gesture still previews its own slot, then commits its
        // own release exactly once.
        let new_updated = gesture_ingress(
            62,
            "4242_7",
            GesturePhase::Updated,
            Some((10, 450)),
            (300, 250),
            frame,
        );
        let reply = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            new_updated,
            Some(9),
        );
        assert!(
            matches!(reply.preview, PreviewOutcome::Show { .. }),
            "newer gesture previews intact after the late old terminal"
        );
        let new_released = gesture_ingress(
            62,
            "4242_7",
            GesturePhase::Released,
            Some((10, 450)),
            (300, 250),
            frame,
        );
        let reply = submit(
            &mut session,
            &mut retained,
            &shared,
            &inbox,
            &focus_queue,
            new_released,
            Some(9),
        );
        let settled = reply.settled.expect("newer release settles its terminal");
        assert!(settled.committed, "newer gesture commits exactly once");
        assert_eq!(settled.id, 62);
        // Main-side capture/carrier release through the production session:
        // Escape clears the capture, the trailing up balances to idle, and
        // a degenerate preview rect hides the carrier instead of rendering.
        let drag = DragSession::new(DragOptions::default(), ProbeModifier::Ctrl);
        arm(&drag);
        assert!(drag.active());
        let cancelled = drag.on_escape().expect("Escape cancels the held gesture");
        assert_eq!(cancelled.phase, GesturePhase::Cancelled);
        assert!(!drag.active(), "cancel releases the single-flight capture");
        assert!(
            matches!(
                drag.on_up(10, 450),
                crate::drag_session::HitIntent::Release(crate::drag_session::ReleaseIntent::Ignore)
            ),
            "post-cancel up balances to idle, never a drop"
        );
        assert!(drag.cancel_ingress().is_none());
        assert!(drag.start_ingress().is_none());
        assert!(
            crate::drag_session::preview_outer_appkit(
                Rect {
                    x: 0,
                    y: 0,
                    w: 0,
                    h: 10,
                },
                Some(900.0)
            )
            .is_none(),
            "degenerate rect hides the carrier"
        );
        assert!(
            !crate::drag_session::carrier_above_verified(&[9, 7], 55, 9),
            "absent carrier never verifies above the target"
        );
    }
}
