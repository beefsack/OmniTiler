#![forbid(unsafe_code)]
//! Focus-follows-cursor wake and pointer-activity ownership on the owner
//! side.
//!
//! All native work lives on one dedicated Raw Input side thread
//! ([`crate::ffi::RawPointerService`]): its own message-only window, its own
//! `RIDEV_INPUTSINK` registration while `cursorWarp` or
//! `focusFollowsCursor` is enabled, a scoped managed drag gesture is open,
//! and no fullscreen game holds the session, and an explicit
//! `RIDEV_REMOVE` on every disable, suspend, and shutdown. This module
//! only applies the desired mode, coalesces the single pending motion
//! wake, formats bounded diagnostics, and owns graceful teardown; the
//! owner never installs a low-level mouse hook and never pumps `WM_INPUT`.
//!
//! Q2: the side thread publishes the pointer-activity generation
//! independently of wakes. Warp-only operation therefore never wakes the
//! owner, a successful (re)arm advances the generation so a pre-arm
//! baseline cannot alias, and the witness reports `None` while inactive,
//! suspended, stopped, failed, or released.
//!
//! Focus-follows-cursor: the owner notification event is a dedicated
//! auto-reset handle appended to the outer wait, so a motion crossing wakes
//! the loop into a full turn (settings, suspend check, core reconciliation)
//! without reusing the input or render-ack wakes. At most one notification
//! is pending until the owner takes it; every active turn takes it even
//! when another edge already woke the turn, so later motion can still wake.
//!
//! Transient drag: the same side thread and coalescer claim a separate
//! pending drag wake on coalesced motion while drag demand is applied, and
//! the same owner event signals it (the owner takes both pending bits on
//! every active turn, so neither strands). The refresh arms drag demand
//! once per sample after exact lifetime/scope proof under the gesture
//! identity; tick gates only disarm. Demand never registers at idle or
//! while suspended, and a retired identity never rearms (only a fresh
//! START's new identity may arm after a loss), so ending, cancelling, or
//! losing the gesture (or suspension, or shutdown) disarms it durably
//! through the normal mode apply.
//!
//! Start and retry: the service starts only when a mode first wants it, at
//! most once per backoff window after a failed start, and a failed
//! registration or release is retried on a later eligible tick with the
//! same backoff. An owed retry arms [`CursorWake::retry_deadline`]; healthy
//! idle arms nothing. A dead side thread is never respawned (tiling degrades
//! without motion wakes and without the Q2 witness); proof paths never arm
//! or start anything because they have no live settings.

use std::time::{Duration, Instant};

/// Retry backoff for failed service starts, registrations, and releases:
/// eligible ticks reconcile, but never faster than this.
const RETRY: Duration = Duration::from_secs(5);

/// One bounded side-thread outcome for the owner trace.
pub(super) struct WakeDiag {
    pub op: &'static str,
    pub ok: bool,
}

/// Raw Input service ownership and desired mode for one owner run.
pub(super) struct CursorWake {
    service: Option<crate::ffi::RawPointerService>,
    ffc: bool,
    warp: bool,
    /// Armed drag identity visible to the side thread (`0` = none).
    drag_gid: u64,
    /// Last retired gesture identity. A retired identity is never
    /// presented to the side thread again: re-presenting it would
    /// recreate the exact `(gid, not-pending)` packed snapshot a
    /// delayed producer for that gesture is CASing against (ABA), so
    /// only a fresh START's new identity may arm after a retirement.
    /// Cleared when a new identity arms.
    retired_gid: u64,
    suspended: bool,
    next_retry_at: Option<Instant>,
    last_ok: Option<bool>,
    diag_seq: u64,
    pending: Option<WakeDiag>,
}

impl CursorWake {
    /// New source: physically off, no thread. The first configure decides
    /// the correct mode from live settings and the suspend decision.
    pub(super) fn new() -> Self {
        Self {
            service: None,
            ffc: false,
            warp: false,
            drag_gid: 0,
            retired_gid: 0,
            suspended: true,
            next_retry_at: None,
            last_ok: None,
            diag_seq: 0,
            pending: None,
        }
    }

    /// Apply the desired mode edge. Starts the side thread on the first
    /// enable (subject to the start backoff) and applies mode/IPC only when
    /// a value changed, so steady ticks never bump the side-thread epoch.
    pub(super) fn configure(
        &mut self,
        ffc: bool,
        warp: bool,
        drag_gid: u64,
        suspended: bool,
        now: Instant,
    ) {
        self.apply(ffc, warp, drag_gid, suspended, now, true);
    }

