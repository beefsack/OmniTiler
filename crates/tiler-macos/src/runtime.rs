#![forbid(unsafe_code)]

//! Phase 1 threading/lifecycle runtime (offline-testable skeleton).
//!
//! Threading contract: the main thread runs AppKit/UI only and never blocks
//! on this runtime; one dedicated engine thread owns a single
//! [`tiler_core::world_engine::WorldEngine`] plus retained native observations; one
//! dedicated input thread owns its input source; one worker thread per
//! observed application owns its AX backend. Native handles are created,
//! used, and destroyed inside their owning thread (see
//! [`crate::runtime_backend`]); no AX object is ever `Send`.
//!
//! Handoffs are typed: [`LifecycleEvent`], [`AxObservation`] and
//! [`InputSemanticAction`] flow in; [`FrameCommand`] flows to app workers
//! through a latest-wins slot (a saturated queue coalesces but never loses
//! the final desired state); [`FocusRequest`] flows out for native dispatch.
//! A dispatch is never verified focus: only a later [`AxObservation`] is
//! truth. Actuation never waits engine-side for AX: the engine thread only
//! overwrites frame slots and never joins workers.
//!
//! Lifecycle: monotonic per-app generations plus per-app observation
//! sequences fence PID reuse and out-of-order delivery; termination marks
//! the app so queued work is dropped and late results are rejected while
//! unaffected apps keep running. Idle is wake-driven (one `Condvar`, no
//! polling); stop admission bypasses the bounded data queue; one global
//! deadline bounds shutdown; only threads proven exited are joined; a panic
//! is never a clean stop; timed-out handles are retained for [`RuntimeHandle::reap`]
//! and block overlapping replacement generations.
//!
//! Reports enter [`tiler_core::world_engine::WorldEngine::handle_report`].
//! Native facts and semantic commands share that stream with gesture ingress;
//! the single-domain constants below are offline skeleton placeholders.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

use crate::runtime_backend::{AxBackendFactory, InputSourceFactory};
use crate::runtime_input::input_main_bound;
use crate::runtime_lifecycle::{LiveHandle, classify_shutdown, join_exited};
pub use crate::runtime_lifecycle::{ReapReport, ShutdownOutcome, ShutdownReport};
use crate::runtime_log::{LogSink, StderrSink, sanitize_backend_reason, spawn_logger};
use crate::runtime_thread::{EngineJob, FocusSlot, FrameSlot, Inbox, engine_main};
use crate::world_sequencer::ObservationClock;

pub use crate::focus_route::FocusRoute;
pub use crate::runtime_types::{
    AX_CALL_TIMEOUT, AxCompletion, AxObservation, ClaimedSelect, DesiredFrame, FocusCommand,
    FocusEvidence, FocusRequest, FrameCommand, InputDirection, InputSemanticAction,
    IntentStoreMode, LifecycleEvent, LifecycleLogEntry, NativeContext, NativeCreationRequest,
    NativeDomain, ObservedWindow, PHASE1_BOUNDS, PHASE1_GAP, PHASE1_GENERATION, PHASE1_OUTER_GAP,
    PHASE1_OUTPUT, PHASE1_OWNER, PHASE1_WORKSPACE, RuntimeConfig, RuntimeDiagnostics,
    ScopedBackendSnapshot, ScopedWindowMeta, SelectPhysical, StartupError, SubmitOutcome,
    TerminateOutcome, TileBinding, TopologyMode, WorkerReadiness, parse_window_id, window_id,
};
pub use crate::scope::{AppScope, ProcessIdentity};
pub use crate::select_actuator::SelectIssuePermit;
pub use crate::topology::TopologySnapshot;
/// Shared fixed-size admission predicate plus hint vector, re-exported so
/// offline tests drive both D1 predicate modes without a core dependency.
pub use tiler_core::size_hints::{FixedSizePredicate, WindowSizeHints};

/// Recoverable failed start: the startup error plus the retained handle
/// and its bounded cleanup report. The handle stays reachable so the
/// caller can [`RuntimeHandle::reap`] timed-out owners instead of leaking
/// them behind the error. No `Debug` derive on the handle is required:
/// this type formats the error and the report only.
pub struct StartFailure {
    pub error: StartupError,
    pub handle: RuntimeHandle,
    pub report: ShutdownReport,
}

impl StartFailure {
    #[must_use]
    pub fn error(&self) -> &StartupError {
        &self.error
    }

    #[must_use]
    pub fn report(&self) -> &ShutdownReport {
        &self.report
    }

    pub fn handle(&self) -> &RuntimeHandle {
        &self.handle
    }

    pub fn into_handle(self) -> RuntimeHandle {
        self.handle
    }
}

impl std::fmt::Debug for StartFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartFailure")
            .field("error", &self.error)
            .field("report", &self.report)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Display for StartFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "runtime start failed: {}", self.error)
    }
}

impl std::error::Error for StartFailure {}

// -- Empty v4 presentation ----------------------------------------------------
// Slice 1: the v4 reply presentation carries no separate legacy shape and no
// `Default`; initial runtime state starts from this explicitly empty value
// (no foreground, revision 0, hidden border/underlay, empty pager) until
// the first accepted reply arrives.
#[must_use]
pub(crate) fn empty_world_presentation_v4() -> tiler_core::world_report::WorldPresentationV4 {
    tiler_core::world_report::WorldPresentationV4 {
        foreground: String::new(),
        rev: 0,
        suspended_output: None,
        border: tiler_core::world_report::BorderPresentationV4 {
            visible: false,
            reason: Some(tiler_core::world_report::BorderHideReasonV4::NoTarget),
            subject: None,
            outsets: None,
            width: None,
            radius: None,
            witness: None,
        },
        underlay: tiler_core::world_presentation::PresentationUnderlay::default(),
        pager: Vec::new(),
    }
}

// -- Scoped observations -------------------------------------------------------

/// Revision-tagged scoped observation for native topology mode. `windows`
/// must already be routed to the current display domain (only exactly-homed
/// current-user-Space windows); `revision` must equal the current snapshot
/// fingerprint or the submission fences stale. Focus travels with its global
/// truth evidence: `frontmost_pid` (workspace frontmost), `ax_focus` (AX
/// focused PID plus window), and `cg_owned` (CG owner join for the focused
/// window). The runtime promotes `focused_wid` to observed truth only when
/// all three agree (see [`crate::focus_route::global_focus_agrees`]).
///
/// `meta` carries each window's live Space membership, without which the
/// engine cannot home the window: Space is never inferred from geometry,
/// so windows without membership evidence omit (never actuate, never
/// close).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedObservation {
    pub pid: u32,
    pub generation: u64,
    pub seq: u64,
    pub windows: Vec<ObservedWindow>,
    pub focused_wid: Option<u32>,
    pub revision: u64,
    pub frontmost_pid: Option<u32>,
    pub ax_focus: Option<(u32, Option<u32>)>,
    pub cg_owned: bool,
    pub meta: Vec<ScopedWindowMeta>,
    /// Fresh CG liveness oracle attested by the submitter: `true` only on
    /// a fresh complete window-server read alongside the AX legs; `false`
    /// is explicit unreadable (unknown, never absence).
    pub cg_complete: bool,
    /// Owner wids in that fresh complete CG list (sorted); empty with
    /// `true` proves absence, empty with `false` claims nothing.
    pub cg_owner_wids: Vec<u32>,
}

// -- Shared lifecycle state ----------------------------------------------------
// The single shared cell plus its lock/clock/log helpers live in
// [`crate::runtime_shared`] (re-exported here so every existing
// `crate::runtime::{Shared, ...}` path keeps working); per-app lifetime
// admission lives in [`crate::runtime_apps`].
pub use crate::runtime_core::EngineFactsRead;
pub use crate::runtime_core::EngineManagedFacts;
pub(crate) use crate::runtime_shared::{
    AppliedGeometryKey, DeferredSelectionFocus, FocusBaselines, Shared, emit, engine_alive,
    invalidate_clock, lock_focus, lock_shared,
};
pub use crate::runtime_shared::{
    MidflightHook, NativeContextCell, PostAcceptHook, PublishedDisplayInputs,
};

// -- Runtime -------------------------------------------------------------------

/// Phase 1 runtime entry point. Construct with [`Runtime::start`]; the main
/// thread stays unblocked and AppKit-only throughout.
pub struct Runtime;

/// Build the reachable handle for a start that never completed: the same
/// shared/inbox/focus/factory quadruple as the success path, so the caller
/// reaps through one uniform type instead of leaking owners behind the error.
fn partial_handle(
    shared: &Arc<Mutex<Shared>>,
    inbox: &Arc<Inbox>,
    focus_queue: &Arc<Mutex<Vec<FocusRequest>>>,
    ax_factory: &Arc<dyn AxBackendFactory>,
    cursor_gate: &Arc<crate::cursor_observer::CoreCursorGate>,
) -> RuntimeHandle {
    RuntimeHandle {
        shared: Arc::clone(shared),
        inbox: Arc::clone(inbox),
        focus_queue: Arc::clone(focus_queue),
        ax_factory: Arc::clone(ax_factory),
        cursor_gate: Arc::clone(cursor_gate),
    }
}

/// True when a retained zombie worker for the exact `(pid, generation)` has
/// not provably exited. Its stop is set and its slot is stopped, so it can
/// start nothing new, but a call already inside the backend may still finish
/// physically after the record is gone: the settlement fence refuses while
/// this is true instead of overclaiming. Call with the lock held; brief.
fn exact_zombie_live(guard: &Shared, pid: u32, generation: u64) -> bool {
    guard.zombies.iter().any(|zombie| {
        matches!(
            zombie,
            LiveHandle::Worker {
                pid: zombie_pid,
                generation: zombie_generation,
                ..
            } if *zombie_pid == pid && *zombie_generation == generation
        ) && !zombie.is_finished()
    })
}

/// Take every live owner handle (engine, input, app workers, logger) plus
/// preexisting zombies for a proven-exit-only join. Call with the lock held;
/// join the result WITHOUT it.
fn take_live_handles(guard: &mut Shared) -> Vec<LiveHandle> {
    let mut pending: Vec<LiveHandle> = Vec::new();
    if let Some(handle) = guard.engine_handle.take() {
        pending.push(LiveHandle::Engine(handle));
    }
    if let Some(handle) = guard.input_handle.take() {
        pending.push(LiveHandle::Input(handle));
    }
    for (pid, record) in guard.apps.iter_mut() {
        if let Some(handle) = record.worker.take() {
            pending.push(LiveHandle::Worker {
                pid: *pid,
                generation: record.generation,
                handle,
            });
        }
    }
    if let Some(handle) = guard.logger_handle.take() {
        pending.push(LiveHandle::Logger(handle));
    }
    pending.extend(std::mem::take(&mut guard.zombies));
    pending
}

impl Runtime {
    /// Start the engine and input owners with the default stderr normal-log
    /// sink. See [`Runtime::start_with_sink`] for the full contract.
    #[allow(clippy::result_large_err)] // the recoverable handle/report are the error contract
    pub fn start(
        config: RuntimeConfig,
        ax_factory: Arc<dyn AxBackendFactory>,
        input_factory: Arc<dyn InputSourceFactory>,
    ) -> Result<RuntimeHandle, StartFailure> {
        Self::start_with_sink(config, ax_factory, input_factory, Arc::new(StderrSink))
    }

