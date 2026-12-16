//! Parent-console attachment for CLI invocations of the GUI-subsystem
//! binary: a `windows_subsystem = "windows"` process launched from a
//! terminal owns no console, so its standard handles are invalid unless
//! the caller redirected them. CLI commands attach to the parent console
//! (and repair any still-invalid standard handle via `CONOUT$`) so their
//! output stays visible; redirected handles are valid already and are
//! never touched, so pipes/files keep receiving the output. The bare
//! daemon launch never calls this.

use windows_sys::Win32::Foundation::{GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
    SetStdHandle,
};

fn std_handle_valid(which: u32) -> bool {
    let handle = unsafe { GetStdHandle(which) };
    !handle.is_null() && handle != INVALID_HANDLE_VALUE
}

fn repair_std_handle(which: u32, access: u32) {
    if std_handle_valid(which) {
        return;
    }
    let name: Vec<u16> = "CONOUT$".encode_utf16().chain([0]).collect();
    let handle: HANDLE = unsafe {
        CreateFileW(
            name.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return;
    }
    unsafe {
        SetStdHandle(which, handle);
    }
}

/// Attach to the parent process console for a CLI invocation, repairing
/// only the standard handles that are still invalid afterwards. A failed
/// attach (no parent console: Explorer, the autostart Run key, the
/// product owner spawning `watch-owner`/`settings`) leaves output
/// nowhere, exactly like every other GUI-subsystem launch; callers must
/// not treat that as an error. Runs before the first print, while the
/// process is still single-threaded.
pub fn attach_parent_console_for_cli() {
    if std_handle_valid(STD_OUTPUT_HANDLE) && std_handle_valid(STD_ERROR_HANDLE) {
        // Redirected output (or an inherited console): respect it as-is.
        return;
    }
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
    repair_std_handle(STD_OUTPUT_HANDLE, GENERIC_WRITE);
    repair_std_handle(STD_ERROR_HANDLE, GENERIC_WRITE);
}
