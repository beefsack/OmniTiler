#![forbid(unsafe_code)]

//! Serialized Dock-swipe selection owner (single-flight, off-main).
//!
//! One dedicated owner thread holds the run-lifetime [`SelectionState`]
//! (trailing creation proofs only - core owns previous history,
//! targeting, and reuse-vs-create) and executes one [`SelectJob`]
//! at a time through [`execute_select_job`]. The main thread submits
//! nonblocking via [`SelectController`] and polls completions nonblocking;
//! it never waits and never touches history, so no concurrent send/select
//! effect can race it. Cross-lane exclusion with the managed-send owner is
//! explicit at the submit site (see the tile controller): at most one lane
//! is ever inflight.
//!
//! Cancellation retains the lane until a terminal completion: a cancelled
//! pending job stays queued for the owner to terminal-complete (never
//! actuated), and a cancelled inflight job is pulsed through its settle
//! latch for a prompt terminal completion. The lane frees only on poll.
//!
//! Shutdown never blocks the main thread and never detaches: the main
//! thread stops admitting new selects, cancels the inflight job, and keeps
//! pumping its runloop while polling nonblocking until the terminal
//! completion stages (adopting its trailing proof exactly like the live
//! poll). Only then does it stop the owner, reap it once finished, and run
//! the preexisting main-thread trailing cleanup - Mission Control removal
//! keeps its main-thread semantics (never an off-main remover). A drain
//! that outlasts its bound reports unclean with the retained ownership,
//! never clean.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

use crate::dock_swipe_select::{
    GateReads, LiveGateReads, LiveOwnerSelectBackend, PinnedLegs, SELECT_ARRIVAL_DEADLINE_MS,
};
use crate::ffi::{SpaceSelectLatch, SpaceSelectWake};
use crate::runtime_types::ClaimedSelect;
use crate::workspace_select::{SelectFailure, SelectSuccess, SelectionState, TrailingAppendProof};

/// One selection job for the owner: the claimed action plus the pinned
/// plain-data display legs (never an AppKit read on the owner), the
/// capability flag, the per-job settle latch (created at submit from the
/// guard wake - retained for inflight cancellation), and submit-time
/// bookkeeping for chained timing logs.
#[derive(Debug, Clone)]
pub struct SelectJob {
    pub claim: ClaimedSelect,
    pub display_index: usize,
    pub pinned_cgid: u32,
    pub pinned_uuid: String,
    pub published_displays: Vec<crate::topology::DisplayGeometry>,
    pub published_separate: Option<bool>,
    pub trailing_enabled: bool,
    /// Development-only fixture-owned Space gate (`None` leaves the normal
    /// product unchanged). Carried from the controller submit into the
    /// owner backend, enforced on the reply-resolved SID at execution.
    pub fixture_gate: Option<crate::fixture_gate::FixtureSpaceGate>,
    /// Bounded read-only membership proof bridge to the per-app AX owner
    /// (`None` on lanes that have no runtime owner: the detached route then
    /// refuses instead of guessing). Carried across the serialized owner.
    pub(crate) membership: Option<crate::detached_membership::MembershipProbe>,
    /// Per-job settle latch. Once a trailing create arms the Dock MC-exit
    /// gate, that gate also attaches its native runloop wake here, so the
    /// existing cancellation path below (`latch.cancel()`) pokes the exit
    /// wait immediately as well as the settlement condvar.
    pub latch: Arc<SpaceSelectLatch>,
    pub wake: SpaceSelectWake,
    pub cancel: Arc<AtomicBool>,
    pub submitted_at: Instant,
    /// Latest-world issue permit attached by the controller at submit
    /// (`None` on legacy/sync lanes): checked only at the actual first
    /// irreversible effect on the owner/acting thread, never here.
    pub issue_permit: Option<crate::select_actuator::SelectIssuePermit>,
}

/// One owner completion: the job identity plus the typed drain outcome
/// (setter plus genuine reads on every path) plus the single-take
/// trailing proof (present on BOTH outcomes when the job appended - the
/// main side adopts it exactly once) plus the submit instant for
/// completion-observed timing.
#[derive(Debug, Clone)]
pub struct SelectCompletion {
    pub operation_id: Option<String>,
    /// Exact core-owned output the claim plan bound (`None` when no plan
    /// bound). The reporting side stages the raw attempt against this exact
    /// output; it never guesses one after the fact.
    pub target_output: Option<tiler_core::directional::OutputId>,
    /// Exact logical target workspace the claim plan bound (`None` when
    /// the claim carried no logical workspace, e.g. a fullscreen slot).
    /// Carried so the genuine receipt identity (op, output, workspace)
    /// stays exact even after the core View is replaced.
    pub target_workspace: Option<String>,
    pub result: Result<SelectSuccess, SelectFailure>,
    pub proof: Option<TrailingAppendProof>,
    pub base: Instant,
    /// Distinct local supersession outcome: the job's issue permit was
    /// revoked before its first irreversible effect, so no native call
    /// ran and no creation authority was spent. Mirrors
    /// `SelectFailure::superseded` at production time; the reporting
    /// side suppresses receipt staging and focus when true (never a
    /// native `Refused` receipt).
    pub superseded: bool,
    /// The job's issue permit itself (`None` on legacy lanes): terminal
    /// handling reads `was_issued`/`authorized`/`issue_stamp_us` from
    /// it without a second lookup.
    pub issue_permit: Option<crate::select_actuator::SelectIssuePermit>,
    /// Whether the native workspace selector actually actuated during
    /// this job (a gesture post returned events or the pinned-MC AX
    /// press was invoked). Distinct from `issue_permit.was_issued()`:
    /// a trailing creation press or a Mission Control toggle spends the
    /// permit with no selector actuation, so a creation-only or
    /// pre-dispatch `Refused` completion can carry `was_issued == true`
    /// with `view_called == false` and must stage no view receipt.
    pub view_called: bool,
    /// Whether the claim's detached-append capability was enabled at
    /// claim time (from `claim.select_detached_enabled`): the tile
    /// gates the detached ViewAttempt refs/post_member staging on
    /// this same pre-existing capability, exactly as
    /// `world_runtime::stage_view_attempt` does.
    #[cfg(target_os = "macos")]
    pub(crate) detached_view: bool,
}

