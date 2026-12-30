#![allow(unsafe_code)]
//! Windows-only native boundary for `tiler-live-fixture`.
//!
//! Sole `unsafe` owner in this crate: the approved Windows FFI root shared
//! with the `win-probe` and `win-dxgi-probe` examples. Every Win32 call,
//! raw-pointer use, and handle/SID/descriptor lifetime lives here; the
//! transport layer (`transport.rs`), the examples, and everything else use
//! this module through safe APIs that return `io::Result` and owned values,
//! never raw pointers or validity obligations. Buffers are allocated here
//! and freed here; fallible reads fail closed with the OS error, never
//! guessed values.
//!
//! Why this module exists instead of a safe dependency: the preferred
//! maintained pipe crate (`interprocess`) exposes a safe owner-restriction
//! API but pulls `0BSD`-only transitive crates (`doctest-file`, `recvmsg`)
//! that the workspace license gate rejects, and the policy stays unchanged.
//! Tokio (MIT, maintained) supplies the safe async pipe API but deliberately
//! leaves the security descriptor to the caller
//! (`create_with_security_attributes_raw`), so this module builds exactly
//! that one descriptor plus the small Win32 helpers shared with the live
//! paths (current-user SID, pipe wait, plain foreground request).
//!
//! Fixture-only live probes add reviewed wrappers in two child modules
//! (`ffi_ext` for `win-probe`, `dxgi` for `win-dxgi-probe`). They are safe
//! signatures over plain data and raw HRESULTs, live under this file's
//! reviewed `allow(unsafe_code)` (child modules inherit it), and are never
//! linked into product code.
//!
//! Owner semantics: the DACL names the literal current-user SID plus
//! `SYSTEM`, never the `OW` (Owner Rights, `S-1-3-4`) pseudo-SID. `OW`
//! resolves to the object's owner at access-check time: for an elevated
//! server the owner may be Administrators rather than the invoking user,
//! and Owner Rights can be curtailed by policy. A literal user SID in a
//! protected DACL, with the descriptor owner field set to the same SID, is
//! the precise owner-only boundary. The per-run nonce still guards every
//! request on top.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::io;
use std::marker::PhantomData;
use std::os::windows::ffi::OsStrExt;
use std::ptr::null_mut;
use std::rc::Rc;

use tokio::net::windows::named_pipe::{NamedPipeServer, PipeMode, ServerOptions};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, IsWindowEnabled};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, IsWindow, SetForegroundWindow,
};

/// Encode an `OsStr` as NUL-terminated UTF-16 for Win32 `PCWSTR` parameters.
fn wide_nul(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain([0]).collect()
}

/// Current process user SID as a string (`S-1-5-21-...`).
///
/// Reads the process token (`OpenProcessToken` + `GetTokenInformation`
/// with `TokenUser`) and renders the SID. Every fallible step returns the
/// OS error; the token handle and SID string are released on all paths.
pub fn current_user_sid() -> io::Result<String> {
    // SAFETY: all pointers are valid for their call duration (stack slots,
    // caller-owned buffers sized by the length probe); handles and heap
    // strings are released below on every path, exactly once.
    unsafe {
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        // Length probe: expected to fail; `len` receives the size needed.
        let mut len: u32 = 0;
        GetTokenInformation(token, TokenUser, null_mut(), 0, &mut len);
        if len == 0 {
            CloseHandle(token);
            return Err(io::Error::other("GetTokenInformation gave no token size"));
        }
        // Aligned backing store: `TOKEN_USER` is pointer-sized fields only,
        // so `align_of::<TOKEN_USER>() <= align_of::<usize>()` (const-proven
        // below) and a `Vec<usize>` rounded up to `len` bytes satisfies the
        // alignment for the `cast::<TOKEN_USER>` read. A `Vec<u8>` would
        // only guarantee alignment 1: dereferencing the header through it
        // would be undefined behavior. No generic allocation helper is
        // introduced: this is the single site that reads a Win32 struct
        // out of a length-probed buffer.
        const _: () = assert!(std::mem::align_of::<TOKEN_USER>() <= std::mem::align_of::<usize>());
        let words = (len as usize).div_ceil(std::mem::size_of::<usize>());
        let mut buf = vec![0usize; words];
        let cap = (words * std::mem::size_of::<usize>()) as u32;
        if GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            cap,
            &mut len,
        ) == 0
        {
            let err = io::Error::last_os_error();
            CloseHandle(token);
            return Err(err);
        }
        let sid = (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let mut text: *mut u16 = null_mut();
        if ConvertSidToStringSidW(sid, &mut text) == 0 {
            let err = io::Error::last_os_error();
            CloseHandle(token);
            return Err(err);
        }
        let mut out = Vec::new();
        let mut i: usize = 0;
        loop {
            let w = *text.add(i);
            if w == 0 {
                break;
            }
            out.push(w);
            i += 1;
        }
        LocalFree(text as *mut core::ffi::c_void);
        CloseHandle(token);
        String::from_utf16(&out)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "user SID is not UTF-16"))
    }
}

/// Owned absolute-format security descriptor: owner-only DACL.
/// Thread-confined: created, used, and dropped on one thread
/// (`!Send`/`!Sync` via `PhantomData<Rc<()>>`; no `unsafe impl Send`/`Sync`,
/// per the Rust unsafe guardrail in `docs/decisions/windows.md`).
pub struct PipeSecurity {
    sd: PSECURITY_DESCRIPTOR,
    _confined: PhantomData<Rc<()>>,
}

impl Drop for PipeSecurity {
    fn drop(&mut self) {
        // SAFETY: `sd` came from the converter and is freed exactly once here.
        unsafe {
            LocalFree(self.sd);
        }
    }
}

