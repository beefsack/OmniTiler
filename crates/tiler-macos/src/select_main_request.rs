#![forbid(unsafe_code)]

//! One-request rendezvous from the serial product select owner to the
//! main thread for the main-only reads/effect in the D2 selection lane.
//!
//! The owner publishes exactly one request into the single slot, signals
//! the shared [`MainWakeSignal`] (sticky slot FIRST, signal SECOND, per
//! that signal's race-closed protocol), and then waits on its existing
//! per-job [`SpaceSelectLatch`] until the main thread services the
//! request, the latch/`AtomicBool` cancellation fires, or the absolute
//! `Instant` deadline elapses. The wait is event-driven on the latch
//! (generation advances and cancellation pulses only): there is no
//! polling, and the main thread never waits in [`service`].
//!
//! Main [`service`](SelectMainRequestChannel::service) consumes at most
//! one request per call. It re-checks availability, both cancellation
//! flags, and the deadline while holding the slot lock, transitions the
//! ticket to claimed, drops the lock, and only then runs the caller's
//! dispatch callback - the mutex is never held during the callback. The
//! callback is the production main-only seam: the tile controller passes
//! its live `MainThreadMarker` into the real callback (for example the
//! fresh `NSWorkspace` frontmost/running-application reads, fresh
//! bundle verification, or the Mission Control toggle), so this
//! primitive stays platform-neutral and deterministically testable
//! without proving thread affinity itself. A reply is accepted only for
//! the exact ticket id and request kind still claimed in the slot; a
//! late reply for an abandoned ticket is discarded and can never fulfill
//! a newer request.
//!
//! Exact claimed-versus-never-called outcomes are the point of the
//! error type. [`Expired`](SelectMainRequestError::Expired),
//! [`Cancelled`](SelectMainRequestError::Cancelled),
//! [`Unavailable`](SelectMainRequestError::Unavailable), and
//! [`Busy`](SelectMainRequestError::Busy) guarantee the dispatch
//! callback never ran for that request. Once main has claimed a ticket
//! and begun dispatch, a missing exact proof (deadline, cancellation, or
//! abandonment while the callback runs) is
//! [`ClaimedUnproved`](SelectMainRequestError::ClaimedUnproved): the
//! effect may already have happened - for
//! [`Toggle`](SelectMainRequestKind::Toggle) it may have toggled - and
//! must never be reported as "never called".
//!
//! Availability is a mode. [`pause`](SelectMainRequestChannel::pause)
//! (a real held park) suppresses a pending ticket to `Unavailable`;
//! [`resume`](SelectMainRequestChannel::resume) re-opens only a held
//! channel. [`suppress_pending`](SelectMainRequestChannel::suppress_pending)
//! refuses one ticket without changing the mode, so a transient gate
//! refusal cannot wedge the channel across an idle park.
//! [`begin_cleanup_only`](SelectMainRequestChannel::begin_cleanup_only)
//! opens the shutdown drain (only cleanup-scope tickets, capped at
//! its deadline); [`close`](SelectMainRequestChannel::close) ends it.
//! Suppressed tickets are never resurrected; a claimed ticket is
//! never suppressed and finishes into the normal claimed rules.
//!
//! This primitive deliberately never calls
//! [`SpaceSelectLatch::attach_cancel_wake`]. That single wake slot on
//! the job latch belongs to the Dock Mission Control exit watch, whose
//! thread-affine runloop park needs the native cancel poke; overwriting
//! it here would silently disarm that wake. Cancellation already pulses
//! this owner's condvar wait directly through
//! [`SpaceSelectLatch::cancel`], and replies/suppression wake the owner
//! through [`SpaceSelectLatch::notify`] generation advances, so no
//! second wake attachment is needed or permitted.
//!
//! The passed job latch's generation also advances on unrelated
//! active-Space notifications. The owner loop therefore re-checks the
//! exact ticket id, its reply, both cancellation flags, and the deadline
//! after every latch wake and only waits again when none of them fired;
//! an unrelated advance is a re-check, never a guessed success.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use crate::ffi::{MainWakeSignal, SpaceSelectLatch};

/// One main-only request kind for the D2 selection lane.
///
/// `BundleId(pid)` resolves one PID afresh, independent of earlier
/// discovery requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SelectMainRequestKind {
    /// Fresh frontmost application identity.
    Frontmost,
    /// Fresh running-application process table.
    RunningApps,
    /// Fresh Mission Control toggle effect; the reply is the toggle
    /// call's own reported result.
    Toggle,
    /// Fresh bundle-id verification for exactly this pid.
    BundleId(i32),
}

/// Publication scope of one request. `Normal` is an ordinary owner
/// request (a new open, a Space selection, fresh discovery reads).
/// `Cleanup` is readback or close of an effect the job already
/// issued; it survives job cancellation and is the only scope main
/// admits while draining shutdown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SelectMainRequestScope {
    #[default]
    Normal,
    Cleanup,
}

/// Typed main-thread reply, matched exactly against the request kind
/// that produced it before the owner may accept it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SelectMainResponse {
    Frontmost(Option<(i32, String)>),
    RunningApps(Vec<(i32, String)>),
    Toggle(bool),
    BundleId(Option<String>),
}

impl SelectMainResponse {
    fn matches_kind(&self, kind: SelectMainRequestKind) -> bool {
        matches!(
            (self, kind),
            (Self::Frontmost(_), SelectMainRequestKind::Frontmost)
                | (Self::RunningApps(_), SelectMainRequestKind::RunningApps)
                | (Self::Toggle(_), SelectMainRequestKind::Toggle)
                | (Self::BundleId(_), SelectMainRequestKind::BundleId(_))
        )
    }
}

/// Owner-side failure of one main request. The never-called variants
/// guarantee the main dispatch callback never ran for that request;
/// `ClaimedUnproved` guarantees the opposite must be assumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SelectMainRequestError {
    /// Another request already owns the single slot; this request was
    /// never published.
    Busy,
    /// Main is parked/shut down (paused) or otherwise not servicing;
    /// this request was suppressed before main claimed it.
    Unavailable,
    /// The absolute deadline elapsed before main claimed the request.
    Expired,
    /// Job cancellation (the `AtomicBool`, the latch flag, or both)
    /// fired before main claimed the request.
    Cancelled,
    /// Main claimed the request and began dispatch, but no exact reply
    /// was accepted before the deadline/cancellation/abandonment. The
    /// effect may already have happened (a `Toggle` may have toggled);
    /// never treat this as never-called.
    ClaimedUnproved,
    /// A `Toggle` ticket carrying a job issue permit: main checked the
    /// permit at the actual dispatch point and found it
    /// revoked-and-unissued, so the dispatch callback never ran. This
    /// checked no-call is exact (distinct from suppression/cancel
    /// before claim), and the toggle was never sent.
    Superseded,
}

/// Main-side outcome of one [`service`](SelectMainRequestChannel::service)
/// call that consumed a ticket. `None` means the call consumed nothing
/// (empty slot, already claimed, or already terminally suppressed) and
/// did not wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SelectMainServiceOutcome {
    /// The callback ran and its exact reply was stored for the claimed
    /// ticket before the deadline and cancellation checks.
    Serviced,
    /// The callback ran, but its reply was discarded: the deadline or
    /// cancellation intervened during dispatch, the reply kind did not
    /// match the request, or the owner had already abandoned the ticket.
    /// The effect may have happened; the owner observes
    /// `ClaimedUnproved`.
    FinishedUnproved,
    /// The pending ticket's deadline had elapsed at the pre-dispatch
    /// check; the callback never ran.
    ExpiredBeforeCall,
    /// Cancellation was already requested at the pre-dispatch check; the
    /// callback never ran.
    CancelledBeforeCall,
    /// Main was unavailable at the pre-dispatch check; the callback
    /// never ran.
    UnavailableBeforeCall,
    /// A permit-carrying `Toggle` ticket claimed by main but never
    /// dispatched: the checked permit at the call found it
    /// revoked-and-unissued; the callback never ran.
    SupersededBeforeCall,
}

/// Lifecycle of the single slot's current ticket. Terminal phases stay
/// in the slot until the owning request collects the outcome and clears
/// it, so the owner can never observe a vanished ticket whose reason it
/// must guess. The one exception is owner abandonment of a claimed
/// ticket: the owner clears the slot when it returns
/// `ClaimedUnproved`, and the still-running callback's later reply then
/// finds no matching claimed ticket and is discarded.
#[derive(Debug, Clone)]
enum Phase {
    /// Published and signalled; main has not claimed it yet.
    Pending,
    /// Main claimed it and is running (or ran) the dispatch callback
    /// with no slot lock held.
    Claimed,
    /// Exact reply stored for the owner to collect.
    Done(SelectMainResponse),
    /// The callback ran but no exact proof was accepted.
    FinishedUnproved,
    /// Refused before any callback ran; never-called reason attached.
    RefusedBeforeCall(SelectMainRequestError),
}

#[derive(Debug)]
struct Ticket {
    id: u64,
    kind: SelectMainRequestKind,
    scope: SelectMainRequestScope,
    /// Job issue permit for a `Toggle` ticket: main re-checks it at the
    /// actual toggle call (never at publication), so revocation between
    /// publication and dispatch still supersedes with zero calls.
    /// `None` on every other kind and on legacy lanes.
    issue_permit: Option<crate::select_actuator::SelectIssuePermit>,
    deadline: Instant,
    latch: SpaceSelectLatch,
    cancel: Arc<AtomicBool>,
    phase: Phase,
    /// Trace-only metadata (one cheap copy; `None` when disabled).
    trace: Option<TicketTrace>,
}

