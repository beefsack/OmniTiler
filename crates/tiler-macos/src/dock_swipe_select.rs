#![forbid(unsafe_code)]

//! Pinned Dock-swipe native Space selector (product select route).
//!
//! The classic gesture path dispatches through
//! [`execute_dock_swipe_select`]: the pinned-yabai high-velocity
//! session-tap Dock swipe (`space_manager_focus_space_using_gesture` at
//! yabai `dd84572` `src/space_manager.c:927-983`: `abs(target-current)`
//! immediate began/ended pairs, fields `55=30`, `110=23`, `123=1`,
//! `132=1` then `4`, doubles `124=sign`, `129=sign*9999`,
//! `kCGSessionEventTap`, no `Changed`, no sleeps, no interstep waits,
//! async `SPACE_CHANGED` settlement). Same-display only: no warps or
//! clicks. The augmented macOS 27 swipe is a separate, evidence-gated
//! route shared by keyboard selection, post-append selection, and send
//! follow/return. Grouped indicator clicks and bound single-display Desktop
//! clicks without a classic payload use pinned Mission Control when
//! separate Spaces is proven.
//!
//! Threading: every fresh proof, post, and settlement runs OFF the engine
//! and AppKit threads on one serialized selection owner (see
//! [`crate::select_owner`]). Main submission/completion never waits.
//!
//! Settlement is event-driven on the exact SID over one per-job
//! [`SpaceSelectLatch`](crate::ffi::SpaceSelectLatch): the loop reads the
//! fresh native current on EVERY notification until the exact target, one
//! absolute deadline, or cancellation. Intermediate and non-target
//! notifications are normal (nonadjacent swipes cross Spaces that each
//! notify); only the deadline takes a final read. No periodic polling,
//! no MC fallback/replay after uncertain gestures, no visual or
//! input-readiness inference. Refusal/unproven output preserves history,
//! releases `Ended` when `Began` posted, and frees the lane for fresh
//! requests.
//!
//! Own-switch provenance: every gesture event carries
//! [`crate::input_match::OWN_SWITCH_USER_DATA`] as `EventSourceUserData`
//! (see [`crate::space_switch_edges::gesture_event`]). The tap observes key
//! chords only, so gesture events pass by construction; the tag is parity
//! plus diagnostic attribution.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
use crate::composite_readback::presentation_for_pid;
use crate::composite_readback::{AppendProvenance, CompositeCandidate, ProcessIdentity};
#[cfg(any(target_os = "macos", test))]
use crate::composite_readback::{
    AxNamespace, CgPresentation, CompositeRefusal, composite_would_post,
};
use crate::ffi::{LatchWait, SpaceSelectLatch};
use crate::mc_probe::McSurface;
#[cfg(any(target_os = "macos", test))]
use crate::mc_probe::TopologySnapshot;
use crate::runtime_types::SelectPhysical;
use crate::space_switch_edges::{GesturePairsOutcome, gesture_payload_allowed, swipe_plan};
use crate::workspace_select::{DispatchError, SelectGates, SelectionBackend, SelectionSnapshot};

/// Absolute arrival deadline for one Dock-swipe settlement (ms). Async
/// `SPACE_CHANGED` arrival needs a bound and 3 s is the proven window.
/// Production passes this; tests inject short deadlines.
pub const SELECT_ARRIVAL_DEADLINE_MS: u64 = 3000;

/// Bound for one post-create Mission Control exit wait (ms): the existing
/// MC close poll budget ([`crate::mc_probe::MC_GROUP_POLL_MS`], Hammerspoon
/// 2 s parity) — the genuine bound that keeps a wedged Dock from stalling
/// the select owner (and its shutdown drain). Not stabilization: the gate
/// releases on the actual Dock `AXExposeExit` delivery, retained in the
/// latch generation even when it fires before the create leg's close
/// returns. The native park receives this absolute deadline as remaining
/// time; there is no periodic slice.
pub const MC_EXIT_WAIT_MS: u64 = crate::mc_probe::MC_GROUP_POLL_MS;

/// Fresh native full-order row for one display: the raw SLS order (all
/// Space kinds, including fullscreen the traversal crosses — the ordinal
/// mapping the WindowServer walks is preserved exactly), the derived user
/// row the logical mapping resolves against, the current Space, and the
/// snapshot display identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FullRow {
    pub display_id: String,
    pub full_order: Vec<u64>,
    pub user_spaces: Vec<u64>,
    pub current: u64,
    /// `Some(current)` exactly when the current Space is a fullscreen
    /// surface on this display (the user row excludes it by construction).
    pub detached: Option<u64>,
}

/// Injectable fresh-topology seam for the Dock-swipe executor. Every method
/// is one fresh read set on the calling (owner) thread: SLS rows plus type
/// reads plus the pinned display-identity join over main-published plain
/// data — never an AppKit snapshot call.
pub trait SwipeTopology: Send {
    /// Fresh native display-row count (product single-display rule).
    fn display_count(&mut self) -> Result<usize, String>;
    /// Fresh full-order row for the pinned display (stale publications
    /// refuse here, never guessed).
    fn fresh_full_row(&mut self) -> Result<FullRow, String>;
    /// Live topology revision backing the current row (`None` when the
    /// seam cannot report one — bound-claim fencing then rests on the SID
    /// leg alone).
    fn revision(&mut self) -> Option<u64> {
        None
    }
}

/// Posted-pair counts plus the pending-release sign when a `began` posted
/// without its `ended`, plus the underlying refusal text when a pair
/// refused.
#[derive(Debug, Clone, PartialEq)]
pub struct PairsPosted {
    pub began_posted: usize,
    pub ended_posted: usize,
    pub pending_sign: Option<f64>,
    pub error: Option<String>,
}

/// Injectable gesture-post seam. Production ([`LiveSwipePoster`]) posts
/// through the session tap with the pinned 6-field branch; tests script
/// every leg and never touch the WindowServer.
pub trait SwipePoster: Send {
    /// Post `pairs` immediate began/ended pairs for `sign`.
    fn post_pairs(&mut self, sign: f64, pairs: usize) -> PairsPosted;
    /// [`post_pairs`](SwipePoster::post_pairs) with a checked-before-first-post
    /// guard: production runs the guard at the exact pre-first-post point
    /// inside the poster (after every safety gate/marshal/event creation
    /// that can still refuse with zero posts); the default runs it before
    /// the scripted post so fake posters exercise the same gate. A guard
    /// refusal posts nothing.
    fn post_pairs_guarded(
        &mut self,
        sign: f64,
        pairs: usize,
        guard: &dyn Fn() -> Result<(), String>,
    ) -> Result<PairsPosted, String> {
        guard()?;
        Ok(self.post_pairs(sign, pairs))
    }
    /// Post exactly one pending release edge (`ended`) for `sign`.
    fn release(&mut self, sign: f64) -> Result<(), String>;
    /// Fresh fullscreen/focus fence for the pinned target display
    /// immediately before the FIRST gesture post of one dispatch. Production
    /// ([`LiveSwipePoster`]) reads the live focused window plus that
    /// display's current Space; scripted test posters record/allow it.
    /// Refusal posts nothing; releases never call it.
    fn fence(&mut self, display_id: &str) -> Result<(), String>;

    /// One-shot augmented macOS 27 exact-SID dispatch: fresh preimage and
    /// row proof, one plan post, then exact arrival settlement. Production
    /// ([`LiveSwipePoster`]) runs the pinned encoder; tests script the whole
    /// leg without FFI. `Err(Refused)` is zero-post; `Err(Accepted)` is a
    /// posted but unproven arrival. The default refuses honestly so no
    /// scripted poster silently rides the live route.
    fn post_targeted_27(
        &mut self,
        _job: &TargetedSwipeJob<'_>,
        _topo: &mut dyn SwipeTopology,
        _latch: &SpaceSelectLatch,
        _cancel: &AtomicBool,
    ) -> Result<(), DispatchError> {
        Err(DispatchError::refused(
            "augmented Dock swipe unavailable on this poster; no actuation",
        ))
    }

    fn live_targeted_route(&self) -> bool {
        false
    }
}

/// Injectable live-gate seam: fresh session reads on the calling (owner)
/// thread immediately before an effect. Production ([`LiveGateReads`])
/// reads the live session; tests script every leg. Stale main-submit
/// gates are never authoritative here.
pub trait GateReads: Send {
    fn read_gates(&mut self) -> SelectGates;
}

/// Production gates: session lock plus Secure Input read on the owner;
/// the tile select lane asks main for a fresh loginwindow foreground read.
pub struct LiveGateReads;

impl GateReads for LiveGateReads {
    fn read_gates(&mut self) -> SelectGates {
        #[cfg(target_os = "macos")]
        let frontmost = crate::select_main_context::frontmost_app;
        #[cfg(not(target_os = "macos"))]
        let frontmost = crate::ffi::frontmost_app;
        SelectGates {
            session_unlocked: matches!(
                crate::ffi::session_state().lock,
                crate::ffi::SessionLock::Unlocked
            ),
            secure_active: matches!(crate::ffi::secure_input_known(), Some(true)),
            lock_screen: frontmost()
                .map(|(_, bundle)| crate::focus::is_loginwindow_bundle(&bundle))
                .unwrap_or(true),
        }
    }
}

/// Injectable post-create Mission Control exit gate: the Dock
/// `AXExposeExit` contract (yabai `dd84572` `src/mission_control.c`) that
/// a post-create select must observe before dispatching any gesture.
/// Production ([`LiveMcExitGate`]) arms a thread-affine
/// [`crate::ffi::DockExitWatch`] on the owner thread; tests script every
/// leg and never touch the Dock.
pub(crate) trait McExitGate {
    /// Register Dock `AXExposeExit` BEFORE the create leg opens Mission
    /// Control, so an exit delivered any time after registration advances
    /// it, even before the create leg's close returns.
    /// Failure refuses pre-effect: nothing appended, nothing to adopt.
    fn arm(&mut self) -> Result<(), DispatchError>;
    /// Wait (parking the owner runloop for deliveries) for the armed exit,
    /// cancellation, or the genuine [`MC_EXIT_WAIT_MS`] bound. One-shot:
    /// disarms before returning on every path. A post-append failure
    /// preserves the append — the shared `execute` already captured the
    /// proof before `select` runs, so returning `Err` here dispatches no
    /// gesture while keeping ownership adoptable: never a silent loss,
    /// never an automatic replay.
    fn await_exit(&mut self, cancel: &AtomicBool) -> Result<(), DispatchError>;
    /// Attach the armed wake to the job's settle latch so its existing
    /// `cancel()` path (lane cancellation, shutdown, stop) pokes the exit
    /// wait immediately instead of waiting out the deadline. Scripted gates
    /// have no native wake and leave this as a no-op.
    fn attach_cancel_wake(&self, _latch: &SpaceSelectLatch) {}
    /// Idempotent teardown for the armed-but-never-awaited path (the
    /// create leg failed, so no select follows).
    fn disarm(&mut self);
}

/// Production post-create MC-exit gate over a thread-affine
/// [`crate::ffi::DockExitWatch`]: armed on the select-owner thread before
/// the pinned create, awaited (pumping that same thread's runloop) at the
/// top of the post-create select. Normal existing selects never arm it
/// and pay no wait, open no observer, and traverse no Mission Control.
pub(crate) struct LiveMcExitGate {
    watch: Option<crate::ffi::DockExitWatch>,
    latch: crate::ffi::SpaceSelectLatch,
    from: u64,
    wait_ms: u64,
}

impl LiveMcExitGate {
    pub(crate) fn new() -> Self {
        let latch = crate::ffi::SpaceSelectLatch::detached();
        let from = latch.generation();
        Self {
            watch: None,
            latch,
            from,
            wait_ms: MC_EXIT_WAIT_MS,
        }
    }
}

impl McExitGate for LiveMcExitGate {
    fn arm(&mut self) -> Result<(), DispatchError> {
        self.disarm();
        let pid = crate::mc_lifecycle::live::dock_pid().map_err(|e| {
            DispatchError::refused(format!("exit watch refused: Dock PID unprovable ({e})"))
        })?;
        #[cfg(target_os = "macos")]
        let bundle = crate::select_main_context::bundle_id_for_pid(pid)
            .map_err(|e| DispatchError::refused(format!("exit watch refused: {e}")))?;
        #[cfg(not(target_os = "macos"))]
        let bundle = crate::ffi::bundle_id_for_pid(pid);
        crate::mc_probe::require_dock_bundle(&bundle.unwrap_or_default())
            .map_err(|e| DispatchError::refused(format!("exit watch refused: {e}")))?;
        // Fresh latch per arm: the generation below is the exact retain
        // point — an exit delivered any time after registration advances
        // it, even before the create leg's close returns.
        self.latch = crate::ffi::SpaceSelectLatch::detached();
        self.from = self.latch.generation();
        let watch = crate::ffi::DockExitWatch::arm(
            pid,
            self.latch.clone(),
            crate::mc_probe::MC_AX_TIMEOUT_SECS,
        )
        .map_err(|e| DispatchError::refused(format!("exit watch refused pre-effect: {e}")))?;
        self.watch = Some(watch);
        Ok(())
    }

    fn attach_cancel_wake(&self, latch: &SpaceSelectLatch) {
        if let Some(watch) = self.watch.as_ref() {
            latch.attach_cancel_wake(watch.wake_handle());
        }
    }

    fn await_exit(&mut self, cancel: &AtomicBool) -> Result<(), DispatchError> {
        let result = self.await_exit_inner(cancel);
        self.disarm();
        result
    }

    fn disarm(&mut self) {
        if let Some(mut watch) = self.watch.take() {
            watch.disarm();
        }
    }
}