/// Main-thread-published legs for one Dock-swipe select submit: the
/// plain-data display identity (never an AppKit read here), the capability
/// flag, and the guard's shared active-Space wake (the submit subscribes
/// the per-job latch from it). Bundled so the submit stays within the
/// argument-count lint.
pub struct SelectSubmit<'a> {
    pub display_index: usize,
    pub pinned_cgid: u32,
    pub pinned_uuid: &'a str,
    pub published_displays: &'a [crate::topology::DisplayGeometry],
    pub published_separate: Option<bool>,
    pub trailing_enabled: bool,
    /// Bounded read-only membership proof bridge to the per-app AX owner
    /// (`None` on lanes without a runtime owner).
    pub(crate) membership: Option<crate::detached_membership::MembershipProbe>,
    pub wake: &'a SpaceSelectWake,
    /// Submitted action and route for a pinned fullscreen slot (no core op).
    pub(crate) fullscreen_labels: Option<(&'static str, &'static str)>,
}

/// Core's exact-current detached marker binds only the output, typed
/// baseline and frozen member. It carries no View target or creation.
/// The drain still has to re-read current and membership before refusing.
#[cfg(any(target_os = "macos", test))]
fn redundant_detached_marker(claim: &ClaimedSelect) -> bool {
    claim.select_detached_enabled
        && claim.select_creation_operation.is_none()
        && claim.select_target_workspace.is_none()
        && claim.select_native_binding.is_none()
        && claim.select_detached_member.is_some()
        && matches!(
            claim.select_baseline,
            Some(crate::runtime_types::SelectPhysical::Detached(surface))
                if surface != 0 && Some(surface) == claim.select_detached_surface
        )
}

/// Resolve the exact published display a grouped indicator click names.
/// This is the production submit seam for the multi-display route: the
/// claim's action output/workspace must equal the reply-bound target (or
/// the claim must be the exact redundant marker for the clicked output),
/// separate-Spaces mode must be proven on, and the clicked output must join
/// exactly one published `(CG display id, managed UUID)` and one fresh SLS
/// row. Returns the fresh row index plus the pinned pair; any ambiguity or
/// mismatch refuses before a job is submitted. Callers use this only when
/// the live publication has several displays (the single-display route is
/// unchanged).
#[cfg(any(target_os = "macos", test))]
pub(crate) fn multi_indicator_submit_display(
    claim: &ClaimedSelect,
    published: &crate::runtime_shared::PublishedDisplayInputs,
    rows: &[crate::ffi::SlsDisplayRow],
) -> Result<(usize, u32, String), String> {
    let crate::runtime_types::InputSemanticAction::IndicatorSelectWorkspace { output, workspace } =
        &claim.action
    else {
        return Err(
            "multi-display indicator route refuses a non-indicator action; no actuation".to_owned(),
        );
    };
    if claim.select_target_output.as_deref() != Some(output.as_str())
        || (claim.select_target_workspace.as_deref() != Some(workspace.as_str())
            && !redundant_detached_marker(claim))
    {
        return Err(format!(
            "multi-display indicator route refuses: claim target does not name the clicked {output}/{workspace}; no actuation"
        ));
    }
    if published.displays.len() < 2 {
        return Err(
            "multi-display indicator route refuses a single-display publication; no actuation"
                .to_owned(),
        );
    }
    if published.separate != Some(true) {
        return Err(
            "multi-display indicator route refuses: separate-Spaces mode unreadable or disabled; no actuation"
                .to_owned(),
        );
    }
    crate::topology::display_index_for_output(&published.displays, rows, output)
}

/// Resolve the exact published display one detached fullscreen slot claim
/// targets. The claim's reply-bound detached facts (enabled capability,
/// frozen surface and member, target output) must name exactly the
/// clicked output/surface, the bound surface SID must equal both the
/// action's parsed surface and the rendered SID, the destination must
/// still appear exactly once in that output's fresh native Space row,
/// and separate-Spaces mode must be proven on (pinned Mission Control
/// acts on one output's independent Space row). Returns the fresh row
/// index plus the pinned `(CG display id, managed UUID)` pair; any
/// mismatch or ambiguity refuses before a job is submitted. The route
/// derives from the action variant plus the bound facts, never from a
/// claim-carried authorization object.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn detached_fullscreen_submit_display(
    claim: &ClaimedSelect,
    published: &crate::runtime_shared::PublishedDisplayInputs,
    rows: &[crate::ffi::SlsDisplayRow],
) -> Result<(usize, u32, String), String> {
    let crate::runtime_types::InputSemanticAction::IndicatorSelectFullscreenSlot {
        output,
        surface,
        ..
    } = &claim.action
    else {
        return Err(
            "detached fullscreen slot route refuses a non-fullscreen action; no actuation"
                .to_owned(),
        );
    };
    if !claim.select_detached_enabled
        || claim.select_detached_member.is_none()
        || claim.select_creation_operation.is_some()
    {
        return Err(
            "detached fullscreen slot route refuses: claim carries no reply-bound detached destination; no actuation"
                .to_owned(),
        );
    }
    if claim.select_target_output.as_deref() != Some(output.as_str()) {
        return Err(format!(
            "detached fullscreen slot route refuses: claim identity does not exactly name the reply-bound destination on {output}; no actuation"
        ));
    }
    let parsed_sid = tiler_core::ids::DetachedSurfaceId::parse(surface).and_then(|surface_id| {
        crate::runtime_types::detached_sid(&tiler_core::world_report::DetachedRef {
            output: tiler_core::directional::OutputId(output.clone()),
            surface: surface_id,
        })
    });
    let Some(target_sid) = claim
        .select_detached_surface
        .filter(|sid| *sid != 0)
        .filter(|sid| Some(*sid) == parsed_sid)
    else {
        return Err(
            "detached fullscreen slot route refuses: reply-bound destination names no usable native fullscreen SID for the clicked surface; no actuation"
                .to_owned(),
        );
    };
    if claim.expected_sid != Some(target_sid) {
        return Err(format!(
            "detached fullscreen slot route refuses: rendered SID does not equal the reply-bound destination SID on {output}; no actuation"
        ));
    }
    if published.separate != Some(true) {
        return Err(
            "detached fullscreen slot route refuses: separate-Spaces mode unreadable or disabled; no actuation"
                .to_owned(),
        );
    }
    let (index, cgid, uuid) =
        crate::topology::display_index_for_output(&published.displays, rows, output)?;
    let row = rows.get(index).ok_or_else(|| {
        format!("detached fullscreen slot route refuses: output {output} native row missing; no actuation")
    })?;
    if row.spaces.iter().filter(|sid| **sid == target_sid).count() != 1 {
        return Err(format!(
            "detached fullscreen slot route refuses: reply-bound destination is not exactly one live Space on {output}; no actuation"
        ));
    }
    Ok((index, cgid, uuid))
}