/// One ticket's trace copy: enqueue instant (under the lock) + identity.
#[derive(Debug, Clone)]
struct TicketTrace {
    id: u64,
    kind: SelectMainRequestKind,
    scope: SelectMainRequestScope,
    enqueue_us: u64,
    identity: Option<crate::mc_presentation_trace::Identity>,
}

impl TicketTrace {
    fn emit(&self, us: u64, event: &str, fields: std::fmt::Arguments<'_>) {
        if let Some(identity) = &self.identity {
            crate::mc_presentation_trace::emit_stage_at_for(us, identity, event, fields);
        }
    }

    /// One ticket record: the shared ticket/kind/pid/scope prefix plus
    /// the caller's remaining fields.
    fn emit_ticket(&self, us: u64, event: &str, fields: std::fmt::Arguments<'_>) {
        self.emit(
            us,
            event,
            format_args!(
                " ticket={} kind={}{} scope={}{fields}",
                self.id,
                kind_token(self.kind).0,
                self.pid_suffix(),
                scope_token(self.scope),
            ),
        );
    }

    fn pid_suffix(&self) -> FieldSuffix {
        FieldSuffix("pid", kind_token(self.kind).1.map(i64::from))
    }
}

/// Allocation-free optional ` name=<i64>` write suffix (pid / sent).
struct FieldSuffix(&'static str, Option<i64>);

impl std::fmt::Display for FieldSuffix {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.1 {
            Some(value) => write!(f, " {}={value}", self.0),
            None => Ok(()),
        }
    }
}

/// Static token for one request kind (plus its pid for `BundleId`).
fn kind_token(kind: SelectMainRequestKind) -> (&'static str, Option<i32>) {
    match kind {
        SelectMainRequestKind::Frontmost => ("frontmost", None),
        SelectMainRequestKind::RunningApps => ("running-apps", None),
        SelectMainRequestKind::Toggle => ("toggle", None),
        SelectMainRequestKind::BundleId(pid) => ("bundle-id", Some(pid)),
    }
}

fn scope_token(scope: SelectMainRequestScope) -> &'static str {
    match scope {
        SelectMainRequestScope::Normal => "normal",
        SelectMainRequestScope::Cleanup => "cleanup",
    }
}

/// Never-called outcome token for an owner-collected request error
/// (`None` for `ClaimedUnproved`: the callback may have run, so no
/// refused record may claim otherwise).
fn never_called_token(error: SelectMainRequestError) -> Option<&'static str> {
    match error {
        SelectMainRequestError::Busy => Some("busy-before-call"),
        SelectMainRequestError::Unavailable => Some("unavailable-before-call"),
        SelectMainRequestError::Expired => Some("expired-before-call"),
        SelectMainRequestError::Cancelled => Some("cancelled-before-call"),
        SelectMainRequestError::ClaimedUnproved => None,
        SelectMainRequestError::Superseded => Some("superseded-before-call"),
    }
}

fn service_outcome_token(outcome: SelectMainServiceOutcome) -> &'static str {
    match outcome {
        SelectMainServiceOutcome::Serviced => "serviced",
        SelectMainServiceOutcome::FinishedUnproved => "finished-unproved",
        SelectMainServiceOutcome::ExpiredBeforeCall => "expired-before-call",
        SelectMainServiceOutcome::CancelledBeforeCall => "cancelled-before-call",
        SelectMainServiceOutcome::UnavailableBeforeCall => "unavailable-before-call",
        SelectMainServiceOutcome::SupersededBeforeCall => "superseded-before-call",
    }
}

/// Full duration of one cadence-body interval (0 when none/inverted).
#[must_use]
pub(crate) fn cadence_body_duration_us(body_start_us: u64, body_end_us: u64) -> u64 {
    if body_start_us == 0 || body_end_us < body_start_us {
        0
    } else {
        body_end_us - body_start_us
    }
}

/// Overlap of `[body_start, body_end]` with `[enqueue, claim]` (0 when
/// the wait sat in an idle park after the body ended). Saturating math.
#[must_use]
pub(crate) fn cadence_overlap_us(
    body_start_us: u64,
    body_end_us: u64,
    enqueue_us: u64,
    claim_us: u64,
) -> u64 {
    if body_start_us == 0 || body_end_us < body_start_us {
        return 0;
    }
    let start = body_start_us.max(enqueue_us);
    let end = body_end_us.min(claim_us);
    end.saturating_sub(start)
}

/// Servicing mode of the single slot. `Open` admits and services
/// every scope; `Held` is a real held park refusing everything;
/// `CleanupOnly` (the shutdown drain) admits and services only
/// cleanup-scope tickets, each capped at the drain deadline;
/// `Closed` (after the drain) admits and services nothing.
#[derive(Debug, Clone, Copy, Default)]
enum Mode {
    Open,
    Held,
    CleanupOnly(Instant),
    #[default]
    Closed,
}

impl Mode {
    /// `deadline` capped at the drain deadline in cleanup-only mode;
    /// unchanged in every other mode.
    fn capped(&self, deadline: Instant) -> Instant {
        match self {
            Mode::CleanupOnly(drain_deadline) => deadline.min(*drain_deadline),
            _ => deadline,
        }
    }
}

#[derive(Debug, Default)]
struct State {
    mode: Mode,
    next_id: u64,
    current: Option<Ticket>,
}

impl State {
    /// Refuse the pending ticket as never-called `Unavailable`
    /// (normal tickets only when `normal_only`) and return its latch
    /// for the caller to pulse after dropping the slot lock.
    fn refuse_pending(&mut self, normal_only: bool) -> Option<SpaceSelectLatch> {
        match self.current.as_mut() {
            Some(ticket)
                if matches!(ticket.phase, Phase::Pending)
                    && (!normal_only || ticket.scope == SelectMainRequestScope::Normal) =>
            {
                ticket.phase = Phase::RefusedBeforeCall(SelectMainRequestError::Unavailable);
                Some(ticket.latch.clone())
            }
            _ => None,
        }
    }
}

#[derive(Debug, Default)]
struct Inner {
    wake: MainWakeSignal,
    state: Mutex<State>,
    /// Last main-loop synchronous cadence body interval on the trace
    /// origin, noted by the tile loop (atomics: the claim reads them
    /// under the slot lock without a second lock or any I/O). Zero when
    /// no body was noted; idle parks never touch these.
    body_start_us: AtomicU64,
    body_end_us: AtomicU64,
}

/// Shareable single-slot rendezvous between the serial select owner
/// (publisher/waiter) and the main thread (dispatcher). Clone shares
/// the one slot, the one wake signal, and the one availability gate.
#[derive(Debug, Clone, Default)]
pub(crate) struct SelectMainRequestChannel {
    inner: Arc<Inner>,
}

impl SelectMainRequestChannel {
    /// Channel signalling `wake` (the existing shared main wake) on
    /// every publication. Starts available for servicing.
    #[must_use]
    pub(crate) fn new(wake: MainWakeSignal) -> Self {
        Self {
            inner: Arc::new(Inner {
                wake,
                state: Mutex::new(State {
                    mode: Mode::Open,
                    ..State::default()
                }),
                ..Inner::default()
            }),
        }
    }

    /// Note the last synchronous main-loop cadence body interval (trace
    /// origin microseconds) so a ticket claimed after it can attribute
    /// the part of its queue wait the body blocked. The tile main loop
    /// notes the exact interval at each body exit (loop bottom or
    /// lock-gate park entry); idle parks never note, so park time can
    /// never be billed to the body. Disabled: one flag load, no store.
    /// macOS-only: the production cadence instrumentation (the tile
    /// main loop) is macOS-only, so off-macOS a body is never noted and
    /// `cadence_at` reports the zero interval via the portable math.
    #[cfg(target_os = "macos")]
    pub(crate) fn note_cadence_body(&self, start_us: u64, end_us: u64) {
        if start_us == 0 || !crate::mc_presentation_trace::enabled() {
            return;
        }
        self.inner.body_end_us.store(end_us, Ordering::SeqCst);
        self.inner.body_start_us.store(start_us, Ordering::SeqCst);
    }

    /// `(full body duration, overlap with [enqueue, claim])` for the
    /// last noted cadence body.
    fn cadence_at(&self, enqueue_us: u64, claim_us: u64) -> (u64, u64) {
        let start = self.inner.body_start_us.load(Ordering::SeqCst);
        let end = self.inner.body_end_us.load(Ordering::SeqCst);
        (
            cadence_body_duration_us(start, end),
            cadence_overlap_us(start, end, enqueue_us, claim_us),
        )
    }