impl PipeSecurity {
    /// Descriptor with owner field = current user and protected DACL
    /// granting generic-all to exactly the current-user SID and `SYSTEM`.
    /// Everyone else is denied by omission; nothing is inherited.
    pub fn owner_only() -> io::Result<Self> {
        let sid = current_user_sid()?;
        let sddl = format!("O:{sid}D:P(A;;GA;;;{sid})(A;;GA;;;SY)");
        let wide = wide_nul(OsStr::new(&sddl));
        // SAFETY: `wide` is NUL-terminated and lives for the call; `sd`/`len`
        // are valid out-slots. On success `sd` owns a heap blob transferred
        // to `Self` (freed in `Drop`); on failure nothing is owned.
        unsafe {
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            let mut len: u32 = 0;
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                &mut len,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            if sd.is_null() {
                return Err(io::Error::other(
                    "security descriptor converter returned null",
                ));
            }
            Ok(Self {
                sd,
                _confined: PhantomData,
            })
        }
    }

    /// `SECURITY_ATTRIBUTES` referencing the owned descriptor. The returned
    /// value borrows `self`; it must not outlive the creating call (callers
    /// pass it straight into the pipe create). Filling the struct copies a
    /// pointer but dereferences nothing, so this is safe.
    pub fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.sd,
            bInheritHandle: 0,
        }
    }
}

/// Create one pipe server instance with the owner-only descriptor.
///
/// `first` selects `FILE_FLAG_FIRST_PIPE_INSTANCE`: the very first create
/// fails when another server already holds the name (exclusive bind);
/// later instances for concurrent clients omit it. Requires a Tokio
/// runtime with I/O enabled on the calling thread (provided by the
/// transport's `block_on`); a missing runtime panics inside Tokio, which is
/// a programming error, not memory unsafety.
pub fn create_server(
    pipe_name: &OsStr,
    first: bool,
    sec: &PipeSecurity,
) -> io::Result<NamedPipeServer> {
    let mut opts = ServerOptions::new();
    opts.first_pipe_instance(first)
        .reject_remote_clients(true)
        .pipe_mode(PipeMode::Byte);
    let mut attrs = sec.attributes();
    // SAFETY: `attrs` points at a valid `SECURITY_ATTRIBUTES` whose
    // descriptor (`sec`) outlives this call; Tokio copies the descriptor
    // during creation. The raw-pointer handoff is the only unsafe act.
    unsafe {
        opts.create_with_security_attributes_raw(
            pipe_name,
            (&mut attrs as *mut SECURITY_ATTRIBUTES) as *mut core::ffi::c_void,
        )
    }
}