/// Pure route gate for pinned existing-Space keyboard selection on any
/// published display count: a bound trailing Desktop reuse, numbered,
/// relative, and previous selects, detached Away/Return, and the redundant
/// detached marker share it. Separate-Spaces mode must be proven on, even
/// for one display, because pinned Mission Control acts on one output's
/// independent Space row. Display count and macOS major are deliberately
/// absent: pinned Mission Control proves the exact output and arrival on
/// every count, while only the Dock swipe keeps its evidence-scoped limits
/// (see [`crate::dock_swipe_select`]).
#[must_use]
pub(crate) fn pinned_keyboard_route_allowed(display_count: usize, separate: Option<bool>) -> bool {
    display_count >= 1 && separate == Some(true)
}

/// Resolve the exact published display one pinned keyboard select targets:
/// numbered `1..9`, relative, previous, a reply-bound trailing `index 0`
/// reuse, detached Away/Return, or the exact redundant detached marker. The
/// publication may carry one, two, or more separate displays; the action's
/// pure keyboard shape is [`crate::workspace_input::is_keyboard_select_shape`]
/// and a creation desire never qualifies. The claim's reply-bound target
/// output must join exactly one published `(CG display id, managed UUID)`
/// and one fresh SLS row. Returns the fresh row index plus the pinned pair;
/// any mismatch or ambiguity refuses before a job is submitted (never a
/// positional guess, never cross-output).
#[cfg(any(target_os = "macos", test))]
pub(crate) fn multi_keyboard_submit_display(
    claim: &ClaimedSelect,
    published: &crate::runtime_shared::PublishedDisplayInputs,
    rows: &[crate::ffi::SlsDisplayRow],
) -> Result<(usize, u32, String), String> {
    if !crate::workspace_input::is_keyboard_select_shape(&claim.action) {
        return Err(
            "pinned keyboard route refuses a non-keyboard-select action; no actuation".to_owned(),
        );
    }
    if claim.select_creation_operation.is_some() {
        return Err(
            "pinned keyboard route refuses a creation desire: Space creation stays single-display; no actuation"
                .to_owned(),
        );
    }
    let Some(output) = claim.select_target_output.as_deref() else {
        return Err(
            "pinned keyboard route refuses: claim has no reply target output; no actuation"
                .to_owned(),
        );
    };
    // Select-0 is admissible only with a binding to an existing Desktop,
    // not as a binding-free exact-current marker.
    if matches!(
        claim.action,
        crate::runtime_types::InputSemanticAction::WorkspaceSelect { index: 0 }
    ) || !redundant_detached_marker(claim)
    {
        if claim.select_target_workspace.is_none() {
            return Err(
                "pinned keyboard route refuses: claim has no reply target workspace; no actuation"
                    .to_owned(),
            );
        }
        if claim.select_native_binding.is_none() {
            return Err(
                "pinned keyboard route refuses: claim has no existing Space binding; Space creation stays single-display"
                    .to_owned(),
            );
        }
    }
    if !pinned_keyboard_route_allowed(published.displays.len(), published.separate) {
        return Err(format!(
            "pinned keyboard route refuses: separate-Spaces mode unreadable or disabled (found {} displays, separate={:?}); no actuation",
            published.displays.len(),
            published.separate
        ));
    }
    crate::topology::display_index_for_output(&published.displays, rows, output)
}

/// Verify a direct per-display Mission Control select against full native
/// snapshots: the target Space must live in the pinned display's group and
/// be current there after dispatch, every other display's Space membership
/// and current Space must be exactly unchanged, and no display identity may
/// be duplicated or dropped. `Err` means unproven, never a retry.
pub(crate) fn multi_select_arrived(
    pre: &crate::mc_probe::TopologySnapshot,
    post: &crate::mc_probe::TopologySnapshot,
    sid: u64,
    pinned_uuid: &str,
) -> Result<(), String> {
    let target = single_display_by_uuid(pre, pinned_uuid)?;
    let target_mentions = pre.displays[target]
        .spaces
        .iter()
        .filter(|space| **space == sid)
        .count();
    if target_mentions != 1 {
        return Err(format!(
            "Space {sid} is not uniquely in pinned display {pinned_uuid}'s group; refusing unproven target"
        ));
    }
    let post_target = single_display_by_uuid(post, pinned_uuid)?;
    if post.displays.len() != pre.displays.len() {
        return Err(format!(
            "display count changed during select (was {}, now {}); refusing unproven arrival",
            pre.displays.len(),
            post.displays.len()
        ));
    }
    if post.displays[post_target].current != Some(sid) {
        return Err(format!(
            "Space {sid} is not current on pinned display {pinned_uuid} after select; refusing unproven arrival"
        ));
    }
    if post.displays[post_target].spaces != pre.displays[target].spaces {
        return Err(format!(
            "pinned display {pinned_uuid} Space membership changed during select; refusing unproven arrival"
        ));
    }
    for (index, before) in pre.displays.iter().enumerate() {
        if index == target {
            continue;
        }
        let uuid = before.identifier.as_deref().ok_or_else(|| {
            "non-target display identity unreadable; refusing unproven arrival".to_owned()
        })?;
        let before_current = before.current.ok_or_else(|| {
            format!(
                "non-target display {uuid} current unreadable before select; refusing unproven arrival"
            )
        })?;
        let after = single_display_by_uuid(post, uuid)?;
        if post.displays[after].current != Some(before_current) {
            return Err(format!(
                "non-target display {uuid} current moved during select (was {before_current}, now {:?}); refusing unproven arrival",
                post.displays[after].current
            ));
        }
        if post.displays[after].spaces != before.spaces {
            return Err(format!(
                "non-target display {uuid} Space membership changed during select; refusing unproven arrival"
            ));
        }
    }
    Ok(())
}

fn single_display_by_uuid(
    snapshot: &crate::mc_probe::TopologySnapshot,
    uuid: &str,
) -> Result<usize, String> {
    let mut found = None;
    for (index, display) in snapshot.displays.iter().enumerate() {
        if display.identifier.as_deref() != Some(uuid) {
            continue;
        }
        if found.is_some() {
            return Err(format!(
                "display UUID {uuid} maps to several SLS rows; refusing ambiguous attribution"
            ));
        }
        found = Some(index);
    }
    found.ok_or_else(|| {
        format!("display UUID {uuid} has no exact SLS row; refusing ambiguous attribution")
    })
}

struct SelectLane {
    pending: Option<SelectJob>,
    inflight: Option<SelectJob>,
    completion: Option<SelectCompletion>,
}