    /// Start the engine and input owners. `ax_factory` and `input_factory`
    /// are shared to per-app workers / the input thread, which create their
    /// backends inside their owning threads and signal readiness. `sink`
    /// receives compact structured normal logs asynchronously through the
    /// bounded queue (`log_queue_depth`).
    ///
    /// This waits bounded for engine/input readiness
    /// (`startup_ready_timeout` each): call only from a controller/setup
    /// thread that may block, never from the main (AppKit/UI) thread. A
    /// failed start is recoverable: the error carries the retained handle
    /// plus its bounded cleanup report, so the caller can
    /// [`RuntimeHandle::reap`] timed-out owners instead of leaking them.
    /// Stop-signalled threads that still have not exited after the bound
    /// are retained as zombies (same exposure as post-shutdown zombies)
    /// and the report is dirty, never clean.
    #[allow(clippy::result_large_err)] // the recoverable handle/report are the error contract
    pub fn start_with_sink(
        config: RuntimeConfig,
        ax_factory: Arc<dyn AxBackendFactory>,
        input_factory: Arc<dyn InputSourceFactory>,
        sink: Arc<dyn LogSink>,
    ) -> Result<RuntimeHandle, StartFailure> {
        // Core cursor state shared with the pointer observer. The engine
        // thread publishes the effective setting/game pause; default off
        // keeps the observer silent until the first publication.
        let cursor_gate = Arc::new(crate::cursor_observer::CoreCursorGate::default());
        if let Err(reason) = config.validate() {
            // No threads exist yet: build a detached handle-shaped failure
            // without owners so the caller still gets a uniform type.
            let (log_tx, logger_handle) = spawn_logger(sink, config.log_queue_depth.max(1));
            let shared = Arc::new(Mutex::new(Shared {
                config: config.clone(),
                handles_live: 1,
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
                topology_revision: 0,
                native_context: None,
                native_publication: None,
                creation_receipt_pending: false,
                select_pending: VecDeque::new(),
                select_busy: false,
                select_claim_pending: false,
                select_actuator: Default::default(),
                selection_focus_pending: None,
                discarded_focus_feedback: None,
                engine_inbox: None,
                arrival_captures: BTreeMap::new(),
                selection_focus_floor_seq: 0,
                close_focus_current: None,
                native_cell: NativeContextCell::new(),
                focus_evidence: None,
                zombies: Vec::new(),
                engine_handle: None,
                input_handle: None,
                logger_handle: Some(logger_handle),
                input_thread: None,
                terminal: None,
                admission_closed: true,
                stop_engine: Arc::new(AtomicBool::new(true)),
                stop_input: Arc::new(AtomicBool::new(true)),
                log_tx: Some(log_tx),
                diagnostics: RuntimeDiagnostics::default(),
                log: VecDeque::new(),
                last_desired: Vec::new(),
                test_wake: None,
                test_seq: 0,
                last_geometry_key: None,
                last_presentation: empty_world_presentation_v4(),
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
            }));
            let inbox = Arc::new(Inbox::new(config.engine_queue_depth.max(1)));
            let focus_queue = Arc::new(Mutex::new(Vec::<FocusRequest>::new()));
            let handle = partial_handle(&shared, &inbox, &focus_queue, &ax_factory, &cursor_gate);
            let report =
                handle.shutdown(config.startup_ready_timeout.max(Duration::from_millis(1)));
            return Err(StartFailure {
                error: StartupError::InvalidConfig(reason),
                handle,
                report,
            });
        }
        let ready_bound = config.startup_ready_timeout;
        let (log_tx, logger_handle) = spawn_logger(Arc::clone(&sink), config.log_queue_depth);
        let shared = Arc::new(Mutex::new(Shared {
            config: config.clone(),
            handles_live: 1,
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
            topology_revision: 0,
            native_context: None,
            native_publication: None,
            creation_receipt_pending: false,
            select_pending: VecDeque::new(),
            select_busy: false,
            select_claim_pending: false,
            select_actuator: Default::default(),
            selection_focus_pending: None,
            discarded_focus_feedback: None,
            engine_inbox: None,
            arrival_captures: BTreeMap::new(),
            selection_focus_floor_seq: 0,
            close_focus_current: None,
            native_cell: NativeContextCell::new(),
            focus_evidence: None,
            zombies: Vec::new(),
            engine_handle: None,
            input_handle: None,
            logger_handle: Some(logger_handle),
            input_thread: None,
            terminal: None,
            admission_closed: false,
            stop_engine: Arc::new(AtomicBool::new(false)),
            stop_input: Arc::new(AtomicBool::new(false)),
            log_tx: Some(log_tx),
            diagnostics: RuntimeDiagnostics::default(),
            log: VecDeque::new(),
            last_desired: Vec::new(),
            test_wake: None,
            test_seq: 0,
            last_geometry_key: None,
            last_presentation: empty_world_presentation_v4(),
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
        }));
        emit(&shared, 0, 0, 0, "runtime", "starting", 0);
        let inbox = Arc::new(Inbox::new(config.engine_queue_depth));
        lock_shared(&shared).engine_inbox = Some(Arc::clone(&inbox));
        let focus_queue = Arc::new(Mutex::new(Vec::<FocusRequest>::new()));
        let focus_capacity = config.focus_outbox_depth;

        // Engine owner first.
        let (ready_tx, ready_rx) = mpsc::channel::<()>();
        let engine_shared = Arc::clone(&shared);
        let engine_inbox = Arc::clone(&inbox);
        let engine_focus = Arc::clone(&focus_queue);
        let engine_cursor_gate = Arc::clone(&cursor_gate);
        let stop_engine = { lock_shared(&shared).stop_engine.clone() };
        let engine_thread = std::thread::Builder::new()
            .name("phase1-engine".to_owned())
            .spawn(move || {
                engine_main(
                    engine_shared,
                    engine_inbox,
                    engine_focus,
                    engine_cursor_gate,
                    focus_capacity,
                    stop_engine,
                    ready_tx,
                )
            });
        let engine_thread = match engine_thread {
            Ok(handle) => handle,
            Err(e) => {
                let handle =
                    partial_handle(&shared, &inbox, &focus_queue, &ax_factory, &cursor_gate);
                let report = cleanup_failed_start(&shared, &inbox, ready_bound);
                return Err(StartFailure {
                    error: StartupError::EngineSpawn(e.to_string()),
                    handle,
                    report,
                });
            }
        };
        {
            lock_shared(&shared).engine_handle = Some(engine_thread);
        }
        if ready_rx.recv_timeout(ready_bound).is_err() {
            // The engine never became ready: bounded cleanup keeps the
            // handle reachable for reap instead of leaking behind the error.
            let handle = partial_handle(&shared, &inbox, &focus_queue, &ax_factory, &cursor_gate);
            let report = cleanup_failed_start(&shared, &inbox, ready_bound);
            return Err(StartFailure {
                error: StartupError::EngineNotReady,
                handle,
                report,
            });
        }

        // Dedicated input owner second; failure stops the engine again.
        let (input_ready_tx, input_ready_rx) = mpsc::channel::<Result<(), String>>();
        let input_shared = Arc::clone(&shared);
        let input_inbox = Arc::clone(&inbox);
        let stop_input = { lock_shared(&shared).stop_input.clone() };
        let direction = config.step_direction;
        let modifier = config.modifier;
        // The scoped-tile catalogue replaces the legacy three-chord path
        // when set; otherwise the legacy chords stand in as a three-entry
        // catalogue (identical matching, no behavior change).
        let catalogue = config.tile_bindings.clone().unwrap_or_else(|| {
            vec![
                crate::runtime_types::TileBinding {
                    key_code: config.focus_key,
                    shift: false,
                    alt: false,
                    aux: false,
                    action: crate::runtime_types::InputSemanticAction::FocusStep { direction },
                },
                crate::runtime_types::TileBinding {
                    key_code: config.move_key,
                    shift: false,
                    alt: false,
                    aux: false,
                    action: crate::runtime_types::InputSemanticAction::MoveStep { direction },
                },
                crate::runtime_types::TileBinding {
                    key_code: config.float_key,
                    shift: false,
                    alt: false,
                    aux: false,
                    action: crate::runtime_types::InputSemanticAction::ToggleFloat,
                },
            ]
        });
        let input_thread = std::thread::Builder::new()
            .name("phase1-input".to_owned())
            .spawn(move || {
                input_main_bound(
                    input_shared,
                    input_inbox,
                    stop_input,
                    input_factory,
                    modifier,
                    &catalogue,
                    input_ready_tx,
                )
            });
        let input_thread = match input_thread {
            Ok(handle) => handle,
            Err(e) => {
                let handle =
                    partial_handle(&shared, &inbox, &focus_queue, &ax_factory, &cursor_gate);
                let report = cleanup_failed_start(&shared, &inbox, ready_bound);
                return Err(StartFailure {
                    error: StartupError::InputSpawn(e.to_string()),
                    handle,
                    report,
                });
            }
        };
        {
            lock_shared(&shared).input_handle = Some(input_thread);
        }
        match input_ready_rx.recv_timeout(ready_bound) {
            Ok(Ok(())) => {}
            Ok(Err(reason)) => {
                let handle =
                    partial_handle(&shared, &inbox, &focus_queue, &ax_factory, &cursor_gate);
                let report = cleanup_failed_start(&shared, &inbox, ready_bound);
                // Sanitize the refusal for the typed error: the raw backend
                // string never becomes a log outcome.
                let token = sanitize_backend_reason(&reason);
                emit(&shared, 0, 0, 0, "startup", "input-refused", 0);
                return Err(StartFailure {
                    error: StartupError::InputRefused(token.to_string()),
                    handle,
                    report,
                });
            }
            Err(_) => {
                let handle =
                    partial_handle(&shared, &inbox, &focus_queue, &ax_factory, &cursor_gate);
                let report = cleanup_failed_start(&shared, &inbox, ready_bound);
                emit(&shared, 0, 0, 0, "startup", "input-not-ready", 0);
                return Err(StartFailure {
                    error: StartupError::InputRefused(
                        "input thread did not signal readiness".to_owned(),
                    ),
                    handle,
                    report,
                });
            }
        }

        emit(&shared, 0, 0, 0, "runtime", "started", 0);
        Ok(RuntimeHandle {
            shared,
            inbox,
            focus_queue,
            ax_factory,
            cursor_gate,
        })
    }
}

/// Bounded cleanup for a runtime that never became reachable: close
/// admission, signal every owner, unpark the input thread, close the inbox,
/// then close the log channel last so teardown records still land, then
/// join only threads proven exited. Anything still blocking stays
/// stop-signalled (or, for the logger, drain-then-disconnect) and
/// retained in `zombies` for [`RuntimeHandle::reap`]. Returns the honest
/// cleanup report (dirty on any panic, retained handle, unclean teardown,
/// or unexpected EOS — never a pretend clean).
fn cleanup_failed_start(
    shared: &Arc<Mutex<Shared>>,
    inbox: &Arc<Inbox>,
    bound: Duration,
) -> ShutdownReport {
    let start = Instant::now();
    emit(shared, 0, 0, 0, "startup", "cleaning", 0);
    let input_thread = {
        let mut guard = lock_shared(shared);
        guard.admission_closed = true;
        guard.stop_engine.store(true, Ordering::SeqCst);
        guard.stop_input.store(true, Ordering::SeqCst);
        guard.input_thread.clone()
    };
    if let Some(owner) = input_thread {
        owner.wake();
    }
    inbox.close_and_drain();
    inbox.wake_all();
    let deadline = Instant::now() + bound;
    loop {
        let done = {
            let guard = lock_shared(shared);
            let engine_done = guard.engine_handle.as_ref().is_none_or(|h| h.is_finished());
            let input_done = guard.input_handle.as_ref().is_none_or(|h| h.is_finished());
            engine_done && input_done
        };
        if done || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    // The logger stays alive for the teardown logs; closing the sole
    // sender now disconnects it, and it drains those records under the same
    // bound.
    let log_tx = lock_shared(shared).log_tx.take();
    drop(log_tx);
    let logger_done_at = Instant::now() + Duration::from_millis(200).min(bound);
    while Instant::now() < logger_done_at {
        let done = lock_shared(shared)
            .logger_handle
            .as_ref()
            .is_none_or(|h| h.is_finished());
        if done {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    // Join only proven exits; the rest stay stop-signalled as zombies.
    // Joins happen without holding the shared lock.
    let pending: Vec<LiveHandle> = take_live_handles(&mut lock_shared(shared));
    let (joined, panics, unclean, retained) = join_exited(pending);
    {
        let mut guard = lock_shared(shared);
        guard.zombies.extend(retained);
        if panics > 0 {
            guard.diagnostics.worker_panics_observed += panics as u64;
        }
        if unclean > 0 {
            guard.diagnostics.worker_unclean_observed += unclean as u64;
        }
        let eos = guard.diagnostics.unexpected_eos;
        let outcome = classify_shutdown(
            guard.diagnostics.worker_panics_observed,
            guard.zombies.len(),
            guard.diagnostics.worker_unclean_observed,
            eos,
        );
        let outcome_token: &'static str = match outcome {
            ShutdownOutcome::Clean => "clean",
            ShutdownOutcome::DirtyTimeout => "dirty-timeout",
            ShutdownOutcome::Unclean => "unclean",
            ShutdownOutcome::Panic => "panic",
            ShutdownOutcome::AlreadyStopped => "already-stopped",
        };
        let report = ShutdownReport {
            outcome,
            elapsed_ms: start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
            joined,
            retained: guard.zombies.len(),
            panics: guard.diagnostics.worker_panics_observed as usize,
            unclean: guard.diagnostics.worker_unclean_observed as usize,
        };
        guard.terminal = Some(report.clone());
        // Best effort under the same lock: the logger may already be gone;
        // the ring entry is the durable copy either way.
        guard.log(0, 0, 0, "startup", outcome_token, joined as u64);
        drop(guard);
        report
    }
}

/// Live handle to a started runtime. All methods are non-blocking except
/// [`RuntimeHandle::flush`], [`RuntimeHandle::shutdown`] and
/// [`RuntimeHandle::reap`], which wait bounded. Safe to use from the main
/// thread; never activates the desktop.
///
/// Clones are borrowed: dropping a clone never stops the engine. Only the
/// final owning handle drop tears down (see `Drop`); explicit
/// [`RuntimeHandle::shutdown`] remains the bounded, report-carrying path.
/// The live-handle count lives in [`Shared`] (threads hold `shared`, never
/// a handle count), so borrowed drops are exact without growing this type.
pub struct RuntimeHandle {
    pub(crate) shared: Arc<Mutex<Shared>>,
    pub(crate) inbox: Arc<Inbox>,
    pub(crate) focus_queue: Arc<Mutex<Vec<FocusRequest>>>,
    pub(crate) ax_factory: Arc<dyn AxBackendFactory>,
    /// Core cursor state shared with the `phase1-cursor` observer: the
    /// engine thread publishes the effective `focusFollowsCursor` setting
    /// and the focused-fullscreen game pause after every job. Default
    /// (off, no pause) until the engine's first publication.
    pub(crate) cursor_gate: Arc<crate::cursor_observer::CoreCursorGate>,
}

impl Clone for RuntimeHandle {
    fn clone(&self) -> Self {
        // Count the new borrowed owner under the shared lock (poison
        // recovered like every other stop/reap path): the supervised
        // threads hold `shared`, never this count, so it names live
        // handles exactly.
        lock_shared(&self.shared).handles_live += 1;
        Self {
            shared: Arc::clone(&self.shared),
            inbox: Arc::clone(&self.inbox),
            focus_queue: Arc::clone(&self.focus_queue),
            ax_factory: Arc::clone(&self.ax_factory),
            cursor_gate: Arc::clone(&self.cursor_gate),
        }
    }
}

// -- Read-only retained workspace occupancy -------------------------------------

/// One engine-retained tile domain's managed membership: the core workspace
/// key plus the exactly-homed retained `(pid, wid)` members the engine
/// plans from (current and hidden domains alike). No titles, no bundles,
/// no paths — the caller maps representative PIDs to bundle IDs itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceOccupancyDomain {
    /// Core workspace key (`space-{sid}` for user Spaces).
    pub workspace: String,
    /// True for the display's current user-Space domain (the single
    /// actuating domain per display); hidden domains reconcile silently.
    pub current: bool,
    /// Exactly-homed retained members, sorted `(pid, wid)`.
    pub members: Vec<(u32, u32)>,
}

/// Identity of the consumed accepted report an indicator capture was
/// produced from. The occupancy snapshot, pager presentation, and native
/// topology the indicator joins must all name the same accepted reply;
/// equality of this stamp is that proof. (`capture_seq` is a publication
/// serial, never an observation counter or a topology version.)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndicatorCaptureProvenance {
    /// Monotonic accepted-capture serial: one increment per consumed
    /// accepted reply, stamped atomically with the presentation.
    pub capture_seq: u64,
    /// Native topology revision the accepted report was dispatched under
    /// (`None` for a synthetic, non-native session).
    pub topology_revision: Option<u64>,
    /// Observation sequence the accepted reply was based on.
    pub observation_seq: u64,
    /// Core generation of the accepted reply (pager identity).
    pub core_generation: String,
    /// Whether that accepted report proved a complete inventory (verified
    /// owner/output coverage, no unreadable domains, skipped outputs, or
    /// partial roster). A complete capture may still lack an occupancy
    /// domain for a live Space: that is intrinsic `Unknown`.
    pub inventory_complete: bool,
}