/// Block (kernel wait, no polling) until a pipe instance is available or
/// `timeout` passes. Used to bound client connects.
pub fn wait_for_pipe(pipe_name: &OsStr, timeout_ms: u32) -> io::Result<()> {
    let wide = wide_nul(pipe_name);
    // SAFETY: `wide` is NUL-terminated and lives for the call.
    unsafe {
        if WaitNamedPipeW(wide.as_ptr(), timeout_ms) == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Current foreground window handle as a raw integer (0 when there is
/// none): the already-foreground check and native readbacks. Shared with
/// the DXGI probe.
pub fn foreground() -> isize {
    // SAFETY: scalar handle read with no arguments.
    unsafe { GetForegroundWindow() as isize }
}

/// Plain foreground request shared by the live fixture and the DXGI probe:
/// a direct `SetForegroundWindow`, never synthetic input (winit's Windows
/// `focus_window` injects an Alt down/up pair via `SendInput`, which a
/// keystroke-filtered live session must never emit). Returns whether the
/// OS granted the request; a refusal is the caller's to report, never a
/// cue to retry with injected input. A null handle is never targeted.
pub fn set_foreground(raw: isize) -> bool {
    if raw == 0 {
        return false;
    }
    // SAFETY: non-null caller handle; a dead handle is a no-op failure
    // inside Win32, reported as `false`.
    unsafe { SetForegroundWindow(raw as *mut core::ffi::c_void) != 0 }
}

/// Live Win32 handle of a fixture window as a positive raw integer.
fn win32_hwnd(window: &winit::window::Window) -> Option<isize> {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => {
            let raw = handle.hwnd.get();
            (raw > 0).then_some(raw)
        }
        _ => None,
    }
}

/// Checked live-window predicate over a raw handle (0 is never live).
fn win32_is_window(raw: isize) -> bool {
    // SAFETY: `IsWindow` is total over handle values; stale handles
    // simply read as not-a-window.
    unsafe { raw > 0 && IsWindow(raw as *mut core::ffi::c_void) != 0 }
}

/// Set the owner of a to-be-created window: the winit 0.30.13 Windows
/// attributes hook (`WindowAttributesExtWindows::with_owner_window`,
/// whose `HWND` is `isize`). Owned windows sit above their owner in
/// z-order, hide when the owner minimizes, and are destroyed by the
/// system when the owner is destroyed (so the fixture's
/// descendants-before-parent close stays consistent, never load-bearing
/// for the child). Returns `None` when the owner has no live Win32
/// handle; the caller must refuse the dialog spawn rather than fall
/// back to an unowned window. Owner and parent-window attributes are
/// mutually exclusive in winit (an explicit parent window wins), so
/// callers must not set both.
pub fn with_owner_window(
    attrs: winit::window::WindowAttributes,
    owner: &winit::window::Window,
) -> Option<winit::window::WindowAttributes> {
    use winit::platform::windows::WindowAttributesExtWindows;
    let hwnd = win32_hwnd(owner)?;
    if !win32_is_window(hwnd) {
        return None;
    }
    Some(attrs.with_owner_window(hwnd))
}

/// Enable or disable input to a live HWND and verify by readback
/// (`EnableWindow` + `IsWindowEnabled`). `false` when the window is
/// dead or the readback disagrees; never assumed from the call alone.
/// Private: external callers go through [`acquire_modal_lease`], so
/// enable/disable stays paired with the lease count.
fn set_enabled_hwnd(hwnd: isize, enabled: bool) -> bool {
    if !win32_is_window(hwnd) {
        return false;
    }
    // SAFETY: `hwnd` passed the live-window check in this call on the
    // fixture UI thread; the window cannot be destroyed concurrently.
    unsafe {
        EnableWindow(hwnd as *mut core::ffi::c_void, enabled.into());
        (IsWindowEnabled(hwnd as *mut core::ffi::c_void) != 0) == enabled
    }
}

thread_local! {
    /// Per-owner modal lease counts (positive HWND -> live leases).
    /// Thread-local because winit window creation, lease acquisition,
    /// and close all run on the fixture UI thread. An entry is removed
    /// when its count reaches zero, so a destroyed owner's HWND cannot
    /// alias a later window's count through a stale entry: entries
    /// exist only while a lease lives, and every lease holds an
    /// `Arc<Window>` of its owner (see [`ModalLease`]), so the HWND
    /// cannot be recycled while its count entry exists.
    static MODAL_LEASES: RefCell<HashMap<isize, u32>> = RefCell::new(HashMap::new());
}

fn modal_lease_count(hwnd: isize, delta: i32) -> u32 {
    MODAL_LEASES.with(|leases| {
        let mut leases = leases.borrow_mut();
        let count = leases.entry(hwnd).or_insert(0);
        if delta > 0 {
            *count += 1;
        } else {
            *count = count.saturating_sub(1);
        }
        let live = *count;
        if live == 0 {
            leases.remove(&hwnd);
        }
        live
    })
}

fn release_modal_count(hwnd: isize) -> bool {
    if modal_lease_count(hwnd, -1) == 0 {
        set_enabled_hwnd(hwnd, true)
    } else {
        // Another modal sibling still holds this owner disabled.
        true
    }
}

/// One modal lease on an owner window: acquiring disables the owner,
/// releasing (explicitly or on drop) re-enables it. Multiple leases on
/// the same owner compose by count, so sibling modal dialogs sharing
/// one parent need no preflight rejection and no silent fallback:
/// closing any but the last lease leaves the owner disabled. Thread-
/// confined like [`PipeSecurity`] (`!Send`/`!Sync` via `PhantomData`).
/// Store the lease in the dialog entry declared before its window
/// field, or call [`ModalLease::release`] before destroying the
/// dialog, so the owner is re-enabled before the dialog is destroyed
/// (Win32 otherwise hands activation to an unrelated window).
///
/// The lease owns an `Arc` clone of the owner window, not just its
/// HWND. Downside: the owner native window stays alive until the last
/// lease releases, even if the app drops its own reference first -
/// on an abnormal teardown that is a brief zombie owner inside the
/// same drop sequence, which is strictly safer than the alternative
/// (a stale HWND recycled by a new window aliasing the count). The
/// cached HWND is only dereferenced by Win32 calls while that `Arc`
/// is held, so it cannot go stale.
pub struct ModalLease {
    owner: Option<std::sync::Arc<winit::window::Window>>,
    hwnd: isize,
    _confined: PhantomData<Rc<()>>,
}

impl ModalLease {
    /// Release now and report whether the owner read back enabled (or
    /// stays correctly disabled under a remaining sibling lease). The
    /// held `Arc` is dropped only after the Win32 calls, at the end
    /// of this function.
    pub fn release(mut self) -> bool {
        let owner = self.owner.take();
        let released = owner.is_some() && release_modal_count(self.hwnd);
        self.hwnd = 0;
        released
    }
}

impl Drop for ModalLease {
    fn drop(&mut self) {
        if self.owner.is_some() {
            let _ = release_modal_count(self.hwnd);
            self.owner = None;
            self.hwnd = 0;
        }
    }
}

/// Acquire a modal lease on `owner`, disabling its input when the
/// first lease lands. The lease clones the owner's `Arc`, keeping the
/// native window (and thus the HWND) alive until release. `None` (no
/// lease taken, count rolled back) when the owner is dead or does not
/// read back disabled afterwards.
pub fn acquire_modal_lease(owner: &std::sync::Arc<winit::window::Window>) -> Option<ModalLease> {
    let hwnd = win32_hwnd(owner)?;
    if !win32_is_window(hwnd) {
        return None;
    }
    // SAFETY (readback only): `IsWindowEnabled` is a scalar query.
    let first = modal_lease_count(hwnd, 1) == 1;
    let disabled = if first {
        set_enabled_hwnd(hwnd, false)
    } else {
        unsafe { IsWindowEnabled(hwnd as *mut core::ffi::c_void) == 0 }
    };
    if !disabled {
        let _ = release_modal_count(hwnd);
        return None;
    }
    Some(ModalLease {
        owner: Some(std::sync::Arc::clone(owner)),
        hwnd,
        _confined: PhantomData,
    })
}

/// Fixture-only Win32 gap helpers for `win-probe` (checked exstyle read,
/// title text, client rect, virtual desktop, synthetic mouse, DWM cloak).
pub mod ffi_ext {
    use windows_sys::Win32::Foundation::{GetLastError, SetLastError};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongW, GetWindowTextLengthW, GetWindowTextW,
    };

    /// Checked exstyle read mirroring `window_style_checked`: `None`
    /// only when the word reads zero with a live error.
    pub fn window_exstyle_checked(hwnd: u64) -> Option<u32> {
        // SAFETY: `hwnd` is an opaque handle supplied by the caller; a
        // stale/invalid value makes the API fail with a live error, which
        // is reported as `None` rather than guessed. No pointers escape.
        unsafe {
            SetLastError(0);
            let value = GetWindowLongW(hwnd as isize as _, GWL_EXSTYLE);
            let err = GetLastError();
            if value == 0 && err != 0 {
                None
            } else {
                Some(value as u32)
            }
        }
    }

    /// Best-effort window title text; `None` when unreadable.
    /// Never used as a write vector: join evidence only.
    pub fn window_text(hwnd: u64) -> Option<String> {
        // SAFETY: the length probe only reads window metadata for a caller
        // handle; a dead handle yields 0/error and is handled below.
        let len = unsafe { GetWindowTextLengthW(hwnd as isize as _) };
        if len < 0 {
            return None;
        }
        // Length excludes the NUL; empty titles read as Some("").
        let mut buf = vec![0u16; (len as usize) + 1];
        // SAFETY: `buf` has room for the reported length plus the NUL, and
        // the call writes at most `buf.len()` UTF-16 code units.
        let copied =
            unsafe { GetWindowTextW(hwnd as isize as _, buf.as_mut_ptr(), buf.len() as i32) };
        if copied == 0 {
            // SAFETY: thread-local last-error read; no pointer arguments.
            let err = unsafe { GetLastError() };
            if err != 0 {
                return None;
            }
            return Some(String::new());
        }
        Some(String::from_utf16_lossy(&buf[..copied as usize]))
    }

    /// Screen-space client rect via GetClientRect + ClientToScreen
    /// mapping of both corners. `None` when the window is gone or the
    /// mapping fails. Read-only geometry evidence.
    pub fn client_rect_screen(hwnd: u64) -> Option<(i32, i32, i32, i32)> {
        use windows_sys::Win32::Foundation::POINT;
        use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
        use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;
        // SAFETY: `rc`/`top_left`/`bottom_right` are valid stack out-slots
        // for their calls; the handle is caller-supplied and failure is
        // mapped to `None`.
        unsafe {
            let mut rc: windows_sys::Win32::Foundation::RECT = std::mem::zeroed();
            if GetClientRect(hwnd as isize as _, &mut rc) == 0 {
                return None;
            }
            let mut top_left = POINT {
                x: rc.left,
                y: rc.top,
            };
            let mut bottom_right = POINT {
                x: rc.right,
                y: rc.bottom,
            };
            if ClientToScreen(hwnd as isize as _, &mut top_left) == 0 {
                return None;
            }
            if ClientToScreen(hwnd as isize as _, &mut bottom_right) == 0 {
                return None;
            }
            Some((top_left.x, top_left.y, bottom_right.x, bottom_right.y))
        }
    }

    /// Virtual-desktop rect `(x, y, w, h)` via `GetSystemMetrics`.
    /// Read-only; used to normalize absolute `SendInput` coordinates.
    pub fn virtual_desktop_px() -> Option<(i32, i32, i32, i32)> {
        use windows_sys::Win32::UI::WindowsAndMessaging::GetSystemMetrics;
        const SM_XVIRTUALSCREEN: i32 = 76;
        const SM_YVIRTUALSCREEN: i32 = 77;
        const SM_CXVIRTUALSCREEN: i32 = 78;
        const SM_CYVIRTUALSCREEN: i32 = 79;
        // SAFETY: plain metric reads with scalar arguments and results.
        unsafe {
            let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            if w <= 0 || h <= 0 {
                return None;
            }
            Some((x, y, w, h))
        }
    }

    /// One `SendInput` mouse record. Returns the accepted-event count
    /// (0 when the API refused it). Sole synthetic-input write vector in
    /// this fixture; every caller re-verifies guards immediately before
    /// each batch and releases the button in a RAII guard.
    pub fn send_mouse_input(dx: i32, dy: i32, mouse_data: u32, flags: u32) -> u32 {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_MOUSE, MOUSEINPUT, SendInput,
        };
        // SAFETY: one zeroed `INPUT` is initialized for the mouse union
        // before the call, and `SendInput` reads exactly one record of the
        // declared size. The record is caller-owned stack memory.
        unsafe {
            let mut input: INPUT = std::mem::zeroed();
            input.r#type = INPUT_MOUSE;
            input.Anonymous.mi = MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            };
            let size = std::mem::size_of::<INPUT>() as i32;
            SendInput(1, &input, size)
        }
    }

    /// Show-command constants for the hide/reveal leg (own fixture only).
    pub const SW_HIDE: i32 = 0;
    pub const SW_SHOWNA: i32 = 8;

    /// Public `DwmSetWindowAttribute(DWMWA_CLOAK)` write probe. Returns
    /// the raw HRESULT (0 == S_OK). The caller records the HRESULT plus
    /// the native `cloaked()` readback before/after and restores 0.
    pub fn dwm_set_cloak(hwnd: u64, cloak: bool) -> i32 {
        use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
        const DWMWA_CLOAK: u32 = 14;
        let value: i32 = if cloak { 1 } else { 0 };
        // SAFETY: `value` is a valid `i32` for the duration of the call and
        // the size matches the attribute's expected payload.
        unsafe {
            DwmSetWindowAttribute(
                hwnd as isize as _,
                DWMWA_CLOAK,
                (&value as *const i32).cast(),
                std::mem::size_of::<i32>() as u32,
            )
        }
    }
}