impl SelectLane {
    fn is_busy(&self) -> bool {
        self.pending.is_some() || self.inflight.is_some() || self.completion.is_some()
    }
}

pub(crate) struct SelectHandoff {
    lane: std::sync::Mutex<SelectLane>,
    /// Main-thread wake hint: set once when the owner stages a terminal
    /// completion, consumed once by the main loop (`take_settled`) to run
    /// the cadence body early instead of waiting for the next 250 ms tick.
    /// Coalesced (bursts merge into one wake); cleared whenever a poll
    /// takes the staged completion, so a promptly reconciled settle never
    /// causes a spurious extra cadence run. Never a timer, never a new
    /// thread: one atomic checked on the host-woken main loop.
    settled: Arc<AtomicBool>,
    /// Shareable host event-driven main wake: signalled on every terminal
    /// stage (flag-set then signal) so the parked main thread returns
    /// immediately. Set by the controller before first submit; detached
    /// until then (sticky `settled` stays the truth).
    wake: std::sync::Mutex<crate::ffi::MainWakeSignal>,
    pending_creations: std::sync::Mutex<Vec<crate::workspace_select::PendingCreation>>,
    /// Single-take select-lane timing report: the owner stores one
    /// [`LaneNativeReport`](crate::stage_timing::LaneNativeReport) per job
    /// (overwriting any unpolled one); the main thread takes it alongside
    /// the completion and flushes it under the dispatch trace.
    native_report: std::sync::Mutex<Option<crate::stage_timing::LaneNativeReport>>,
}

impl SelectHandoff {
    fn new() -> Self {
        Self {
            lane: std::sync::Mutex::new(SelectLane {
                pending: None,
                inflight: None,
                completion: None,
            }),
            settled: Arc::new(AtomicBool::new(false)),
            wake: std::sync::Mutex::new(crate::ffi::MainWakeSignal::detached()),
            pending_creations: std::sync::Mutex::new(Vec::new()),
            native_report: std::sync::Mutex::new(None),
        }
    }

    /// Install the shareable main wake (controller calls this before first
    /// submit; safe any time — mutex-protected, uncontended).
    pub(crate) fn set_wake(&self, wake: crate::ffi::MainWakeSignal) {
        *self.wake.lock().unwrap_or_else(|e| e.into_inner()) = wake;
    }

    /// Poke the installed main wake without staging work (owner-thread
    /// exit path: the shutdown wait parks on the wake, and the exit
    /// itself is the event — no completion stages here).
    pub(crate) fn signal_wake(&self) {
        self.wake.lock().unwrap_or_else(|e| e.into_inner()).signal();
    }

    /// Consume the settle wake hint once: true when the owner staged a
    /// terminal completion since the last take (or the last poll that took
    /// one). Coalesced across bursts; never blocks.
    pub(crate) fn take_settled(&self) -> bool {
        self.settled.swap(false, Ordering::SeqCst)
    }

    fn submit(&self, job: SelectJob) -> Result<(), &'static str> {
        let mut lane = self.lane.lock().unwrap_or_else(|e| e.into_inner());
        if lane.is_busy() {
            return Err("select-busy");
        }
        lane.pending = Some(job);
        Ok(())
    }

    fn take_for_owner(&self) -> Option<SelectJob> {
        let mut lane = self.lane.lock().unwrap_or_else(|e| e.into_inner());
        if lane.inflight.is_some() || lane.pending.is_none() {
            return None;
        }
        let job = lane.pending.take()?;
        lane.inflight = Some(job.clone());
        Some(job)
    }

    fn finish(&self, completion: SelectCompletion) -> Result<(), &'static str> {
        let wake = {
            let mut lane = self.lane.lock().unwrap_or_else(|e| e.into_inner());
            if lane.inflight.is_none() {
                return Err("select-lane-idle");
            }
            lane.inflight = None;
            lane.completion = Some(completion);
            self.settled.store(true, Ordering::SeqCst);
            self.wake.lock().unwrap_or_else(|e| e.into_inner()).clone()
        };
        // Staged then signalled (race-closed with the main park: the main
        // thread re-takes the settle flag after every park return).
        wake.signal();
        Ok(())
    }

    fn poll_completion(&self) -> Option<SelectCompletion> {
        let mut lane = self.lane.lock().unwrap_or_else(|e| e.into_inner());
        if lane.inflight.is_some() || lane.pending.is_some() {
            return None;
        }
        let completion = lane.completion.take()?;
        // The staged completion is now owned by the caller: clear the
        // settle wake so a promptly reconciled settle wakes nothing
        // extra. (A newer completion cannot exist yet: the lane refuses
        // submits while a completion stands unpolled.)
        self.settled.store(false, Ordering::SeqCst);
        Some(completion)
    }

    /// Store one lane timing report (overwrites any unpolled one: a
    /// stale-dropped completion's report is replaced by the next job).
    pub(crate) fn store_native_report(&self, report: crate::stage_timing::LaneNativeReport) {
        *self.native_report.lock().unwrap_or_else(|e| e.into_inner()) = Some(report);
    }

    /// Take the staged lane timing report (`None` when the owner has not
    /// stored one since the last take).
    #[cfg(target_os = "macos")]
    pub(crate) fn take_native_report(&self) -> Option<crate::stage_timing::LaneNativeReport> {
        self.native_report
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
    }

    /// Flag every queued and inflight job cancelled and pulse their settle
    /// latches, then wake the owner. The lane stays busy until each job's
    /// terminal completion: a cancelled pending job is still taken by the
    /// owner and completed without actuation, an inflight settlement
    /// returns through its latch, and an inflight Dock MC-exit wait returns
    /// through the same latch's attached runloop wake. Returns whether
    /// anything was queued or inflight.
    fn cancel(&self) -> bool {
        let lane = self.lane.lock().unwrap_or_else(|e| e.into_inner());
        let had = lane.pending.is_some() || lane.inflight.is_some();
        if let Some(job) = lane.pending.as_ref() {
            job.cancel.store(true, Ordering::SeqCst);
            job.latch.cancel();
        }
        if let Some(job) = lane.inflight.as_ref() {
            job.cancel.store(true, Ordering::SeqCst);
            job.latch.cancel();
        }
        had
    }

    fn is_busy(&self) -> bool {
        self.lane
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_busy()
    }

    fn release(&self) -> bool {
        let mut lane = self.lane.lock().unwrap_or_else(|e| e.into_inner());
        let had = lane.is_busy();
        lane.pending = None;
        lane.inflight = None;
        lane.completion = None;
        self.settled.store(false, Ordering::SeqCst);
        had
    }
}