impl LiveMcExitGate {
    fn await_exit_inner(&self, cancel: &AtomicBool) -> Result<(), DispatchError> {
        let Some(watch) = self.watch.as_ref() else {
            return Err(DispatchError::refused(
                "exit gate awaited without an armed watch; refusing",
            ));
        };
        await_mc_exit(
            &self.latch,
            self.from,
            cancel,
            self.wait_ms,
            || watch.wake_generation(),
            |seen, deadline| watch.park_until(seen, deadline),
        )
    }
}

/// Wait until this owner's AX runloop source records Dock exit, the job
/// pokes the self-pipe after cancelling, or the actual deadline expires.
/// Snapshot the wake generation before checking sticky state so a concurrent
/// cancel cannot be lost. Any handled source just returns to these checks;
/// it does not imply exit or extend the deadline. The park seam also lets
/// headless tests drive source delivery without a Dock.
pub(crate) fn await_mc_exit<G, P>(
    latch: &SpaceSelectLatch,
    from: u64,
    cancel: &AtomicBool,
    wait_ms: u64,
    mut generation: G,
    mut park: P,
) -> Result<(), DispatchError>
where
    G: FnMut() -> u64,
    P: FnMut(u64, Instant) -> crate::ffi::RunloopPark,
{
    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    loop {
        // Causal snapshot order: wake generation first, sticky state
        // second. A retained exit delivered before the create leg's close
        // returned already advanced the latch — no wait, no gesture delay.
        let seen = generation();
        if latch.generation() != from {
            return Ok(());
        }
        if cancel.load(Ordering::SeqCst) || latch.cancelled() {
            // Post-arm cancellation: the append is verified and retained
            // with proof while nothing is dispatched. MC exit is unproven,
            // so this holds (never a proven refusal).
            return Err(DispatchError::threw(
                "trailing post-create select unproven: cancelled while awaiting Mission Control exit; created Space retained with proof; no gesture dispatched",
            ));
        }
        if Instant::now() >= deadline {
            // Wedged-Dock guard: the append is verified and retained with
            // proof; dispatching nothing is a post-actuation hold, never a
            // proven refusal.
            return Err(DispatchError::threw(format!(
                "trailing post-create select unproven: Mission Control exit (Dock AXExposeExit) unobserved within {}ms (wedged-Dock guard); created Space retained with proof; no gesture dispatched; a fresh action may reuse it, never an automatic replay",
                wait_ms
            )));
        }
        // Service native delivery and the independent cancellation pipe
        // within the same remaining deadline.
        let _ = park(seen, deadline);
    }
}

/// One fresh composite sample set: the all-row SLS topology (when the
/// pinned display join still verifies), the WindowManager AX namespace
/// observation, the complete global CG presentation observation, and the
/// age in milliseconds of the oldest read at the decision boundary.
#[derive(Debug, Clone)]
#[cfg(any(target_os = "macos", test))]
pub(crate) struct CompositeSample {
    pub topology: Option<TopologySnapshot>,
    pub ax: AxNamespace,
    pub cg: CgPresentation,
    pub age_ms: u64,
}

/// Evaluate one composite sample set against the append candidate.
/// An unreadable topology is drift (the tail check cannot run), never
/// absence.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn evaluate_composite_sample(
    os_major: Option<u32>,
    candidate: &CompositeCandidate,
    sample: &CompositeSample,
) -> Result<(), CompositeRefusal> {
    match &sample.topology {
        Some(topology) => composite_would_post(
            os_major,
            candidate,
            &sample.ax,
            &sample.cg,
            topology,
            0,
            sample.age_ms,
        ),
        None => Err(CompositeRefusal::TopologyDrift),
    }
}

/// Park seam result for the composite boundary loop: the sleep advanced
/// (latch generation moved or the slice elapsed), timed out, or the
/// latch cancellation woke it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(any(target_os = "macos", test))]
pub(crate) enum CompositePark {
    Continue,
    Cancelled,
}

#[cfg(any(target_os = "macos", test))]
fn composite_cancelled_threw() -> DispatchError {
    DispatchError::threw(
        "trailing post-create select unproven: cancelled while awaiting Mission Control exit (CompositeReadback); created Space retained with proof; no gesture dispatched",
    )
}

/// The one composite sampling loop, at the final zero-post boundary: one
/// absolute deadline (`wait_ms` from the first clock read) generates
/// bounded samples until a candidate sample accepts and the guarded
/// final checks - re-run fresh inside the loop, just before a final
/// sample - plus that final sample and both cancellation flags all
/// prove together before acceptance. Cancellation and deadline are
/// re-checked after every sample, before any accept. Composite
/// refusals keep sampling to the deadline and fail closed as a typed
/// `Threw` (outer `Err`); guarded-check failures return their refusal
/// string immediately (`Ok(Err(reason))`, zero posts, ordinary
/// refusal). Clock, park, sample, and guarded seams are injectable so
/// refusal/deadline behavior is deterministic in tests; production
/// parks on the settle latch and reads the live sets. Sampling runs
/// only inside this live append wait; no other route polls.
#[cfg(any(target_os = "macos", test))]
#[allow(clippy::too_many_arguments)] // Native reads, clock, park, and guarded boundary are independent seams.
pub(crate) fn await_composite_boundary<F, G, C, P>(
    candidate: &CompositeCandidate,
    os_major: Option<u32>,
    cancel: &AtomicBool,
    latch: &SpaceSelectLatch,
    wait_ms: u64,
    sample_interval: Duration,
    mut sample: F,
    mut guarded: G,
    mut clock_ms: C,
    mut park: P,
) -> Result<Result<(), String>, DispatchError>
where
    F: FnMut() -> CompositeSample,
    G: FnMut() -> Result<(), String>,
    C: FnMut() -> u64,
    P: FnMut(Duration) -> CompositePark,
{
    let start_ms = clock_ms();
    let deadline_ms = start_ms.saturating_add(wait_ms);
    let interval_ms = u64::try_from(sample_interval.as_millis())
        .unwrap_or(25)
        .max(1);
    let cancelled = || cancel.load(Ordering::SeqCst) || latch.cancelled();
    let mut last = CompositeRefusal::CgIncomplete;
    loop {
        if cancelled() {
            return Err(composite_cancelled_threw());
        }
        if clock_ms() >= deadline_ms {
            break;
        }
        match evaluate_composite_sample(os_major, candidate, &sample()) {
            Err(reason) => last = reason,
            Ok(()) => {
                if cancelled() {
                    return Err(composite_cancelled_threw());
                }
                if clock_ms() >= deadline_ms {
                    break;
                }
                let guarded_result = guarded();
                if cancelled() {
                    return Err(composite_cancelled_threw());
                }
                if let Err(reason) = guarded_result {
                    return Ok(Err(reason));
                }
                if clock_ms() >= deadline_ms {
                    break;
                }
                let verdict = evaluate_composite_sample(os_major, candidate, &sample());
                if cancelled() {
                    return Err(composite_cancelled_threw());
                }
                match verdict {
                    Ok(()) if clock_ms() < deadline_ms => return Ok(Ok(())),
                    Ok(()) => last = CompositeRefusal::StaleProof,
                    Err(reason) => last = reason,
                }
            }
        }
        let remaining_ms = deadline_ms.saturating_sub(clock_ms());
        if remaining_ms == 0 {
            break;
        }
        if park(Duration::from_millis(remaining_ms.min(interval_ms))) == CompositePark::Cancelled {
            return Err(composite_cancelled_threw());
        }
    }
    if cancelled() {
        return Err(composite_cancelled_threw());
    }
    Err(DispatchError::threw(format!(
        "trailing post-create select unproven: Mission Control exit (CompositeReadback) unproven within {}ms (last refusal: {}); created Space retained with proof; no gesture dispatched",
        wait_ms,
        last.reason()
    )))
}

/// One production composite sample set on the calling (owner) thread:
/// SLS topology first (the oldest read; its age bounds the set), joined
/// against the pinned `(cgid, UUID)`; then a fresh WindowManager AX
/// namespace traversal and the complete CG inventory, joined by one
/// libproc identity-continuity post-check.
#[cfg(target_os = "macos")]
pub(crate) fn production_composite_sample(
    display: usize,
    pinned_cgid: u32,
    pinned_uuid: &str,
    identity: ProcessIdentity,
    exit_deadline: Instant,
) -> CompositeSample {
    #[cfg(target_os = "macos")]
    {
        let started = Instant::now();
        let topology = crate::mc_lifecycle::live::fresh_snapshot()
            .ok()
            .filter(|snapshot| {
                crate::mc_lifecycle::display_cgid_of_pinned(
                    snapshot,
                    display,
                    pinned_cgid,
                    pinned_uuid,
                )
                .is_ok()
            });
        let deadline = exit_deadline.min(
            started + Duration::from_millis(crate::composite_readback::COMPOSITE_FRESHNESS_MS),
        );
        let ax = crate::mc_lifecycle::live::windowmanager_ax_namespace_until(
            identity,
            pinned_cgid,
            deadline,
        );
        let cg_list = (Instant::now() < deadline).then(crate::ffi::cg_window_list_complete);
        let (ax, cg) = if !crate::mc_lifecycle::live::windowmanager_identity_continues(identity) {
            (AxNamespace::Unreadable, CgPresentation::Incomplete)
        } else {
            let cg = match cg_list {
                Some(Ok(list)) if list.skipped == 0 => {
                    presentation_for_pid(identity, list.windows.iter().map(|w| (w.pid, w.layer)))
                }
                _ => CgPresentation::Incomplete,
            };
            (ax, cg)
        };
        CompositeSample {
            topology,
            ax,
            cg,
            age_ms: u64::try_from(started.elapsed().as_nanos().div_ceil(1_000_000))
                .unwrap_or(u64::MAX),
        }
    }
}

/// Route decision for one pinned create, made by the backend before the
/// leg and carried by the leg's pre-press hook: `hooked` (macOS >=27)
/// classifies the exact control's actual owner at the press; the legacy
/// path runs unhooked. `expected_wm` is the libproc-acquired
/// WindowManager identity when acquisition succeeded (a WindowManager
/// control must authenticate against it; never a Dock substitute).
/// `dock_armed` records whether the Dock exit watch armed before the
/// open - a Dock-owned press requires it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CreateRoute {
    pub hooked: bool,
    pub expected_wm: Option<ProcessIdentity>,
    pub dock_armed: bool,
}

/// Injectable pinned single-Space create leg: the one pre-existing
/// pinned create implementation (hooked or plain). Production
/// ([`LiveMcCreateEffect`]) runs the live leg; tests script the outcome
/// and never open Mission Control.
pub(crate) trait McCreateEffect {
    /// Libproc-only WindowManager identity acquisition: the exact
    /// system executable plus kernel start time for the current
    /// WindowManager owner. `None` means no identity could be acquired;
    /// the hooked leg then authenticates the control's own PID in
    /// place. Production never reads the running-application table or
    /// an AppKit display snapshot here.
    fn composite_identity(&mut self) -> Option<ProcessIdentity> {
        None
    }
    /// Run the pinned create on `display` (joined by the exact
    /// `(cgid, managed UUID)` identity) inside `budget` under `route`.
    /// `Ok` carries the press outcome and, on the hooked route, the
    /// actual owner classified at the exact press; `Err(refused)`
    /// appends nothing (pre-effect refusal); `Err(threw)` ran at or
    /// after the touch with an unknown effect.
    fn create_append(
        &mut self,
        display: usize,
        cgid: u32,
        uuid: &str,
        route: CreateRoute,
        budget: &mut crate::mc_probe::ActionBudget,
    ) -> Result<CreateOutcome, DispatchError>;
}

/// Pinned-create outcome: the actual owner classified at the exact press
/// on the hooked route; `None` on the legacy route (the armed Dock
/// watch owns the proof there).
#[derive(Debug, Clone)]
pub(crate) struct CreateOutcome {
    pub owner: Option<crate::mc_lifecycle::PinnedActualOwner>,
}

/// Production pinned create: the pre-existing create leg (fresh SLS join,
/// verified pinned identity, one budgeted open/press, exact-append
/// readback) — unchanged semantics, new home so tests can script the leg.
pub(crate) struct LiveMcCreateEffect;

impl McCreateEffect for LiveMcCreateEffect {
    fn composite_identity(&mut self) -> Option<ProcessIdentity> {
        crate::mc_lifecycle::live::windowmanager_identity_libproc().ok()
    }

    fn create_append(
        &mut self,
        display: usize,
        cgid: u32,
        uuid: &str,
        route: CreateRoute,
        budget: &mut crate::mc_probe::ActionBudget,
    ) -> Result<CreateOutcome, DispatchError> {
        if route.hooked {
            let (outcome, owner) = crate::mc_lifecycle::live::mc_add_space_pinned_wm_bound(
                display,
                cgid,
                uuid,
                route.expected_wm,
                route.dock_armed,
                budget,
            )
            .map_err(DispatchError::from_mc)?;
            if let Some(e) = outcome.close_error {
                eprintln!("tiler-macos select pinned create close shortfall accepted ({e})");
            }
            return Ok(CreateOutcome { owner });
        }
        let outcome =
            crate::mc_lifecycle::live::mc_add_space_pinned(display, cgid, uuid, budget, false)
                .map_err(DispatchError::from_mc)?;
        if let Some(e) = outcome.close_error {
            eprintln!("tiler-macos select pinned create close shortfall accepted ({e})");
        }
        Ok(CreateOutcome { owner: None })
    }
}

/// Production poster: the pinned multi-pair dispatch plus the single
/// pending release, both through the session tap (see
/// [`crate::space_switch_edges::post_gesture_pairs`] /
/// [`post_gesture_release`](crate::space_switch_edges::post_gesture_release)).
pub struct LiveSwipePoster;