/// Per-HWND `WM_GETMINMAXINFO` receipt witness for fixture windows.
///
/// Subclasses one fixture-owned HWND and counts every delivery of the
/// message. Windows itself sends this message for its own
/// resize/maximize handling, so the raw `total` proves nothing about
/// who asked. Any `ISMEX_SEND` bit from `InSendMessageEx` (including
/// mixed/nested flags) marks a cross-thread candidate - the only shape
/// a foreign query (for example the daemon's bounded
/// `SendMessageTimeoutW` hint query) can take - so it bumps
/// `external_send` and stamps `last_external_send_mono_ms`
/// (`GetTickCount64` at receive, before chaining) and the live
/// `GWL_STYLE` of that delivery, before chaining. The witness never
/// reclassifies deliveries beyond that bit: possible false positives
/// are left to the README's positive/quiet controls, where ambiguity
/// rejects the claim instead of the witness guessing, and a missed
/// genuine send is worse than a spurious candidate. It never claims a
/// sender thread or process id. Counters live in thread-local storage
/// because winit subclassing, delivery and snapshot sampling all run
/// on the fixture UI thread; the borrow is never held across the
/// chained `DefSubclassProc` call. `WM_NCDESTROY` owns teardown: it
/// removes the subclass and the entry, so no caller-held raw handle
/// can ever touch a reused HWND. Recording uses `get_mut`, so a
/// delivery after removal never resurrects an absent entry.
pub mod minmax_witness {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::SystemInformation::GetTickCount64;
    use windows_sys::Win32::UI::Shell::{
        DefSubclassProc, RemoveWindowSubclass, SUBCLASSPROC, SetWindowSubclass,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, GetWindowLongW, ISMEX_SEND, InSendMessageEx, WM_GETMINMAXINFO, WM_NCDESTROY,
    };