/// Settlement outcome token shared by the owner-side and poll-side
/// settlement records.
fn settlement_outcome(result: &Result<SelectSuccess, SelectFailure>) -> &'static str {
    match result {
        Ok(_) => "ok",
        Err(failure)
            if matches!(
                failure.setter,
                tiler_core::world_report::FrameSetter::Refused
            ) =>
        {
            "refused"
        }
        Err(failure) if matches!(failure.setter, tiler_core::world_report::FrameSetter::Threw) => {
            "threw"
        }
        Err(_) => "unproved",
    }
}

/// Execute one selection job on the calling (owner) thread with
/// owner-fresh gates: the armed and single-display rules, the live binding
/// lookup for the reply-derived target (or the single authorized creation
/// under an explicit creation desire), then one event-driven settlement
/// (single dispatch, never a replay; core owns targeting and history).
/// The trailing proof is taken on BOTH outcomes so the main side adopts an
/// append even when its post-create select failed.
pub(crate) fn execute_select_job(job: &SelectJob, state: &mut SelectionState) -> SelectCompletion {
    let owner_start_us = crate::mc_presentation_trace::timing_now_us();
    if crate::mc_presentation_trace::enabled() {
        crate::mc_presentation_trace::begin_select(
            job.claim.operation_id.as_deref(),
            crate::workspace_input::workspace_action_id(&job.claim.action),
            job.claim.select_target_output.as_deref(),
        );
        crate::mc_presentation_trace::emit_stage("owner-start", format_args!(""));
    }
    let mut gate_reads = LiveGateReads;
    let fresh = gate_reads.read_gates();
    let legs = PinnedLegs {
        display_index: job.display_index,
        pinned_cgid: job.pinned_cgid,
        pinned_uuid: job.pinned_uuid.clone(),
        published_displays: job.published_displays.clone(),
        published_separate: job.published_separate,
        settle_deadline: Duration::from_millis(SELECT_ARRIVAL_DEADLINE_MS),
    };
    let mut backend = LiveOwnerSelectBackend::pinned_with_gate(
        legs,
        Arc::clone(&job.latch),
        Arc::clone(&job.cancel),
        30,
        Box::new(gate_reads),
        job.claim.operation_id.clone(),
        job.submitted_at,
        job.fixture_gate.clone(),
        &job.claim,
    );
    backend.bind_membership(job.membership.clone());
    backend.bind_issue_permit(job.issue_permit.clone());
    // Fresh selector-actuation record for this job (spent creation or
    // toggle permits from an earlier leg must not leak into it).
    crate::select_main_context::job_reset_view_called();
    let result = crate::workspace_select::drain_claimed_select_with(
        state,
        &mut backend,
        job.claim.clone(),
        &fresh,
        job.trailing_enabled,
    );
    let proof = state.take_trailing_proof();
    // Terminal owner result (before the identity clears). An Ok result
    // alone is not an arrival proof; that has its own route-specific event.
    crate::mc_presentation_trace::emit_stage(
        "settlement",
        format_args!(
            " site=owner outcome={} total_us={}",
            settlement_outcome(&result),
            crate::mc_presentation_trace::timing_now_us().saturating_sub(owner_start_us),
        ),
    );
    let superseded = matches!(&result, Err(failure) if failure.superseded);
    let view_called = crate::select_main_context::job_view_called();
    let completion = SelectCompletion {
        operation_id: job.claim.operation_id.clone(),
        target_output: job
            .claim
            .select_target_output
            .clone()
            .map(tiler_core::directional::OutputId),
        target_workspace: job.claim.select_target_workspace.clone(),
        result,
        proof,
        base: job.submitted_at,
        superseded,
        issue_permit: job.issue_permit.clone(),
        view_called,
        #[cfg(target_os = "macos")]
        detached_view: job.claim.select_detached_enabled,
    };
    crate::mc_presentation_trace::end_select();
    completion
}

/// Terminal cancelled completion for a job the owner never actuated
/// (cancelled while pending). Carries the job identity with no reads and
/// no proof - nothing was created, so there is nothing to adopt.
fn cancelled_completion(job: &SelectJob) -> SelectCompletion {
    SelectCompletion {
        operation_id: job.claim.operation_id.clone(),
        target_output: job
            .claim
            .select_target_output
            .clone()
            .map(tiler_core::directional::OutputId),
        target_workspace: job.claim.select_target_workspace.clone(),
        result: Err(crate::workspace_select::SelectFailure {
            reason: "select refused: cancelled before dispatch".to_owned(),
            setter: tiler_core::world_report::FrameSetter::Refused,
            pre: None,
            post: None,
            baseline: job.claim.select_baseline,
            creation: None,
            attempt_ms: crate::input_eligibility::now_ms(),
            superseded: false,
        }),
        proof: None,
        base: job.submitted_at,
        superseded: false,
        issue_permit: job.issue_permit.clone(),
        view_called: false,
        #[cfg(target_os = "macos")]
        detached_view: job.claim.select_detached_enabled,
    }
}

/// Dedicated serialized selection owner. Every fresh read, post, and
/// settlement runs on this thread; it blocks on the wake channel while
/// idle (no sleep polling).
pub struct SelectThread {
    handoff: Arc<SelectHandoff>,
    stop: Arc<AtomicBool>,
    wake_tx: mpsc::Sender<()>,
    handle: Option<std::thread::JoinHandle<()>>,
}

/// One job execution on the owner thread.
pub type SelectExecutor =
    Box<dyn Fn(&SelectJob, &mut SelectionState) -> SelectCompletion + Send + 'static>;

