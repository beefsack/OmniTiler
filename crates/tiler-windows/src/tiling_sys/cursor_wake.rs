#![forbid(unsafe_code)]
//! Focus-follows-cursor wake and pointer-activity ownership on the owner
//! side.
//!
//! All native work lives on one dedicated Raw Input side thread
//! ([`crate::ffi::RawPointerService`]): its own message-only window, its own
//! `RIDEV_INPUTSINK` registration while `cursorWarp` or
//! `focusFollowsCursor` is enabled and no fullscreen game holds the session,
//! and an explicit `RIDEV_REMOVE` on every disable, suspend, and shutdown.
//! This module only applies the desired mode, coalesces the single pending
//! motion wake, formats bounded diagnostics, and owns graceful teardown; the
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
//! Start and retry: the service starts only when a mode first wants it, at
//! most once per backoff window after a failed start, and a failed
//! registration or release is retried on a later eligible tick with the
//! same backoff. A dead side thread is never respawned (tiling degrades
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
    pub(super) fn configure(&mut self, ffc: bool, warp: bool, suspended: bool, now: Instant) {
        self.apply(ffc, warp, suspended, now, true);
    }

    /// Whether the source should be active (`cursorWarp` or
    /// `focusFollowsCursor`, and not fullscreen-suspended).
    fn wants(&self) -> bool {
        !self.suspended && (self.ffc || self.warp)
    }

    /// Fullscreen-game suspension edge: request removal of the registration
    /// before suspend work; the side thread applies it asynchronously.
    /// Re-register on resume only after the suspend decision cleared. A
    /// failed release hides the witness and is retried on a later eligible
    /// tick (including a suspended one).
    pub(super) fn set_suspended(&mut self, suspended: bool, now: Instant) {
        self.apply(self.ffc, self.warp, suspended, now, true);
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
        let Some(service) = self.service.as_ref() else {
            return;
        };
        if service.dead() {
            return;
        }
        let due = self.next_retry_at.is_none_or(|at| now >= at);
        if !due {
            return;
        }
        if self.wants() && !service.active() {
            // Registration failed or was never applied: the side thread
            // re-checks the pure decision on the kick.
            service.kick();
            self.next_retry_at = Some(now + RETRY);
        } else if !self.wants() && service.needs_release() {
            service.kick();
            self.next_retry_at = Some(now + RETRY);
        }
    }

    /// Graceful teardown: stop and join the side thread, then surface its
    /// final bounded outcome (a failed release included). [`Drop`] is the
    /// backstop for every other exit path.
    pub(super) fn shutdown(&mut self) {
        self.ffc = false;
        self.warp = false;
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

    fn apply(&mut self, ffc: bool, warp: bool, suspended: bool, now: Instant, immediate: bool) {
        let changed = self.ffc != ffc || self.warp != warp || self.suspended != suspended;
        self.ffc = ffc;
        self.warp = warp;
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
                service.set_mode(self.ffc, self.warp, self.suspended);
            }
            self.next_retry_at = None;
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
                service.set_mode(self.ffc, self.warp, self.suspended);
                self.service = Some(service);
                self.next_retry_at = None;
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
}
