#![forbid(unsafe_code)]

//! Per-app AX worker (implementation).
//!
//! Split from [`crate::runtime_thread`]: the owning worker that creates its
//! backend inside its own thread, publishes worker-stamped observations,
//! multiplexes latest-wins frame commands with observation pumps, dispatches
//! owner focus commands, and tears down honestly. Never touches the core.
//! Mode branch (synthetic legacy vs native scoped reads) selects the
//! observation path; frame actuation and fencing are mode-agnostic.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::Instant;

use crate::runtime::{Shared, emit, lock_shared};
use crate::runtime_backend::{AxBackend, AxBackendFactory};
use crate::runtime_lifecycle::WorkerExit;
use crate::runtime_log::sanitize_backend_reason;
use crate::runtime_native::{
    CloseBaselineGate, FocusFence, close_attempt_ms, close_completion_disposition,
    fence_focus_command, gate_close_baseline,
};
use crate::runtime_observe::{BackendSnapshot, PendingObservation, merge_readback, stage_latest};
use crate::runtime_shared::NativeContextCell;
use crate::runtime_shared::close_focus_is_current;
use crate::runtime_thread::{
    EngineJob, FocusSlot, FrameSlot, FrameWait, Inbox, WorkerDrainMark, is_real_frame_result,
    select_frame_feedback,
};
use crate::runtime_types::{
    ArrivalCapture, BracketRead, CloseFocusBinding, FocusCommand, FocusEvidence,
    ScopedBackendSnapshot, TopologyMode, parse_window_id, window_id,
};
use tiler_core::directional::WindowId;
use tiler_core::world_report::{
    AfterShownMember, ArrivalBracket, ArrivalLocation, FocusDisposition, FocusNoCallReason,
    VisibilitySample,
};

/// Immutable request tuple plus the sampled stamps that dedup one capture.
type ArrivalCaptureKey = (String, u64, String, String, u64, u64, u64, u64);

/// Owner-thread park for the app worker. On macOS this is the ffi self-pipe
/// runloop wake installed on this worker's runloop: AX notifications are
/// serviced by the park itself, and every producer (commands, focus,
/// membership, context, stop) signals the same generation. Elsewhere it is
/// the portable condvar signal, which has no native source to service.
struct WorkerPark {
    #[cfg(target_os = "macos")]
    runloop: crate::ffi::RunloopWake,
    signal: crate::ffi::MainWakeSignal,
}

impl WorkerPark {
    /// Install on the calling (worker) thread and return the shareable
    /// signal publishers must poke. Never a timer and never a pump.
    fn install() -> Result<Self, String> {
        #[cfg(target_os = "macos")]
        {
            let runloop = crate::ffi::RunloopWake::install()?;
            let signal = runloop.signal_handle();
            Ok(Self { runloop, signal })
        }
        #[cfg(not(target_os = "macos"))]
        {
            Ok(Self {
                signal: crate::ffi::MainWakeSignal::detached(),
            })
        }
    }

    fn signal(&self) -> crate::ffi::MainWakeSignal {
        self.signal.clone()
    }

    fn generation(&self) -> u64 {
        self.signal.generation()
    }

    /// Park until the generation moves past `seen`, the optional genuine
    /// source deadline expires, or a native source needs servicing (macOS).
    /// The deadline comes from the backend's own recovery/backstop reason,
    /// never a cadence to cover a missing route.
    fn park(&self, seen: u64, deadline: Option<Instant>) {
        #[cfg(target_os = "macos")]
        {
            let _ = self.runloop.park(seen, deadline);
        }
        #[cfg(not(target_os = "macos"))]
        {
            match deadline {
                Some(deadline) => {
                    let now = Instant::now();
                    if now < deadline {
                        let _ = self
                            .signal
                            .wait_for_advance(seen, deadline.saturating_duration_since(now));
                    }
                }
                // True indefinite park: every publisher (command, focus,
                // membership, context, backpressure, stop) pulses the
                // portable condvar after committing its sticky state.
                None => self.signal.wait_for_change(seen),
            }
        }
    }
}

/// One park per worker turn. Only a retained OBSERVATION is retryable:
/// first register for inbox capacity, THEN re-check; if the engine drained
/// in between, retry the send immediately instead of parking; if not, the
/// eventual data dequeue wakes this park. Retained frame results alone are
/// NOT retryable: they may only be published paired with their next fresh
/// observation (a source wake or the backend's own deadline), so they must
/// never skip the park. Skipping it would spin the worker without servicing
/// the runloop source or honoring the deadline, and the observation that
/// would carry them could never arrive. The backend deadline is re-read at
/// this exact point (a completed poll has already re-based its backstop), so
/// a stale one only costs an immediate, harmless return.
fn park_turn(
    park: &WorkerPark,
    seen: u64,
    backend: &mut dyn AxBackend,
    inbox: &Inbox,
    has_retryable_observation: bool,
) {
    if !has_retryable_observation {
        park.park(seen, backend.next_poll_deadline());
        return;
    }
    let token = inbox.note_backpressure(park.signal());
    if inbox.data_capacity_available() {
        // Capacity recovered before registration became visible to the
        // drain side; skip the park and retry the send now.
        inbox.clear_backpressure(token);
        return;
    }
    park.park(seen, backend.next_poll_deadline());
    inbox.clear_backpressure(token);
}

/// Publish one worker-stamped observation. Sequence and generation are
/// stamped here, never by the backend. Returns false under backpressure
/// (caller retains the latest snapshot and retries — the final state is
/// never silently lost).
fn send_observation(
    inbox: &Arc<Inbox>,
    shared: &Arc<Mutex<Shared>>,
    pid: u32,
    generation: u64,
    seq: u64,
    snapshot: &BackendSnapshot,
    completed_frames: &mut Vec<EngineJob>,
) -> bool {
    let job = EngineJob::Observation {
        pid,
        generation,
        seq,
        windows: snapshot.windows.clone(),
        focused_wid: snapshot.focused_wid,
    };
    // Bump before enqueue (see `invalidate_clock` in runtime): the engine
    // may dequeue the instant the job lands.
    crate::runtime::invalidate_clock(shared);
    if inbox.try_send_observation(job, completed_frames) {
        {
            let mut guard = lock_shared(shared);
            guard.diagnostics.observations_published += 1;
            guard.notify_test_waiters();
        }
        emit(
            shared,
            pid,
            generation,
            seq,
            "observation",
            "published",
            snapshot.windows.len() as u64,
        );
        true
    } else {
        false
    }
}

/// Publish one worker-stamped scoped observation. Evidence stamps at send
/// time (freshest); staging equality ignores evidence, so a fresh stamp
/// can never manufacture a republish. Returns false under backpressure
/// (caller retains the latest snapshot and retries — the final state is
/// never silently lost).
fn send_observation_scoped(
    inbox: &Arc<Inbox>,
    shared: &Arc<Mutex<Shared>>,
    pid: u32,
    generation: u64,
    seq: u64,
    snapshot: &ScopedBackendSnapshot,
    completed_frames: &mut Vec<EngineJob>,
) -> bool {
    // Host-change intake: poll-result receipt IS intake (no tap or
    // notification callback exists on this path). One mint off the shared
    // trace counter plus the receipt stamp; untraced (disabled) when `None`.
    let (trace_id, intake_us) = crate::stage_timing::mint_observer_trace().unwrap_or((0, 0));
    // Enqueue stamp immediately before the inbox send so the engine QUEUE
    // record is pure inbox wait.
    let enqueue_us = crate::stage_timing::enqueue_stamp();
    let job = EngineJob::ScopedObservation {
        pid,
        generation,
        seq,
        snapshot: snapshot.clone(),
        trace_id,
        intake_us,
        enqueue_us,
    };
    // Bump before enqueue (see `invalidate_clock` in runtime): the engine
    // may dequeue the instant the job lands.
    crate::runtime::invalidate_clock(shared);
    if inbox.try_send_observation(job, completed_frames) {
        {
            let mut guard = lock_shared(shared);
            guard.diagnostics.observations_published += 1;
            guard.notify_test_waiters();
        }
        emit(
            shared,
            pid,
            generation,
            seq,
            "observation",
            "published",
            snapshot.windows.len() as u64,
        );
        true
    } else {
        false
    }
}

/// Retain or drain buffered frame results after a publication attempt.
///
/// A report must never drain an attempt against pre-write facts, so real
/// results are held until the next paired observation. Retention is bounded
/// by `keep` and always prefers correlated attempts: core staging is
/// latest-wins per window and lane, so a superseded row is discarded rather
/// than spending a slot. Leftover slots then fill with the newest ancillary
/// rows. A pre-call refusal (`FencedNoCall`) stages nothing: it never evicts
/// a real attempt, is reported unpaired when the lane accepts it (honest
/// dispatch accounting), and is dropped only when the lane is full. A
/// tokenless uncorrelated real result also stages nothing, so it is
/// ancillary too, but stays real for drop accounting.
fn settle_buffered_frame_results(
    inbox: &Inbox,
    shared: &Arc<Mutex<Shared>>,
    pid: u32,
    generation: u64,
    completed_frames: &mut Vec<EngineJob>,
    keep: usize,
    allow_unpaired: bool,
) {
    fn frame_cmd_id(job: &EngineJob) -> u64 {
        match job {
            EngineJob::AxResult { cmd_id, .. } => *cmd_id,
            _ => unreachable!("only frame results are buffered"),
        }
    }
    fn count_dropped(shared: &Arc<Mutex<Shared>>, pid: u32, generation: u64, cmd_id: u64) {
        lock_shared(shared).diagnostics.result_dropped_full += 1;
        emit(
            shared,
            pid,
            generation,
            cmd_id,
            "ax-result",
            "queue-full-dropped",
            0,
        );
    }
    if allow_unpaired {
        // No attempt owes a paired fresh read (pre-call refusals only):
        // dispatch truth still rides unpaired as before.
        for job in completed_frames.drain(..) {
            let cmd_id = frame_cmd_id(&job);
            if !inbox.try_send_data(job) {
                count_dropped(shared, pid, generation, cmd_id);
            }
        }
        return;
    }
    // The selected rows stay in place at the front of the reused buffer;
    // discarded rows drain behind them.
    let retained = select_frame_feedback(completed_frames, keep);
    for job in completed_frames.drain(retained..) {
        let cmd_id = frame_cmd_id(&job);
        if is_real_frame_result(&job) {
            count_dropped(shared, pid, generation, cmd_id);
        } else if !inbox.try_send_data(job) {
            // A refusal stages nothing, so an unpaired send can never drain
            // a real attempt against stale facts; a full lane drops it.
            count_dropped(shared, pid, generation, cmd_id);
        }
    }
}

/// Stamp worker-send focus evidence: the main-thread frontmost legs plus the
/// owner's bounded selected-oracle read (`sys_focus`) over the `ax_focus`
/// slot when the owner read succeeded. The tile controller never supplies
/// the AX leg (the main thread performs no AX reads), so live the owner
/// truth wins whenever present. An absent owner leg keeps the stamped
/// evidence untouched (legacy/manual fixtures attest their own legs); it
/// never invents a read. Staging equality ignores evidence (and `sys_focus`),
/// so a fresh stamp never manufactures a republish.
pub(crate) fn stamp_owner_focus(
    snapshot: &mut ScopedBackendSnapshot,
    evidence: Option<FocusEvidence>,
) {
    snapshot.focus_evidence = evidence;
    if let (Some(stamped), Some(sys)) = (snapshot.focus_evidence.as_mut(), snapshot.sys_focus) {
        stamped.ax_focus = Some(sys);
    }
}

/// Stage one fresh scoped snapshot against the last SENT state and the
/// retained pending state. Same exactly-one-outcome contract as
/// [`stage_latest`]: an equal baseline clears stale pending unless this
/// read owes a report carrying frame attempt feedback. Equality ignores focus
/// evidence (stamped per send) so evidence refresh alone never republishes.
fn stage_scoped(
    last: Option<&ScopedBackendSnapshot>,
    pending: &mut Option<ScopedBackendSnapshot>,
    snapshot: ScopedBackendSnapshot,
    feedback_owed: bool,
) {
    if !feedback_owed
        && last.is_some_and(|prev| crate::runtime_observe::scoped_snapshots_equal(prev, &snapshot))
    {
        *pending = None;
        return;
    }
    *pending = Some(snapshot);
}

/// Stage one owner-scoped snapshot for `pid`/`generation`: stamp focus
/// evidence, then drop the dedup baseline only when the exact last
/// publication's sequence is the one the engine marked refused
/// (`rejected_seq`) under a live native context. Extracted from the
/// worker loop so the refusal/republish contract is testable offline.
pub(crate) fn stage_owner_scoped_observation(
    shared: &Arc<Mutex<Shared>>,
    pid: u32,
    generation: u64,
    last: &Option<(u64, ScopedBackendSnapshot)>,
    pending: &mut Option<ScopedBackendSnapshot>,
    mut snapshot: ScopedBackendSnapshot,
    feedback_owed: bool,
) {
    let guard = lock_shared(shared);
    stamp_owner_focus(&mut snapshot, guard.focus_evidence.clone());
    // Only the exact last publication can lose its dedup baseline.
    // Stage fresh facts, not the rejected snapshot.
    let baseline = last.as_ref().and_then(|(seq, previous)| {
        let rejected = guard.native_context.is_some()
            && guard
                .apps
                .get(&pid)
                .is_some_and(|app| app.generation == generation && app.rejected_seq == Some(*seq));
        (!rejected).then_some(previous)
    });
    drop(guard);
    stage_scoped(baseline, pending, snapshot, feedback_owed);
}

fn stage_worker_observation(
    last: &Option<BackendSnapshot>,
    pending: &mut PendingObservation,
    snapshot: BackendSnapshot,
    feedback_owed: bool,
) {
    if feedback_owed {
        pending.set(snapshot);
    } else {
        stage_latest(last, pending, snapshot);
    }
}

fn has_frame_feedback(completions: &[EngineJob]) -> bool {
    completions.iter().any(is_real_frame_result)
}

fn note_observation_failure(
    shared: &Arc<Mutex<Shared>>,
    pid: u32,
    generation: u64,
    seq: u64,
    reason: &str,
) {
    // Failure preserves retained engine state: nothing is published, the
    // last good observation stands, and the failure is counted. The outcome
    // is the sanitized reason token (allowlisted OS names only), so the why
    // is preserved without leaking arbitrary backend strings; an error is
    // never an empty observation.
    let token = sanitize_backend_reason(reason);
    lock_shared(shared).diagnostics.observation_failures += 1;
    emit(shared, pid, generation, seq, "observation", token, 0);
}

/// Per-app AX worker: creates the backend inside this owning thread,
/// reports its own `Launch` to the engine once the backend exists (so backend
/// readiness can never stall the spawner), publishes a startup observation,
/// then multiplexes autonomous backend observations, latest-wins frame
/// commands, and post-apply readbacks. Never touches the core. A panic
/// here is supervision evidence, never a clean outcome.
///
/// Observation rules: unchanged snapshots are skipped (no busy feedback when
/// native clamps or refuses); failures preserve retained state; a saturated
/// inbox retains the latest snapshot for retry instead of dropping the final
/// state. Readbacks merge the last known focus so a focus-blind frame read
/// never clears observed focus truth.
///
/// Command fence: NO command from a taken batch starts once stop is set or
/// a newer desired set supersedes the batch — including the first command.
/// Calls already inside the backend may finish (taken is not inflight), but
/// nothing taken-but-unstarted begins after the fence.
/// Outcome of the worker-side same-app intervention check for one
/// arrival-bound deferred selection focus command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PriorFocusGate {
    /// The agreed selected focus already names the target: satisfied, no
    /// dispatch needed.
    Satisfied,
    /// The agreed selected focus still names the bind-time prior: the user
    /// did not move since the select dispatched; the focus write proceeds.
    Proceed,
    /// The agreed selected focus names a third window: the user focused
    /// elsewhere after the select — drop instead of fighting newer input.
    Moved,
    /// The agreed selected focus is unreadable or unparsable: arrival is
    /// unproven at dispatch — drop instead of dispatching blind.
    Unproven,
}

/// Gate one deferred selection focus dispatch against the worker's fresh
/// agreed selected focus (`None` = unreadable). The bind-time prior is the
/// engine-observed focus at select dispatch; the target is the
/// core-correlated remembered window. Only `Proceed` actuates: `Satisfied`
/// skips a pointless write, anything else drops counted. Pure over plain
/// data so offline tests prove the matrix without live AX.
pub(crate) fn gate_deferred_focus(
    target_pid: u32,
    target_wid: u32,
    prior: &str,
    current: Option<(u32, Option<u32>)>,
) -> PriorFocusGate {
    let Some((current_pid, current_wid)) = current else {
        return PriorFocusGate::Unproven;
    };
    if current_wid == Some(target_wid) && current_pid == target_pid {
        return PriorFocusGate::Satisfied;
    }
    match (parse_window_id(prior), current_wid) {
        (Some(prior_pair), Some(wid)) if prior_pair == (current_pid, wid) => {
            PriorFocusGate::Proceed
        }
        (Some(_), _) => PriorFocusGate::Moved,
        (None, _) => PriorFocusGate::Unproven,
    }
}

