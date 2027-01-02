#![forbid(unsafe_code)]

//! Shared runtime lifecycle state (ownership, watermark, logging).
//!
//! Split from [`crate::runtime`]: the single shared [`Shared`] cell plus
//! its lock helpers, arrival-clock advance, ring logging, and admission
//! liveness — the state every submitter leg, worker rebind path, and engine
//! fence reads. [`crate::runtime`] keeps the client façade
//! ([`crate::runtime::RuntimeHandle`]); per-app lifetime admission lives in
//! [`crate::runtime_apps`]. No threads are spawned here; no behavior changes
//! with the move (call sites keep working through `runtime` re-exports).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Condvar, Mutex, atomic::AtomicBool};
use std::time::Instant;

use crate::runtime_lifecycle::{
    EngineExit, InputExit, LiveHandle, LoggerExit, ShutdownReport, WorkerExit,
};
use crate::runtime_log::LogEvent;
use crate::runtime_thread::{FocusSlot, FrameSlot};
use crate::runtime_types::{
    ClaimedSelect, DesiredFrame, FocusEvidence, FocusRequest, LifecycleLogEntry, NativeContext,
    RuntimeConfig, RuntimeDiagnostics,
};
use crate::topology::TopologySnapshot;
use crate::world_sequencer::ObservationClock;

/// Cap for the structured lifecycle log; oldest entries rotate out.
const LOG_CAP: usize = 512;

/// A created input owner registered for stop wake (see
/// [`Shared::input_thread`]). The native signal is the one the source
/// installed for its runloop park; portable sources leave it `None` and
/// exit on the `unpark` after their sticky stop check.
#[derive(Debug, Clone)]
pub(crate) struct InputOwner {
    pub(crate) thread: std::thread::Thread,
    pub(crate) stop_wake: Option<crate::ffi::MainWakeSignal>,
}

impl InputOwner {
    /// Wake a parked input owner after `stop_input` is stored. Both wakes
    /// are best-effort carriers; the sticky flag remains the truth.
    pub(crate) fn wake(&self) {
        self.thread.unpark();
        if let Some(wake) = &self.stop_wake {
            wake.signal();
        }
    }
}

pub(crate) struct AppRecord {
    pub(crate) generation: u64,
    pub(crate) terminated: bool,
    pub(crate) rejected_seq: Option<u64>,
    pub(crate) stop: Arc<AtomicBool>,
    pub(crate) frames: Arc<FrameSlot>,
    /// Latest-wins focus slot for the owning AX worker (the SAME owner
    /// that observed the window dispatches focus). Stopped alongside
    /// `frames` on terminate/shutdown/drop so queued focus never outlives
    /// its lifetime.
    pub(crate) focus: Arc<FocusSlot>,
    /// Bounded read-only detached-membership request slot for the SAME
    /// owner: the select routes ask it for one ordered bracket read and the
    /// owner services it on its own thread. Stopped alongside `frames` so a
    /// waiter refuses immediately instead of timing out.
    pub(crate) membership: Arc<crate::detached_membership::MembershipProbeSlot>,
    /// Backend readiness set by the worker inside its owning thread: `None`
    /// while the backend is still being created, `Ok(())` once it exists,
    /// `Err` when creation was refused. Polled by [`RuntimeHandle::launch_app`]
    /// (bounded) and [`RuntimeHandle::worker_ready`].
    pub(crate) ready: Arc<Mutex<Option<Result<(), crate::runtime_types::WorkerStartupFailure>>>>,
    pub(crate) worker: Option<std::thread::JoinHandle<WorkerExit>>,
    pub(crate) worker_name: String,
}

impl Shared {
    pub(crate) fn reject_scoped_observation(&mut self, pid: u32, generation: u64, seq: u64) {
        if let Some(app) = self.apps.get_mut(&pid)
            && app.generation == generation
            && !app.terminated
        {
            app.rejected_seq = Some(seq);
        }
    }
}

/// Latest-wins AppKit display legs for the send effect owner; published
/// at startup, on screen-parameter notification, and to recover a cleared
/// slot — never on a quiet populated poll. Cleared on invalidation.
#[derive(Debug, Clone, Default)]
pub struct PublishedDisplayInputs {
    pub displays: Vec<crate::topology::DisplayGeometry>,
    pub separate: Option<bool>,
}

/// Live native-context cell: the single shared source every setter leg,
// the worker rebind path, and the engine read on every fence. Replaced
// wholesale per snapshot, never mutated in place, so readers always see
// one consistent revision. Plain data only.
//
// The cell also carries a coalesced invalidation generation: every
// revision-changing publication (a new fingerprint, a clear, or a
// clear-then-republish even at an identical revision) plus every verified
// arrival request bumps it exactly once. Bursts coalesce (many bumps, one
// pending mark). Each per-app owner consumes the generation once per pump:
// a bump requests one whole-owner reread on the next owner pump even when
// the backstop is silent and the revision is unchanged (arrival). The
// generation is consumed even when the reread fails (no stale retry
// loops); the backstop recovers and only a new bump rereads again.
#[derive(Debug, Clone, Default)]
pub struct NativeContextCell {
    state: Arc<Mutex<CellState>>,
    /// Per-app-owner runloop signals registered at worker startup. Every
    /// sticky publication that a parked owner must notice (context change,
    /// explicit reread request, main-thread frontmost update, deferred
    /// arrival-capture bind) signals them AFTER committing that state, so
    /// no owner needs an unrelated native event to make progress. Empty
    /// for standalone/test cells; registration is lifetime-scoped.
    workers: WorkerWakes,
}

#[derive(Debug, Clone, Default)]
struct WorkerWakes(Arc<Mutex<WorkerWakeState>>);

#[derive(Debug, Default)]
struct WorkerWakeState {
    next_token: u64,
    signals: Vec<(u64, crate::ffi::MainWakeSignal)>,
}

impl WorkerWakes {
    fn register(&self, signal: crate::ffi::MainWakeSignal) -> u64 {
        let mut state = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        state.next_token = state.next_token.wrapping_add(1).max(1);
        let token = state.next_token;
        state.signals.push((token, signal));
        token
    }

    fn remove(&self, token: u64) {
        self.0
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .signals
            .retain(|(registered, _)| *registered != token);
    }

    fn wake_all(&self) {
        let signals: Vec<crate::ffi::MainWakeSignal> = self
            .0
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .signals
            .iter()
            .map(|(_, signal)| signal.clone())
            .collect();
        for signal in signals {
            signal.signal();
        }
    }
}

/// Lifetime-scoped owner registration in a [`NativeContextCell`]. Dropping
/// it (worker exit on every path) removes the signal, so ended app
/// generations never accumulate wake targets.
#[derive(Debug)]
pub(crate) struct WorkerWakeRegistration {
    cell: NativeContextCell,
    token: u64,
}

impl Drop for WorkerWakeRegistration {
    fn drop(&mut self) {
        self.cell.workers.remove(self.token);
    }
}