/// One coherent set of indicator inputs copied from the last applied reply
/// under a single lock: presentation (whose pager screens carry the
/// detached fullscreen slots), pager bindings, desires, core generation,
/// the reply's state revision and observation sequence, detached
/// currents, and accepted capture provenance. See
/// [`RuntimeHandle::last_indicator_render_snapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndicatorRenderSnapshot {
    pub presentation: tiler_core::world_report::WorldPresentationV4,
    pub bindings: Vec<crate::pager::PagerWorkspaceBinding>,
    pub desires: Vec<tiler_core::world_report::WorkspaceDesire>,
    pub core_generation: String,
    /// State revision of the same applied reply.
    pub revision: u64,
    /// Observation sequence the same applied reply was based on.
    pub observation_seq: u64,
    pub detached: Vec<crate::workspace_indicator::DetachedIndicatorCurrent>,
    pub capture: Option<IndicatorCaptureProvenance>,
}

impl Default for IndicatorRenderSnapshot {
    fn default() -> Self {
        Self {
            presentation: empty_world_presentation_v4(),
            bindings: Vec::new(),
            desires: Vec::new(),
            core_generation: String::new(),
            revision: 0,
            observation_seq: 0,
            detached: Vec::new(),
            capture: None,
        }
    }
}

/// Read-only retained occupancy snapshot answered by the engine owner over
/// the control lane. It is stamped from the last CONSUMED accepted report
/// (the exact retained membership plus that report's topology revision),
/// never from the current shared native context sampled again.
/// `context_present == false` (or a `context_revision` that no longer
/// matches the controller's live snapshot revision) means completeness is
/// unproven — the caller must render every row `Unknown`, never `Empty`.
/// Memberless known domains are honestly empty only when complete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceOccupancyReport {
    pub context_present: bool,
    pub context_revision: u64,
    pub domains: Vec<WorkspaceOccupancyDomain>,
    /// Provenance of the accepted capture this snapshot came from. `None`
    /// means no accepted reply has been consumed yet (startup), so the
    /// snapshot can never end startup gating.
    pub provenance: Option<IndicatorCaptureProvenance>,
}

impl RuntimeHandle {
    /// Submit one typed AX observation. The observation carries its
    /// originating app lifetime: a generation that does not match the live
    /// one is refused as `StaleGeneration` (counted) instead of being
    /// stamped with the current generation, so late observations from a
    /// previous lifetime can never pollute a relaunched PID. Admission is
    /// bounded: a saturated engine queue refuses with a counted outcome
    /// instead of blocking the caller. Sequence staleness is decided
    /// engine-side in FIFO order.
    ///
    /// Native topology mode refuses legacy (metadataless) observations as
    /// `RequiresScoped`: without per-window Space membership the engine
    /// cannot home a single window (Space is never inferred from geometry),
    /// so admitting them would tile outside the actual work areas. Scoped
    /// observations travel via [`RuntimeHandle::submit_scoped_observation`].
    pub fn submit_observation(&self, obs: AxObservation) -> SubmitOutcome {
        let generation = {
            let mut guard = lock_shared(&self.shared);
            if guard.admission_closed {
                return SubmitOutcome::AdmissionClosed;
            }
            if guard
                .engine_handle
                .as_ref()
                .is_some_and(|h| h.is_finished())
            {
                return SubmitOutcome::AdmissionClosed;
            }
            if matches!(
                guard.config.topology_mode,
                crate::runtime_types::TopologyMode::Native
            ) {
                guard.diagnostics.stale_dropped += 1;
                drop(guard);
                emit(
                    &self.shared,
                    obs.pid,
                    obs.generation,
                    obs.seq,
                    "observation",
                    "native-requires-scoped",
                    0,
                );
                return SubmitOutcome::RequiresScoped;
            }
            let Some(record) = guard.apps.get(&obs.pid) else {
                return SubmitOutcome::UnknownApp;
            };
            if record.terminated {
                return SubmitOutcome::AppTerminated;
            }
            if obs.generation != record.generation {
                guard.diagnostics.stale_dropped += 1;
                drop(guard);
                emit(
                    &self.shared,
                    obs.pid,
                    obs.generation,
                    obs.seq,
                    "observation",
                    "stale-generation-rejected",
                    0,
                );
                return SubmitOutcome::StaleGeneration;
            }
            record.generation
        };
        let job = EngineJob::Observation {
            pid: obs.pid,
            generation,
            seq: obs.seq,
            windows: obs.windows,
            focused_wid: obs.focused_wid,
        };
        // Bump before enqueue (see `invalidate_clock`): the engine may
        // dequeue the instant the job lands.
        invalidate_clock(&self.shared);
        if self.inbox.try_send_data(job) {
            SubmitOutcome::Accepted
        } else {
            lock_shared(&self.shared).diagnostics.data_dropped_full += 1;
            SubmitOutcome::EngineQueueFull
        }
    }

    /// Submit one bounded pointer/hover sample from the cursor observer.
    /// `seq` is the observer's monotonic delivery identity (retries repeat
    /// the same sequence); `point` is the integer CG top-left point;
    /// `owner` is the AX hit owner read at sample time or `None` for an
    /// honest miss (chrome/desk, foreign app, unreadable). The engine
    /// attributes the owner against live retained truth at job time and
    /// stores the sample on the session, or clears it when the point is
    /// absent. The observer never touches retained state.
    ///
    /// Data lane: a saturated queue refuses as `EngineQueueFull` (counted)
    /// and the observer keeps the sample pending for a bounded retry. The
    /// shared watermark advances before enqueue (see `invalidate_clock`),
    /// so the report this sample dispatches is stamped as newer observed
    /// input rather than racing an in-flight reply.
    #[cfg(target_os = "macos")]
    pub(crate) fn submit_cursor_sample(
        &self,
        seq: u64,
        point: Option<(i32, i32)>,
        owner: Option<(u32, u32)>,
    ) -> SubmitOutcome {
        if !engine_alive(&self.shared) {
            return SubmitOutcome::AdmissionClosed;
        }
        // Bump before enqueue (see `invalidate_clock`).
        invalidate_clock(&self.shared);
        if self
            .inbox
            .try_send_data(EngineJob::CursorSample { seq, point, owner })
        {
            SubmitOutcome::Accepted
        } else {
            lock_shared(&self.shared).diagnostics.data_dropped_full += 1;
            SubmitOutcome::EngineQueueFull
        }
    }

    /// The engine-acknowledged pointer-sample sequence (per-sequence ack,
    /// never a boolean). The observer retries its one pending sample until
    /// this reaches that sample's `seq`.
    #[cfg(target_os = "macos")]
    pub(crate) fn cursor_sample_ack(&self) -> u64 {
        lock_shared(&self.shared).cursor_ack_seq
    }

    /// Publish a native topology snapshot from the main-thread controller.
    /// Stores the snapshot, fences the revision (fingerprint), purges queued
    /// focus requests from superseded revisions (counted), and emits the
    /// change. Returns the new revision. Synthetic mode ignores snapshots
    /// (legacy fixtures keep revision 0); native mode requires them before
    /// scoped observations admit.
    ///
    /// The shared cell publication bumps the owner invalidation generation
    /// exactly when the effective revision changes (see
    /// [`NativeContextCell::store`]): a changed revision requests one
    /// whole-owner reread on every owner's next pump; a same-revision
    /// republish requests nothing new.
    ///
    /// In native mode this also derives the shared tile context with the
    /// live read-only Space-type read (main thread): skipped displays are
    /// emitted with reasons and tile nothing. See
    /// [`RuntimeHandle::update_topology_with`] for the scripted-type form
    /// that portable tests use.
    pub fn update_topology(&self, snapshot: TopologySnapshot) -> u64 {
        self.update_topology_with(snapshot, &|sid| crate::ffi::sls_space_type(sid).ok())
    }

    /// Publish a native topology snapshot with an injected Space-type
    /// resolver (`None` = unreadable type). The live side passes the
    /// existing `sls_space_type` read (see [`RuntimeHandle::update_topology`]);
    /// tests inject scripted types. Other than the resolver this is
    /// identical to [`RuntimeHandle::update_topology`]. The publication's
    /// causal start is stamped here (the caller supplied an already-read
    /// snapshot); live callers that know the read start use
    /// [`RuntimeHandle::update_topology_read`].
    pub fn update_topology_with(
        &self,
        snapshot: TopologySnapshot,
        space_type: &dyn Fn(u64) -> Option<crate::ffi::SlsSpaceType>,
    ) -> u64 {
        let begun = crate::runtime_types::next_causal_stamp();
        self.update_topology_read(snapshot, begun, space_type).0
    }