/// Owner-thread arrival capture for frozen members, as a pure function over
/// already-read legs so tests exercise the production mapping with scripted
/// backends: the caller (always the owning worker) samples the invalidation
/// watermark and the cell generation around its own
/// [`AxBackend::capture_brackets`] batch and passes the samples in. A moved
/// watermark/generation — or disagreeing before/after legs — marks every
/// row `invalidated` (proof withholds, never dispatches on it). Unreadable
/// legs omit the member (no capture: absence defers downstream, never a
/// guessed home or frame). Only members owned by `pid` are considered; other
/// PIDs' owners capture their own. The original read watermark is retained
/// verbatim (never rebased): the evidence-only notification never bumps the
/// clock, so a newer watermark after stale reads is never assigned.
///
/// Identity: a read attests its window only through the backend's
/// owner join (`owner_pid`): a read naming another pid — or none — omits the
/// member, never a reused wid. `lifetime_matched` is `Some(true)` exactly on
/// that join (the generation pin is the caller's own live lifetime); it is
/// never hardcoded over unattested reads.
#[allow(clippy::too_many_arguments)]
pub(crate) fn capture_member_brackets(
    reads: &[BracketRead],
    members: &[AfterShownMember],
    pid: u32,
    generation: u64,
    revision: u64,
    obs_before: u64,
    obs_after: u64,
    gen_before: u64,
    gen_after: u64,
    focus_id: &str,
    issued_revision: u64,
    adapter_incarnation: &str,
    core_generation: &str,
) -> Vec<ArrivalCapture> {
    let batch_invalidated = obs_before != obs_after || gen_before != gen_after;
    let mut out = Vec::new();
    for member in members {
        let Some((mpid, mwid)) = parse_window_id(&member.win.0) else {
            continue;
        };
        if mpid != pid {
            continue;
        }
        let Some(read) = reads.iter().find(|r| r.wid == mwid) else {
            continue;
        };
        // Lifetime join first: the backend must attest this window still
        // belongs to this owner around the home/frame legs. Visibility legs
        // alone can never attest a reused wid.
        if read.owner_pid != Some(pid) {
            continue;
        }
        let (Some(before_min), Some(before_hidden), Some(after_min), Some(after_hidden)) = (
            read.before_minimized,
            read.before_hidden,
            read.after_minimized,
            read.after_hidden,
        ) else {
            continue;
        };
        let shown_before = !before_min && !before_hidden;
        let shown_after = !after_min && !after_hidden;
        let sample = |shown: bool, minimized: bool, hidden: bool| VisibilitySample {
            obs: obs_after,
            lifetime_matched: Some(true),
            visibility: tiler_core::world_report::VisibilityFact {
                visible: Some(shown),
                suppression_owned: Some(false),
            },
            minimized: Some(minimized),
            host_hidden: Some(hidden),
        };
        let frame = read.frame.and_then(|(x, y, w, h)| {
            if w > 0 && h > 0 {
                Some(tiler_core::geometry::Rect { x, y, w, h })
            } else {
                None
            }
        });
        out.push(ArrivalCapture {
            win: member.win.0.clone(),
            pid,
            generation,
            revision,
            obs: obs_after,
            context_generation: gen_after,
            focus_id: focus_id.to_owned(),
            issued_revision,
            adapter_incarnation: adapter_incarnation.to_owned(),
            core_generation: core_generation.to_owned(),
            before: sample(shown_before, before_min, before_hidden),
            home_sid: if read.spaces.len() == 1 {
                Some(read.spaces[0])
            } else {
                None
            },
            frame,
            after: sample(shown_after, after_min, after_hidden),
            invalidated: batch_invalidated
                || before_min != after_min
                || before_hidden != after_hidden,
        });
    }
    out
}
/// Whether this owner owes a capture for the current pending intent: a
/// pending selection intent exists with at least one frozen member owned by
/// `pid`, and the worker has not yet attempted a capture for exactly this
/// immutable request tuple plus watermark, topology revision, context
/// generation, and app generation. Pure over shared snapshots so the
/// multiplex pump calls it at existing triggers with no polling timer, no
/// retry, and no new work ids.
pub(crate) fn arrival_capture_due(
    pending: Option<(String, u64, String, String)>,
    owned_members: usize,
    obs: u64,
    revision: u64,
    context_generation: u64,
    generation: u64,
    last_attempt: &Option<ArrivalCaptureKey>,
) -> Option<ArrivalCaptureKey> {
    let (focus_id, issued_revision, adapter_incarnation, core_generation) = pending?;
    if owned_members == 0 {
        return None;
    }
    let key = (
        focus_id,
        issued_revision,
        adapter_incarnation,
        core_generation,
        obs,
        revision,
        context_generation,
        generation,
    );
    if last_attempt.as_ref() == Some(&key) {
        return None;
    }
    Some(key)
}
/// Service at most one pending detached-membership request on THIS owning
/// worker thread: the same thread that owns the exact retained AX anchor
/// performs one read-only [`AxBackend::read_retained_membership`] proof for
/// the requested wid, so the reply carries the real owner lifetime, anchor
/// identity, fresh CG geometry, and SLS membership without consulting the
/// app's current `AXWindows` listing (an off-Space fullscreen member is
/// absent from it). Never a bare pid/wid guess. Read-only: no setter, no
/// clock bump, no retry, no new work id. A request naming another generation
/// is answered without any native read (the waiter refuses); an
/// unreadable/refused proof is answered as `None` and the waiter refuses.
/// Returns whether a request was serviced.
pub(crate) fn serve_membership_probe(
    backend: &mut dyn AxBackend,
    generation: u64,
    slot: &crate::detached_membership::MembershipProbeSlot,
) -> bool {
    let Some(request) = slot.take() else {
        return false;
    };
    if request.generation != generation {
        // Wrong lifetime: answer with our generation and no read so the
        // waiter fails closed immediately instead of timing out.
        slot.complete(request, generation, None);
        return true;
    }
    let read = backend.read_retained_membership(request.wid);
    slot.complete(request, generation, read);
    true
}

/// Owner-side capture for the current pending intent: one ordered bracket
/// batch for the frozen members owned by `pid`, mapped with the sampled
/// watermark/cell generations, sent as one evidence-only
/// [`EngineJob::ArrivalCaptureReady`] notification. Never bumps the shared
/// clock (the rows carry the fixed sampled watermark). Bounded: at most the
/// frozen owned members, once per immutable request tuple plus watermark,
/// topology revision, context generation, and app generation — the caller
/// records `last_attempt` BEFORE the native read/enqueue so unreadable
/// legs, empty captures, moved watermarks, and a full queue never retry on
/// a later multiplex. A moved watermark/revision/context around the read
/// rejects without rebasing to the newly sampled stamp. Capture with no
/// owned members skips without recording. Returns true when a notification
/// was enqueued.
#[allow(clippy::too_many_arguments)]
pub(crate) fn maybe_send_arrival_capture(
    backend: &mut dyn AxBackend,
    pid: u32,
    generation: u64,
    shared: &Arc<Mutex<Shared>>,
    cell: &NativeContextCell,
    inbox: &Arc<Inbox>,
    last_attempt: &mut Option<ArrivalCaptureKey>,
) -> bool {
    let (focus_id, issued_revision, adapter_incarnation, core_generation, members): (
        String,
        u64,
        String,
        String,
        Vec<AfterShownMember>,
    ) = {
        let guard = lock_shared(shared);
        match guard.selection_focus_pending.as_ref() {
            Some(pending) => (
                pending.focus_id.clone(),
                pending.issued_revision,
                pending.adapter_incarnation.clone(),
                pending.core_generation.clone(),
                pending
                    .after_shown
                    .members
                    .iter()
                    .filter(|m| parse_window_id(&m.win.0).is_some_and(|(mpid, _)| mpid == pid))
                    .cloned()
                    .collect(),
            ),
            None => return false,
        }
    };
    if members.is_empty() {
        return false;
    }
    let clock = lock_shared(shared).clock.clone();
    let obs_before = clock.get();
    let revision_before = lock_shared(shared).topology_revision;
    let (_, gen_before) = cell.load_versioned();
    let due_key = arrival_capture_due(
        Some((
            focus_id.clone(),
            issued_revision,
            adapter_incarnation.clone(),
            core_generation.clone(),
        )),
        members.len(),
        obs_before,
        revision_before,
        gen_before,
        generation,
        last_attempt,
    );
    let Some(key) = due_key else {
        return false;
    };
    // Last-attempt record BEFORE the native read/enqueue: empty reads,
    // moved stamps, and a full queue never retry on a later multiplex.
    // Only a legitimate request/invalidation/context/lifetime change (a new
    // key) allows one fresh attempt.
    *last_attempt = Some(key.clone());
    let wids: Vec<u32> = members
        .iter()
        .filter_map(|m| parse_window_id(&m.win.0).map(|(_, wid)| wid))
        .collect();
    let reads = backend.capture_brackets(&wids);
    let (_, gen_after) = cell.load_versioned();
    let obs_after = clock.get();
    let revision_after = lock_shared(shared).topology_revision;
    if obs_after != obs_before || revision_after != revision_before || gen_after != gen_before {
        // Stamp moved around the read: reject as attempted without
        // rebasing to the newly sampled stamp.
        return false;
    }
    let captures = capture_member_brackets(
        &reads,
        &members,
        pid,
        generation,
        revision_before,
        obs_before,
        obs_after,
        gen_before,
        gen_after,
        &focus_id,
        issued_revision,
        &adapter_incarnation,
        &core_generation,
    );
    if captures.is_empty() {
        return false;
    }
    let job = EngineJob::ArrivalCaptureReady {
        pid,
        generation,
        focus_id: focus_id.clone(),
        issued_revision,
        adapter_incarnation: adapter_incarnation.clone(),
        core_generation: core_generation.clone(),
        obs: obs_before,
        revision: revision_before,
        context_generation: gen_before,
        captures,
    };
    if inbox.try_send_data(job) {
        emit(shared, pid, generation, 0, "arrival", "capture-sent", 1);
        true
    } else {
        lock_shared(shared).diagnostics.result_dropped_full += 1;
        emit(
            shared,
            pid,
            generation,
            0,
            "arrival",
            "queue-full-dropped",
            1,
        );
        false
    }
}

/// Owner-thread arrival rows for one close-focus result: every actually
/// proven frozen member row (all PIDs, not just the dispatching owner),
/// built from the retained captures the engine validated as current plus a
/// fresh target-owner bracket batch when this owner's rows are missing or
/// stale. Facts only — the core settles from the rows with genuine
/// brackets/watermarks. `None`/empty (no `afterShown`, moved watermark,
/// stale tuple, unattested owner, unmappable native home, unreadable legs)
/// omits rows, never fabricates them; a partial set stays partial. Called
/// on the SAME owner thread that dispatches. Returns the rows plus the
/// agreed watermark: the caller withholds the rows when the watermark moved
/// after the dispatch.
///
/// The native home output comes from the observed native domain for the
/// captured Space (revision-fenced live lookup), never from the frozen
/// member row: a home whose Space has no live domain omits the row. The
/// capture's singleton home must equal the release-stamped expected SID
/// and the live domain for that Space must be current, readable, and
/// output-identical to the frozen member scope: a replacement capture on
/// another Space — or a domain that moved output — under the same
/// obs/cell stamp omits the row so the owner gate defers.
pub(crate) fn close_arrival_brackets(
    backend: &mut dyn AxBackend,
    close: &crate::runtime_types::CloseFocusBinding,
    pid: u32,
    generation: u64,
    shared: &Arc<Mutex<Shared>>,
    revision: u64,
) -> (Vec<ArrivalBracket>, u64) {
    let Some(after) = close.after_shown.as_ref() else {
        return (Vec::new(), lock_shared(shared).clock.get());
    };
    let live_obs = lock_shared(shared).clock.get();
    // Fresh target-owner bracket batch when this owner's retained rows are
    // missing or stale: one ordered read around the dispatch (facts only).
    // Other PIDs' rows come from the retained captures only — this thread
    // never reads another owner's windows.
    let owned_members: Vec<AfterShownMember> = after
        .members
        .iter()
        .filter(|m| parse_window_id(&m.win.0).is_some_and(|(mpid, _)| mpid == pid))
        .cloned()
        .collect();
    let owned_current = {
        let guard = lock_shared(shared);
        !owned_members.is_empty()
            && owned_members.iter().all(|m| {
                guard.arrival_captures.get(&m.win.0).is_some_and(|cap| {
                    crate::world_dispatch::arrival_capture_current(
                        &guard,
                        cap,
                        &close.close_id,
                        close.issued_revision,
                        &close.adapter_incarnation,
                        &close.core_generation,
                    ) && cap.obs == live_obs
                })
            })
    };
    // Selection-proof path (a frozen stamp rides the binding): never take
    // fresh reads here — only retained captures already validated under the
    // frozen proof stamp prove the rows. Unvalidated fresh rows must not
    // replace them when current facts or homes differ; a missing or stale
    // retained row omits the member below so the owner gate defers.
    let stamped = close.proven_stamp.is_some() && close.after_shown.is_some();
    let fresh: Vec<ArrivalCapture> = if stamped || owned_members.is_empty() || owned_current {
        Vec::new()
    } else {
        let wids: Vec<u32> = owned_members
            .iter()
            .filter_map(|m| parse_window_id(&m.win.0).map(|(_, wid)| wid))
            .collect();
        let clock = lock_shared(shared).clock.clone();
        let cell = lock_shared(shared).native_cell.clone();
        let obs_before = clock.get();
        let (_, gen_before) = cell.load_versioned();
        let reads = backend.capture_brackets(&wids);
        let (_, gen_after) = cell.load_versioned();
        let obs_after = clock.get();
        capture_member_brackets(
            &reads,
            &owned_members,
            pid,
            generation,
            revision,
            obs_before,
            obs_after,
            gen_before,
            gen_after,
            &close.close_id,
            close.issued_revision,
            &close.adapter_incarnation,
            &close.core_generation,
        )
    };
    let guard = lock_shared(shared);
    let now = guard.clock.get();
    if now != live_obs {
        return (Vec::new(), now);
    }
    let mut out = Vec::new();
    for member in &after.members {
        let cap = fresh
            .iter()
            .find(|c| c.win == member.win.0)
            .or_else(|| guard.arrival_captures.get(&member.win.0));
        let Some(cap) = cap else {
            continue;
        };
        if !crate::world_dispatch::arrival_capture_current(
            &guard,
            cap,
            &close.close_id,
            close.issued_revision,
            &close.adapter_incarnation,
            &close.core_generation,
        ) || cap.obs != now
            || close
                .after_shown
                .as_ref()
                .is_some_and(|after| cap.obs < after.obs)
        {
            continue;
        }
        // Genuine brackets: before/after equality already enforced at
        // capture (`invalidated`), visibility must be shown both legs.
        if cap.invalidated {
            continue;
        }
        let visible = |s: &VisibilitySample| {
            s.visibility.visible == Some(true) && s.lifetime_matched == Some(true)
        };
        if !visible(&cap.before) || !visible(&cap.after) {
            continue;
        }
        let Some(home_sid) = cap.home_sid else {
            continue;
        };
        // Stamped expected-SID recheck (replacement-capture guard): the
        // capture's singleton home must equal the release-stamped expected
        // Space verbatim. A replacement capture naming another Space under
        // the same obs/cell stamp omits the row so the owner gate defers —
        // never a cross-Space dispatch. `None` (bindings predating the
        // stamp, never selection releases) omits: no expected proof, no row.
        let Some(expected_sid) = close.expected_sid else {
            continue;
        };
        if home_sid != expected_sid {
            continue;
        }
        // A readable live frame is necessary; its value need not equal
        // a requested frame (a client may clamp it).
        if cap.frame.is_none() {
            continue;
        }
        let Some(native) = tiler_core::ids::NativeWorkspaceId::parse(
            crate::topology::workspace_key(home_sid).as_str(),
        ) else {
            continue;
        };
        let home_output = match guard.native_context.clone() {
            Some(ctx) if ctx.revision == revision => ctx
                .domains
                .iter()
                .find(|d| d.space == home_sid)
                .filter(|d| d.output.0 == member.out.0 && d.current && d.readable)
                .map(|d| d.output.clone()),
            _ => None,
        };
        let Some(home_output) = home_output else {
            continue;
        };
        out.push(ArrivalBracket {
            window: member.win.clone(),
            obs: cap.obs,
            before: cap.before,
            location: ArrivalLocation::Native {
                home: Some(tiler_core::world_report::WorkspaceRef::Native {
                    output: home_output,
                    workspace: native,
                }),
            },
            frame: cap.frame,
            after: cap.after,
        });
    }
    (out, now)
}
/// Owner close-focus route as a callable unit returning the raw
/// `CloseFocusResult` job. Production `app_worker_main` calls this on the
/// SAME owner thread then sends the returned job once on the data lane.
/// Tests call it directly with a scripted fake backend so the counted
/// `dispatch_focus` mock call is exercised, never just the slot take. All
/// fences, diagnostics, and emissions mirror the inlined worker path.
pub(crate) fn handle_close_focus_command(
    backend: &mut dyn AxBackend,
    cmd: &FocusCommand,
    close: &CloseFocusBinding,
    pid: u32,
    generation: u64,
    current_revision: u64,
    shared: &Arc<Mutex<Shared>>,
) -> EngineJob {
    let fresh: Option<(u32, Option<u32>)> = backend.selected_focus_evidence();
    let build = |disposition: FocusDisposition,
                 pre: Option<WindowId>,
                 post: Option<WindowId>,
                 foreground_proven: bool,
                 arrival: Vec<ArrivalBracket>,
                 attempt_ms: u64| {
        crate::diag_cause::emit_focus_feedback(
            pid,
            cmd.request_id,
            &close.close_id,
            close.target.0.as_str(),
            disposition,
            pre.as_ref().map(|w| w.0.as_str()),
            post.as_ref().map(|w| w.0.as_str()),
            foreground_proven,
            attempt_ms,
        );
        EngineJob::CloseFocusResult {
            pid,
            generation,
            cmd_id: cmd.request_id,
            close_id: close.close_id.clone(),
            target: close.target.clone(),
            issued_rev: close.issued_revision,
            adapter_incarnation: close.adapter_incarnation.clone(),
            core_generation: close.core_generation.clone(),
            disposition,
            pre,
            post,
            foreground_proven,
            arrival,
            attempt_ms,
        }
    };
    match fence_focus_command(cmd, pid, generation, current_revision) {
        FocusFence::Stale => {
            lock_shared(shared).diagnostics.stale_dropped += 1;
            emit(
                shared,
                pid,
                generation,
                cmd.request_id,
                "focus",
                "stale-rejected",
                0,
            );
            build(
                FocusDisposition::NotCalled {
                    reason: FocusNoCallReason::IdentityStale,
                },
                None,
                None,
                false,
                Vec::new(),
                0,
            )
        }
        FocusFence::Superseded => {
            lock_shared(shared).diagnostics.stale_dropped += 1;
            emit(
                shared,
                pid,
                generation,
                cmd.request_id,
                "focus",
                "revision-superseded",
                0,
            );
            build(
                FocusDisposition::NotCalled {
                    reason: FocusNoCallReason::Superseded,
                },
                None,
                None,
                false,
                Vec::new(),
                0,
            )
        }
        FocusFence::Dispatch => {
            if !close_focus_is_current(
                shared,
                &close.adapter_incarnation,
                &close.core_generation,
                &close.close_id,
                close.issued_revision,
            ) {
                lock_shared(shared).diagnostics.stale_dropped += 1;
                emit(
                    shared,
                    pid,
                    generation,
                    cmd.request_id,
                    "focus",
                    "superseded",
                    0,
                );
                return build(
                    FocusDisposition::NotCalled {
                        reason: FocusNoCallReason::Superseded,
                    },
                    None,
                    None,
                    false,
                    Vec::new(),
                    0,
                );
            }
            match gate_close_baseline(
                close.fallback_known,
                close.fallback_pre.as_ref(),
                close.fallback_frontmost,
                fresh,
                &close.target,
            ) {
                CloseBaselineGate::AlreadyTarget => {
                    emit(
                        shared,
                        pid,
                        generation,
                        cmd.request_id,
                        "focus",
                        "already-satisfied",
                        0,
                    );
                    let proven = Some(close.target.clone());
                    build(
                        FocusDisposition::NotCalled {
                            reason: FocusNoCallReason::NoReason,
                        },
                        proven.clone(),
                        proven,
                        true,
                        Vec::new(),
                        0,
                    )
                }
                CloseBaselineGate::Changed { fresh } => {
                    lock_shared(shared).diagnostics.stale_dropped += 1;
                    emit(
                        shared,
                        pid,
                        generation,
                        cmd.request_id,
                        "focus",
                        "superseded-observed",
                        1,
                    );
                    let foreground_proven = fresh.is_some();
                    build(
                        FocusDisposition::NotCalled {
                            reason: FocusNoCallReason::ForegroundChanged,
                        },
                        close.fallback_pre.clone(),
                        fresh,
                        foreground_proven,
                        Vec::new(),
                        0,
                    )
                }
                CloseBaselineGate::Unproven => {
                    lock_shared(shared).diagnostics.stale_dropped += 1;
                    emit(
                        shared,
                        pid,
                        generation,
                        cmd.request_id,
                        "focus",
                        "unproven-read",
                        1,
                    );
                    build(
                        FocusDisposition::NotCalled {
                            reason: FocusNoCallReason::ForegroundUnproven,
                        },
                        close.fallback_pre.clone(),
                        None,
                        false,
                        Vec::new(),
                        0,
                    )
                }
                CloseBaselineGate::Proceed { pre } => {
                    // Selection-proof owner gate (frozen intent only): when
                    // the binding carries the frozen arrival set, the setter
                    // fires only on current complete rows — one row per frozen
                    // member (each with current/actual observed home, frame,
                    // visibility, lifetime, and watermark) with the original
                    // stamp still live immediately before the setter. Anything
                    // else returns the internal deferral (never a terminal
                    // no-call, never feedback): the pending intent stays
                    // bound for evidence refresh. Bare closes (`afterShown`
                    // none) dispatch unchanged; any `afterShown` binding
                    // without a live stamp defers.
                    let after_shown = close.after_shown.as_ref().cloned();
                    // Owner-thread arrival brackets for the frozen members:
                    // one ordered bracket batch around the dispatch (facts
                    // only; the core settles from the rows). Read BEFORE the
                    // dispatch; the watermark recheck below withholds rows
                    // that a concurrent invalidation moved mid-dispatch.
                    let (rows, rows_obs) = close_arrival_brackets(
                        backend,
                        close,
                        pid,
                        generation,
                        shared,
                        current_revision,
                    );
                    if let Some(after) = after_shown {
                        let gate_ok = match close.proven_stamp.as_ref() {
                            Some(stamp) => {
                                rows.len() == after.members.len() && {
                                    let guard = lock_shared(shared);
                                    crate::world_dispatch::proven_stamp_live(&guard, stamp)
                                        && guard.clock.get() == rows_obs
                                }
                            }
                            None => false,
                        };
                        if !gate_ok {
                            emit(
                                shared,
                                pid,
                                generation,
                                cmd.request_id,
                                "focus",
                                "deferred-proof",
                                0,
                            );
                            return EngineJob::SelectionFocusDeferred {
                                pid,
                                generation,
                                focus_id: close.close_id.clone(),
                                issued_revision: close.issued_revision,
                                adapter_incarnation: close.adapter_incarnation.clone(),
                                core_generation: close.core_generation.clone(),
                                cmd_id: cmd.request_id,
                                target: close.target.clone(),
                            };
                        }
                    }
                    emit(
                        shared,
                        pid,
                        generation,
                        cmd.request_id,
                        "focus",
                        "dispatched",
                        0,
                    );
                    // Scope this dispatch's native window: drop any idle
                    // periodic accumulation so it is never billed to this
                    // focus attempt.
                    crate::stage_timing::reset_native_agg();
                    let focus_clock = crate::stage_timing::PhaseClock::start();
                    let completion = backend.dispatch_focus(cmd);
                    if crate::stage_timing::enabled() {
                        crate::stage_timing::record_for(
                            shared,
                            pid,
                            generation,
                            cmd.request_id,
                            crate::stage_timing::stage::FOCUS_APPLY,
                            crate::stage_timing::completion_token(&completion),
                            focus_clock.elapsed(),
                        );
                        crate::stage_timing::flush_native_agg(
                            shared,
                            pid,
                            generation,
                            cmd.request_id,
                        );
                    }
                    let disposition = close_completion_disposition(&completion);
                    let attempt_ms = close_attempt_ms(&completion);
                    crate::diag_cause::emit_focus_done(pid, cmd.request_id, &completion);
                    let post =
                        backend
                            .selected_focus_evidence()
                            .and_then(|(fresh_pid, fresh_wid)| {
                                fresh_wid.map(|wid| WindowId(window_id(fresh_pid, wid)))
                            });
                    let foreground_proven = post.is_some();
                    let arrival = if lock_shared(shared).clock.get() == rows_obs {
                        rows
                    } else {
                        Vec::new()
                    };
                    build(
                        disposition,
                        pre,
                        post,
                        foreground_proven,
                        arrival,
                        attempt_ms,
                    )
                }
            }
        }
    }
}