impl SwipePoster for LiveSwipePoster {
    fn post_pairs(&mut self, sign: f64, pairs: usize) -> PairsPosted {
        match crate::space_switch_edges::post_gesture_pairs(sign, pairs) {
            GesturePairsOutcome::Paired(report) => PairsPosted {
                began_posted: report.began_posted,
                ended_posted: report.ended_posted,
                pending_sign: None,
                error: None,
            },
            GesturePairsOutcome::Pending {
                report,
                sign,
                error,
            } => PairsPosted {
                began_posted: report.began_posted,
                ended_posted: report.ended_posted,
                pending_sign: Some(sign),
                error: Some(error),
            },
            GesturePairsOutcome::Refused { report, error } => PairsPosted {
                began_posted: report.began_posted,
                ended_posted: report.ended_posted,
                pending_sign: None,
                error: Some(error),
            },
        }
    }

    fn post_pairs_guarded(
        &mut self,
        sign: f64,
        pairs: usize,
        guard: &dyn Fn() -> Result<(), String>,
    ) -> Result<PairsPosted, String> {
        match crate::space_switch_edges::post_gesture_pairs_guarded(sign, pairs, Some(guard)) {
            GesturePairsOutcome::Paired(report) => Ok(PairsPosted {
                began_posted: report.began_posted,
                ended_posted: report.ended_posted,
                pending_sign: None,
                error: None,
            }),
            GesturePairsOutcome::Pending {
                report,
                sign,
                error,
            } => Ok(PairsPosted {
                began_posted: report.began_posted,
                ended_posted: report.ended_posted,
                pending_sign: Some(sign),
                error: Some(error),
            }),
            GesturePairsOutcome::Refused { report, error } => Ok(PairsPosted {
                began_posted: report.began_posted,
                ended_posted: report.ended_posted,
                pending_sign: None,
                error: Some(error),
            }),
        }
    }

    fn release(&mut self, sign: f64) -> Result<(), String> {
        crate::space_switch_edges::post_gesture_release(sign)
    }

    fn fence(&mut self, display_id: &str) -> Result<(), String> {
        // Fresh live fence for the pinned display immediately before the
        // first gesture post: exactly focused nonfullscreen window/app plus
        // that display's ordinary current Space. A refusal posts nothing.
        crate::space_synthetic_gate::require_swipe_target(0, Some(display_id))
    }

    fn post_targeted_27(
        &mut self,
        job: &TargetedSwipeJob<'_>,
        topo: &mut dyn SwipeTopology,
        latch: &SpaceSelectLatch,
        cancel: &AtomicBool,
    ) -> Result<(), DispatchError> {
        #[cfg(target_os = "macos")]
        {
            use crate::mc_lifecycle::live::{fresh_snapshot, mc_closed_verified};
            use crate::mc_probe::validate_goto_effect;

            let before = job.before;
            let target = job.target;
            let legs = job.legs;
            let op = job.op.unwrap_or("none");
            let refuse = DispatchError::refused;
            let count = legs.published_displays.len();
            let index = legs.display_index;
            let uuid = legs.pinned_uuid.as_str();
            let cgid = legs.pinned_cgid;
            let pre = fresh_snapshot().map_err(|err| refuse(err.to_string()))?;
            let pinned = pre
                .displays
                .get(index)
                .filter(|row| row.identifier.as_deref() == Some(uuid));
            if pre.displays.len() != count
                || !targeted_swipe_display_count_allowed(count)
                || (count == 2 && legs.published_separate != Some(true))
                || crate::ffi::cg_display_uuid(cgid).as_deref() != Some(uuid)
                || !pinned.is_some_and(|row| row.current == Some(before.current))
                || pre
                    .displays
                    .iter()
                    .any(|row| row.current.is_none() || row.identifier.is_none())
                || (count == 2 && pre.displays[0].identifier == pre.displays[1].identifier)
            {
                return Err(refuse(
                    "Dock swipe has no fresh exact target display".to_owned(),
                ));
            }
            let row = topo.fresh_full_row().map_err(refuse)?;
            if row.display_id != before.display
                || row.display_id != uuid
                || row.full_order != pre.displays[index].spaces
                || row.user_spaces != before.spaces
                || row.current != before.current
                || !row.user_spaces.contains(&target)
            {
                return Err(refuse(
                    "Dock swipe target row changed before dispatch".to_owned(),
                ));
            }
            // Exact fresh no-op: the target is already this display's
            // current Space on the just-reproved row. Post nothing and do not
            // open or read Mission Control. Cancellation still refuses first:
            // a cancelled job must never report success for an action it
            // would no longer perform.
            if cancel.load(Ordering::SeqCst) || latch.cancelled() {
                return Err(refuse("Dock swipe cancelled before dispatch".to_owned()));
            }
            if row.current == target && job.composite.is_none() {
                // Already-there proof on the just-reproved row and the
                // cancellation check above: nothing posts.
                crate::mc_presentation_trace::emit_gate_done(
                    crate::mc_presentation_trace::timing_now_us(),
                    false,
                    "noop",
                );
                crate::mc_presentation_trace::emit_arrival("dock-swipe-27", target, "noop");
                return Ok(());
            }
            let (sign, steps) = swipe_plan(&row.full_order, row.current, target).map_err(refuse)?;
            let prepare = || {
                let bounds = objc2_core_graphics::CGDisplayBounds(cgid);
                if bounds.size.width <= 0.0 || bounds.size.height <= 0.0 {
                    return Err("Dock swipe target has no positive display bounds".to_owned());
                }
                let plan = crate::space_switch_candidate_27::prepare_gesture_27(sign, steps)?;
                plan.locate(objc2_core_foundation::CGPoint::new(
                    bounds.origin.x + bounds.size.width / 2.0,
                    bounds.origin.y + bounds.size.height / 2.0,
                ));
                Ok((plan, bounds))
            };
            let cancelled = || cancel.load(Ordering::SeqCst) || latch.cancelled();
            let fence_us = std::cell::Cell::new(0u64);
            // Preserve a typed supersession across the non-composite
            // boundary's String error channel.
            let superseded = std::cell::Cell::new(false);
            let mut observed = latch.generation();
            let boundary = |bounds| {
                if cancelled() {
                    return Err("Dock swipe cancelled before dispatch".to_owned());
                }
                // A WindowManager append proves MC closure with the
                // final composite sample instead of this Dock-route check.
                if crate::ffi::cg_display_uuid(cgid).as_deref() != Some(uuid)
                    || objc2_core_graphics::CGDisplayBounds(cgid) != bounds
                    || (job.composite.is_none()
                        && !mc_closed_verified().map_err(|err| err.to_string())?)
                {
                    return Err(
                        "Dock swipe target or Mission Control changed before dispatch".to_owned(),
                    );
                }
                let fresh = fresh_snapshot().map_err(|err| err.to_string())?;
                validate_goto_effect(&pre, &fresh, index, before.current)
                    .map_err(|err| err.to_string())?;
                crate::space_synthetic_gate::require_swipe_target(index, Some(uuid))?;
                if cancelled() {
                    return Err("Dock swipe cancelled before dispatch".to_owned());
                }
                // The non-composite route posts directly after this boundary.
                // The composite route must still pass its final sample.
                if job.composite.is_none() && !crate::select_main_context::job_permit_mark_issued()
                {
                    superseded.set(true);
                    return Err("Dock swipe superseded before first post".to_owned());
                }
                // Final fence passed: local stamp only (the gate record
                // emits after the post this boundary authorized).
                fence_us.set(crate::mc_presentation_trace::timing_now_us());
                Ok(())
            };
            let posted = if let Some(candidate) = job.composite {
                use crate::space_switch_candidate_27::PreparedGesture27;
                let started = Instant::now();
                let deadline = started + Duration::from_millis(MC_EXIT_WAIT_MS);
                let mut generation = latch.generation();
                let mut prepared = None;
                let composite_outcome = await_composite_boundary(
                    candidate,
                    crate::ffi::macos_major(),
                    cancel,
                    latch,
                    MC_EXIT_WAIT_MS,
                    Duration::from_millis(crate::composite_readback::COMPOSITE_SAMPLE_INTERVAL_MS),
                    || {
                        production_composite_sample(
                            index,
                            cgid,
                            uuid,
                            candidate.provenance.identity,
                            deadline,
                        )
                    },
                    || {
                        crate::select_main_context::until(deadline, || {
                            let (plan, bounds) = prepare()?;
                            boundary(bounds)?;
                            fresh_gate_fence(&mut LiveGateReads, cancel, latch, "composite select")
                                .map_err(|e| e.reason)?;
                            PreparedGesture27::recheck_post_gates()?;
                            prepared = Some(plan);
                            Ok(())
                        })
                    },
                    || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                    |slice| match latch.wait(generation, slice) {
                        LatchWait::Advanced(next) => {
                            generation = next;
                            CompositePark::Continue
                        }
                        LatchWait::TimedOut => CompositePark::Continue,
                        LatchWait::Cancelled => CompositePark::Cancelled,
                    },
                );
                composite_outcome?.map_err(refuse)?;
                let plan = prepared.expect("fresh composite guard prepared the plan");
                // Only the successful final sample, cancellation and
                // deadline checks authorize marking and posting.
                fence_us.set(crate::mc_presentation_trace::timing_now_us());
                if !crate::select_main_context::job_permit_mark_issued() {
                    return Err(DispatchError::superseded(
                        "Dock swipe superseded before first post; no actuation".to_owned(),
                    ));
                }
                let posted = plan.post_prechecked();
                eprintln!(
                    "tiler-macos select route=composite-readback phase=accepted op={op} target={target} events={posted}"
                );
                posted
            } else {
                let (plan, bounds) = prepare().map_err(refuse)?;
                let posted = plan.post_after(|| boundary(bounds));
                if superseded.get() {
                    return Err(DispatchError::superseded(
                        "Dock swipe superseded before first post; no actuation".to_owned(),
                    ));
                }
                posted.map_err(refuse)?
            };
            // Actual post returned: the final-fence stamp (boundary /
            // composite guard) emits now, never between gate and post.
            // Zero posted events is no post: gate only, no post record.
            if posted == 0 {
                crate::mc_presentation_trace::emit_gate_done(fence_us.get(), false, "no-post");
            } else {
                // Actual events posted: the selector ran, whatever the
                // settlement below concludes. (Permit marks above are
                // pre-post fences and never set this record.)
                crate::select_main_context::job_mark_view_called();
                crate::mc_presentation_trace::emit_gate_done(fence_us.get(), true, "posted");
                crate::mc_presentation_trace::emit_stage(
                    "post",
                    format_args!(
                        " route={} target={target} events={posted}",
                        if job.composite.is_some() {
                            "composite-readback"
                        } else {
                            "dock-swipe-27"
                        }
                    ),
                );
                crate::select_main_context::emit_job_issue(if job.composite.is_some() {
                    "composite-readback"
                } else {
                    "dock-swipe-27"
                });
            }
            eprintln!(
                "tiler-macos select route=dock-swipe-27 phase=posted op={op} source={} target={} events={posted}",
                row.current, target
            );
            let deadline = Instant::now() + legs.settle_deadline;
            loop {
                if cancelled() {
                    return Err(DispatchError::accepted(
                        "Dock swipe cancelled after posting; no replay",
                    ));
                }
                if let Ok(after) = fresh_snapshot() {
                    let current = after.displays.get(index).and_then(|row| row.current);
                    if let Some(current) = current {
                        validate_goto_effect(&pre, &after, index, current)
                            .map_err(|err| DispatchError::accepted(err.to_string()))?;
                        if current == target && !cancelled() {
                            crate::mc_presentation_trace::emit_arrival(
                                if job.composite.is_some() {
                                    "composite-readback"
                                } else {
                                    "dock-swipe-27"
                                },
                                target,
                                "arrived",
                            );
                            let elapsed = job.t_base.elapsed().as_millis();
                            eprintln!(
                                "tiler-macos select route=dock-swipe-27 phase=settled op={op} target={target} elapsed_ms={elapsed}"
                            );
                            return Ok(());
                        }
                    }
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(DispatchError::accepted(
                        "Dock swipe arrival unproven; no replay",
                    ));
                }
                if let LatchWait::Advanced(next) = latch.wait(observed, remaining) {
                    observed = next;
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (job, topo, latch, cancel);
            Err(DispatchError::refused(
                "augmented Dock swipe is macOS-only; no actuation",
            ))
        }
    }

    fn live_targeted_route(&self) -> bool {
        cfg!(target_os = "macos")
    }
}

/// Production topology over the caller's pinned plain-data legs: fresh SLS
/// rows plus per-SID type reads on this thread, joined against the
/// main-published `(display_index, cgid, managed UUID)` — never an AppKit
/// read, so this thread neither touches nor blocks the main thread.
pub struct LiveSwipeTopology {
    display_index: usize,
    pinned_cgid: u32,
    pinned_uuid: String,
    published: Vec<crate::topology::DisplayGeometry>,
    separate: Option<bool>,
}

impl LiveSwipeTopology {
    #[must_use]
    pub fn pinned(
        display_index: usize,
        pinned_cgid: u32,
        pinned_uuid: &str,
        published: &[crate::topology::DisplayGeometry],
        separate: Option<bool>,
    ) -> Self {
        Self {
            display_index,
            pinned_cgid,
            pinned_uuid: pinned_uuid.to_owned(),
            published: published.to_vec(),
            separate,
        }
    }
}

impl SwipeTopology for LiveSwipeTopology {
    fn display_count(&mut self) -> Result<usize, String> {
        crate::workspace_select::fresh_display_count()
    }

    fn fresh_full_row(&mut self) -> Result<FullRow, String> {
        fresh_pinned_full_row(self.display_index, self.pinned_cgid, &self.pinned_uuid)
    }

    fn revision(&mut self) -> Option<u64> {
        let rows = crate::ffi::sls_display_rows().ok()?;
        Some(crate::topology::fingerprint_snapshot(
            &self.published,
            &rows,
            self.separate,
        ))
    }
}

/// Pure pinned-row assembly over one SLS row plus a type closure: the
/// pinned `(cgid, managed UUID)` joins by exact identifier — never
/// positional, never guessed. Refuses zero CG IDs, missing identities,
/// identifier mismatch (stale publication or display swap), empty rows,
/// missing current, current outside the native order, empty user rows,
/// and unreadable types. Tested with producer-shaped fixtures (see
/// `dock_swipe_select_tests`).
pub(crate) fn assemble_pinned_row(
    spaces: &[u64],
    current: Option<u64>,
    identifier: Option<&str>,
    space_type: &dyn Fn(u64) -> Result<crate::ffi::SlsSpaceType, String>,
    display_index: usize,
    pinned_cgid: u32,
    pinned_uuid: &str,
) -> Result<FullRow, String> {
    if pinned_cgid == 0 {
        return Err("dock-swipe refused: pinned display has no CG display ID".to_owned());
    }
    let identifier = identifier.ok_or_else(|| {
        format!("dock-swipe refused: display {display_index} identity unreadable")
    })?;
    if identifier != pinned_uuid {
        return Err(
            "dock-swipe refused: pinned display UUID no longer names the SLS row".to_owned(),
        );
    }
    if spaces.is_empty() {
        return Err("dock-swipe refused: native row empty".to_owned());
    }
    let current =
        current.ok_or_else(|| "dock-swipe refused: current Space unreadable".to_owned())?;
    if !spaces.contains(&current) {
        return Err("dock-swipe refused: current Space not in native order".to_owned());
    }
    let mut user_spaces = Vec::new();
    let mut detached = None;
    for sid in spaces {
        match space_type(*sid)? {
            crate::ffi::SlsSpaceType::User => user_spaces.push(*sid),
            crate::ffi::SlsSpaceType::Fullscreen if *sid == current => detached = Some(*sid),
            _ => continue,
        }
    }
    if user_spaces.is_empty() {
        return Err("dock-swipe refused: user row unprovable".to_owned());
    }
    Ok(FullRow {
        display_id: identifier.to_owned(),
        full_order: spaces.to_vec(),
        user_spaces,
        current,
        detached,
    })
}

/// Fresh pinned full-order row over live OS reads (SLS rows plus per-SID
/// type reads on the calling thread). Thin wrapper over
/// [`assemble_pinned_row`].
pub(crate) fn fresh_pinned_full_row(
    display_index: usize,
    pinned_cgid: u32,
    pinned_uuid: &str,
) -> Result<FullRow, String> {
    let rows =
        crate::ffi::sls_display_rows().map_err(|e| format!("dock-swipe refused: rows ({e})"))?;
    let row = rows.get(display_index).ok_or_else(|| {
        format!(
            "dock-swipe refused: display {display_index} unknown ({} rows)",
            rows.len()
        )
    })?;
    assemble_pinned_row(
        &row.spaces,
        row.current,
        row.identifier.as_deref(),
        &|sid| crate::ffi::sls_space_type(sid).map_err(|e| e.to_string()),
        display_index,
        pinned_cgid,
        pinned_uuid,
    )
}

/// One bounded metadata-only dispatch line (phase boundary: intent).
/// Operation identity plus IDs and counts only — never content.
#[must_use]
pub fn format_dock_swipe_dispatch_line(
    op: &str,
    source: u64,
    target: u64,
    steps: usize,
    sign: f64,
    elapsed_ms: u64,
) -> String {
    format!(
        "tiler-macos select route=dock-swipe phase=dispatch op={op} source={source} target={target} steps={steps} sign={sign:+.0} elapsed_ms={elapsed_ms}"
    )
}

/// One bounded metadata-only posted line (phase boundary: actuation).
#[must_use]
pub fn format_dock_swipe_posted_line(
    op: &str,
    source: u64,
    target: u64,
    began: usize,
    ended: usize,
    elapsed_ms: u64,
) -> String {
    format!(
        "tiler-macos select route=dock-swipe phase=posted op={op} source={source} target={target} began={began} ended={ended} elapsed_ms={elapsed_ms}"
    )
}

/// One bounded metadata-only settled line (phase boundary: proof).
/// `confirmed` names whether the native current now reads exactly the
/// target — posting is never read as arrival, and visual/input readiness
/// is never inferred.
#[must_use]
pub fn format_dock_swipe_settled_line(
    op: &str,
    source: u64,
    target: u64,
    native_current: Option<u64>,
    confirmed: bool,
    elapsed_ms: u64,
) -> String {
    format!(
        "tiler-macos select route=dock-swipe phase=settled op={op} source={source} target={target} native_current={native_current:?} confirmed={confirmed} elapsed_ms={elapsed_ms}"
    )
}

/// One bounded metadata-only refused line (phase boundary: refusal).
/// Emitted on every refusal path so no attempted select goes unmeasured.
#[must_use]
pub fn format_dock_swipe_refused_line(
    op: &str,
    source: Option<u64>,
    target: u64,
    reason: &str,
    elapsed_ms: u64,
) -> String {
    format!(
        "tiler-macos select route=dock-swipe phase=refused op={op} source={source:?} target={target} reason={reason} elapsed_ms={elapsed_ms}"
    )
}

/// One Dock-swipe select request: the logical target plus the resolved
/// context. `t_base` chains submit-to-observed timing across threads
/// (logging only); `deadline` bounds the event-driven settlement.
pub struct SwipeRequest<'a> {
    pub target: u64,
    pub os_major: Option<u32>,
    pub before: Option<&'a SelectionSnapshot>,
    pub op: Option<&'a str>,
    pub t_base: Instant,
    pub deadline: Duration,
}

/// Live seams for one Dock-swipe select (all owned by the caller).
pub struct SwipeSeams<'a> {
    pub topo: &'a mut dyn SwipeTopology,
    pub poster: &'a mut dyn SwipePoster,
    pub latch: &'a SpaceSelectLatch,
    pub cancel: &'a AtomicBool,
    pub gates: &'a SelectGates,
}

