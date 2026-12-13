#![forbid(unsafe_code)]

//! Adapter for the serialized tile select lane. Standalone MC and swipe
//! callers keep their existing native reads; a scoped owner never falls
//! back to AppKit if the tile main loop cannot answer.

use std::cell::{Cell, OnceCell, RefCell};
use std::sync::{Arc, atomic::AtomicBool};
use std::time::{Duration, Instant};

use crate::ffi::{self, SpaceSelectLatch};
use crate::mc_probe::{MC_GROUP_POLL_MS, McError};
use crate::select_main_request::{
    SelectMainRequestChannel, SelectMainRequestError as RequestError, SelectMainRequestKind,
    SelectMainRequestScope, SelectMainResponse,
};

struct OwnerContext {
    channel: Option<SelectMainRequestChannel>,
    latch: Arc<SpaceSelectLatch>,
    cancel: Arc<AtomicBool>,
    cleanup: OnceCell<(SpaceSelectLatch, Arc<AtomicBool>)>,
    /// The scoped job's issue permit (`None` on legacy lanes): consulted
    /// only at an actual first irreversible effect on this thread, and
    /// carried on Toggle tickets for the main-thread check.
    issue_permit: Option<crate::select_actuator::SelectIssuePermit>,
    /// `issue` trace emitted once per job, after the actual effect.
    issue_emitted: Cell<bool>,
}

thread_local! {
    static OWNER: RefCell<Option<OwnerContext>> = const { RefCell::new(None) };
    static DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
    static CLEANUP: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn during_job<T>(
    channel: Option<SelectMainRequestChannel>,
    latch: Arc<SpaceSelectLatch>,
    cancel: Arc<AtomicBool>,
    issue_permit: Option<crate::select_actuator::SelectIssuePermit>,
    body: impl FnOnce() -> T,
) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            OWNER.with(|owner| *owner.borrow_mut() = None);
        }
    }
    OWNER.with(|owner| {
        debug_assert!(owner.borrow().is_none(), "select jobs are not reentrant");
        *owner.borrow_mut() = Some(OwnerContext {
            channel,
            latch,
            cancel,
            cleanup: OnceCell::new(),
            issue_permit,
            issue_emitted: Cell::new(false),
        });
    });
    let _reset = Reset;
    body()
}

fn scoped_cell<V: Copy, T>(cell: &Cell<V>, value: V, body: impl FnOnce() -> T) -> T {
    struct Reset<'a, V: Copy>(&'a Cell<V>, V);
    impl<V: Copy> Drop for Reset<'_, V> {
        fn drop(&mut self) {
            self.0.set(self.1);
        }
    }
    let _reset = Reset(cell, cell.replace(value));
    body()
}

pub(crate) fn until<T>(deadline: Instant, body: impl FnOnce() -> T) -> T {
    DEADLINE.with(|bound| {
        scoped_cell(
            bound,
            Some(bound.get().map_or(deadline, |d| d.min(deadline))),
            body,
        )
    })
}

/// Only readback and cleanup of an already-issued MC effect survive job
/// cancellation, and cleanup scope is the only scope the main loop admits
/// while it drains shutdown (capped at the drain deadline). The main loop
/// can still suppress an individual ticket on host hold (session lock,
/// Secure Input, loginwindow) and closes the channel at drain end.
/// Neither a new open nor a Space selection can use this scope.
pub(crate) fn cleanup<T>(body: impl FnOnce() -> T) -> T {
    CLEANUP.with(|flag| scoped_cell(flag, true, body))
}