    /// Whether the source should be active (`cursorWarp`,
    /// `focusFollowsCursor`, or transient drag demand, and not
    /// fullscreen-suspended).
    fn wants(&self) -> bool {
        !self.suspended && (self.ffc || self.warp || self.drag_gid != 0)
    }

    /// Fullscreen-game suspension edge: request removal of the registration
    /// before suspend work; the side thread applies it asynchronously.
    /// Re-register on resume only after the suspend decision cleared. A
    /// failed release hides the witness and is retried on a later eligible
    /// tick (including a suspended one).
    ///
    /// Suspension entry also retires any armed drag identity in this same
    /// mode transition (`drag_gid = 0` rides the one `set_mode`): demand
    /// never survives into suspension, and no later suspended tick owes a
    /// second, separate disarm wake to learn that.
    pub(super) fn set_suspended(&mut self, suspended: bool, now: Instant) {
        let drag_gid = if suspended { 0 } else { self.drag_gid };
        self.apply(self.ffc, self.warp, drag_gid, suspended, now, true);
    }

    /// Currently armed drag-demand identity (`0` = none while off or
    /// retired): the identity the last refresh arm (or disarm)
    /// committed. Tick gates compare the cheap live candidate against
    /// this value; `configure` never changes it.
    pub(super) fn armed_drag_gid(&self) -> u64 {
        self.drag_gid
    }

    /// Retire with `0`; only a preview refresh with freshly proved scope
    /// and lifetime may pass a nonzero gesture identity.
    pub(super) fn set_drag(&mut self, drag_gid: u64, now: Instant) {
        self.apply(self.ffc, self.warp, drag_gid, self.suspended, now, true);
    }

    /// Eligible-tick service: retry a failed start, registration, or release
    /// at most once per backoff window. Call on every tick after the suspend
    /// decision, including a suspended tick: a release that failed while a
    /// game holds the session must still retry.
    pub(super) fn service(&mut self, now: Instant) {
        if self.service.is_none() {
            if self.wants() {
                self.start(now, false);
            }
            return;
        }
        if !self.retry_owed() {
            return;
        }
        let due = self.next_retry_at.is_none_or(|at| now >= at);
        if !due {
            return;
        }
        if let Some(service) = self.service.as_ref() {
            // Kick: the side thread re-checks its pure decision.
            service.kick();
            self.next_retry_at = Some(now + RETRY);
        }
    }

    /// Armed retry deadline: `Some` only while a retry is owed
    /// (`retry_owed`); unarmed owed retries report `now`. Healthy idle
    /// arms nothing.
    pub(super) fn retry_deadline(&self, now: Instant) -> Option<Instant> {
        self.retry_owed().then(|| self.next_retry_at.unwrap_or(now))
    }

    /// Whether a retry is owed: demand without a service, or a live
    /// service wanted-but-inactive / unwanted with release pending.
    /// Behind both [`Self::service`] and [`Self::retry_deadline`].
    fn retry_owed(&self) -> bool {
        match self.service.as_ref() {
            None => self.wants(),
            Some(service) => {
                !service.dead()
                    && ((self.wants() && !service.active())
                        || (!self.wants() && service.needs_release()))
            }
        }
    }

    /// Graceful teardown: stop and join the side thread, then surface its
    /// final bounded outcome (a failed release included). [`Drop`] is the
    /// backstop for every other exit path.
    pub(super) fn shutdown(&mut self) {
        self.ffc = false;
        self.warp = false;
        if self.drag_gid != 0 {
            self.retired_gid = self.drag_gid;
        }
        self.drag_gid = 0;
        self.suspended = true;
        if let Some(mut service) = self.service.take() {
            service.stop();
            self.absorb_diags(&service);
        }
    }

    /// Coalesced focus-follows-cursor wake: true once per pending motion
    /// event. The caller runs a normal full turn (same sampling as every
    /// owner wake); nothing here reads the cursor or the window tree.
    pub(super) fn take_notify(&mut self) -> bool {
        self.service
            .as_ref()
            .is_some_and(|service| service.take_notify())
    }

    /// Coalesced drag wake: true once per pending drag notification. The
    /// caller gates it on the live gesture still being open, then runs the
    /// normal full turn into the live gesture refresh.
    pub(super) fn take_drag_notify(&mut self) -> bool {
        self.service
            .as_ref()
            .is_some_and(|service| service.take_drag_notify())
    }

