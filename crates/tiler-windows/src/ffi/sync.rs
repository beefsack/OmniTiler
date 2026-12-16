//! Owned event creation, signalling, and probing.
//!
//! Events are owned `OwnedHandle`s; no raw handle escapes except as a
//! borrowed value held by its owner.

use std::os::windows::io::{AsHandle as _, AsRawHandle as _, FromRawHandle as _, OwnedHandle};

use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

/// Create a non-signaled auto-reset event; `None` when creation fails.
pub fn create_auto_reset_event() -> Option<OwnedHandle> {
    create_event(false)
}

pub(crate) fn create_manual_reset_event() -> Option<OwnedHandle> {
    create_event(true)
}

fn create_event(manual_reset: bool) -> Option<OwnedHandle> {
    let raw = unsafe {
        CreateEventW(
            std::ptr::null(),
            i32::from(manual_reset),
            0,
            std::ptr::null(),
        )
    };
    if raw.is_null() {
        return None;
    }
    Some(unsafe { OwnedHandle::from_raw_handle(raw) })
}

/// Signal one owned event.
pub fn signal_event(handle: &OwnedHandle) -> bool {
    unsafe { SetEvent(handle.as_handle().as_raw_handle()) != 0 }
}

/// Indefinite wait for one owned event. Used by the console
/// termination handlers, which park here (holding no lock) until the
/// owner signals cleanup completion; the OS shutdown timeout is the
/// only external deadline that can end the wait. Returns true when
/// event was signaled.
pub fn wait_event(handle: &OwnedHandle) -> bool {
    unsafe {
        WaitForSingleObject(
            handle.as_handle().as_raw_handle(),
            windows_sys::Win32::System::Threading::INFINITE,
        ) == windows_sys::Win32::Foundation::WAIT_OBJECT_0
    }
}

/// Zero-timeout signaled probe (auto-reset: observing consumes it).
pub fn event_signaled(handle: &OwnedHandle) -> bool {
    wait_event_timeout(handle, 0)
}

/// Wait for one event up to the given interval (auto-reset: observing consumes it).
pub(super) fn wait_event_timeout(handle: &OwnedHandle, timeout_ms: u32) -> bool {
    unsafe {
        WaitForSingleObject(handle.as_handle().as_raw_handle(), timeout_ms)
            == windows_sys::Win32::Foundation::WAIT_OBJECT_0
    }
}