#[derive(Debug, Clone, Default)]
struct CellState {
    ctx: Option<Arc<NativeContext>>,
    generation: u64,
    /// Exact engine-accepted CG-alive held WIDs per PID, fenced by
    /// context revision + owner launch generation: roster lifetimes an
    /// accepted read retained solely on fresh complete CG ownership.
    /// The owning per-app backend reads exactly its own PID entry to
    /// arm bounded close recovery; no other PID's hold ever arms it.
    /// Only NONEMPTY holds are stored: an absent entry is the single
    /// authoritative no-hold state (never published, authoritatively
    /// emptied, terminated, or context-cleared — all remove the entry),
    /// so owners clear their scheduler on absence and empty reports
    /// against an absent entry store nothing and wake nobody.
    cg_held: std::collections::BTreeMap<u32, Arc<PublishedCgHeld>>,
    /// Latest core focused-fullscreen game pause (see
    /// `publish_game_paused`): while true, owners suspend periodic
    /// recovery deadlines. Plain sticky data; owners re-read it on
    /// every pump/park decision, never infer it.
    game_paused: bool,
}

/// One authoritative CG-held publication for a PID: exact accepted
/// held WIDs (sorted/unique, always NONEMPTY — absence of an entry is
/// the authoritative empty/no-hold state) fenced by the context
/// revision and owner launch generation that produced them. Owners
/// arm only entries matching BOTH fences, so a post-invalidation or
/// relaunched owner can never adopt a stale hold handed off for a
/// dead context/lifetime. Plain data only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PublishedCgHeld {
    pub revision: u64,
    pub generation: u64,
    pub wids: Arc<[u32]>,
}

impl NativeContextCell {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register one owning worker's runloop signal; the returned guard
    /// removes it on worker exit. A worker registers before its backend can
    /// publish, so a context/frontmost/reread publication landing during
    /// startup already targets it.
    pub(crate) fn attach_worker(
        &self,
        signal: crate::ffi::MainWakeSignal,
    ) -> WorkerWakeRegistration {
        let token = self.workers.register(signal);
        WorkerWakeRegistration {
            cell: self.clone(),
            token,
        }
    }

    /// Signal every registered owner. Call only AFTER committing the sticky
    /// state that the owner re-takes (context store, reread bump, frontmost
    /// update, deferred-intent bind); the wake only shortens the park.
    pub(crate) fn wake_workers(&self) {
        self.workers.wake_all();
    }

    /// Publish a freshly derived context (or clear it with `None`). The
    /// generation bumps exactly when the effective publication changes: a
    /// `None`-to-`Some`/`Some`-to-`None` transition or a revision move. A
    /// same-revision republish (including a recovered snapshot after a
    /// clear, which transitions `None`-to-`Some` and therefore bumps)
    /// never double-counts steady state.
    pub fn store(&self, ctx: Option<Arc<NativeContext>>) {
        let changed = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let changed = match (&state.ctx, &ctx) {
                (None, None) => false,
                (None, Some(_)) | (Some(_), None) => true,
                (Some(current), Some(next)) => current.revision != next.revision,
            };
            let clears = ctx.is_none();
            state.ctx = ctx;
            if clears {
                // Invalidation drops every held publication with the
                // context: a same-revision republication must never
                // resurrect a pre-clear hold (its fences would match
                // again), so the next acceptance republishes fresh.
                state.cg_held.clear();
            }
            if changed {
                state.generation = state.generation.wrapping_add(1);
            }
            changed
        };
        if changed {
            // Sticky context/generation committed above; wake parked owners
            // second so they re-take it without waiting for a native event.
            self.wake_workers();
        }
    }

    /// Request one whole-owner reread without a topology change (verified
    /// native arrival): unconditionally bumps the generation once. Bursts
    /// coalesce into the single pending mark the owners consume once.
    pub fn request_reread(&self) {
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            state.generation = state.generation.wrapping_add(1);
        }
        // Sticky bump committed above; wake parked owners second.
        self.wake_workers();
    }

    /// Load the current context, if any.
    #[must_use]
    pub fn load(&self) -> Option<Arc<NativeContext>> {
        self.load_versioned().0
    }

    /// Load the current context plus its invalidation generation under one
    /// lock, so an owner never pairs a context with a newer generation
    /// than the one it consumed.
    #[must_use]
    pub fn load_versioned(&self) -> (Option<Arc<NativeContext>>, u64) {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        (state.ctx.clone(), state.generation)
    }

    /// Current invalidation generation (brief lock; owners prefer
    /// [`NativeContextCell::load_versioned`] to pair it with the context).
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .generation
    }

    /// Publish the exact accepted CG-held WIDs for one PID (engine
    /// acceptance only; `wids` sorted/unique by precondition),
    /// fenced by owner launch `generation` + context `revision`.
    /// Only nonempty holds are stored: an empty `wids` removes any
    /// existing entry (waking owners once so they disarm) and is a
    /// pure no-op when no entry exists — no entry is created, nothing
    /// allocates, nobody wakes (the steady state of every ordinary
    /// healthy PID). Nonempty republication compares borrowed input
    /// to the live entry BEFORE allocating: identical gen/rev/wids
    /// allocates nothing and wakes nobody. Any real change commits
    /// the sticky entry first, then wakes parked owners, so an owner
    /// arms its bounded recovery deadline without waiting for an
    /// unrelated native event. Never bumps the reread generation: a
    /// hold publication is not a reread request and must not
    /// manufacture an AX read.
    pub(crate) fn publish_cg_held(&self, pid: u32, generation: u64, revision: u64, wids: &[u32]) {
        // Precondition (engine helper guarantee): `wids` sorted/unique.
        debug_assert!(wids.windows(2).all(|pair| pair[0] < pair[1]));
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let changed = if wids.is_empty() {
            state.cg_held.remove(&pid).is_some()
        } else if matches!(
            state.cg_held.get(&pid),
            Some(current)
                if current.generation == generation
                    && current.revision == revision
                    && &*current.wids == wids
        ) {
            false
        } else {
            state.cg_held.insert(
                pid,
                Arc::new(PublishedCgHeld {
                    revision,
                    generation,
                    wids: Arc::from(wids),
                }),
            );
            true
        };
        drop(state);
        if changed {
            // Sticky fenced entry committed above; wake parked owners
            // second so they arm/disarm without an unrelated event.
            self.wake_workers();
        }
    }

    /// Terminate one lifetime's hold: removes the entry ONLY when it
    /// belongs to the terminating launch `generation` (a stale
    /// terminate from a dead lifetime must not disarm a relaunched
    /// owner's fresh hold, and PID reuse keeps the new entry). Wakes
    /// owners only when an entry actually died; no entry, or another
    /// generation's entry, is a silent no-op.
    pub(crate) fn remove_cg_held(&self, pid: u32, generation: u64) {
        let removed = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            matches!(state.cg_held.get(&pid), Some(current) if current.generation == generation)
                && state.cg_held.remove(&pid).is_some()
        };
        if removed {
            self.wake_workers();
        }
    }

    /// Authoritative held publication currently stored for `pid`, or
    /// `None` for the authoritative no-hold state (never published,
    /// emptied, terminated, or context-cleared; no allocation either
    /// way beyond the Arc clone on the present path). Owners fence a
    /// present entry against their context revision + launch
    /// generation before arming (see `PublishedCgHeld`); absence
    /// clears their scheduler.
    #[must_use]
    pub(crate) fn cg_held(&self, pid: u32) -> Option<Arc<PublishedCgHeld>> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state.cg_held.get(&pid).cloned()
    }

    /// Publish the latest core focused-fullscreen game pause. Sticky
    /// commit first, then wake parked owners ONLY on the signal edge
    /// (rising suspends their periodic deadlines; falling resumes
    /// overdue recovery), so no owner polls or spins while paused and
    /// steady-state republication never wakes. Never bumps the reread
    /// generation: the pause is not a reread request.
    pub(crate) fn publish_game_paused(&self, paused: bool) {
        let changed = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let changed = state.game_paused != paused;
            state.game_paused = paused;
            changed
        };
        if changed {
            self.wake_workers();
        }
    }

    /// Latest published game pause (default false before any publish).
    #[cfg(target_os = "macos")]
    #[must_use]
    pub(crate) fn game_paused(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .game_paused
    }
}