    /// Delivery counters for one HWND. A `Some` value is itself the
    /// install witness (installed and not yet torn down); there is no
    /// separate installed flag. `0` tick means no external candidate
    /// delivery yet. One last tick only, deliberately no ring: a
    /// sequence of external deliveries overwrites it and stays
    /// inconclusive beyond the most recent one.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct Counts {
        pub total: u64,
        pub external_send: u64,
        pub last_external_send_mono_ms: u64,
        /// Actual `GWL_STYLE` of the most recent candidate delivery,
        /// read at receipt before chaining. Meaningful only when
        /// `external_send > 0`; overwrites with each candidate, like
        /// the tick above.
        pub last_external_style: i32,
    }

    thread_local! {
        static REGISTRY: RefCell<HashMap<isize, Counts>> = RefCell::new(HashMap::new());
    }

    const SUBCLASS_ID: usize = 0x5449_4C45;

    fn proc_ptr() -> SUBCLASSPROC {
        Some(subclass_proc)
    }

    fn hwnd_of(window: &winit::window::Window) -> Option<isize> {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match window.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(handle) => {
                let raw = handle.hwnd.get();
                (raw > 0).then_some(raw)
            }
            _ => None,
        }
    }

    /// Install on a fixture-owned window; `true` only on success.
    /// Removal is owned by `WM_NCDESTROY` in the proc, so no raw handle
    /// escapes to callers. Failure stays honestly absent (`None`).
    pub fn install(window: &winit::window::Window) -> bool {
        let Some(raw) = hwnd_of(window) else {
            return false;
        };
        // SAFETY: live fixture window on this UI thread; plain fn proc,
        // no refdata (thread-local registry owns the counters).
        let ok = unsafe { SetWindowSubclass(raw as HWND, proc_ptr(), SUBCLASS_ID, 0) };
        if ok == 0 {
            return false;
        }
        REGISTRY.with(|r| {
            r.borrow_mut().insert(raw, Counts::default());
        });
        true
    }

    /// Sample one owned window's counters, `None` when not installed.
    pub fn counts(window: &winit::window::Window) -> Option<Counts> {
        let raw = hwnd_of(window)?;
        REGISTRY.with(|r| r.borrow().get(&raw).copied())
    }

    /// One delivery: total always; candidate on any `ISMEX_SEND` bit
    /// (mixed flags included, per the conservative-candidate rule).
    /// `mono_ms` is the receive tick and `style` the live `GWL_STYLE`
    /// at receipt, both supplied by the live proc/tests. The style
    /// stamp overwrites only on a candidate, with the tick.
    /// `get_mut`, never `or_default`: an absent entry (never installed
    /// or already destroyed) stays absent instead of resurrecting.
    fn record(raw_hwnd: isize, ismex_flags: u32, mono_ms: u64, style: i32) {
        REGISTRY.with(|r| {
            let mut guard = r.borrow_mut();
            let Some(entry) = guard.get_mut(&raw_hwnd) else {
                return;
            };
            entry.total = entry.total.saturating_add(1);
            if ismex_flags & ISMEX_SEND != 0 {
                entry.external_send = entry.external_send.saturating_add(1);
                entry.last_external_send_mono_ms = mono_ms;
                entry.last_external_style = style;
            }
        });
    }

    fn tick_ms() -> u64 {
        // SAFETY: scalar read, no arguments.
        unsafe { GetTickCount64() }
    }

    unsafe extern "system" fn subclass_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _refdata: usize,
    ) -> LRESULT {
        let raw = hwnd as isize;
        if msg == WM_GETMINMAXINFO {
            // SAFETY: null is the documented read of this thread's
            // current-message state; no pointers dereferenced.
            let flags = unsafe { InSendMessageEx(std::ptr::null()) };
            let (mono_ms, style) = if flags & ISMEX_SEND != 0 {
                // SAFETY: `hwnd` is the live message target and
                // `GWL_STYLE` reads its current style before chaining.
                (tick_ms(), unsafe { GetWindowLongW(hwnd, GWL_STYLE) })
            } else {
                (0, 0)
            };
            record(raw, flags, mono_ms, style);
        } else if msg == WM_NCDESTROY {
            // SAFETY: pairs with this proc's own install on this HWND;
            // runs before chaining so no later delivery can record
            // into the dying entry.
            unsafe {
                let _ = RemoveWindowSubclass(hwnd, proc_ptr(), SUBCLASS_ID);
            }
            REGISTRY.with(|r| {
                r.borrow_mut().remove(&raw);
            });
        }
        // SAFETY: framework values chained unchanged; no registry
        // borrow is live here (`record` returned before this call).
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn raw(tag: isize) -> isize {
            0x6000_0000 + tag
        }

        #[test]
        fn record_counts_total_candidates_and_last_tick_only() {
            const ISMEX_CALLBACK: u32 = 4;
            // Seed the entry directly (install needs a live window);
            // recording on an absent handle must never create one.
            REGISTRY.with(|r| {
                r.borrow_mut().insert(raw(1), Counts::default());
            });
            const BORDERLESS_STYLE: i32 = 0x0008_0000;
            const CAPTIONED_STYLE: i32 = 0x00C0_0000;
            record(raw(9), ISMEX_SEND, 999, BORDERLESS_STYLE);
            assert_eq!(REGISTRY.with(|r| r.borrow().get(&raw(9)).copied()), None);
            // Any ISMEX_SEND bit counts as a candidate, mixed flags
            // included; callback-only and no-send count in total only
            // and never overwrite the candidate's style stamp.
            record(raw(1), ISMEX_SEND, 111, BORDERLESS_STYLE);
            record(raw(1), ISMEX_SEND, 222, BORDERLESS_STYLE);
            record(raw(1), ISMEX_CALLBACK, 333, CAPTIONED_STYLE);
            record(raw(1), ISMEX_SEND | ISMEX_CALLBACK, 444, CAPTIONED_STYLE);
            record(raw(1), 0, 555, BORDERLESS_STYLE);
            let got = REGISTRY.with(|r| r.borrow().get(&raw(1)).copied().unwrap());
            assert_eq!(got.total, 5);
            assert_eq!(got.external_send, 3);
            assert_eq!(got.last_external_send_mono_ms, 444);
            assert_eq!(got.last_external_style, CAPTIONED_STYLE);
            // Per-HWND isolation: an untouched handle stays absent.
            assert_eq!(REGISTRY.with(|r| r.borrow().get(&raw(2)).copied()), None);
        }
    }
}