    fn lock_state(&self) -> MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    /// Whether main is currently servicing every scope (open mode;
    /// held, cleanup-only, and closed modes are not fully available).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn is_available(&self) -> bool {
        matches!(self.lock_state().mode, Mode::Open)
    }

    /// Cheap slot inspection: whether a ticket is published and still
    /// awaiting main dispatch (claimed, completed, and terminally
    /// refused tickets are not pending). The tile main loop uses this
    /// to re-check its session/secure-input/host-foreground native
    /// gates only when a request is actually pending, instead of on
    /// every iteration. In production the tile thread is the sole
    /// `pause`/`resume`/`service` caller; the owner only publishes and
    /// waits.
    #[must_use]
    pub(crate) fn has_pending(&self) -> bool {
        self.lock_state()
            .current
            .as_ref()
            .is_some_and(|ticket| matches!(ticket.phase, Phase::Pending))
    }

    /// Suppress servicing for a real held park: a still-pending ticket
    /// is refused as `Unavailable` and its latch is pulsed so the
    /// owner fails closed promptly instead of waiting out its deadline.
    /// An already-claimed ticket is left to finish under the claimed
    /// outcome rules. No-op once cleanup-only or closed (a held park
    /// never downgrades the shutdown drain). In production the tile
    /// main thread is the sole `pause`/`resume`/`service` caller.
    pub(crate) fn pause(&self) {
        let latch = {
            let mut state = self.lock_state();
            if matches!(state.mode, Mode::CleanupOnly(_) | Mode::Closed) {
                return;
            }
            state.mode = Mode::Held;
            state.refuse_pending(false)
        };
        // Notify only after dropping the slot lock: the latch pulse
        // wakes the owner to collect the terminal phase under that same
        // lock, and the lock order stays slot-then-latch everywhere.
        if let Some(latch) = latch {
            latch.notify();
        }
    }

    /// Re-open servicing after a held park - symmetrically with
    /// `pause`, and only from held: cleanup-only and closed modes are
    /// never re-opened by a stray resume. A ticket suppressed while
    /// held stays suppressed (its owner collects `Unavailable`); only
    /// future publications are admitted.
    pub(crate) fn resume(&self) {
        let mut state = self.lock_state();
        if matches!(state.mode, Mode::Held) {
            state.mode = Mode::Open;
        }
    }

    /// Refuse the one currently pending ticket (if any) as
    /// never-called `Unavailable` without changing the mode. This is
    /// the transient fresh-gate refusal: the ticket fails closed, but
    /// availability is untouched, so the next publication still
    /// signals main awake and is gated fresh on that turn - the
    /// refusal cannot wedge the channel across an idle park. Returns
    /// whether a ticket was suppressed. An already-claimed ticket is
    /// untouched.
    pub(crate) fn suppress_pending(&self) -> bool {
        let latch = {
            let mut state = self.lock_state();
            state.refuse_pending(false)
        };
        // Notify only after dropping the slot lock (slot-then-latch
        // lock order, as in `pause`).
        match latch {
            Some(latch) => {
                latch.notify();
                true
            }
            None => false,
        }
    }

    /// Open the bounded shutdown drain: from now on only
    /// cleanup-scope tickets are admitted or serviced, each capped at
    /// the earliest of its own deadline and `deadline`. A still-
    /// pending normal ticket is refused as `Unavailable` (never
    /// called, owner pulsed promptly). A still-pending cleanup ticket
    /// stays pending, but if `deadline` shortens its wait its latch is
    /// pulsed so the parked owner re-decides under the new bound
    /// instead of sleeping through it; a claimed ticket is untouched.
    /// Pair with `close` at drain end.
    pub(crate) fn begin_cleanup_only(&self, deadline: Instant) {
        let (refused, pulse) = {
            let mut state = self.lock_state();
            state.mode = Mode::CleanupOnly(deadline);
            let refused = state.refuse_pending(true);
            let pulse = match state.current.as_mut() {
                Some(ticket)
                    if matches!(ticket.phase, Phase::Pending)
                        && ticket.scope == SelectMainRequestScope::Cleanup
                        && deadline < ticket.deadline =>
                {
                    Some(ticket.latch.clone())
                }
                _ => None,
            };
            (refused, pulse)
        };
        // Notify only after dropping the slot lock (as in `pause`).
        if let Some(latch) = refused {
            latch.notify();
        }
        if let Some(latch) = pulse {
            latch.notify();
        }
    }

    /// Close the channel for good at drain end: any still-pending
    /// ticket (e.g. a wedged owner mid-cleanup) is refused as
    /// `Unavailable` and pulsed so its wait fails closed instead of
    /// hanging on a deadline main will never service again, and no
    /// later publication is admitted. An already-claimed ticket is
    /// left to finish into the claimed outcome rules.
    pub(crate) fn close(&self) {
        let latch = {
            let mut state = self.lock_state();
            state.mode = Mode::Closed;
            state.refuse_pending(false)
        };
        if let Some(latch) = latch {
            latch.notify();
        }
    }

    /// Publish one request and await its exact reply on `latch` until
    /// the absolute `deadline`, cancellation via either `cancel` or
    /// `latch.cancelled()`, or main-side suppression. Prompt
    /// cancellation rides the latch pulse (the existing lane cancel
    /// sets the latch bit and notifies this condvar); the `AtomicBool`
    /// is re-read after every wake so an atomics-only cancel set before
    /// a wake is never missed. This call blocks the owner (never the
    /// main thread) and never polls.
    ///
    /// `scope` is explicit: in cleanup-only mode a normal publication
    /// is refused `Unavailable` before publishing (no wake signal); a
    /// cleanup publication's stored deadline is the earlier of
    /// `deadline` and the drain deadline.
    pub(crate) fn request(
        &self,
        kind: SelectMainRequestKind,
        scope: SelectMainRequestScope,
        latch: &SpaceSelectLatch,
        cancel: &Arc<AtomicBool>,
        deadline: Instant,
    ) -> Result<SelectMainResponse, SelectMainRequestError> {
        self.request_with_permit(kind, scope, None, latch, cancel, deadline)
    }

    /// [`request`](Self::request) carrying the job's issue permit on
    /// the ticket, for the actual-call check in
    /// [`service`](Self::service). Only `Toggle` tickets consult it.
    pub(crate) fn request_with_permit(
        &self,
        kind: SelectMainRequestKind,
        scope: SelectMainRequestScope,
        issue_permit: Option<crate::select_actuator::SelectIssuePermit>,
        latch: &SpaceSelectLatch,
        cancel: &Arc<AtomicBool>,
        deadline: Instant,
    ) -> Result<SelectMainResponse, SelectMainRequestError> {
        // Trace entry stamp and identity clone happen once, before any
        // lock; disabled costs one flag load and clones nothing. The
        // enqueue stamp itself is taken at publication under the lock
        // and emitted after it drops (below), so no I/O runs under it.
        let trace_on = crate::mc_presentation_trace::enabled();
        let entry_us = if trace_on {
            crate::stage_timing::now_us()
        } else {
            0
        };
        let identity = if trace_on {
            crate::mc_presentation_trace::scoped_identity()
        } else {
            None
        };
        let published: Result<(u64, Option<TicketTrace>), SelectMainRequestError> = {
            let mut state = self.lock_state();
            if matches!(state.mode, Mode::Held | Mode::Closed)
                || (matches!(state.mode, Mode::CleanupOnly(_))
                    && scope != SelectMainRequestScope::Cleanup)
            {
                Err(SelectMainRequestError::Unavailable)
            } else if state.current.is_some() {
                Err(SelectMainRequestError::Busy)
            } else if cancel.load(Ordering::SeqCst) || latch.cancelled() {
                Err(SelectMainRequestError::Cancelled)
            } else {
                let effective_deadline = state.mode.capped(deadline);
                if Instant::now() >= effective_deadline {
                    Err(SelectMainRequestError::Expired)
                } else {
                    state.next_id = state.next_id.wrapping_add(1);
                    let id = state.next_id;
                    // Enqueue stamp captured at publication under the
                    // lock; its record emits after the wake, outside it.
                    let trace = trace_on.then(|| TicketTrace {
                        id,
                        kind,
                        scope,
                        enqueue_us: crate::stage_timing::now_us(),
                        identity: identity.clone(),
                    });
                    state.current = Some(Ticket {
                        id,
                        kind,
                        scope,
                        issue_permit,
                        deadline: effective_deadline,
                        latch: latch.clone(),
                        cancel: cancel.clone(),
                        phase: Phase::Pending,
                        trace: trace.clone(),
                    });
                    Ok((id, trace))
                }
            }
        };
        let (id, trace_meta) = published?;
        // Sticky slot first, wake signal second (the shared wake's
        // race-closed publication protocol): a main park that wakes on
        // this generation is guaranteed to find the ticket in the slot.
        self.inner.wake.signal();
        if let Some(meta) = &trace_meta {
            meta.emit_ticket(
                meta.enqueue_us,
                "main-ticket-enqueue",
                format_args!(
                    " request_wait_us={}",
                    meta.enqueue_us.saturating_sub(entry_us)
                ),
            );
        }

        loop {
            // Snapshot the latch generation BEFORE taking the decision
            // under the slot lock: a reply/suppression notify landing
            // during the decision advances the generation past this
            // snapshot, so the wait below returns immediately instead
            // of sleeping through the result.
            let from = latch.generation();
            let (decision, bound) = {
                let mut state = self.lock_state();
                let Some(mut ticket) = state.current.take() else {
                    // Only this owner clears its own ticket, and only
                    // while returning; a vanished ticket here violates
                    // the slot invariant. Fail closed, never guess
                    // success.
                    drop(state);
                    return Err(SelectMainRequestError::Unavailable);
                };
                if ticket.id != id {
                    // Not our ticket (defensive: ids are unique per
                    // publication). Restore it untouched and fail
                    // closed rather than consuming a newer request.
                    state.current = Some(ticket);
                    drop(state);
                    return Err(SelectMainRequestError::Unavailable);
                }
                // Earliest bound wins: caller's, stored ticket, and any
                // drain deadline entered after publication.
                let bound = state.mode.capped(deadline.min(ticket.deadline));
                // Move the phase out of the taken ticket: a Done reply
                // is handed to the owner by value (the RunningApps
                // process table is never cloned), and wait branches
                // restore their phase before the ticket goes back.
                let phase = std::mem::replace(&mut ticket.phase, Phase::Pending);
                let outcome = match phase {
                    Phase::Done(response) => Some(if response.matches_kind(ticket.kind) {
                        Ok(response)
                    } else {
                        Err(SelectMainRequestError::ClaimedUnproved)
                    }),
                    Phase::FinishedUnproved => Some(Err(SelectMainRequestError::ClaimedUnproved)),
                    Phase::RefusedBeforeCall(err) => Some(Err(err)),
                    Phase::Pending => {
                        // Defensive mode check: `pause`/`close` and a
                        // normal ticket under cleanup-only transition
                        // pending tickets to RefusedBeforeCall under
                        // this same lock, so a live pending ticket of
                        // an admitted scope is expected here.
                        let suppressed = match state.mode {
                            Mode::Open => false,
                            Mode::CleanupOnly(_) => ticket.scope != SelectMainRequestScope::Cleanup,
                            Mode::Held | Mode::Closed => true,
                        };
                        if ticket.cancel.load(Ordering::SeqCst) || ticket.latch.cancelled() {
                            Some(Err(SelectMainRequestError::Cancelled))
                        } else if suppressed {
                            Some(Err(SelectMainRequestError::Unavailable))
                        } else if Instant::now() >= bound {
                            Some(Err(SelectMainRequestError::Expired))
                        } else {
                            ticket.phase = Phase::Pending;
                            None
                        }
                    }
                    Phase::Claimed => {
                        // The callback is running on the main thread
                        // with no lock held. Deadline or cancellation
                        // now abandons the ticket: the outcome is
                        // claimed-unproved, and main's later reply will
                        // find no matching ticket and be discarded.
                        if ticket.cancel.load(Ordering::SeqCst)
                            || ticket.latch.cancelled()
                            || Instant::now() >= bound
                        {
                            Some(Err(SelectMainRequestError::ClaimedUnproved))
                        } else {
                            ticket.phase = Phase::Claimed;
                            None
                        }
                    }
                };
                if outcome.is_none() {
                    state.current = Some(ticket);
                }
                // On a decision the ticket stays taken (slot cleared):
                // this owner is the sole collector of its outcome.
                (outcome, bound)
            };
            if let Some(outcome) = decision {
                // The single terminal never-called record: emitted here,
                // where the owner holds the final typed error for every
                // RefusedBeforeCall / pending timeout-cancel-suppress
                // decision (never for ClaimedUnproved, where the callback
                // may have run). Service-side suppression funnels into
                // this same decision via the latch.
                if let (Err(error), Some(meta)) = (&outcome, &trace_meta)
                    && let Some(token) = never_called_token(*error)
                {
                    let return_us = crate::mc_presentation_trace::timing_now_us();
                    meta.emit_ticket(
                        return_us,
                        "main-ticket-refused",
                        format_args!(
                            " enqueue_us={} wait_us={} outcome={token}",
                            meta.enqueue_us,
                            return_us.saturating_sub(meta.enqueue_us),
                        ),
                    );
                }
                return outcome;
            }
            let remaining = bound.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                // Loop once more so the decision above stamps the exact
                // expired/claimed-unproved outcome under the lock.
                continue;
            }
            // Event-driven wait only: a generation advance (reply,
            // suppression, or an unrelated Space notification), a
            // cancellation pulse, or the deadline slice ends it. The
            // result is deliberately not trusted directly; the loop
            // re-checks the exact ticket state under the slot lock.
            let _ = latch.wait(from, remaining);
        }
    }

    /// Fresh frontmost identity through main. See [`request`](Self::request)
    /// for the outcome contract.
    pub(crate) fn request_frontmost(
        &self,
        scope: SelectMainRequestScope,
        latch: &SpaceSelectLatch,
        cancel: &Arc<AtomicBool>,
        deadline: Instant,
    ) -> Result<Option<(i32, String)>, SelectMainRequestError> {
        match self.request(
            SelectMainRequestKind::Frontmost,
            scope,
            latch,
            cancel,
            deadline,
        )? {
            SelectMainResponse::Frontmost(value) => Ok(value),
            _ => Err(SelectMainRequestError::ClaimedUnproved),
        }
    }

    /// Fresh running-application table through main. See
    /// [`request`](Self::request) for the outcome contract.
    pub(crate) fn request_running_apps(
        &self,
        scope: SelectMainRequestScope,
        latch: &SpaceSelectLatch,
        cancel: &Arc<AtomicBool>,
        deadline: Instant,
    ) -> Result<Vec<(i32, String)>, SelectMainRequestError> {
        match self.request(
            SelectMainRequestKind::RunningApps,
            scope,
            latch,
            cancel,
            deadline,
        )? {
            SelectMainResponse::RunningApps(value) => Ok(value),
            _ => Err(SelectMainRequestError::ClaimedUnproved),
        }
    }

    /// Test convenience for toggles outside standalone select authority.
    #[cfg(test)]
    pub(crate) fn request_toggle(
        &self,
        scope: SelectMainRequestScope,
        latch: &SpaceSelectLatch,
        cancel: &Arc<AtomicBool>,
        deadline: Instant,
    ) -> Result<bool, SelectMainRequestError> {
        self.request_toggle_with_permit(scope, None, latch, cancel, deadline)
    }

    /// Mission Control toggle with the job's issue permit checked at
    /// the actual call on main. A revoked-
    /// and-unissued permit returns
    /// [`Superseded`](SelectMainRequestError::Superseded) with zero
    /// dispatch calls; cleanup-scope toggles never consult the permit
    /// (cleanup authority survives supersession).
    pub(crate) fn request_toggle_with_permit(
        &self,
        scope: SelectMainRequestScope,
        issue_permit: Option<crate::select_actuator::SelectIssuePermit>,
        latch: &SpaceSelectLatch,
        cancel: &Arc<AtomicBool>,
        deadline: Instant,
    ) -> Result<bool, SelectMainRequestError> {
        match self.request_with_permit(
            SelectMainRequestKind::Toggle,
            scope,
            issue_permit,
            latch,
            cancel,
            deadline,
        )? {
            SelectMainResponse::Toggle(value) => Ok(value),
            _ => Err(SelectMainRequestError::ClaimedUnproved),
        }
    }

    /// Fresh bundle-id verification for exactly `pid` through main (the
    /// production callback re-resolves the pid live; nothing is cached
    /// from discovery).
    pub(crate) fn request_bundle_id(
        &self,
        scope: SelectMainRequestScope,
        pid: i32,
        latch: &SpaceSelectLatch,
        cancel: &Arc<AtomicBool>,
        deadline: Instant,
    ) -> Result<Option<String>, SelectMainRequestError> {
        match self.request(
            SelectMainRequestKind::BundleId(pid),
            scope,
            latch,
            cancel,
            deadline,
        )? {
            SelectMainResponse::BundleId(value) => Ok(value),
            _ => Err(SelectMainRequestError::ClaimedUnproved),
        }
    }

    /// Consume at most one pending request and dispatch it through
    /// `dispatch` on the calling (main) thread. Never waits: an empty
    /// slot, an already-claimed ticket, and an already-terminal ticket
    /// all return `None` immediately without invoking `dispatch`.
    ///
    /// Mode, both cancellation flags, and the earliest deadline (the
    /// ticket's, and the drain deadline in cleanup-only mode) are
    /// checked under the slot lock immediately before dispatch. In
    /// cleanup-only mode only cleanup-scope tickets are claimed; a
    /// normal pending ticket is refused `Unavailable` before the call.
    /// The lock is dropped before `dispatch` runs - the callback may itself
    /// be slow (a toggle/launch) without blocking the owner from
    /// observing its deadline or cancellation and abandoning the ticket
    /// as claimed-unproved. The callback must return the exact typed
    /// reply for the kind it was given; a mismatched reply is discarded
    /// as finished-unproved rather than delivered.
    ///
    /// Production wiring on the main thread captures the live
    /// `MainThreadMarker` in this closure and passes it to the real
    /// main-only API paths, which is what makes the eventual service
    /// call main-thread-proven; this primitive itself is
    /// platform-neutral.
    pub(crate) fn service<F>(&self, dispatch: F) -> Option<SelectMainServiceOutcome>
    where
        F: FnOnce(SelectMainRequestKind) -> SelectMainResponse,
    {
        let claimed = {
            let mut state = self.lock_state();
            let mode = state.mode;
            let ticket = state.current.as_mut()?;
            if !matches!(ticket.phase, Phase::Pending) {
                return None;
            }
            // Pre-dispatch checks, under the lock, immediately before
            // the claim transition: whichever actor takes this lock
            // first (owner expiry/cancel collection vs. this claim)
            // decides whether the callback may run, with no window
            // between the check and the claim.
            let bound = mode.capped(ticket.deadline);
            let refused = if matches!(mode, Mode::Held | Mode::Closed)
                || (matches!(mode, Mode::CleanupOnly(_))
                    && ticket.scope != SelectMainRequestScope::Cleanup)
            {
                Some((
                    SelectMainRequestError::Unavailable,
                    SelectMainServiceOutcome::UnavailableBeforeCall,
                ))
            } else if ticket.cancel.load(Ordering::SeqCst) || ticket.latch.cancelled() {
                Some((
                    SelectMainRequestError::Cancelled,
                    SelectMainServiceOutcome::CancelledBeforeCall,
                ))
            } else if Instant::now() >= bound {
                Some((
                    SelectMainRequestError::Expired,
                    SelectMainServiceOutcome::ExpiredBeforeCall,
                ))
            } else {
                None
            };
            match refused {
                Some((err, outcome)) => {
                    ticket.phase = Phase::RefusedBeforeCall(err);
                    // Wake the owner after dropping the lock (below) so
                    // it collects the refused outcome promptly instead
                    // of waiting out its deadline.
                    PreCall::Refused {
                        latch: ticket.latch.clone(),
                        outcome,
                    }
                }
                None => {
                    // Claim stamp and cadence attribution are captured
                    // under the lock at the transition; the claim record
                    // emits only after the callback returns and the
                    // reply is published (its stamp keeps the order), so
                    // no log widens the claim-to-call safety window.
                    let claim_us = crate::mc_presentation_trace::timing_now_us();
                    let (body_us, cadence_overlap_us) = match &ticket.trace {
                        Some(meta) if claim_us != 0 => self.cadence_at(meta.enqueue_us, claim_us),
                        _ => (0, 0),
                    };
                    ticket.phase = Phase::Claimed;
                    PreCall::Claimed {
                        id: ticket.id,
                        kind: ticket.kind,
                        scope: ticket.scope,
                        issue_permit: ticket.issue_permit.clone(),
                        meta: ticket.trace.clone(),
                        claim_us,
                        body_us,
                        cadence_overlap_us,
                    }
                }
            }
        };
        let (id, kind, scope, issue_permit, meta, claim_us, body_us, cadence_overlap_us) =
            match claimed {
                PreCall::Refused { latch, outcome } => {
                    latch.notify();
                    return Some(outcome);
                }
                PreCall::Claimed {
                    id,
                    kind,
                    scope,
                    issue_permit,
                    meta,
                    claim_us,
                    body_us,
                    cadence_overlap_us,
                } => (
                    id,
                    kind,
                    scope,
                    issue_permit,
                    meta,
                    claim_us,
                    body_us,
                    cadence_overlap_us,
                ),
            };

        // Actual-call permit gate for a normal-scope Toggle: publication
        // and claim are not issuance. Marking here, with no lock held
        // and nothing logged between, is the linearization point:
        // `mark_issued` is false forever only when revoked before
        // issuance, so the callback never runs and the owner collects
        // an exact never-called Superseded. Cleanup scope never
        // consults the permit (cleanup authority survives).
        if kind == SelectMainRequestKind::Toggle
            && scope == SelectMainRequestScope::Normal
            && let Some(permit) = &issue_permit
            && !permit.mark_issued()
        {
            let mut notify_latch = None;
            {
                let mut state = self.lock_state();
                if let Some(ticket) = state.current.as_mut()
                    && ticket.id == id
                    && matches!(ticket.phase, Phase::Claimed)
                {
                    ticket.phase = Phase::RefusedBeforeCall(SelectMainRequestError::Superseded);
                    notify_latch = Some(ticket.latch.clone());
                }
            }
            if let Some(latch) = notify_latch {
                latch.notify();
            }
            return Some(SelectMainServiceOutcome::SupersededBeforeCall);
        }

        // The production Toggle arm does only the native launch call.
        // Stamp that dispatch separately from the claim; do not log
        // until the reply has been adjudicated and its latch notified.
        let launch_start_us = if kind == SelectMainRequestKind::Toggle {
            crate::mc_presentation_trace::timing_now_us()
        } else {
            0
        };
        let response = dispatch(kind);
        let dispatch_return_us = crate::mc_presentation_trace::timing_now_us();
        let sent = match &response {
            SelectMainResponse::Toggle(sent) => Some(*sent),
            _ => None,
        };

        let mut notify_latch = None;
        let outcome = {
            let mut state = self.lock_state();
            let mode = state.mode;
            match state.current.as_mut() {
                Some(ticket) if ticket.id == id && matches!(ticket.phase, Phase::Claimed) => {
                    // The owner has not abandoned this ticket. Accept
                    // the proof only if it is still exact and in time:
                    // cancellation or the deadline intervening during
                    // dispatch, or a kind-mismatched reply, leaves the
                    // ticket finished-unproved (the callback already
                    // ran - never reported as never-called).
                    let intervened =
                        ticket.cancel.load(Ordering::SeqCst) || ticket.latch.cancelled();
                    let bound = mode.capped(ticket.deadline);
                    let phase =
                        if intervened || Instant::now() >= bound || !response.matches_kind(kind) {
                            Phase::FinishedUnproved
                        } else {
                            Phase::Done(response)
                        };
                    let serviced = matches!(phase, Phase::Done(_));
                    ticket.phase = phase;
                    notify_latch = Some(ticket.latch.clone());
                    if serviced {
                        SelectMainServiceOutcome::Serviced
                    } else {
                        SelectMainServiceOutcome::FinishedUnproved
                    }
                }
                // The owner abandoned this ticket (deadline/cancel
                // during dispatch) or a newer request owns the slot:
                // discard the late reply untouched. It must never
                // fulfill the newer request, whose exact id/kind check
                // would reject it anyway.
                _ => SelectMainServiceOutcome::FinishedUnproved,
            }
        };
        if let Some(latch) = notify_latch {
            latch.notify();
        }
        // Emit at the captured boundaries only after the response is
        // adjudicated and the owner notified. No stderr write enters
        // the gate-to-dispatch or deadline-to-reply path.
        if let Some(meta) = &meta {
            meta.emit_ticket(
                claim_us,
                "main-ticket-claim",
                format_args!(
                    " enqueue_us={} wait_us={} body_us={body_us} cadence_overlap_us={cadence_overlap_us}",
                    meta.enqueue_us,
                    claim_us.saturating_sub(meta.enqueue_us),
                ),
            );
            if let Some(sent) = sent.filter(|_| kind == SelectMainRequestKind::Toggle) {
                meta.emit_ticket(launch_start_us, "mc-launch-call-start", format_args!(""));
                meta.emit_ticket(
                    dispatch_return_us,
                    "mc-launch-call-return",
                    format_args!(
                        " sent={} call_us={}",
                        u8::from(sent),
                        dispatch_return_us.saturating_sub(launch_start_us),
                    ),
                );
            }
            meta.emit_ticket(
                dispatch_return_us,
                "main-ticket-return",
                format_args!(
                    " enqueue_us={} claim_us={claim_us} wait_us={} outcome={}{}",
                    meta.enqueue_us,
                    dispatch_return_us.saturating_sub(meta.enqueue_us),
                    service_outcome_token(outcome),
                    FieldSuffix("sent", sent.map(|sent| i64::from(u8::from(sent)))),
                ),
            );
        }
        Some(outcome)
    }
}