/// Deterministic-test rendezvous invoked by the engine thread once per
/// opened world flight (after the ticket stamps the current watermark,
/// before the report builds), with no locks held. A test uses it to
/// enqueue racing input mid-flight over channels — no sleeps, no live
/// desktop — proving the current-watermark fence refuses the stale reply
/// and the queued successor applies newest-only with no stale emission.
/// Production never sets this; unset with
/// [`RuntimeHandle::set_midflight_hook_for_test`]`(None)`.
pub type MidflightHook = Arc<dyn Fn() + Send + Sync>;

/// Deterministic-test rendezvous invoked by the engine thread once per
/// accepted world reply (after sequencer acceptance, before the
/// emission-coherence gate), with no locks held. A test uses it to advance
/// the watermark between acceptance and emission — no sleeps, no live
/// desktop — proving accepted-but-superseded replies never reach native
/// setters. Production never sets this; unset with
/// [`RuntimeHandle::set_post_accept_hook_for_test`]`(None)`.
pub type PostAcceptHook = Arc<dyn Fn() + Send + Sync>;

/// Latest retained gesture terminal the engine applied for this runtime,
/// published on every genuine application (a retained slot re-published by
/// a later accepted reply, never a held/refused ticket). The main-thread
/// drag session reconciles an owed drop against its exact gesture id;
/// [`Shared::gesture_settlement_seq`] fences a publication older than the
/// submit that owed it, so a stale prior terminal can never settle a
/// replacement gesture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PublishedGestureSettlement {
    pub id: u64,
    pub committed: bool,
}

/// Current close-focus publication identity for taken-but-not-started
/// owner invalidation: the dispatch half publishes the latest coherent
/// nullable close envelope here on every reply (`Some` on a fresh close
/// envelope, `None` on null/newer publication, user command, or
/// explicit-focus supersession). A worker holding a taken close command
/// refuses to dispatch when its bound id/revision/session no longer
/// matches — the newer publication already superseded it. Skipped
/// publications cannot be required: only the latest coherent envelope
/// publishes. The session legs (`adapter_incarnation`, `core_generation`)
/// fence handshake aliases: a new handshake reusing the same
/// `close-focus-<rev>` id/revision never matches a command bound to the
/// old session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CloseFocusEpoch {
    pub id: String,
    pub revision: u64,
    pub adapter_incarnation: String,
    pub core_generation: String,
}

/// Bind-time focus baselines for one deferred selection intent: the owning
/// app generation, the engine's worker-gated observed global focus, and
/// the main-thread foreground PID — all read at dispatch. A missing
/// frontmost PID refuses the bind (no stability baseline, no intent):
/// never guessed. Not every baseline must be present, though: an
/// empty prior focus binds as known-none when `prior_focus_known`
/// proves the frontmost app had no focused window at bind; unknown
/// focus refuses the same as a missing PID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FocusBaselines {
    pub app_generation: Option<u64>,
    pub prior_focus: Option<String>,
    /// Frontmost app had no focused window when `prior_focus` is
    /// `None`; meaningless (ignored) when a focus is present.
    pub prior_focus_known: bool,
    pub prior_frontmost: Option<u32>,
}

/// Correlation-bound deferred selection focus: one explicit-focus outcome
/// of a planner-owned view switch (the target domain's remembered leaf),
/// held after the engine reply until the native Dock-swipe selection proves
/// arrival. Released only by the matching select completion's verified post
/// (the post names the bound native Space) or immediately from the latest
/// reply when the parent has already settled and the frozen arrival set
/// proves ready — never dispatched before verified arrival, never on the
/// wrong Space, never replayed (at-most-once: the slot is taken before
/// enqueue). Carries the immutable generalized request binding
/// (focus id/target/issuing revision, adapter incarnation/core generation,
/// request activation scope plus the full frozen `afterShown` projection)
/// into the release owner, so the release dispatches through the unified
/// epoch/accounting/raw-feedback route (`close: Some`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeferredSelectionFocus {
    /// Stable world-command operation identity (`op-<command_seq>`).
    pub operation_id: String,
    pub command_seq: u64,
    /// Immutable generalized focus identity: the retained request id.
    pub focus_id: String,
    /// Publication revision that minted the request.
    pub issued_revision: u64,
    pub adapter_incarnation: String,
    pub core_generation: String,
    /// Core-correlated focus target (`"<pid>_<wid>"`).
    pub window: tiler_core::directional::WindowId,
    /// Frozen resolved activation scope (request scope, never
    /// `selected.first`): the arrival Space is the live native binding
    /// for exactly this scope.
    pub output: tiler_core::directional::OutputId,
    pub workspace: String,
    /// Full frozen selection dependencies (projection of existing
    /// selection state: parent op, issuing observation, required
    /// members with lifetime/home, native-view targets and
    /// affected selected/departing scopes). Never reconstructed.
    pub after_shown: tiler_core::world_report::AfterShown,
    pub route: crate::focus_route::FocusRoute,
    /// Native Space the selection must arrive on before focus releases.
    pub expected_sid: u64,
    /// Owning app generation at bind (`None` when the app was unknown
    /// then): release requires a live, unterminated record with this exact
    /// generation, so PID reuse or termination drops the intent.
    pub app_generation: Option<u64>,
    /// Observed global focus (`"<pid>_<wid>"`) at bind, from the engine's
    /// worker-gated observed truth: the owner worker refuses to dispatch
    /// when the agreed selected focus names neither this prior nor the
    /// target, closing the same-app window race the main thread cannot
    /// see. `None` binds only as known-none (the frontmost app at bind
    /// had no focused window): the worker then proceeds only while
    /// that same PID is still frontmost windowless and refuses any
    /// other app or focused window.
    pub prior_focus: Option<String>,
    /// Main-thread foreground PID at bind: release requires the same
    /// foreground at completion (a move in between proves user input and
    /// drops the intent). `None` is never bound (bind refuses without a
    /// stability baseline).
    pub prior_frontmost: Option<u32>,
    /// Bounded proven-arrival stamp: `Some` only once the full
    /// frozen-member proof returns `Proven` (plus the live native mapping);
    /// `None` on every `NotReady` bind. The callback release rechecks the
    /// stamp against live watermark/revision/context-generation before
    /// taking the slot and keeps a missing/stale stamp deferred — never a
    /// second authority, never loosened. Rides verbatim into the owner
    /// binding (never reissued in the callback).
    pub proven_stamp: Option<crate::runtime_types::ProvenArrivalStamp>,
    /// Owner-queue mark for the bounded deferral lifecycle: set once when
    /// the release enqueues the owner command (the original pending stays
    /// bound), cleared by the owner's deferral report or by any terminal
    /// owner completion. While set, further releases report `NoPending`
    /// instead of duplicating the owner command; evidence refresh and
    /// engine reevaluation can queue the same unstarted work again once
    /// cleared. No setter is ever retried from this mark.
    pub owner_queued: bool,
}

