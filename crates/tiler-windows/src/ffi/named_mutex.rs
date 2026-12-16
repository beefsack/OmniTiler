//! Per-user/per-session named-mutex reservation (the Settings singleton
//! pattern, generalized): `CreateMutexW` on a `Local\…-{sid}` name either
//! creates the mutex (acquired) or reports `ERROR_ALREADY_EXISTS` (a live
//! holder in this session owns it). Acquisition is atomic in the kernel
//! object namespace — no polling, readiness inspection, or text matching
//! — and the OS releases the mutex when the holder's handle closes or
//! its process dies, so a crashed holder never wedges later starters.
//! The reservation confers no authority to open, stop, or restore an
//! owner. Policy (which name, what contention means) stays with callers.

use std::marker::PhantomData;
use std::rc::Rc;

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows_sys::Win32::System::Threading::CreateMutexW;

/// One held named mutex. Thread-confined like every other owned handle
/// in this boundary: created, held, and dropped on one thread.
pub struct Guard {
    handle: HANDLE,
    _confined: PhantomData<Rc<()>>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

/// Try to acquire the named mutex without waiting. `Ok(None)` means a
/// live holder already owns it (the returned handle is closed again);
/// `Err` means the mutex could not be created at all.
pub fn try_acquire(name: &str) -> Result<Option<Guard>, String> {
    let name_w: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name_w.as_ptr()) };
    if handle.is_null() {
        return Err("error: named mutex lock failed".to_owned());
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            CloseHandle(handle);
        }
        return Ok(None);
    }
    Ok(Some(Guard {
        handle,
        _confined: PhantomData,
    }))
}
