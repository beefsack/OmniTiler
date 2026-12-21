#![forbid(unsafe_code)]

//! Adapter for the serialized tile select lane. Standalone MC and swipe
//! callers keep their existing native reads; a scoped owner never falls
//! back to AppKit if the tile main loop cannot answer.

use std::cell::Cell;
#[cfg(any(target_os = "macos", test))]
use std::cell::{OnceCell, RefCell};
#[cfg(any(target_os = "macos", test))]
use std::sync::Arc;
#[cfg(any(target_os = "macos", test))]
use std::sync::atomic::AtomicBool;
#[cfg(any(target_os = "macos", test))]
use std::time::{Duration, Instant};

#[cfg(any(target_os = "macos", test))]
use crate::ffi;
#[cfg(any(target_os = "macos", test))]
use crate::ffi::SpaceSelectLatch;
#[cfg(any(target_os = "macos", test))]
use crate::mc_probe::{MC_GROUP_POLL_MS, McError};
#[cfg(any(target_os = "macos", test))]
use crate::select_main_request::{
    SelectMainRequestChannel, SelectMainRequestError as RequestError, SelectMainRequestKind,
    SelectMainRequestScope, SelectMainResponse,
};

#[cfg(any(target_os = "macos", test))]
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

#[cfg(any(target_os = "macos", test))]
thread_local! {
    static OWNER: RefCell<Option<OwnerContext>> = const { RefCell::new(None) };
    static DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
    static CLEANUP: Cell<bool> = const { Cell::new(false) };
}

thread_local! {
    /// Whether the native workspace selector (gesture post, chord, or
    /// Mission Control AX press) actually ran on this thread during the job
    /// scope. Deliberately separate from the issue permit: a trailing
    /// creation press or a Mission Control toggle can spend the permit
    /// (`was_issued`) with no selector actuation at all, so `was_issued`
    /// must never be read as "the selector ran". Set only at the actual
    /// selector post/press points (never Add, never toggle); reset at
    /// every job-scope entry and by the managed-send owner around its
    /// bridged destination select, whose thread runs outside
    /// [`during_job`].
    static VIEW_CALLED: Cell<bool> = const { Cell::new(false) };
}

#[cfg(any(target_os = "macos", test))]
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
            VIEW_CALLED.with(|called| called.set(false));
        }
    }
    VIEW_CALLED.with(|called| called.set(false));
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

#[cfg(any(target_os = "macos", test))]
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

#[cfg(target_os = "macos")]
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
#[cfg(any(target_os = "macos", test))]
pub(crate) fn cleanup<T>(body: impl FnOnce() -> T) -> T {
    CLEANUP.with(|flag| scoped_cell(flag, true, body))
}

#[cfg(any(target_os = "macos", test))]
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

#[cfg(target_os = "macos")]
pub(crate) fn frontmost_app() -> Option<(i32, String)> {
    match request(|channel, scope, _permit, latch, cancel, deadline| {
        channel.request_frontmost(scope, latch, cancel, deadline)
    }) {
        Some(result) => result.ok().flatten(),
        None => ffi::frontmost_app(),
    }
}

#[cfg(target_os = "macos")]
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
#[cfg(any(target_os = "macos", test))]
pub(crate) fn job_permit_mark_issued() -> bool {
    OWNER.with(|owner| match &*owner.borrow() {
        Some(context) => match &context.issue_permit {
            None => true,
            Some(permit) => permit.mark_issued(),
        },
        None => true,
    })
}

/// Record that the native selector actually ran on this thread.
/// Call only at the actual post/press point — never at a
/// creation (Add) press, a Mission Control toggle, or a permit mark.
pub(crate) fn job_mark_view_called() {
    VIEW_CALLED.with(|called| called.set(true));
}

/// Whether the native selector actually actuated during the current
/// job scope (see [`job_mark_view_called`]). Unscoped threads read the
/// last value set on their own thread; callers that reuse a bare thread
/// (the managed-send owner) reset before the effect and read after it.
pub(crate) fn job_view_called() -> bool {
    VIEW_CALLED.with(|called| called.get())
}

/// Clear the thread's selector-actuation record for a fresh job scope.
pub(crate) fn job_reset_view_called() {
    VIEW_CALLED.with(|called| called.set(false));
}

/// Emit the job's one `issue` record after its actual first effect,
/// stamped at the permit mark (`issue_stamp_us`, 0 until issued). No
/// permit, already emitted, or unissued: nothing. Callers invoke this
/// only after the native call returned, never between gate and call.
#[cfg(any(target_os = "macos", test))]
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

#[cfg(target_os = "macos")]
pub(crate) fn bundle_id_for_pid(pid: i32) -> Result<Option<String>, String> {
    match request(|channel, scope, _permit, latch, cancel, deadline| {
        channel.request_bundle_id(scope, pid, latch, cancel, deadline)
    }) {
        Some(result) => result.map_err(|error| format!("bundle identity unavailable: {error:?}")),
        None => Ok(ffi::bundle_id_for_pid(pid)),
    }
}

#[cfg(any(target_os = "macos", test))]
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

#[cfg(target_os = "macos")]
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
    fn view_called_marker_is_scoped_to_the_job() {
        let latch = Arc::new(SpaceSelectLatch::detached());
        let inside = during_job(
            None,
            Arc::clone(&latch),
            Arc::new(AtomicBool::new(false)),
            None,
            || {
                assert!(!job_view_called(), "fresh job starts uncalled");
                job_mark_view_called();
                job_view_called()
            },
        );
        assert!(inside, "actual selector actuation marks the job");
        assert!(!job_view_called(), "job exit clears the record");
        // A bare-thread reset/read pair (the managed-send owner shape)
        // scopes the same record without a job context.
        job_mark_view_called();
        assert!(job_view_called());
        job_reset_view_called();
        assert!(!job_view_called());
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
                    let outcome = cleanup(launch_toggle);
                    assert!(
                        !job_view_called(),
                        "a Mission Control toggle spends the permit but never calls the selector"
                    );
                    outcome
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