fn request<T>(
    send: impl FnOnce(
        &SelectMainRequestChannel,
        SelectMainRequestScope,
        &Option<crate::select_actuator::SelectIssuePermit>,
        &SpaceSelectLatch,
        &Arc<AtomicBool>,
        Instant,
    ) -> Result<T, RequestError>,
) -> Option<Result<T, RequestError>> {
    OWNER.with(|owner| {
        let owner = owner.borrow();
        let owner = owner.as_ref()?;
        let Some(channel) = owner.channel.as_ref() else {
            return Some(Err(RequestError::Unavailable));
        };
        let (latch, cancel) = if CLEANUP.get() {
            let (latch, cancel) = owner.cleanup.get_or_init(|| {
                (
                    SpaceSelectLatch::detached(),
                    Arc::new(AtomicBool::new(false)),
                )
            });
            (latch, cancel)
        } else {
            (owner.latch.as_ref(), &owner.cancel)
        };
        let deadline = Instant::now() + Duration::from_millis(MC_GROUP_POLL_MS);
        let deadline = DEADLINE.get().map_or(deadline, |d| d.min(deadline));
        let scope = if CLEANUP.get() {
            SelectMainRequestScope::Cleanup
        } else {
            SelectMainRequestScope::Normal
        };
        Some(send(
            channel,
            scope,
            &owner.issue_permit,
            latch,
            cancel,
            deadline,
        ))
    })
}

pub(crate) fn frontmost_app() -> Option<(i32, String)> {
    match request(|channel, scope, _permit, latch, cancel, deadline| {
        channel.request_frontmost(scope, latch, cancel, deadline)
    }) {
        Some(result) => result.ok().flatten(),
        None => ffi::frontmost_app(),
    }
}

pub(crate) fn running_apps() -> Result<Vec<(i32, String)>, String> {
    match request(|channel, scope, _permit, latch, cancel, deadline| {
        channel.request_running_apps(scope, latch, cancel, deadline)
    }) {
        Some(result) => {
            result.map_err(|error| format!("running applications unavailable: {error:?}"))
        }
        None => Ok(ffi::running_apps()),
    }
}

/// Mark the scoped job issued at an exact first-irreversible-effect point
/// on this acting thread (post/press). `true` when there is no permit,
/// the job already issued (continuation proceeds), or this call issues
/// it; `false` forever when revoked first (checked no-call: the caller
/// must not actuate).
pub(crate) fn job_permit_mark_issued() -> bool {
    OWNER.with(|owner| match &*owner.borrow() {
        Some(context) => match &context.issue_permit {
            None => true,
            Some(permit) => permit.mark_issued(),
        },
        None => true,
    })
}

/// Emit the job's one `issue` record after its actual first effect,
/// stamped at the permit mark (`issue_stamp_us`, 0 until issued). No
/// permit, already emitted, or unissued: nothing. Callers invoke this
/// only after the native call returned, never between gate and call.
pub(crate) fn emit_job_issue(route: &str) {
    OWNER.with(|owner| {
        let owner = owner.borrow();
        let Some(context) = owner.as_ref() else {
            return;
        };
        let Some(permit) = &context.issue_permit else {
            return;
        };
        if context.issue_emitted.replace(true) {
            return;
        }
        let stamp = permit.issue_stamp_us();
        if stamp != 0 {
            crate::mc_presentation_trace::emit_stage_at(
                stamp,
                "issue",
                format_args!(" route={route}"),
            );
        }
    });
}

pub(crate) fn bundle_id_for_pid(pid: i32) -> Result<Option<String>, String> {
    match request(|channel, scope, _permit, latch, cancel, deadline| {
        channel.request_bundle_id(scope, pid, latch, cancel, deadline)
    }) {
        Some(result) => result.map_err(|error| format!("bundle identity unavailable: {error:?}")),
        None => Ok(ffi::bundle_id_for_pid(pid)),
    }
}

