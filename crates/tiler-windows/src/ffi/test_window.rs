//! Test-only window fixtures, compiled only under `cfg(test)` (the module
//! gate lives in `ffi/mod.rs`); production exposes no test constructor.
//!
//! Two deliberately separate fixtures:
//!
//! - [`TestWindow`]: the shared minimal message-only dummy owned by many
//!   library tests (real-HWND property/lifetime reads needing no
//!   visibility, activation, or geometry).
//! - [`OwnedWindow`]: a targeted hidden top-level constructor for the few
//!   tests that need genuine top-level, DPI, or topmost-band behavior
//!   (adoption capture, per-output DPI probes, topmost classification).
//!   Created invisible unless visibility is explicitly asked for, and
//!   never pumped here: tests assert through native readbacks.
//!
//! Class registration and window handles are owned here; safe test code
//! receives opaque values plus numeric ids. The overlapped class is fixed,
//! never caller-supplied.

use std::rc::Rc;

use windows_sys::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, HWND_MESSAGE, RegisterClassW, WNDCLASSW,
    WS_EX_TOPMOST, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

/// Fixed class for the owned overlapped test window (never caller-supplied).
const TEST_WINDOW_CLASS: &str = "OmniTilerOwnedTest";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Both fixtures need only the default procedure: `DefWindowProcW` already
/// destroys on `WM_CLOSE`, and destruction here is by `Drop`. No timer, no
/// message pump, no quit posting.
unsafe extern "system" fn fixture_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Owned message-only window; drop destroys it. Confined to the creating
/// thread: neither [`Send`] nor [`Sync`].
///
/// ```compile_fail
/// fn assert_send<T: Send>() {}
/// assert_send::<tiler_windows::ffi::TestWindow>();
/// ```
///
/// ```compile_fail
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<tiler_windows::ffi::TestWindow>();
/// ```
pub struct TestWindow {
    hwnd: u64,
    _confined: std::marker::PhantomData<Rc<()>>,
}

impl TestWindow {
    /// Register `class_name` (tolerating a previous registration) and
    /// create one invisible message-only window; `None` when creation
    /// fails. No other window is touched.
    pub fn create_message_only(class_name: &str, title: &str) -> Option<Self> {
        let class_w = wide(class_name);
        let title_w = wide(title);
        let hinst = unsafe { GetModuleHandleW(std::ptr::null()) };
        let mut cls: WNDCLASSW = unsafe { std::mem::zeroed() };
        cls.lpfnWndProc = Some(fixture_wndproc);
        cls.hInstance = hinst;
        cls.lpszClassName = class_w.as_ptr();
        let atom = unsafe { RegisterClassW(&cls) };
        if atom == 0 && unsafe { GetLastError() } != ERROR_CLASS_ALREADY_EXISTS {
            return None;
        }
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_w.as_ptr(),
                title_w.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                hinst,
                std::ptr::null_mut(),
            )
        };
        if hwnd.is_null() {
            return None;
        }
        Some(Self {
            hwnd: hwnd as usize as u64,
            _confined: std::marker::PhantomData,
        })
    }

    pub fn hwnd(&self) -> u64 {
        self.hwnd
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.hwnd as usize as HWND);
        }
    }
}

/// Owned overlapped test window (test support only); drop destroys it.
/// Created invisible unless `visible` is asked for; paint, activation, and
/// focus behavior are the caller's (it shows with an explicit
/// non-activating command and verifies with a readback). Never pumped.
/// Confined to the creating thread like all owned windows here: neither
/// [`Send`] nor [`Sync`].
///
/// ```compile_fail
/// fn assert_send<T: Send>() {}
/// assert_send::<tiler_windows::ffi::test_window::OwnedWindow>();
/// ```
///
/// ```compile_fail
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<tiler_windows::ffi::test_window::OwnedWindow>();
/// ```
pub struct OwnedWindow {
    hwnd: u64,
    _confined: std::marker::PhantomData<Rc<()>>,
}

impl OwnedWindow {
    /// Register the owned test class (tolerating a previous registration)
    /// and create one overlapped window at the given bounds, visible only
    /// when asked; `None` when registration or creation fails. The class
    /// is fixed (never caller-supplied) so creation can never pair an
    /// unrelated existing window procedure with this carrier. No other
    /// window is touched.
    pub fn create(title: &str, x: i32, y: i32, w: i32, h: i32, visible: bool) -> Option<Self> {
        Self::create_inner(title, x, y, w, h, visible, false)
    }

    /// Invisible overlapped window with the `TOPMOST` band set (test
    /// support for band-gate classification); otherwise identical to
    /// [`create`](Self::create). The fixed class keeps the same window
    /// procedure.
    pub fn create_topmost(title: &str, x: i32, y: i32, w: i32, h: i32) -> Option<Self> {
        Self::create_inner(title, x, y, w, h, false, true)
    }

    fn create_inner(
        title: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        visible: bool,
        topmost: bool,
    ) -> Option<Self> {
        let class_w = wide(TEST_WINDOW_CLASS);
        let title_w = wide(title);
        let hinst = unsafe { GetModuleHandleW(std::ptr::null()) };
        let mut cls: WNDCLASSW = unsafe { std::mem::zeroed() };
        cls.lpfnWndProc = Some(fixture_wndproc);
        cls.hInstance = hinst;
        cls.lpszClassName = class_w.as_ptr();
        let atom = unsafe { RegisterClassW(&cls) };
        if atom == 0 && unsafe { GetLastError() } != ERROR_CLASS_ALREADY_EXISTS {
            return None;
        }
        let style = if visible {
            WS_OVERLAPPEDWINDOW | WS_VISIBLE
        } else {
            WS_OVERLAPPEDWINDOW
        };
        let exstyle = if topmost { WS_EX_TOPMOST } else { 0 };
        let hwnd = unsafe {
            CreateWindowExW(
                exstyle,
                class_w.as_ptr(),
                title_w.as_ptr(),
                style,
                x,
                y,
                w,
                h,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null_mut(),
            )
        };
        if hwnd.is_null() {
            return None;
        }
        Some(Self {
            hwnd: hwnd as usize as u64,
            _confined: std::marker::PhantomData,
        })
    }

    pub fn hwnd(&self) -> u64 {
        self.hwnd
    }
}

impl Drop for OwnedWindow {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.hwnd as usize as HWND);
        }
    }
}