/// Fixture-only DXGI fullscreen-request helpers for `win-dxgi-probe`
/// (own device/swapchain; never attached to a fixture HWND).
pub mod dxgi {
    use windows::Win32::Foundation::{FALSE, HMODULE, HWND, RECT, TRUE};
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11_CREATE_DEVICE_FLAG, D3D11_SDK_VERSION, D3D11CreateDeviceAndSwapChain, ID3D11Device,
        ID3D11DeviceContext,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_R8G8B8A8_UNORM, DXGI_MODE_DESC, DXGI_MODE_SCALING_UNSPECIFIED,
        DXGI_MODE_SCANLINE_ORDER_UNSPECIFIED, DXGI_RATIONAL, DXGI_SAMPLE_DESC,
    };
    use windows::Win32::Graphics::Dxgi::{
        DXGI_PRESENT, DXGI_SWAP_CHAIN_DESC, DXGI_SWAP_EFFECT_DISCARD,
        DXGI_USAGE_RENDER_TARGET_OUTPUT, IDXGIAdapter, IDXGIOutput, IDXGISwapChain,
    };
    use windows::Win32::Graphics::Gdi::{
        DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetMonitorInfoW, HMONITOR,
        MONITOR_DEFAULTTONEAREST, MONITORINFO, MONITORINFOEXW, MonitorFromWindow,
    };
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsWindow};
    use windows::core::{BOOL, PCWSTR};

    pub struct SwapPair {
        pub chain: IDXGISwapChain,
        #[allow(dead_code)]
        pub device: Option<ID3D11Device>,
        #[allow(dead_code)]
        pub context: Option<ID3D11DeviceContext>,
    }

    /// Best-effort Drop guard so a panic after SetFullscreenState(TRUE)
    /// still leaves fullscreen FALSE. Disarm only after the FALSE
    /// readback succeeds; otherwise drop retries FALSE.
    pub struct FullscreenGuard {
        chain: Option<IDXGISwapChain>,
    }

    impl FullscreenGuard {
        pub fn armed(chain: IDXGISwapChain) -> Self {
            Self { chain: Some(chain) }
        }

        pub fn disarm(mut self) {
            self.chain = None;
        }
    }

    impl Drop for FullscreenGuard {
        fn drop(&mut self) {
            if let Some(chain) = self.chain.take() {
                // SAFETY: COM method on a live interface; the best-effort
                // result is intentionally ignored, and the explicit restore
                // records HRESULTs.
                unsafe {
                    let _ = chain.SetFullscreenState(false, None::<&IDXGIOutput>);
                }
            }
        }
    }

    fn hwnd(raw: isize) -> HWND {
        HWND(raw as *mut core::ffi::c_void)
    }

    fn rect4(rect: &RECT) -> [i32; 4] {
        [rect.left, rect.top, rect.right, rect.bottom]
    }

    fn wide_str(raw: &[u16]) -> String {
        let len = raw.iter().position(|c| *c == 0).unwrap_or(raw.len());
        String::from_utf16_lossy(&raw[..len])
    }

    pub fn window_rect(raw: isize) -> Option<[i32; 4]> {
        let mut rect = RECT::default();
        // `GetWindowRect` here is the Result-wrapped projection; with the
        // process PMv2-aware the values are physical pixels.
        // SAFETY: `rect` is a valid stack out-slot for the call; a missing
        // window is reported as `None`.
        unsafe {
            GetWindowRect(hwnd(raw), &mut rect)
                .ok()
                .map(|()| rect4(&rect))
        }
    }

    /// Point-in-time native existence check; call only after drop.
    pub fn is_window(raw: isize) -> bool {
        if raw == 0 {
            return false;
        }
        // SAFETY: non-null caller handle; stale handles return false.
        unsafe { IsWindow(Some(hwnd(raw))) != FALSE }
    }

    pub fn dpi(raw: isize) -> u32 {
        // SAFETY: scalar read for a caller handle; dead handles return 0.
        unsafe { GetDpiForWindow(hwnd(raw)) }
    }

    #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
    pub struct MonitorInfo {
        pub monitor: isize,
        pub flags: u32,
        pub monitor_rect: [i32; 4],
        pub work_rect: [i32; 4],
        pub device: String,
    }

    pub fn monitor_info(raw: isize) -> Option<MonitorInfo> {
        // SAFETY: `ex` is a zeroed `MONITORINFOEXW` with its `cbSize` set
        // before the read; the monitor handle is derived from the caller
        // window. Failure is mapped to `None`; the device string is copied
        // out of the fixed buffer.
        unsafe {
            let monitor: HMONITOR = MonitorFromWindow(hwnd(raw), MONITOR_DEFAULTTONEAREST);
            let mut ex = MONITORINFOEXW::default();
            ex.monitorInfo.cbSize = core::mem::size_of::<MONITORINFOEXW>() as u32;
            let ok = GetMonitorInfoW(monitor, &mut ex as *mut MONITORINFOEXW as *mut MONITORINFO);
            if ok == FALSE {
                return None;
            }
            Some(MonitorInfo {
                monitor: monitor.0 as isize,
                flags: ex.monitorInfo.dwFlags,
                monitor_rect: rect4(&ex.monitorInfo.rcMonitor),
                work_rect: rect4(&ex.monitorInfo.rcWork),
                device: wide_str(&ex.szDevice),
            })
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
    pub struct ModeInfo {
        pub width: u32,
        pub height: u32,
        pub frequency: u32,
        pub bits_per_pel: u32,
    }

    /// Read-only current display mode. `None` reads the primary display.
    pub fn display_mode(device: Option<&str>) -> Option<ModeInfo> {
        // SAFETY: `mode` is a zeroed `DEVMODEW` with `dmSize` set; the
        // optional device name is NUL-terminated and outlives the call.
        // Failure is mapped to `None`.
        unsafe {
            let mut mode: DEVMODEW = core::mem::zeroed();
            mode.dmSize = core::mem::size_of::<DEVMODEW>() as u16;
            let wide: Vec<u16>;
            let name = match device {
                Some(name) => {
                    wide = name.encode_utf16().chain([0]).collect();
                    PCWSTR(wide.as_ptr())
                }
                None => PCWSTR::null(),
            };
            let ok = EnumDisplaySettingsW(name, ENUM_CURRENT_SETTINGS, &mut mode);
            if ok == FALSE {
                return None;
            }
            Some(ModeInfo {
                width: mode.dmPelsWidth,
                height: mode.dmPelsHeight,
                frequency: mode.dmDisplayFrequency,
                bits_per_pel: mode.dmBitsPerPel,
            })
        }
    }

    pub fn create_device_and_swapchain(
        raw: isize,
        width: u32,
        height: u32,
    ) -> (i32, Option<SwapPair>) {
        let desc = DXGI_SWAP_CHAIN_DESC {
            BufferDesc: DXGI_MODE_DESC {
                Width: width,
                Height: height,
                RefreshRate: DXGI_RATIONAL {
                    Numerator: 0,
                    Denominator: 0,
                },
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                ScanlineOrdering: DXGI_MODE_SCANLINE_ORDER_UNSPECIFIED,
                Scaling: DXGI_MODE_SCALING_UNSPECIFIED,
            },
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 1,
            OutputWindow: hwnd(raw),
            Windowed: TRUE,
            SwapEffect: DXGI_SWAP_EFFECT_DISCARD,
            Flags: 0,
        };
        let mut chain: Option<IDXGISwapChain> = None;
        let mut device: Option<ID3D11Device> = None;
        let mut level = D3D_FEATURE_LEVEL::default();
        let mut context: Option<ID3D11DeviceContext> = None;
        // SAFETY: `desc` and every out-slot are valid stack locations for
        // the call; the out-params are initialized to `None` so a failed
        // create cannot surface a half-built pair. HRESULT is returned raw.
        let hr = unsafe {
            D3D11CreateDeviceAndSwapChain(
                None::<&IDXGIAdapter>,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE(core::ptr::null_mut()),
                D3D11_CREATE_DEVICE_FLAG(0),
                None,
                D3D11_SDK_VERSION,
                Some(&desc as *const DXGI_SWAP_CHAIN_DESC),
                Some(&mut chain as *mut Option<IDXGISwapChain>),
                Some(&mut device as *mut Option<ID3D11Device>),
                Some(&mut level as *mut D3D_FEATURE_LEVEL),
                Some(&mut context as *mut Option<ID3D11DeviceContext>),
            )
        };
        match hr {
            Ok(()) => (
                0,
                chain.map(|chain| SwapPair {
                    chain,
                    device,
                    context,
                }),
            ),
            Err(err) => (err.code().0, None),
        }
    }

    /// One minimal windowed present of the uninitialized backbuffer:
    /// proves presentation mechanics only, never content. Raw HRESULT.
    pub fn present(chain: &IDXGISwapChain) -> i32 {
        // SAFETY: COM method on a live interface supplied by the caller.
        unsafe { chain.Present(1, DXGI_PRESENT(0)).0 }
    }

    pub fn set_fullscreen(chain: &IDXGISwapChain, fullscreen: bool) -> i32 {
        // `None` selects the current output; no ResizeTarget or mode
        // change is ever issued.
        // SAFETY: COM method on a live interface supplied by the caller.
        match unsafe { chain.SetFullscreenState(fullscreen, None::<&IDXGIOutput>) } {
            Ok(()) => 0,
            Err(err) => err.code().0,
        }
    }

    pub fn get_fullscreen(chain: &IDXGISwapChain) -> (i32, Option<bool>, Option<bool>) {
        let mut state = BOOL::default();
        let mut target: Option<IDXGIOutput> = None;
        // SAFETY: both out-slots are valid stack locations; the interface
        // is live because the caller owns it. Failure returns `None`s.
        match unsafe {
            chain.GetFullscreenState(
                Some(&mut state as *mut BOOL),
                Some(&mut target as *mut Option<IDXGIOutput>),
            )
        } {
            Ok(()) => (0, Some(state.as_bool()), Some(target.is_some())),
            Err(err) => (err.code().0, None, None),
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
    pub struct OutputDesc {
        pub device: String,
        pub desktop_rect: [i32; 4],
        pub attached: bool,
        pub monitor: isize,
    }

    pub fn containing_output(chain: &IDXGISwapChain) -> Option<OutputDesc> {
        // SAFETY: COM getter on a live interface; the returned descriptor
        // is copied into owned fields before the temporary output is
        // dropped. Failure is mapped to `None`.
        unsafe {
            let output = chain.GetContainingOutput().ok()?;
            let desc = output.GetDesc().ok()?;
            Some(OutputDesc {
                device: wide_str(&desc.DeviceName),
                desktop_rect: rect4(&desc.DesktopCoordinates),
                attached: desc.AttachedToDesktop.as_bool(),
                monitor: desc.Monitor.0 as isize,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
        DACL_SECURITY_INFORMATION, GetAce, GetAclInformation, OWNER_SECURITY_INFORMATION, PSID,
    };

    #[test]
    fn owner_sid_is_a_literal_account_sid() {
        let sid = current_user_sid().expect("process token must yield a user SID");
        // A concrete account SID (`S-1-5-21-...`), never the Owner Rights
        // pseudo-SID (`S-1-3-4`) the old SDDL relied on, and never SYSTEM.
        assert!(sid.starts_with("S-1-5-21-"), "unexpected owner SID: {sid}");
        assert_ne!(sid, "S-1-3-4");
        assert_ne!(sid, "S-1-5-18");
        assert!(sid.split('-').count() > 4);
    }

    /// `ACCESS_ALLOWED_ACE_TYPE` (`Win32::System::SystemServices`) without
    /// pulling that feature: the Win32 value is 0.
    const ACCESS_ALLOW_TYPE: u8 = 0;

    #[test]
    fn pipe_security_is_owner_only_with_literal_sids() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .expect("test runtime");
        let user = current_user_sid().expect("user SID");
        let name = format!(
            "\\\\.\\pipe\\tiler-live-fixture-sdtest-{}",
            std::process::id()
        );
        let server = rt.block_on(async {
            let sec = PipeSecurity::owner_only().expect("owner-only SD");
            create_server(OsStr::new(&name), true, &sec).expect("first instance")
        });
        // SAFETY: test-only Win32 reads below; all pointers are valid for
        // their call, heap outputs are freed, the pipe handle stays owned
        // by `server` (never closed here). `GetSecurityInfo` reports
        // success with `WIN32_ERROR` 0 (`ERROR_SUCCESS`), unlike the
        // `BOOL`-returning calls elsewhere in this file.
        unsafe {
            use std::os::windows::io::AsRawHandle;
            let handle: HANDLE = server.as_raw_handle();
            let mut owner: PSID = null_mut();
            let mut dacl: *mut ACL = null_mut();
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            assert_eq!(
                GetSecurityInfo(
                    handle,
                    SE_KERNEL_OBJECT,
                    OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                    &mut owner,
                    null_mut(),
                    &mut dacl,
                    null_mut(),
                    &mut sd,
                ),
                0
            );
            assert!(!owner.is_null() && !dacl.is_null() && !sd.is_null());

            // Owner field is literally the current user.
            let mut text: *mut u16 = null_mut();
            assert_ne!(ConvertSidToStringSidW(owner, &mut text), 0);
            let mut got = Vec::new();
            let mut i = 0;
            loop {
                let w = *text.add(i);
                if w == 0 {
                    break;
                }
                got.push(w);
                i += 1;
            }
            LocalFree(text as *mut core::ffi::c_void);
            assert_eq!(String::from_utf16(&got).unwrap(), user);

            // DACL holds exactly two allow ACEs: user + SYSTEM, nothing else.
            // A typed `ACL_SIZE_INFORMATION` out-buffer: no hand parsing of
            // the header layout.
            let mut info = ACL_SIZE_INFORMATION {
                AceCount: 0,
                AclBytesInUse: 0,
                AclBytesFree: 0,
            };
            assert_ne!(
                GetAclInformation(
                    dacl.cast_const(),
                    &mut info as *mut ACL_SIZE_INFORMATION as *mut core::ffi::c_void,
                    std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                    AclSizeInformation,
                ),
                0
            );
            let ace_count = info.AceCount;
            assert_eq!(ace_count, 2, "owner-only DACL must hold user + SYSTEM");
            let mut sids = Vec::new();
            for index in 0..ace_count {
                let mut ace: *mut core::ffi::c_void = null_mut();
                assert_ne!(GetAce(dacl.cast_const(), index, &mut ace), 0);
                let ace = &*(ace as *const ACCESS_ALLOWED_ACE);
                assert_eq!(ace.Header.AceType, ACCESS_ALLOW_TYPE);
                let sid_ptr = std::ptr::addr_of!(ace.SidStart) as PSID;
                let mut text: *mut u16 = null_mut();
                assert_ne!(ConvertSidToStringSidW(sid_ptr, &mut text), 0);
                let mut s = Vec::new();
                let mut i = 0;
                loop {
                    let w = *text.add(i);
                    if w == 0 {
                        break;
                    }
                    s.push(w);
                    i += 1;
                }
                LocalFree(text as *mut core::ffi::c_void);
                sids.push(String::from_utf16(&s).unwrap());
            }
            sids.sort();
            let mut expected = vec![user, "S-1-5-18".to_string()];
            expected.sort();
            assert_eq!(sids, expected);
            LocalFree(sd);
        }
        drop(server);
    }

    #[test]
    fn flagged_first_instance_is_exclusive() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_io()
            .enable_time()
            .build()
            .expect("test runtime");
        let name = format!(
            "\\\\.\\pipe\\tiler-live-fixture-first-{}-{}",
            std::process::id(),
            "exclusive"
        );
        rt.block_on(async {
            let sec = PipeSecurity::owner_only().expect("owner-only SD");
            let _first = create_server(OsStr::new(&name), true, &sec).expect("first instance");
            let err = create_server(OsStr::new(&name), true, &sec).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        });
    }
}