/// Release one never-started explicit placement's spend (worker half): the
/// token still owes its first attempt if a later accepted reply republishes
/// it eligible. Control admission - a release must never be dropped. Never
/// called after the backend call: that attempt is owed to the core.
fn release_cancelled_frame_op(
    inbox: &Inbox,
    shared: &Arc<Mutex<Shared>>,
    pid: u32,
    generation: u64,
    cmd: &crate::runtime_types::FrameCommand,
) {
    let Some(operation) = cmd.operation.clone() else {
        return;
    };
    lock_shared(shared).diagnostics.frames_op_withdrawn += 1;
    emit(
        shared,
        pid,
        generation,
        cmd.cmd_id,
        "frame",
        "op-withdrawn",
        0,
    );
    let _ = inbox.send_control(EngineJob::FrameOpReleased {
        pid,
        generation,
        cmd_id: cmd.cmd_id,
        operation,
    });
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn app_worker_main(
    pid: u32,
    generation: u64,
    factory: Arc<dyn AxBackendFactory>,
    frames: Arc<FrameSlot>,
    focus: Arc<FocusSlot>,
    membership: Arc<crate::detached_membership::MembershipProbeSlot>,
    inbox: Arc<Inbox>,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    ready: Arc<Mutex<Option<Result<(), crate::runtime_types::WorkerStartupFailure>>>>,
) -> WorkerExit {
    // Install the owner park first: the AX observer must be created with
    // this signal so a notification landing during startup is never lost.
    let park = match WorkerPark::install() {
        Ok(park) => park,
        Err(reason) => {
            membership.stop();
            *ready.lock().unwrap_or_else(|poison| poison.into_inner()) =
                Some(Err(crate::runtime_types::WorkerStartupFailure {
                    kind: crate::runtime_types::WorkerStartupFailureKind::Temporary,
                    reason,
                }));
            return WorkerExit::Clean;
        }
    };
    let wake = park.signal();
    frames.attach_runloop_wake(wake.clone());
    focus.attach_runloop_wake(wake.clone());
    membership.attach_runloop_wake(wake.clone());
    // Context/frontmost/reread publications can target this worker from the
    // first startup instant; the guard removes it on every exit path.
    let _wake_registration = lock_shared(&shared).native_cell.attach_worker(wake.clone());
    let mut backend = match factory.create_for_worker(pid) {
        Ok(backend) => backend,
        Err(failure) => {
            membership.stop();
            *ready.lock().unwrap_or_else(|poison| poison.into_inner()) = Some(Err(failure));
            return WorkerExit::Clean;
        }
    };
    backend.attach_worker_wake(wake);
    // Backend exists: queue admission before marking ready, so `Ready`
    // implies the engine `Launch` is already in the control lane. Dropped on
    // a stopped runtime (the entry is gone; the engine rejects it as stale).
    // The readiness lock is held across the (nonblocking) enqueue so the
    // converse also holds: anything the engine does with this `Launch`
    // (such as logging its registration) happens after a reader of
    // `worker_ready` can only observe `Ready`.
    {
        let mut ready = ready.lock().unwrap_or_else(|poison| poison.into_inner());
        let _ = inbox.send_control(EngineJob::Launch { pid, generation });
        *ready = Some(Ok(()));
    }
    // A stop that raced creation must not begin AX work: readiness was
    // already reported, so fall through to honest teardown instead.
    if stop.load(Ordering::SeqCst) || frames.is_stopped() {
        let reason = match (stop.load(Ordering::SeqCst), frames.is_stopped()) {
            (true, true) => "stop-and-frames",
            (true, false) => "stop",
            (false, true) => "frames-stopped",
            (false, false) => "unreachable",
        };
        frames.note_drain(WorkerDrainMark::terminal(
            generation,
            frames.current_rev(),
            0,
            false,
        ));
        membership.stop();
        return teardown_worker(&mut backend, &shared, pid, generation, 0, reason);
    }
    let native_mode = matches!(
        lock_shared(&shared).config.topology_mode,
        TopologyMode::Native
    );
    let mut seq: u64 = 0;
    let mut last: Option<BackendSnapshot> = None;
    let mut pending = PendingObservation::new();
    let mut last_scoped: Option<(u64, ScopedBackendSnapshot)> = None;
    let stage_owner_scoped = |last: &Option<(u64, ScopedBackendSnapshot)>,
                              pending: &mut Option<ScopedBackendSnapshot>,
                              snapshot: ScopedBackendSnapshot,
                              feedback_owed| {
        stage_owner_scoped_observation(
            &shared,
            pid,
            generation,
            last,
            pending,
            snapshot,
            feedback_owed,
        );
    };
    let mut pending_scoped: Option<ScopedBackendSnapshot> = None;
    // Worker-to-engine inbox send attempts so far (observations plus frame
    // and focus completions, including queue-full drops, which can never
    // arrive late). The settlement mark pairs this count with the drain
    // watermark so a test fence can prove every attempt predating a mark is
    // either engine-processed or dropped.
    let mut sends_attempted: u64 = 0;
    let mut completed_frames = Vec::new();
    let feedback_capacity = inbox.frame_feedback_capacity();
    // Slot revision drained through: taking a batch drains everything at or
    // below its revision (older untaken batches are superseded, never
    // actuated later); quiet passes drain through the observed current
    // revision. Teardown freezes the slot, draining it by definition.
    let mut drained: u64 = 0;
    let mut focus_hint: Option<u32> = None;
    // Last arrival-capture attempt this owner already made: one bounded
    // evidence-only attempt per immutable request tuple plus watermark,
    // topology revision, context generation, and app generation, never a
    // polling timer or retry.
    let mut last_capture_sent: Option<ArrivalCaptureKey> = None;
    // Seen frontmost for the change-triggered refresh below: initialized to
    // the currently published value so worker start alone never re-reads.
    let mut seen_frontmost = lock_shared(&shared)
        .focus_evidence
        .as_ref()
        .and_then(|evidence| evidence.frontmost_pid);
    // Bind the current native context before any scoped read so effects
    // fence against a current revision from the first call on.
    let bind_context = |backend: &mut Box<dyn AxBackend>, shared: &Arc<Mutex<Shared>>| {
        let guard = lock_shared(shared);
        let cell = guard.native_cell.clone();
        let frontmost = guard.focus_evidence.as_ref().and_then(|evidence| {
            evidence
                .frontmost_pid
                .map(|pid| (pid, evidence.frontmost_bundle.clone()))
        });
        drop(guard);
        let hook = crate::runtime_backend::EffectHook {
            cell,
            stop: stop.clone(),
            frames: frames.clone(),
            frontmost,
            generation,
        };
        backend.bind_effect_hook(&hook);
    };
    // Startup observation: the first truth the engine ever sees for this
    // lifetime. A failure publishes nothing (retained state starts empty
    // and stays empty until a good read); it never publishes an empty list
    // in place of the failure.
    if native_mode {
        bind_context(&mut backend, &shared);
        match backend.snapshot_scoped() {
            Ok(snapshot) => {
                let mut snapshot = snapshot;
                stamp_owner_focus(&mut snapshot, lock_shared(&shared).focus_evidence.clone());
                seq += 1;
                sends_attempted += 1;
                if send_observation_scoped(
                    &inbox,
                    &shared,
                    pid,
                    generation,
                    seq,
                    &snapshot,
                    &mut completed_frames,
                ) {
                    focus_hint = snapshot.focused_wid;
                    last_scoped = Some((seq, snapshot));
                } else {
                    pending_scoped = Some(snapshot);
                }
            }
            Err(reason) => note_observation_failure(&shared, pid, generation, seq + 1, &reason),
        }
    } else {
        match backend.snapshot() {
            Ok(windows) => {
                let snapshot = BackendSnapshot {
                    windows,
                    focused_wid: None,
                };
                seq += 1;
                sends_attempted += 1;
                if send_observation(
                    &inbox,
                    &shared,
                    pid,
                    generation,
                    seq,
                    &snapshot,
                    &mut completed_frames,
                ) {
                    last = Some(snapshot);
                } else {
                    pending.set(snapshot);
                }
            }
            Err(reason) => note_observation_failure(&shared, pid, generation, seq + 1, &reason),
        }
    }
    loop {
        if stop.load(Ordering::SeqCst) || frames.is_stopped() {
            break;
        }
        // Sticky-generation snapshot BEFORE any source read: producers set
        // their state then signal; if that signal lands mid-turn, this
        // turn's drains have already seen the state and the end-of-turn
        // park returns immediately instead of sleeping through it.
        let seen = park.generation();
        let feedback_owed = has_frame_feedback(&completed_frames);
        if native_mode {
            // Bounded read-only detached-membership service at the
            // existing multiplex trigger: at most one pending select-route
            // request for THIS app generation, answered by one ordered
            // bracket read on this owning thread. Never a timer, never a
            // retry.
            serve_membership_probe(&mut *backend, generation, &membership);
            // Re-bind EVERY multiplex iteration (not just on revision
            // drift): the hook carries a copy of the main-thread frontmost
            // plus the live cell, so a cleared context or a frontmost change
            // must propagate to the very next fence even when the revision
            // is identical. Re-binding is cheap (Arc clones plus one lock);
            // the backend fails closed on a cleared cell instead of
            // actuating blind on a retained hook.
            bind_context(&mut backend, &shared);
            // Autonomous scoped observation (bounded; `None` covers both
            // "no scoped source" and "nothing new since the last pump").
            if let Some(result) = backend.poll_scoped(&stop) {
                match result {
                    Ok(snapshot) => {
                        stage_owner_scoped(
                            &last_scoped,
                            &mut pending_scoped,
                            snapshot,
                            feedback_owed,
                        );
                    }
                    Err(reason) => {
                        note_observation_failure(&shared, pid, generation, seq + 1, &reason);
                    }
                }
            }
            // Frontmost-change refresh: a workspace frontmost change alone
            // (no AX notification, no frames) still alters the global-focus
            // verdict, so a changed frontmost since the last seen value
            // forces one bounded re-read and stages it for the flush below.
            // Value-compared, not cadence-compared: an unchanged frontmost
            // never re-reads, and one send happens per change at most — no
            // busy reassertion. Staging is bypassed deliberately: the
            // verdict must re-resolve (clear or promote) even when every
            // compared leg is identical, because the engine never saw the
            // new frontmost. A failed refresh preserves retained state and
            // still advances `seen_frontmost` (one attempt per value, never
            // a failure storm).
            if pending_scoped.is_none() {
                let fresh_frontmost = lock_shared(&shared)
                    .focus_evidence
                    .as_ref()
                    .and_then(|evidence| evidence.frontmost_pid);
                if fresh_frontmost != seen_frontmost {
                    seen_frontmost = fresh_frontmost;
                    match backend.snapshot_scoped() {
                        Ok(snapshot) => {
                            let mut snapshot = snapshot;
                            stamp_owner_focus(
                                &mut snapshot,
                                lock_shared(&shared).focus_evidence.clone(),
                            );
                            pending_scoped = Some(snapshot);
                        }
                        Err(reason) => {
                            note_observation_failure(&shared, pid, generation, seq + 1, &reason);
                        }
                    }
                }
            }
        } else {
            // Autonomous backend observation (bounded; `None` covers both "no
            // autonomous source" and "nothing new since the last pump").
            if let Some(result) = backend.poll_observation(&stop) {
                match result {
                    Ok(snapshot) => {
                        stage_worker_observation(&last, &mut pending, snapshot, feedback_owed);
                    }
                    Err(reason) => {
                        note_observation_failure(&shared, pid, generation, seq + 1, &reason);
                    }
                }
            }
        }
        if stop.load(Ordering::SeqCst) || frames.is_stopped() {
            break;
        }
        // Flush the latest retained observation (backpressure: retained and
        // retried, never silently lost).
        let mut sent_owner_facts = false;
        if native_mode {
            if let Some(mut snapshot) = pending_scoped.take() {
                // Evidence stamps at send time (freshest), never at stage
                // time: staging equality ignores evidence, so a fresh stamp
                // can never manufacture a republish. The AX leg is the
                // owner's bounded selected-oracle read, never a main-thread
                // read and never the diagnostic system-wide leg.
                stamp_owner_focus(&mut snapshot, lock_shared(&shared).focus_evidence.clone());
                seq += 1;
                sends_attempted += 1;
                if send_observation_scoped(
                    &inbox,
                    &shared,
                    pid,
                    generation,
                    seq,
                    &snapshot,
                    &mut completed_frames,
                ) {
                    focus_hint = snapshot.focused_wid;
                    last_scoped = Some((seq, snapshot));
                    sent_owner_facts = true;
                } else {
                    pending_scoped = Some(snapshot);
                }
            }
        } else if let Some(snapshot) = pending.take() {
            seq += 1;
            sends_attempted += 1;
            if send_observation(
                &inbox,
                &shared,
                pid,
                generation,
                seq,
                &snapshot,
                &mut completed_frames,
            ) {
                focus_hint = snapshot.focused_wid;
                last = Some(snapshot);
                sent_owner_facts = true;
            } else {
                pending.set(snapshot);
            }
        }
        // Keep attempts off the engine until fresh facts can carry them.
        // Never let a failed read or a full inbox grow an unbounded buffer.
        settle_buffered_frame_results(
            &inbox,
            &shared,
            pid,
            generation,
            &mut completed_frames,
            if feedback_owed && !sent_owner_facts {
                feedback_capacity
            } else {
                0
            },
            !sent_owner_facts && !feedback_owed,
        );
        // Owner arrival capture for the current pending selection intent
        // (native mode only): at the existing multiplex triggers, notice a
        // new pending tuple, watermark, revision, context, or lifetime and
        // make one bounded evidence-only attempt. Never a clock bump,
        // never a timer, never a retry: an attempt (even unreadable, empty,
        // moved, or queue-full) never repeats until a legitimate key change.
        if native_mode {
            let cell = lock_shared(&shared).native_cell.clone();
            maybe_send_arrival_capture(
                &mut *backend,
                pid,
                generation,
                &shared,
                &cell,
                &inbox,
                &mut last_capture_sent,
            );
        }
        // Owner-dispatched focus (native mode only): the latest-wins slot
        // command dispatches here, on the SAME owner that observed the
        // window. Fences mirror the frame path (stop, generation, PID,
        // revision); a refusal publishes a `FocusResult` and never retries.
        if native_mode && let Some(cmd) = focus.take() {
            let current_revision = lock_shared(&shared).topology_revision;
            // Typed close-focus route (`close: Some`): its own owner fence
            // (lifetime plus topology revision), a latest-only epoch check
            // (a null or newer publication cancels this taken-but-unstarted
            // command), and a fresh selected-oracle baseline recheck.
            // A dispatch reports its mechanical disposition; a refusal
            // reports `NotCalled` or defers a selection for fresh evidence.
            // Commands without a typed close binding use the ordinary
            // focus fences in the `else` below.
            if let Some(close) = cmd.close.clone() {
                // Typed close-focus route via the callable owner unit: the
                // SAME owner thread performs the fresh baseline recheck and
                // the counted dispatch, returning the raw result job. One
                // data-lane send here, never inside the helper.
                let job = handle_close_focus_command(
                    &mut *backend,
                    &cmd,
                    &close,
                    pid,
                    generation,
                    current_revision,
                    &shared,
                );
                sends_attempted += 1;
                if !inbox.try_send_data(job) {
                    lock_shared(&shared).diagnostics.result_dropped_full += 1;
                    emit(
                        &shared,
                        pid,
                        generation,
                        cmd.request_id,
                        "focus-result",
                        "queue-full-dropped",
                        0,
                    );
                }
            } else {
                match fence_focus_command(&cmd, pid, generation, current_revision) {
                    FocusFence::Stale => {
                        lock_shared(&shared).diagnostics.stale_dropped += 1;
                        emit(
                            &shared,
                            pid,
                            generation,
                            cmd.request_id,
                            "focus",
                            "stale-rejected",
                            0,
                        );
                    }
                    FocusFence::Superseded => {
                        lock_shared(&shared).diagnostics.stale_dropped += 1;
                        emit(
                            &shared,
                            pid,
                            generation,
                            cmd.request_id,
                            "focus",
                            "revision-superseded",
                            0,
                        );
                    }
                    FocusFence::Dispatch => {
                        // Arrival-bound deferred selection focus only: re-check
                        // the bind-time prior against the worker's fresh agreed
                        // selected focus. Explicit focus carries no prior and
                        // dispatches legacy-unchanged. Satisfied skips a
                        // pointless write; Moved/Unproven drop counted instead
                        // of fighting newer user input or dispatching blind.
                        // No FocusResult rides the skip/drop paths (that lane
                        // is diagnostics-only; nothing settles on it).
                        let proceed = match cmd.expect_prior.as_deref() {
                            None => true,
                            Some(prior) => {
                                let current = crate::ffi::ax_selected_focus_evidence()
                                    .ok()
                                    .and_then(|evidence| {
                                        u32::try_from(evidence.pid)
                                            .ok()
                                            .map(|pid| (pid, evidence.wid))
                                    });
                                match gate_deferred_focus(cmd.pid, cmd.wid, prior, current) {
                                    PriorFocusGate::Proceed => true,
                                    PriorFocusGate::Satisfied => {
                                        emit(
                                            &shared,
                                            pid,
                                            generation,
                                            cmd.request_id,
                                            "focus",
                                            "already-satisfied",
                                            0,
                                        );
                                        false
                                    }
                                    PriorFocusGate::Moved => {
                                        lock_shared(&shared).diagnostics.stale_dropped += 1;
                                        emit(
                                            &shared,
                                            pid,
                                            generation,
                                            cmd.request_id,
                                            "focus",
                                            "superseded-observed",
                                            1,
                                        );
                                        false
                                    }
                                    PriorFocusGate::Unproven => {
                                        lock_shared(&shared).diagnostics.stale_dropped += 1;
                                        emit(
                                            &shared,
                                            pid,
                                            generation,
                                            cmd.request_id,
                                            "focus",
                                            "unproven-read",
                                            1,
                                        );
                                        false
                                    }
                                }
                            }
                        };
                        if !proceed {
                            // Deferred-focus skip: the batch below stays queued
                            // for the next pass, so the drain watermark does
                            // not move; the mark still proves the send count.
                            frames.note_drain(WorkerDrainMark::pass(
                                generation,
                                drained,
                                sends_attempted,
                                !pending.is_empty() || pending_scoped.is_some(),
                            ));
                            continue;
                        }
                        emit(
                            &shared,
                            pid,
                            generation,
                            cmd.request_id,
                            "focus",
                            "dispatched",
                            0,
                        );
                        // Scope this dispatch's native window (see above):
                        // idle accumulation never bills to this attempt.
                        crate::stage_timing::reset_native_agg();
                        let focus_clock = crate::stage_timing::PhaseClock::start();
                        let completion = backend.dispatch_focus(&cmd);
                        if crate::stage_timing::enabled() {
                            crate::stage_timing::record_for(
                                &shared,
                                pid,
                                generation,
                                cmd.request_id,
                                crate::stage_timing::stage::FOCUS_APPLY,
                                crate::stage_timing::completion_token(&completion),
                                focus_clock.elapsed(),
                            );
                            crate::stage_timing::flush_native_agg(
                                &shared,
                                pid,
                                generation,
                                cmd.request_id,
                            );
                        }
                        crate::diag_cause::emit_focus_done(pid, cmd.request_id, &completion);
                        let job = EngineJob::FocusResult {
                            pid,
                            generation,
                            cmd_id: cmd.request_id,
                            completion,
                        };
                        sends_attempted += 1;
                        if !inbox.try_send_data(job) {
                            lock_shared(&shared).diagnostics.result_dropped_full += 1;
                            emit(
                                &shared,
                                pid,
                                generation,
                                cmd.request_id,
                                "focus-result",
                                "queue-full-dropped",
                                0,
                            );
                        }
                    }
                }
            }
        }
        if stop.load(Ordering::SeqCst) || frames.is_stopped() {
            break;
        }
        let (taken_rev, cmds) = match frames.take_batch_or_quiet(&stop) {
            FrameWait::Stopped => break,
            FrameWait::Quiet(observed_rev) => {
                // The slot held nothing at the observed revision, so
                // everything through it is drained. The revision comes from
                // the same guard as the take: no queued-but-untaken batch
                // can hide between the wake and this read.
                drained = observed_rev;
                // A retained observation is retryable on the next turn; a
                // retained frame result is not (it waits for its next paired
                // observation), so only the observation may skip the park.
                let retryable_observation = !pending.is_empty() || pending_scoped.is_some();
                frames.note_drain(WorkerDrainMark::pass(
                    generation,
                    drained,
                    sends_attempted,
                    retryable_observation || !completed_frames.is_empty(),
                ));
                // Nothing ready this turn: one park enforces any genuine
                // source deadline and wakes on the next event.
                park_turn(&park, seen, &mut *backend, &inbox, retryable_observation);
                continue;
            }
            FrameWait::Batch(taken_rev, cmds) => (taken_rev, cmds),
        };
        // Scope this batch's native window: drop any idle periodic
        // accumulation so it is never billed to this batch.
        crate::stage_timing::reset_native_agg();
        // Taking a batch drains everything at or below its revision: older
        // untaken batches are superseded by definition, never actuated later.
        drained = taken_rev;
        // An empty taken batch is still a cancellation: a whole empty
        // desired set (window removal) supersedes pending frame state, and
        // the readback below confirms the removal. It must flow through,
        // never short-circuit.
        let completed_before_batch = completed_frames.len();
        for (index, cmd) in cmds.iter().enumerate() {
            // Fence every command including the first: a taken batch is not
            // inflight work, so nothing in it may start after stop or after
            // a superseding desired set. Calls already inside the backend
            // finish on their own bound.
            if stop.load(Ordering::SeqCst) {
                // Teardown: spends are not released here - the engine
                // session is going away with this runtime, and a released
                // token could only be re-queued into a dead slot.
                let skipped = (cmds.len() - index) as u64;
                lock_shared(&shared).diagnostics.terminated_invalidated += skipped;
                emit(
                    &shared,
                    pid,
                    generation,
                    cmd.cmd_id,
                    "frame",
                    "stop-fenced",
                    skipped,
                );
                break;
            }
            // Start fence and bind in one slot-lock critical section: an
            // ordinary desired-state row taken under an older revision is
            // superseded wholesale by any accepted publication since the
            // take (even an identical republish), so it can never resurrect
            // after an intermediate revocation. A one-shot explicit
            // placement leads the batch and is judged solely by the exact
            // `(window, token)` the latest accepted reply still publishes;
            // a never-started cancelled placement releases its spend. The
            // bound ticket then fences the remaining native legs.
            let ticket = match frames.begin_in_flight(cmd, taken_rev) {
                crate::runtime_thread::FrameStart::Ready(ticket) => ticket,
                crate::runtime_thread::FrameStart::Superseded => {
                    let skipped = (cmds.len() - index) as u64;
                    lock_shared(&shared).diagnostics.frames_coalesced += skipped;
                    emit(
                        &shared,
                        pid,
                        generation,
                        cmd.cmd_id,
                        "frame",
                        "superseded",
                        skipped,
                    );
                    break;
                }
                crate::runtime_thread::FrameStart::Withdrawn => {
                    release_cancelled_frame_op(&inbox, &shared, pid, generation, cmd);
                    continue;
                }
            };
            if cmd.generation != generation || cmd.pid != pid {
                frames.end_in_flight(ticket);
                lock_shared(&shared).diagnostics.stale_dropped += 1;
                emit(
                    &shared,
                    pid,
                    generation,
                    cmd.cmd_id,
                    "frame",
                    "stale-rejected",
                    0,
                );
                // A never-started placement from a dead lifetime releases its
                // spend: a later eligible republish still gets its attempt.
                release_cancelled_frame_op(&inbox, &shared, pid, generation, cmd);
                continue;
            }
            // Topology revision fence: a display/Space change mid-plan
            // supersedes taken commands exactly like a newer desired set.
            // The remainder of the batch never starts; the next plan (or
            // the next observation) converges instead. No retry here, but
            // never-started placements release their spend (nothing ran).
            if cmd.topology_revision != lock_shared(&shared).topology_revision {
                frames.end_in_flight(ticket);
                let skipped = (cmds.len() - index) as u64;
                lock_shared(&shared).diagnostics.frames_coalesced += skipped;
                emit(
                    &shared,
                    pid,
                    generation,
                    cmd.cmd_id,
                    "frame",
                    "revision-superseded",
                    skipped,
                );
                for dropped in &cmds[index..] {
                    release_cancelled_frame_op(&inbox, &shared, pid, generation, dropped);
                }
                break;
            }
            // Redundant once observers report back: desired geometry already
            // matching the last observed geometry needs no native write.
            // Identity is wid plus full rect; anything else still actuates.
            // Native mode reads the last scoped snapshot; synthetic mode
            // reads the last legacy snapshot. Either way the comparison is
            // against actually observed geometry, never the plan.
            let redundant = if native_mode {
                last_scoped
                    .as_ref()
                    .and_then(|(_, s)| {
                        s.windows.iter().find(|w| {
                            w.wid == cmd.wid
                                && w.x == cmd.x
                                && w.y == cmd.y
                                && w.w == cmd.w
                                && w.h == cmd.h
                        })
                    })
                    .is_some()
            } else {
                last.as_ref()
                    .and_then(|s| {
                        s.windows.iter().find(|w| {
                            w.wid == cmd.wid
                                && w.x == cmd.x
                                && w.y == cmd.y
                                && w.w == cmd.w
                                && w.h == cmd.h
                        })
                    })
                    .is_some()
            };
            if redundant {
                // Evidence, not a cancellation: the owed attempt is
                // consumed (the desktop already shows the durable target, so
                // the core is not withholding authority) and its spend is
                // retained.
                frames.end_in_flight(ticket);
                {
                    let mut guard = lock_shared(&shared);
                    guard.diagnostics.frames_redundant_skipped += 1;
                    guard.notify_test_waiters();
                }
                emit(
                    &shared,
                    pid,
                    generation,
                    cmd.cmd_id,
                    "frame",
                    "redundant-skipped",
                    0,
                );
                continue;
            }
            // The backend bounds each call with its own finite messaging
            // timeout; completion is honest dispatch truth only. Frame
            // dispatch is logged worker-side (the engine logs the async
            // completion separately), so the normal log reconstructs
            // core -> frame -> completion.
            emit(
                &shared,
                pid,
                generation,
                cmd.cmd_id,
                "frame",
                "dispatched",
                0,
            );
            let apply_clock = crate::stage_timing::PhaseClock::start();
            // Stamp the native call on the process-monotonic epoch the
            // report `monotonic_ms` uses: the core correlates this stamp
            // against observation stamps for burst quiet re-arm and
            // transient backoff, so a per-call duration would be a foreign
            // epoch. Taken at the call boundary (before the setter runs).
            // Zero is that epoch's "not sampled yet" sentinel (core treats a
            // zero attempt stamp as clockless and never proves quiet or
            // backoff from it), so report it as absent rather than a real
            // instant.
            let attempt_ms = match crate::input_eligibility::now_ms() {
                0 => None,
                stamp => Some(stamp),
            };
            let completion = backend.apply_frame_bound(cmd, ticket);
            // Retire only this transaction; a stale ticket never clears a
            // newer one. Authorization already latched inside the backend
            // stays fenced for every remaining leg of this command.
            frames.end_in_flight(ticket);
            if crate::stage_timing::enabled() {
                crate::stage_timing::record_for(
                    &shared,
                    pid,
                    generation,
                    cmd.cmd_id,
                    crate::stage_timing::stage::FRAME_APPLY,
                    crate::stage_timing::completion_token(&completion),
                    apply_clock.elapsed(),
                );
            }
            completed_frames.push(EngineJob::AxResult {
                pid,
                generation,
                cmd_id: cmd.cmd_id,
                wid: cmd.wid,
                lane: if cmd.controlled {
                    Some(false)
                } else {
                    cmd.operation.is_some().then_some(true)
                },
                completion,
                attempt_ms,
            });
            sends_attempted += 1;
        }
        if stop.load(Ordering::SeqCst) {
            break;
        }
        // One ordinary report carries the batch's attempted writes with
        // fresh owner facts, even if every frame is unchanged. Once
        // admitted, equal reads deduplicate as usual. This delivers
        // feedback; it does not replay frame setters or arm a retry.
        let feedback_owed = has_frame_feedback(&completed_frames);
        let observe_clock = crate::stage_timing::PhaseClock::start();
        let mut readback_ok = true;
        if native_mode {
            match backend.snapshot_scoped() {
                Ok(snapshot) => {
                    stage_owner_scoped(&last_scoped, &mut pending_scoped, snapshot, feedback_owed);
                }
                Err(reason) => {
                    readback_ok = false;
                    note_observation_failure(&shared, pid, generation, seq + 1, &reason);
                }
            }
        } else {
            match backend.snapshot() {
                Ok(windows) => {
                    let snapshot = merge_readback(windows, focus_hint);
                    stage_worker_observation(&last, &mut pending, snapshot, feedback_owed);
                }
                Err(reason) => {
                    readback_ok = false;
                    note_observation_failure(&shared, pid, generation, seq + 1, &reason);
                }
            }
        }
        if !readback_ok && has_frame_feedback(&completed_frames[completed_before_batch..]) {
            // A snapshot retained under backpressure can predate these calls.
            // Wait for an ordinary owner poll rather than pairing stale facts.
            pending.take();
            pending_scoped = None;
        }
        if crate::stage_timing::enabled() {
            let observe_outcome: &'static str = if readback_ok { "snapshot" } else { "failed" };
            crate::stage_timing::record_for(
                &shared,
                pid,
                generation,
                cmds.first().map(|cmd| cmd.cmd_id).unwrap_or(0),
                crate::stage_timing::stage::OBSERVE,
                observe_outcome,
                observe_clock.elapsed(),
            );
            crate::stage_timing::flush_native_agg(
                &shared,
                pid,
                generation,
                cmds.first().map(|cmd| cmd.cmd_id).unwrap_or(0),
            );
            // Input-to-readback-ready per unique parent trace in this
            // batch, including redundant skips with no AxResult.
            // One clock read, no new syscall/read; aggregate emit only.
            // Dispatch success stays distinct from convergence/paint:
            // readiness only, never target equality.
            let readback_outcome: &'static str = if readback_ok { "snapshot" } else { "failed" };
            let readback_now = crate::stage_timing::now_us();
            let mut seen_traces: Vec<u64> = Vec::new();
            for cmd in cmds.iter() {
                if let Some((trace, t0, _)) =
                    crate::stage_timing::trace_for_cmd(pid, generation, cmd.cmd_id)
                    && !seen_traces.contains(&trace)
                {
                    seen_traces.push(trace);
                    crate::stage_timing::record(
                        &shared,
                        trace,
                        crate::stage_timing::stage::READBACK_TOTAL,
                        readback_outcome,
                        readback_now.saturating_sub(t0),
                    );
                }
            }
            let mut traces_csv = String::new();
            for (index, trace) in seen_traces.iter().enumerate() {
                if index > 0 {
                    traces_csv.push(',');
                }
                traces_csv.push_str(&trace.to_string());
            }
            crate::diag_cause::emit_batch_done(
                pid,
                seq,
                cmds.first().map(|cmd| cmd.cmd_id).unwrap_or(0),
                cmds.len() as u64,
                readback_outcome,
                &traces_csv,
            );
        }
        // Calls are accounted; buffered completions and the readback
        // still owe a publication pass before the batch settles. A failed
        // readback clears pending above, so genuinely buffered results may
        // be the only retained work: they must not skip the park (they
        // cannot be sent without the next fresh observation).
        let retryable_observation = !pending.is_empty() || pending_scoped.is_some();
        frames.note_drain(WorkerDrainMark::pass(
            generation,
            drained,
            sends_attempted,
            retryable_observation || !completed_frames.is_empty(),
        ));
        // One park per turn, after every source/control/inbox drain. A
        // stop that landed during the turn is already signalled, so this
        // never sleeps through termination.
        park_turn(&park, seen, &mut *backend, &inbox, retryable_observation);
    }
    // Calls that returned during termination still owe an engine result
    // for lifetime rejection and accounting; there will be no owner read.
    settle_buffered_frame_results(
        &inbox,
        &shared,
        pid,
        generation,
        &mut completed_frames,
        0,
        true,
    );
    // Final mark: teardown stops the slot, invalidating anything still
    // queued, so the frozen current revision is drained by definition and
    // nothing further will be sent. Retained observations die with the
    // worker: they were never enqueued, so `dropped_unsent` final-accounts
    // them instead of claiming an empty retry queue.
    frames.note_drain(WorkerDrainMark::terminal(
        generation,
        frames.current_rev(),
        sends_attempted,
        !pending.is_empty() || pending_scoped.is_some(),
    ));
    let reason = match (stop.load(Ordering::SeqCst), frames.is_stopped()) {
        (true, true) => "stop-and-frames",
        (true, false) => "stop",
        (false, true) => "frames-stopped",
        (false, false) => "loop-exit",
    };
    membership.stop();
    teardown_worker(&mut backend, &shared, pid, generation, seq, reason)
}

/// Honest teardown: the outcome is logged and returned, never a silent
/// clean. (A panic inside still propagates and the shutdown report stays
/// dirty via join accounting; a returned `Unclean` is distinct join
/// evidence that also poisons the terminal shutdown.) Teardown accounting
/// lives on the join side only: this records the live error log plus the
/// operational failure count, never `worker_unclean_observed` (the join
/// adds that exactly once), so the numerical report stays trustworthy.
fn teardown_worker(
    backend: &mut Box<dyn crate::runtime_backend::AxBackend>,
    shared: &Arc<Mutex<Shared>>,
    pid: u32,
    generation: u64,
    seq: u64,
    reason: &'static str,
) -> WorkerExit {
    // Correlated teardown metadata: the stop reason (stop vs frames vs
    // both) rides alongside the existing ring outcome, so a live
    // `engine-facts-noreply` orders approximately against the observer exit —
    // teardown-start before the query suggests re-keying loss, while
    // query-before-teardown-start suggests the query failed while the
    // observer still lived. This line marks teardown start only; the ring's
    // `torn-down` vs `teardown-failed` below stays the authoritative outcome.
    // Fixed tokens plus IDs only; never window content. Logging only.
    eprintln!(
        "{}",
        format_observer_teardown_line(pid, generation, seq, reason)
    );
    match backend.shutdown() {
        Ok(()) => {
            emit(shared, pid, generation, seq, "observer", "torn-down", 0);
            WorkerExit::Clean
        }
        Err(_) => {
            lock_shared(shared).diagnostics.observation_failures += 1;
            emit(
                shared,
                pid,
                generation,
                seq,
                "observer",
                "teardown-failed",
                0,
            );
            WorkerExit::Unclean {
                reason: "teardown-failed",
            }
        }
    }
}

/// One bounded metadata-only observer teardown-start line: PID, generation,
/// sequence, plus the fixed stop reason. Pure (the worker above is the
/// only emitter). Start marker only — the ring's `torn-down` vs
/// `teardown-failed` outcome below stays authoritative.
pub(crate) fn format_observer_teardown_line(
    pid: u32,
    generation: u64,
    seq: u64,
    reason: &str,
) -> String {
    format!(
        "tiler-macos observer tearing-down pid={pid} generation={generation} seq={seq} reason={reason}"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(sys_focus: Option<(u32, Option<u32>)>) -> ScopedBackendSnapshot {
        ScopedBackendSnapshot {
            windows: Vec::new(),
            focused_wid: Some(7),
            focus_cg_owned: true,
            focus_evidence: None,
            sys_focus,
            global_focus: None,
            meta: Vec::new(),
            excluded: 0,
            excluded_reasons: Vec::new(),
            cg_complete: true,
            cg_owner_wids: Vec::new(),
            cg_alive: Vec::new(),
            revision: 9,
        }
    }

    #[test]
    fn frame_feedback_coalesces_one_report_with_equal_owner_facts() {
        use crate::runtime_types::AxCompletion;

        let result = |cmd_id, completion| EngineJob::AxResult {
            pid: 4242,
            generation: 1,
            cmd_id,
            wid: cmd_id as u32,
            lane: Some(false),
            completion,
            attempt_ms: Some(1),
        };
        let mut completed = vec![result(
            1,
            AxCompletion::FencedNoCall {
                reason: "withdrawn".to_owned(),
            },
        )];
        let last = Some(snapshot(None));
        let mut pending = None;
        let stage = |pending: &mut Option<_>, results: &[EngineJob]| {
            stage_scoped(
                last.as_ref(),
                pending,
                snapshot(None),
                has_frame_feedback(results),
            );
        };
        stage(&mut pending, &completed);
        assert!(pending.is_none(), "pre-call refusals owe no attempt");

        completed.clear();
        completed.extend((2..=3).map(|id| result(id, AxCompletion::Timeout { timeout_ms: 10 })));
        for _ in 0..2 {
            stage(&mut pending, &completed);
        }
        let inbox = Inbox::new(4);
        assert!(
            inbox.try_send_observation(
                EngineJob::ScopedObservation {
                    pid: 4242,
                    generation: 1,
                    seq: 2,
                    snapshot: pending
                        .take()
                        .expect("equal fresh facts carry the attempts"),
                    trace_id: 0,
                    intake_us: 0,
                    enqueue_us: 0,
                },
                &mut completed,
            )
        );
        let stop = AtomicBool::new(false);
        for id in 2..=3 {
            assert!(
                matches!(inbox.recv(&stop), Some(EngineJob::AxResult { cmd_id, .. }) if cmd_id == id)
            );
        }
        assert!(matches!(
            inbox.recv(&stop),
            Some(EngineJob::ScopedObservation { seq: 2, .. })
        ));
        assert!(completed.is_empty());
        stage(&mut pending, &completed);
        assert!(pending.is_none(), "later equal facts do not report again");
        assert_eq!(inbox.close_and_drain(), (0, 0));
    }

    fn evidence(ax_focus: Option<(u32, Option<u32>)>) -> FocusEvidence {
        FocusEvidence {
            frontmost_pid: Some(4242),
            frontmost_bundle: Some("com.example.app".to_owned()),
            ax_focus,
        }
    }

    #[test]
    fn owner_sys_focus_wins_over_main_ax_slot() {
        // The tile controller never supplies the AX leg (it performs no AX
        // reads): a present owner read overwrites even a stale `Some`
        // there, while the frontmost legs ride through.
        let mut snapshot = snapshot(Some((4242, Some(7))));
        stamp_owner_focus(&mut snapshot, Some(evidence(Some((1, Some(2))))));
        let stamped = snapshot.focus_evidence.expect("stamped");
        assert_eq!(stamped.frontmost_pid, Some(4242));
        assert_eq!(stamped.ax_focus, Some((4242, Some(7))));
    }

    #[test]
    fn absent_owner_read_keeps_stamped_evidence() {
        // `None` sys (unreadable on the owner thread) invents nothing: the
        // stamped legs (legacy/manual fixtures attest their own) ride
        // through untouched.
        let mut snapshot = snapshot(None);
        stamp_owner_focus(&mut snapshot, Some(evidence(Some((4242, Some(7))))));
        let stamped = snapshot.focus_evidence.expect("stamped");
        assert_eq!(stamped.ax_focus, Some((4242, Some(7))));
        assert_eq!(stamped.frontmost_pid, Some(4242));
    }

    #[test]
    fn no_evidence_stays_unfocused() {
        // No controller evidence yet: nothing stamps, focus stays unfocused
        // (never guessed).
        let mut snapshot = snapshot(Some((4242, Some(7))));
        stamp_owner_focus(&mut snapshot, None);
        assert_eq!(snapshot.focus_evidence, None);
        // The raw leg still rides the snapshot for direct readers.
        assert_eq!(snapshot.sys_focus, Some((4242, Some(7))));
    }

    #[test]
    fn observer_teardown_line_names_ids_and_stop_reason() {
        // Correlated teardown-start metadata for the inverse `engine-facts-noreply`:
        // PID, generation, sequence, plus the fixed stop reason — so a live
        // run orders observer exit start against the engine-facts query.
        // IDs and tokens only; never titles, bundles, or paths.
        for reason in ["stop", "frames-stopped", "stop-and-frames", "loop-exit"] {
            let line = format_observer_teardown_line(4242, 3, 11, reason);
            assert_eq!(
                line,
                format!(
                    "tiler-macos observer tearing-down pid=4242 generation=3 seq=11 reason={reason}"
                ),
                "{reason}",
            );
        }
    }

    #[test]
    fn deferred_focus_gate_matrix() {
        // Same-app intervention matrix over the worker's fresh agreed
        // focus: already-on-target skips the write, unchanged-prior
        // proceeds, a third window refuses (user moved), and an unreadable
        // read refuses (unproven). Malformed priors never compare equal.
        assert_eq!(
            gate_deferred_focus(4242, 7, "4242_7", Some((4242, Some(7)))),
            PriorFocusGate::Satisfied,
            "already there: no write needed"
        );
        assert_eq!(
            gate_deferred_focus(4242, 9, "4242_7", Some((4242, Some(7)))),
            PriorFocusGate::Proceed,
            "user did not move since bind"
        );
        assert_eq!(
            gate_deferred_focus(4242, 9, "4242_7", Some((4242, Some(8)))),
            PriorFocusGate::Moved,
            "same-app user focus move never gets fought"
        );
        assert_eq!(
            gate_deferred_focus(4242, 9, "4242_7", Some((9999, Some(9)))),
            PriorFocusGate::Moved,
            "other-app focus is a move too"
        );
        assert_eq!(
            gate_deferred_focus(4242, 9, "4242_7", Some((4242, None))),
            PriorFocusGate::Moved,
            "windowless agreement still differs from the prior window"
        );
        assert_eq!(
            gate_deferred_focus(4242, 9, "4242_7", None),
            PriorFocusGate::Unproven,
            "unreadable read dispatches nothing blind"
        );
        assert_eq!(
            gate_deferred_focus(4242, 9, "nope", Some((4242, Some(8)))),
            PriorFocusGate::Unproven,
            "malformed prior proves nothing"
        );
        // Prior equal to target with a moved current still refuses: the
        // comparison is against the fresh read, never the prior alone.
        assert_eq!(
            gate_deferred_focus(4242, 7, "4242_7", Some((4242, Some(8)))),
            PriorFocusGate::Moved,
        );
    }

    #[test]
    fn frame_bind_compares_only_the_taken_write() {
        use crate::runtime_thread::{
            FrameChangeField, FrameFenceCause, FrameFenceView, FrameSlot, FrameStart,
            FrameWithdrawal, FrameWrite, InFlightState,
        };
        // A not-yet-started ordinary command is cancelled by any accepted
        // publication since its take (coarse last-wins), so it can never
        // resurrect after an intermediate revocation. Once bound, only the
        // write itself is compared: identical republishes stay current, a
        // real change or a reply-proven withdrawal latches the first cause,
        // and revoke-then-restore cannot clear it.
        let cmd = |x: i32, operation: Option<&str>| crate::runtime_types::FrameCommand {
            pid: 7,
            generation: 1,
            cmd_id: 1,
            window: "7_1".to_owned(),
            wid: 1,
            x,
            y: 0,
            w: 10,
            h: 10,
            topology_revision: 0,
            domain: None,
            controlled: operation.is_none(),
            operation: operation.map(str::to_owned),
        };
        let authorized = std::collections::BTreeMap::new();
        let publish = |slot: &FrameSlot, cmds: Vec<_>| {
            slot.set_latest(7, cmds, &authorized, 1)
                .expect("slot not stopped")
        };
        // Stand-in for the engine's borrowed reply view: names a withdrawal
        // for the bound window, as a held/withdrawn row would.
        struct Withheld(std::collections::BTreeMap<u32, FrameWithdrawal>);
        impl FrameFenceView for Withheld {
            fn cause(&self, _pid: u32, write: &FrameWrite) -> Option<FrameFenceCause> {
                self.0
                    .get(&write.wid)
                    .copied()
                    .map(FrameFenceCause::Withdrawn)
            }
        }

        // Taken under the old plan, then replaced before it started: the
        // coarse revision fence supersedes it at bind.
        let slot = FrameSlot::new();
        publish(&slot, vec![cmd(10, None)]);
        let taken = slot.current_rev();
        publish(&slot, vec![cmd(11, None)]);
        assert_eq!(
            slot.begin_in_flight(&cmd(10, None), taken),
            FrameStart::Superseded,
        );

        // No publication since the take: bind, and an identical republish
        // keeps the bound transaction current.
        publish(&slot, vec![cmd(10, None)]);
        let ready = slot.begin_in_flight(&cmd(10, None), slot.current_rev());
        let FrameStart::Ready(ticket) = ready else {
            panic!("unchanged batch must bind");
        };
        publish(&slot, vec![cmd(10, None)]);
        assert_eq!(slot.inflight_state(ticket), InFlightState::Current);

        // A real change latches once; a later identical publish cannot
        // clear it.
        publish(&slot, vec![cmd(11, None)]);
        assert_eq!(
            slot.inflight_state(ticket),
            InFlightState::Lost(FrameFenceCause::Changed(FrameChangeField::Rect)),
        );
        publish(&slot, vec![cmd(10, None)]);
        assert_eq!(
            slot.inflight_state(ticket),
            InFlightState::Lost(FrameFenceCause::Changed(FrameChangeField::Rect)),
            "the first cause is latched, so revoke-then-restore stays fenced",
        );
        slot.end_in_flight(ticket);
        assert_eq!(slot.inflight_state(ticket), InFlightState::Retired);

        // A proof-bearing reply that omits the window (no newer command)
        // withdraws the bound transaction through the borrowed view.
        publish(&slot, vec![cmd(10, None)]);
        let FrameStart::Ready(ticket) = slot.begin_in_flight(&cmd(10, None), slot.current_rev())
        else {
            panic!("unchanged batch must bind");
        };
        let mut withheld = std::collections::BTreeMap::new();
        withheld.insert(1, FrameWithdrawal::Held);
        slot.set_latest_scoped(7, vec![], &authorized, 1, &Withheld(withheld))
            .expect("slot not stopped");
        assert_eq!(
            slot.inflight_state(ticket),
            InFlightState::Lost(FrameFenceCause::Withdrawn(FrameWithdrawal::Held)),
        );
        slot.end_in_flight(ticket);

        // One-shot placements lead the batch and are judged by their exact
        // published token, not by whether a fresh command was emitted.
        let slot = FrameSlot::new();
        let mut owed = authorized.clone();
        owed.insert("7_1".to_owned(), "op-2".to_owned());
        slot.set_latest(7, vec![], &owed, 1)
            .expect("slot not stopped");
        let FrameStart::Ready(ticket) =
            slot.begin_in_flight(&cmd(10, Some("op-2")), slot.current_rev())
        else {
            panic!("still-authorized owed placement must bind");
        };
        let mut withdrawn = std::collections::BTreeMap::new();
        withdrawn.insert(1, FrameWithdrawal::Placement);
        slot.set_latest_scoped(7, vec![], &authorized, 1, &Withheld(withdrawn))
            .expect("slot not stopped");
        assert_eq!(
            slot.inflight_state(ticket),
            InFlightState::Lost(FrameFenceCause::Withdrawn(FrameWithdrawal::Placement)),
            "a reply that stopped publishing the exact pair withdraws the placement",
        );
        slot.end_in_flight(ticket);
        assert_eq!(
            slot.begin_in_flight(&cmd(10, Some("op-2")), slot.current_rev()),
            FrameStart::Withdrawn,
            "a never-started revoked placement is released, not dispatched",
        );
    }
}

#[cfg(test)]
mod arrival_capture_dedupe_tests {
    use std::collections::{BTreeMap, VecDeque};
    use std::sync::{Arc, Mutex, atomic::AtomicBool};
    use std::time::Instant;

    use super::*;
    use crate::runtime_backend::AxBackend;
    use crate::world_sequencer::ObservationClock;

    struct ScriptBackend {
        reads: Vec<BracketRead>,
        /// Scripted retained-anchor facts for the dedicated membership
        /// operation (never the `AXWindows` capture path).
        retained: Vec<BracketRead>,
        calls: usize,
    }

    impl AxBackend for ScriptBackend {
        fn apply_frame(
            &mut self,
            _cmd: &crate::runtime_types::FrameCommand,
        ) -> crate::runtime_types::AxCompletion {
            crate::runtime_types::AxCompletion::Failed {
                reason: "unused".to_owned(),
            }
        }

        fn snapshot(&mut self) -> Result<Vec<crate::runtime::ObservedWindow>, String> {
            Ok(Vec::new())
        }

        fn capture_brackets(&mut self, wids: &[u32]) -> Vec<BracketRead> {
            self.calls += 1;
            self.reads
                .iter()
                .filter(|r| wids.contains(&r.wid))
                .cloned()
                .collect()
        }

        fn read_retained_membership(&mut self, wid: u32) -> Option<BracketRead> {
            self.retained.iter().find(|r| r.wid == wid).cloned()
        }
    }

    fn good_read() -> BracketRead {
        BracketRead {
            wid: 7,
            owner_pid: Some(4242),
            before_minimized: Some(false),
            before_hidden: Some(false),
            spaces: vec![3],
            frame: Some((10, 20, 300, 200)),
            after_minimized: Some(false),
            after_hidden: Some(false),
        }
    }

    fn pending_for(adapter: &str, core: &str) -> crate::runtime_shared::DeferredSelectionFocus {
        use tiler_core::directional::{OutputId, WindowId};
        use tiler_core::world_report::{AfterShown, AfterShownMember, AfterShownScope};
        let out = OutputId("macos-display-1".to_owned());
        let member = AfterShownMember {
            win: WindowId("4242_7".to_owned()),
            out: out.clone(),
            ws: "ws-a".to_owned(),
        };
        let scope = AfterShownScope {
            out: out.clone(),
            ws: "ws-a".to_owned(),
        };
        crate::runtime_shared::DeferredSelectionFocus {
            operation_id: "op-3".to_owned(),
            command_seq: 3,
            focus_id: "focus-3".to_owned(),
            issued_revision: 3,
            adapter_incarnation: adapter.to_owned(),
            core_generation: core.to_owned(),
            window: WindowId("4242_7".to_owned()),
            output: out,
            workspace: "ws-a".to_owned(),
            after_shown: AfterShown {
                op: "op-3".to_owned(),
                obs: 0,
                members: vec![member],
                views: vec![scope.clone()],
                selected: vec![scope],
                departing: Vec::new(),
            },
            route: crate::focus_route::FocusRoute::Slps,
            expected_sid: 3,
            app_generation: Some(1),
            prior_focus: Some("4242_7".to_owned()),
            prior_frontmost: Some(4242),
            proven_stamp: None,
            owner_queued: false,
        }
    }

    fn test_shared(pending: crate::runtime_shared::DeferredSelectionFocus) -> Arc<Mutex<Shared>> {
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
            topology_revision: 9,
            native_context: None,
            native_publication: None,
            creation_receipt_pending: false,
            native_cell: NativeContextCell::new(),
            select_pending: VecDeque::new(),
            select_busy: false,
            select_claim_pending: false,
            select_actuator: Default::default(),
            selection_focus_pending: Some(pending),
            discarded_focus_feedback: None,
            engine_inbox: None,
            arrival_captures: BTreeMap::new(),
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
            log: VecDeque::new(),
            test_wake: None,
            test_seq: 0,
            last_desired: Vec::new(),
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

    /// Shared fixture for worker-loop tests that own no selection intent:
    /// native mode with the same revision the scripted frame rows carry.
    pub(super) fn worker_shared() -> Arc<Mutex<Shared>> {
        let shared = test_shared(pending_for("adapter-1", "gen-1"));
        {
            let mut guard = lock_shared(&shared);
            guard.selection_focus_pending = None;
            guard.config.topology_mode = crate::runtime_types::TopologyMode::Native;
        }
        shared
    }

    #[test]
    fn feedback_retention_keeps_newest_real_attempts_over_pre_call_refusals() {
        use crate::runtime_types::AxCompletion;

        let real = |cmd_id, wid| EngineJob::AxResult {
            pid: 4242,
            generation: 1,
            cmd_id,
            wid,
            lane: Some(false),
            completion: AxCompletion::Applied {
                elapsed_ms: 1,
                readback_xywh: Some((0, 0, 10, 10)),
            },
            attempt_ms: Some(1),
        };
        let uncorrelated = |cmd_id| EngineJob::AxResult {
            pid: 4242,
            generation: 1,
            cmd_id,
            wid: 0,
            lane: None,
            completion: AxCompletion::Applied {
                elapsed_ms: 1,
                readback_xywh: Some((0, 0, 10, 10)),
            },
            attempt_ms: Some(1),
        };
        let refusal = |cmd_id| EngineJob::AxResult {
            pid: 4242,
            generation: 1,
            cmd_id,
            wid: 0,
            lane: None,
            completion: AxCompletion::FencedNoCall {
                reason: "withdrawn".to_owned(),
            },
            attempt_ms: None,
        };
        assert_eq!(Inbox::new(1).frame_feedback_capacity(), 1);
        assert_eq!(Inbox::new(2).frame_feedback_capacity(), 1);
        assert_eq!(Inbox::new(4).frame_feedback_capacity(), 3);
        let shared = test_shared(pending_for("adapter-1", "gen-1"));
        let inbox = Inbox::new(8);

        // Bounded retention keeps the newest real attempt; a pre-call
        // refusal never spends a slot, so both refusals still ride
        // unpaired and only the older real attempt drops counted.
        let mut completed = vec![refusal(1), real(2, 2), real(3, 3), refusal(4)];
        settle_buffered_frame_results(&inbox, &shared, 4242, 1, &mut completed, 1, false);
        assert_eq!(completed.len(), 1);
        assert!(matches!(
            &completed[0],
            EngineJob::AxResult { cmd_id: 3, .. }
        ));
        assert_eq!(lock_shared(&shared).diagnostics.result_dropped_full, 1);
        let stop = AtomicBool::new(false);
        assert!(matches!(
            inbox.recv(&stop),
            Some(EngineJob::AxResult { cmd_id: 1, .. })
        ));
        assert!(matches!(
            inbox.recv(&stop),
            Some(EngineJob::AxResult { cmd_id: 4, .. })
        ));
        assert_eq!(inbox.close_and_drain(), (0, 0));

        // A saturated lane drops the refusal rather than displacing the
        // newest real attempt, which stays resident for the next pair.
        let full = Inbox::new(1);
        assert!(full.try_send_data(real(9, 9)));
        let mut completed = vec![refusal(5), real(6, 6)];
        settle_buffered_frame_results(&full, &shared, 4242, 1, &mut completed, 1, false);
        assert_eq!(completed.len(), 1);
        assert!(matches!(
            &completed[0],
            EngineJob::AxResult { cmd_id: 6, .. }
        ));
        assert_eq!(lock_shared(&shared).diagnostics.result_dropped_full, 2);
        assert_eq!(full.close_and_drain(), (0, 1));

        // Latest-per-window coalescing happens before the bound: for
        // A-old, B, A-new with a two-result budget, A-old is superseded by
        // A-new and B keeps the second slot. Ancillary rows (the refusal
        // and the tokenless uncorrelated attempt) cannot evict either
        // correlated attempt, even though the uncorrelated one is newer.
        let shared = test_shared(pending_for("adapter-1", "gen-1"));
        let inbox = Inbox::new(8);
        let mut completed = vec![
            real(11, 7),
            real(12, 8),
            real(13, 7),
            refusal(14),
            uncorrelated(15),
        ];
        settle_buffered_frame_results(&inbox, &shared, 4242, 1, &mut completed, 2, false);
        assert_eq!(completed.len(), 2);
        assert!(matches!(
            &completed[0],
            EngineJob::AxResult { cmd_id: 12, .. }
        ));
        assert!(matches!(
            &completed[1],
            EngineJob::AxResult { cmd_id: 13, .. }
        ));
        // A nonfenced uncorrelated result is still real for drop accounting:
        // it is dropped as ancillary here, alongside the superseded real.
        assert_eq!(lock_shared(&shared).diagnostics.result_dropped_full, 2);
        // The refusal still rides unpaired when the lane has room.
        assert!(matches!(
            inbox.recv(&stop),
            Some(EngineJob::AxResult { cmd_id: 14, .. })
        ));
        assert_eq!(inbox.close_and_drain(), (0, 0));
    }

    #[test]
    fn membership_probe_uses_retained_anchor_not_ax_window_enumeration() {
        // Real bridge protocol with a scripted owner backend: a select-side
        // request is serviced by `serve_membership_probe` on the owning
        // thread through the dedicated `read_retained_membership` operation,
        // never through `capture_brackets`/`AXWindows`, and only an attested
        // exact singleton proves. Every gap refuses or refutes, never
        // guesses.
        let shared = test_shared(pending_for("adapter-1", "gen-1"));
        let slot = Arc::new(crate::detached_membership::MembershipProbeSlot::new());
        lock_shared(&shared).apps.insert(
            4242,
            crate::runtime_shared::AppRecord {
                generation: 1,
                terminated: false,
                rejected_seq: None,
                stop: Arc::new(AtomicBool::new(false)),
                frames: Arc::new(FrameSlot::new()),
                focus: Arc::new(FocusSlot::new()),
                membership: Arc::clone(&slot),
                ready: Arc::new(Mutex::new(Some(Ok(())))),
                worker: None,
                worker_name: "test-4242".to_owned(),
            },
        );
        let probe = crate::detached_membership::MembershipProbe::new(Arc::clone(&shared));
        let read_member = |backend: &mut ScriptBackend, member: &str, surface: u64| {
            let member = member.to_owned();
            let requester = {
                let probe = probe.clone();
                std::thread::spawn(move || probe.read_membership(&member, 1, surface))
            };
            let deadline = Instant::now() + std::time::Duration::from_secs(2);
            while !serve_membership_probe(backend, 1, &slot) {
                assert!(
                    Instant::now() < deadline,
                    "owner never saw the membership request"
                );
                std::thread::yield_now();
            }
            requester.join().expect("requester joins")
        };

        // Exact lifetime on exactly the frozen surface, with the security
        // degradation disabled: the retained anchor alone supplies it (the
        // `AXWindows` capture path is empty).
        let mut backend = ScriptBackend {
            reads: Vec::new(),
            retained: vec![good_read()],
            calls: 0,
        };
        assert_eq!(read_member(&mut backend, "4242_7", 3), Ok(true));
        assert_eq!(backend.calls, 0, "membership proof must not enumerate AX");

        // The reverse: a valid `AXWindows` capture cannot stand in for a
        // missing retained anchor.
        let mut backend = ScriptBackend {
            reads: vec![good_read()],
            retained: Vec::new(),
            calls: 0,
        };
        assert!(read_member(&mut backend, "4242_7", 3).is_err());

        // A readable move is a definite "not here".
        let mut backend = ScriptBackend {
            reads: Vec::new(),
            retained: vec![good_read()],
            calls: 0,
        };
        assert_eq!(read_member(&mut backend, "4242_7", 4), Ok(false));

        // Split View (more than one Space) is readable but not the exact
        // singleton.
        let mut split = good_read();
        split.spaces = vec![3, 4];
        let mut backend = ScriptBackend {
            reads: Vec::new(),
            retained: vec![split],
            calls: 0,
        };
        assert_eq!(read_member(&mut backend, "4242_7", 3), Ok(false));

        // Unreadable membership refuses.
        let mut unreadable = good_read();
        unreadable.spaces = Vec::new();
        let mut backend = ScriptBackend {
            reads: Vec::new(),
            retained: vec![unreadable],
            calls: 0,
        };
        assert!(read_member(&mut backend, "4242_7", 3).is_err());

        // Unattested owner identity (a reused wid) refuses.
        let mut reused = good_read();
        reused.owner_pid = None;
        let mut backend = ScriptBackend {
            reads: Vec::new(),
            retained: vec![reused],
            calls: 0,
        };
        assert!(read_member(&mut backend, "4242_7", 3).is_err());

        // A foreign owner attestation never proves this member.
        let mut foreign = good_read();
        foreign.owner_pid = Some(9999);
        let mut backend = ScriptBackend {
            reads: Vec::new(),
            retained: vec![foreign],
            calls: 0,
        };
        assert!(read_member(&mut backend, "4242_7", 3).is_err());

        // Capture3 Away regression: the true fullscreen member w0 WID 10747
        // is offscreen (valid) on the target SID 320, while AXWindows listed
        // only the windowed sibling w1 WID 10808. The retained anchor still
        // proves w0 even though the capture path returns nothing for it.
        let away_member = BracketRead {
            wid: 10_747,
            owner_pid: Some(4242),
            before_minimized: Some(false),
            before_hidden: Some(false),
            spaces: vec![320],
            frame: Some((0, 0, 2240, 1260)),
            after_minimized: Some(false),
            after_hidden: Some(false),
        };
        let windowed_sibling = BracketRead {
            wid: 10_808,
            spaces: vec![319],
            ..away_member.clone()
        };
        let mut backend = ScriptBackend {
            reads: vec![windowed_sibling],
            retained: vec![away_member.clone()],
            calls: 0,
        };
        assert_eq!(
            read_member(&mut backend, "4242_10747", 320),
            Ok(true),
            "an offscreen fullscreen member absent from AXWindows must prove"
        );

        // Unknown owner (no live app record for the pid) refuses.
        assert!(
            probe.read_membership("9999_7", 1, 3).is_err(),
            "a bare pid with no live AX owner never proves"
        );
        assert!(
            probe.read_membership("4242_7", 2, 3).is_err(),
            "a replacement process generation cannot prove the frozen grant"
        );
    }

    #[test]
    fn static_repeat_captures_once() {
        let shared = test_shared(pending_for("adapter-1", "gen-1"));
        let cell = lock_shared(&shared).native_cell.clone();
        let inbox = Arc::new(Inbox::new(8));
        let mut backend = ScriptBackend {
            reads: vec![good_read()],
            retained: Vec::new(),
            calls: 0,
        };
        let mut last = None;
        assert!(maybe_send_arrival_capture(
            &mut backend,
            4242,
            1,
            &shared,
            &cell,
            &inbox,
            &mut last
        ));
        assert!(last.is_some());
        assert_eq!(backend.calls, 1);
        assert!(!maybe_send_arrival_capture(
            &mut backend,
            4242,
            1,
            &shared,
            &cell,
            &inbox,
            &mut last
        ));
        assert_eq!(backend.calls, 1, "repeat never re-reads native legs");
    }

    #[test]
    fn empty_capture_attempts_once() {
        let shared = test_shared(pending_for("adapter-1", "gen-1"));
        let cell = lock_shared(&shared).native_cell.clone();
        let inbox = Arc::new(Inbox::new(8));
        let mut backend = ScriptBackend {
            reads: Vec::new(),
            retained: Vec::new(),
            calls: 0,
        };
        let mut last = None;
        assert!(!maybe_send_arrival_capture(
            &mut backend,
            4242,
            1,
            &shared,
            &cell,
            &inbox,
            &mut last
        ));
        assert!(last.is_some(), "empty attempt still records the key");
        assert_eq!(backend.calls, 1);
        assert!(!maybe_send_arrival_capture(
            &mut backend,
            4242,
            1,
            &shared,
            &cell,
            &inbox,
            &mut last
        ));
        assert_eq!(backend.calls, 1, "empty never retries on later multiplex");
    }

    #[test]
    fn full_queue_capture_attempts_once() {
        let shared = test_shared(pending_for("adapter-1", "gen-1"));
        let cell = lock_shared(&shared).native_cell.clone();
        let inbox = Arc::new(Inbox::new(0));
        let mut backend = ScriptBackend {
            reads: vec![good_read()],
            retained: Vec::new(),
            calls: 0,
        };
        let mut last = None;
        assert!(!maybe_send_arrival_capture(
            &mut backend,
            4242,
            1,
            &shared,
            &cell,
            &inbox,
            &mut last
        ));
        assert!(last.is_some(), "full-queue attempt still records the key");
        assert_eq!(backend.calls, 1);
        assert!(!maybe_send_arrival_capture(
            &mut backend,
            4242,
            1,
            &shared,
            &cell,
            &inbox,
            &mut last
        ));
        assert_eq!(
            backend.calls, 1,
            "full queue never retries on later multiplex"
        );
    }

    #[test]
    fn context_change_same_revision_allows_fresh() {
        let shared = test_shared(pending_for("adapter-1", "gen-1"));
        let cell = lock_shared(&shared).native_cell.clone();
        let inbox = Arc::new(Inbox::new(8));
        let mut backend = ScriptBackend {
            reads: vec![good_read()],
            retained: Vec::new(),
            calls: 0,
        };
        let mut last = None;
        assert!(maybe_send_arrival_capture(
            &mut backend,
            4242,
            1,
            &shared,
            &cell,
            &inbox,
            &mut last
        ));
        assert!(!maybe_send_arrival_capture(
            &mut backend,
            4242,
            1,
            &shared,
            &cell,
            &inbox,
            &mut last
        ));
        assert_eq!(backend.calls, 1);
        cell.request_reread();
        assert!(maybe_send_arrival_capture(
            &mut backend,
            4242,
            1,
            &shared,
            &cell,
            &inbox,
            &mut last
        ));
        assert_eq!(
            backend.calls, 2,
            "context generation change allows one fresh"
        );
        assert!(!maybe_send_arrival_capture(
            &mut backend,
            4242,
            1,
            &shared,
            &cell,
            &inbox,
            &mut last
        ));
        assert_eq!(backend.calls, 2);
    }

    #[test]
    fn tuple_change_allows_fresh() {
        let shared = test_shared(pending_for("adapter-1", "gen-1"));
        let cell = lock_shared(&shared).native_cell.clone();
        let inbox = Arc::new(Inbox::new(8));
        let mut backend = ScriptBackend {
            reads: vec![good_read()],
            retained: Vec::new(),
            calls: 0,
        };
        let mut last = None;
        assert!(maybe_send_arrival_capture(
            &mut backend,
            4242,
            1,
            &shared,
            &cell,
            &inbox,
            &mut last
        ));
        assert_eq!(backend.calls, 1);
        lock_shared(&shared)
            .selection_focus_pending
            .as_mut()
            .expect("pending")
            .core_generation = "gen-2".to_owned();
        assert!(maybe_send_arrival_capture(
            &mut backend,
            4242,
            1,
            &shared,
            &cell,
            &inbox,
            &mut last
        ));
        assert_eq!(backend.calls, 2, "core generation change allows one fresh");
        lock_shared(&shared)
            .selection_focus_pending
            .as_mut()
            .expect("pending")
            .adapter_incarnation = "adapter-2".to_owned();
        assert!(maybe_send_arrival_capture(
            &mut backend,
            4242,
            1,
            &shared,
            &cell,
            &inbox,
            &mut last
        ));
        assert_eq!(
            backend.calls, 3,
            "adapter incarnation change allows one fresh"
        );
        assert!(!maybe_send_arrival_capture(
            &mut backend,
            4242,
            1,
            &shared,
            &cell,
            &inbox,
            &mut last
        ));
        assert_eq!(backend.calls, 3);
    }
}

/// Settlement-fence regressions: `wait_app_settled_for_test` must not return
/// before blocked actuation completes, and must settle (not hang) on the
/// terminal no-frame paths: redundant-skip, latest-wins supersession, and
/// stop. Offline only: gated fakes, no live desktop.
#[cfg(test)]
mod settled_fence_tests {
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    use crate::runtime::{
        AxCompletion, AxObservation, FrameCommand, ObservedWindow, Runtime, RuntimeConfig,
        ScopedObservation, ShutdownOutcome, SubmitOutcome, WindowSizeHints,
    };
    use crate::runtime_backend::{AxBackend, AxBackendFactory, NativeInputStub};
    use crate::runtime_types::ScopedWindowMeta;
    use crate::runtime_types::{ScopedBackendSnapshot, TopologyMode};

    const PID: u32 = 4242;
    const SETTLED: Duration = Duration::from_secs(5);

    struct GateState {
        applied: Vec<(String, (i32, i32, i32, i32))>,
        entered: u64,
        open: bool,
        windows: Vec<ObservedWindow>,
        meta: Vec<ScopedWindowMeta>,
        revision: u64,
        shutdown_open: bool,
        shutdown_entered: u64,
        recovery: Option<RecoveryProbe>,
    }

    struct RecoveryProbe {
        release_startup: Option<std::sync::mpsc::Receiver<()>>,
        parked: std::sync::mpsc::Sender<u64>,
    }

    type SharedGate = Arc<(Mutex<GateState>, Condvar)>;

    struct GateFactory {
        state: SharedGate,
    }

    impl AxBackendFactory for GateFactory {
        fn create(&self, _pid: u32) -> Result<Box<dyn AxBackend>, String> {
            Ok(Box::new(GateBackend {
                state: Arc::clone(&self.state),
                cell: None,
                seen: None,
            }))
        }
    }

    struct GateBackend {
        state: SharedGate,
        cell: Option<crate::runtime_shared::NativeContextCell>,
        seen: Option<u64>,
    }

    impl AxBackend for GateBackend {
        fn bind_effect_hook(&mut self, hook: &crate::runtime_backend::EffectHook) {
            if self.state.0.lock().expect("mutex").recovery.is_some() {
                self.cell = Some(hook.cell.clone());
            }
        }

        fn poll_scoped(
            &mut self,
            _stop: &std::sync::atomic::AtomicBool,
        ) -> Option<Result<ScopedBackendSnapshot, String>> {
            let (ctx, generation) = self.cell.as_ref()?.load_versioned();
            let changed = self.seen.replace(generation) != Some(generation);
            let revision = self.state.0.lock().expect("mutex").revision;
            (changed && ctx.is_some_and(|ctx| ctx.revision == revision))
                .then(|| self.snapshot_scoped())
        }

        fn next_poll_deadline(&self) -> Option<std::time::Instant> {
            if let Some(recovery) = &self.state.0.lock().expect("mutex").recovery {
                let _ = recovery
                    .parked
                    .send(self.seen.expect("polled the native cell"));
            }
            None
        }

        fn apply_frame(&mut self, cmd: &FrameCommand) -> AxCompletion {
            let (lock, wake) = &*self.state;
            let mut guard = lock.lock().expect("mutex");
            // Entry signal first: a test waits for this to prove the worker
            // took a batch and parked inside actuation (event, not sleep).
            guard.entered += 1;
            wake.notify_all();
            // Bounded gate: proceeds when the test opens, or after the bound
            // (never strands teardown on a forgotten open).
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !guard.open {
                let now = std::time::Instant::now();
                if now >= deadline {
                    break;
                }
                guard = wake.wait_timeout(guard, deadline - now).expect("mutex").0;
            }
            guard
                .applied
                .push((cmd.window.clone(), (cmd.x, cmd.y, cmd.w, cmd.h)));
            AxCompletion::Applied {
                elapsed_ms: 0,
                readback_xywh: None,
            }
        }

        fn snapshot(&mut self) -> Result<Vec<ObservedWindow>, String> {
            Ok(self.state.0.lock().expect("mutex").windows.clone())
        }

        fn snapshot_scoped(&mut self) -> Result<ScopedBackendSnapshot, String> {
            // Fixture-only scoped read: actual state windows plus the
            // handbuilt ordinary neutral meta and the published topology
            // revision. Never a live SLS/CG read; the resolver is scripted
            // at `update_topology_with`. The oracle is complete over the
            // fixture's own inventory (sorted owner wids), so a removal the
            // test submits proves absence instead of retaining unknown.
            let mut guard = self.state.0.lock().expect("mutex");
            let mut owner_wids: Vec<u32> = guard.windows.iter().map(|w| w.wid).collect();
            owner_wids.sort_unstable();
            let snapshot = ScopedBackendSnapshot {
                windows: guard.windows.clone(),
                focused_wid: None,
                focus_cg_owned: true,
                focus_evidence: None,
                sys_focus: None,
                global_focus: None,
                meta: guard.meta.clone(),
                excluded: 0,
                excluded_reasons: Vec::new(),
                cg_complete: true,
                cg_owner_wids: owner_wids,
                cg_alive: Vec::new(),
                revision: guard.revision,
            };
            let release = guard
                .recovery
                .as_mut()
                .and_then(|probe| probe.release_startup.take());
            if let Some(release) = release {
                self.seen = Some(self.cell.as_ref().expect("bound cell").load_versioned().1);
                self.state.1.notify_all();
                drop(guard);
                release
                    .recv_timeout(SETTLED)
                    .expect("released startup read");
            }
            Ok(snapshot)
        }

        fn shutdown(&mut self) -> Result<(), String> {
            let (lock, wake) = &*self.state;
            let mut guard = lock.lock().expect("mutex");
            // Teardown-entry signal: proves the worker reached teardown
            // (its terminal mark is already recorded) before the test
            // fences. Bounded like the apply gate.
            guard.shutdown_entered += 1;
            wake.notify_all();
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !guard.shutdown_open {
                let now = std::time::Instant::now();
                if now >= deadline {
                    break;
                }
                guard = wake.wait_timeout(guard, deadline - now).expect("mutex").0;
            }
            Ok(())
        }
    }

    fn plain(wid: u32, x: i32, y: i32, w: i32, h: i32) -> ObservedWindow {
        ObservedWindow {
            wid,
            x,
            y,
            w,
            h,
            floating: false,
            fullscreen: false,
            hints: WindowSizeHints {
                min_w: None,
                min_h: None,
                max_w: None,
                max_h: None,
            },
        }
    }

    fn start_gate(
        windows: Vec<ObservedWindow>,
        open: bool,
    ) -> (
        crate::runtime::RuntimeHandle,
        Arc<(Mutex<GateState>, Condvar)>,
    ) {
        let state = Arc::new((
            Mutex::new(GateState {
                applied: Vec::new(),
                entered: 0,
                open,
                windows,
                meta: Vec::new(),
                revision: 0,
                shutdown_open: true,
                shutdown_entered: 0,
                recovery: None,
            }),
            Condvar::new(),
        ));
        let handle = Runtime::start(
            RuntimeConfig::default(),
            Arc::new(GateFactory {
                state: Arc::clone(&state),
            }),
            Arc::new(NativeInputStub),
        )
        .expect("runtime starts offline");
        // The worker publishes its startup snapshot as sequence 1, so the
        // test owns the sequence space from 2 on.
        (handle, state)
    }

    /// Single-display native fixture topology: one 1440x900 display whose
    /// SLS row homes the single Space `SID` as current, so the derived
    /// context actuates exactly that domain with work area (0,0,1440,900).
    const SID: u64 = 277;
    const UUID: &str = "37AC4E19-0000-4000-8000-123456789ABC";

    fn scoped_topology() -> crate::topology::TopologySnapshot {
        scoped_topology_with_width(1440.0)
    }

    fn scoped_topology_with_width(width: f64) -> crate::topology::TopologySnapshot {
        use crate::ffi::{DisplayRect, NsDisplay, SlsDisplayRow};
        let ns = vec![NsDisplay {
            cg_id: 1,
            uuid: Some(UUID.to_owned()),
            frame: DisplayRect {
                x: 0.0,
                y: 0.0,
                w: 1440.0,
                h: 900.0,
            },
            visible: DisplayRect {
                x: 0.0,
                y: 0.0,
                w: width,
                h: 900.0,
            },
            scale: 2.0,
        }];
        let rows = vec![SlsDisplayRow {
            identifier: Some(UUID.to_owned()),
            spaces: vec![SID],
            current: Some(SID),
        }];
        crate::topology::build_snapshot(&ns, &rows, Some(false))
    }

    /// Ordinary neutral raw facts for one fixture window, homed to the
    /// fixture Space: `AXWindow`/`AXStandardWindow` classifies Normal,
    /// non-modal, resizable, layer 0, regular policy — the sanctioned
    /// roster shape, so the core holds nothing.
    fn scoped_meta(wid: u32) -> ScopedWindowMeta {
        ScopedWindowMeta {
            wid,
            spaces: vec![SID],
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
        }
    }

    /// Native-mode gate: same GateBackend fixture, but the runtime runs the
    /// native topology (scripted `User` Space types, no live SLS reads) and
    /// the backend serves scoped snapshots with the ordinary meta above.
    /// `windows` preload the fixture truth before launch, so the worker's
    /// startup snapshot (sequence 1) already carries them.
    fn start_scoped_gate(
        windows: Vec<ObservedWindow>,
        open: bool,
    ) -> (
        crate::runtime::RuntimeHandle,
        Arc<(Mutex<GateState>, Condvar)>,
    ) {
        let snapshot = scoped_topology();
        let revision = snapshot.revision;
        let meta = windows.iter().map(|w| scoped_meta(w.wid)).collect();
        let state = Arc::new((
            Mutex::new(GateState {
                applied: Vec::new(),
                entered: 0,
                open,
                windows,
                meta,
                revision,
                shutdown_open: true,
                shutdown_entered: 0,
                recovery: None,
            }),
            Condvar::new(),
        ));
        let config = RuntimeConfig {
            topology_mode: TopologyMode::Native,
            ..RuntimeConfig::default()
        };
        let handle = Runtime::start(
            config,
            Arc::new(GateFactory {
                state: Arc::clone(&state),
            }),
            Arc::new(NativeInputStub),
        )
        .expect("runtime starts offline");
        handle.update_topology_with(snapshot, &|_| Some(crate::ffi::SlsSpaceType::User));
        // The worker publishes its startup snapshot as sequence 1, so the
        // test owns the sequence space from 2 on.
        (handle, state)
    }

    /// Native-mode observation submit: routes to the current fixture domain
    /// with the ordinary meta, the published revision, and no focus legs
    /// (focus stays unfocused, never guessed). Mirrors the fixture
    /// `snapshot_scoped` fields so worker readbacks compare equal; the
    /// oracle is complete over the submitted inventory (sorted owner
    /// wids), so a submitted removal proves absence.
    fn submit_scoped(
        handle: &crate::runtime::RuntimeHandle,
        pid: u32,
        generation: u64,
        seq: u64,
        windows: Vec<ObservedWindow>,
        revision: u64,
    ) -> SubmitOutcome {
        let meta = windows.iter().map(|w| scoped_meta(w.wid)).collect();
        let mut owner_wids: Vec<u32> = windows.iter().map(|w| w.wid).collect();
        owner_wids.sort_unstable();
        handle.submit_scoped_observation(ScopedObservation {
            pid,
            generation,
            seq,
            windows,
            focused_wid: None,
            revision,
            frontmost_pid: None,
            ax_focus: None,
            cg_owned: true,
            meta,
            cg_complete: true,
            cg_owner_wids: owner_wids,
        })
    }

    fn arm_scoped_read(state: &Arc<(Mutex<GateState>, Condvar)>) -> std::sync::mpsc::Sender<()> {
        let (release, gate) = std::sync::mpsc::channel();
        state
            .0
            .lock()
            .expect("mutex")
            .recovery
            .as_mut()
            .unwrap()
            .release_startup = Some(gate);
        release
    }

    fn wait_scoped_read(state: &Arc<(Mutex<GateState>, Condvar)>) {
        let guard = state
            .1
            .wait_timeout_while(state.0.lock().expect("mutex"), SETTLED, |guard| {
                guard.recovery.as_ref().unwrap().release_startup.is_some()
            })
            .expect("mutex")
            .0;
        assert!(guard.recovery.as_ref().unwrap().release_startup.is_none());
    }

    fn observe_recovery_parks(
        state: &Arc<(Mutex<GateState>, Condvar)>,
    ) -> std::sync::mpsc::Receiver<u64> {
        let (parked, parks) = std::sync::mpsc::channel();
        state.0.lock().expect("mutex").recovery = Some(RecoveryProbe {
            release_startup: None,
            parked,
        });
        parks
    }

    fn wait_first_outcome(handle: &crate::runtime::RuntimeHandle, outcome: &str, count: usize) {
        handle
            .wait_log_for_test(SETTLED, |entries| {
                entries
                    .iter()
                    .filter(|e| e.pid == PID && e.ref_id == 1 && e.outcome == outcome)
                    .count()
                    >= count
            })
            .expect("engine processed the first snapshot");
    }

    fn publish_scoped_topology(handle: &crate::runtime::RuntimeHandle) {
        handle.update_topology_with(scoped_topology(), &|_| Some(crate::ffi::SlsSpaceType::User));
    }

    fn wait_recovered_window(handle: &crate::runtime::RuntimeHandle) {
        let window = format!("{PID}_7");
        handle
            .wait_desired_for_test(SETTLED, |frames| frames.iter().any(|f| f.window == window))
            .expect("identical recovery reread reached the runtime");
    }

    fn start_rejected_owner() -> (
        crate::runtime::RuntimeHandle,
        SharedGate,
        u64,
        std::sync::mpsc::Receiver<u64>,
    ) {
        let (handle, state) = start_scoped_gate(vec![plain(7, 0, 0, 1440, 900)], true);
        let parks = observe_recovery_parks(&state);
        let release = arm_scoped_read(&state);
        let generation = handle.launch_app(PID).expect("worker launched");
        wait_scoped_read(&state);
        handle.invalidate_topology();
        release.send(()).expect("startup read in flight");
        wait_first_outcome(&handle, "no-context-rejected", 1);
        (handle, state, generation, parks)
    }

    fn park_after(parks: &std::sync::mpsc::Receiver<u64>, previous: u64) -> u64 {
        let deadline = std::time::Instant::now() + SETTLED;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!remaining.is_zero(), "worker parked after reread");
            let generation = parks
                .recv_timeout(remaining)
                .expect("worker parked after reread");
            if generation != previous {
                return generation;
            }
        }
    }

    #[test]
    fn no_context_rejection_recovers_with_identical_topology_and_windows() {
        let (handle, _, generation, parks) = start_rejected_owner();
        let missing = parks
            .recv_timeout(SETTLED)
            .expect("worker parked without context");
        publish_scoped_topology(&handle);
        wait_recovered_window(&handle);
        let recovered = park_after(&parks, missing);
        assert!(handle.wait_app_settled_for_test(PID, generation, SETTLED));
        // Actuation can earn a separate observation carrying frame feedback.
        let published = handle.diagnostics().observations_published;
        handle.request_owner_reread();
        park_after(&parks, recovered);
        assert_eq!(handle.diagnostics().observations_published, published);
    }

    #[test]
    fn no_context_rejection_parks_without_resending() {
        let (handle, state, _, parks) = start_rejected_owner();
        let missing = parks
            .recv_timeout(SETTLED)
            .expect("worker parked without context");
        let release = arm_scoped_read(&state);
        publish_scoped_topology(&handle);
        wait_scoped_read(&state);
        handle.invalidate_topology();
        release.send(()).expect("recovery read in flight");
        park_after(&parks, missing);
        assert_eq!(handle.diagnostics().observations_published, 1);
    }

    #[test]
    fn stale_revision_rejection_recovers_after_topology_returns() {
        let (handle, state) = start_scoped_gate(vec![plain(7, 0, 0, 1440, 900)], true);
        let _parks = observe_recovery_parks(&state);
        let release = arm_scoped_read(&state);
        handle.launch_app(PID).expect("worker launched");
        wait_scoped_read(&state);
        handle.update_topology_with(scoped_topology_with_width(1400.0), &|_| {
            Some(crate::ffi::SlsSpaceType::User)
        });
        release.send(()).expect("startup read in flight");
        wait_first_outcome(&handle, "stale-revision-rejected", 1);
        publish_scoped_topology(&handle);
        wait_recovered_window(&handle);
    }

    #[derive(Clone, Copy)]
    enum EmissionLoss {
        Initial,
        Retry,
        BeforeRetryAccept,
        TerminateBlocksRetry,
        RestoredBeforeRetry,
    }

    fn recover_after_emission_loss(loss: EmissionLoss) {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let (handle, state) = start_scoped_gate(vec![plain(7, 0, 0, 1440, 900)], true);
        let parks = Mutex::new(observe_recovery_parks(&state));
        let handle = Arc::new(handle);
        const OTHER_PID: u32 = PID + 1;
        if matches!(loss, EmissionLoss::TerminateBlocksRetry) {
            let generation = handle
                .launch_app(OTHER_PID)
                .expect("second worker launched");
            assert!(handle.wait_app_settled_for_test(OTHER_PID, generation, SETTLED));
            let weak_handle = Arc::downgrade(&handle);
            let calls = AtomicUsize::new(0);
            handle.set_midflight_hook_for_test(Some(Arc::new(move || {
                if calls.fetch_add(1, Ordering::Relaxed) == 1
                    && let Some(handle) = weak_handle.upgrade()
                {
                    handle.invalidate_topology();
                }
            })));
        }
        if matches!(loss, EmissionLoss::BeforeRetryAccept) {
            let weak_handle = Arc::downgrade(&handle);
            handle.set_midflight_hook_for_test(Some(Arc::new(move || {
                let weak_handle = weak_handle.clone();
                crate::world_dispatch::RETRY_MIDFLIGHT_HOOK.with_borrow_mut(|hook| {
                    *hook = Some(Arc::new(move || {
                        if let Some(handle) = weak_handle.upgrade() {
                            handle.invalidate_topology();
                        }
                    }));
                });
            })));
        }
        let weak_handle = Arc::downgrade(&handle);
        let calls = AtomicUsize::new(0);
        handle.set_post_accept_hook_for_test(Some(Arc::new(move || {
            let Some(handle) = weak_handle.upgrade() else {
                return;
            };
            match calls.fetch_add(1, Ordering::Relaxed) {
                0 if matches!(loss, EmissionLoss::TerminateBlocksRetry) => {
                    assert!(matches!(
                        handle.terminate_app(OTHER_PID),
                        crate::runtime::TerminateOutcome::Terminated { .. }
                    ));
                }
                0 => {
                    let parks = parks.lock().expect("park receiver");
                    let initial = parks
                        .recv_timeout(SETTLED)
                        .expect("worker parked before loss");
                    handle.invalidate_topology();
                    if !matches!(loss, EmissionLoss::Initial) {
                        publish_scoped_topology(&handle);
                        // Let the owner consume the recovery wake before the engine retries.
                        let parked = park_after(&parks, initial);
                        if parked == initial + 1 {
                            assert_eq!(park_after(&parks, parked), initial + 2);
                        } else {
                            assert_eq!(parked, initial + 2);
                        }
                    }
                }
                1 if matches!(loss, EmissionLoss::Retry) => handle.invalidate_topology(),
                _ => {}
            }
        })));
        let generation = handle.launch_app(PID).expect("worker launched");
        let refusals = if matches!(loss, EmissionLoss::Retry | EmissionLoss::BeforeRetryAccept) {
            2
        } else {
            1
        };
        wait_first_outcome(&handle, "stale-observation", refusals);
        if !matches!(loss, EmissionLoss::RestoredBeforeRetry) {
            // The engine must finish deciding whether it can retry before context returns.
            assert!(handle.flush(SETTLED));
            publish_scoped_topology(&handle);
        }
        wait_recovered_window(&handle);
        if matches!(loss, EmissionLoss::RestoredBeforeRetry) {
            assert!(handle.wait_app_settled_for_test(PID, generation, SETTLED));
            assert_eq!(handle.rejected_scoped_seq_for_test(PID), None);
            let published = handle.diagnostics().observations_published;
            handle.request_owner_reread();
            assert!(handle.wait_app_settled_for_test(PID, generation, SETTLED));
            assert_eq!(handle.diagnostics().observations_published, published);
        }
    }

    #[test]
    fn topology_loss_at_emission_recovers_on_identical_reread() {
        recover_after_emission_loss(EmissionLoss::Initial);
    }

    #[test]
    fn topology_loss_on_emission_retry_recovers_on_identical_reread() {
        recover_after_emission_loss(EmissionLoss::Retry);
    }

    #[test]
    fn topology_loss_before_retry_acceptance_recovers_on_identical_reread() {
        recover_after_emission_loss(EmissionLoss::BeforeRetryAccept);
    }

    #[test]
    fn terminate_blocking_retry_then_losing_topology_still_recovers() {
        recover_after_emission_loss(EmissionLoss::TerminateBlocksRetry);
    }

    #[test]
    fn restored_topology_can_use_existing_emission_retry() {
        recover_after_emission_loss(EmissionLoss::RestoredBeforeRetry);
    }

    fn scoped_revision(state: &Arc<(Mutex<GateState>, Condvar)>) -> u64 {
        state.0.lock().expect("mutex").revision
    }

    fn open(state: &Arc<(Mutex<GateState>, Condvar)>) {
        let (lock, wake) = &**state;
        lock.lock().expect("mutex").open = true;
        wake.notify_all();
    }

    fn hold_shutdown(state: &Arc<(Mutex<GateState>, Condvar)>) {
        let (lock, _) = &**state;
        lock.lock().expect("mutex").shutdown_open = false;
    }

    fn release_shutdown(state: &Arc<(Mutex<GateState>, Condvar)>) {
        let (lock, wake) = &**state;
        lock.lock().expect("mutex").shutdown_open = true;
        wake.notify_all();
    }

    fn applied_for(
        state: &Arc<(Mutex<GateState>, Condvar)>,
        window: &str,
    ) -> Vec<(i32, i32, i32, i32)> {
        state
            .0
            .lock()
            .expect("mutex")
            .applied
            .iter()
            .filter(|(w, _)| w == window)
            .map(|(_, rect)| *rect)
            .collect()
    }

    /// Bounded event wait for the worker to enter actuation `want` times.
    fn wait_entered(state: &Arc<(Mutex<GateState>, Condvar)>, want: u64) -> bool {
        let (lock, wake) = &**state;
        let deadline = std::time::Instant::now() + SETTLED;
        let mut guard = lock.lock().expect("mutex");
        while guard.entered < want {
            let now = std::time::Instant::now();
            if now >= deadline {
                return false;
            }
            guard = wake.wait_timeout(guard, deadline - now).expect("mutex").0;
        }
        true
    }

    /// Bounded event wait for the worker to enter backend teardown.
    fn wait_shutdown_entered(state: &Arc<(Mutex<GateState>, Condvar)>) -> bool {
        let (lock, wake) = &**state;
        let deadline = std::time::Instant::now() + SETTLED;
        let mut guard = lock.lock().expect("mutex");
        while guard.shutdown_entered < 1 {
            let now = std::time::Instant::now();
            if now >= deadline {
                return false;
            }
            guard = wake.wait_timeout(guard, deadline - now).expect("mutex").0;
        }
        true
    }

    #[test]
    fn fence_does_not_return_before_blocked_actuation() {
        // The startup snapshot is empty, so the test's batch is the only
        // one carrying commands: exactly one actuation follows.
        let (handle, state) = start_scoped_gate(Vec::new(), false);
        let generation = handle.launch_app(PID).expect("launch");
        let revision = scoped_revision(&state);
        assert_eq!(
            submit_scoped(
                &handle,
                PID,
                generation,
                2,
                vec![plain(7, 0, 0, 960, 1080)],
                revision
            ),
            SubmitOutcome::Accepted
        );
        assert!(handle.flush(Duration::from_secs(5)));
        // Prove the worker took the batch and parked inside the closed
        // gate before asserting the fence times out.
        assert!(wait_entered(&state, 1), "worker never entered actuation");
        // No mark can drain through the dispatched revision while the
        // worker is parked: the fence must time out, not return early.
        assert!(
            !handle.wait_app_settled_for_test(PID, generation, Duration::from_millis(300)),
            "fence returned before blocked actuation completed"
        );
        assert!(
            applied_for(&state, "4242_7").is_empty(),
            "closed gate must withhold actuation"
        );
        open(&state);
        assert!(
            handle.wait_app_settled_for_test(PID, generation, SETTLED),
            "fence did not settle after the gate opened"
        );
        assert_eq!(applied_for(&state, "4242_7").len(), 1);
        let report = handle.shutdown(Duration::from_secs(5));
        assert_eq!(report.outcome, ShutdownOutcome::Clean);
    }

    #[test]
    fn fence_settles_redundant_no_frame_path() {
        // Backend truth already matches the plan: the worker must skip every
        // command (no AxResult, no applied frame) and still settle.
        // Single-window plan on the fixture work area (0,0,1440,900) with
        // Single-window plan on the fixture work area (0,0,1440,900) with
        // the Phase 1 outer gap (8 each side): (8,8,1424,884).
        let windows = vec![plain(7, 8, 8, 1424, 884)];
        let (handle, state) = start_scoped_gate(windows.clone(), true);
        let generation = handle.launch_app(PID).expect("launch");
        let revision = scoped_revision(&state);
        assert_eq!(
            submit_scoped(&handle, PID, generation, 2, windows, revision),
            SubmitOutcome::Accepted
        );
        assert!(handle.flush(Duration::from_secs(5)));
        assert!(
            handle.wait_app_settled_for_test(PID, generation, SETTLED),
            "fence did not settle the redundant path"
        );
        assert!(
            applied_for(&state, "4242_7").is_empty(),
            "redundant desired geometry must take no write"
        );
        assert!(
            handle.diagnostics().frames_redundant_skipped >= 1,
            "expected a worker redundant skip: {:?}",
            handle.diagnostics()
        );
        let report = handle.shutdown(Duration::from_secs(5));
        assert_eq!(report.outcome, ShutdownOutcome::Clean);
    }

    #[test]
    fn fence_settles_latest_wins_supersession() {
        // The worker parks inside the first command of a two-command batch
        // while a newer plan lands: the started command finishes, the rest
        // of the taken batch fences as superseded, and the latest plan
        // actuates. Entry order is deterministic: exactly two writes total,
        // the last one for the first window matching the latest plan.
        let (handle, state) = start_scoped_gate(Vec::new(), false);
        let generation = handle.launch_app(PID).expect("launch");
        let revision = scoped_revision(&state);
        assert_eq!(
            submit_scoped(
                &handle,
                PID,
                generation,
                2,
                vec![plain(7, 0, 0, 960, 1080), plain(8, 960, 0, 960, 1080)],
                revision
            ),
            SubmitOutcome::Accepted
        );
        assert!(handle.flush(Duration::from_secs(5)));
        // Parked inside the taken batch: the next plan supersedes the rest.
        assert!(wait_entered(&state, 1), "worker never entered actuation");
        assert_eq!(
            submit_scoped(
                &handle,
                PID,
                generation,
                3,
                vec![plain(7, 0, 0, 960, 1080)],
                revision
            ),
            SubmitOutcome::Accepted
        );
        assert!(handle.flush(Duration::from_secs(5)));
        open(&state);
        assert!(
            handle.wait_app_settled_for_test(PID, generation, SETTLED),
            "fence did not settle supersession"
        );
        // One started write from the superseded batch plus the latest plan:
        // two writes total, and the first window ends on the latest geometry.
        let total = applied_for(&state, "4242_7").len() + applied_for(&state, "4242_8").len();
        assert_eq!(total, 2, "started write plus latest plan, nothing more");
        let latest = handle
            .last_desired_geometry()
            .iter()
            .find(|f| f.window == "4242_7")
            .map(|f| (f.x, f.y, f.w, f.h))
            .expect("latest plan names 4242_7");
        assert_eq!(applied_for(&state, "4242_7").last(), Some(&latest));
        assert!(
            handle.diagnostics().frames_coalesced >= 1,
            "expected a supersede fence: {:?}",
            handle.diagnostics()
        );
        let report = handle.shutdown(Duration::from_secs(5));
        assert_eq!(report.outcome, ShutdownOutcome::Clean);
    }

    #[test]
    fn fence_settles_stop_with_queued_work() {
        let (handle, state) = start_gate(vec![plain(7, 0, 0, 960, 1080)], false);
        let generation = handle.launch_app(PID).expect("launch");
        assert_eq!(
            handle.submit_observation(AxObservation {
                pid: PID,
                generation,
                seq: 2,
                windows: vec![plain(7, 0, 0, 960, 1080)],
                focused_wid: None,
            }),
            SubmitOutcome::Accepted
        );
        assert!(handle.flush(Duration::from_secs(5)));
        handle.terminate_app(PID);
        // The worker is still gated; opening lets it observe the stop,
        // fence the queued batch, and tear down with a final mark.
        open(&state);
        assert!(
            handle.wait_app_settled_for_test(PID, generation, SETTLED),
            "fence did not settle the stopped worker"
        );
        let report = handle.shutdown(Duration::from_secs(5));
        assert_eq!(report.outcome, ShutdownOutcome::Clean);
    }

    #[test]
    fn fence_settles_parked_teardown_terminal_mark() {
        // The worker parks inside backend teardown AFTER recording its
        // terminal mark: a fence baseline read now sits past the final
        // mark, so only the baseline-independent terminal rule (plus one
        // barrier) can settle. Without it the fence waits for a second mark
        // that never comes and times out despite nothing outstanding.
        let (handle, state) = start_scoped_gate(Vec::new(), false);
        hold_shutdown(&state);
        let generation = handle.launch_app(PID).expect("launch");
        let revision = scoped_revision(&state);
        assert_eq!(
            submit_scoped(
                &handle,
                PID,
                generation,
                2,
                vec![plain(7, 0, 0, 960, 1080)],
                revision
            ),
            SubmitOutcome::Accepted
        );
        assert!(handle.flush(Duration::from_secs(5)));
        assert!(wait_entered(&state, 1), "worker never entered actuation");
        handle.terminate_app(PID);
        open(&state);
        // Parked in teardown with the terminal mark already recorded.
        assert!(
            wait_shutdown_entered(&state),
            "worker never entered teardown"
        );
        assert!(
            handle.wait_app_settled_for_test(PID, generation, SETTLED),
            "fence did not settle the parked teardown"
        );
        release_shutdown(&state);
        let report = handle.shutdown(Duration::from_secs(5));
        assert_eq!(report.outcome, ShutdownOutcome::Clean);
    }

    /// Factory whose backend creation blocks until released: the launch
    /// times out waiting for readiness, the record is removed, and the
    /// worker survives briefly as an exact-generation zombie.
    struct HangingFactory {
        release: Arc<(Mutex<bool>, Condvar)>,
    }

    impl AxBackendFactory for HangingFactory {
        fn create(&self, _pid: u32) -> Result<Box<dyn AxBackend>, String> {
            let (lock, wake) = &*self.release;
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            let mut guard = lock.lock().expect("mutex");
            while !*guard {
                let now = std::time::Instant::now();
                if now >= deadline {
                    break;
                }
                guard = wake.wait_timeout(guard, deadline - now).expect("mutex").0;
            }
            // Creation succeeds once released: the worker sends its stale
            // launch, reports ready, then observes the removal stop and
            // tears down through the early-stop path.
            Ok(Box::new(GateBackend {
                state: Arc::new((
                    Mutex::new(GateState {
                        applied: Vec::new(),
                        entered: 0,
                        open: true,
                        windows: Vec::new(),
                        meta: Vec::new(),
                        revision: 0,
                        shutdown_open: true,
                        shutdown_entered: 0,
                        recovery: None,
                    }),
                    Condvar::new(),
                )),
                cell: None,
                seen: None,
            }))
        }
    }

    #[test]
    fn fence_refuses_live_zombie_worker() {
        // Backend creation blocks: the launch times out waiting for
        // readiness, the record is removed, and the worker survives as an
        // exact-generation zombie that could still actuate after this
        // return. The fence must refuse, not claim settled.
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let config = RuntimeConfig {
            worker_ready_timeout: Duration::from_millis(100),
            ..RuntimeConfig::default()
        };
        let handle = Runtime::start(
            config,
            Arc::new(HangingFactory {
                release: Arc::clone(&release),
            }),
            Arc::new(NativeInputStub),
        )
        .expect("runtime starts offline");
        // The single launch mints generation 1 before the worker spawns.
        match handle.launch_app(PID) {
            Err(crate::runtime_types::StartupError::WorkerNotReady) => {}
            other => panic!("expected WorkerNotReady, got {other:?}"),
        }
        assert!(
            !handle.wait_app_settled_for_test(PID, 1, Duration::from_secs(2)),
            "fence claimed settled with a live exact-generation zombie"
        );
        // Release creation: the worker reports ready, observes the removal
        // stop, and tears down through the early-stop path. Shutdown joins
        // it, proving a hang-free exit.
        {
            let (lock, wake) = &*release;
            *lock.lock().expect("mutex") = true;
            wake.notify_all();
        }
        let report = handle.shutdown(Duration::from_secs(5));
        assert_eq!(report.outcome, ShutdownOutcome::Clean);
    }

    #[test]
    fn fence_settles_unknown_pid_trivially() {
        // No record and no exact-generation zombie: nothing outstanding can
        // arrive late, so one barrier proves it.
        let (handle, _) = start_gate(Vec::new(), true);
        assert!(
            handle.wait_app_settled_for_test(9999, 1, SETTLED),
            "fence did not settle an unknown pid"
        );
        let report = handle.shutdown(Duration::from_secs(5));
        assert_eq!(report.outcome, ShutdownOutcome::Clean);
    }
}

#[cfg(test)]
mod park_tests {
    use std::collections::BTreeMap;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    };
    use std::time::{Duration, Instant};

    use crate::detached_membership::MembershipProbeSlot;
    use crate::ffi::MainWakeSignal;
    use crate::runtime::{FrameCommand, ObservedWindow, WindowSizeHints, lock_shared};
    use crate::runtime_backend::{AxBackend, AxBackendFactory};
    use crate::runtime_thread::{EngineJob, FocusSlot, FrameSlot, Inbox};
    use crate::runtime_types::{AxCompletion, ScopedBackendSnapshot};

    use super::WorkerPark;
    use super::app_worker_main;
    use super::arrival_capture_dedupe_tests::worker_shared;
    use crate::runtime_lifecycle::WorkerExit;

    /// Model the worker loop around the park: a source-handled return with
    /// no generation advance is a spurious/stale wake and parks again, just
    /// as the real loop re-drains and re-parks. The deadline bounds a
    /// broken wake without polling.
    fn park_until_changed(park: &WorkerPark, seen: u64) -> u64 {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut generation = park.generation();
        while generation == seen {
            assert!(Instant::now() < deadline, "park never observed a wake");
            park.park(generation, Some(deadline));
            generation = park.generation();
        }
        generation
    }

    fn frame_cmd(id: u64) -> FrameCommand {
        FrameCommand {
            pid: 7,
            generation: 1,
            cmd_id: id,
            window: "7_1".to_owned(),
            wid: 1,
            x: 0,
            y: 0,
            w: 10,
            h: 10,
            topology_revision: 0,
            domain: None,
            controlled: true,
            operation: None,
        }
    }

    /// Headless proof of the worker's event-driven park: a real slot publish
    /// returns the parked owner without any pump/sleep, and a stop returns
    /// the next park through the same signal. Channel handshakes pin the
    /// ordering (snapshot seen before the publisher acts), so neither phase
    /// can pass by racing the initial generation check.
    #[test]
    fn slot_publish_and_stop_wake_the_worker_park() {
        let slot = Arc::new(FrameSlot::new());
        let (first_tx, first_rx) = mpsc::channel();
        let (second_tx, second_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker_slot = Arc::clone(&slot);
        let worker = std::thread::spawn(move || {
            let park = WorkerPark::install().expect("headless worker park");
            worker_slot.attach_runloop_wake(park.signal());
            let seen = park.generation();
            first_tx.send(()).expect("test alive");
            let seen = park_until_changed(&park, seen);
            second_tx.send(seen).expect("test alive");
            let advanced = park_until_changed(&park, seen) > seen;
            done_tx.send(advanced).expect("test alive");
        });

        first_rx.recv().expect("worker installed its park");
        assert!(
            slot.set_latest(7, vec![frame_cmd(1)], &BTreeMap::new(), 1)
                .is_some(),
            "publish accepted"
        );
        let seen_second = second_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("slot publish woke the parked worker (no pump)");
        slot.stop();
        let advanced = done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("stop woke the parked worker promptly");
        assert!(advanced, "stop advanced the park generation");
        worker.join().expect("worker exits");
        assert!(seen_second > 0, "publish advanced the generation");
    }

    const PID: u32 = 4242;
    const GENERATION: u64 = 1;
    const REVISION: u64 = 9;
    const WAIT: Duration = Duration::from_secs(5);

    struct ParkState {
        snapshots: AtomicUsize,
        applied: Mutex<Vec<u64>>,
        fail_readbacks: AtomicBool,
        readback_failures: AtomicUsize,
        source_ready: AtomicBool,
        wake: Mutex<Option<MainWakeSignal>>,
        deadlines: Mutex<mpsc::Sender<usize>>,
    }

    struct ParkBackend {
        state: Arc<ParkState>,
    }

    impl AxBackend for ParkBackend {
        fn apply_frame(&mut self, cmd: &FrameCommand) -> AxCompletion {
            self.state
                .applied
                .lock()
                .expect("applied mutex")
                .push(cmd.cmd_id);
            AxCompletion::Applied {
                elapsed_ms: 0,
                readback_xywh: None,
            }
        }

        fn snapshot(&mut self) -> Result<Vec<ObservedWindow>, String> {
            Ok(Vec::new())
        }

        fn snapshot_scoped(&mut self) -> Result<ScopedBackendSnapshot, String> {
            self.state.snapshots.fetch_add(1, Ordering::SeqCst);
            if self.state.fail_readbacks.load(Ordering::SeqCst) {
                self.state.readback_failures.fetch_add(1, Ordering::SeqCst);
                return Err("scripted readback failure".to_owned());
            }
            Ok(owner_snapshot(0))
        }

        fn poll_scoped(
            &mut self,
            stop: &AtomicBool,
        ) -> Option<Result<ScopedBackendSnapshot, String>> {
            if stop.load(Ordering::SeqCst) {
                return None;
            }
            self.state
                .source_ready
                .swap(false, Ordering::SeqCst)
                .then(|| Ok(owner_snapshot(40)))
        }

        fn next_poll_deadline(&self) -> Option<Instant> {
            let failures = self.state.readback_failures.load(Ordering::SeqCst);
            let _ = self
                .state
                .deadlines
                .lock()
                .expect("deadline sender mutex")
                .send(failures);
            None
        }

        fn attach_worker_wake(&mut self, wake: MainWakeSignal) {
            *self.state.wake.lock().expect("wake mutex") = Some(wake);
        }

        fn shutdown(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    struct ParkFactory {
        state: Arc<ParkState>,
    }

    impl AxBackendFactory for ParkFactory {
        fn create(&self, _pid: u32) -> Result<Box<dyn AxBackend>, String> {
            Ok(Box::new(ParkBackend {
                state: Arc::clone(&self.state),
            }))
        }
    }

    fn owner_snapshot(x: i32) -> ScopedBackendSnapshot {
        ScopedBackendSnapshot {
            windows: vec![ObservedWindow {
                wid: 7,
                x,
                y: 0,
                w: 100,
                h: 100,
                floating: false,
                fullscreen: false,
                hints: WindowSizeHints {
                    min_w: None,
                    min_h: None,
                    max_w: None,
                    max_h: None,
                },
            }],
            focused_wid: Some(7),
            focus_cg_owned: true,
            focus_evidence: None,
            sys_focus: None,
            global_focus: None,
            meta: Vec::new(),
            excluded: 0,
            excluded_reasons: Vec::new(),
            cg_complete: true,
            cg_owner_wids: vec![7],
            cg_alive: Vec::new(),
            revision: REVISION,
        }
    }

    fn batch_cmd(cmd_id: u64, wid: u32, x: i32) -> FrameCommand {
        FrameCommand {
            pid: PID,
            generation: GENERATION,
            cmd_id,
            window: format!("{PID}_{wid}"),
            wid,
            x,
            y: 0,
            w: 200,
            h: 100,
            topology_revision: REVISION,
            domain: None,
            controlled: true,
            operation: None,
        }
    }

    /// Bounded engine-side receive: a job from the live worker, or a test
    /// failure that releases the blocked receiver instead of hanging.
    fn recv_job(inbox: &Arc<Inbox>, stop: &Arc<AtomicBool>) -> EngineJob {
        let (tx, rx) = mpsc::channel();
        let reader_inbox = Arc::clone(inbox);
        let reader_stop = Arc::clone(stop);
        let reader = std::thread::spawn(move || {
            let _ = tx.send(reader_inbox.recv(&reader_stop));
        });
        match rx.recv_timeout(WAIT) {
            Ok(Some(job)) => {
                reader.join().expect("inbox reader joins");
                job
            }
            Ok(None) => {
                reader.join().expect("inbox reader joins");
                panic!("inbox closed before the worker delivered its job");
            }
            Err(_) => {
                stop.store(true, Ordering::SeqCst);
                inbox.close_and_drain();
                reader.join().expect("inbox reader joins");
                panic!("worker never delivered the expected job");
            }
        }
    }

    /// Positive-event wait: the worker parked after the scripted readback
    /// failure. A capacity fast-return never reads the backend deadline, so
    /// this is exactly the proof that the quiet turn reached its park.
    fn wait_for_park_after_readback_failure(deadlines: &mpsc::Receiver<usize>) {
        let timeout = Instant::now() + WAIT;
        loop {
            let remaining = timeout.saturating_duration_since(Instant::now());
            match deadlines.recv_timeout(remaining) {
                Ok(failures) if failures > 0 => return,
                Ok(_) => {}
                Err(_) => panic!(
                    "worker never parked after the failed readback; retained frame results kept it in a capacity retry loop"
                ),
            }
        }
    }

    /// Always release a live worker (and its park) when the test exits,
    /// including assertion failures before the normal teardown.
    struct StopWorker {
        stop: Arc<AtomicBool>,
        frames: Arc<FrameSlot>,
    }

    impl Drop for StopWorker {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            self.frames.stop();
        }
    }

    /// Regression: a failed post-write readback clears the pending
    /// observation but leaves genuine applied results buffered. Their next
    /// publication is only legal paired with fresh owner facts, so the quiet
    /// turn must PARK and wait for a real observation wake. The pre-fix
    /// capacity retry treated the buffered results as retryable, fast-
    /// returned while capacity was available, and spun without ever
    /// servicing the source (or its deadline) that supplies the pair.
    #[test]
    fn failed_readback_results_park_until_a_real_observation_wakes() {
        let shared = worker_shared();
        assert_eq!(lock_shared(&shared).topology_revision, REVISION);
        let (deadline_tx, deadline_rx) = mpsc::channel();
        let state = Arc::new(ParkState {
            snapshots: AtomicUsize::new(0),
            applied: Mutex::new(Vec::new()),
            fail_readbacks: AtomicBool::new(false),
            readback_failures: AtomicUsize::new(0),
            source_ready: AtomicBool::new(false),
            wake: Mutex::new(None),
            deadlines: Mutex::new(deadline_tx),
        });
        let frames = Arc::new(FrameSlot::new());
        let focus = Arc::new(FocusSlot::new());
        let membership = Arc::new(MembershipProbeSlot::new());
        let inbox = Arc::new(Inbox::new(8));
        let stop = Arc::new(AtomicBool::new(false));
        let ready = Arc::new(Mutex::new(None));
        let worker = {
            let shared = Arc::clone(&shared);
            let state = Arc::clone(&state);
            let frames = Arc::clone(&frames);
            let focus = Arc::clone(&focus);
            let membership = Arc::clone(&membership);
            let inbox = Arc::clone(&inbox);
            let stop = Arc::clone(&stop);
            let ready = Arc::clone(&ready);
            std::thread::spawn(move || {
                app_worker_main(
                    PID,
                    GENERATION,
                    Arc::new(ParkFactory { state }),
                    frames,
                    focus,
                    membership,
                    inbox,
                    shared,
                    stop,
                    ready,
                )
            })
        };
        let _stop_worker = StopWorker {
            stop: Arc::clone(&stop),
            frames: Arc::clone(&frames),
        };
        // Startup admissions, in order: the launch control then sequence 1.
        assert!(matches!(
            recv_job(&inbox, &stop),
            EngineJob::Launch {
                pid: PID,
                generation: GENERATION
            }
        ));
        assert!(matches!(
            recv_job(&inbox, &stop),
            EngineJob::ScopedObservation { seq: 1, .. }
        ));
        // The post-write readback now fails: pending is cleared, but both
        // applied results stay buffered (feedback cannot be reported
        // against pre-write facts).
        state.fail_readbacks.store(true, Ordering::SeqCst);
        assert!(
            frames
                .set_latest(
                    PID,
                    vec![batch_cmd(1, 7, 10), batch_cmd(2, 8, 250)],
                    &BTreeMap::new(),
                    GENERATION,
                )
                .is_some(),
            "frame slot accepted the batch"
        );
        // Only a park reaches the backend deadline; the pre-fix spin never
        // gets here while the inbox has free capacity.
        wait_for_park_after_readback_failure(&deadline_rx);
        assert_eq!(*state.applied.lock().expect("applied mutex"), vec![1, 2]);
        assert_eq!(state.snapshots.load(Ordering::SeqCst), 2);
        assert_eq!(state.readback_failures.load(Ordering::SeqCst), 1);

        // The real observation wake: fresh owner facts pair both retained
        // attempts in one admission, results first.
        state.source_ready.store(true, Ordering::SeqCst);
        state
            .wake
            .lock()
            .expect("wake mutex")
            .as_ref()
            .expect("worker wake attached")
            .signal();
        assert!(matches!(
            recv_job(&inbox, &stop),
            EngineJob::AxResult { cmd_id: 1, .. }
        ));
        assert!(matches!(
            recv_job(&inbox, &stop),
            EngineJob::AxResult { cmd_id: 2, .. }
        ));
        match recv_job(&inbox, &stop) {
            EngineJob::ScopedObservation {
                seq: 2, snapshot, ..
            } => {
                assert_eq!(snapshot.windows.len(), 1);
                assert_eq!(snapshot.windows[0].x, 40);
                assert_eq!(snapshot.focused_wid, Some(7));
            }
            _ => panic!("expected the paired observation"),
        }
        stop.store(true, Ordering::SeqCst);
        frames.stop();
        assert_eq!(worker.join().expect("worker joins"), WorkerExit::Clean);
        {
            let guard = lock_shared(&shared);
            assert_eq!(guard.diagnostics.observation_failures, 1);
            assert_eq!(guard.diagnostics.observations_published, 2);
            assert_eq!(
                guard.diagnostics.result_dropped_full, 0,
                "the retained results must pair, never drop"
            );
        }
    }
}