impl SelectThread {
    /// Spawn the dedicated selection owner with an injected job executor
    /// (production runs [`execute_select_job`]; tests script every leg, so
    /// no main/engine thread ever blocks on real effects).
    pub fn spawn_with(executor: SelectExecutor) -> Self {
        let handoff = Arc::new(SelectHandoff::new());
        let stop = Arc::new(AtomicBool::new(false));
        let (wake_tx, wake_rx) = mpsc::channel::<()>();
        let thread_handoff = Arc::clone(&handoff);
        let thread_stop = Arc::clone(&stop);
        let handle = std::thread::Builder::new()
            .name("dock-swipe-select".to_owned())
            .spawn(move || {
                let mut state = SelectionState::default();
                loop {
                    // Core owns selection history: the owner holds no
                    // previous-view memory and applies no send-follow
                    // attributions. Each job actuates exactly its reply
                    // plan through a live lookup.
                    if let Some(job) = thread_handoff.take_for_owner() {
                        // Cancellation prevents new create/select work: a
                        // flagged job terminal-completes without actuation.
                        if job.cancel.load(Ordering::SeqCst) || job.latch.cancelled() {
                            crate::stage_timing::reset_native_agg();
                            let exec = crate::stage_timing::PhaseClock::start();
                            // Cancelled before any actuation: still an
                            // owner start and a refused settlement, never
                            // a post. Identity-scoped like a live job.
                            crate::mc_presentation_trace::begin_select(
                                job.claim.operation_id.as_deref(),
                                crate::workspace_input::workspace_action_id(&job.claim.action),
                                job.claim.select_target_output.as_deref(),
                            );
                            crate::mc_presentation_trace::emit_stage(
                                "owner-start",
                                format_args!(" outcome=cancelled-before-dispatch"),
                            );
                            crate::mc_presentation_trace::emit_stage(
                                "settlement",
                                format_args!(" site=owner outcome=cancelled"),
                            );
                            crate::mc_presentation_trace::end_select();
                            let completion = cancelled_completion(&job);
                            thread_handoff.store_native_report(
                                crate::stage_timing::LaneNativeReport {
                                    summary: crate::stage_timing::take_native_agg(),
                                    exec_us: exec.elapsed(),
                                    kind: "select-exec",
                                },
                            );
                            let _ = thread_handoff.finish(completion);
                            continue;
                        }
                        crate::stage_timing::reset_native_agg();
                        let exec = crate::stage_timing::PhaseClock::start();
                        let completion = executor(&job, &mut state);
                        thread_handoff.store_native_report(crate::stage_timing::LaneNativeReport {
                            summary: crate::stage_timing::take_native_agg(),
                            exec_us: exec.elapsed(),
                            kind: "select-exec",
                        });
                        thread_handoff
                            .pending_creations
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .extend(state.take_pending_creations());
                        let _ = thread_handoff.finish(completion);
                        continue;
                    }
                    if thread_stop.load(Ordering::SeqCst) {
                        break;
                    }
                    match wake_rx.recv() {
                        Ok(()) => continue,
                        Err(_) => break,
                    }
                }
                // Owner exit is itself a wake event: the shutdown wait parks
                // on the shared wake (the exit stages no completion, so the
                // flag take alone would miss it).
                thread_handoff.signal_wake();
            })
            .expect("dock-swipe select thread spawns");
        Self {
            handoff,
            stop,
            wake_tx,
            handle: Some(handle),
        }
    }

    /// Spawn the dedicated selection owner running the production executor.
    #[must_use]
    pub fn spawn() -> Self {
        #[cfg(target_os = "macos")]
        return Self::spawn_with_main(None);
        #[cfg(not(target_os = "macos"))]
        Self::spawn_with(Box::new(execute_select_job))
    }

    #[cfg(target_os = "macos")]
    fn spawn_with_main(main: Option<crate::select_main_request::SelectMainRequestChannel>) -> Self {
        Self::spawn_with(Box::new(move |job, state| {
            crate::select_main_context::during_job(
                main.clone(),
                Arc::clone(&job.latch),
                Arc::clone(&job.cancel),
                job.issue_permit.clone(),
                || execute_select_job(job, state),
            )
        }))
    }

    /// Nonblocking submit through the serialized lane: refuses busy while a
    /// job is pending, inflight, or completed-but-unpolled. Wakes the owner
    /// exactly once on success.
    pub fn submit(&self, job: SelectJob) -> Result<(), &'static str> {
        let result = self.handoff.submit(job);
        if result.is_ok() {
            let _ = self.wake_tx.send(());
        }
        result
    }

    /// Nonblocking poll for the staged completion (`None` while the owner
    /// runs or when idle).
    pub fn poll_completion(&self) -> Option<SelectCompletion> {
        self.handoff.poll_completion()
    }

    /// Consume the owner settle wake hint once (see
    /// [`SelectHandoff::take_settled`]): true when a terminal completion
    /// staged since the last take. The host-woken main loop takes this to
    /// run the cadence body early; the cadence poll clears it by taking.
    pub fn take_settled(&self) -> bool {
        self.handoff.take_settled()
    }

    /// Install the shareable host event-driven main wake (controller calls
    /// this before first submit; safe any time — forwarded under the
    /// handoff lock, uncontended).
    pub fn set_wake(&self, wake: crate::ffi::MainWakeSignal) {
        self.handoff.set_wake(wake);
    }

    /// Nonblocking request-to-cancel plus an owner wake so an idle owner
    /// re-checks immediately. Flags and latch-pulses every queued and
    /// inflight job; the lane stays busy until each terminal completion.
    pub fn cancel(&self) -> bool {
        let had = self.handoff.cancel();
        let _ = self.wake_tx.send(());
        had
    }

    /// Whether a job is pending, inflight, or completed-but-unpolled.
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.handoff.is_busy()
    }

    /// Whether the owner thread already finished (join would not block).
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.handle
            .as_ref()
            .is_some_and(|handle| handle.is_finished())
    }

    /// Nonblocking shutdown request: signal stop, cancel the lane, wake.
    /// Never joins - pair with cooperative drain (poll until the terminal
    /// completion stages) then [`SelectThread::try_reap`].
    pub fn request_shutdown(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.handoff.cancel();
        let _ = self.wake_tx.send(());
    }

    /// Nonblocking reap: when the owner already finished, join it (which
    /// no longer blocks) and only then release the lane.
    pub fn try_reap(&mut self) -> Option<bool> {
        if !self.is_finished() {
            return None;
        }
        let handle = self.handle.take()?;
        let _ = handle.join();
        Some(self.handoff.release())
    }
}

impl Drop for SelectThread {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.handoff.cancel();
        let _ = self.wake_tx.send(());
        if self
            .handle
            .as_ref()
            .is_some_and(|handle| handle.is_finished())
            && let Some(handle) = self.handle.take()
        {
            let _ = handle.join();
            self.handoff.release();
        }
    }
}