    /// Publish a native topology snapshot whose causal start was stamped
    /// before the snapshot read began. The derived context carries a fresh
    /// [`NativePublication`](crate::runtime_types::NativePublication)
    /// identity plus that start, stored atomically with the context so a
    /// report can only ever capture a consistent pair. A publication begun
    /// after a creation receipt's completed after-image read is causally
    /// able to prove it; a publication merely delivered later is not.
    ///
    /// When the engine or actuator owes terminal evidence, one
    /// scope-limited reconcile is enqueued after publication so the
    /// covering report runs without a further input or app observation.
    pub(crate) fn update_topology_read(
        &self,
        snapshot: TopologySnapshot,
        read_started: u64,
        space_type: &dyn Fn(u64) -> Option<crate::ffi::SlsSpaceType>,
    ) -> (u64, Option<crate::runtime_types::NativePublication>) {
        let revision = snapshot.revision;
        let native = matches!(
            lock_shared(&self.shared).config.topology_mode,
            crate::runtime_types::TopologyMode::Native
        );
        let (context, publication, skipped) = if native {
            let (ctx, skipped) = NativeContext::derive(&snapshot, space_type);
            (
                Some(Arc::new(ctx)),
                Some(crate::runtime_types::NativePublication::begun_at(
                    read_started,
                )),
                skipped.len() as u64,
            )
        } else {
            (None, None, 0)
        };
        if skipped > 0 {
            // Skipped displays tile nothing (reasons ride the derived
            // context's skipped list for controller inspection via
            // diagnostics-free means; the count here keeps the ring typed).
            emit(
                &self.shared,
                0,
                0,
                revision,
                "topology",
                "displays-skipped",
                skipped,
            );
        }
        let (purged, changed, reconcile, reconcile_discarded_focus) = {
            let mut guard = lock_shared(&self.shared);
            let changed = guard.topology_revision != revision;
            guard.topology = Some(snapshot);
            guard.topology_revision = revision;
            guard.native_context = context.clone();
            guard.native_publication = publication;
            guard.native_cell.store(context);
            // A discarded-focus row seated while the previous context
            // was lost (or domain-less) has no rescue path on a
            // same-revision republication: unchanged snapshots dedup in
            // the workers, and with no tracked apps nobody re-reports.
            // Queue its reconcile from this publication instead,
            // gated on a domain-bearing context so the job's dispatch
            // never runs against a domain-less native context.
            let reconcile_discarded_focus = guard.discarded_focus_feedback.is_some()
                && guard
                    .native_context
                    .as_ref()
                    .is_some_and(|ctx| !ctx.domains.is_empty());
            let mut queue = lock_focus(&self.focus_queue);
            let before = queue.len();
            queue.retain(|request| request.topology_revision == revision);
            (
                (before - queue.len()) as u64,
                changed,
                guard.creation_receipt_pending || guard.actuator_reconciliation_pending(),
                reconcile_discarded_focus,
            )
        };
        if changed {
            // New display/Space facts change future reports (domains,
            // current flags, homing): fence any in-flight reply so it
            // cannot actuate over superseded topology. Republishing an
            // identical revision moves nothing.
            //
            // Mark-without-job audit: this advances the clock with no
            // queued job. Safety comes from the emission gate instead: a
            // post-stamp update fails the watermark equality, and a
            // pre-stamp update after the dispatch snapshot fails the
            // topology-revision revalidation — either way no stale frame
            // reaches a native setter. The next dispatch re-snapshots the
            // fresh context and converges.
            invalidate_clock(&self.shared);
        }
        if purged > 0 {
            lock_shared(&self.shared).diagnostics.stale_dropped += purged;
            emit(&self.shared, 0, 0, 0, "topology", "focus-purged", purged);
        }
        emit(&self.shared, 0, 0, revision, "topology", "updated", 0);
        if reconcile {
            // The engine checks the native capture and owed receipts once
            // the job reaches the front of the queue.
            let _ = self
                .inbox
                .send_control(crate::runtime_thread::EngineJob::CreationReceiptReconcile);
        }
        if reconcile_discarded_focus {
            // The engine rechecks the seated row and the native
            // capture once the job reaches the front of the queue; a
            // row already drained by an earlier report no-ops there.
            let _ = self
                .inbox
                .send_control(crate::runtime_thread::EngineJob::DiscardedFocusReconcile);
        }
        (revision, publication)
    }

    /// Whether a creation receipt is still owed to the core, per the
    /// shared hint alone: enqueue arms it under Shared on admission and
    /// the engine settles it from pending, deferred, and queued truth
    /// under the same lock, so no inbox scan is needed here. The tile
    /// controller's conditional recovery arms on this so engine-only
    /// receipts (local owners already reported theirs) keep the cadence
    /// that publishes the covering topology and queues the reconcile.
    #[cfg(any(target_os = "macos", test))]
    #[must_use]
    pub(crate) fn has_creation_receipt_pending(&self) -> bool {
        lock_shared(&self.shared).creation_receipt_pending
    }

    /// Current native-context publication identity, if any.
    #[cfg(target_os = "macos")]
    #[must_use]
    pub(crate) fn native_publication(&self) -> Option<crate::runtime_types::NativePublication> {
        lock_shared(&self.shared).native_publication
    }

    /// Advance the causal publication of the *already published* native
    /// context for one same-content snapshot read that began at
    /// `read_started`. Change-only republication skips identical topology,
    /// but a terminal effect can still owe a publication begun after
    /// receipt acquisition. Refresh only the causal identity, leaving the
    /// native context and observation clock intact, and schedule the
    /// same scope-limited reconcile after releasing the publication lock.
    #[cfg(any(target_os = "macos", test))]
    pub(crate) fn refresh_publication_read(
        &self,
        read_started: u64,
    ) -> Option<crate::runtime_types::NativePublication> {
        let publication = {
            let mut guard = lock_shared(&self.shared);
            if guard.native_context.is_none()
                || !(guard.creation_receipt_pending || guard.actuator_reconciliation_pending())
            {
                return None;
            }
            let publication = crate::runtime_types::NativePublication::begun_at(read_started);
            guard.native_publication = Some(publication);
            publication
        };
        let _ = self
            .inbox
            .send_control(crate::runtime_thread::EngineJob::CreationReceiptReconcile);
        Some(publication)
    }

    /// Test-support only: stamp a causal start, run `reread` (the caller's
    /// genuine same-content topology reread), then advance the already
    /// published context through the production unchanged branch
    /// ([`RuntimeHandle::refresh_publication_read`]). Returns whether the
    /// published native-context `Arc` after the refresh is the exact same
    /// allocation as before it (not rebuilt). The stamp is taken here,
    /// before `reread` runs, because the causal stamp source is
    /// adapter-private.
    #[cfg(all(target_os = "macos", feature = "test-support"))]
    pub fn refresh_publication_after_reread_for_test(&self, reread: impl FnOnce()) -> bool {
        let context_before = lock_shared(&self.shared).native_context.clone();
        let read_started = crate::runtime_types::next_causal_stamp();
        reread();
        let _ = self.refresh_publication_read(read_started);
        let context_after = lock_shared(&self.shared).native_context.clone();
        match (&context_before, &context_after) {
            (Some(before), Some(after)) => Arc::ptr_eq(before, after),
            _ => false,
        }
    }

    /// Publish main-thread-supplied global focus evidence (workspace
    /// frontmost PID plus bundle, plain IDs — never AX reads: the main
    /// thread performs no AX under any cadence). The controller owns the
    /// cadence (alongside topology pumps); per-app owners read the bounded
    /// systemwide focus truth on their own threads and stamp it over
    /// `ax_focus` at send time, and the promotion rule admits an app-local
    /// focused window only on full agreement, so a background app's focused
    /// window never becomes global focus.
    ///
    /// Change-only: republishing identical evidence neither restores state
    /// nor emits. The controller pumps this every cadence, so an
    /// unconditional emit is idle trace spam (one ring line per cadence
    /// forever); the worker's frontmost-change refresh is value-compared
    /// downstream and needs no redundant wake.
    pub fn update_focus_evidence(&self, evidence: FocusEvidence) {
        let changed = {
            let mut guard = lock_shared(&self.shared);
            if guard.focus_evidence.as_ref() == Some(&evidence) {
                false
            } else {
                guard.focus_evidence = Some(evidence);
                true
            }
        };
        if changed {
            // Mark-without-job audit (see `update_topology_with`): the
            // engine never reads shared focus evidence at dispatch — each
            // owning worker stamps it into its snapshots — so there is no
            // incorporable truth to count here. The mark only fences
            // in-flight replies; the next snapshot-carrying job converges.
            // Clock first: its optional pending-selection wake coalesces
            // with the explicit frontmost wake below.
            invalidate_clock(&self.shared);
            // Sticky evidence committed above; wake parked per-app owners
            // second so each re-reads and re-stamps the new frontmost
            // without waiting for an unrelated native event.
            let cell = lock_shared(&self.shared).native_cell.clone();
            cell.wake_workers();
            emit(&self.shared, 0, 0, 0, "focus", "evidence-updated", 0);
        }
    }

    /// Invalidate the published native context after an unreadable topology
    /// snapshot read: clears the live cell and the stored snapshot alike so
    /// no stale revision keeps authorizing effects. The clear bumps the
    /// owner invalidation generation (a `Some`-to-`None` transition), so
    /// owners consume the loss once instead of rereading a cleared cell on
    /// retry. Scoped submissions
    /// refuse (`StaleGeneration`), the engine fences (`no-context`), and
    /// bound backends fail every scoped call closed until the next
    /// successful [`RuntimeHandle::update_topology`]. Supplied for the main
    /// tile controller (next unit), which owns the snapshot cadence.
    pub fn invalidate_topology(&self) {
        {
            let mut guard = lock_shared(&self.shared);
            guard.topology = None;
            guard.display_inputs = None;
            guard.native_context = None;
            guard.native_publication = None;
            guard.native_cell.store(None);
        }
        // Mark-without-job audit (see `update_topology_with`): clearing
        // the context fails the emission gate's revision revalidation for
        // any dispatch holding the retired snapshot, so no frame actuates
        // under it; the next dispatch refuses no-context instead.
        invalidate_clock(&self.shared);
        emit(&self.shared, 0, 0, 0, "topology", "invalidated", 0);
    }

    /// Request one whole-owner reread without a topology change. The
    /// verified-arrival path calls this from the effect owner upon exact
    /// native readback (see [`crate::workspace_send_native`]): the bump
    /// requests a reread on every owner's next pump even at an unchanged
    /// revision. Coalesced (bursts merge into one pending mark), consumed
    /// once per owner even on a failed reread, and never a retry loop - the
    /// backstop recovers and only a new bump rereads again. Brief lock
    /// only; never AX, never a fence move.
    pub fn request_owner_reread(&self) {
        lock_shared(&self.shared).native_cell.request_reread();
    }

    /// Current topology revision fence (`None` until the first snapshot).
    pub fn topology_revision(&self) -> Option<u64> {
        lock_shared(&self.shared)
            .topology
            .as_ref()
            .map(|t| t.revision)
    }

    /// Publish the AppKit display legs for the send effect owner from a
    /// main-thread snapshot. Call at startup, on display notifications or
    /// a separate-Spaces mode change, and to recover a cleared slot —
    /// never from an unchanged poll with a populated slot. Brief lock;
    /// cleared by [`RuntimeHandle::invalidate_topology`].
    pub fn publish_display_inputs(&self, snapshot: &TopologySnapshot) {
        let inputs = PublishedDisplayInputs {
            displays: snapshot.displays.clone(),
            separate: snapshot.separate_spaces,
        };
        lock_shared(&self.shared).display_inputs = Some(inputs);
    }

    /// Latest-wins display legs (`None` until first publish or after
    /// invalidation — both refuse the send). Brief lock clone only.
    pub fn published_display_inputs(&self) -> Option<PublishedDisplayInputs> {
        lock_shared(&self.shared).display_inputs.clone()
    }

    /// Publish the shared active-Space wake for off-main effect owners.
    /// Call once after the main-thread display guard installs. Brief lock.
    pub fn publish_select_wake(&self, wake: crate::ffi::SpaceSelectWake) {
        lock_shared(&self.shared).select_wake = Some(wake);
    }

    /// Shared active-Space wake (`None` until published — both waiters
    /// refuse honestly). Brief lock clone only.
    pub fn select_wake(&self) -> Option<crate::ffi::SpaceSelectWake> {
        lock_shared(&self.shared).select_wake.clone()
    }

    /// Publish the shareable host event-driven main wake. Call once from
    /// the tile main thread after installing it (the engine signals it on
    /// every claim store; the release path signals it on re-arm). Brief
    /// lock. Publishers that race publication only set sticky flags, which
    /// the main loop takes before its first park — never lost.
    pub fn publish_main_wake(&self, wake: crate::ffi::MainWakeSignal) {
        lock_shared(&self.shared).main_wake = Some(wake);
    }

    /// True when the send display slot holds a publication. The tile
    /// controller checks this per good snapshot to republish after a
    /// cleared slot without waiting for the next screen notification.
    pub fn has_display_inputs(&self) -> bool {
        lock_shared(&self.shared).display_inputs.is_some()
    }