pub(crate) fn launch_toggle() -> Result<bool, McError> {
    match request(|channel, scope, permit, latch, cancel, deadline| {
        channel.request_toggle_with_permit(scope, permit.clone(), latch, cancel, deadline)
    }) {
        Some(Err(RequestError::ClaimedUnproved)) => Err(McError::Dispatch(
            "Mission Control toggle started on main but unproved; no retry".to_owned(),
        )),
        Some(Err(RequestError::Superseded)) => Err(McError::Superseded(
            "Mission Control toggle superseded at the checked main-thread call; no toggle sent"
                .to_owned(),
        )),
        Some(Ok(sent)) => {
            if sent {
                emit_job_issue("mc-toggle");
            }
            Ok(sent)
        }
        Some(Err(error)) => Err(McError::Blocked(format!(
            "Mission Control toggle not sent on main: {error:?}"
        ))),
        None => Ok(ffi::mc_launch_toggle()),
    }
}

pub(crate) fn dispatch(
    _main: objc2::MainThreadMarker,
    kind: SelectMainRequestKind,
) -> SelectMainResponse {
    match kind {
        SelectMainRequestKind::Frontmost => SelectMainResponse::Frontmost(ffi::frontmost_app()),
        SelectMainRequestKind::RunningApps => SelectMainResponse::RunningApps(ffi::running_apps()),
        SelectMainRequestKind::BundleId(pid) => {
            SelectMainResponse::BundleId(ffi::bundle_id_for_pid(pid))
        }
        SelectMainRequestKind::Toggle => SelectMainResponse::Toggle(ffi::mc_launch_toggle()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    fn test_permit(revoked: bool) -> crate::select_actuator::SelectIssuePermit {
        let permit = crate::select_actuator::SelectIssuePermit::new(
            7,
            "op-permit-test".to_owned(),
            tiler_core::directional::OutputId("out-main".to_owned()),
            0,
            None,
        );
        if revoked {
            permit.revoke();
        }
        permit
    }

    #[test]
    fn revoked_permit_supersedes_toggle_without_main_call() {
        let wake = ffi::MainWakeSignal::default();
        let channel = SelectMainRequestChannel::new(wake.clone());
        let seen = wake.generation();
        let ran = Arc::new(AtomicBool::new(false));
        let permit = test_permit(true);
        let ran_owner = ran.clone();
        let owner_channel = channel.clone();
        let owner = std::thread::spawn(move || {
            let latch = Arc::new(SpaceSelectLatch::detached());
            during_job(
                Some(owner_channel),
                latch,
                Arc::new(AtomicBool::new(false)),
                Some(permit),
                move || {
                    let _ = ran_owner;
                    launch_toggle()
                },
            )
        });
        assert!(wake.wait_for_advance(seen, Duration::from_secs(2)));
        let ran_service = ran.clone();
        channel.service(move |_kind| {
            ran_service.store(true, Ordering::SeqCst);
            SelectMainResponse::Toggle(true)
        });
        let outcome = owner.join().unwrap();
        assert!(!ran.load(Ordering::SeqCst), "main callback must never run");
        assert!(
            matches!(outcome, Err(McError::Superseded(_))),
            "revoked permit yields typed superseded, got {outcome:?}"
        );
    }

    #[test]
    fn cancelled_owner_can_close_an_issued_toggle_during_shutdown() {
        let wake = ffi::MainWakeSignal::default();
        let channel = SelectMainRequestChannel::new(wake.clone());
        let deadline = Instant::now() + Duration::from_secs(5);
        channel.begin_cleanup_only(deadline);
        let seen = wake.generation();
        let owner_channel = channel.clone();
        let owner = std::thread::spawn(move || {
            let latch = Arc::new(SpaceSelectLatch::detached());
            latch.cancel();
            during_job(
                Some(owner_channel),
                latch,
                Arc::new(AtomicBool::new(true)),
                None,
                || {
                    assert!(matches!(launch_toggle(), Err(McError::Blocked(_))));
                    cleanup(launch_toggle)
                },
            )
        });

        assert!(wake.wait_for_advance(seen, Duration::from_secs(2)));
        channel.service(|kind| {
            assert_eq!(kind, SelectMainRequestKind::Toggle);
            SelectMainResponse::Toggle(true)
        });
        assert!(owner.join().unwrap().expect("cleanup close was serviced"));
    }
}