/// Execute one Dock-swipe select of the existing `target` SID: fresh
/// same-display full-order proof, selector-entry drift fence against
/// `before`, version gate, owner-fresh pre-dispatch gates, immediate pair
/// dispatch, then the event-driven settlement loop — a fresh native read
/// on EVERY latch event until the exact target, one absolute deadline, or
/// cancellation. Intermediate and non-target notifications are normal.
/// The deadline takes one final read (covers lost/early notifications).
/// Cancellation refuses promptly without advancing history. Confirmation
/// re-proves the same display identity, full order, user row, and
/// single-display count — not just the current SID.
///
/// Returns `Ok(changed)` (`false` for the already-there path, which posts
/// nothing). Any `Err` is honest refusal/unproven output: history advances
/// nowhere, nothing replays, and a `began`-without-`ended` partial
/// releases exactly once before returning.
pub fn execute_dock_swipe_select(
    req: SwipeRequest<'_>,
    seams: SwipeSeams<'_>,
) -> Result<bool, DispatchError> {
    let op = req.op.unwrap_or("none");
    let elapsed_ms = || req.t_base.elapsed().as_millis().min(u128::from(u64::MAX)) as u64;
    let refused = |source: Option<u64>, reason: String| -> DispatchError {
        eprintln!(
            "{}",
            format_dock_swipe_refused_line(op, source, req.target, &reason, elapsed_ms())
        );
        DispatchError::refused(reason)
    };
    let threw = |source: Option<u64>, reason: String| -> DispatchError {
        eprintln!(
            "{}",
            format_dock_swipe_refused_line(op, source, req.target, &reason, elapsed_ms())
        );
        DispatchError::threw(reason)
    };
    if !seams.gates.session_unlocked {
        return Err(refused(
            None,
            "dock-swipe refused: session not unlocked pre-dispatch".to_owned(),
        ));
    }
    if seams.gates.secure_active {
        return Err(refused(
            None,
            "dock-swipe refused: Secure Input active pre-dispatch".to_owned(),
        ));
    }
    if seams.gates.lock_screen {
        return Err(refused(
            None,
            "dock-swipe refused: lock screen pre-dispatch".to_owned(),
        ));
    }
    // Evidence-scoped classic Dock swipe gate: the pre-27 yabai payload has
    // no display targeting (its topology and fence are pinned to display 0),
    // and macOS 27+ refused it in favor of the augmented candidate
    // (`docs/changes/macos-0.1-native-spaces-prior-art.md`). Multi-display
    // keyboard selection therefore uses pinned Mission Control, not this
    // single-display route.
    match seams.topo.display_count() {
        Ok(1) => {}
        Ok(n) => {
            return Err(refused(
                None,
                format!("dock-swipe refused: expected exactly one native display, found {n}"),
            ));
        }
        Err(e) => {
            return Err(refused(
                None,
                format!("dock-swipe refused: display count unreadable ({e})"),
            ));
        }
    }
    // The pre-27 yabai payload is the only classic shape; macOS >=27 and an
    // unreadable major refuse here (the targeted 27 candidate is a separate
    // observed-family route owned by `space_switch_candidate_27`).
    if let Err(e) = gesture_payload_allowed(req.os_major) {
        return Err(refused(None, format!("dock-swipe refused: {e}")));
    }
    if req.target == 0 {
        return Err(refused(
            None,
            "dock-swipe refused: zero target SID".to_owned(),
        ));
    }
    let row0 = seams
        .topo
        .fresh_full_row()
        .map_err(|e| refused(None, format!("dock-swipe refused: {e}")))?;
    // Selector-entry drift fence: the fresh user row must equal the
    // claim-time `before` (display identity, mapping, and current).
    if let Some(before) = req.before
        && (row0.display_id != before.display
            || row0.user_spaces != before.spaces
            || row0.current != before.current)
    {
        return Err(refused(
            Some(row0.current),
            "dock-swipe refused: fresh user row drifted from claim-time row; no swipe dispatched"
                .to_owned(),
        ));
    }
    if !row0.user_spaces.contains(&req.target) {
        return Err(refused(
            Some(row0.current),
            format!(
                "dock-swipe refused: target Space {} not in user row",
                req.target
            ),
        ));
    }
    let (sign, pairs) = swipe_plan(&row0.full_order, row0.current, req.target)
        .map_err(|e| refused(Some(row0.current), e))?;
    if seams.cancel.load(Ordering::SeqCst) || seams.latch.cancelled() {
        return Err(refused(
            Some(row0.current),
            "dock-swipe refused: cancelled before dispatch".to_owned(),
        ));
    }
    // Immediate pre-post read: already-there proves without posting (the
    // higher-level history contract still observes the change) only when
    // the same display identity, full native order, and user row still
    // hold; a moved source — current OR topology — refuses instead of
    // posting a stale ordinal distance. A target that arrived under a
    // moved topology likewise refuses: the no-post proof is only honest
    // on unchanged topology. Ordinary sequential read/post race accepted
    // past this point.
    match seams.topo.fresh_full_row() {
        Ok(pre)
            if pre.current == req.target
                && pre.display_id == row0.display_id
                && pre.full_order == row0.full_order
                && pre.user_spaces == row0.user_spaces =>
        {
            let fence_us = crate::mc_presentation_trace::timing_now_us();
            eprintln!(
                "{}",
                format_dock_swipe_settled_line(
                    op,
                    row0.current,
                    req.target,
                    Some(pre.current),
                    true,
                    elapsed_ms()
                )
            );
            // Already-there proof: passes, nothing posts.
            crate::mc_presentation_trace::emit_gate_done(fence_us, false, "noop");
            crate::mc_presentation_trace::emit_arrival("dock-swipe", req.target, "noop");
            return Ok(false);
        }
        Ok(pre) if pre.current == req.target => {
            return Err(refused(
                Some(pre.current),
                "dock-swipe unproven: target arrived but topology drifted pre-post; history unchanged; no replay"
                    .to_owned(),
            ));
        }
        Ok(pre)
            if pre.current == row0.current
                && pre.display_id == row0.display_id
                && pre.full_order == row0.full_order
                && pre.user_spaces == row0.user_spaces => {}
        Ok(pre) if pre.current != row0.current => {
            return Err(refused(
                Some(pre.current),
                format!(
                    "dock-swipe refused: source Space moved {}->{} pre-post; no swipe dispatched",
                    row0.current, pre.current
                ),
            ));
        }
        Ok(pre) => {
            return Err(refused(
                Some(pre.current),
                "dock-swipe refused: topology drifted pre-post; no swipe dispatched".to_owned(),
            ));
        }
        Err(e) => {
            return Err(refused(
                Some(row0.current),
                format!("dock-swipe refused: pre-post row unreadable ({e})"),
            ));
        }
    }
    if pairs == 0 {
        return Err(refused(
            Some(row0.current),
            format!(
                "dock-swipe refused: plan is a no-op yet native current reads {}; refusing without posting",
                row0.current
            ),
        ));
    }
    // The final fence is the poster fence immediately before the post;
    // its local stamp emits only after `post_pairs` returns.
    let fence_us = match seams.poster.fence(&row0.display_id) {
        Ok(()) => crate::mc_presentation_trace::timing_now_us(),
        Err(e) => {
            return Err(refused(
                Some(row0.current),
                format!("dock-swipe refused: {e}; no swipe dispatched"),
            ));
        }
    };
    eprintln!(
        "{}",
        format_dock_swipe_dispatch_line(op, row0.current, req.target, pairs, sign, elapsed_ms())
    );
    // Exact first-effect linearization: the permit mark runs inside the
    // poster at the exact pre-first-`CGEvent::post` point (after every
    // safety gate, marshal, and event creation that can still refuse
    // with zero posts — never at submission, never before preparation).
    // The checked flag keeps the typed superseded outcome distinct from
    // an ordinary zero-post refusal; no scoped permit always allows.
    #[cfg(any(target_os = "macos", test))]
    let superseded = std::cell::Cell::new(false);
    #[cfg(any(target_os = "macos", test))]
    let guard = || -> Result<(), String> {
        if crate::select_main_context::job_permit_mark_issued() {
            Ok(())
        } else {
            superseded.set(true);
            Err("dock-swipe superseded before first post".to_owned())
        }
    };
    #[cfg(any(target_os = "macos", test))]
    let posted = match seams.poster.post_pairs_guarded(sign, pairs, &guard) {
        Ok(posted) => posted,
        Err(error) => PairsPosted {
            began_posted: 0,
            ended_posted: 0,
            pending_sign: None,
            error: Some(error),
        },
    };
    #[cfg(not(any(target_os = "macos", test)))]
    let posted = seams.poster.post_pairs(sign, pairs);
    #[cfg(any(target_os = "macos", test))]
    if superseded.get() {
        return Err(DispatchError::superseded(
            "dock-swipe superseded before first post; no actuation".to_owned(),
        ));
    }
    if posted.began_posted == 0 && posted.ended_posted == 0 {
        // Neither phase posted: no actual post happened, so no post
        // record — the gate record alone says the fence passed.
        crate::mc_presentation_trace::emit_gate_done(fence_us, false, "no-post");
    } else {
        // Actual gesture phases posted: the selector ran, whatever the
        // settlement below concludes. (The poster guard's permit mark is
        // a pre-post fence and never sets this record; a zero-post
        // refusal above stays uncalled.)
        crate::select_main_context::job_mark_view_called();
        crate::mc_presentation_trace::emit_gate_done(fence_us, true, "posted");
        crate::mc_presentation_trace::emit_stage(
            "post",
            format_args!(
                " route=dock-swipe target={} began={} ended={}",
                req.target, posted.began_posted, posted.ended_posted
            ),
        );
        #[cfg(any(target_os = "macos", test))]
        crate::select_main_context::emit_job_issue("dock-swipe");
    }
    eprintln!(
        "{}",
        format_dock_swipe_posted_line(
            op,
            row0.current,
            req.target,
            posted.began_posted,
            posted.ended_posted,
            elapsed_ms()
        )
    );
    if let Some(sign) = posted.pending_sign {
        let release = seams.poster.release(sign);
        let reason = format!(
            "dock-swipe unproven: began-without-ended partial (began={} ended={}) release={} ({:?}); no replay",
            posted.began_posted,
            posted.ended_posted,
            release.map(|()| "posted").unwrap_or("refused"),
            posted.error,
        );
        eprintln!(
            "{}",
            format_dock_swipe_settled_line(op, row0.current, req.target, None, false, elapsed_ms())
        );
        return Err(threw(None, reason));
    }
    if posted.began_posted != pairs || posted.ended_posted != pairs {
        if posted.began_posted == 0 && posted.ended_posted == 0 {
            return Err(refused(
                Some(row0.current),
                format!(
                    "dock-swipe refused: posted 0/{pairs} pairs ({:?}); nothing posted, no replay",
                    posted.error
                ),
            ));
        }
        let reason = format!(
            "dock-swipe unproven: partial posting ({}/{} began, {}/{} ended) ({:?}); history unchanged, no replay",
            posted.began_posted, pairs, posted.ended_posted, pairs, posted.error
        );
        eprintln!(
            "{}",
            format_dock_swipe_settled_line(op, row0.current, req.target, None, false, elapsed_ms())
        );
        return Err(threw(None, reason));
    }
    if seams.cancel.load(Ordering::SeqCst) || seams.latch.cancelled() {
        return Err(DispatchError::accepted(
            "dock-swipe unproven: cancelled after posting; no replay".to_owned(),
        ));
    }
    // Event-driven settlement: one absolute deadline; a fresh full-row
    // read on EVERY latch event until the exact target. Intermediate and
    // non-target notifications are normal for nonadjacent swipes. Only
    // the deadline takes a final read. `observed` is claimed once up front
    // (an event racing loop entry makes the first wait return at once);
    // every later wait reuses the generation the previous wait advanced
    // to, and any event between a read and its wait short-circuits it —
    // so no notification is ever lost without polling.
    let absolute = Instant::now() + req.deadline;
    let mut observed = seams.latch.generation();
    let mut last_current: Option<u64>;
    loop {
        // Only the deadline takes a final read: once the absolute bound
        // is reached this iteration settles on one last proof read.
        if Instant::now() >= absolute {
            let probe = seams.topo.fresh_full_row().ok();
            last_current = probe.as_ref().map(|row| row.current);
            let confirmed = matches!(&probe, Some(row1)
                if last_current == Some(req.target)
                    && row1.display_id == row0.display_id
                    && row1.full_order == row0.full_order
                    && row1.user_spaces == row0.user_spaces)
                && matches!(seams.topo.display_count(), Ok(1));
            eprintln!(
                "{}",
                format_dock_swipe_settled_line(
                    op,
                    row0.current,
                    req.target,
                    last_current,
                    confirmed,
                    elapsed_ms()
                )
            );
            if confirmed {
                if seams.cancel.load(Ordering::SeqCst) || seams.latch.cancelled() {
                    return Err(DispatchError::accepted(
                        "dock-swipe unproven: cancelled during settlement; history unchanged; no replay"
                            .to_owned(),
                    ));
                }
                crate::mc_presentation_trace::emit_arrival("dock-swipe", req.target, "arrived");
                return Ok(row0.current != req.target);
            }
            // Posted but unproven within the bound (delayed arrival): the OS
            // accepted the dispatch. Return Accepted and let the drain's
            // genuine post read hold or settle; never an invented Threw.
            return Err(DispatchError::accepted(
                "dock-swipe unproven: arrival deadline elapsed after posting; no replay",
            ));
        }
        let probe = seams.topo.fresh_full_row().ok();
        last_current = probe.as_ref().map(|row| row.current);
        if last_current == Some(req.target) {
            match probe {
                Some(row1)
                    if row1.display_id == row0.display_id
                        && row1.full_order == row0.full_order
                        && row1.user_spaces == row0.user_spaces =>
                {
                    match seams.topo.display_count() {
                        Ok(1) => {}
                        Ok(n) => {
                            let reason = format!(
                                "dock-swipe unproven: display count moved to {n} during swipe; history unchanged"
                            );
                            eprintln!(
                                "{}",
                                format_dock_swipe_settled_line(
                                    op,
                                    row0.current,
                                    req.target,
                                    last_current,
                                    false,
                                    elapsed_ms()
                                )
                            );
                            // Posted with an unreadable confirmation leg:
                            // Accepted with the drain's genuine post read.
                            return Err(DispatchError::accepted(reason));
                        }
                        Err(e) => {
                            let reason = format!(
                                "dock-swipe unproven: display count unreadable at confirmation ({e}); history unchanged"
                            );
                            eprintln!(
                                "{}",
                                format_dock_swipe_settled_line(
                                    op,
                                    row0.current,
                                    req.target,
                                    last_current,
                                    false,
                                    elapsed_ms()
                                )
                            );
                            return Err(DispatchError::accepted(reason));
                        }
                    }
                    eprintln!(
                        "{}",
                        format_dock_swipe_settled_line(
                            op,
                            row0.current,
                            req.target,
                            last_current,
                            true,
                            elapsed_ms()
                        )
                    );
                    if seams.cancel.load(Ordering::SeqCst) || seams.latch.cancelled() {
                        return Err(DispatchError::accepted(
                            "dock-swipe unproven: cancelled during settlement; history unchanged; no replay"
                                .to_owned(),
                        ));
                    }
                    crate::mc_presentation_trace::emit_arrival("dock-swipe", req.target, "arrived");
                    return Ok(row0.current != req.target);
                }
                _ => {
                    eprintln!(
                        "{}",
                        format_dock_swipe_settled_line(
                            op,
                            row0.current,
                            req.target,
                            last_current,
                            false,
                            elapsed_ms()
                        )
                    );
                    // Posted but topology drifted under the swipe: Accepted
                    // with the drain's genuine post read, never Threw.
                    return Err(DispatchError::accepted(
                        "dock-swipe unproven: topology changed after posting; no replay",
                    ));
                }
            }
        }
        if seams.cancel.load(Ordering::SeqCst) || seams.latch.cancelled() {
            eprintln!(
                "{}",
                format_dock_swipe_settled_line(
                    op,
                    row0.current,
                    req.target,
                    last_current,
                    false,
                    elapsed_ms()
                )
            );
            return Err(DispatchError::accepted(
                "dock-swipe unproven: cancelled during settlement; history unchanged; no replay"
                    .to_owned(),
            ));
        }
        let now = Instant::now();
        let wait_clock = crate::stage_timing::PhaseClock::start();
        let waited = seams
            .latch
            .wait(observed, absolute.saturating_duration_since(now));
        crate::stage_timing::add_wait(
            crate::stage_timing::WaitKind::SelectLatch,
            wait_clock.elapsed(),
            1,
        );
        match waited {
            LatchWait::Advanced(next) => {
                observed = next;
            }
            LatchWait::Cancelled => {
                eprintln!(
                    "{}",
                    format_dock_swipe_settled_line(
                        op,
                        row0.current,
                        req.target,
                        last_current,
                        false,
                        elapsed_ms()
                    )
                );
                return Err(DispatchError::accepted(
                    "dock-swipe unproven: cancelled during settlement; history unchanged; no replay"
                        .to_owned(),
                ));
            }
            LatchWait::TimedOut => {}
        }
    }
}