/// State key grounding held-reply geometry retention: the current
/// (output, logical workspace) scopes, the reply's workspace bindings,
/// window homing, and the retained current native workareas plus full
/// bounds per current scope. A held reply under an identical key preserves
/// the last applied authorized geometry (same view, same bindings, same
/// lifetimes, same workareas); any change clears it. Workarea-only
/// topology movement during a hold clears the retention (stale geometry is
/// never kept across a dock/resolution change); the global topology
/// revision is deliberately NOT part of the key, so an own-append revision
/// bump with unchanged scopes and geometry keeps retention instead of
/// churning. Adapter-owned, plan-truth only — the renderers still
/// revalidate every shape against live native legs before painting, so
/// retention can never resurrect a stale overlay.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AppliedGeometryKey {
    pub(crate) current: BTreeSet<(String, String)>,
    pub(crate) bindings: Vec<(String, String, Option<String>)>,
    pub(crate) homing: BTreeMap<String, (String, String)>,
    /// Per-current-scope native geometry: `(visible work area, full
    /// bounds)` in integer CG top-left points, keyed by (output, logical
    /// workspace). Sourced from the retained current native domains at
    /// reply-consume time; empty while native context is absent (synthetic
    /// mode), where the other key legs already discriminate.
    pub(crate) workareas:
        BTreeMap<(String, String), (tiler_core::geometry::Rect, tiler_core::geometry::Rect)>,
}