    /// Submit one revision-tagged scoped observation. The windows must
    /// already be routed to the current display domain by the controller
    /// (see [`crate::native_tile_backend::route_display_domain`]); this
    /// checks the revision fence and the global-focus truth gate, then
    /// forwards through the scoped engine lane (per-domain sessions over
    /// the actual work areas — never the synthetic skeleton).
    /// A superseded revision is refused as `StaleGeneration` (counted);
    /// native mode with no snapshot yet refuses the same way. Focus is
    /// accepted only when the workspace-frontmost plus AX preimage agree
    /// on the reporting app (see [`crate::focus_route::global_focus_agrees`]):
    /// an app-local focused window from a background app arrives as
    /// unfocused instead of becoming global truth. Windows without
    /// membership evidence (`meta`) omit engine-side: Space is never
    /// inferred from geometry.
    pub fn submit_scoped_observation(&self, obs: ScopedObservation) -> SubmitOutcome {
        let (generation, native) = {
            let mut guard = lock_shared(&self.shared);
            if guard.admission_closed {
                return SubmitOutcome::AdmissionClosed;
            }
            if guard
                .engine_handle
                .as_ref()
                .is_some_and(|h| h.is_finished())
            {
                return SubmitOutcome::AdmissionClosed;
            }
            let Some(record) = guard.apps.get(&obs.pid) else {
                return SubmitOutcome::UnknownApp;
            };
            if record.terminated {
                return SubmitOutcome::AppTerminated;
            }
            if obs.generation != record.generation {
                guard.diagnostics.stale_dropped += 1;
                drop(guard);
                emit(
                    &self.shared,
                    obs.pid,
                    obs.generation,
                    obs.seq,
                    "observation",
                    "stale-generation-rejected",
                    0,
                );
                return SubmitOutcome::StaleGeneration;
            }
            let native = matches!(
                guard.config.topology_mode,
                crate::runtime_types::TopologyMode::Native
            );
            if native {
                // Absent topology refuses first (before the revision
                // compare): without a published snapshot there is no fence
                // to match, only an unscoped past.
                if guard.topology.is_none() {
                    guard.diagnostics.stale_dropped += 1;
                    drop(guard);
                    emit(
                        &self.shared,
                        obs.pid,
                        obs.generation,
                        obs.seq,
                        "observation",
                        "no-topology-rejected",
                        0,
                    );
                    return SubmitOutcome::StaleGeneration;
                }
                if guard.topology_revision != obs.revision {
                    guard.diagnostics.stale_dropped += 1;
                    drop(guard);
                    emit(
                        &self.shared,
                        obs.pid,
                        obs.generation,
                        obs.seq,
                        "observation",
                        "stale-revision-rejected",
                        0,
                    );
                    return SubmitOutcome::StaleGeneration;
                }
            }
            (record.generation, native)
        };
        let _ = native;
        // Global-focus verdict on the caller-supplied legs (single shared
        // rule — see `resolve_global_focus`): only full selected-oracle
        // (SLPS + workspace + direct AX + CG) agreement promotes the
        // app-local window. The engine additionally requires domain
        // membership before promoting.
        let global_focus = crate::focus_route::resolve_global_focus(
            obs.pid,
            obs.focused_wid,
            obs.ax_focus,
            obs.cg_owned,
            obs.frontmost_pid,
        );
        if obs.focused_wid.is_some() && global_focus.is_none() {
            lock_shared(&self.shared).diagnostics.stale_dropped += 1;
            emit(
                &self.shared,
                obs.pid,
                obs.generation,
                obs.seq,
                "observation",
                "focus-disagreement-cleared",
                0,
            );
        }
        let focused_wid = global_focus.map(|(_, wid)| wid);
        let job = EngineJob::ScopedObservation {
            pid: obs.pid,
            generation,
            seq: obs.seq,
            snapshot: ScopedBackendSnapshot {
                windows: obs.windows,
                focused_wid,
                focus_cg_owned: obs.cg_owned,
                focus_evidence: Some(FocusEvidence {
                    frontmost_pid: obs.frontmost_pid,
                    frontmost_bundle: None,
                    ax_focus: obs.ax_focus,
                }),
                sys_focus: obs.ax_focus,
                global_focus,
                meta: obs.meta,
                excluded: 0,
                excluded_reasons: Vec::new(),
                cg_complete: obs.cg_complete,
                cg_owner_wids: obs.cg_owner_wids,
                cg_alive: Vec::new(),
                revision: obs.revision,
            },
            // Manual submit path: untraced (no poll-receipt stamp mints
            // here; the worker poll path above owns intake correlation).
            trace_id: 0,
            intake_us: 0,
            enqueue_us: 0,
        };
        // Bump before enqueue (see `invalidate_clock`): the engine may
        // dequeue the instant the job lands.
        invalidate_clock(&self.shared);
        if self.inbox.try_send_data(job) {
            SubmitOutcome::Accepted
        } else {
            lock_shared(&self.shared).diagnostics.data_dropped_full += 1;
            SubmitOutcome::EngineQueueFull
        }
    }

    /// Submit one tap/keyboard select through the engine lane (no
    /// render-time binding: the drain maps the ordinal fresh). The engine
    /// applies the unarmed/no-topology gates and the main-thread
    /// drain applies the fresh fences and verified arrival. Control lane
    /// (never silently dropped: every authorized command reaches the core
    /// FIFO in order); a closed inbox refuses as `AdmissionClosed`, never
    /// blocks input.
    pub fn submit_input_action(&self, action: InputSemanticAction) -> SubmitOutcome {
        if !engine_alive(&self.shared) {
            return SubmitOutcome::AdmissionClosed;
        }
        // Bump before enqueue (see `invalidate_clock`).
        invalidate_clock(&self.shared);
        let (trace_id, intake_us, enqueue_us) = crate::stage_timing::mint(&action)
            .map(|span| {
                crate::stage_timing::record(
                    &self.shared,
                    span.id,
                    crate::stage_timing::stage::INTAKE,
                    span.action,
                    0,
                );
                // Enqueue stamp is separate from receipt so the engine QUEUE
                // record is pure inbox wait.
                let enqueue_us = crate::stage_timing::enqueue_stamp();
                (span.id, span.t0_us, enqueue_us)
            })
            .unwrap_or((0, 0, 0));
        if self.inbox.send_control(EngineJob::InputAction {
            action,
            trace_id,
            intake_us,
            enqueue_us,
        }) {
            SubmitOutcome::Accepted
        } else {
            SubmitOutcome::AdmissionClosed
        }
    }

    /// Submit one menu-bar segment click through the engine lane: the
    /// clicked segment already resolved to an armed select action over its
    /// render-time row (see
    /// [`crate::workspace_indicator::resolve_indicator_click`]);
    /// the immutable render binding (`expected_sid`, `ui_generation`,
    /// `topology_revision`) rides through engine admission into the
    /// pending claim, and the main-thread drain refuses it against the
    /// fresh row instead of interpreting the ordinal against a different
    /// generation. Same unarmed/no-topology gates as a tap select.
    /// Control lane (never silently dropped: every authorized command
    /// reaches the core FIFO in order); a closed inbox refuses as
    /// `AdmissionClosed`, never blocks AppKit.
    pub fn submit_indicator_select(
        &self,
        action: InputSemanticAction,
        expected_sid: u64,
        ui_generation: u64,
        topology_revision: u64,
    ) -> SubmitOutcome {
        if !engine_alive(&self.shared) {
            return SubmitOutcome::AdmissionClosed;
        }
        // Bump before enqueue (see `invalidate_clock`).
        invalidate_clock(&self.shared);
        let (trace_id, intake_us, enqueue_us) = crate::stage_timing::mint(&action)
            .map(|span| {
                crate::stage_timing::record(
                    &self.shared,
                    span.id,
                    crate::stage_timing::stage::INTAKE,
                    span.action,
                    0,
                );
                let enqueue_us = crate::stage_timing::enqueue_stamp();
                (span.id, span.t0_us, enqueue_us)
            })
            .unwrap_or((0, 0, 0));
        if self.inbox.send_control(EngineJob::IndicatorSelect {
            action,
            expected_sid,
            ui_generation,
            topology_revision,
            trace_id,
            intake_us,
            enqueue_us,
        }) {
            SubmitOutcome::Accepted
        } else {
            SubmitOutcome::AdmissionClosed
        }
    }

    /// Request the minimal float toggle for the observed-focus window: sends
    /// a toggle intent through the engine lane, resolved there to the
    /// existing core `ToggleFloat` command with no explicit rect. The
    /// subject is observed truth, never planned focus; with no observed
    /// focus this is refused engine-side (counted), never queued blindly.
    pub fn request_float_toggle(&self) -> SubmitOutcome {
        if !engine_alive(&self.shared) {
            return SubmitOutcome::AdmissionClosed;
        }
        // Bump before enqueue (see `invalidate_clock`).
        invalidate_clock(&self.shared);
        let toggle = InputSemanticAction::ToggleFloat;
        let (trace_id, intake_us, enqueue_us) = crate::stage_timing::mint(&toggle)
            .map(|span| {
                crate::stage_timing::record(
                    &self.shared,
                    span.id,
                    crate::stage_timing::stage::INTAKE,
                    span.action,
                    0,
                );
                let enqueue_us = crate::stage_timing::enqueue_stamp();
                (span.id, span.t0_us, enqueue_us)
            })
            .unwrap_or((0, 0, 0));
        if self.inbox.send_control(EngineJob::InputAction {
            action: toggle,
            trace_id,
            intake_us,
            enqueue_us,
        }) {
            SubmitOutcome::Accepted
        } else {
            SubmitOutcome::AdmissionClosed
        }
    }

    /// Submit one Meta+left gesture ingress (Started, Updated, Released,
    /// or Cancelled) through the SAME world gesture lifecycle the offline
    /// harness traverses, and wait at most `timeout` for the
    /// requester-correlated transient reply (preview outcome plus the
    /// incorporated terminal, if any). Control lane (never silently
    /// dropped); `None` means the engine is gone, the inbox is closed, or
    /// the bound elapsed — the caller cancels the gesture stale. Never
    /// blocks the tap (the tap never calls this). `press_revision` is the
    /// topology revision proven at press time; a drifted revision refuses
    /// stale before dispatch. Core owns targeting, preview, and commit.
    pub fn submit_drag_gesture(
        &self,
        ingress: tiler_core::gesture::GestureIngress,
        press_revision: Option<u64>,
        timeout: Duration,
    ) -> Option<crate::runtime_thread::DragGestureReply> {
        if !engine_alive(&self.shared) {
            return None;
        }
        // Bump before enqueue (see `invalidate_clock`): each gesture
        // ingress is invalidating input, so a mid-flight arrival refuses
        // the in-flight reply as stale instead of actuating over it.
        invalidate_clock(&self.shared);
        let (tx, rx) = mpsc::channel::<crate::runtime_thread::DragGestureReply>();
        if !self.inbox.send_control(EngineJob::DragGesture {
            ingress,
            press_revision,
            reply: tx,
        }) {
            return None;
        }
        rx.recv_timeout(timeout).ok()
    }

    /// Latest genuinely applied retained gesture terminal plus its
    /// monotonic publication counter. The main-thread drag session reads
    /// this to settle a drop whose issuing callback was skipped or dropped
    /// (exact id plus a counter strictly newer than the submit). Read-only
    /// and lock-scope-local: never actuates, never consumes.
    #[cfg(target_os = "macos")]
    pub(crate) fn gesture_settlement_snapshot(
        &self,
    ) -> (
        Option<crate::runtime_shared::PublishedGestureSettlement>,
        u64,
    ) {
        let guard = lock_shared(&self.shared);
        (guard.gesture_settlement, guard.gesture_settlement_seq)
    }

    /// Offline fault injection only: makes the engine thread panic on its
    /// next job, proving panic handling is honest. Never used by
    /// production paths.
    pub fn inject_engine_panic_for_test(&self) -> bool {
        self.inbox.send_control(EngineJob::TestPanic)
    }

    /// Deterministic-test rendezvous only (see [`MidflightHook`]): install
    /// or clear the once-per-flight engine hook. Never used by production
    /// paths; unset before shutdown so no dispatch can block on a test.
    pub fn set_midflight_hook_for_test(&self, hook: Option<MidflightHook>) {
        *lock_shared(&self.shared)
            .midflight_hook
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = hook;
    }

    /// Deterministic-test rendezvous only (see [`PostAcceptHook`]): install
    /// or clear the once-per-accepted-reply engine hook. Never used by
    /// production paths; unset before shutdown so no dispatch can block on
    /// a test.
    pub fn set_post_accept_hook_for_test(&self, hook: Option<PostAcceptHook>) {
        *lock_shared(&self.shared)
            .post_accept_hook
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = hook;
    }