/// Cadence-body guard: notes the exact body interval at `park()` (before
/// a native park) or drop, covering every loop exit; idle parks never
/// begin one. Disabled: start stamp 0, finishing is a no-op.
/// macOS-only with its sole caller (the tile main loop in
/// `tile::native`, itself macOS-gated); off-macOS it would be dead code.
#[cfg(target_os = "macos")]
pub(crate) struct CadenceBodyGuard<'a> {
    channel: &'a SelectMainRequestChannel,
    start_us: u64,
}

#[cfg(target_os = "macos")]
impl<'a> CadenceBodyGuard<'a> {
    pub(crate) fn begin(channel: &'a SelectMainRequestChannel) -> Self {
        Self {
            channel,
            start_us: crate::mc_presentation_trace::timing_now_us(),
        }
    }

    /// End the body interval now, before a native park.
    pub(crate) fn park(&mut self) {
        self.finish();
    }

    fn finish(&mut self) {
        if self.start_us != 0 {
            self.channel
                .note_cadence_body(self.start_us, crate::mc_presentation_trace::timing_now_us());
            self.start_us = 0;
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for CadenceBodyGuard<'_> {
    fn drop(&mut self) {
        self.finish();
    }
}

/// Internal result of the `service` pre-dispatch lock section. The
/// timing fields are captured under the lock at the decision; claim
/// records emit after the lock drops, the return record at callback
/// completion.
enum PreCall {
    Claimed {
        id: u64,
        kind: SelectMainRequestKind,
        scope: SelectMainRequestScope,
        issue_permit: Option<crate::select_actuator::SelectIssuePermit>,
        meta: Option<TicketTrace>,
        claim_us: u64,
        body_us: u64,
        cadence_overlap_us: u64,
    },
    Refused {
        latch: SpaceSelectLatch,
        outcome: SelectMainServiceOutcome,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    /// Ordinary scope for these tests; cleanup sites spell
    /// `SelectMainRequestScope::Cleanup` explicitly.
    const NORMAL: SelectMainRequestScope = SelectMainRequestScope::Normal;

    fn test_channel() -> (SelectMainRequestChannel, MainWakeSignal) {
        let wake = MainWakeSignal::detached();
        (SelectMainRequestChannel::new(wake.clone()), wake)
    }

    /// Spawn the owner side. `owner` runs on its own thread and computes
    /// its absolute deadline there, so publication always precedes the
    /// deadline by construction rather than by sleep margins upstream.
    fn spawn_owner<R, F>(
        channel: &SelectMainRequestChannel,
        wake: &MainWakeSignal,
        owner: F,
    ) -> (u64, thread::JoinHandle<R>)
    where
        R: Send + 'static,
        F: FnOnce(SelectMainRequestChannel) -> R + Send + 'static,
    {
        let before = wake.generation();
        let channel = channel.clone();
        let handle = thread::spawn(move || owner(channel));
        (before, handle)
    }

    fn assert_published(wake: &MainWakeSignal, before: u64) {
        assert!(
            wake.wait_for_advance(before, Duration::from_secs(2)),
            "owner never published/signalled its request"
        );
    }

    fn long_deadline() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    #[test]
    fn ticket_timing_sample_and_cadence_math() {
        // Cadence math: full body duration and wait overlap reported
        // separately; a wait spent after the body (idle park) overlaps 0.
        assert_eq!(cadence_body_duration_us(100_000, 500_000), 400_000);
        assert_eq!(
            cadence_overlap_us(100_000, 500_000, 200_000, 650_000),
            300_000
        );
        assert_eq!(cadence_overlap_us(100_000, 500_000, 600_000, 900_000), 0);
        assert_eq!(cadence_overlap_us(0, 0, 200_000, 400_000), 0);
        assert_eq!(cadence_body_duration_us(500, 100), 0);

        // Production-formatter sample for one ticket's claim and return
        // (printed under --nocapture; ms schema kept, us exact).
        let identity = crate::mc_presentation_trace::IdentityRef::Operation("op-424242");
        let meta = TicketTrace {
            id: 7,
            kind: SelectMainRequestKind::Toggle,
            scope: NORMAL,
            enqueue_us: 200_000,
            identity: Some(crate::mc_presentation_trace::Identity::Operation(
                std::sync::Arc::from("op-424242"),
            )),
        };
        let (claim_us, return_us) = (650_000, 655_000);
        let (body_us, overlap_us) = (
            cadence_body_duration_us(100_000, 500_000),
            cadence_overlap_us(100_000, 500_000, meta.enqueue_us, claim_us),
        );
        let mut claim = String::new();
        crate::mc_presentation_trace::write_timing_line(
            &mut claim,
            claim_us,
            identity,
            "main-ticket-claim",
            format_args!(
                " ticket={} kind=toggle{} scope=normal enqueue_us={} wait_us={} body_us={body_us} cadence_overlap_us={overlap_us}",
                meta.id,
                meta.pid_suffix(),
                meta.enqueue_us,
                claim_us - meta.enqueue_us,
            ),
        );
        eprintln!("{claim}");
        assert_eq!(
            claim,
            "tiler-diag stage=mc-presentation ms=650 us=650000 op=op-424242 \
             event=main-ticket-claim ticket=7 kind=toggle scope=normal \
             enqueue_us=200000 wait_us=450000 body_us=400000 cadence_overlap_us=300000"
        );
        // Return wait is the same subtraction at callback completion.
        assert_eq!(return_us - meta.enqueue_us, 455_000);
    }

    #[test]
    fn serviced_exact_replies_all_kinds_and_at_most_one() {
        let (channel, wake) = test_channel();
        let latch = SpaceSelectLatch::detached();
        let cancel = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(AtomicUsize::new(0));

        assert!(!channel.has_pending());
        // Frontmost through the generic request/response pair.
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request(
                SelectMainRequestKind::Frontmost,
                NORMAL,
                &owner_latch,
                &owner_cancel,
                long_deadline(),
            )
        });
        assert_published(&wake, before);
        assert!(channel.has_pending(), "published ticket awaits dispatch");
        let cb_calls = calls.clone();
        let outcome = channel.service(move |kind| {
            cb_calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(kind, SelectMainRequestKind::Frontmost);
            SelectMainResponse::Frontmost(Some((4242, "com.example.front".to_owned())))
        });
        assert_eq!(outcome, Some(SelectMainServiceOutcome::Serviced));
        assert!(
            !channel.has_pending(),
            "a stored reply is no longer pending"
        );
        assert_eq!(
            owner.join().unwrap(),
            Ok(SelectMainResponse::Frontmost(Some((
                4242,
                "com.example.front".to_owned()
            ))))
        );
        // At most one consumption per service call, and an emptied slot
        // services nothing further.
        assert_eq!(
            channel.service(|_| SelectMainResponse::Frontmost(None)),
            None
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // RunningApps through its dedicated wrapper, same channel.
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_running_apps(NORMAL, &owner_latch, &owner_cancel, long_deadline())
        });
        assert_published(&wake, before);
        let outcome = channel.service(|kind| {
            assert_eq!(kind, SelectMainRequestKind::RunningApps);
            SelectMainResponse::RunningApps(vec![
                (10, "com.example.ten".to_owned()),
                (20, "com.example.twenty".to_owned()),
            ])
        });
        assert_eq!(outcome, Some(SelectMainServiceOutcome::Serviced));
        assert_eq!(
            owner.join().unwrap(),
            Ok(vec![
                (10, "com.example.ten".to_owned()),
                (20, "com.example.twenty".to_owned()),
            ])
        );

        // Toggle through its dedicated wrapper.
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_toggle(NORMAL, &owner_latch, &owner_cancel, long_deadline())
        });
        assert_published(&wake, before);
        let outcome = channel.service(|kind| {
            assert_eq!(kind, SelectMainRequestKind::Toggle);
            SelectMainResponse::Toggle(true)
        });
        assert_eq!(outcome, Some(SelectMainServiceOutcome::Serviced));
        assert_eq!(owner.join().unwrap(), Ok(true));

        // BundleId: the wrapper carries exactly one fresh pid to the
        // callback and returns its typed Option<String> reply.
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_bundle_id(NORMAL, 777, &owner_latch, &owner_cancel, long_deadline())
        });
        assert_published(&wake, before);
        let outcome = channel.service(|kind| match kind {
            SelectMainRequestKind::BundleId(pid) => {
                assert_eq!(pid, 777);
                SelectMainResponse::BundleId(Some("com.example.seven".to_owned()))
            }
            other => panic!("unexpected request kind {other:?}"),
        });
        assert_eq!(outcome, Some(SelectMainServiceOutcome::Serviced));
        assert_eq!(
            owner.join().unwrap(),
            Ok(Some("com.example.seven".to_owned()))
        );
    }

    #[test]
    fn prepublish_refusals_never_signal_or_service() {
        let (channel, wake) = test_channel();
        let calls = Arc::new(AtomicUsize::new(0));
        let before = wake.generation();

        // Already-expired absolute deadline: refused before publication.
        let latch = SpaceSelectLatch::detached();
        let cancel = Arc::new(AtomicBool::new(false));
        assert_eq!(
            channel.request_frontmost(NORMAL, &latch, &cancel, Instant::now()),
            Err(SelectMainRequestError::Expired)
        );

        // Already-cancelled latch: refused before publication.
        let cancelled_latch = SpaceSelectLatch::detached();
        cancelled_latch.cancel();
        assert_eq!(
            channel.request_frontmost(NORMAL, &cancelled_latch, &cancel, long_deadline()),
            Err(SelectMainRequestError::Cancelled)
        );

        assert_eq!(
            wake.generation(),
            before,
            "a never-published refusal must not signal main"
        );
        let cb_calls = calls.clone();
        assert_eq!(
            channel.service(move |_| {
                cb_calls.fetch_add(1, Ordering::SeqCst);
                SelectMainResponse::Frontmost(None)
            }),
            None
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn expiration_before_service_never_calls_callback() {
        let (channel, wake) = test_channel();
        let latch = SpaceSelectLatch::detached();
        let cancel = Arc::new(AtomicBool::new(false));
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_frontmost(NORMAL, &owner_latch, &owner_cancel, long_deadline())
        });
        assert_published(&wake, before);
        // Move the service's deadline behind the clock without racing a
        // sleeping test thread against a wall-clock timeout. The owner
        // may observe the stored deadline first and clear its own
        // ticket, so main then finds nothing to consume; either way the
        // callback never runs.
        channel.lock_state().current.as_mut().unwrap().deadline = Instant::now();
        let serviced = channel.service(|_| panic!("service must not call an expired request"));
        assert!(
            matches!(
                serviced,
                None | Some(SelectMainServiceOutcome::ExpiredBeforeCall)
            ),
            "{serviced:?}"
        );
        assert_eq!(
            owner.join().unwrap(),
            Err(SelectMainRequestError::Expired),
            "expiry before claim is a never-called outcome"
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let cb_calls = calls.clone();
        assert_eq!(
            channel.service(move |_| {
                cb_calls.fetch_add(1, Ordering::SeqCst);
                SelectMainResponse::Frontmost(Some((1, "late".to_owned())))
            }),
            None,
            "an expired-collected ticket leaves nothing to service"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn pause_suppresses_pending_busy_refused_and_resume_reenables() {
        let (channel, wake) = test_channel();
        let latch = SpaceSelectLatch::detached();
        let cancel = Arc::new(AtomicBool::new(false));
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_frontmost(NORMAL, &owner_latch, &owner_cancel, long_deadline())
        });
        assert_published(&wake, before);
        assert!(channel.has_pending());

        // The single slot is owned by the pending request: a concurrent
        // second publication is refused without displacing it.
        let other_latch = SpaceSelectLatch::detached();
        let other_cancel = Arc::new(AtomicBool::new(false));
        assert_eq!(
            channel.request_toggle(NORMAL, &other_latch, &other_cancel, long_deadline()),
            Err(SelectMainRequestError::Busy)
        );

        // Main park/shutdown suppression: the pending owner fails
        // closed promptly as never-called, and service runs nothing.
        channel.pause();
        assert!(!channel.is_available());
        assert_eq!(
            owner.join().unwrap(),
            Err(SelectMainRequestError::Unavailable)
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let cb_calls = calls.clone();
        assert_eq!(
            channel.service(move |_| {
                cb_calls.fetch_add(1, Ordering::SeqCst);
                SelectMainResponse::Frontmost(None)
            }),
            None
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // Publications while paused are refused before they happen.
        assert_eq!(
            channel.request_frontmost(NORMAL, &other_latch, &other_cancel, long_deadline()),
            Err(SelectMainRequestError::Unavailable)
        );

        // Resume admits only future requests; the suppressed one is
        // not resurrected (its owner already collected Unavailable).
        channel.resume();
        assert!(channel.is_available());
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_toggle(NORMAL, &owner_latch, &owner_cancel, long_deadline())
        });
        assert_published(&wake, before);
        let outcome = channel.service(|kind| {
            assert_eq!(kind, SelectMainRequestKind::Toggle);
            SelectMainResponse::Toggle(true)
        });
        assert_eq!(outcome, Some(SelectMainServiceOutcome::Serviced));
        assert_eq!(owner.join().unwrap(), Ok(true));
    }

    #[test]
    fn cancellation_before_claim_never_calls_callback() {
        let (channel, wake) = test_channel();
        let latch = SpaceSelectLatch::detached();
        let cancel = Arc::new(AtomicBool::new(false));
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_frontmost(NORMAL, &owner_latch, &owner_cancel, long_deadline())
        });
        assert_published(&wake, before);

        // Production lane cancellation sets both flags; the latch pulse
        // wakes the owner promptly.
        cancel.store(true, Ordering::SeqCst);
        latch.cancel();
        assert_eq!(
            owner.join().unwrap(),
            Err(SelectMainRequestError::Cancelled),
            "cancellation before claim is a never-called outcome"
        );

        let calls = Arc::new(AtomicUsize::new(0));
        let cb_calls = calls.clone();
        assert_eq!(
            channel.service(move |_| {
                cb_calls.fetch_add(1, Ordering::SeqCst);
                SelectMainResponse::Frontmost(None)
            }),
            None
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn service_checks_atomic_cancellation_immediately_before_call() {
        let (channel, wake) = test_channel();
        let latch = SpaceSelectLatch::detached();
        let cancel = Arc::new(AtomicBool::new(false));
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_frontmost(NORMAL, &owner_latch, &owner_cancel, long_deadline())
        });
        assert_published(&wake, before);

        // AtomicBool-only cancellation (no latch pulse): the owner's
        // latch wait cannot see it, so the service-side pre-dispatch
        // check is what must refuse the call and wake the owner.
        cancel.store(true, Ordering::SeqCst);
        let calls = Arc::new(AtomicUsize::new(0));
        let cb_calls = calls.clone();
        assert!(matches!(
            channel.service(move |_| {
                cb_calls.fetch_add(1, Ordering::SeqCst);
                SelectMainResponse::Frontmost(None)
            }),
            None | Some(SelectMainServiceOutcome::CancelledBeforeCall)
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            owner.join().unwrap(),
            Err(SelectMainRequestError::Cancelled)
        );
    }

    fn test_permit(id: u64, revoked: bool) -> crate::select_actuator::SelectIssuePermit {
        let permit = crate::select_actuator::SelectIssuePermit::new(
            id,
            format!("op-permit-{id}"),
            tiler_core::directional::OutputId("macos-display-1".to_owned()),
            0,
            None,
        );
        if revoked {
            permit.revoke();
        }
        permit
    }

    #[test]
    fn service_supersedes_revoked_toggle_before_call() {
        let (channel, wake) = test_channel();
        let latch = SpaceSelectLatch::detached();
        let cancel = Arc::new(AtomicBool::new(false));
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let permit = test_permit(21, true);
        let owner_permit = permit.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_toggle_with_permit(
                NORMAL,
                Some(owner_permit),
                &owner_latch,
                &owner_cancel,
                long_deadline(),
            )
        });
        assert_published(&wake, before);
        let calls = Arc::new(AtomicUsize::new(0));
        let cb_calls = calls.clone();
        assert_eq!(
            channel.service(move |_| {
                cb_calls.fetch_add(1, Ordering::SeqCst);
                SelectMainResponse::Toggle(true)
            }),
            Some(SelectMainServiceOutcome::SupersededBeforeCall)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0, "callback never ran");
        assert!(!permit.was_issued());
        assert_eq!(
            owner.join().unwrap(),
            Err(SelectMainRequestError::Superseded)
        );
    }

    #[test]
    fn service_marks_authorized_toggle_and_cleanup_bypasses_revoked_permit() {
        // Authorized Normal toggle: the post-claim gate marks the
        // permit issued and the callback runs exactly once.
        let (channel, wake) = test_channel();
        let latch = SpaceSelectLatch::detached();
        let cancel = Arc::new(AtomicBool::new(false));
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let permit = test_permit(22, false);
        let owner_permit = permit.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_toggle_with_permit(
                NORMAL,
                Some(owner_permit),
                &owner_latch,
                &owner_cancel,
                long_deadline(),
            )
        });
        assert_published(&wake, before);
        let calls = Arc::new(AtomicUsize::new(0));
        let cb_calls = calls.clone();
        assert_eq!(
            channel.service(move |_| {
                cb_calls.fetch_add(1, Ordering::SeqCst);
                SelectMainResponse::Toggle(true)
            }),
            Some(SelectMainServiceOutcome::Serviced)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(permit.was_issued(), "authorized toggle marked issued");
        assert_eq!(owner.join().unwrap(), Ok(true));

        // Cleanup-scope toggle never consults the permit: even a
        // revoked permit services normally (close authority survives).
        let (channel, wake) = test_channel();
        let latch = SpaceSelectLatch::detached();
        let cancel = Arc::new(AtomicBool::new(false));
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let permit = test_permit(23, true);
        let owner_permit = permit.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_toggle_with_permit(
                SelectMainRequestScope::Cleanup,
                Some(owner_permit),
                &owner_latch,
                &owner_cancel,
                long_deadline(),
            )
        });
        assert_published(&wake, before);
        let calls = Arc::new(AtomicUsize::new(0));
        let cb_calls = calls.clone();
        channel.service(move |_| {
            cb_calls.fetch_add(1, Ordering::SeqCst);
            SelectMainResponse::Toggle(true)
        });
        assert_eq!(calls.load(Ordering::SeqCst), 1, "cleanup bypass services");
        assert!(!permit.was_issued(), "cleanup never marks the permit");
        assert_eq!(owner.join().unwrap(), Ok(true));
    }

    #[test]
    fn cancellation_after_claim_is_claimed_unproved_and_service_never_waits() {
        let (channel, wake) = test_channel();
        let latch = SpaceSelectLatch::detached();
        let cancel = Arc::new(AtomicBool::new(false));
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_toggle(NORMAL, &owner_latch, &owner_cancel, long_deadline())
        });
        assert_published(&wake, before);

        // Service on a second thread with a callback that blocks until
        // released, proving the claim transition already happened.
        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let calls = Arc::new(AtomicUsize::new(0));
        let cb_calls = calls.clone();
        let service_channel = channel.clone();
        let service_thread = thread::spawn(move || {
            service_channel.service(move |kind| {
                cb_calls.fetch_add(1, Ordering::SeqCst);
                assert_eq!(kind, SelectMainRequestKind::Toggle);
                let _ = started_tx.send(());
                let _ = release_rx.recv();
                SelectMainResponse::Toggle(true)
            })
        });
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("main dispatch callback never started");

        // While the claimed callback is blocked, another service call
        // returns immediately having consumed nothing: main never waits
        // on a claimed ticket.
        let again_calls = Arc::new(AtomicUsize::new(0));
        let again_cb_calls = again_calls.clone();
        assert_eq!(
            channel.service(move |_| {
                again_cb_calls.fetch_add(1, Ordering::SeqCst);
                SelectMainResponse::Toggle(false)
            }),
            None
        );
        assert_eq!(again_calls.load(Ordering::SeqCst), 0);

        // Cancel during dispatch: the owner abandons the ticket as
        // claimed-unproved (the toggle may have happened) even though
        // the callback is still blocked.
        cancel.store(true, Ordering::SeqCst);
        latch.cancel();
        assert_eq!(
            owner.join().unwrap(),
            Err(SelectMainRequestError::ClaimedUnproved)
        );

        // Releasing the callback finishes it, but its proof is
        // discarded rather than delivered to the abandoned ticket.
        let _ = release_tx.send(());
        assert_eq!(
            service_thread.join().unwrap(),
            Some(SelectMainServiceOutcome::FinishedUnproved)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn late_reply_cannot_fulfill_newer_request() {
        let (channel, wake) = test_channel();
        let latch = SpaceSelectLatch::detached();
        let cancel = Arc::new(AtomicBool::new(false));

        // First request: claimed by a blocked callback, then cancelled
        // while that callback is still unable to reply.
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let (before, first_owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_frontmost(NORMAL, &owner_latch, &owner_cancel, long_deadline())
        });
        assert_published(&wake, before);

        let (started_tx, started_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let service_channel = channel.clone();
        let first_service = thread::spawn(move || {
            service_channel.service(move |kind| {
                assert_eq!(kind, SelectMainRequestKind::Frontmost);
                let _ = started_tx.send(());
                let _ = release_rx.recv();
                SelectMainResponse::Frontmost(Some((1, "late".to_owned())))
            })
        });
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("first dispatch callback never started");
        cancel.store(true, Ordering::SeqCst);
        latch.cancel();
        assert_eq!(
            first_owner.join().unwrap(),
            Err(SelectMainRequestError::ClaimedUnproved),
            "cancel during claimed dispatch is claimed-unproved"
        );

        // A newer request publishes into the freed slot while the first
        // callback is still blocked.
        let second_latch = SpaceSelectLatch::detached();
        let second_cancel = Arc::new(AtomicBool::new(false));
        let owner_latch = second_latch.clone();
        let owner_cancel = second_cancel.clone();
        let (before, second_owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_frontmost(NORMAL, &owner_latch, &owner_cancel, long_deadline())
        });
        assert_published(&wake, before);

        // Releasing the first callback delivers its late reply to a
        // ticket that no longer owns the slot: discarded, and the
        // newer request is still pending for its own service.
        let _ = release_tx.send(());
        assert_eq!(
            first_service.join().unwrap(),
            Some(SelectMainServiceOutcome::FinishedUnproved)
        );

        let outcome = channel.service(|kind| {
            assert_eq!(kind, SelectMainRequestKind::Frontmost);
            SelectMainResponse::Frontmost(Some((2, "fresh".to_owned())))
        });
        assert_eq!(outcome, Some(SelectMainServiceOutcome::Serviced));
        assert_eq!(
            second_owner.join().unwrap(),
            Ok(Some((2, "fresh".to_owned()))),
            "the newer request must receive its own exact reply, never the late one"
        );
    }

    #[test]
    fn cleanup_only_mode_suppresses_normal_and_services_cleanup() {
        let (channel, wake) = test_channel();
        let latch = SpaceSelectLatch::detached();
        let cancel = Arc::new(AtomicBool::new(false));

        // A normal ticket already pending when the drain opens is
        // suppressed never-called; its callback never runs.
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_frontmost(NORMAL, &owner_latch, &owner_cancel, long_deadline())
        });
        assert_published(&wake, before);
        channel.begin_cleanup_only(long_deadline());
        assert_eq!(
            owner.join().unwrap(),
            Err(SelectMainRequestError::Unavailable)
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let cb_calls = calls.clone();
        assert_eq!(
            channel.service(move |_| {
                cb_calls.fetch_add(1, Ordering::SeqCst);
                SelectMainResponse::Frontmost(None)
            }),
            None
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // A normal publication during the drain is refused before it
        // is ever published (no wake signal for main).
        let before = wake.generation();
        assert_eq!(
            channel.request_frontmost(NORMAL, &latch, &cancel, long_deadline()),
            Err(SelectMainRequestError::Unavailable)
        );
        assert_eq!(
            wake.generation(),
            before,
            "a suppressed normal request must not signal main"
        );

        // Cleanup-scope readback is the one admitted scope in the drain.
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_frontmost(
                SelectMainRequestScope::Cleanup,
                &owner_latch,
                &owner_cancel,
                long_deadline(),
            )
        });
        assert_published(&wake, before);
        let outcome = channel.service(|kind| {
            assert_eq!(kind, SelectMainRequestKind::Frontmost);
            SelectMainResponse::Frontmost(Some((9, "com.example.cleanup".to_owned())))
        });
        assert_eq!(outcome, Some(SelectMainServiceOutcome::Serviced));
        assert_eq!(
            owner.join().unwrap(),
            Ok(Some((9, "com.example.cleanup".to_owned())))
        );

        // Genuine cleanup of an already-issued toggle is serviced too.
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_toggle(
                SelectMainRequestScope::Cleanup,
                &owner_latch,
                &owner_cancel,
                long_deadline(),
            )
        });
        assert_published(&wake, before);
        let outcome = channel.service(|kind| {
            assert_eq!(kind, SelectMainRequestKind::Toggle);
            SelectMainResponse::Toggle(true)
        });
        assert_eq!(outcome, Some(SelectMainServiceOutcome::Serviced));
        assert_eq!(owner.join().unwrap(), Ok(true));
    }

    #[test]
    fn pending_cleanup_survives_drain_open_and_is_serviced() {
        // The tile loop breaks into the shutdown drain on a finite
        // soft deadline without suppressing the pending ticket. The
        // discriminating edge: a cleanup ticket published BEFORE the
        // drain opens (under a still-future drain deadline) survives
        // the transition pending and is serviced with its exact
        // reply - while the normal counterpart at the same
        // transition is refused never-called (covered by
        // `cleanup_only_mode_suppresses_normal_and_services_cleanup`).
        let (channel, wake) = test_channel();
        let latch = SpaceSelectLatch::detached();
        let cancel = Arc::new(AtomicBool::new(false));
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_frontmost(
                SelectMainRequestScope::Cleanup,
                &owner_latch,
                &owner_cancel,
                long_deadline(),
            )
        });
        assert_published(&wake, before);
        channel.begin_cleanup_only(long_deadline());
        assert!(
            channel.has_pending(),
            "the pre-transition cleanup ticket stays pending"
        );
        let outcome = channel.service(|kind| {
            assert_eq!(kind, SelectMainRequestKind::Frontmost);
            SelectMainResponse::Frontmost(Some((9, "com.example.cleanup".to_owned())))
        });
        assert_eq!(outcome, Some(SelectMainServiceOutcome::Serviced));
        assert_eq!(
            owner.join().unwrap(),
            Ok(Some((9, "com.example.cleanup".to_owned())))
        );
    }

    #[test]
    fn cleanup_only_mode_honors_earliest_deadline_and_close_suppresses_pending() {
        let latch = SpaceSelectLatch::detached();
        let cancel = Arc::new(AtomicBool::new(false));

        // A drain deadline already elapsed refuses a cleanup ticket at
        // publication, however long its own deadline is.
        let (channel, _wake) = test_channel();
        channel.begin_cleanup_only(Instant::now());
        assert_eq!(
            channel.request_frontmost(
                SelectMainRequestScope::Cleanup,
                &latch,
                &cancel,
                long_deadline()
            ),
            Err(SelectMainRequestError::Expired)
        );

        // The earliest deadline also wins at service for a cleanup
        // ticket published before the drain opened: pending cleanup
        // survives `begin_cleanup_only`, then the pre-dispatch check
        // refuses it expired without calling the callback.
        let (channel, wake) = test_channel();
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_frontmost(
                SelectMainRequestScope::Cleanup,
                &owner_latch,
                &owner_cancel,
                long_deadline(),
            )
        });
        assert_published(&wake, before);
        channel.begin_cleanup_only(Instant::now());
        // Either the service pre-dispatch check refuses it, or the
        // owner collects the same earliest-bound expiry itself first;
        // the dispatched callback must never run either way.
        assert!(matches!(
            channel.service(|_| panic!("service must not call a drain-expired cleanup")),
            None | Some(SelectMainServiceOutcome::ExpiredBeforeCall)
        ));
        assert_eq!(owner.join().unwrap(), Err(SelectMainRequestError::Expired));

        // Close at drain end suppresses a still-pending cleanup ticket
        // and refuses every later publication; nothing is serviced.
        let (channel, wake) = test_channel();
        channel.begin_cleanup_only(long_deadline());
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_frontmost(
                SelectMainRequestScope::Cleanup,
                &owner_latch,
                &owner_cancel,
                long_deadline(),
            )
        });
        assert_published(&wake, before);
        channel.close();
        assert_eq!(
            owner.join().unwrap(),
            Err(SelectMainRequestError::Unavailable)
        );
        assert_eq!(
            channel.request_frontmost(
                SelectMainRequestScope::Cleanup,
                &latch,
                &cancel,
                long_deadline()
            ),
            Err(SelectMainRequestError::Unavailable)
        );
        let calls = Arc::new(AtomicUsize::new(0));
        let cb_calls = calls.clone();
        assert_eq!(
            channel.service(move |_| {
                cb_calls.fetch_add(1, Ordering::SeqCst);
                SelectMainResponse::Frontmost(None)
            }),
            None
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn transient_suppression_leaves_channel_open_for_next_request() {
        let (channel, wake) = test_channel();
        let latch = SpaceSelectLatch::detached();
        let cancel = Arc::new(AtomicBool::new(false));

        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_frontmost(NORMAL, &owner_latch, &owner_cancel, long_deadline())
        });
        assert_published(&wake, before);

        // A transient fresh-gate refusal suppresses only this ticket.
        assert!(channel.suppress_pending());
        assert_eq!(
            owner.join().unwrap(),
            Err(SelectMainRequestError::Unavailable)
        );

        // Availability is untouched - no resume is called or needed -
        // so the channel cannot wedge across an idle park: the next
        // publication still signals main and is serviced normally.
        assert!(
            channel.is_available(),
            "transient refusal must not wedge availability"
        );
        assert!(!channel.suppress_pending(), "nothing is pending now");

        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let (before, owner) = spawn_owner(&channel, &wake, move |channel| {
            channel.request_frontmost(NORMAL, &owner_latch, &owner_cancel, long_deadline())
        });
        // The next request must signal main again (open-again).
        assert_published(&wake, before);
        let outcome = channel.service(|kind| {
            assert_eq!(kind, SelectMainRequestKind::Frontmost);
            SelectMainResponse::Frontmost(Some((3, "com.example.again".to_owned())))
        });
        assert_eq!(outcome, Some(SelectMainServiceOutcome::Serviced));
        assert_eq!(
            owner.join().unwrap(),
            Ok(Some((3, "com.example.again".to_owned())))
        );
    }

    #[test]
    fn shortened_drain_deadline_pulses_parked_cleanup_owner() {
        let (channel, wake) = test_channel();
        let latch = SpaceSelectLatch::detached();
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let owner_channel = channel.clone();
        let owner_latch = latch.clone();
        let owner_cancel = cancel.clone();
        let before = wake.generation();
        let owner = thread::spawn(move || {
            let _ = tx.send(owner_channel.request_frontmost(
                SelectMainRequestScope::Cleanup,
                &owner_latch,
                &owner_cancel,
                long_deadline(),
            ));
        });
        assert_published(&wake, before);
        // A cleanup owner parked on its long deadline must be pulsed
        // when the drain deadline shortens its wait, so it collects
        // the earliest-bound expiry promptly instead of sleeping
        // through the old bound.
        channel.begin_cleanup_only(Instant::now());
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(2))
                .expect("parked cleanup owner was not pulsed"),
            Err(SelectMainRequestError::Expired)
        );
        owner.join().unwrap();
    }
}