pub(crate) struct Shared {
    pub(crate) config: RuntimeConfig,
    /// Live [`RuntimeHandle`] count, held solely by handles (clones bump,
    /// drops release; supervised threads never touch it). The final owning
    /// handle drop tears down; borrowed clone drops are no-ops — unlike a
    /// `shared` strong-count, which threads also hold.
    pub(crate) handles_live: usize,
    pub(crate) generation_counter: u64,
    pub(crate) log_counter: u64,
    pub(crate) start: Instant,
    pub(crate) apps: BTreeMap<u32, AppRecord>,
    /// Shared world input watermark: every invalidating input submitter
    /// (AX workers, input thread, main-thread controller) advances this
    /// clock when its input is actually enqueued — including while a world
    /// request is outstanding — so an in-flight reply whose stamped
    /// observation no longer matches refuses as stale instead of actuating
    /// over newer input. Never advanced per dispatched job (a dispatch with
    /// no new input must not move the mark); reports stamp only actually
    /// submitted input.
    pub(crate) clock: Arc<ObservationClock>,
    /// Engine-acknowledged pointer-sample sequence: the observer posts one
    /// pending sample at a time and retries it until this reaches that
    /// sample's sequence (per-sequence ack, never a boolean). Ignored
    /// duplicate/older deliveries still ack monotonically.
    pub(crate) cursor_ack_seq: u64,
    /// Deterministic-test rendezvous: when set, the engine thread invokes
    /// the hook once per opened flight (after the ticket stamps the current
    /// watermark, before the report builds) with no locks held, so a test
    /// can enqueue racing input mid-flight over channels. Production never
    /// sets this; see `set_midflight_hook_for_test`.
    pub(crate) midflight_hook: Mutex<Option<MidflightHook>>,
    /// Deterministic-test rendezvous: when set, the engine thread invokes
    /// the hook once per accepted world reply (after sequencer acceptance,
    /// before the emission-coherence gate spends or emits anything) with
    /// no locks held, so a test can advance the watermark between
    /// acceptance and emission over channels. Production never sets this;
    /// see `set_post_accept_hook_for_test`.
    pub(crate) post_accept_hook: Mutex<Option<PostAcceptHook>>,
    /// Current native topology snapshot (the main-thread controller owns
    /// the cadence). `None` until the first
    /// [`RuntimeHandle::update_topology`]; synthetic mode never sets it.
    pub(crate) topology: Option<TopologySnapshot>,
    /// Latest-wins AppKit display legs; see [`PublishedDisplayInputs`].
    pub(crate) display_inputs: Option<PublishedDisplayInputs>,
    /// Latest-wins active-Space wake shared with off-main effect owners
    /// (select settlement and the send-stay return wait on its generation).
    /// Published once after the main-thread display guard installs;
    /// `None` until then (both paths refuse honestly, never guessed).
    pub(crate) select_wake: Option<crate::ffi::SpaceSelectWake>,
    /// Current display/Space revision fence. Synthetic mode holds 0 so every
    /// legacy command (revision 0) passes; native mode tracks the latest
    /// snapshot fingerprint.
    pub(crate) topology_revision: u64,
    /// Derived native tile context (per-display current-user-Space domains
    /// in integer work areas), published by the main-thread supplier
    /// alongside the snapshot. Retired by [`NativeContextCell`] below;
    /// kept here so the engine can fence without an extra hop.
    /// `None` until the first successful derivation; scoped observations
    /// and effects fence while it is absent.
    pub(crate) native_context: Option<Arc<NativeContext>>,
    /// Adapter-private causal identity of the current native publication,
    /// written under the same lock as `native_context` so the engine always
    /// captures the exact pair. `None` before the first publication and on
    /// clear; never derived from the topology fingerprint.
    pub(crate) native_publication: Option<crate::runtime_types::NativePublication>,
    /// True while the engine holds creation receipts not yet adopted by
    /// the core: staged pending, deferred behind an older publication, or
    /// still queued in the engine inbox (enqueue arms it under this lock
    /// on admission, so the main thread cannot disarm recovery before the
    /// engine stages the row). Main-thread publishers consult it to enqueue
    /// one scope-limited receipt reconcile after a new publication, so a
    /// receipt staged before the covering readback still gets the report
    /// that can carry it. The engine clears it whenever no pending,
    /// deferred, or queued receipt remains; a stale true only costs one
    /// no-op reconcile.
    pub(crate) creation_receipt_pending: bool,
    /// Live cell handle cloned into per-app backends at bind time. The
    /// single shared source for every setter-leg fence read; written
    /// synchronously by [`RuntimeHandle::update_topology`] (and cleared by
    /// [`RuntimeHandle::invalidate_topology`]), so a topology update
    /// mid-plan fences the very next leg — not just the next command.
    pub(crate) native_cell: NativeContextCell,
    /// Ordered product select/send claim queue: one entry per admitted
    /// world command, in admission order. The engine pushes exactly one
    /// claim per dispatched command (tap selects, indicator selects, and
    /// sends share this lane); the main-thread tile controller pops the
    /// front when no drain is in progress and releases it after the drain
    /// settles (success, gate refusal, drift, or no effect — every path
    /// releases exactly once). `select_busy` marks a drain in progress so
    /// concurrent pops serialize instead of overlapping; queued entries
    /// wait instead of refusing, so no admitted command is ever dropped
    /// for a busy lane. Indicator clicks ride as full [`ClaimedSelect`]
    /// bindings (expected SID plus UI generation plus topology revision);
    /// tap chords ride binding-free. The drain refuses a queued claim whose
    /// pins no longer name the live topology instead of actuating it
    /// (stale-topology supersession of actuation only, per T3 — the intent
    /// already executed core-side at-most-once before the claim queued).
    pub(crate) select_pending: VecDeque<ClaimedSelect>,
    pub(crate) select_busy: bool,
    /// Main-thread wake hint for the pending claim above: set once when the
    /// engine publishes an actionable claim, consumed once by the main pump
    /// (`take_select_claim_pending`) to run the cadence body early instead
    /// of waiting for the next 250 ms tick. Coalesced (bursts merge into one
    /// wake); cleared whenever the slot is claimed, dropped, or settled
    /// away, so a reconciled claim never causes a spurious extra cadence
    /// run. Never a timer, never a new thread: one bool checked on the
    /// host-woken main loop under the same short lock as the slot itself.
    pub(crate) select_claim_pending: bool,
    /// Latest-world standalone-select authority (see
    /// [`crate::select_actuator`]): per-output authorized grants projected
    /// from every coherence-proved accepted reply, the single issued
    /// slot with its terminal receipt, and the send barrier. The engine
    /// refreshes it at consume; the main thread takes permits from it.
    pub(crate) select_actuator: crate::select_actuator::SelectActuator,
    /// Shareable host event-driven wake for the main-thread tile
    /// controller (`None` until the main thread publishes it — engine and
    /// test publishers that race publication only set the sticky flags,
    /// which the main loop takes before its first park, so nothing is
    /// lost). The engine signals this after setting
    /// `select_claim_pending` (flag-set then signal), and
    /// [`RuntimeHandle::release_select_after_drain`](crate::select_feedback::release_select_after_drain)
    /// signals it when re-arming with queued entries, so the parked main
    /// thread returns immediately instead of waiting out the cadence. The
    /// flags stay the work truth; the generation only shortens the wait.
    pub(crate) main_wake: Option<crate::ffi::MainWakeSignal>,
    /// Deferred selection focus bound at engine-reply dispatch (see
    /// [`DeferredSelectionFocus`]): at most one, latest-wins. Keyed by
    /// operation identity so only the matching select completion can
    /// release it; anything else supersedes or drops it. Shared between
    /// the engine thread (bind/drop) and the main-thread tile controller
    /// (release on the verified completion post).
    pub(crate) selection_focus_pending: Option<DeferredSelectionFocus>,
    /// Terminal no-call feedback for a discarded deferred selection
    /// focus (see [`DeferredSelectionFocus`]): written exactly once by
    /// whichever route took ownership of the pending slot, drained by
    /// the engine at the next dispatch build, where the single
    /// still-current gate decides whether core sees the row. One slot
    /// mirrors the one pending intent; a stopped engine never drains
    /// it, so shutdown stages nothing and duplicates nothing.
    pub(crate) discarded_focus_feedback: Option<(
        DeferredSelectionFocus,
        tiler_core::world_report::FocusNoCallReason,
    )>,
    /// Engine inbox handle published at runtime start so the discard
    /// path can queue one lightweight reconcile job directly (FIFO with
    /// reports and actions) instead of waking every app worker for a
    /// reread whose unchanged snapshot would stage nothing. `None` in
    /// engine-less tests and before start: the discard path then keeps
    /// the legacy reread wake, and a stopped engine drains nothing.
    pub(crate) engine_inbox: Option<Arc<crate::runtime_thread::Inbox>>,
    /// Retained owner-captured arrival brackets by runtime window id
    /// (`"<pid>_<wid>"`): written only by the engine from an owner
    /// [`EngineJob::ArrivalCaptureReady`] notification (never at observation
    /// apply time, never by tests directly), consumed only by the
    /// frozen-member proof and the owner feedback builder. Bounded: one entry
    /// per frozen member at most. A generation, revision, watermark, tuple,
    /// or failed lifetime/visibility/home/frame match withholds proof; a
    /// missing or stale entry defers, never refuses.
    pub(crate) arrival_captures: BTreeMap<String, crate::runtime_types::ArrivalCapture>,
    /// Monotonic supersession floor for deferred selection focus: bumped
    /// by every selection bind and every explicit-focus dispatch. A select
    /// completion releases focus only when its command seq reaches the
    /// floor; anything below was superseded by newer input and drops
    /// counted instead of ever reapplying.
    pub(crate) selection_focus_floor_seq: u64,
    /// Latest coherent close-focus publication identity (see
    /// [`CloseFocusEpoch`]): written by the engine dispatch half on every
    /// latest close envelope, read by the owning worker before dispatching
    /// a taken close command. `None` cancels: any taken-but-not-started
    /// close command invalidates and never dispatches.
    pub(crate) close_focus_current: Option<CloseFocusEpoch>,
    /// Main-thread-supplied global focus evidence (workspace-frontmost PID
    /// plus bundle, plain IDs — never AX reads: the main thread performs no
    /// AX under any cadence). The AX focused leg (`ax_focus`) is NOT read on
    /// the main thread: each owning per-app AX worker reads the bounded
    /// systemwide leg on its own thread (`sys_focus`) and stamps it over
    /// `ax_focus` at send time, so a hung app can never stall the
    /// controller. The engine promotes an app-local focused window to
    /// observed truth only on full agreement; `None` (no evidence yet)
    /// withholds promotion, never guesses.
    pub(crate) focus_evidence: Option<FocusEvidence>,
    pub(crate) zombies: Vec<LiveHandle>,
    pub(crate) engine_handle: Option<std::thread::JoinHandle<EngineExit>>,
    pub(crate) input_handle: Option<std::thread::JoinHandle<InputExit>>,
    pub(crate) logger_handle: Option<std::thread::JoinHandle<LoggerExit>>,
    /// Parked input owner for prompt stop wake. The sticky `stop_input`
    /// flag is stored BEFORE either leg: `thread` covers portable
    /// `park`-based sources (`unpark` before `park` grants a permit, so no
    /// wake is lost) and `stop_wake` pokes a native runloop park that an
    /// `unpark` cannot interrupt.
    pub(crate) input_thread: Option<InputOwner>,
    /// Cached terminal shutdown report: a repeated stop replays the exact
    /// terminal report instead of hiding a panic/timeout/unclean behind
    /// `AlreadyStopped`.
    pub(crate) terminal: Option<ShutdownReport>,
    pub(crate) admission_closed: bool,
    pub(crate) stop_engine: Arc<AtomicBool>,
    pub(crate) stop_input: Arc<AtomicBool>,
    /// Sole normal-log sender: `try_send` only. Closing it (take-and-drop)
    /// disconnects the logger, which then drains and exits.
    pub(crate) log_tx: Option<std::sync::mpsc::SyncSender<LogEvent>>,
    pub(crate) diagnostics: RuntimeDiagnostics,
    pub(crate) log: VecDeque<LifecycleLogEntry>,
    /// Test-only wake channel for [`crate::runtime::RuntimeHandle`]
    /// condition waits (`wait_diagnostics_for_test` and siblings): `None`
    /// in production (every mutation site pays only this `None` check, no
    /// timers, no threads, no periodic work). The first `wait_*_for_test`
    /// call arms it lazily under the shared lock; every relevant state
    /// mutation then bumps [`Shared::test_seq`] and `notify_all`s under
    /// the same lock, so a waiter that snapshots `(state, seq)` and
    /// rechecks before parking can never miss a wake. Predicates evaluate
    /// on owned snapshots with the lock released (they may call back into
    /// handle snapshot readers - never a blocking wait); the pre-park
    /// sequence recheck closes the evaluate-then-park race.
    pub(crate) test_wake: Option<Arc<Condvar>>,
    /// Monotonic mutation sequence for test-only condition waits: bumped
    /// under the shared lock by [`Shared::notify_test_waiters`] on every
    /// notifying mutation. A waiter re-locks after evaluating its
    /// predicate and parks only when `seq` is unchanged - a changed `seq`
    /// means a mutation landed in between, so the waiter re-snapshots
    /// instead of parking past it.
    pub(crate) test_seq: u64,
    pub(crate) last_desired: Vec<DesiredFrame>,
    /// State key for the last applied reply's geometry (current scopes,
    /// workspace bindings, window homing): a same-key held reply retains
    /// the last applied authorized geometry instead of publishing empty
    /// shapes (see [`crate::world_dispatch::consume_world_reply`]). Any
    /// view, binding, or lifetime change moves the key and clears the
    /// retention — never a stale overlay, never an off-current write.
    pub(crate) last_geometry_key: Option<AppliedGeometryKey>,
    /// Latest applied reply presentation (border/underlay/pager shapes plus
    /// the tick-time foreground token). The engine publishes exactly the
    /// applied reply's presentation here; the tile main thread renders only
    /// these shapes through the existing native carriers, revalidating the
    /// live foreground against the token before painting.
    pub(crate) last_presentation: tiler_core::world_report::WorldPresentationV4,
    /// Latest applied reply workspace bindings for the menu-bar pager: the
    /// stable core logical workspace id per native desktop, translated
    /// through the reply's `native_binding` rows (current AND hidden
    /// domains — the indicator shows every Space). Published next to the
    /// presentation so the tick maps native SIDs to pager content with a
    /// current-reply live lookup, never a durable host table.
    pub(crate) last_pager_bindings: Vec<crate::pager::PagerWorkspaceBinding>,
    /// Latest applied reply workspace desires (every row, including
    /// unbound): the core-order row source for the menu-bar indicator.
    /// Published atomically next to `last_presentation` under the same
    /// lock so the tick/drain share one coherent snapshot; a
    /// binding-map absence here is NOT unbound proof (only an explicit
    /// `trailing` designation plus an explicit `None` binding names the
    /// spare).
    pub(crate) last_workspace_desires: Vec<tiler_core::world_report::WorkspaceDesire>,
    /// Detached-fullscreen indicator highlights proven from the same
    /// applied reply's coherent observation: one row per output whose
    /// physical current is a detached surface and whose accepted member
    /// facts join exactly one retained logical home. Display evidence only
    /// (the covered Desktop is never published as current); consumed by
    /// the menu-bar tick only when the fresh live row still reads that
    /// exact output/SID as detached. Published atomically next to
    /// `last_presentation` under the same lock.
    pub(crate) last_detached_currents: Vec<crate::workspace_indicator::DetachedIndicatorCurrent>,
    /// State revision and observation sequence of the last applied reply,
    /// published atomically next to `last_presentation` /
    /// `last_core_generation` so a rendered detached fullscreen slot can
    /// carry the exact reply stamp its pager row came from. Plain
    /// metadata only: freshness is re-established core-side when the
    /// click's ordinary command executes.
    pub(crate) last_reply_revision: u64,
    pub(crate) last_reply_observation_seq: u64,
    /// Retained occupancy stamped from the same CONSUMED accepted report as
    /// `last_presentation` (never the current shared native context sampled
    /// again). The report carries the provenance stamp (`capture_seq`,
    /// topology revision, observation sequence, core generation, inventory
    /// completeness) the tile main thread joins against the live topology
    /// and the pager snapshot before painting. `None` until the first
    /// accepted reply (startup never settles on it).
    pub(crate) last_occupancy_capture: Option<crate::runtime::WorkspaceOccupancyReport>,
    /// Monotonic serial for [`Self::last_occupancy_capture`], bumped once
    /// per consumed accepted reply. The pager snapshot and the occupancy
    /// query both name it, so a torn pull (older occupancy beside a newer
    /// presentation) is detectable instead of painted.
    pub(crate) indicator_capture_seq: u64,
    /// Outstanding native creation authorizations from the last applied
    /// reply, each carrying the native order (SIDs) it was first published
    /// under. Read-only adapter surface: the create leg executes against
    /// its live pre-order, and the baseline names the mint-time order the
    /// core settles an uncorrelated attempt against.
    pub(crate) last_native_creations: Vec<crate::runtime_types::NativeCreationRequest>,
    /// Core generation of the last applied reply (coherence fence for the
    /// indicator drain's exact-id select: a render verified against one
    /// generation never actuates against another).
    pub(crate) last_core_generation: String,
    /// Monotonic count of applied replies whose workspace desires or pager
    /// presentation changed; the menu-bar indicator's change trigger so a
    /// toggle reply repaints the checkmark before any topology/observation
    /// tick.
    pub(crate) indicator_revision: u64,
    /// Startup-resolved presentation style numbers for the report ingress
    /// (whole-point rounded width/gap plus the ring switch). Published
    /// once by the tile main thread at startup; the engine copies it into
    /// every report so core shapes use the configured outset.
    pub(crate) presentation_style: crate::active_border::PresentationStylePx,
    /// Latest retained gesture terminal the engine genuinely applied (see
    /// [`PublishedGestureSettlement`]); `None` until the first terminal
    /// for this runtime. Written only by the engine thread, read by the
    /// main-thread drag session to settle an owed drop whose issuing
    /// callback was skipped or dropped.
    pub(crate) gesture_settlement: Option<PublishedGestureSettlement>,
    /// Monotonic publication counter for [`Self::gesture_settlement`],
    /// bumped only when a new terminal publishes: a pending drop captured
    /// before its submit accepts only a strictly newer publication.
    pub(crate) gesture_settlement_seq: u64,
}