    /// Wait until the engine has processed every job submitted before this
    /// call (FIFO barrier). Returns false on timeout or after stop.
    pub fn flush(&self, timeout: Duration) -> bool {
        let (tx, rx) = mpsc::channel::<()>();
        if !self.inbox.send_control(EngineJob::Barrier(tx)) {
            return false;
        }
        rx.recv_timeout(timeout).is_ok()
    }

    /// Deterministic test-only settlement fence for one app worker: returns
    /// true once every frame batch dispatched for `(pid, generation)` is
    /// terminally accounted by its owning worker (actuated or fenced,
    /// including superseded, stale, redundant, and stop-fenced) AND every
    /// worker-to-engine send attempt predating that accounting is either
    /// engine-processed or dropped (a dropped attempt can never arrive
    /// late). False on the deadline, or when the lifetime is gone but its
    /// exact-generation worker is still alive (conservative refuse: a live
    /// zombie may still be mid-apply). Never sleeps or spins: engine FIFO
    /// barriers plus worker drain-mark events carry the wait.
    ///
    /// Scope is worker-side only: frame-slot batches plus the worker's own
    /// observation and completion sends. Main-thread focus-outbox delivery
    /// (`drain_focus_requests`) is a separate lane this fence does not cover.
    ///
    /// Protocol: flush (the engine dispatches everything submitted so far,
    /// fixing the slot watermark), then wait for a worker mark drained
    /// through it (the batch is accounted, its attempts were made ahead of
    /// the mark), then flush (the engine processes those tails), request one
    /// explicit owner pass (the worker parks event-driven, so no polling
    /// cadence exists to produce it), then wait for a second mark from that
    /// pass (when its attempt count matches the first and nothing is
    /// retained, the post-flush pass proved quiescent). A
    /// terminal (pre-exit) mark short-circuits the second wait: one barrier
    /// after it settles the lifetime, including when the worker parked in
    /// teardown before the baseline was read. Repeats while new work
    /// appears. A missing app or replaced generation settles trivially only
    /// when no exact-generation zombie is still alive. Never used by
    /// production paths.
    pub fn wait_app_settled_for_test(&self, pid: u32, generation: u64, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if Instant::now() >= deadline {
                return false;
            }
            if !self.flush(deadline.saturating_duration_since(Instant::now())) {
                return false;
            }
            // Brief snapshot only; never held across the waits below.
            enum Snapshot {
                /// The lifetime is gone and no exact-generation worker is
                /// still alive: nothing outstanding can arrive late.
                Gone,
                /// The lifetime is gone but its exact-generation worker may
                /// still be mid-apply: refuse instead of overclaiming.
                Refused,
                Live(Arc<FrameSlot>),
            }
            let snapshot = {
                let guard = lock_shared(&self.shared);
                match guard.apps.get(&pid) {
                    None => {
                        if exact_zombie_live(&guard, pid, generation) {
                            Snapshot::Refused
                        } else {
                            Snapshot::Gone
                        }
                    }
                    Some(record) if record.generation != generation => {
                        if exact_zombie_live(&guard, pid, generation) {
                            Snapshot::Refused
                        } else {
                            Snapshot::Gone
                        }
                    }
                    Some(record)
                        if record.terminated
                            && record.worker.as_ref().is_some_and(|h| h.is_finished()) =>
                    {
                        Snapshot::Gone
                    }
                    Some(record) => Snapshot::Live(Arc::clone(&record.frames)),
                }
            };
            match snapshot {
                Snapshot::Refused => return false,
                Snapshot::Gone => {
                    // The flush above drained the tails; one more proves it.
                    if !self.flush(deadline.saturating_duration_since(Instant::now())) {
                        return false;
                    }
                    return true;
                }
                Snapshot::Live(frames) => {
                    if self.wait_slot_settled(&frames, generation, deadline) {
                        return true;
                    }
                    if Instant::now() >= deadline {
                        return false;
                    }
                    // New worker input or a newer batch appeared, or the
                    // worker died mid-fence without a terminal mark:
                    // re-fence while the deadline holds.
                }
            }
        }
    }

    /// One slot-settlement round for a live worker record: flush, drain-mark
    /// waits, flush, quiescence proof. Returns true when settled, false when
    /// the round observed new work (caller re-fences) or the deadline passed.
    fn wait_slot_settled(
        &self,
        frames: &Arc<FrameSlot>,
        generation: u64,
        deadline: Instant,
    ) -> bool {
        let target = frames.current_rev();
        // Snapshot the mark sequence BEFORE arming (arming pokes the owner):
        // a fast owner could otherwise record its eligible first mark
        // between the wake and this baseline, park, and leave the wait below
        // with no later mark to observe.
        let baseline = frames.mark_seq();
        frames.arm_drain_mark();
        // A terminal mark recorded before the baseline still settles: the
        // worker parked in teardown before this round started, so no second
        // mark will ever come. A slot has at most one teardown, so a
        // terminal mark is never stale. Check after the baseline snapshot so
        // one landing in between is reported here instead of being skipped
        // by `wait_drain`'s sequence comparison.
        if frames.terminal_mark(generation, target).is_some() {
            return self.flush(deadline.saturating_duration_since(Instant::now()));
        }
        let Some((_, first)) = frames.wait_drain(baseline, generation, target, deadline) else {
            return false;
        };
        // A terminal mark ends the lifetime: its attempts predate it, so one
        // barrier settles without waiting for a second mark that will never
        // come. Dropped unsent observations need no barrier: they were never
        // enqueued.
        if first.terminal {
            return self.flush(deadline.saturating_duration_since(Instant::now()));
        }
        if !self.flush(deadline.saturating_duration_since(Instant::now())) {
            return false;
        }
        // The owner may have parked immediately after the first mark: no
        // source exists to drive a second pass now that the worker is
        // event-driven. Take a fresh baseline first so a mark recorded
        // before this flush can never masquerade as the post-flush proof,
        // then request exactly one fresh pass: the quiescence proof is
        // causal, never a former polling cadence.
        let second_baseline = frames.mark_seq();
        // Recheck the baseline-independent terminal mark AFTER the snapshot:
        // a teardown racing this point is then either reported here (recorded
        // before the snapshot) or by the wait below (recorded after it).
        if frames.terminal_mark(generation, target).is_some() {
            return self.flush(deadline.saturating_duration_since(Instant::now()));
        }
        frames.request_owner_pass_for_test();
        match frames.wait_drain(second_baseline, generation, target, deadline) {
            Some((_, second)) if second.terminal => {
                self.flush(deadline.saturating_duration_since(Instant::now()))
            }
            Some((_, second))
                if second.sends_attempted == first.sends_attempted
                    && !second.pending
                    && frames.current_rev() == target =>
            {
                true
            }
            // New worker input, a newer batch, or worker death without a
            // terminal mark: the caller re-fences while the deadline holds.
            Some(_) => false,
            None => false,
        }
    }

    /// Current engine-managed facts for one subject window (control lane,
    /// never silently dropped; waits at most `timeout` for the owner
    /// reply). `None` means the engine is gone, the inbox is closed, the
    /// bound elapsed, or the engine no longer manages the window — every
    /// one of those refuses without actuation on the effect owner. Never
    /// blocks input or observation owners (only the caller waits).
    pub fn query_managed_facts(
        &self,
        window: &str,
        timeout: std::time::Duration,
    ) -> Option<crate::runtime_core::EngineManagedFacts> {
        match self.query_managed_facts_read(window, timeout) {
            crate::runtime_core::EngineFactsRead::Managed(facts) => Some(facts),
            crate::runtime_core::EngineFactsRead::Unmanaged
            | crate::runtime_core::EngineFactsRead::NoReply => None,
        }
    }

    /// Discriminated engine-facts read for the dedicated effect owner:
    /// `Managed` carries fresh engine authority; `Unmanaged` is a proven
    /// engine reply that the subject is no longer managed; `NoReply` is an
    /// unproven read (engine down, inbox closed, or the bound elapsed).
    /// Both non-managed variants refuse without actuation — never a guess,
    /// never an admission-pin substitute. Never blocks input or observation
    /// owners (only the caller waits).
    ///
    /// Each query emits one bounded metadata-only line on the caller
    /// (effect owner): window identity plus the discriminated outcome plus
    /// elapsed milliseconds. The engine owner emits the matching
    /// receive/reply pair (see `ManagedFactsQuery` handling), so a live
    /// `noreply-timeout` with no engine `received` for the same window
    /// suggests queue blocking ahead of the query, while `received` without
    /// a timely delivered reply suggests engine-side stall — never inferred
    /// from the refusal token alone. Same-window queries are serialized by
    /// the single effect owner, so window identity plus log order locates
    /// the pair; stderr/ring timestamps order it only approximately.
    /// Logging only; never a gate, timeout, or retry change.
    pub fn query_managed_facts_read(
        &self,
        window: &str,
        timeout: std::time::Duration,
    ) -> crate::runtime_core::EngineFactsRead {
        use crate::runtime_shared::engine_alive;
        let start = std::time::Instant::now();
        if !engine_alive(&self.shared) {
            eprintln!(
                "{}",
                Self::format_engine_facts_query_line(
                    window,
                    "noreply-engine-down",
                    start.elapsed()
                )
            );
            return crate::runtime_core::EngineFactsRead::NoReply;
        }
        let (tx, rx) = mpsc::channel::<Option<crate::runtime_core::EngineManagedFacts>>();
        if !self.inbox.send_control(EngineJob::ManagedFactsQuery {
            window: window.to_owned(),
            reply: tx,
        }) {
            eprintln!(
                "{}",
                Self::format_engine_facts_query_line(
                    window,
                    "noreply-inbox-closed",
                    start.elapsed()
                )
            );
            return crate::runtime_core::EngineFactsRead::NoReply;
        }
        let (outcome, token) = match rx.recv_timeout(timeout) {
            Ok(Some(facts)) => (
                crate::runtime_core::EngineFactsRead::Managed(facts),
                "managed",
            ),
            Ok(None) => (crate::runtime_core::EngineFactsRead::Unmanaged, "unmanaged"),
            Err(err) => (
                crate::runtime_core::EngineFactsRead::NoReply,
                Self::engine_facts_noreply_token(&err),
            ),
        };
        eprintln!(
            "{}",
            Self::format_engine_facts_query_line(window, token, start.elapsed())
        );
        outcome
    }

    /// Discriminate a failed engine-facts wait: a bound elapse stays
    /// `noreply-timeout`, while a dropped reply sender (engine received then
    /// exited without replying) reports `noreply-disconnected`. Pure mapping;
    /// the read stays `NoReply` either way.
    pub(crate) fn engine_facts_noreply_token(
        err: &std::sync::mpsc::RecvTimeoutError,
    ) -> &'static str {
        match err {
            std::sync::mpsc::RecvTimeoutError::Timeout => "noreply-timeout",
            std::sync::mpsc::RecvTimeoutError::Disconnected => "noreply-disconnected",
        }
    }

    /// One bounded metadata-only engine-facts query line for the dedicated
    /// effect owner: window identity plus the discriminated outcome plus
    /// elapsed milliseconds. Pure (the query above is the only emitter).
    /// Window is the `"<pid>_<wid>"` identity — never titles, paths, or
    /// posted values. Outcome is one fixed token from the query above.
    pub(crate) fn format_engine_facts_query_line(
        window: &str,
        outcome: &str,
        elapsed: std::time::Duration,
    ) -> String {
        let flat: String = window
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let collapsed = flat.split_whitespace().collect::<Vec<_>>().join(" ");
        let safe = if collapsed.is_empty() {
            "unspecified".to_owned()
        } else if collapsed.chars().count() > 32 {
            collapsed.chars().take(32).collect()
        } else {
            collapsed
        };
        format!(
            "tiler-macos send engine-facts query window={safe} outcome={outcome} elapsed_ms={}",
            elapsed.as_millis().min(u128::from(u64::MAX)) as u64,
        )
    }

    /// Query the engine's retained workspace occupancy (control lane, never
    /// silently dropped; waits at most `timeout` for the owner reply).
    /// `None` means the engine is gone, the inbox is closed, or the bound
    /// elapsed — the caller renders `Unknown`, never a stale report. Never
    /// blocks input or observation owners (only the caller waits).
    pub fn query_workspace_occupancy(
        &self,
        timeout: std::time::Duration,
    ) -> Option<WorkspaceOccupancyReport> {
        if !engine_alive(&self.shared) {
            return None;
        }
        let (tx, rx) = mpsc::channel::<WorkspaceOccupancyReport>();
        if !self
            .inbox
            .send_control(EngineJob::WorkspaceOccupancyQuery { reply: tx })
        {
            return None;
        }
        rx.recv_timeout(timeout).ok()
    }

    /// Drain queued focus requests (dispatched, never verified). Freshness
    /// is re-checked here: requests whose app was terminated or relaunched
    /// since dispatch are dropped counted instead of delivered, closing the
    /// race between dispatch and terminate. Revision staleness is fenced
    /// too: requests from a superseded topology revision drain stale after
    /// a display/Space change mid-plan instead of dispatching.
    pub fn drain_focus_requests(&self) -> Vec<FocusRequest> {
        // Snapshot live generations without holding shared across the focus
        // lock (order is shared-then-focus; here sequential is enough).
        let (live, revision): (BTreeMap<u32, (u64, bool)>, u64) = {
            let guard = lock_shared(&self.shared);
            (
                guard
                    .apps
                    .iter()
                    .map(|(pid, record)| (*pid, (record.generation, record.terminated)))
                    .collect(),
                guard.topology_revision,
            )
        };
        let mut queue = lock_focus(&self.focus_queue);
        let requests = std::mem::take(&mut *queue);
        drop(queue);
        let mut fresh = Vec::with_capacity(requests.len());
        let mut stale = 0u64;
        for request in requests {
            let live_match = live
                .get(&request.pid)
                .is_some_and(|(generation, terminated)| {
                    *generation == request.generation && !terminated
                });
            // Synthetic commands carry revision 0 against revision 0 and
            // pass; native commands must match the live fence.
            let revision_match = request.topology_revision == revision;
            if live_match && revision_match {
                fresh.push(request);
            } else {
                stale += 1;
            }
        }
        if stale > 0 {
            lock_shared(&self.shared).diagnostics.stale_dropped += stale;
            emit(&self.shared, 0, 0, 0, "focus", "stale-drained", stale);
        }
        fresh
    }

    /// Snapshot of structured diagnostics.
    pub fn diagnostics(&self) -> RuntimeDiagnostics {
        let mut guard = lock_shared(&self.shared);
        guard.diagnostics.apps_live = guard.apps.values().filter(|r| !r.terminated).count();
        guard.diagnostics.clone()
    }

    /// Snapshot of the structured lifecycle log.
    pub fn log_snapshot(&self) -> Vec<LifecycleLogEntry> {
        lock_shared(&self.shared).log.iter().cloned().collect()
    }

    /// Snapshot of the last desired geometry the core planned.
    pub fn last_desired_geometry(&self) -> Vec<DesiredFrame> {
        lock_shared(&self.shared).last_desired.clone()
    }

    /// Outstanding native creation authorizations from the last applied
    /// reply, with the native order (SIDs) each was first published under.
    /// Read-only: the create leg still executes against its live pre-order
    /// and reports the genuine orders around the write; the baseline names
    /// the mint-time order the core settles an uncorrelated attempt
    /// against. Empty when no desire is outstanding.
    pub fn native_creation_requests(&self) -> Vec<NativeCreationRequest> {
        lock_shared(&self.shared).last_native_creations.clone()
    }

    /// Test-only condition wait over structured diagnostics: parks on the
    /// shared-state [`Condvar`] (armed lazily under the same lock) and
    /// wakes only on actual relevant mutations (ring emits, reply /
    /// completion counts, and the explicitly notified counter sites) -
    /// never on timers, idle passes, or worker polling. The predicate
    /// evaluates on an owned snapshot with the lock released (it may call
    /// handle snapshot readers, never a blocking wait); a sequence
    /// recheck under the lock before parking closes the lost-wake race.
    /// Returns the satisfying snapshot, or `None` if the bound elapsed
    /// first (the bound is a genuine failure bound, never an ignored
    /// timeout). Never used by production paths.
    pub fn wait_diagnostics_for_test(
        &self,
        timeout: Duration,
        wanted: impl Fn(&RuntimeDiagnostics) -> bool,
    ) -> Option<RuntimeDiagnostics> {
        let deadline = Instant::now() + timeout;
        let wake = {
            let mut guard = lock_shared(&self.shared);
            if guard.test_wake.is_none() {
                guard.test_wake = Some(Arc::new(Condvar::new()));
            }
            guard.test_wake.clone().expect("armed")
        };
        loop {
            let (snapshot, seq) = {
                let mut guard = lock_shared(&self.shared);
                guard.diagnostics.apps_live = guard.apps.values().filter(|r| !r.terminated).count();
                (guard.diagnostics.clone(), guard.test_seq)
            };
            if wanted(&snapshot) {
                return Some(snapshot);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let guard = lock_shared(&self.shared);
            if guard.test_seq != seq {
                continue;
            }
            // Poison-tolerant like `lock_shared`: a supervised-owner panic
            // must stay observable, never wedge the waiter.
            let _ = wake
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }

    /// Test-only condition wait over the lifecycle ring: same arming and
    /// wake discipline as [`RuntimeHandle::wait_diagnostics_for_test`].
    /// The predicate sees the ring snapshot as a slice. Returns the
    /// satisfying snapshot, or `None` on bound elapse. Never used by
    /// production paths.
    pub fn wait_log_for_test(
        &self,
        timeout: Duration,
        wanted: impl Fn(&[LifecycleLogEntry]) -> bool,
    ) -> Option<Vec<LifecycleLogEntry>> {
        let deadline = Instant::now() + timeout;
        let wake = {
            let mut guard = lock_shared(&self.shared);
            if guard.test_wake.is_none() {
                guard.test_wake = Some(Arc::new(Condvar::new()));
            }
            guard.test_wake.clone().expect("armed")
        };
        loop {
            let (snapshot, seq) = {
                let guard = lock_shared(&self.shared);
                (
                    guard.log.iter().cloned().collect::<Vec<_>>(),
                    guard.test_seq,
                )
            };
            if wanted(&snapshot) {
                return Some(snapshot);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let guard = lock_shared(&self.shared);
            if guard.test_seq != seq {
                continue;
            }
            // Poison-tolerant like `lock_shared`: a supervised-owner panic
            // must stay observable, never wedge the waiter.
            let _ = wake
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }

    #[cfg(test)]
    pub(crate) fn rejected_scoped_seq_for_test(&self, pid: u32) -> Option<u64> {
        lock_shared(&self.shared)
            .apps
            .get(&pid)
            .and_then(|app| app.rejected_seq)
    }

    /// Test-only condition wait over the last desired geometry: same
    /// arming and wake discipline as
    /// [`RuntimeHandle::wait_diagnostics_for_test`]. The predicate sees
    /// the desired-plan snapshot as a slice. Returns the satisfying
    /// snapshot, or `None` on bound elapse. Never used by production
    /// paths.
    pub fn wait_desired_for_test(
        &self,
        timeout: Duration,
        wanted: impl Fn(&[DesiredFrame]) -> bool,
    ) -> Option<Vec<DesiredFrame>> {
        let deadline = Instant::now() + timeout;
        let wake = {
            let mut guard = lock_shared(&self.shared);
            if guard.test_wake.is_none() {
                guard.test_wake = Some(Arc::new(Condvar::new()));
            }
            guard.test_wake.clone().expect("armed")
        };
        loop {
            let (snapshot, seq) = {
                let guard = lock_shared(&self.shared);
                (guard.last_desired.clone(), guard.test_seq)
            };
            if wanted(&snapshot) {
                return Some(snapshot);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            let guard = lock_shared(&self.shared);
            if guard.test_seq != seq {
                continue;
            }
            // Poison-tolerant like `lock_shared`: a supervised-owner panic
            // must stay observable, never wedge the waiter.
            let _ = wake
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|poison| poison.into_inner());
        }
    }

    /// Snapshot of the last applied reply presentation (border/underlay
    /// shapes, pager content, tick-time foreground token). The tile main
    /// thread renders these shapes through the existing native carriers,
    /// revalidating liveness plus the fresh native safety vetoes before
    /// painting.
    pub fn last_presentation(&self) -> tiler_core::world_report::WorldPresentationV4 {
        lock_shared(&self.shared).last_presentation.clone()
    }

    /// Snapshot of the last applied reply workspace bindings for the
    /// menu-bar pager (native desktop to logical workspace, current and
    /// hidden domains). The tile main thread maps native SIDs to pager
    /// content through these rows with a current-reply live lookup.
    pub fn last_pager_bindings(&self) -> Vec<crate::pager::PagerWorkspaceBinding> {
        lock_shared(&self.shared).last_pager_bindings.clone()
    }

    /// Monotonic indicator revision of applied replies whose workspace
    /// desires or pager presentation changed: the menu-bar change trigger
    /// so a toggle reply repaints the checkmark before any topology or
    /// observation tick moves.
    pub fn indicator_revision(&self) -> u64 {
        lock_shared(&self.shared).indicator_revision
    }

    /// One coherent indicator snapshot: the last applied reply
    /// presentation plus its workspace bindings, its workspace desires
    /// (every row, including unbound), and its core generation — cloned
    /// under the SAME lock so the tick projects and the drain verifies
    /// against one reply, never a torn mix. A binding-map absence is NOT
    /// unbound proof; only an explicit `trailing` desire plus an explicit
    /// `None` binding names the spare.
    pub fn last_indicator_snapshot(
        &self,
    ) -> (
        tiler_core::world_report::WorldPresentationV4,
        Vec<crate::pager::PagerWorkspaceBinding>,
        Vec<tiler_core::world_report::WorkspaceDesire>,
        String,
    ) {
        let guard = lock_shared(&self.shared);
        (
            guard.last_presentation.clone(),
            guard.last_pager_bindings.clone(),
            guard.last_workspace_desires.clone(),
            guard.last_core_generation.clone(),
        )
    }

    /// [`last_indicator_snapshot`] plus the same reply's proven
    /// detached-fullscreen indicator rows: the render projection needs the
    /// provider behind a detached current highlight, and it must come from
    /// the SAME applied reply as the presentation/desires so a torn pair
    /// can never highlight a stale identity. The `capture` field is that
    /// reply's accepted-capture provenance: the tile main thread compares it
    /// with the occupancy query's stamp and the live topology revision so a
    /// mixed pull is held instead of painted. The click-verification read
    /// above deliberately stays its own lock pass (it needs no detached
    /// evidence and never clones one just to discard it).
    pub fn last_indicator_render_snapshot(&self) -> IndicatorRenderSnapshot {
        let guard = lock_shared(&self.shared);
        IndicatorRenderSnapshot {
            presentation: guard.last_presentation.clone(),
            bindings: guard.last_pager_bindings.clone(),
            desires: guard.last_workspace_desires.clone(),
            core_generation: guard.last_core_generation.clone(),
            revision: guard.last_reply_revision,
            observation_seq: guard.last_reply_observation_seq,
            detached: guard.last_detached_currents.clone(),
            capture: guard
                .last_occupancy_capture
                .as_ref()
                .and_then(|capture| capture.provenance.clone()),
        }
    }

    /// Current generation for a live app, if any.
    pub fn app_generation(&self, pid: u32) -> Option<u64> {
        lock_shared(&self.shared)
            .apps
            .get(&pid)
            .map(|r| r.generation)
    }

    /// Whether the runtime can still admit work. False once stopped and
    /// false when an engine/input owner unexpectedly died: admission to a
    /// dead engine is closed.
    pub fn is_running(&self) -> bool {
        let guard = lock_shared(&self.shared);
        if guard.admission_closed {
            return false;
        }
        let engine_dead = guard
            .engine_handle
            .as_ref()
            .is_some_and(|h| h.is_finished());
        let input_dead = guard.input_handle.as_ref().is_some_and(|h| h.is_finished());
        !(engine_dead || input_dead)
    }

    /// Stop everything under one global deadline: close admission,
    /// invalidate queued work (including queued focus), signal every owner,
    /// close the log channel last (so teardown logs still land before the
    /// logger drains and disconnects), then join only threads proven
    /// exited. A panic, a missed deadline, a returned unclean
    /// teardown, or an unexpected EOS is dirty, never clean — and so is any
    /// previously reaped panic/unclean or any retained preexisting zombie.
    /// Timed-out handles are retained for [`RuntimeHandle::reap`] and block
    /// overlapping replacement generations until reaped. The terminal report
    /// is cached: a repeated stop replays the exact terminal report instead
    /// of hiding a panic/timeout/unclean behind `AlreadyStopped`.
    pub fn shutdown(&self, deadline: Duration) -> ShutdownReport {
        let start = Instant::now();
        // Fast path: replay the exact cached terminal report.
        {
            let guard = lock_shared(&self.shared);
            if let Some(terminal) = guard.terminal.clone() {
                return terminal;
            }
        }
        {
            let mut guard = lock_shared(&self.shared);
            guard.admission_closed = true;
            guard.stop_engine.store(true, Ordering::SeqCst);
            guard.stop_input.store(true, Ordering::SeqCst);
            let slots: Vec<Arc<FrameSlot>> =
                guard.apps.values().map(|r| Arc::clone(&r.frames)).collect();
            let focus_slots: Vec<Arc<FocusSlot>> =
                guard.apps.values().map(|r| Arc::clone(&r.focus)).collect();
            let membership_slots: Vec<Arc<crate::detached_membership::MembershipProbeSlot>> = guard
                .apps
                .values()
                .map(|r| Arc::clone(&r.membership))
                .collect();
            let stops: Vec<Arc<AtomicBool>> =
                guard.apps.values().map(|r| Arc::clone(&r.stop)).collect();
            for slot in &slots {
                slot.stop();
            }
            for slot in &focus_slots {
                slot.stop();
            }
            for slot in &membership_slots {
                slot.stop();
            }
            for stop in &stops {
                stop.store(true, Ordering::SeqCst);
            }
            let (control_dropped, data_dropped) = self.inbox.close_and_drain();
            guard.diagnostics.invalidated_on_stop += control_dropped + data_dropped;
            // Queued focus dies with the runtime; it must never dispatch
            // after stop.
            let dropped = {
                let mut queue = lock_focus(&self.focus_queue);
                let dropped = queue.len() as u64;
                queue.clear();
                dropped
            };
            guard.diagnostics.invalidated_on_stop += dropped;
        }
        emit(&self.shared, 0, 0, 0, "shutdown", "stop-signalled", 0);
        // Wake parked owners without holding the shared lock.
        if let Some(owner) = lock_shared(&self.shared).input_thread.clone() {
            owner.wake();
        }
        self.inbox.wake_all();

        // Bounded wait for actual exits; 1 ms slices only bound join
        // latency, they do not gate correctness. Exit is observed on the
        // handles directly, never under the shared lock. The logger is
        // excluded here: its channel closes after the rest so teardown logs
        // land first.
        let deadline_at = start + deadline;
        loop {
            let done = {
                let guard = lock_shared(&self.shared);
                let engine_done = guard.engine_handle.as_ref().is_none_or(|h| h.is_finished());
                let input_done = guard.input_handle.as_ref().is_none_or(|h| h.is_finished());
                let apps_done = guard
                    .apps
                    .values()
                    .all(|r| r.worker.as_ref().is_some_and(|h| h.is_finished()));
                let zombies_done = guard.zombies.iter().all(|z| z.is_finished());
                engine_done && input_done && apps_done && zombies_done
            };
            if done || Instant::now() >= deadline_at {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }

        // Close the log channel now that teardown logs are queued; the
        // logger drains the buffered records and exits on disconnect under
        // the remaining deadline. Later ring-only records are not sent.
        let log_tx = lock_shared(&self.shared).log_tx.take();
        drop(log_tx);
        let logger_grace = deadline_at.saturating_duration_since(Instant::now());
        let logger_wait = logger_grace.min(Duration::from_millis(200));
        let logger_until = Instant::now() + logger_wait;
        while Instant::now() < logger_until {
            let done = lock_shared(&self.shared)
                .logger_handle
                .as_ref()
                .is_none_or(|h| h.is_finished());
            if done {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }

        // Take every handle under the lock, then join only proven exits
        // without holding it. Preexisting zombies ride along so finished ones
        // join now and the rest keep counting toward the dirty outcome.
        let pending: Vec<LiveHandle> = take_live_handles(&mut lock_shared(&self.shared));
        let (joined, panics, unclean, retained) = join_exited(pending);
        {
            let mut guard = lock_shared(&self.shared);
            guard.zombies.extend(retained);
            if panics > 0 {
                guard.diagnostics.worker_panics_observed += panics as u64;
            }
            if unclean > 0 {
                guard.diagnostics.worker_unclean_observed += unclean as u64;
            }
            // Persistent honest evidence: previously reaped panics/unclean,
            // retained handles, and unexpected EOS all poison the outcome.
            let outcome = classify_shutdown(
                guard.diagnostics.worker_panics_observed,
                guard.zombies.len(),
                guard.diagnostics.worker_unclean_observed,
                guard.diagnostics.unexpected_eos,
            );
            let outcome_token: &'static str = match outcome {
                ShutdownOutcome::Clean => "clean",
                ShutdownOutcome::DirtyTimeout => "dirty-timeout",
                ShutdownOutcome::Unclean => "unclean",
                ShutdownOutcome::Panic => "panic",
                ShutdownOutcome::AlreadyStopped => "already-stopped",
            };
            let report = ShutdownReport {
                outcome,
                elapsed_ms: start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64,
                joined,
                retained: guard.zombies.len(),
                panics: guard.diagnostics.worker_panics_observed as usize,
                unclean: guard.diagnostics.worker_unclean_observed as usize,
            };
            guard.terminal = Some(report.clone());
            // Best effort under the same lock: the logger may already be
            // gone; the ring entry above is the durable copy.
            guard.log(0, 0, 0, "shutdown", outcome_token, joined as u64);
            drop(guard);
            emit(&self.shared, 0, 0, 0, "shutdown", "reported", 0);
            report
        }
    }

    /// Reap handles retained after a dirty shutdown. Takes the retained set
    /// under the lock, joins only proven exits outside it; the rest stay
    /// retained and keep blocking overlapping replacement generations.
    /// Panic and unclean evidence persists in diagnostics, so a later
    /// shutdown still reports honestly.
    /// Reap handles retained after a dirty shutdown. Takes the retained set
    /// under the lock, then joins only proven exits outside it; the rest stay
    /// retained and keep blocking overlapping replacement generations.
    /// Panic and unclean evidence persists in diagnostics, so a later
    /// shutdown still reports honestly.
    pub fn reap(&self) -> ReapReport {
        let zombies = std::mem::take(&mut lock_shared(&self.shared).zombies);
        let (reaped, panics, unclean, remaining) = join_exited(zombies);
        if panics > 0 {
            lock_shared(&self.shared).diagnostics.worker_panics_observed += panics as u64;
        }
        if unclean > 0 {
            lock_shared(&self.shared)
                .diagnostics
                .worker_unclean_observed += unclean as u64;
        }
        // Reap-side evidence is observable in the ring too.
        if panics > 0 || unclean > 0 {
            emit(
                &self.shared,
                0,
                0,
                0,
                "reap",
                if panics > 0 {
                    "panic-reaped"
                } else {
                    "unclean-reaped"
                },
                reaped as u64,
            );
        }
        let mut guard = lock_shared(&self.shared);
        guard.zombies.extend(remaining);
        let remaining_count = guard.zombies.len();
        ReapReport {
            reaped,
            panics,
            unclean,
            remaining: remaining_count,
        }
    }
}

/// Dropping the final owning handle never leaves owners running forever:
/// it signals every stop flag — engine, input, AND each app worker (whose
/// stop flag plus frame-slot stop wakes a worker parked in its multiplex
/// wait) — closes the log channel so the logger drains queued records and
/// exits, unparks the input thread, and wakes the inbox without blocking
/// or joining. Dropping a borrowed clone is a no-op: per-leg
/// effect backends must never stop the live engine when their factory or
/// backend drops. A forgotten or failed-start handle therefore still tears
/// down once its last owner is gone; [`RuntimeHandle::shutdown`] remains
/// the bounded, report-carrying path.
/// Never panics.
impl Drop for RuntimeHandle {
    fn drop(&mut self) {
        // Borrowed clone: the live runtime keeps its owners. Only the
        // final handle (the exact last live count) tears down. The count
        // lives in `Shared` and is held solely by handles — never by the
        // supervised threads, which hold `shared` itself — so, unlike a
        // `shared` strong-count, it names handles exactly, including the
        // second-leg send factory the controller drops without spawning
        // once its owner thread already exists.
        {
            let mut guard = lock_shared(&self.shared);
            if guard.handles_live > 1 {
                guard.handles_live -= 1;
                return;
            }
            guard.handles_live = 0;
        }
        let (input_thread, log_tx) = match self.shared.lock() {
            Ok(mut guard) => {
                guard.stop_engine.store(true, Ordering::SeqCst);
                guard.stop_input.store(true, Ordering::SeqCst);
                // Signal every app worker and wake its frame slot: without
                // this a worker parked in `wait_versioned_timeout` (or in a
                // backend pump) would retain its `Shared` Arc forever after
                // the handle is gone. No join here — exit is asynchronous.
                for record in guard.apps.values() {
                    record.stop.store(true, Ordering::SeqCst);
                    record.frames.stop();
                    record.focus.stop();
                    record.membership.stop();
                }
                (guard.input_thread.clone(), guard.log_tx.take())
            }
            Err(poison) => {
                let mut guard = poison.into_inner();
                guard.stop_engine.store(true, Ordering::SeqCst);
                guard.stop_input.store(true, Ordering::SeqCst);
                for record in guard.apps.values() {
                    record.stop.store(true, Ordering::SeqCst);
                    record.frames.stop();
                    record.focus.stop();
                    record.membership.stop();
                }
                (guard.input_thread.clone(), guard.log_tx.take())
            }
        };
        // Disconnect the logger so it drains and exits; dropping a clone of
        // a borrowed handle never reaches here.
        drop(log_tx);
        if let Some(owner) = input_thread {
            owner.wake();
        }
        self.inbox.wake_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_id_round_trip() {
        let id = window_id(1001, 77);
        assert_eq!(id, "1001_77");
        assert_eq!(parse_window_id(&id), Some((1001, 77)));
        assert_eq!(parse_window_id("nope"), None);
        assert_eq!(parse_window_id("1_2_3"), None);
        // The minted identity must satisfy the core opaque-ID alphabet
        // used by the focus/move validation gates.
        assert!(tiler_core::bounds::is_opaque_id(&id));
    }

    #[test]
    fn config_validation_fails_closed() {
        let mut cfg = RuntimeConfig::default();
        cfg.validate().unwrap();
        cfg.engine_queue_depth = 0;
        assert!(cfg.validate().is_err());
        cfg.engine_queue_depth = 8;
        cfg.focus_key = cfg.move_key;
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn engine_facts_query_line_names_window_outcome_and_elapsed() {
        // Correlated requester line for the inverse `engine-facts-noreply`:
        // window identity plus the discriminated outcome plus elapsed ms.
        // Token-only (never titles, paths, or posted values).
        for outcome in [
            "managed",
            "unmanaged",
            "noreply-engine-down",
            "noreply-inbox-closed",
            "noreply-timeout",
            "noreply-disconnected",
        ] {
            let line = RuntimeHandle::format_engine_facts_query_line(
                "4242_7",
                outcome,
                std::time::Duration::from_millis(12),
            );
            assert!(
                line.contains("tiler-macos send engine-facts query"),
                "{line}"
            );
            assert!(line.contains("window=4242_7"), "{line}");
            assert!(line.contains(&format!("outcome={outcome}")), "{line}");
            assert!(line.contains("elapsed_ms=12"), "{line}");
        }
        // Control chars collapse; empty withholds instead of guessing.
        let line = RuntimeHandle::format_engine_facts_query_line(
            "4242_7\ninjected",
            "noreply-timeout",
            std::time::Duration::from_millis(0),
        );
        assert!(!line.contains('\n'), "{line}");
        assert!(line.contains("window=4242_7 injected"), "{line}");
        let line = RuntimeHandle::format_engine_facts_query_line(
            "",
            "managed",
            std::time::Duration::from_millis(1),
        );
        assert!(line.contains("window=unspecified"), "{line}");
    }

    #[test]
    fn engine_facts_noreply_token_discriminates_timeout_from_disconnect() {
        // Transport semantic: an empty wait times out; a dropped sender
        // disconnects. The query maps each to its own requester token while
        // both read `NoReply`.
        let (_held, empty) =
            std::sync::mpsc::channel::<Option<crate::runtime_core::EngineManagedFacts>>();
        let err = empty
            .recv_timeout(std::time::Duration::from_millis(0))
            .expect_err("empty wait must time out");
        assert_eq!(
            RuntimeHandle::engine_facts_noreply_token(&err),
            "noreply-timeout"
        );
        let (tx, dropped) =
            std::sync::mpsc::channel::<Option<crate::runtime_core::EngineManagedFacts>>();
        drop(tx);
        let err = dropped
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect_err("dropped sender must disconnect");
        assert_eq!(
            RuntimeHandle::engine_facts_noreply_token(&err),
            "noreply-disconnected"
        );
    }
}