/// Evidence-scoped targeted Dock swipe count cap. The signed E1 proof is
/// two extended displays on macOS 27 (`docs/changes/macos-0.1-native-spaces-prior-art.md`,
/// signed E1; `docs/backlog.md` records the two-display pass), and the E1
/// probe itself refuses any other count, so there is no 3+-display staging
/// path. Pinned Mission Control carries any count and has no such cap.
#[must_use]
pub(crate) const fn targeted_swipe_display_count_allowed(display_count: usize) -> bool {
    matches!(display_count, 1 | 2)
}

/// Whether the augmented macOS 27 exact-SID route may run for one select:
/// the existing observed-family fence (exactly major 27; never an inferred
/// 28+ family) plus the signed E1 one/two-display cap. Callers additionally
/// decide claim route eligibility; this predicate only carries the shared
/// version and target evidence gates.
#[must_use]
pub(crate) fn targeted_desktop_route_allowed(os_major: Option<u32>, display_count: usize) -> bool {
    crate::space_switch_candidate_27::candidate_27_allowed(os_major).is_ok()
        && targeted_swipe_display_count_allowed(display_count)
}

/// Route a bound single-display existing-Desktop select through pinned
/// Mission Control when the classic pre-27 Dock payload cannot run (macOS
/// 27+ or an unreadable major). A trailing index-0 reuse and a
/// separate-Spaces indicator click bound to an existing Desktop Space both
/// qualify; creation and post-create selects never do, so their established
/// route is unchanged.
#[must_use]
pub(crate) fn pinned_desktop_fallback(bound_desktop_select: bool, os_major: Option<u32>) -> bool {
    bound_desktop_select && gesture_payload_allowed(os_major).is_err()
}

/// True when core bound an indicator click to an existing logical Desktop
/// Space with a live native binding and no creation desire. The indicator
/// submit route already pins the exact output and published legs; this
/// predicate only decides whether a one-display classic-payload selection
/// may fall back to pinned Mission Control.
fn bound_indicator_desktop_select(claim: &crate::runtime_types::ClaimedSelect) -> bool {
    matches!(
        claim.action,
        crate::runtime_types::InputSemanticAction::IndicatorSelectWorkspace { .. }
    ) && claim.select_native_binding.is_some()
        && claim.select_target_workspace.is_some()
        && claim.select_creation_operation.is_none()
}

/// Pinned plain-data display legs for one off-main selection backend: the
/// caller-published identity every fresh read re-verifies — never an
/// AppKit call on the owner. Built per job on submission, then moved to
/// the owner.
#[derive(Debug, Clone)]
pub struct PinnedLegs {
    pub display_index: usize,
    pub pinned_cgid: u32,
    pub pinned_uuid: String,
    pub published_displays: Vec<crate::topology::DisplayGeometry>,
    pub published_separate: Option<bool>,
    /// Settlement bound for this job's selects (production: the arrival
    /// deadline; tests inject short bounds).
    pub settle_deadline: Duration,
}

/// One augmented macOS 27 exact-SID Desktop select: the claim-shaped row
/// fence plus the pinned display legs, the product log identity, and the
/// settlement bound. Passed by reference through the poster's one-shot
/// macOS 27 hook; no payload or proof is rebuilt outside that hook.
pub struct TargetedSwipeJob<'a> {
    pub before: &'a SelectionSnapshot,
    pub target: u64,
    pub legs: &'a PinnedLegs,
    pub op: Option<&'a str>,
    pub t_base: Instant,
    /// Post-append WindowManager binding when this select owes the
    /// composite exit proof; `None` on every ordinary select. The live
    /// poster re-checks it fresh as the final authorization immediately
    /// before posting.
    pub composite: Option<&'a CompositeCandidate>,
}

/// Owner-side select backend: fresh SLS proof plus pinned display join
/// plus pinned MC create plus Dock-swipe select — all on the owner thread,
/// zero AppKit touch. Generic over the topology/poster seams so tests
/// script every leg; [`LiveOwnerSelectBackend`] is the production shape.
/// Pending post-append exit proof after a create on this backend: the
/// single exit state the next select consumes. `Dock` - the armed Dock
/// watch (or an unhooked legacy create under an armed watch) proves the
/// exit. `Composite` - a WindowManager-owned press carrying its
/// authenticated identity and the pre-open topology; the select builds
/// the candidate from its caller-proven target SID and the boundary
/// loop proves exit at the post. `Unproven` - a hooked create left
/// neither (no armed watch, no WindowManager binding): fail closed.
enum PendingExit {
    None,
    Dock,
    Composite {
        identity: ProcessIdentity,
        original: crate::mc_probe::TopologySnapshot,
    },
    Unproven,
}