/// Lock the shared state, recovering from poisoning so stop/reap/diagnostics
/// stay usable after a supervised thread panic. Panics never hold this lock
/// (workers panic inside backends, the engine panics outside the lock), so
/// recovery only inherits already-committed counters.
pub(crate) fn lock_shared(shared: &Mutex<Shared>) -> std::sync::MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Lock the focus outbox with the same poison recovery.
pub(crate) fn lock_focus(
    queue: &Mutex<Vec<FocusRequest>>,
) -> std::sync::MutexGuard<'_, Vec<FocusRequest>> {
    queue.lock().unwrap_or_else(|poison| poison.into_inner())
}

/// Advance the shared world input watermark. Call immediately BEFORE
/// enqueueing invalidating input (never after: the engine may dequeue the
/// moment the job lands, so the mark must already name it — otherwise the
/// job's own dispatch tickets a stale mark and refuses itself). Never on
/// refusal paths that enqueue nothing. On a saturated queue the mark may
/// over-advance for a dropped job; that direction is conservative (one
/// extra observation-only refusal, never stale actuation), and the
/// submitter is told to retry. Lock-free; safe mid-flight from any thread.
pub(crate) fn invalidate_clock(shared: &Mutex<Shared>) {
    let wake = {
        let guard = lock_shared(shared);
        guard.clock.invalidate();
        // The owner's arrival-capture dedup key includes this clock, so a
        // bump while a selection-focus intent is still pending can enable a
        // fresh capture attempt. Wake only then: idle runtimes never
        // broadcast. Sticky clock/pending state is committed above; the
        // cell clone is taken under the same lock, the wake runs outside.
        guard
            .selection_focus_pending
            .is_some()
            .then(|| guard.native_cell.clone())
    };
    if let Some(cell) = wake {
        cell.wake_workers();
    }
}