    /// Owner notification event for the outer wait, once the side thread
    /// exists. Never the input or render-ack wake.
    pub(super) fn owner_event(&self) -> Option<std::os::windows::io::RawHandle> {
        self.service.as_ref().map(|service| service.owner_raw())
    }

    /// Drain one bounded diagnostic, if any. Failures report at most once
    /// per backoff window; success reports on first start/registration and
    /// on recovery; steady success stays quiet.
    pub(super) fn take_diag(&mut self) -> Option<WakeDiag> {
        if let Some(diag) = self.pending.take() {
            return Some(diag);
        }
        let service = self.service.as_ref()?;
        let (seq, diag) = service.take_diag(self.diag_seq)?;
        self.diag_seq = seq;
        let report = !diag.ok || self.last_ok != Some(true);
        self.last_ok = Some(diag.ok);
        report.then_some(WakeDiag {
            op: diag.op,
            ok: diag.ok,
        })
    }

    fn apply(
        &mut self,
        ffc: bool,
        warp: bool,
        drag_gid: u64,
        suspended: bool,
        now: Instant,
        immediate: bool,
    ) {
        // Refuse a retired identity: the side thread only ever sees `0`
        // for it, so its packed state can never again match a delayed
        // producer's CAS snapshot for the retired gesture.
        let drag_gid = if drag_gid != 0 && drag_gid == self.retired_gid {
            0
        } else {
            drag_gid
        };
        let changed = self.ffc != ffc
            || self.warp != warp
            || self.drag_gid != drag_gid
            || self.suspended != suspended;
        self.ffc = ffc;
        self.warp = warp;
        if drag_gid == 0 {
            if self.drag_gid != 0 {
                self.retired_gid = self.drag_gid;
            }
        } else {
            self.retired_gid = 0;
        }
        self.drag_gid = drag_gid;
        self.suspended = suspended;
        if self.service.is_none() {
            if self.wants() {
                // An edge starts immediately; steady ticks respect the start
                // backoff (a failed spawn must not be retried every tick).
                self.start(now, immediate && changed);
            }
            return;
        }
        if changed {
            if let Some(service) = self.service.as_ref() {
                service.set_mode(self.ffc, self.warp, self.drag_gid, self.suspended);
            }
            // set_mode signalled; if it fails, retry in RETRY.
            self.next_retry_at = Some(now + RETRY);
        }
    }

    /// One start attempt: `None` mode state stays as configured, and a
    /// refusal backs off and reports. Never respawns a dead service.
    fn start(&mut self, now: Instant, immediate: bool) {
        if !immediate && !self.next_retry_at.is_none_or(|at| now >= at) {
            return;
        }
        match crate::ffi::RawPointerService::start() {
            Some(service) => {
                service.set_mode(self.ffc, self.warp, self.drag_gid, self.suspended);
                self.service = Some(service);
                // set_mode signalled; if it fails, retry in RETRY.
                self.next_retry_at = Some(now + RETRY);
            }
            None => {
                self.next_retry_at = Some(now + RETRY);
                self.pending = Some(WakeDiag {
                    op: "start",
                    ok: false,
                });
            }
        }
    }

    fn absorb_diags(&mut self, service: &crate::ffi::RawPointerService) {
        let Some((seq, diag)) = service.take_diag(self.diag_seq) else {
            return;
        };
        self.diag_seq = seq;
        let report = !diag.ok || self.last_ok != Some(true);
        self.last_ok = Some(diag.ok);
        if report {
            self.pending = Some(WakeDiag {
                op: diag.op,
                ok: diag.ok,
            });
        }
    }
}

impl Drop for CursorWake {
    /// Backstop for every owner exit path: stop and join the side thread.
    /// The OS releases the registration in any case, but the graceful path
    /// does not rely on that.
    fn drop(&mut self) {
        if let Some(mut service) = self.service.take() {
            service.stop();
        }
    }
}

#[cfg(test)]
impl CursorWake {
    /// Test seam: an armed, unsuspended source with one pending
    /// focus-follows-cursor notification.
    pub(super) fn test_armed_with_pending_notify() -> Self {
        Self {
            service: Some(crate::ffi::RawPointerService::test_armed_with_pending_notify()),
            ffc: true,
            warp: false,
            drag_gid: 0,
            retired_gid: 0,
            suspended: false,
            next_retry_at: None,
            last_ok: None,
            diag_seq: 0,
            pending: None,
        }
    }