/// Terminal select shutdown state is observed cooperatively: the main
/// thread polls [`SelectController::poll`] until the terminal completion
/// stages, then [`SelectController::request_shutdown`] plus
/// [`SelectController::try_reap`] once finished. No detached settler, no
/// off-main remover - the preexisting main-thread trailing cleanup runs
/// after the reap.
//
// Main-side async select controller: the nonblocking submit/poll
// counterpart to the send [`crate::workspace_send::LiveSendController`].
// Owns the selection thread (spawned lazily on first submit, so runs that
// never select never spawn it) plus the inflight job identity plus the
// bounded caffeinate companion (held from submit to polled completion).
#[derive(Default)]
pub struct SelectController {
    thread: Option<SelectThread>,
    inflight: Option<SelectInflight>,
    awake: Option<crate::mc_lifecycle::live::CaffeinateGuard>,
    /// Shareable host event-driven main wake, installed on the handoff at
    /// submit time (and on an already-spawned owner at set time). Detached
    /// until the tile controller installs the real wake; the sticky settle
    /// flag stays the truth either way.
    main_wake: Option<crate::ffi::MainWakeSignal>,
    #[cfg(target_os = "macos")]
    main_requests: Option<crate::select_main_request::SelectMainRequestChannel>,
    /// Development-only fixture-owned Space gate, stored at the adapter
    /// controller constructor boundary (never core): carried into each
    /// submitted job and enforced on the reply-resolved SID at execution.
    /// `None` leaves the normal product unchanged.
    fixture_gate: Option<crate::fixture_gate::FixtureSpaceGate>,
    /// Latest-world issue permit for the NEXT submit only (set by the
    /// tile/runtime side per authorized claim; consumed by the submit
    /// that carries it, never by send routes). Retained across an
    /// early submit error so the caller may simply re-set it.
    issue_permit: Option<crate::select_actuator::SelectIssuePermit>,
}

#[derive(Debug, Clone)]
struct SelectInflight {
    operation_id: Option<String>,
    fullscreen_labels: Option<(&'static str, &'static str)>,
    /// Submit stamp on the trace origin (taken before lane publication,
    /// 0 when disabled) and the claim identity (Arc-cheap), for the
    /// poll-side settlement record.
    submitted_trace_us: u64,
    trace_identity: Option<crate::mc_presentation_trace::Identity>,
}

impl SelectInflight {
    fn observed_labels(&self) -> (&str, &'static str) {
        // Preserve the operation-correlated observation consumed by the
        // detached fixture's oracle. Slot clicks have no operation.
        match self.operation_id.as_deref() {
            Some(op) => (op, "dock-swipe"),
            None => self
                .fullscreen_labels
                .unwrap_or(("unknown-select", "dock-swipe")),
        }
    }
}

impl SelectController {
    #[cfg(target_os = "macos")]
    pub(crate) fn observe_creation_receipts(
        &self,
        row: &crate::workspace_select::SelectionSnapshot,
        read_started_ms: u64,
    ) -> Vec<crate::workspace_select::CreationReport> {
        let Some(thread) = self.thread.as_ref() else {
            return Vec::new();
        };
        let mut pending = thread
            .handoff
            .pending_creations
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut ready = Vec::new();
        pending.retain(|receipt| {
            if let Some(report) = receipt.observe(row, read_started_ms) {
                ready.push(report);
                false
            } else {
                true
            }
        });
        ready
    }

    /// Whether any retained creation receipt still waits for a fresh-row
    /// observe (main-loop conditional-recovery reason: the owner pokes
    /// only at terminal stage, never when a receipt completes, so a
    /// retained receipt needs the armed cadence to retry the observe).
    #[cfg(target_os = "macos")]
    pub(crate) fn has_pending_creation_receipts(&self) -> bool {
        let Some(thread) = self.thread.as_ref() else {
            return false;
        };
        !thread
            .handoff
            .pending_creations
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }

    /// Empty controller (no thread, no inflight).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn with_test_executor(executor: SelectExecutor) -> Self {
        Self {
            thread: Some(SelectThread::spawn_with(executor)),
            ..Self::default()
        }
    }

    /// Store the development-only fixture-owned Space gate (adapter
    /// boundary, never core). The next submits carry it into their jobs;
    /// `None` clears back to the normal product path.
    pub fn set_fixture_gate(&mut self, gate: Option<crate::fixture_gate::FixtureSpaceGate>) {
        self.fixture_gate = gate;
    }

    /// Attach the latest-world issue permit to the NEXT submit (and
    /// only that submit): the job carries it to the owner, where it is
    /// checked at the actual first irreversible effect. `None` clears
    /// back to the legacy (unpermitted) path. A submit that fails
    /// before the job queues retains the stored permit for retry.
    pub fn set_issue_permit(&mut self, permit: Option<crate::select_actuator::SelectIssuePermit>) {
        self.issue_permit = permit;
    }

    /// Install the shareable host event-driven main wake (tile controller
    /// calls this once after install, before first submit; also applies to
    /// an already-spawned owner, so call order never loses the poke).
    pub fn set_wake(&mut self, wake: crate::ffi::MainWakeSignal) {
        if let Some(thread) = self.thread.as_ref() {
            thread.set_wake(wake.clone());
        }
        self.main_wake = Some(wake);
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn set_main_requests(
        &mut self,
        channel: crate::select_main_request::SelectMainRequestChannel,
    ) {
        debug_assert!(self.thread.is_none(), "install before the first submit");
        self.main_requests = Some(channel);
    }

    /// Whether a select is inflight (submitted, completion unpolled).
    #[must_use]
    pub fn is_busy(&self) -> bool {
        self.inflight.is_some()
    }

    /// Nonblocking submit of one claimed select: spawns the owner on first
    /// use, subscribes the per-job settle latch from the guard wake,
    /// spawns the bounded caffeinate companion, and submits through the
    /// serialized lane. Refuses busy while a select is inflight.
    pub fn submit(&mut self, claim: &ClaimedSelect, legs: SelectSubmit<'_>) -> Result<(), String> {
        let action_token = crate::workspace_input::workspace_action_id(&claim.action);
        // Identity + submit stamp captured once, before any publication
        // attempt (lane submit is the publication; the owner thread can
        // only start after it, so owner-start can never precede this
        // stamp). One common emission covers every submit outcome.
        let trace_identity = crate::mc_presentation_trace::identity_for(
            claim.operation_id.as_deref(),
            action_token,
            claim.select_target_output.as_deref(),
        );
        let submitted_trace_us = crate::mc_presentation_trace::timing_now_us();
        let emit_submit = |outcome: &'static str| {
            if let Some(identity) = &trace_identity {
                crate::mc_presentation_trace::emit_stage_at_for(
                    submitted_trace_us,
                    identity,
                    "submit",
                    format_args!(" outcome={outcome}"),
                );
            }
        };
        if self.inflight.is_some() {
            emit_submit("refused-busy");
            return Err(
                "select-busy: one Dock-swipe select already inflight; refusing overlap".to_owned(),
            );
        }
        if self.thread.is_none() {
            #[cfg(target_os = "macos")]
            let thread = SelectThread::spawn_with_main(self.main_requests.clone());
            #[cfg(not(target_os = "macos"))]
            let thread = SelectThread::spawn();
            self.thread = Some(thread);
        }
        if let (Some(thread), Some(wake)) = (self.thread.as_ref(), self.main_wake.as_ref()) {
            thread.set_wake(wake.clone());
        }
        let held = match crate::mc_lifecycle::live::CaffeinateGuard::spawn(60) {
            Ok(held) => held,
            Err(e) => {
                emit_submit("spawn-failed");
                return Err(format!(
                    "product select refuses: caffeinate unspawnable ({e})"
                ));
            }
        };
        let job = SelectJob {
            claim: claim.clone(),
            issue_permit: self.issue_permit.clone(),
            display_index: legs.display_index,
            pinned_cgid: legs.pinned_cgid,
            pinned_uuid: legs.pinned_uuid.to_owned(),
            published_displays: legs.published_displays.to_vec(),
            published_separate: legs.published_separate,
            trailing_enabled: legs.trailing_enabled,
            fixture_gate: self.fixture_gate.clone(),
            membership: legs.membership.clone(),
            latch: Arc::new(legs.wake.subscribe()),
            wake: legs.wake.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
            submitted_at: Instant::now(),
        };
        let Some(thread) = self.thread.as_ref() else {
            emit_submit("unavailable");
            return Err("select-busy: no select owner; refusing".to_owned());
        };
        if let Err(e) = thread.submit(job) {
            emit_submit("submit-failed");
            return Err(e.to_owned());
        }
        // Consumed only by the successfully queued submit above; every
        // early error return retains `self.issue_permit` for retry.
        self.issue_permit = None;
        emit_submit("ok");
        self.inflight = Some(SelectInflight {
            operation_id: claim.operation_id.clone(),
            fullscreen_labels: legs.fullscreen_labels,
            submitted_trace_us,
            trace_identity,
        });
        self.awake = Some(held);
        Ok(())
    }

    /// Nonblocking poll for the inflight completion. Stops the caffeinate
    /// companion and reports whether it reaped cleanly alongside the
    /// completion (arrival truth dominates: a verified effect still
    /// returns `Ok` when only the reaper failed). Logs the
    /// completion-observed latency against the submit instant.
    pub fn poll(&mut self) -> Option<(SelectCompletion, bool)> {
        let completion = self.thread.as_ref()?.poll_completion()?;
        let inflight = self.inflight.take()?;
        debug_assert_eq!(completion.operation_id, inflight.operation_id);
        let reaped = self.awake.as_mut().map(|a| a.stop()).unwrap_or(true);
        let _ = self.awake.take();
        // Settlement observed on main: stored submit identity, total
        // against the pre-publication submit stamp.
        if let Some(identity) = &inflight.trace_identity {
            let observed_us = crate::stage_timing::now_us();
            crate::mc_presentation_trace::emit_stage_at_for(
                observed_us,
                identity,
                "settlement",
                format_args!(
                    " site=owner-poll outcome={} total_us={}",
                    settlement_outcome(&completion.result),
                    observed_us.saturating_sub(inflight.submitted_trace_us),
                ),
            );
        }
        let (action, route) = inflight.observed_labels();
        eprintln!(
            "tiler-macos dev select action={action} observed route={route} complete={} observed_ms={}",
            completion.result.is_ok(),
            completion
                .base
                .elapsed()
                .as_millis()
                .min(u128::from(u64::MAX)) as u64,
        );
        Some((completion, reaped))
    }

    /// Consume the owner settle wake hint once (see
    /// [`SelectThread::take_settled`]): true when a terminal completion
    /// staged since the last take. The host-woken main loop takes this to
    /// run the cadence body early; the cadence poll clears it by taking.
    pub fn take_settled(&self) -> bool {
        self.thread
            .as_ref()
            .map(|thread| thread.take_settled())
            .unwrap_or(false)
    }

    /// Take the staged select-lane timing report (`None` when the owner
    /// has not stored one since the last take). Call after each polled
    /// completion and flush it under the completion's operation identity.
    #[cfg(target_os = "macos")]
    pub(crate) fn take_native_report(&self) -> Option<crate::stage_timing::LaneNativeReport> {
        self.thread
            .as_ref()
            .and_then(|thread| thread.handoff.take_native_report())
    }

    /// Cancel the inflight select (lock/secure/stale paths): flags and
    /// latch-pulses the job and wakes the owner; the lane stays busy until
    /// the terminal completion, which the next [`SelectController::poll`]
    /// settles honestly. Stops no caffeinate here (it stops at poll).
    pub fn cancel(&mut self) -> bool {
        self.thread.as_ref().is_some_and(|t| t.cancel())
    }

    /// Nonblocking terminal shutdown request: stop the caffeinate
    /// companion first (so no companion outlives the handoff), then signal
    /// owner stop, cancel the lane, and wake the owner. Never blocks, never
    /// joins - the caller drains cooperatively (poll until the terminal
    /// completion stages, adopting its proof exactly like the live poll),
    /// then pumps until [`SelectController::is_finished`] and
    /// [`SelectController::try_reap`]. Never panics.
    pub fn request_shutdown(&mut self) {
        if let Some(mut awake) = self.awake.take() {
            awake.stop();
        }
        if let Some(thread) = self.thread.as_ref() {
            thread.request_shutdown();
        }
    }

    /// Whether the owner thread already finished (reap would not block).
    /// Idle (never spawned) counts as finished: there is nothing to join.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.thread
            .as_ref()
            .is_none_or(|thread| thread.is_finished())
    }

    /// Nonblocking reap after [`SelectController::request_shutdown`]: idle
    /// (never spawned) reaps trivially as `Some(false)`; a finished owner
    /// joins and releases the lane exactly once; a live owner reports
    /// `None` so the caller keeps pumping or reports retained.
    pub fn try_reap(&mut self) -> Option<bool> {
        if self.thread.is_none() {
            return Some(false);
        }
        self.thread.as_mut()?.try_reap()
    }
}

#[cfg(test)]
mod tests {
    use super::SelectInflight;

    #[test]
    fn observation_uses_submitted_fullscreen_labels_without_a_core_operation() {
        let fullscreen_labels = ("indicator-select-fullscreen", "mc-pinned-fullscreen");
        let mut inflight = SelectInflight {
            operation_id: None,
            fullscreen_labels: Some(fullscreen_labels),
            submitted_trace_us: 0,
            trace_identity: None,
        };
        assert_eq!(inflight.observed_labels(), fullscreen_labels);
        inflight.operation_id = Some("op-1".to_owned());
        assert_eq!(inflight.observed_labels(), ("op-1", "dock-swipe"));
    }
}