/// Publish one genuinely applied retained gesture terminal for the
/// adapter-local requester: the engine calls this only from an applied
/// reply's settlement consumer (a held/refused ticket never publishes), so
/// a main-thread drop whose issuing callback was skipped or dropped can
/// settle from the exact terminal a later accepted reply re-published. The
/// counter bumps only on publication; the latest terminal is retained
/// until replaced (never a take-once queue).
pub(crate) fn publish_gesture_settlement(
    shared: &Arc<Mutex<Shared>>,
    settlement: PublishedGestureSettlement,
) {
    let mut guard = lock_shared(shared);
    guard.gesture_settlement = Some(settlement);
    guard.gesture_settlement_seq = guard.gesture_settlement_seq.saturating_add(1);
    guard.notify_test_waiters();
}

/// Publish the latest coherent close-focus envelope identity for
/// taken-but-not-started owner invalidation. The dispatch half calls this
/// on every latest close envelope: `Some` on a fresh close record, `None`
/// on a null envelope, a newer superseding publication, a user command, or
/// explicit-focus supersession. Overwrites latest-wins; skipped
/// publications are never required.
pub(crate) fn publish_close_focus_current(
    shared: &Arc<Mutex<Shared>>,
    next: Option<CloseFocusEpoch>,
) {
    lock_shared(shared).close_focus_current = next;
}

/// Whether the bound close command is still the current publication: true
/// only when the shared epoch names exactly this session plus this id and
/// issuing revision. A taken-but-not-started command whose epoch moved
/// (null, newer, user supersession) or whose session aliased (new
/// handshake reusing the same id/revision) reads false and must never
/// dispatch.
pub(crate) fn close_focus_is_current(
    shared: &Arc<Mutex<Shared>>,
    adapter_incarnation: &str,
    core_generation: &str,
    id: &str,
    revision: u64,
) -> bool {
    lock_shared(shared)
        .close_focus_current
        .as_ref()
        .is_some_and(|epoch| {
            epoch.id == id
                && epoch.revision == revision
                && epoch.adapter_incarnation == adapter_incarnation
                && epoch.core_generation == core_generation
        })
}

impl Shared {
    /// Wake any armed test-only condition waiter. Call with the shared
    /// lock held: bumps the waiter sequence first so a waiter that
    /// evaluated its predicate on a pre-mutation snapshot re-snapshots
    /// instead of parking past the wake, then notifies. Production pays
    /// only the `None` check when unarmed.
    pub(crate) fn notify_test_waiters(&mut self) {
        self.test_seq += 1;
        if let Some(cv) = self.test_wake.clone() {
            cv.notify_all();
        }
    }

    /// Push one ring entry and forward its copy to the bounded async sink
    /// under the SAME lock. Sequence allocation, ring order, and channel
    /// enqueue order are therefore identical, so the sink observes the same
    /// monotonic correlation sequence as the ring. The enqueue is a single
    /// `try_send` that does not wait for queue space or sink I/O: a full
    /// queue, a disconnected receiver, or an already-closed sender drops the
    /// async copy counted. Only the dedicated logger thread calls the sink's
    /// `write`. The ring entry is always kept. See [`emit`].
    pub(crate) fn log(
        &mut self,
        pid: u32,
        generation: u64,
        ref_id: u64,
        kind: &'static str,
        outcome: &'static str,
        count: u64,
    ) {
        self.log_counter += 1;
        if self.log.len() >= LOG_CAP {
            self.log.pop_front();
            self.diagnostics.log_rotated += 1;
        }
        let timestamp_ms = self.start.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
        let entry = LifecycleLogEntry {
            seq: self.log_counter,
            timestamp_ms,
            pid,
            generation,
            ref_id,
            kind,
            outcome,
            count,
        };
        self.log.push_back(entry);
        let event = LogEvent {
            seq: self.log_counter,
            timestamp_ms,
            pid,
            generation,
            ref_id,
            kind,
            outcome,
            count,
        };
        let dropped = match self.log_tx.as_ref() {
            // Borrowed, never cloned: the sender must not outlive a
            // take-and-drop close.
            Some(tx) => tx.try_send(event).is_err(),
            // Closed by shutdown: late records are ring-only even while
            // the logger is still draining previously accepted records.
            None => true,
        };
        if dropped {
            self.diagnostics.logger_dropped += 1;
        }
        self.notify_test_waiters();
    }

    pub(crate) fn count_reply(&mut self, token: &str) {
        *self
            .diagnostics
            .core_replies
            .entry(token.to_owned())
            .or_insert(0) += 1;
        self.notify_test_waiters();
    }

    pub(crate) fn count_completion(&mut self, token: &str) {
        *self
            .diagnostics
            .completions
            .entry(token.to_owned())
            .or_insert(0) += 1;
        self.notify_test_waiters();
    }
}

/// Append one ring entry and forward its copy to the bounded async sink
/// under the SAME shared lock. Sequence allocation, ring order, and channel
/// enqueue order are therefore identical, so the sink observes the same
/// monotonic correlation sequence as the ring. The enqueue is a single
/// `try_send` (does not wait for queue space: a full or gone queue drops the
/// async copy counted via `logger_dropped`); the ring entry is always kept.
/// Only the dedicated logger thread ever blocks, in `write` — never an
/// engine/input/app owner holding shared state.
pub(crate) fn emit(
    shared: &Arc<Mutex<Shared>>,
    pid: u32,
    generation: u64,
    ref_id: u64,
    kind: &'static str,
    outcome: &'static str,
    count: u64,
) {
    lock_shared(shared).log(pid, generation, ref_id, kind, outcome, count);
}