pub(crate) struct OwnerSelectBackend<T: SwipeTopology, P: SwipePoster> {
    legs: PinnedLegs,
    latch: Arc<SpaceSelectLatch>,
    cancel: Arc<AtomicBool>,
    /// Create-leg budget: unchanged semantics, no cancellation token.
    budget: crate::mc_probe::ActionBudget,
    /// Pinned MC select budget: the only budget carrying the caller's
    /// cancellation token, so create/remove/cleanup waits stay unchanged.
    select_budget: crate::mc_probe::ActionBudget,
    gate_reads: Box<dyn GateReads>,
    creator: Box<dyn McCreateEffect>,
    exit_gate: Box<dyn McExitGate>,
    /// The one pending post-append exit state (see [`PendingExit`]):
    /// what the next select owes as its exit proof after a create.
    pending_exit: PendingExit,
    topo: T,
    poster: P,
    op: Option<String>,
    t_base: Instant,
    /// Development-only fixture-owned Space gate: when present, selects
    /// actuate only owned SIDs and creates refuse (the controller owns
    /// creation). `None` leaves the normal product unchanged.
    fixture_gate: Option<crate::fixture_gate::FixtureSpaceGate>,
    /// Bounded read-only membership proof bridge to the per-app AX owner
    /// (`None` on lanes without a runtime owner: the detached membership
    /// route then refuses).
    membership: Option<crate::detached_membership::MembershipProbe>,
    /// The gesture payload the select leg dispatches under. Production
    /// reads the running OS major; offline tests pin the newest supported
    /// major so the scripted seams exercise the payload itself rather than
    /// this host's refusal gate (which has its own test).
    os_major: Option<u32>,
    // Claim-shaped augmented keyboard acceptance (numbered/relative/
    // previous). Post-append and effect-tail callers route by the shared
    // version/target evidence instead.
    targeted_keyboard_select: bool,
    // Claim-shaped pinned keyboard eligibility: numbered/relative/previous,
    // or a reply-bound trailing index-0 reuse. Drives the pinned admission
    // advertisement independent of the Dock swipe's OS/count evidence.
    pinned_keyboard_select: bool,
    // Core bound an existing Desktop Space select: a trailing index-0 reuse,
    // or an indicator click with a live native binding, logical target, and
    // no creation desire on separate Spaces. Single-display selects fall
    // back to pinned Mission Control when the pre-27 Dock payload cannot
    // run; creation and post-create selects never do.
    bound_desktop_select: bool,
    // A target-row-only read cannot confirm a posted swipe that did not
    // prove the complete all-display postimage. The core holds it pending.
    unproven_swipe_27: bool,
    // Claim is a detached fullscreen slot select with a reply-bound
    // detached destination: the existing pinned Mission Control owner
    // performs the one native select for it on any display count, with
    // the exact typed source and frozen-member fences.
    detached_fullscreen: bool,
    /// Job issue permit for latest-world supersession (bound from the
    /// job at execution; `None` on legacy/test lanes without one).
    /// Early-out checks read it without marking; exact marks happen at
    /// the acting-thread effect points (poster boundary, main toggle,
    /// MC press) through the same permit state.
    issue_permit: Option<crate::select_actuator::SelectIssuePermit>,
}

/// Production owner backend over live seams.
pub(crate) type LiveOwnerSelectBackend = OwnerSelectBackend<LiveSwipeTopology, LiveSwipePoster>;

impl<T: SwipeTopology, P: SwipePoster> OwnerSelectBackend<T, P> {
    /// Backend over explicitly pinned legs with injected seams (topology,
    /// poster, gate reads, settle latch, cancellation). `budget_secs`
    /// Bounds the pinned MC create leg; settlement carries `settle_deadline`
    /// from the legs. The pinned select leg gets its own opt-in cancelled
    /// budget so unrelated create/remove/cleanup waits are untouched.
    pub(crate) fn pinned_with(args: OwnerBackendArgs<T, P>) -> Self {
        Self {
            legs: args.legs,
            latch: args.latch,
            cancel: Arc::clone(&args.cancel),
            budget: crate::mc_probe::ActionBudget::new(args.budget_secs),
            select_budget: crate::mc_probe::ActionBudget::with_cancel(
                args.budget_secs,
                Arc::clone(&args.cancel),
            ),
            gate_reads: args.gate_reads,
            creator: args.creator,
            exit_gate: args.exit_gate,
            pending_exit: PendingExit::None,
            topo: args.topo,
            poster: args.poster,
            op: args.op,
            t_base: args.t_base,
            fixture_gate: args.fixture_gate,
            membership: None,
            os_major: args.os_major,
            targeted_keyboard_select: false,
            pinned_keyboard_select: false,
            bound_desktop_select: false,
            unproven_swipe_27: false,
            detached_fullscreen: false,
            issue_permit: None,
        }
    }

    /// Pin the gesture payload major (tests only): the scripted seams
    /// exercise the pinned payload independent of the host OS.
    #[cfg(test)]
    pub(crate) fn test_force_os_major(&mut self, major: u32) {
        self.os_major = Some(major);
    }

    /// Pin the claim-shaped pinned keyboard advertisement (tests only): the
    /// production constructor derives it from the claimed action/binding.
    #[cfg(test)]
    pub(crate) fn test_force_pinned_keyboard(&mut self, pinned: bool, bound_desktop_select: bool) {
        self.pinned_keyboard_select = pinned;
        self.bound_desktop_select = bound_desktop_select;
    }

    /// Bind the claim-derived routes: targeted/keyboard advertisement plus
    /// the existing-Desktop fallback shape. A trailing index-0 reuse and an
    /// indicator click bound to a logical target with a live native Space
    /// and no creation desire both qualify; the indicator only when separate
    /// Spaces is proven on the published display.
    pub(crate) fn bind_claim_routes(&mut self, claim: &crate::runtime_types::ClaimedSelect) {
        self.targeted_keyboard_select =
            crate::workspace_input::is_multi_display_keyboard_select(&claim.action);
        self.pinned_keyboard_select =
            crate::workspace_input::is_keyboard_select_shape(&claim.action);
        self.bound_desktop_select = crate::workspace_input::is_bound_trailing_reuse(claim)
            || (self.legs.published_separate == Some(true)
                && bound_indicator_desktop_select(claim));
        self.detached_fullscreen = matches!(
            claim.action,
            crate::runtime_types::InputSemanticAction::IndicatorSelectFullscreenSlot { .. }
        ) && claim.select_detached_surface.is_some();
    }

    /// Attach the bounded read-only membership proof bridge. Production
    /// callers pass the live runtime owner handle; test/legacy lanes pass
    /// `None` and the detached membership route refuses without guessing.
    pub(crate) fn bind_membership(
        &mut self,
        membership: Option<crate::detached_membership::MembershipProbe>,
    ) {
        self.membership = membership;
    }

    /// Bind the job's issue permit (production binds the submitted
    /// job's permit at owner execution; legacy/test lanes bind `None`
    /// and keep the pre-permit behavior byte-identical).
    pub(crate) fn bind_issue_permit(
        &mut self,
        permit: Option<crate::select_actuator::SelectIssuePermit>,
    ) {
        self.issue_permit = permit;
    }

    /// No-mark early-out for a revoked-and-unissued permit: the typed
    /// superseded outcome before any leg runs (zero poster/creator
    /// calls). Already-issued permits continue (issued work finishes).
    fn permit_allows_issue(&self) -> Result<(), DispatchError> {
        match &self.issue_permit {
            None => Ok(()),
            Some(permit) if permit.was_issued() || permit.authorized() => Ok(()),
            Some(_) => Err(DispatchError::superseded(
                "select superseded before first effect; no actuation",
            )),
        }
    }

    /// Test-only readback of the injected poster (lets offline tests prove
    /// zero gesture posts on refused paths without live effects).
    #[cfg(test)]
    pub(crate) fn test_poster(&self) -> &P {
        &self.poster
    }
}

/// Constructor bundle for [`OwnerSelectBackend::pinned_with`] (keeps the
/// seam count inside the argument-count lint).
pub(crate) struct OwnerBackendArgs<T: SwipeTopology, P: SwipePoster> {
    pub legs: PinnedLegs,
    pub os_major: Option<u32>,
    pub latch: Arc<SpaceSelectLatch>,
    pub cancel: Arc<AtomicBool>,
    pub budget_secs: u64,
    pub gate_reads: Box<dyn GateReads>,
    pub creator: Box<dyn McCreateEffect>,
    pub exit_gate: Box<dyn McExitGate>,
    pub topo: T,
    pub poster: P,
    pub op: Option<String>,
    pub t_base: Instant,
    pub fixture_gate: Option<crate::fixture_gate::FixtureSpaceGate>,
}

impl OwnerSelectBackend<LiveSwipeTopology, LiveSwipePoster> {
    /// Production backend: live seams over the pinned legs, with the
    /// development-only fixture-owned Space gate (`None` leaves the normal
    /// product unchanged).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn pinned_with_gate(
        legs: PinnedLegs,
        latch: Arc<SpaceSelectLatch>,
        cancel: Arc<AtomicBool>,
        budget_secs: u64,
        gate_reads: Box<dyn GateReads>,
        op: Option<String>,
        t_base: Instant,
        fixture_gate: Option<crate::fixture_gate::FixtureSpaceGate>,
        claim: &crate::runtime_types::ClaimedSelect,
    ) -> Self {
        let topo = LiveSwipeTopology::pinned(
            legs.display_index,
            legs.pinned_cgid,
            &legs.pinned_uuid,
            &legs.published_displays,
            legs.published_separate,
        );
        let mut backend = Self::pinned_with(OwnerBackendArgs {
            legs,
            os_major: crate::ffi::macos_major(),
            latch,
            cancel,
            budget_secs,
            gate_reads,
            creator: Box::new(LiveMcCreateEffect),
            exit_gate: Box::new(LiveMcExitGate::new()),
            topo,
            poster: LiveSwipePoster,
            op,
            t_base,
            fixture_gate,
        });
        backend.bind_claim_routes(claim);
        backend
    }
}

/// Owner-fresh refusal fence immediately before an effect: both
/// cancellation signals (the job flag and the settle latch) plus the
/// injected session gates, re-read on the owner thread. Production reads
/// the live session; offline tests script the same seam. Any closed gate or
/// cancellation refuses before the caller's native read, Mission Control
/// probe, or dispatch. Cancellation is checked again after the gate read so
/// a signal that arrives during that read is still observed before the
/// effect. Shared by the select entry fences and the final press fence that
/// the pinned MC leg invokes after its asynchronous open.
pub(crate) fn fresh_gate_fence(
    gate_reads: &mut dyn GateReads,
    cancel: &AtomicBool,
    latch: &SpaceSelectLatch,
    what: &str,
) -> Result<(), DispatchError> {
    if cancel.load(Ordering::SeqCst) || latch.cancelled() {
        return Err(DispatchError::refused(format!(
            "{what}: cancelled pre-dispatch; no actuation"
        )));
    }
    let gates = gate_reads.read_gates();
    if !gates.session_unlocked {
        return Err(DispatchError::refused(format!(
            "{what}: session not unlocked pre-dispatch; no actuation"
        )));
    }
    if gates.secure_active {
        return Err(DispatchError::refused(format!(
            "{what}: Secure Input active pre-dispatch; no actuation"
        )));
    }
    if gates.lock_screen {
        return Err(DispatchError::refused(format!(
            "{what}: lock screen pre-dispatch; no actuation"
        )));
    }
    if cancel.load(Ordering::SeqCst) || latch.cancelled() {
        return Err(DispatchError::refused(format!(
            "{what}: cancelled during gate read; no actuation"
        )));
    }
    Ok(())
}

/// The injected owner fence for a pinned MC leg: both cancellation signals
/// plus the session gates, re-read at each effect point. The leg invokes the
/// same fence immediately before its launch toggle (after presence and the
/// action gates) and again immediately before its AX press (after every
/// topology/detached read); a refusal at either point sends nothing.
fn pinned_owner_effect_fence<'a>(
    gate_reads: &'a mut dyn GateReads,
    cancel: &'a AtomicBool,
    latch: &'a SpaceSelectLatch,
) -> impl FnMut() -> Result<(), String> + 'a {
    move || {
        fresh_gate_fence(gate_reads, cancel, latch, "pinned select effect")
            .map_err(|error| error.reason)
    }
}

impl<T: SwipeTopology, P: SwipePoster> OwnerSelectBackend<T, P> {
    /// Owner-fresh refusal fence immediately before an effect (see
    /// [`fresh_gate_fence`]).
    fn fresh_effect_fence(&mut self, what: &str) -> Result<(), DispatchError> {
        fresh_gate_fence(
            &mut *self.gate_reads,
            self.cancel.as_ref(),
            self.latch.as_ref(),
            what,
        )
    }

    fn select_targeted_27(
        &mut self,
        before: &SelectionSnapshot,
        sid: u64,
        composite: Option<&CompositeCandidate>,
    ) -> Result<(), DispatchError> {
        self.permit_allows_issue()?;
        let job = TargetedSwipeJob {
            before,
            target: sid,
            legs: &self.legs,
            op: self.op.as_deref(),
            t_base: self.t_base,
            composite,
        };
        match self
            .poster
            .post_targeted_27(&job, &mut self.topo, &self.latch, &self.cancel)
        {
            Ok(()) => {
                self.unproven_swipe_27 = false;
                Ok(())
            }
            Err(error) => {
                // Accepted means a dispatch posted (or its postimage is
                // unknown): hold the row pending without replaying.
                // Refused is proven zero-post. A composite `Threw` is
                // likewise proven zero-post: in production it comes only
                // from the pre-post composite boundary (deadline or
                // cancellation before the first post), so it must not
                // poison fresh snapshots - the genuine post read stays
                // available to the caller. A non-composite `Threw`
                // keeps the uncertain hold.
                let known_zero_post_composite_threw = composite.is_some()
                    && error.setter == tiler_core::world_report::FrameSetter::Threw;
                if error.setter != tiler_core::world_report::FrameSetter::Refused
                    && !known_zero_post_composite_threw
                {
                    self.unproven_swipe_27 = true;
                }
                Err(error)
            }
        }
    }