    /// Test seam: claim as the side thread would on its next motion probe.
    pub(super) fn test_claim_notify(&self) -> bool {
        self.service
            .as_ref()
            .is_some_and(|service| service.test_claim_notify())
    }

    /// Test seam: a drag-demand source with one pending drag notification.
    pub(super) fn test_armed_with_pending_drag_notify(gid: u64) -> Self {
        Self {
            service: Some(crate::ffi::RawPointerService::test_armed_with_pending_drag_notify(gid)),
            ffc: false,
            warp: false,
            drag_gid: gid,
            retired_gid: 0,
            suspended: false,
            // As in production `configure`/`start`: signalling the
            // service arms the retry backoff, so an owed retry does
            // not report due immediately.
            next_retry_at: Some(Instant::now() + RETRY),
            last_ok: None,
            diag_seq: 0,
            pending: None,
        }
    }

    /// Test seam: a passive source (service present, thread absent, all
    /// modes off): mode applies land on the seam service only, so tests
    /// that arm drag demand through production entries never spawn the
    /// real side thread or contend for the process-global service.
    pub(super) fn test_passive() -> Self {
        Self {
            service: Some(crate::ffi::RawPointerService::test_passive()),
            ffc: false,
            warp: false,
            drag_gid: 0,
            retired_gid: 0,
            suspended: false,
            next_retry_at: None,
            last_ok: None,
            diag_seq: 0,
            pending: None,
        }
    }

    /// Test seam: suspended, release pending, retry armed at
    /// `retry_at`, over the passive seam service (no side thread).
    pub(super) fn test_suspended_release_pending(retry_at: Instant) -> Self {
        let mut wake = Self::test_passive();
        wake.ffc = true;
        wake.suspended = true;
        wake.next_retry_at = Some(retry_at);
        wake.service
            .as_ref()
            .expect("passive seam service")
            .test_mark_release_pending();
        wake
    }

    /// Test seam: claim drag as the side thread would on its next probe.
    pub(super) fn test_claim_drag_notify(&self) -> bool {
        self.service
            .as_ref()
            .is_some_and(|service| service.test_claim_drag_notify(self.drag_gid))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retired_gesture_identity_never_rearms() {
        // Delayed-producer ABA scenario: after disarm, a refresh rearm
        // attempt for the same gesture must be refused before it ever
        // reaches the side thread, so a producer claim that was delayed
        // across the disarm cannot CAS into a recreated snapshot. Only
        // a fresh START's new identity arms.
        let mut wake = CursorWake::test_armed_with_pending_drag_notify(1);
        assert!(wake.take_drag_notify());
        wake.set_drag(0, Instant::now());
        assert_eq!(wake.armed_drag_gid(), 0);
        wake.set_drag(1, Instant::now());
        assert_eq!(wake.armed_drag_gid(), 0);
        {
            let service = wake.service.as_ref().expect("seam service");
            assert!(!service.test_claim_drag_notify(1));
            assert!(!service.take_drag_notify());
        }
        wake.set_drag(2, Instant::now());
        assert_eq!(wake.armed_drag_gid(), 2);
        let service = wake.service.as_ref().expect("seam service");
        assert!(!service.test_claim_drag_notify(1));
        assert!(service.test_claim_drag_notify(2));
        assert!(service.take_drag_notify());
    }

    #[test]
    fn suspended_entry_retires_armed_drag_atomically() {
        // Suspension entry retires the armed identity in the same mode
        // transition: immediately after `set_suspended(true)` the armed
        // gid is already 0 (no later suspended tick owes a separate
        // disarm), resume does not resurrect it, and the retired
        // identity itself never rearms.
        let mut wake = CursorWake::test_armed_with_pending_drag_notify(7);
        assert_eq!(wake.armed_drag_gid(), 7);
        wake.set_suspended(true, Instant::now());
        assert_eq!(
            wake.armed_drag_gid(),
            0,
            "suspend entry retires drag demand"
        );
        let service = wake.service.as_ref().expect("seam service");
        assert!(!service.test_claim_drag_notify(7));
        wake.set_suspended(false, Instant::now());
        assert_eq!(wake.armed_drag_gid(), 0, "resume never resurrects demand");
        wake.set_drag(7, Instant::now());
        assert_eq!(wake.armed_drag_gid(), 0, "retired identity never rearms");
        wake.set_drag(8, Instant::now());
        assert_eq!(wake.armed_drag_gid(), 8, "a fresh identity may arm");
    }
}