/// True while the engine owner is alive (spawned and not proven exited).
/// Admission consults this so work is refused — never queued — once the
/// engine is dead.
pub(crate) fn engine_alive(shared: &Mutex<Shared>) -> bool {
    let guard = lock_shared(shared);
    if guard.admission_closed {
        return false;
    }
    guard
        .engine_handle
        .as_ref()
        .is_none_or(|h| !h.is_finished())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(revision: u64) -> Arc<NativeContext> {
        Arc::new(NativeContext {
            revision,
            domains: Vec::new(),
            skipped: Vec::new(),
            detached_spaces: std::collections::BTreeMap::new(),
        })
    }

    #[test]
    fn generation_bumps_only_on_effective_publication_change() {
        let cell = NativeContextCell::new();
        assert_eq!(cell.generation(), 0);
        assert_eq!(cell.load_versioned().1, 0);
        // Clearing an empty cell never bumps (no spurious reread).
        cell.store(None);
        assert_eq!(cell.generation(), 0);
        // Initial publication bumps once.
        cell.store(Some(ctx(7)));
        assert_eq!(cell.generation(), 1);
        // A same-revision republish never bumps (steady state stays quiet).
        cell.store(Some(ctx(7)));
        assert_eq!(cell.generation(), 1);
        // A revision move bumps.
        cell.store(Some(ctx(8)));
        assert_eq!(cell.generation(), 2);
        // A clear bumps (Some-to-None): the loss is consumable once.
        cell.store(None);
        assert_eq!(cell.generation(), 3);
        // Clearing an already-cleared cell never bumps.
        cell.store(None);
        assert_eq!(cell.generation(), 3);
        // A recovered snapshot republishes even at the pre-failure
        // revision (None-to-Some): the owners reread the restored truth.
        cell.store(Some(ctx(8)));
        assert_eq!(cell.generation(), 4);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cg_held_empty_never_stores_or_signals_and_terminate_is_generation_matched() {
        // Wake-generation seam: every `wake_workers` signals the
        // registered `MainWakeSignal` (monotonic generation), so an
        // unchanged generation proves no owner was signalled.
        let wake = crate::ffi::RunloopWake::install().expect("headless runloop wake");
        let signal = wake.signal_handle();
        let cell = NativeContextCell::default();
        let _registration = cell.attach_worker(signal.clone());
        assert!(cell.cg_held(42).is_none());
        // Steady state: an authoritative empty report against no
        // entry stores nothing, allocates no entry, and signals
        // nobody — however often repeated (every healthy PID).
        let base = signal.generation();
        cell.publish_cg_held(42, 3, 7, &[]);
        cell.publish_cg_held(42, 3, 7, &[]);
        assert_eq!(signal.generation(), base, "empty publish must not signal");
        assert!(cell.cg_held(42).is_none(), "empty publish stores no entry");
        // A real hold stores one entry and signals once.
        cell.publish_cg_held(42, 3, 7, &[7]);
        assert_eq!(signal.generation(), base + 1);
        let first = cell.cg_held(42).expect("published");
        assert_eq!(first.generation, 3);
        assert_eq!(first.revision, 7);
        assert_eq!(&*first.wids, &[7][..]);
        // Identical republish (same gen/rev/wids): no allocation —
        // the very same Arc comes back — and no signal.
        cell.publish_cg_held(42, 3, 7, &[7]);
        let again = cell.cg_held(42).expect("still published");
        assert!(
            std::sync::Arc::ptr_eq(&first, &again),
            "unchanged republish must not allocate"
        );
        assert_eq!(signal.generation(), base + 1);
        // Authoritative empty REMOVES the entry (no empty entry is
        // retained) and signals once so owners disarm; a repeat
        // empty is again a silent no-op.
        cell.publish_cg_held(42, 3, 7, &[]);
        assert!(cell.cg_held(42).is_none());
        assert_eq!(signal.generation(), base + 2);
        cell.publish_cg_held(42, 3, 7, &[]);
        assert_eq!(signal.generation(), base + 2);
        // Terminate removal is generation-matched: a stale lifetime's
        // terminate leaves a relaunched hold intact and silent; the
        // owning generation's terminate removes it and signals once.
        cell.publish_cg_held(42, 4, 8, &[9]);
        assert_eq!(signal.generation(), base + 3);
        cell.remove_cg_held(42, 3);
        assert!(
            cell.cg_held(42).is_some(),
            "stale terminate must not disarm"
        );
        assert_eq!(signal.generation(), base + 3);
        cell.remove_cg_held(42, 4);
        assert!(cell.cg_held(42).is_none());
        assert_eq!(signal.generation(), base + 4);
        cell.remove_cg_held(42, 4);
        assert_eq!(signal.generation(), base + 4);
        // Same-revision clear/republication cannot resurrect a
        // pre-clear hold: clearing the context drops every entry, so
        // republishing the same revision finds no hold to re-arm.
        cell.publish_cg_held(42, 3, 7, &[7]);
        cell.store(Some(ctx(7)));
        assert!(cell.cg_held(42).is_some());
        cell.store(None);
        assert!(cell.cg_held(42).is_none(), "clear drops held entries");
        cell.store(Some(ctx(7)));
        assert!(
            cell.cg_held(42).is_none(),
            "same-revision republication must not resurrect the pre-clear hold"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_stop_wake_returns_a_deadline_free_park_after_sticky_stop() {
        use std::sync::atomic::Ordering;
        use std::sync::mpsc;
        use std::time::Duration;

        let stop = Arc::new(AtomicBool::new(false));
        let (owner_tx, owner_rx) = mpsc::channel();
        let worker_stop = Arc::clone(&stop);
        let worker = std::thread::spawn(move || {
            let wake = crate::ffi::RunloopWake::install().expect("headless runloop wake");
            // Snapshot FIRST, then publish the owner: a stop/signal after
            // this point is guaranteed to be caught by the park or the
            // sticky read below.
            let seen = wake.generation();
            owner_tx
                .send(InputOwner {
                    thread: std::thread::current(),
                    stop_wake: Some(wake.signal_handle()),
                })
                .expect("publish input owner");
            if worker_stop.load(Ordering::SeqCst) {
                return crate::ffi::RunloopPark::Signaled;
            }
            wake.park(seen, None)
        });
        let owner = owner_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("owner installed");
        stop.store(true, Ordering::SeqCst);
        owner.wake();
        assert_eq!(
            worker.join().expect("input worker"),
            crate::ffi::RunloopPark::Signaled,
            "sticky stop plus the native signal must return a no-deadline park"
        );
    }

    #[test]
    fn arrival_request_bumps_and_pairs_with_the_context() {
        let cell = NativeContextCell::new();
        cell.store(Some(ctx(7)));
        let base = cell.generation();
        // Bursts bump once each and the owner consumes the run as one
        // pending reread; the paired load never splits the context from
        // its generation.
        cell.request_reread();
        cell.request_reread();
        cell.request_reread();
        assert_eq!(cell.generation(), base + 3);
        let (loaded, generation) = cell.load_versioned();
        assert_eq!(loaded.map(|c| c.revision), Some(7));
        assert_eq!(generation, base + 3);
        assert_eq!(cell.load().map(|c| c.revision), Some(7));
    }
}