    /// Fixture-gated detached dispatch fence, called once immediately before
    /// the exact native select. `Ok(None)` is the normal product path (no
    /// gate or no detached source/target). Every gated Desktop involved must
    /// be an owned SID, and any detached involvement requires the controller
    /// registration with the exact pinned output and the registered surface
    /// on both involved detached sides. The live member proof and the
    /// structured dispatch line run at the call site, after every gate.
    /// Fail closed; never a guess.
    fn dispatch_detached_selection(
        &self,
        before: &SelectionSnapshot,
        destination: SelectPhysical,
    ) -> Result<Option<crate::fixture_gate::FixtureDetachedRegistration>, DispatchError> {
        let Some(gate) = self.fixture_gate.as_ref() else {
            return Ok(None);
        };
        let source_detached = before.detached;
        let target_detached = match destination {
            SelectPhysical::Desktop(_) => None,
            SelectPhysical::Detached(sid) => Some(sid),
        };
        if source_detached.is_none() && target_detached.is_none() {
            return Ok(None);
        }
        for physical in [before.physical(), destination] {
            if let SelectPhysical::Desktop(sid) = physical
                && !gate.allows(sid)
            {
                return Err(DispatchError::refused(format!(
                    "fixture gate: select involving Desktop Space {sid} outside the owned set refused without actuation"
                )));
            }
        }
        let registration = gate
            .detached_registration()
            .map_err(|e| {
                DispatchError::refused(format!(
                    "fixture detached registration unreadable ({e}); no actuation"
                ))
            })?
            .ok_or_else(|| {
                DispatchError::refused(
                    "fixture detached registration absent for a detached select; no actuation"
                        .to_owned(),
                )
            })?;
        let pinned_output = crate::topology::output_key(self.legs.pinned_cgid);
        if registration.output != pinned_output {
            return Err(DispatchError::refused(format!(
                "fixture detached registration output {} is not the pinned output {pinned_output}; no actuation",
                registration.output
            )));
        }
        for surface in [source_detached, target_detached].into_iter().flatten() {
            if surface != registration.surface {
                return Err(DispatchError::refused(format!(
                    "fixture detached registration surface {} is not the involved detached surface {surface}; no actuation",
                    registration.surface
                )));
            }
        }
        Ok(Some(registration))
    }

    /// One structured dispatch line per gated detached attempt, emitted after
    /// every gate and immediately before the native MC call. Semantic kinds
    /// only; no keycodes, flags, titles, or user content.
    fn emit_fixture_detached_dispatch(
        &self,
        before: &SelectionSnapshot,
        destination: SelectPhysical,
        registration: &crate::fixture_gate::FixtureDetachedRegistration,
    ) {
        let kind = |physical: SelectPhysical| match physical {
            SelectPhysical::Desktop(_) => "user",
            SelectPhysical::Detached(_) => "fullscreen",
        };
        eprintln!(
            "tiler-macos fixture detached-select dispatch op={} output={} source={} source_kind={} target={} target_kind={} member={}_{} surface={}",
            self.op.as_deref().unwrap_or("none"),
            registration.output,
            before.physical().sid(),
            kind(before.physical()),
            destination.sid(),
            kind(destination),
            registration.pid,
            registration.member,
            registration.surface,
        );
    }

    /// The existing output-pinned MC AX route, also used as a zero-post
    /// fallback by the proven macOS 27 targeted swipe.
    fn select_pinned_mc(
        &mut self,
        before: &SelectionSnapshot,
        destination: SelectPhysical,
    ) -> Result<(), DispatchError> {
        let registration = self.dispatch_detached_selection(before, destination)?;
        let sid = destination.sid();
        let target_proven = match destination {
            SelectPhysical::Desktop(sid) => before.spaces.contains(&sid),
            SelectPhysical::Detached(_) => before.detached_selector_target_proven(destination),
        };
        let count = self.legs.published_displays.len();
        // Pinned selection acts on one output's independent Space row, so
        // separate Spaces is required at every count, including one. The
        // ordinary single-display Dock swipe keeps its own established
        // behavior; this gate only guards the pinned/detached route.
        if self.legs.published_separate != Some(true) {
            return Err(DispatchError::refused(
                "pinned select refuses: separate-Spaces mode unreadable or disabled; no actuation",
            ));
        }
        if self.cancel.load(Ordering::SeqCst) || self.latch.cancelled() {
            return Err(DispatchError::refused(
                "multi-display indicator select refuses: cancelled before dispatch",
            ));
        }
        let exact_published = self
            .legs
            .published_displays
            .iter()
            .filter(|display| {
                display.cg_id == self.legs.pinned_cgid
                    && display.uuid.as_deref() == Some(self.legs.pinned_uuid.as_str())
            })
            .count();
        if exact_published != 1 {
            return Err(DispatchError::refused(
                "multi-display indicator select refuses: pinned display identity is not uniquely published; no actuation",
            ));
        }
        if before.display != self.legs.pinned_uuid {
            return Err(DispatchError::refused(format!(
                "multi-display indicator select refuses: fresh row names {} not the pinned {}; no actuation",
                before.display, self.legs.pinned_uuid
            )));
        }
        // Owner-fresh gates immediately before the first native read of the
        // pinned MC route. Offline tests script a closed gate here and prove
        // no Mission Control read, open, or press is reachable.
        self.fresh_effect_fence("pinned select")?;
        let pre = crate::mc_lifecycle::live::fresh_snapshot().map_err(|e| {
            DispatchError::refused(format!(
                "multi-display indicator select refuses: pre-dispatch full snapshot unreadable ({e}); no actuation"
            ))
        })?;
        if pre.displays.len() != count
            || self.snapshot().map_err(DispatchError::refused)? != *before
            || !target_proven
        {
            return Err(DispatchError::refused(
                "pinned Mission Control row drifted before dispatch",
            ));
        }
        let mut target = None;
        for (index, display) in pre.displays.iter().enumerate() {
            if display.identifier.as_deref() != Some(self.legs.pinned_uuid.as_str()) {
                continue;
            }
            if target.is_some() {
                return Err(DispatchError::refused(
                    "multi-display indicator select refuses: pinned UUID maps to several rows; no actuation",
                ));
            }
            target = Some(index);
        }
        let target = target.ok_or_else(|| {
            DispatchError::refused(
                "multi-display indicator select refuses: pinned UUID has no fresh row; no actuation",
            )
        })?;
        if target != self.legs.display_index {
            return Err(DispatchError::refused(
                "pinned Mission Control display moved before dispatch",
            ));
        }
        if pre.displays[target].current != Some(before.current) {
            return Err(DispatchError::refused(
                "multi-display indicator select refuses: pinned current moved before dispatch; no actuation",
            ));
        }
        if !pre.displays[target].spaces.contains(&sid) {
            return Err(DispatchError::refused(format!(
                "multi-display indicator select refuses: Space {sid} is not in the pinned display's row; no actuation"
            )));
        }
        // Fresh authorization immediately before the native MC dispatch: a
        // Secure Input, lock-screen, or lock transition during the snapshot
        // reads refuses here instead of pressing into it.
        self.fresh_effect_fence("pinned select dispatch")?;
        let source = before.physical();
        let detached = matches!(source, SelectPhysical::Detached(_))
            || matches!(destination, SelectPhysical::Detached(_));
        if detached && let Some(registration) = registration.as_ref() {
            let exact = crate::space_synthetic_gate::detached_surface_exact(
                registration.surface,
                registration.pid,
                registration.member,
            )
            .map_err(|e| {
                DispatchError::refused(format!(
                    "fixture detached surface unreadable ({e}); no actuation"
                ))
            })?;
            if !exact {
                return Err(DispatchError::refused(format!(
                    "fixture detached surface {} member {}_{} is not exact; no actuation",
                    registration.surface, registration.pid, registration.member
                )));
            }
            self.emit_fixture_detached_dispatch(before, destination, registration);
        }
        self.permit_allows_issue()?;
        // One owner fence shared by both pinned routes, lent to the leg for
        // the pre-toggle and pre-press effect points.
        let effect_fence = pinned_owner_effect_fence(
            &mut *self.gate_reads,
            self.cancel.as_ref(),
            self.latch.as_ref(),
        );
        let outcome = if detached {
            crate::mc_lifecycle::live::mc_goto_sid_pinned_detached(
                target,
                self.legs.pinned_cgid,
                &self.legs.pinned_uuid,
                &pre,
                source,
                destination,
                registration.as_ref().map(|registration| {
                    (registration.surface, registration.pid, registration.member)
                }),
                &mut self.select_budget,
                effect_fence,
            )
        } else {
            crate::mc_lifecycle::live::mc_goto_sid_pinned(
                sid,
                target,
                self.legs.pinned_cgid,
                &self.legs.pinned_uuid,
                &pre,
                &mut self.select_budget,
                false,
                effect_fence,
            )
        }
        .map_err(DispatchError::from_mc)?;
        let _ = outcome.after;
        let post = crate::mc_lifecycle::live::await_snapshot_cancellable(
            &|snapshot| {
                let mut found = None;
                for (index, display) in snapshot.displays.iter().enumerate() {
                    if display.identifier.as_deref() != Some(self.legs.pinned_uuid.as_str()) {
                        continue;
                    }
                    if found.is_some() {
                        return false;
                    }
                    found = Some(index);
                }
                found.is_some_and(|index| snapshot.displays[index].current == Some(sid))
            },
            &self.cancel,
        )
        .map_err(|e| {
            DispatchError::threw(format!(
                "multi-display indicator select dispatched but the arrival snapshot was unreadable ({e}); refusing unproven arrival"
            ))
        })?;
        let arrived =
            crate::select_owner::multi_select_arrived(&pre, &post, sid, &self.legs.pinned_uuid);
        if arrived.is_ok() {
            crate::mc_presentation_trace::emit_arrival("mc-pinned", sid, "arrived");
        }
        arrived.map_err(DispatchError::threw)
    }
}

/// Common owner-side zero-post fallback for a proven macOS 27 targeted
/// refusal: run the exact pinned MC AX select through a one-shot owner
/// backend over the caller's live seams. Used by the managed-send
/// select-back after the forward touch; the claim path calls
/// [`OwnerSelectBackend::select_pinned_mc`] on its own backend.
pub(crate) fn pinned_mc_select_fallback(
    legs: PinnedLegs,
    latch: SpaceSelectLatch,
    fixture_gate: Option<crate::fixture_gate::FixtureSpaceGate>,
    before: &SelectionSnapshot,
    sid: u64,
    cancel: Arc<AtomicBool>,
) -> Result<(), DispatchError> {
    // The select owner's pinned MC leg budget.
    const PINNED_MC_SELECT_BUDGET_SECS: u64 = 30;
    let topo = LiveSwipeTopology::pinned(
        legs.display_index,
        legs.pinned_cgid,
        &legs.pinned_uuid,
        &legs.published_displays,
        legs.published_separate,
    );
    let mut backend = OwnerSelectBackend::pinned_with(OwnerBackendArgs {
        legs,
        // This one-shot backend goes straight to pinned MC, never to a
        // version-coupled gesture route.
        os_major: None,
        latch: Arc::new(latch),
        cancel,
        budget_secs: PINNED_MC_SELECT_BUDGET_SECS,
        gate_reads: Box::new(LiveGateReads),
        creator: Box::new(LiveMcCreateEffect),
        exit_gate: Box::new(LiveMcExitGate::new()),
        topo,
        poster: LiveSwipePoster,
        op: None,
        t_base: Instant::now(),
        fixture_gate,
    });
    backend.select_pinned_mc(before, SelectPhysical::Desktop(sid))
}

impl<T: SwipeTopology, P: SwipePoster> SelectionBackend for OwnerSelectBackend<T, P> {
    fn requires_incorporated_source(&self) -> bool {
        self.issue_permit.is_some()
    }

    fn snapshot(&mut self) -> Result<SelectionSnapshot, String> {
        if self.unproven_swipe_27 {
            return Err("posted Dock swipe lacks exact all-display confirmation".to_owned());
        }
        let row = self.topo.fresh_full_row()?;
        Ok(SelectionSnapshot {
            display: row.display_id,
            spaces: row.user_spaces,
            current: row.current,
            detached: row.detached,
        })
    }

    fn display_count(&mut self) -> Result<usize, String> {
        self.topo.display_count()
    }

    fn multi_display_output_select(&mut self) -> bool {
        self.legs.published_displays.len() > 1 && self.legs.pinned_cgid != 0
    }

    fn multi_display_keyboard_select(&mut self) -> bool {
        // Pinned admission is claim-shaped and separate-Spaces-scoped on
        // every display count. It does not depend on the targeted Dock
        // swipe's live route, macOS major, or one/two-display evidence: the
        // pinned Mission Control target join and arrival proof below are
        // exact for any count (never positional).
        self.pinned_keyboard_select
            && self.legs.pinned_cgid != 0
            && crate::select_owner::pinned_keyboard_route_allowed(
                self.legs.published_displays.len(),
                self.legs.published_separate,
            )
    }

    fn detached_fullscreen_select(&mut self) -> bool {
        self.detached_fullscreen
            && self.legs.pinned_cgid != 0
            && crate::select_owner::pinned_keyboard_route_allowed(
                self.legs.published_displays.len(),
                self.legs.published_separate,
            )
    }

