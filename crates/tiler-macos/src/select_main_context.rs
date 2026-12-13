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
        Some(send(channel, scope, latch, cancel, deadline))
    })
}

pub(crate) fn frontmost_app() -> Option<(i32, String)> {
    match request(SelectMainRequestChannel::request_frontmost) {
        Some(result) => result.ok().flatten(),
        None => ffi::frontmost_app(),
    }
}

pub(crate) fn running_apps() -> Result<Vec<(i32, String)>, String> {
    match request(SelectMainRequestChannel::request_running_apps) {
        Some(result) => {
            result.map_err(|error| format!("running applications unavailable: {error:?}"))
        }
        None => Ok(ffi::running_apps()),
    }
}

pub(crate) fn bundle_id_for_pid(pid: i32) -> Result<Option<String>, String> {
    match request(|channel, scope, latch, cancel, deadline| {
        channel.request_bundle_id(scope, pid, latch, cancel, deadline)
    }) {
        Some(result) => result.map_err(|error| format!("bundle identity unavailable: {error:?}")),
        None => Ok(ffi::bundle_id_for_pid(pid)),
    }
}

pub(crate) fn launch_toggle() -> Result<bool, McError> {
    match request(SelectMainRequestChannel::request_toggle) {
        Some(Err(RequestError::ClaimedUnproved)) => Err(McError::Dispatch(
            "Mission Control toggle started on main but unproved; no retry".to_owned(),
        )),
        Some(result) => result.map_err(|error| {
            McError::Blocked(format!(
                "Mission Control toggle not sent on main: {error:?}"
            ))
        }),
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