    fn revision(&mut self) -> Option<u64> {
        self.topo.revision()
    }

    fn check_output(&mut self, output: &str) -> Result<(), String> {
        if self.legs.pinned_cgid == 0 {
            return Err(
                "product select refuses: pinned display has no CG display ID; output unprovable"
                    .to_owned(),
            );
        }
        let pinned = crate::topology::output_key(self.legs.pinned_cgid);
        if pinned != output {
            return Err(format!(
                "product select refuses: reply target output {output} is not the pinned display {pinned}; no actuation"
            ));
        }
        if self.legs.published_displays.len() > 1 {
            let exact = self
                .legs
                .published_displays
                .iter()
                .filter(|display| {
                    display.cg_id == self.legs.pinned_cgid
                        && display.uuid.as_deref() == Some(self.legs.pinned_uuid.as_str())
                })
                .count();
            if exact != 1 {
                return Err(format!(
                    "product select refuses: pinned display identity is not uniquely published for {output}; no actuation"
                ));
            }
        }
        Ok(())
    }

    fn empty(&mut self, sid: u64) -> Result<bool, String> {
        // Only main-thread cleanup probes emptiness: enumerating window
        // members reads AppKit bundle identities. For this backend an
        // emptiness query is unproved, never empty.
        Err(format!(
            "trailing emptiness unknown for Space {sid}: the select owner never probes emptiness off main; main-thread cleanup owns the proof"
        ))
    }

    fn detached_membership(
        &mut self,
        member: &str,
        generation: u64,
        surface: u64,
    ) -> Result<bool, String> {
        let probe = self.membership.as_ref().ok_or_else(|| {
            "detached membership read unavailable: no per-app AX owner bridge".to_owned()
        })?;
        probe.read_membership(member, generation, surface)
    }

    fn select_detached_view(
        &mut self,
        before: &SelectionSnapshot,
        target: SelectPhysical,
    ) -> Result<(), DispatchError> {
        if before.detached.is_none()
            && let SelectPhysical::Desktop(sid) = target
            && self
                .fixture_gate
                .as_ref()
                .is_some_and(|gate| !gate.allows(sid))
        {
            return Err(DispatchError::refused(format!(
                "fixture gate: select of Space {sid} outside the owned set refused without actuation"
            )));
        }
        self.select_pinned_mc(before, target)
    }

    fn create(&mut self, before: &SelectionSnapshot) -> Result<(), DispatchError> {
        // Native unbound-spare creation stays a single-display capability:
        // the grouped multi-display route disables spare rows and never
        // broadens creation policy. The single-display MX6 path below is
        // unchanged.
        if self.legs.published_displays.len() > 1 {
            return Err(DispatchError::refused(
                "multi-display indicator select refuses native spare creation; single-display creation is unchanged",
            ));
        }
        // Fixture gate: the controller owns creation while gated; the
        // product never appends. Typed pre-dispatch refusal (nothing
        // attempted, exit watch never armed).
        if self.fixture_gate.is_some() {
            return Err(DispatchError::refused(
                "fixture gate: product create disabled (controller owns creation); refusing without actuation",
            ));
        }
        // Owner-fresh gates and cancellation fence the create leg itself:
        // a lock, capture, or loginwindow that closed after submission
        // refuses here instead of opening Mission Control into it.
        if self.cancel.load(Ordering::SeqCst) {
            return Err(DispatchError::refused(
                "trailing create refused: cancelled before dispatch",
            ));
        }
        let gates = self.gate_reads.read_gates();
        if !gates.session_unlocked {
            return Err(DispatchError::refused(
                "trailing create refused: session not unlocked pre-dispatch",
            ));
        }
        if gates.secure_active {
            return Err(DispatchError::refused(
                "trailing create refused: Secure Input active pre-dispatch",
            ));
        }
        if gates.lock_screen {
            return Err(DispatchError::refused(
                "trailing create refused: lock screen pre-dispatch",
            ));
        }
        if self
            .snapshot()
            .map_err(|e| DispatchError::refused(format!("pre-create row unreadable ({e})")))?
            != *before
        {
            return Err(DispatchError::refused("pre-create topology drift"));
        }
        // Route decision before any arm: on macOS >=27 the create leg runs
        // hooked and classifies the exact control's actual owner at the
        // press; everywhere else the legacy unhooked path runs unchanged
        // (pre-27 behavior byte-identical). Identity acquisition is
        // libproc-only (exact system executable + kernel start time) - no
        // running-application table read, no AppKit display snapshot.
        let hooked = self
            .os_major
            .is_some_and(|major| major >= crate::composite_readback::COMPOSITE_MIN_MACOS_MAJOR);
        let expected_wm = if hooked {
            self.creator.composite_identity()
        } else {
            None
        };
        // Arm the Dock exit watch BEFORE the create leg opens Mission
        // Control: an exit delivered mid-leg (even before the leg's close
        // returns) is retained in the latch generation, never lost. On the
        // legacy path an arm failure refuses pre-effect - nothing appended,
        // nothing to adopt. On the hooked >=27 path the arm error is
        // retained, not fatal: a WindowManager-owned press proves exit by
        // the composite readback instead, while a Dock-owned press refuses
        // in the leg unless this arm succeeded - so no Dock-owned append
        // lands without its armed watch either way.
        self.permit_allows_issue()?;
        let dock_armed = match self.exit_gate.arm() {
            Ok(()) => {
                // The job's settle-latch cancellation (lane cancel,
                // shutdown, stop) must poke an armed exit wait immediately:
                // share the watch's wake through that latch before the
                // select can park.
                self.exit_gate.attach_cancel_wake(&self.latch);
                true
            }
            Err(e) if !hooked => {
                return Err(DispatchError::refused(format!(
                    "trailing create refused: {e}"
                )));
            }
            Err(_) => false,
        };
        let append = self.creator.create_append(
            self.legs.display_index,
            self.legs.pinned_cgid,
            &self.legs.pinned_uuid,
            CreateRoute {
                hooked,
                expected_wm,
                dock_armed,
            },
            &mut self.budget,
        );
        match append {
            Err(e) => {
                // Armed but never awaited (no select follows a failed
                // create): tear the watch down promptly; the backend `Drop`
                // is only the backstop.
                self.pending_exit = PendingExit::None;
                self.exit_gate.disarm();
                Err(e)
            }
            Ok(outcome) => {
                // The legacy path always rides the armed Dock watch. The
                // hooked path routes by the actual owner classified at the
                // press. An unclassified hooked outcome proves neither
                // route, even when the Dock observer was armed.
                self.pending_exit = if !hooked {
                    PendingExit::Dock
                } else {
                    match outcome.owner {
                        Some(crate::mc_lifecycle::PinnedActualOwner::WindowManager {
                            identity,
                            original,
                        }) => PendingExit::Composite { identity, original },
                        Some(crate::mc_lifecycle::PinnedActualOwner::Dock) => PendingExit::Dock,
                        None => PendingExit::Unproven,
                    }
                };
                Ok(())
            }
        }
    }

    fn select(&mut self, before: &SelectionSnapshot, sid: u64) -> Result<(), DispatchError> {
        // Fixture gate on the ACTUAL reply-resolved SID at native
        // execution (never a logical remap): only controller-owned SIDs
        // actuate. Checked before the exit wait and any gesture post, so
        // a denied SID produces zero delegate actuator calls.
        if let Some(gate) = self.fixture_gate.as_ref()
            && !gate.allows(sid)
        {
            return Err(DispatchError::refused(format!(
                "fixture gate: select of Space {sid} outside the owned set refused without actuation"
            )));
        }
        // Post-create gate: the trailing append left Mission Control
        // open, and the gesture is a no-op while the exit is unproven.
        // Wait for the actual exit before any post; failure keeps the
        // already-captured append proof (ownership stays adoptable)
        // while dispatching nothing. Normal existing selects never armed
        // the watch and pay no wait here. Exactly one proof owns the
        // wait, by the pending state: the armed Dock watch, or - for a
        // WindowManager-owned press - the composite candidate built
        // here from the caller-proven target SID, proven by
        // [`await_composite_boundary`] at the final zero-post boundary
        // inside the augmented poster. The unused armed watch is torn
        // down on the composite route; no second proof is awaited.
        let pending = std::mem::replace(&mut self.pending_exit, PendingExit::None);
        let post_append = !matches!(pending, PendingExit::None);
        let mut composite_candidate: Option<CompositeCandidate> = None;
        if post_append {
            match pending {
                PendingExit::Composite { identity, original } => {
                    self.exit_gate.disarm();
                    composite_candidate = Some(CompositeCandidate {
                        provenance: AppendProvenance {
                            surface: McSurface::WindowManager,
                            identity,
                        },
                        display: self.legs.display_index,
                        source_sid: before.current,
                        appended_sid: sid,
                        original,
                        first_sample_ms: 0,
                    });
                }
                PendingExit::Dock => {
                    self.exit_gate.await_exit(&self.cancel)?;
                }
                PendingExit::Unproven => {
                    // The create may have armed the Dock watch (its
                    // error is only retained on the hooked path), and
                    // no await will ever consume it on this route:
                    // tear it down now instead of leaking the armed
                    // observer until a later arm or backend drop.
                    self.exit_gate.disarm();
                    return Err(DispatchError::threw(
                        "trailing post-create select unproven: Mission Control exit unproven (no WindowManager composite binding and no armed Dock exit watch); created Space retained with proof; no gesture dispatched",
                    ));
                }
                PendingExit::None => {}
            }
        }
        // Augmented macOS 27 exact-SID Dock swipe. Claim-shaped keyboard
        // selects keep their existing live-route gate; a post-append select
        // rides the same selector on the shared version/target evidence (the
        // classic payload refuses 27 after the append). A refused, zero-post
        // keyboard attempt may fall back to pinned Mission Control; an
        // accepted/thrown attempt and any post-append attempt never replay or
        // fall back.
        if targeted_desktop_route_allowed(self.os_major, self.legs.published_displays.len())
            && (post_append || (self.targeted_keyboard_select && self.poster.live_targeted_route()))
        {
            // Both cancellation signals and owner-fresh gates fence the
            // targeted poster: a cancelled or gate-closed request dispatches
            // nothing, and Secure Input cannot ride the augmented swipe.
            if composite_candidate.is_none() {
                self.fresh_effect_fence("targeted select")?;
            }
            match self.select_targeted_27(before, sid, composite_candidate.as_ref()) {
                Err(err) if err.superseded => return Err(err),
                Err(err)
                    if composite_candidate.is_some()
                        && err.setter == tiler_core::world_report::FrameSetter::Refused =>
                {
                    eprintln!(
                        "tiler-macos select route=composite-readback phase=refused target={sid} reason={}",
                        err.reason
                    );
                    return Err(DispatchError::threw(format!(
                        "trailing post-create select unproven: {}; created Space retained with proof; no gesture dispatched",
                        err.reason
                    )));
                }
                Err(err)
                    if composite_candidate.is_some()
                        && err.setter == tiler_core::world_report::FrameSetter::Threw =>
                {
                    eprintln!(
                        "tiler-macos select route=composite-readback phase=refused target={sid} reason={}",
                        err.reason
                    );
                    return Err(err);
                }
                Err(err)
                    if !post_append
                        && self.targeted_keyboard_select
                        && err.setter == tiler_core::world_report::FrameSetter::Refused =>
                {
                    // Re-read both signals fresh before probing Mission
                    // Control: a cancel that arrived after the refusal must
                    // not open, inspect, or switch through MC.
                    self.fresh_effect_fence("Mission Control fallback probe")?;
                    if !matches!(crate::mc_lifecycle::live::mc_closed_verified(), Ok(true)) {
                        return Err(err);
                    }
                    // And again immediately before handing the select to the
                    // pinned MC owner, whose own entry fence re-reads gates.
                    self.fresh_effect_fence("Mission Control fallback")?;
                    eprintln!("tiler-macos select route=mc-pinned reason={}", err.reason);
                    return self.select_pinned_mc(before, SelectPhysical::Desktop(sid));
                }
                result => return result,
            }
        }
        if composite_candidate.is_some() {
            return Err(DispatchError::threw(
                "trailing post-create select unproven: targeted swipe is not qualified on this release; created Space retained with proof; no gesture dispatched",
            ));
        }
        if self.legs.published_displays.len() > 1 {
            return self.select_pinned_mc(before, SelectPhysical::Desktop(sid));
        }
        // Bound existing Desktop select on one display: the classic yabai
        // payload is the only single-display Dock swipe, and it cannot run on
        // macOS 27+ or an unreadable major. Pinned Mission Control carries
        // the exact bound Space instead of refusing. A trailing reuse and a
        // separate-Spaces indicator click qualify; creation and post-create
        // selects never set this flag, so their established route is
        // unchanged.
        if pinned_desktop_fallback(self.bound_desktop_select, self.os_major) {
            return self.select_pinned_mc(before, SelectPhysical::Desktop(sid));
        }
        // Owner-fresh gates (never the stale submit-time snapshot), the
        // per-job settle latch, and the shared cancellation flag travel
        // to the executor; the `before` row fences selector-entry drift.
        let gates = self.gate_reads.read_gates();
        let req = SwipeRequest {
            target: sid,
            os_major: self.os_major,
            before: Some(before),
            op: self.op.as_deref(),
            t_base: self.t_base,
            deadline: self.legs.settle_deadline,
        };
        self.permit_allows_issue()?;
        let seams = SwipeSeams {
            topo: &mut self.topo,
            poster: &mut self.poster,
            latch: &self.latch,
            cancel: &self.cancel,
            gates: &gates,
        };
        execute_dock_swipe_select(req, seams).map(|_| ())
    }
}
