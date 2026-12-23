//! Native tray owner window, icon, menu, and first-run dialog.
//!
//! Sole Win32 owner for the tray surface: every `Shell_NotifyIconW` call,
//! icon-handle lifetime, popup-menu Win32, window class, `extern` procedure,
//! and owned dialog loop lives here. Safe policy (menu model, tooltip text,
//! persistence, spawn, logging) stays outside as pure helpers or
//! snapshot-based callouts inside `catch_unwind`.
//!
//! Borrow discipline: the registry proves provenance only. Unique borrowing
//! is enforced at runtime by `RefCell`: procedure and owner entries resolve
//! the validated cell and use `try_borrow`/`try_borrow_mut`. A failed borrow
//! means reentrant nesting while a guard is live, and the nested path fails
//! closed instead of aliasing. Guards are held across the `Shell_NotifyIconW`
//! sequences they serve (Explorer never dispatches this procedure, so no
//! nesting arises there); the modal menu pump and every safe callout run
//! with no guard held, from owned snapshots cloned beforehand. The registry
//! lock guards bookkeeping only and is never held across modality or
//! callouts.
//!
//! Threading: the window is confined to the creating (owner) thread; the
//! procedure runs there. Sinks and the stop predicate run on that thread,
//! must never call back into tray window functions, and must never hold
//! owner locks across a pump.
//!
//! Session-end lifetime and guarantees (explicit limits): the procedure
//! answers `WM_QUERYENDSESSION` promptly with a non-destructive TRUE vote
//! (no cleanup, locking, or native writes; cleanup is deferred until
//! `WM_ENDSESSION`, per Microsoft's guidance to return immediately). A
//! confirmed `WM_ENDSESSION` (`wParam` true) only latches the process
//! terminal stop (atomic store, below) and returns 0; a canceled end
//! (`wParam` false) latches nothing and the owner stays alive with its
//! query vote having changed no state. Windows documentation states the
//! session "can end any time after all applications have returned from
//! processing" `WM_ENDSESSION`, so this procedure must NOT run owner
//! teardown inline (reentrant guards, owner locks, and modal stacks are
//! live here) and no restore is promised if the OS forcibly terminates
//! the process during or after the return (timeout, critical end, kill).
//! The latch instead routes the existing owner loop to its existing
//! clean-exit teardown (unhook, bounded input/render stops, tray/icon
//! removal, overlay destroy, then the lifecycle restore/watcher path).
//! Rows that teardown could not restore stay in the crash ledger for the
//! next startup / independent recovery, which remains the sole restore
//! authority; this module adds no second recovery path. `WM_QUIT` and
//! console-control signals latch the same stop and wake the existing
//! owner wait (no added poll: the console wake rides the wait's extra
//! handles, and the modal menu/first-run loops observe the latch on
//! their pre-existing timers). Once latched, owner stages must not send
//! fresh native writes (see the apply-batch gate in `tiling_sys`).
//! Console termination kinds (Close/Logoff/Shutdown) differ from the
//! session messages above: per Microsoft's HandlerRoutine contract the
//! system terminates the process immediately if a handler returns TRUE
//! for them, so that handler parks on a cleanup-complete event (signaled
//! by the guard's drop at the very end of `run_product` restoration)
//! and returns FALSE only after cleanup — the OS shutdown timeout is
//! the only deadline. Ctrl+C/Break return TRUE at once. This bounds
//! nothing about `WM_ENDSESSION`, whose early-return limit stands above.
//!
//! Power/session/desktop landmarks (`WM_POWERBROADCAST`,
//! `WM_WTSSESSION_CHANGE` for this session only, and the accessibility
//! desktop-switch event) take the same atomic-only shape below: the
//! procedure (or the WinEvent sink) only latches, never discards or
//! rebinds inline — the owner loop consumes the latch on its next turn,
//! drops carried input edges through the ordered pump inbox, and
//! rebinds the keyboard hook on the pump thread after a real
//! resume/unlock/connect. Windows sends no explicit notification when a
//! low-level keyboard hook is silently evicted on an unchanged session
//! (the `LowLevelHooksTimeout` removes it without telling the process),
//! and no probe or timer here pretends otherwise: landmark recovery is
//! the documented-detection path, and the preserved keyless callback
//! histogram across a rebind is the headroom evidence, not a detector.

use std::cell::RefCell;
use std::collections::HashMap;
use std::os::windows::io::OwnedHandle;
use std::rc::Rc;
use std::sync::{
    Arc, Mutex, OnceLock,
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::core::GUID;

use crate::tray::{
    FIRST_RUN_TITLE, TASKBAR_CREATED_MESSAGE, TRAY_CALLBACK_MESSAGE, TRAY_WINDOW_CLASS,
    ToggleScope, TrayIconState, WorkspaceMenu, first_run_body, menu_items, status_line,
};
use crate::tray_pager::SelectScope;
use tiler_core::app_menu::{AppMenuOutput, AppMenuWorkspace, AppMenuWorkspaceTarget};

type DynError = Box<dyn std::error::Error>;

fn err(msg: impl Into<String>) -> DynError {
    Box::new(std::io::Error::other(msg.into()))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

const TRAY_ICON_ID: u32 = 1;

const TRAY_GUID: GUID = GUID {
    data1: 0x8F3A2B1C,
    data2: 0x4D5E,
    data3: 0x4F6A,
    data4: [0x9B, 0x8C, 0x7D, 0x6E, 0x5F, 0x40, 0x91, 0xA2],
};

/// Latched by the window procedure on `WM_DPICHANGED` /
/// `WM_DISPLAYCHANGE` (atomic only, like the landmark latch): the next
/// owner sync re-reads the primary taskbar DPI and switches raster
/// size if the snapped size changed. Creation and `TaskbarCreated`
/// recovery are the other size boundaries; ordinary syncs never query.
static TRAY_ICON_SIZE_DIRTY: AtomicBool = AtomicBool::new(false);

/// Best-effort removal of a crash-ghost icon. Call only with no live owner.
#[must_use]
pub fn remove_stale_icon() -> bool {
    use windows_sys::Win32::UI::Shell::{NIF_GUID, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW};
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    data.uFlags = NIF_GUID;
    data.guidItem = TRAY_GUID;
    unsafe { Shell_NotifyIconW(NIM_DELETE, &data) != 0 }
}

struct Inner {
    hwnd: HWND,
    icon_normal: windows_sys::Win32::UI::WindowsAndMessaging::HICON,
    icon_warning: windows_sys::Win32::UI::WindowsAndMessaging::HICON,
    icon_size: usize,
    state: TrayIconState,
    showing_warning: bool,
    conflict_empty: bool,
    status: String,
    taskbar_created: u32,
    stop: Arc<AtomicBool>,
    stop_poll: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    menu_tracking: bool,
    log_path: Option<crate::owner_log::OwnerLog>,
    workspace_current: Option<bool>,
    workspace_scope: Option<(String, String)>,
    workspace_default: bool,
    toggle: Arc<Mutex<Option<ToggleScope>>>,
    select: Arc<Mutex<Option<SelectScope>>>,
    pager_output: Option<String>,
    pager_ids: Vec<String>,
    pager_active: Option<String>,
    ordinal: Option<u32>,
    settings_dir: Option<std::path::PathBuf>,
    /// `WTSRegisterSessionNotification` succeeded for this window
    /// (`NOTIFY_FOR_THIS_SESSION`): same-session lock/unlock and
    /// connect/disconnect notifications land on `tray_wnd_proc`.
    session_registered: bool,
}

impl Inner {
    fn current_icon(&self) -> windows_sys::Win32::UI::WindowsAndMessaging::HICON {
        if self.showing_warning {
            self.icon_warning
        } else {
            self.icon_normal
        }
    }

    /// Transactionally replace both cached icons at `(size, ordinal)`:
    /// the new pair is fully built before the old handles are
    /// destroyed, so a build failure keeps the live icons untouched.
    fn rebuild_icons(&mut self, size: usize, ordinal: Option<u32>) -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon;
        match icon_pair(size, ordinal) {
            Ok((normal, warning)) => {
                unsafe {
                    DestroyIcon(self.icon_normal);
                    DestroyIcon(self.icon_warning);
                }
                self.icon_normal = normal;
                self.icon_warning = warning;
                self.icon_size = size;
                self.ordinal = ordinal;
                true
            }
            Err(_) => {
                // A failed size switch retries at the next sync or
                // recovery boundary: this one latch serves both
                // callers.
                if size != self.icon_size {
                    TRAY_ICON_SIZE_DIRTY.store(true, Ordering::SeqCst);
                }
                false
            }
        }
    }

    fn notify(&mut self, message: u32) -> bool {
        use windows_sys::Win32::UI::Shell::{
            NIF_GUID, NIF_ICON, NIF_MESSAGE, NIF_TIP, NOTIFYICONDATAW, Shell_NotifyIconW,
        };
        let tip_text = crate::tray_sys::tooltip_text(!self.conflict_empty, &self.status);
        let mut tip = [0u16; 128];
        for (slot, unit) in tip_text.encode_utf16().take(127).enumerate() {
            tip[slot] = unit;
        }
        let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = self.hwnd;
        data.uID = TRAY_ICON_ID;
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_GUID;
        data.guidItem = TRAY_GUID;
        data.uCallbackMessage = TRAY_CALLBACK_MESSAGE;
        data.hIcon = self.current_icon();
        data.szTip = tip;
        unsafe { Shell_NotifyIconW(message, &data) != 0 }
    }

    fn recover_taskbar(&mut self) {
        // Explorer restart is a size boundary: re-read the taskbar DPI
        // before revalidating, so a display change across the restart
        // recovers with the right raster.
        let desired_size = taskbar_icon_size();
        if desired_size != self.icon_size {
            let _ = self.rebuild_icons(desired_size, self.ordinal);
        }
        use crate::tray::TaskbarRecovery;
        use windows_sys::Win32::UI::Shell::{NIM_ADD, NIM_DELETE, NIM_MODIFY};
        let modify_ok = self.notify(NIM_MODIFY);
        let add_ok = if modify_ok {
            false
        } else {
            let _ = self.notify(NIM_DELETE);
            self.notify(NIM_ADD)
        };
        let outcome = match crate::tray::taskbar_recovery(modify_ok, add_ok) {
            TaskbarRecovery::Revalidated => {
                self.state.on_added();
                "revalidated"
            }
            TaskbarRecovery::ReAdded => {
                self.state.on_added();
                "re-added"
            }
            TaskbarRecovery::Pending => {
                self.state.on_removed();
                "pending"
            }
        };
        let path = self.log_path.clone();
        let value = serde_json::json!({"event": "tray-taskbar", "outcome": outcome});
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::tray_sys::append_tray_log(path, value);
        }));
    }

    fn add(&mut self) {
        use windows_sys::Win32::UI::Shell::NIM_ADD;
        if !self.state.needs_add() {
            return;
        }
        if self.notify(NIM_ADD) {
            self.state.on_added();
        }
    }

    fn sync_icon(&mut self) {
        use windows_sys::Win32::UI::Shell::NIM_MODIFY;
        if !self.state.is_added() {
            return;
        }
        let _ = self.notify(NIM_MODIFY);
    }

    fn remove(&mut self) {
        use windows_sys::Win32::UI::Shell::NIM_DELETE;
        if !self.state.is_added() {
            return;
        }
        let _ = self.notify(NIM_DELETE);
        self.state.on_removed();
    }
}

/// Raster size for the notification area right now: the primary
/// taskbar window's DPI (`Shell_TrayWnd` + `GetDpiForWindow`, the same
/// fresh read the pager host uses per pump), snapped to a generated
/// size. With no readable taskbar (Explorer down), the system DPI for
/// new top-level windows stands in. Called only at creation,
/// `TaskbarCreated` recovery, and latched display-change boundaries.
fn taskbar_icon_size() -> usize {
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW;
    let tray = unsafe { FindWindowW(wide("Shell_TrayWnd").as_ptr(), std::ptr::null()) };
    let dpi = if tray.is_null() {
        crate::ffi::dpi::system_dpi()
    } else {
        let dpi = unsafe { GetDpiForWindow(tray) };
        if dpi == 0 {
            crate::ffi::dpi::system_dpi()
        } else {
            dpi
        }
    };
    crate::tray::tray_icon_size_for_dpi(dpi)
}

/// Build the cached (normal, warning) icon pair for one size/ordinal
/// into a caller-owned stack raster (no heap raster). A warning-build
/// failure destroys the freshly built normal icon.
fn icon_pair(
    size: usize,
    ordinal: Option<u32>,
) -> Result<
    (
        windows_sys::Win32::UI::WindowsAndMessaging::HICON,
        windows_sys::Win32::UI::WindowsAndMessaging::HICON,
    ),
    DynError,
> {
    use windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon;
    let len = size * size * 4;
    let mut pixels = [0u8; crate::tray::TRAY_ICON_MAX_SIZE * crate::tray::TRAY_ICON_MAX_SIZE * 4];
    if len > pixels.len() {
        return Err(err("error: tray icon size unsupported"));
    }
    if !crate::tray::render_tray_icon(size, false, ordinal, &mut pixels[..len]) {
        return Err(err("error: tray icon size unsupported"));
    }
    let normal = icon_from_bgra(&pixels[..len], size)?;
    if !crate::tray::render_tray_icon(size, true, ordinal, &mut pixels[..len]) {
        unsafe {
            DestroyIcon(normal);
        }
        return Err(err("error: tray icon size unsupported"));
    }
    let warning = match icon_from_bgra(&pixels[..len], size) {
        Ok(icon) => icon,
        Err(error) => {
            unsafe {
                DestroyIcon(normal);
            }
            return Err(error);
        }
    };
    Ok((normal, warning))
}

/// Straight-alpha BGRA pixels at `size` to an `HICON`: a top-down
/// 32bpp DIBSection holding premultiplied pixels (shell/GDI alpha
/// blending expects premultiplied colour), an all-zero 1bpp mask (the
/// alpha channel carries transparency), then `CreateIconIndirect`.
fn icon_from_bgra(
    pixels: &[u8],
    size: usize,
) -> Result<windows_sys::Win32::UI::WindowsAndMessaging::HICON, DynError> {
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
        DeleteObject,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, ICONINFO};
    assert_eq!(pixels.len(), size * size * 4);
    let side = size as i32;
    let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = side;
    bmi.bmiHeader.biHeight = -side;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    // Null DC: a `DIB_RGB_COLORS` section needs no device context.
    let color = unsafe {
        CreateDIBSection(
            std::ptr::null_mut(),
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        )
    };
    if color.is_null() || bits.is_null() {
        if !color.is_null() {
            unsafe {
                DeleteObject(color);
            }
        }
        return Err(err("error: tray color bitmap failed"));
    }
    unsafe {
        let dst = std::slice::from_raw_parts_mut(bits.cast::<u8>(), pixels.len());
        for (d, s) in dst
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(pixels.as_chunks::<4>().0)
        {
            let alpha = u32::from(s[3]);
            d[3] = s[3];
            for c in 0..3 {
                d[c] = if alpha == 255 {
                    s[c]
                } else {
                    ((u32::from(s[c]) * alpha + 127) / 255) as u8
                };
            }
        }
    }
    // CreateBitmap reads word-aligned 1bpp rows. Supply enough zero
    // bits for the largest raster; a null pointer leaves them undefined.
    const MAX_SIZE: usize = crate::tray::TRAY_ICON_MAX_SIZE;
    let mask_bits = [0u8; MAX_SIZE.div_ceil(16) * 2 * MAX_SIZE];
    let mask = unsafe { CreateBitmap(side, side, 1, 1, mask_bits.as_ptr().cast()) };
    if mask.is_null() {
        unsafe {
            DeleteObject(color);
        }
        return Err(err("error: tray mask bitmap failed"));
    }
    let info = ICONINFO {
        fIcon: 1,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask,
        hbmColor: color,
    };
    let icon = unsafe { CreateIconIndirect(&info) };
    unsafe {
        DeleteObject(color);
        DeleteObject(mask);
    }
    if icon.is_null() {
        return Err(err("error: tray CreateIcon failed"));
    }
    Ok(icon)
}

fn slots() -> &'static Mutex<HashMap<u64, usize>> {
    static SLOTS: OnceLock<Mutex<HashMap<u64, usize>>> = OnceLock::new();
    SLOTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn hwnd_key(hwnd: HWND) -> u64 {
    hwnd as usize as u64
}

fn register_window(hwnd: HWND, state: *mut RefCell<Inner>) {
    if let Ok(mut guard) = slots().lock() {
        guard.insert(hwnd_key(hwnd), state as usize);
    }
}

fn unregister_window(hwnd: HWND) {
    if let Ok(mut guard) = slots().lock() {
        guard.remove(&hwnd_key(hwnd));
    }
}

fn cell_of(hwnd: HWND) -> Option<*mut RefCell<Inner>> {
    let user = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            hwnd,
            windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        )
    } as usize;
    if user == 0 {
        return None;
    }
    let registered = slots()
        .lock()
        .ok()
        .and_then(|g| g.get(&hwnd_key(hwnd)).copied())?;
    if registered != user {
        return None;
    }
    Some(registered as *mut RefCell<Inner>)
}

/// Checked shared access. `None` when unregistered or a guard is live
/// (nested reentrancy fails closed, never aliases).
fn with_inner<R>(hwnd: HWND, f: impl FnOnce(&Inner) -> R) -> Option<R> {
    let ptr = cell_of(hwnd)?;
    let guard = unsafe { &*ptr }.try_borrow().ok()?;
    Some(f(&guard))
}

/// Checked exclusive access scoped to `f`. `None` when unregistered or a
/// guard is live. Guards may span the `Shell_NotifyIconW` sequences (which
/// never dispatch this procedure); pumps and safe callouts use snapshots
/// cloned beforehand with no guard held.
fn with_inner_mut<R>(hwnd: HWND, f: impl FnOnce(&mut Inner) -> R) -> Option<R> {
    let ptr = cell_of(hwnd)?;
    let mut guard = unsafe { &*ptr }.try_borrow_mut().ok()?;
    Some(f(&mut guard))
}

// ---------------------------------------------------------------------------
// Process terminal stop latch (session end / quit / console control).
//
// Pure decoding lives in `crate::tray`; this is the native-adjacent latch
// only: one atomic reason (first initiator wins, so the loop-exit cause
// is stable), no locks, no allocation, and no owner callouts on the
// signaling paths. Setting it never tears anything down: the owner loop
// observes it at its existing pump/staged boundaries and exits through
// the existing teardown (see the module session-end note).
// ---------------------------------------------------------------------------

const TERMINAL_REASON_NONE: u32 = 0;
const TERMINAL_REASON_SESSION_END: u32 = 1;
const TERMINAL_REASON_CONSOLE_CONTROL: u32 = 2;
const TERMINAL_REASON_QUIT: u32 = 3;

static TERMINAL_REASON: AtomicU32 = AtomicU32::new(TERMINAL_REASON_NONE);

fn terminal_reason_code(reason: crate::tray::TerminalStopReason) -> u32 {
    match reason {
        crate::tray::TerminalStopReason::SessionEnd => TERMINAL_REASON_SESSION_END,
        crate::tray::TerminalStopReason::ConsoleControl => TERMINAL_REASON_CONSOLE_CONTROL,
        crate::tray::TerminalStopReason::Quit => TERMINAL_REASON_QUIT,
    }
}

fn terminal_reason_from_code(code: u32) -> Option<crate::tray::TerminalStopReason> {
    match code {
        TERMINAL_REASON_SESSION_END => Some(crate::tray::TerminalStopReason::SessionEnd),
        TERMINAL_REASON_CONSOLE_CONTROL => Some(crate::tray::TerminalStopReason::ConsoleControl),
        TERMINAL_REASON_QUIT => Some(crate::tray::TerminalStopReason::Quit),
        _ => None,
    }
}

/// Latch a terminal stop, keeping the first initiator. Atomic-only: safe
/// from the window procedure, the message pump, and the console handler
/// thread. Never resets in production (the process is ending).
pub(crate) fn request_terminal_stop(reason: crate::tray::TerminalStopReason) {
    let _ = TERMINAL_REASON.compare_exchange(
        TERMINAL_REASON_NONE,
        terminal_reason_code(reason),
        Ordering::SeqCst,
        Ordering::SeqCst,
    );
}

/// Latched terminal-stop initiator, if any.
#[must_use]
pub(crate) fn terminal_stop_reason() -> Option<crate::tray::TerminalStopReason> {
    terminal_reason_from_code(TERMINAL_REASON.load(Ordering::SeqCst))
}

/// Whether any terminal signal (session end / quit / console) latched.
#[must_use]
pub(crate) fn terminal_stop_requested() -> bool {
    TERMINAL_REASON.load(Ordering::SeqCst) != TERMINAL_REASON_NONE
}

/// Bounded loop-exit cause token for the latch, if any.
#[must_use]
pub(crate) fn terminal_stop_token() -> Option<&'static str> {
    terminal_stop_reason().map(crate::tray::TerminalStopReason::token)
}

#[cfg(test)]
pub(crate) fn reset_terminal_stop_for_test() {
    TERMINAL_REASON.store(TERMINAL_REASON_NONE, Ordering::SeqCst);
}

/// Serializes tests that mutate the process-global latch (cargo runs
/// tests in parallel threads of one test binary).
#[cfg(test)]
pub(crate) static TERMINAL_TEST_LOCK: Mutex<()> = Mutex::new(());

// ---------------------------------------------------------------------------
// Recovery landmark latch (power suspend/resume, session
// lock/unlock/connect/disconnect, desktop switch).
//
// Pure decoding lives in `crate::tray`; this is the native-adjacent
// latch only: one packed atomic (generation | kind code | active |
// effective-recovery | suspended | locked | connected), no locks, no
// allocation, no owner callouts on the signaling paths — safe from the
// window procedure, the first-run procedure, and the WinEvent sink.
// Noting a landmark never discards or rebinds inline: the owner loop
// takes the latch on its next turn (the tray procedure runs on that
// same thread, so the message wake already delivered it) and routes
// discard/recovery through the ordered input inbox.
//
// Causal freshness: every note bumps the generation and REPLACES the
// pending kind — a later suspend/lock/disconnect supersedes an
// un-consumed resume/unlock/connect, never merely reorders a sticky
// recovery bit after it. The packed session-state flags track the real
// transitions (`crate::tray::LandmarkState::observe`): only a genuine
// transition into an interactive state latches effective recovery, so
// a duplicate unlock while already unlocked (or a locked-state
// desktop notification echoing the earlier lock) recovers nothing.
// Desktop-switch notifications while blocked (suspended/locked/
// disconnected) update state without latching effective recovery.
// ---------------------------------------------------------------------------

/// Packed landmark latch: `generation<<32 | kind<<16 | flags<<8 | active`.
/// Flag bits: 1 effective-recovery, 2 suspended, 4 locked, 8 connected.
static LANDMARK_STATE: AtomicU64 = AtomicU64::new(0);

fn landmark_pack(
    generation: u32,
    code: u32,
    effective_recovery: bool,
    state: crate::tray::LandmarkState,
    active: bool,
) -> u64 {
    let mut flags = 0u64;
    if effective_recovery {
        flags |= 1;
    }
    if state.suspended {
        flags |= 2;
    }
    if state.locked {
        flags |= 4;
    }
    if state.connected {
        flags |= 8;
    }
    ((generation as u64) << 32) | (((code as u64) & 0xff) << 16) | (flags << 8) | (active as u64)
}

/// Decode the packed latch fields. Initialization is keyed on
/// generation+code, NEVER on the flags byte: a plain disconnect with
/// no lock/suspend legitimately packs flags == 0 (connected bit
/// clear), which must not read back as the interactive initial
/// state. Only the never-noted/reset value (generation 0, code 0)
/// decodes interactive.
fn landmark_decode(current: u64) -> (u32, u32, bool, crate::tray::LandmarkState) {
    let generation = (current >> 32) as u32;
    let code = (current >> 16) as u32 & 0xff;
    let flags = (current >> 8) as u32 & 0xff;
    let initialized = generation != 0 || code != 0;
    let state = crate::tray::LandmarkState {
        suspended: flags & 2 != 0,
        locked: flags & 4 != 0,
        connected: if initialized { flags & 8 != 0 } else { true },
    };
    (generation, code, flags & 1 != 0, state)
}

/// Single source of truth for landmark freshness: one load of the
/// packed latch. The pump consults this at its hook/install claim
/// (never a copied check-then-act barrier): a recovery claims only
/// when the snapshot generation is at or before its epoch AND the
/// snapshot state is interactive, so the newest real event — noted
/// at any time before the claim, consumed or not — supersedes every
/// older recovery. `None` when no landmark was ever noted.
#[must_use]
pub(crate) fn landmark_snapshot() -> Option<(
    u32,
    crate::tray::LandmarkKind,
    bool,
    crate::tray::LandmarkState,
)> {
    let current = LANDMARK_STATE.load(Ordering::SeqCst);
    let (generation, code, effective, state) = landmark_decode(current);
    crate::tray::LandmarkKind::from_code(code).map(|kind| (generation, kind, effective, state))
}

/// Latch one landmark causally: bump the generation, replace the
/// pending kind with the latest, and latch effective recovery only on
/// a genuine transition into an interactive state. A note that
/// changes no blocker (duplicate echo, or a desktop switch while
/// blocked) is IGNORED entirely: no generation bump, no pending
/// replacement, no wake — an un-consumed genuine recovery stays
/// pending and readiness is preserved. Atomic-only CAS loop: safe
/// from the window procedure and the WinEvent sink on any thread.
pub(crate) fn note_landmark(kind: crate::tray::LandmarkKind) {
    loop {
        let current = LANDMARK_STATE.load(Ordering::SeqCst);
        let (generation, _, _, state) = landmark_decode(current);
        let observed = state.observe(kind);
        if observed.unchanged {
            return;
        }
        let next = landmark_pack(
            generation.wrapping_add(1),
            kind.code(),
            observed.effective_recovery,
            observed.state,
            true,
        );
        if LANDMARK_STATE
            .compare_exchange_weak(current, next, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            return;
        }
    }
}

/// Whether an un-consumed landmark is latched (staged-wake predicate).
#[must_use]
pub(crate) fn landmark_pending() -> bool {
    LANDMARK_STATE.load(Ordering::SeqCst) & 1 != 0
}

/// Take the latched landmark once: clears the active bit (the
/// generation, kind, and session-state flags stay for diagnostics and
/// state continuity) and returns `(generation, kind,
/// effective_recovery)`. `None` when nothing is pending.
#[must_use]
pub(crate) fn take_landmark() -> Option<(u32, crate::tray::LandmarkKind, bool)> {
    loop {
        let current = LANDMARK_STATE.load(Ordering::SeqCst);
        if current & 1 == 0 {
            return None;
        }
        let cleared = current & !1u64;
        if LANDMARK_STATE
            .compare_exchange_weak(current, cleared, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            let generation = (current >> 32) as u32;
            let code = (current >> 16) as u32 & 0xff;
            let effective_recovery = current & (1 << 8) != 0;
            return crate::tray::LandmarkKind::from_code(code)
                .map(|kind| (generation, kind, effective_recovery));
        }
    }
}

#[cfg(test)]
pub(crate) fn reset_landmark_for_test() {
    LANDMARK_STATE.store(0, Ordering::SeqCst);
}

/// Decode-and-dispatch one power/session message. `Some(reply)` when
/// the message is a landmark (handled: latched); `None` falls through
/// to normal procedure handling. Replies follow the documented
/// contract per message: `WM_POWERBROADCAST` returns `TRUE` (1) when
/// handled (it must not return 0 after processing), while
/// `WM_WTSSESSION_CHANGE` may return 0. Atomic-only: no borrow, lock,
/// native write, or teardown on this path.
pub(crate) fn handle_landmark_message(msg: u32, wparam: usize) -> Option<isize> {
    let kind = crate::tray::landmark_kind(msg, wparam)?;
    note_landmark(kind);
    if msg == crate::tray::POWER_BROADCAST_MESSAGE {
        Some(1)
    } else {
        Some(0)
    }
}

/// Decode-and-dispatch one terminal message. `Some(reply)` means the
/// message is handled here (query vote `1`; confirmed/canceled end and
/// quit `0`); `None` falls through to normal procedure handling. Only a
/// confirmed end (or quit) latches; a query vote and a canceled end
/// change no state.
pub(crate) fn handle_terminal_message(msg: u32, wparam: usize) -> Option<isize> {
    if crate::tray::message_requests_quit_stop(msg) {
        request_terminal_stop(crate::tray::TerminalStopReason::Quit);
        return Some(0);
    }
    let action = crate::tray::session_message_action(msg, wparam);
    if action == crate::tray::SessionMessageAction::ConfirmEnd {
        request_terminal_stop(crate::tray::TerminalStopReason::SessionEnd);
    }
    crate::tray::session_message_reply(action)
}

// Console-control handler registration. `SetConsoleCtrlHandler` takes a
// plain function pointer (no context pointer exists), so the handler
// reaches shared state only through the `static` slots below: brief
// mutex clones of the wake/completion `Arc`s (locks released before any
// wait), then `SetEvent` / an indefinite completion wait. No unsafe
// shared pointers, no logging/native writes beyond signaling, and no
// owner teardown run on the handler thread (the system creates a fresh
// thread per signal; the owner thread does all cleanup). Slots hold
// `Arc`s the guard also owns, so an in-flight handler keeps each event
// alive across a concurrent guard drop.
static CONSOLE_WAKE_SLOT: std::sync::LazyLock<Mutex<Option<Arc<OwnedHandle>>>> =
    std::sync::LazyLock::new(|| Mutex::new(None));
static CONSOLE_DONE_SLOT: std::sync::LazyLock<Mutex<Option<Arc<OwnedHandle>>>> =
    std::sync::LazyLock::new(|| Mutex::new(None));

fn console_slot_snapshot(slot: &Mutex<Option<Arc<OwnedHandle>>>) -> Option<Arc<OwnedHandle>> {
    match slot.lock() {
        Ok(held) => held.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}

fn clear_console_slot(slot: &Mutex<Option<Arc<OwnedHandle>>>, expected: &Arc<OwnedHandle>) {
    let mut held = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if held
        .as_ref()
        .is_some_and(|current| Arc::ptr_eq(current, expected))
    {
        *held = None;
    }
}

/// Owner-wake event snapshot: cloning the `Arc` keeps the event valid
/// for the borrower's whole wait even if the guard drops meanwhile.
pub(crate) fn console_wake_snapshot() -> Option<Arc<OwnedHandle>> {
    console_slot_snapshot(&CONSOLE_WAKE_SLOT)
}

fn console_done_snapshot() -> Option<Arc<OwnedHandle>> {
    console_slot_snapshot(&CONSOLE_DONE_SLOT)
}

/// `PHANDLER_ROUTINE`. Known controls latch the terminal stop and
/// signal the owner wake (no owner teardown runs here).
/// Ctrl+C / Ctrl+Break return TRUE at once (handled; the owner exits
/// through its normal path). The termination kinds
/// (Close/Logoff/Shutdown) must NOT return TRUE yet: Microsoft's
/// HandlerRoutine contract states the system terminates the process
/// immediately when a handler returns TRUE for those, which would kill
/// the owner mid-cleanup. They instead park on the cleanup-complete
/// event — snapshot cloned, slot lock released, nothing held while
/// waiting, and the OS shutdown timeout is the only external deadline
/// — and return FALSE only after the guard signals completion at the
/// end of `run_product` restoration, handing termination to the
/// default handler with cleanup already done. Unknown types return
/// FALSE so the next handler/default runs unchanged.
unsafe extern "system" fn console_ctrl_handler(ctrl_type: u32) -> i32 {
    if !crate::tray::console_control_requests_stop(ctrl_type) {
        return 0;
    }
    request_terminal_stop(crate::tray::TerminalStopReason::ConsoleControl);
    if let Some(wake) = console_wake_snapshot() {
        crate::ffi::signal_event(&wake);
    }
    if matches!(
        ctrl_type,
        crate::tray::CTRL_CLOSE_EVENT_ID
            | crate::tray::CTRL_LOGOFF_EVENT_ID
            | crate::tray::CTRL_SHUTDOWN_EVENT_ID
    ) {
        if let Some(done) = console_done_snapshot() {
            crate::ffi::wait_event(&done);
        }
        return 0;
    }
    1
}

/// RAII console-control registration: owns the wake event (owner wait
/// wake) and the completion event (termination-kind handler park),
/// publishes both to the handler slots, and registers the handler on
/// install. Owned by `run_product` so it stays alive through the full
/// guarded cleanup including ledger restoration. Drop — reached on
/// normal and error exits alike — signals completion FIRST (releasing
/// a parked termination handler only after restoration is done), then
/// unregisters the handler, then clears both slots; the field `Arc`s
/// drop last (an in-flight handler's clones keep handles valid until
/// its signal/wait completes). `None` when event creation or
/// registration fails (the run degrades; the default handler stands).
pub struct ConsoleControlGuard {
    wake: Arc<OwnedHandle>,
    done: Arc<OwnedHandle>,
}

impl ConsoleControlGuard {
    pub fn install() -> Option<Self> {
        use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
        let wake = Arc::new(crate::ffi::create_auto_reset_event()?);
        // Completion remains signaled for every terminating callback,
        // including a callback that starts waiting after the guard signals.
        let done = Arc::new(super::sync::create_manual_reset_event()?);
        {
            let mut slot = CONSOLE_WAKE_SLOT
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *slot = Some(Arc::clone(&wake));
        }
        {
            let mut slot = CONSOLE_DONE_SLOT
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *slot = Some(Arc::clone(&done));
        }
        if unsafe { SetConsoleCtrlHandler(Some(console_ctrl_handler), 1) } == 0 {
            clear_console_slot(&CONSOLE_WAKE_SLOT, &wake);
            clear_console_slot(&CONSOLE_DONE_SLOT, &done);
            return None;
        }
        Some(Self { wake, done })
    }

    /// Owned wake event the owner wait extras carry while installed
    /// (via the static snapshot; kept here for the guard's tests).
    #[must_use]
    pub fn wake_handle(&self) -> &OwnedHandle {
        &self.wake
    }
}

impl Drop for ConsoleControlGuard {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
        // Completion first: a termination-kind handler parked on this
        // event returns FALSE only now that guarded cleanup (the
        // owner's whole `run_product` restoration) has finished. Then
        // unregister so no new handler invocation can start, then
        // clear both slots; the field `Arc`s drop last.
        crate::ffi::signal_event(&self.done);
        unsafe {
            SetConsoleCtrlHandler(Some(console_ctrl_handler), 0);
        }
        clear_console_slot(&CONSOLE_WAKE_SLOT, &self.wake);
        clear_console_slot(&CONSOLE_DONE_SLOT, &self.done);
    }
}

const TRAY_MENU_STOP_TIMER_ID: usize = 0x54524159;
const TRAY_MENU_STOP_POLL_MS: u32 = 50;

#[derive(Clone)]
struct MenuSnapshot {
    conflict_empty: bool,
    status: String,
    workspace_current: Option<bool>,
    workspace_default: bool,
    /// Output groups for the shared menu, captured from the focused-output
    /// pager state: at most one group (the genuine focused output, the
    /// current selection limit), omitted entirely when that output is
    /// unknown or has no workspaces.
    groups: Vec<AppMenuOutput>,
    /// Opaque workspace ids captured beside `groups`, parallel by
    /// input group and row: the routing identity a picked
    /// `workspace_index` resolves through.
    workspace_ids: Vec<Vec<String>>,
    stop: Arc<AtomicBool>,
    stop_poll: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    toggle: Arc<Mutex<Option<ToggleScope>>>,
    select: Arc<Mutex<Option<SelectScope>>>,
    settings_dir: Option<std::path::PathBuf>,
    log_path: Option<crate::owner_log::OwnerLog>,
    workspace_scope: Option<(String, String)>,
    workspace_current_raw: Option<bool>,
}

fn snapshot_of(inner: &Inner) -> MenuSnapshot {
    // Focused-output selection limit preserved: the synced pager state
    // names one output (or none), so the snapshot carries that single
    // group. Every rendered row is selectable (existing behaviour); the
    // active row is the synced pager-active workspace. Ids without an
    // output cannot route a pick, so they render no group.
    //
    // Facts this source can send: the focused output key, and the
    // live logical-ring workspace ids in ring order -- the positional
    // `Numbered` ordinal is the same 1-based number the taskbar pager
    // glyphs and the tray ordinal chip render. No origin or primary
    // fact is synced to the tray: `origin` stays `None` (core orders
    // unknown-origin groups by key only; inert for this single group)
    // and `primary` stays false. The roster has no occupancy or
    // trailing-spare evidence and supplies no append or fullscreen slot.
    let (groups, workspace_ids) = match (&inner.pager_output, inner.pager_ids.is_empty()) {
        (Some(output), false) => (
            vec![AppMenuOutput {
                key: output.clone(),
                origin: None,
                primary: false,
                workspaces: inner
                    .pager_ids
                    .iter()
                    .enumerate()
                    .map(|(index, id)| AppMenuWorkspace {
                        target: AppMenuWorkspaceTarget::Numbered(index as u32 + 1),
                        occupancy_unknown: false,
                        spare: false,
                        active: inner.pager_active.as_deref() == Some(id.as_str()),
                        selectable: true,
                    })
                    .collect(),
            }],
            vec![inner.pager_ids.clone()],
        ),
        _ => (Vec::new(), Vec::new()),
    };
    MenuSnapshot {
        conflict_empty: inner.conflict_empty,
        status: inner.status.clone(),
        workspace_current: inner.workspace_current,
        workspace_default: inner.workspace_default,
        groups,
        workspace_ids,
        stop: Arc::clone(&inner.stop),
        stop_poll: inner.stop_poll.clone(),
        toggle: Arc::clone(&inner.toggle),
        select: Arc::clone(&inner.select),
        settings_dir: inner.settings_dir.clone(),
        log_path: inner.log_path.clone(),
        workspace_scope: inner.workspace_scope.clone(),
        workspace_current_raw: inner.workspace_current,
    }
}

fn show_menu(hwnd: HWND) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CheckMenuRadioItem, CreatePopupMenu, DestroyMenu, GetCursorPos, KillTimer,
        MF_BYCOMMAND, MF_CHECKED, MF_DISABLED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING,
        PostMessageW, SetForegroundWindow, SetTimer, TPM_RETURNCMD, TrackPopupMenu, WM_NULL,
    };
    let tracking_enter = with_inner(hwnd, |inner| inner.menu_tracking);
    let Some(currently_tracking) = tracking_enter else {
        return;
    };
    if !crate::tray::menu_track_enter(currently_tracking) {
        return;
    }
    let Some(snap) = with_inner(hwnd, snapshot_of) else {
        return;
    };
    let cached_workspace = WorkspaceMenu::new(snap.workspace_current, snap.workspace_default);
    // Settings is always reachable from this owner (the detached
    // same-executable Settings window), so the shared menu's Settings
    // rows stay enabled, as before.
    let items = menu_items(
        !snap.conflict_empty,
        &status_line(&snap.status),
        cached_workspace,
        &snap.groups,
        true,
    );
    let workspace_count = crate::tray::workspace_row_count(&snap.groups);
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }
    // Attached submenus are destroyed recursively with the top
    // menu; only a submenu that was created but never attached
    // (child build failure, or the popup append failing) is
    // destroyed explicitly below.
    let mut build_failed = false;
    for item in &items {
        match item {
            crate::tray::MenuItem::Submenu {
                label,
                enabled,
                children,
            } => {
                let submenu = unsafe { CreatePopupMenu() };
                if submenu.is_null() {
                    build_failed = true;
                    break;
                }
                for child in children {
                    let crate::tray::MenuItem::Command {
                        id,
                        label: child_label,
                        enabled: child_enabled,
                        checked,
                        ..
                    } = child
                    else {
                        build_failed = true;
                        break;
                    };
                    let mut flags = MF_STRING;
                    if *checked {
                        flags |= MF_CHECKED;
                    }
                    if !child_enabled {
                        flags |= MF_DISABLED | MF_GRAYED;
                    }
                    let text = wide(child_label);
                    unsafe {
                        AppendMenuW(submenu, flags, *id as usize, text.as_ptr());
                    }
                }
                if build_failed {
                    unsafe {
                        DestroyMenu(submenu);
                    }
                    break;
                }
                let mut flags = MF_STRING | MF_POPUP;
                if !enabled {
                    flags |= MF_DISABLED | MF_GRAYED;
                }
                let text = wide(label);
                if unsafe { AppendMenuW(menu, flags, submenu as usize, text.as_ptr()) } == 0 {
                    unsafe {
                        DestroyMenu(submenu);
                    }
                    build_failed = true;
                    break;
                }
            }
            crate::tray::MenuItem::Command {
                id,
                label,
                enabled,
                checked,
                ..
            } => {
                let pager_row = id
                    .checked_sub(crate::tray_pager::MENU_ID_WORKSPACE_FIRST)
                    .is_some_and(|index| (index as usize) < workspace_count);
                let mut flags = MF_STRING;
                if *checked && !pager_row {
                    flags |= MF_CHECKED;
                }
                if !enabled {
                    flags |= MF_DISABLED | MF_GRAYED;
                }
                let text = wide(label);
                unsafe {
                    AppendMenuW(menu, flags, *id as usize, text.as_ptr());
                }
            }
            crate::tray::MenuItem::Heading { label } => {
                let text = wide(label);
                unsafe {
                    AppendMenuW(menu, MF_STRING | MF_DISABLED | MF_GRAYED, 0, text.as_ptr());
                }
            }
            crate::tray::MenuItem::Separator => unsafe {
                AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            },
        }
    }
    if build_failed {
        unsafe {
            DestroyMenu(menu);
        }
        return;
    }
    let mut point = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    if unsafe { GetCursorPos(&mut point) } == 0 {
        unsafe {
            DestroyMenu(menu);
        }
        return;
    }
    // One radio range per display group, derived from the built items
    // (display order): the active row (if any) carries the bullet,
    // exactly as before for the single focused-output group. Walking
    // `snap.groups` (input order) instead would bullet the wrong rows
    // whenever core's display order differs from the input order.
    for (first, last, checked_id) in crate::tray::workspace_radio_ranges(&items) {
        unsafe {
            CheckMenuRadioItem(menu, first, last, checked_id, MF_BYCOMMAND);
        }
    }
    with_inner_mut(hwnd, |inner| {
        inner.menu_tracking = true;
    });
    let timer_installed = snap.stop_poll.is_none()
        || unsafe { SetTimer(hwnd, TRAY_MENU_STOP_TIMER_ID, TRAY_MENU_STOP_POLL_MS, None) } != 0;
    if !crate::tray::menu_track_proceed(snap.stop_poll.is_some(), timer_installed) {
        with_inner_mut(hwnd, |inner| {
            inner.menu_tracking = false;
        });
        unsafe {
            DestroyMenu(menu);
        }
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::tray_sys::append_tray_log(
                snap.log_path.clone(),
                serde_json::json!({"event": "tray-menu", "outcome": "timer-unavailable"}),
            );
        }));
        return;
    }
    unsafe {
        SetForegroundWindow(hwnd);
    }
    let picked = unsafe {
        TrackPopupMenu(
            menu,
            TPM_RETURNCMD,
            point.x,
            point.y,
            0,
            hwnd,
            std::ptr::null(),
        )
    } as u32;
    with_inner_mut(hwnd, |inner| {
        inner.menu_tracking = false;
        if inner.stop_poll.is_some() {
            unsafe {
                KillTimer(hwnd, TRAY_MENU_STOP_TIMER_ID);
            }
        }
        unsafe {
            PostMessageW(hwnd, WM_NULL, 0, 0);
        }
    });
    unsafe {
        DestroyMenu(menu);
    }
    // A `WM_QUIT` preserved across the modal menu loop stays queued
    // for the owner drain; latch it now (non-removing peek) so the
    // stop decision below and the loop head both observe it even if
    // the next drain is not the very next action on this thread.
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            MSG, PM_NOREMOVE, PeekMessageW, WM_QUIT,
        };
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        if unsafe {
            PeekMessageW(
                &mut msg,
                std::ptr::null_mut(),
                WM_QUIT,
                WM_QUIT,
                PM_NOREMOVE,
            )
        } != 0
        {
            handle_terminal_message(msg.message, msg.wParam);
        }
    }
    let stop_during = snap.stop_poll.as_ref().is_some_and(|poll| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| poll())).unwrap_or(false)
    }) || snap.stop.load(Ordering::SeqCst)
        || terminal_stop_requested();
    let toggle_available = snap.workspace_current_raw.is_some() && snap.workspace_scope.is_some();
    // The picked row's core workspace index, off the rendered items:
    // the pick routes by this index, never by display position.
    let picked_workspace_index = items.iter().find_map(|item| match item {
        crate::tray::MenuItem::Command {
            id,
            workspace_index: Some(index),
            ..
        } if *id == picked => Some(*index),
        _ => None,
    });
    let decision = crate::tray::resolve_menu_pick_with_pager(
        picked,
        stop_during,
        toggle_available,
        picked_workspace_index,
    );
    match decision {
        crate::tray::MenuPickOutcome::SpawnSettings => {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::tray_sys::spawn_settings_detached();
            }));
        }
        crate::tray::MenuPickOutcome::RequestStop => {
            snap.stop.store(true, Ordering::SeqCst);
        }
        crate::tray::MenuPickOutcome::ToggleWorkspace => {
            if let Some((output, workspace)) = snap.workspace_scope
                && let Ok(mut guard) = snap.toggle.lock()
            {
                *guard = Some(ToggleScope::new(&output, &workspace));
            }
        }
        crate::tray::MenuPickOutcome::PersistDefault { default_tiled } => {
            let dir = snap.settings_dir.clone();
            let log = snap.log_path.clone();
            let (outcome, new_default) =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    crate::tray_sys::persist_default_snapshot(dir, default_tiled)
                }))
                .unwrap_or(("panic", default_tiled));
            with_inner_mut(hwnd, |inner| {
                if outcome == "written" {
                    inner.workspace_default = new_default;
                }
                let path = log.clone();
                let value = serde_json::json!({
                    "event": "tray-default",
                    "default_tiled": default_tiled,
                    "outcome": outcome,
                });
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    crate::tray_sys::append_tray_log(path, value);
                }));
            });
        }
        crate::tray::MenuPickOutcome::SelectWorkspace { workspace_index } => {
            // Core workspace index back to its exact (output,
            // workspace) identity; the stale-scope fence at dispatch
            // refuses anything the live state no longer matches. The
            // scope ordinal stays the row's 1-based ring position.
            if let Some((output, workspace)) = crate::tray::workspace_identity_at(
                &snap.groups,
                &snap.workspace_ids,
                workspace_index,
            ) && let Ok(mut guard) = snap.select.lock()
            {
                *guard = Some(SelectScope::new(
                    output,
                    workspace,
                    workspace_index.1 as u32 + 1,
                ));
            }
        }
        crate::tray::MenuPickOutcome::Noop => {}
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CREATESTRUCTW, DefWindowProcW, EndMenu, GWLP_USERDATA, SetWindowLongPtrW, WM_CREATE,
        WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_LBUTTONUP, WM_RBUTTONUP, WM_SETTINGCHANGE,
        WM_TIMER,
    };
    // Terminal session messages first: the latch is atomic-only (no
    // RefCell borrow, lock, native write, or teardown), so the query
    // vote stays prompt and a confirmed end is never lost to a live
    // guard or to unregistered state in a nested modal pump.
    if let Some(reply) = handle_terminal_message(msg, wparam) {
        return reply;
    }
    // Power/session landmarks next, same atomic-only discipline: latch
    // and return 0 without touching guards, locks, or native state.
    if let Some(reply) = handle_landmark_message(msg, wparam) {
        return reply;
    }
    if msg == WM_CREATE {
        let create = unsafe { &*(lparam as *const CREATESTRUCTW) };
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        return 0;
    }
    let taskbar_hit = with_inner(hwnd, |inner| inner.taskbar_created);
    if let Some(taskbar_created) = taskbar_hit {
        if msg == taskbar_created {
            // Durable-owner broadcast: the pager overlays may not exist to
            // receive it, so forward through the shared invalidation flag
            // (atomic only, no logging or native work) before the icon
            // recovery below. The host consumes it once and refreshes the
            // pid-scoped hook scope on the same turn.
            super::pager::note_taskbar_rediscover();
            with_inner_mut(hwnd, |inner| {
                inner.recover_taskbar();
            });
            return 0;
        }
        if msg == WM_TIMER && wparam == TRAY_MENU_STOP_TIMER_ID {
            let snapshot = with_inner(hwnd, |inner| {
                (
                    inner.stop.load(Ordering::SeqCst),
                    inner.stop_poll.clone(),
                    inner.menu_tracking,
                )
            });
            if let Some((stop_flag, poll, tracking)) = snapshot {
                let poll_hit = poll.as_ref().is_some_and(|p| {
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| p())).unwrap_or(false)
                });
                if crate::tray::menu_cancel_due(
                    stop_flag || poll_hit || terminal_stop_requested(),
                    tracking,
                ) {
                    unsafe {
                        EndMenu();
                    }
                }
            }
            return 0;
        }
        if msg == TRAY_CALLBACK_MESSAGE {
            let mouse = (lparam & 0xffff) as u32;
            if wparam as u32 == TRAY_ICON_ID && (mouse == WM_LBUTTONUP || mouse == WM_RBUTTONUP) {
                // The menu pump runs safe policy callouts: a panic must
                // never unwind across the `extern` edge (fail closed).
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    show_menu(hwnd);
                }));
            }
            return 0;
        }
    }
    if msg == WM_DESTROY {
        return 0;
    }
    if msg == WM_DISPLAYCHANGE || msg == WM_SETTINGCHANGE || msg == WM_DPICHANGED {
        crate::tiling_sys::mark_monitor_dirty();
    }
    if msg == WM_DISPLAYCHANGE || msg == WM_DPICHANGED {
        // Latch only (atomic): the next owner sync re-reads the
        // primary taskbar DPI at its boundary. `WM_DPICHANGED` alone
        // would name this window's monitor, which need not be the
        // taskbar's, so the sync queries the taskbar itself.
        TRAY_ICON_SIZE_DIRTY.store(true, Ordering::SeqCst);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Live owner tray: hidden window plus exactly one notification icon.
///
/// The frame owns `Box<RefCell<Inner>>`; procedure and owner entries use
/// checked borrows so reentrant nesting fails closed instead of aliasing.
pub struct TrayWindow {
    hwnd: HWND,
    stop: Arc<AtomicBool>,
    toggle: Arc<Mutex<Option<ToggleScope>>>,
    select: Arc<Mutex<Option<SelectScope>>>,
    state: Box<RefCell<Inner>>,
    _confined: std::marker::PhantomData<Rc<()>>,
}

impl TrayWindow {
    pub fn create(
        conflict_empty: bool,
        settings_status: &str,
        log_path: Option<crate::owner_log::OwnerLog>,
        toggle: &Arc<Mutex<Option<ToggleScope>>>,
        select: &Arc<Mutex<Option<SelectScope>>>,
        settings_dir: Option<std::path::PathBuf>,
        stop_poll: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<Self, DynError> {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CS_HREDRAW, CS_VREDRAW, CreateWindowExW, RegisterClassW, RegisterWindowMessageW,
            WNDCLASSW, WS_EX_TOOLWINDOW, WS_POPUP,
        };
        let class_w = wide(TRAY_WINDOW_CLASS);
        let hinst = unsafe { GetModuleHandleW(std::ptr::null()) };
        let mut cls: WNDCLASSW = unsafe { std::mem::zeroed() };
        cls.style = CS_HREDRAW | CS_VREDRAW;
        cls.lpfnWndProc = Some(tray_wnd_proc);
        cls.hInstance = hinst;
        cls.lpszClassName = class_w.as_ptr();
        let atom = unsafe { RegisterClassW(&cls) };
        if atom == 0 {
            let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
            if code != 1410 {
                return Err(err("error: tray RegisterClass failed"));
            }
        }
        let taskbar_created =
            unsafe { RegisterWindowMessageW(wide(TASKBAR_CREATED_MESSAGE).as_ptr()) };
        if taskbar_created == 0 {
            return Err(err("error: tray TaskbarCreated register failed"));
        }
        let icon_size = taskbar_icon_size();
        let (icon_normal, icon_warning) = icon_pair(icon_size, None)?;
        let stop = Arc::new(AtomicBool::new(false));
        let mut state = Box::new(RefCell::new(Inner {
            hwnd: std::ptr::null_mut(),
            icon_normal,
            icon_warning,
            icon_size,
            state: TrayIconState::new(),
            showing_warning: !conflict_empty,
            conflict_empty,
            status: settings_status.to_owned(),
            taskbar_created,
            stop: Arc::clone(&stop),
            stop_poll,
            menu_tracking: false,
            log_path,
            workspace_current: None,
            workspace_scope: None,
            workspace_default: true,
            toggle: Arc::clone(toggle),
            select: Arc::clone(select),
            pager_output: None,
            pager_ids: Vec::new(),
            pager_active: None,
            ordinal: None,
            settings_dir,
            session_registered: false,
        }));
        let raw: *mut RefCell<Inner> = &mut *state as *mut RefCell<Inner>;
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class_w.as_ptr(),
                std::ptr::null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                raw.cast(),
            )
        };
        if hwnd.is_null() {
            if let Ok(inner) = state.try_borrow() {
                let (normal, warning) = (inner.icon_normal, inner.icon_warning);
                unsafe {
                    windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon(normal);
                    windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon(warning);
                }
            }
            return Err(err("error: tray CreateWindow failed"));
        }
        if state
            .try_borrow_mut()
            .ok()
            .map(|mut inner| {
                inner.hwnd = hwnd;
                inner.add();
            })
            .is_none()
        {
            // Creation raced a live guard (unreachable on the owner thread
            // without a pump); tear down without an icon add.
            unregister_window(hwnd);
            return Err(err("error: tray CreateWindow failed"));
        }
        register_window(hwnd, raw);
        // Same-session notifications only (`NOTIFY_FOR_THIS_SESSION`):
        // lock/unlock and console/remote connect/disconnect for this
        // session land on `tray_wnd_proc`. Best-effort: a refusal
        // degrades to power landmarks plus the desktop-switch event,
        // never a refused run. Mirrored in `Inner::session_registered`
        // so `Drop` unregisters exactly what was registered.
        let session_registered = unsafe {
            windows_sys::Win32::System::RemoteDesktop::WTSRegisterSessionNotification(
                hwnd,
                windows_sys::Win32::System::RemoteDesktop::NOTIFY_FOR_THIS_SESSION,
            ) != 0
        };
        if session_registered && let Ok(mut inner) = state.try_borrow_mut() {
            inner.session_registered = true;
        }
        Ok(Self {
            hwnd,
            stop,
            toggle: Arc::clone(toggle),
            select: Arc::clone(select),
            state,
            _confined: std::marker::PhantomData,
        })
    }

    /// Whether same-session WTS notifications were registered at
    /// creation (`NOTIFY_FOR_THIS_SESSION`). Cold-path startup
    /// evidence only: when false, lock/unlock/connect landmarks
    /// degrade to power plus desktop-switch recovery (still no
    /// polling, timers, or per-key probes).
    #[must_use]
    pub fn session_notifications_registered(&self) -> bool {
        self.state
            .try_borrow()
            .map(|inner| inner.session_registered)
            .unwrap_or(false)
    }

    pub fn sync(&self, conflict_empty: bool, settings_status: &str, ordinal: Option<u32>) {
        let Ok(mut inner) = self.state.try_borrow_mut() else {
            return;
        };
        let warning = !conflict_empty;
        // Taskbar DPI is re-read only at boundaries (creation,
        // TaskbarCreated recovery, latched display-change events),
        // never on an ordinary pump sync.
        let size_dirty = TRAY_ICON_SIZE_DIRTY.swap(false, Ordering::SeqCst);
        let desired_size = if size_dirty {
            taskbar_icon_size()
        } else {
            inner.icon_size
        };
        let size_changed = desired_size != inner.icon_size;
        let status_changed = settings_status != inner.status;
        let presentation_changed = warning != inner.showing_warning
            || ordinal != inner.ordinal
            || status_changed
            || size_changed;
        inner.conflict_empty = conflict_empty;
        if status_changed {
            inner.status.clear();
            inner.status.push_str(settings_status);
        }
        if ordinal != inner.ordinal || size_changed {
            // Warning-only toggles reuse the prebuilt pair: only the
            // ordinal or the raster size reconstructs icons. A failed
            // size switch re-latches inside `rebuild_icons`; a failed
            // ordinal switch retries through the unchanged field.
            let _ = inner.rebuild_icons(desired_size, ordinal);
        }
        inner.showing_warning = warning;
        if inner.state.needs_add() {
            inner.add();
        } else if presentation_changed {
            inner.sync_icon();
        }
    }

    #[must_use]
    pub fn stop_requested(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    #[must_use]
    pub fn hwnd_value(&self) -> u64 {
        self.hwnd as usize as u64
    }

    pub fn take_toggle_request(&self) -> Option<ToggleScope> {
        self.toggle
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take()
    }

    pub fn has_toggle_request(&self) -> bool {
        self.toggle
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_some()
    }

    pub fn has_select_request(&self) -> bool {
        self.select
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_some()
    }

    pub fn take_select_request(&self) -> Option<SelectScope> {
        self.select
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .take()
    }

    pub fn sync_pager(&self, output: Option<String>, ids: Vec<String>, active: Option<String>) {
        if let Ok(mut inner) = self.state.try_borrow_mut() {
            inner.pager_output = output;
            inner.pager_ids = ids;
            inner.pager_active = active;
        }
    }

    pub fn sync_workspace(
        &self,
        scope: Option<(String, String)>,
        current_tiled: Option<bool>,
        default_tiled: bool,
    ) {
        if let Ok(mut inner) = self.state.try_borrow_mut() {
            inner.workspace_scope = scope;
            inner.workspace_current = current_tiled;
            inner.workspace_default = default_tiled;
        }
    }
}

impl Drop for TrayWindow {
    fn drop(&mut self) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            DestroyIcon, DestroyWindow, GWLP_USERDATA, SetWindowLongPtrW,
        };
        // The raw-input witness lives on the dedicated side thread and is
        // torn down with the owner loop, not with this tray window.
        unregister_window(self.hwnd);
        // Snapshot icons under a checked guard, then release before the
        // synchronous destroy (whose `WM_DESTROY` path fails closed on the
        // live guard instead of aliasing).
        let icons = self.state.try_borrow_mut().ok().map(|mut inner| {
            let registered = inner.session_registered;
            inner.remove();
            (inner.icon_normal, inner.icon_warning, registered)
        });
        if let Some((_, _, true)) = icons {
            unsafe {
                let _ = windows_sys::Win32::System::RemoteDesktop::WTSUnRegisterSessionNotification(
                    self.hwnd,
                );
            }
        }
        unsafe {
            if let Some((normal, warning, _)) = icons {
                DestroyIcon(normal);
                DestroyIcon(warning);
            }
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            DestroyWindow(self.hwnd);
        }
    }
}

/// First-run prompt outcome on the normal owner path only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstRunOutcome {
    Authentic,
    Compatible,
    Dismissed,
}

impl FirstRunOutcome {
    #[must_use]
    pub const fn choice(self) -> Option<crate::tray::FirstRunChoice> {
        match self {
            Self::Authentic => Some(crate::tray::FirstRunChoice::Authentic),
            Self::Compatible => Some(crate::tray::FirstRunChoice::Compatible),
            Self::Dismissed => None,
        }
    }
}

pub const FIRST_RUN_WINDOW_CLASS: &str = "OmniTilerFirstRun";

const FIRST_RUN_AUTHENTIC: u32 = 1;
const FIRST_RUN_COMPATIBLE: u32 = 2;
const FIRST_RUN_STOP_POLL_MS: u32 = 50;

struct FirstRunBox {
    font: windows_sys::Win32::Graphics::Gdi::HFONT,
    outcome: Arc<Mutex<FirstRunOutcome>>,
}

fn first_run_slots() -> &'static Mutex<HashMap<u64, usize>> {
    static SLOTS: OnceLock<Mutex<HashMap<u64, usize>>> = OnceLock::new();
    SLOTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn first_run_register(hwnd: HWND, state: *mut RefCell<FirstRunBox>) {
    if let Ok(mut guard) = first_run_slots().lock() {
        guard.insert(hwnd_key(hwnd), state as usize);
    }
}

fn first_run_unregister(hwnd: HWND) {
    if let Ok(mut guard) = first_run_slots().lock() {
        guard.remove(&hwnd_key(hwnd));
    }
}

fn first_run_validated(hwnd: HWND) -> Option<*mut RefCell<FirstRunBox>> {
    let user = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(
            hwnd,
            windows_sys::Win32::UI::WindowsAndMessaging::GWLP_USERDATA,
        )
    } as usize;
    if user == 0 {
        return None;
    }
    let registered = first_run_slots()
        .lock()
        .ok()
        .and_then(|g| g.get(&hwnd_key(hwnd)).copied())?;
    if registered != user {
        return None;
    }
    Some(registered as *mut RefCell<FirstRunBox>)
}

unsafe extern "system" fn first_run_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CREATESTRUCTW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, SetWindowLongPtrW, WM_CLOSE,
        WM_COMMAND, WM_CREATE, WM_DESTROY,
    };
    // Same atomic-only terminal handling as the tray procedure; the
    // dialog loop below observes the latch and dismisses promptly.
    if let Some(reply) = handle_terminal_message(msg, wparam) {
        return reply;
    }
    if let Some(reply) = handle_landmark_message(msg, wparam) {
        return reply;
    }
    match msg {
        WM_CREATE => {
            let create = unsafe { &*(lparam as *const CREATESTRUCTW) };
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
            }
            0
        }
        WM_COMMAND => {
            let id = (wparam & 0xffff) as u32;
            let notify = ((wparam >> 16) & 0xffff) as u32;
            if notify == 0 && (id == FIRST_RUN_AUTHENTIC || id == FIRST_RUN_COMPATIBLE) {
                if let Some(ptr) = first_run_validated(hwnd) {
                    // Shared guard only to clone the outcome channel; the
                    // mutex set below runs with no guard held.
                    let channel = unsafe { &*ptr }
                        .try_borrow()
                        .ok()
                        .map(|boxed| Arc::clone(&boxed.outcome));
                    let outcome = if id == FIRST_RUN_AUTHENTIC {
                        FirstRunOutcome::Authentic
                    } else {
                        FirstRunOutcome::Compatible
                    };
                    if let Some(channel) = channel {
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            *channel.lock().unwrap_or_else(|poison| poison.into_inner()) = outcome;
                        }));
                    }
                }
                unsafe {
                    DestroyWindow(hwnd);
                }
            }
            0
        }
        WM_CLOSE => {
            unsafe {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => 0,
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn first_run_font(dpi: u32) -> windows_sys::Win32::Graphics::Gdi::HFONT {
    use windows_sys::Win32::Graphics::Gdi::{CreateFontW, DEFAULT_GUI_FONT, GetStockObject};
    let height = -((9 * dpi as i32 + 36) / 72);
    let face = wide("Segoe UI");
    let font = unsafe { CreateFontW(height, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, face.as_ptr()) };
    if font.is_null() {
        unsafe { GetStockObject(DEFAULT_GUI_FONT) }
    } else {
        font
    }
}

pub struct FirstRunWindow {
    hwnd: HWND,
    state: Box<RefCell<FirstRunBox>>,
    _confined: std::marker::PhantomData<Rc<()>>,
}

impl Drop for FirstRunWindow {
    fn drop(&mut self) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            DestroyWindow, GWLP_USERDATA, SetWindowLongPtrW,
        };
        first_run_unregister(self.hwnd);
        let font = self
            .state
            .try_borrow()
            .map(|boxed| boxed.font)
            .unwrap_or(std::ptr::null_mut());
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            if windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(self.hwnd) != 0 {
                DestroyWindow(self.hwnd);
            }
            if !font.is_null() {
                windows_sys::Win32::Graphics::Gdi::DeleteObject(font);
            }
        }
    }
}

pub fn first_run_dialog(stop: impl Fn() -> bool) -> FirstRunOutcome {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CreateWindowExW, DestroyWindow, DispatchMessageW,
        ES_AUTOVSCROLL, ES_MULTILINE, ES_READONLY, GetSystemMetrics, IDC_ARROW, IsDialogMessageW,
        IsWindow, LoadCursorW, MSG, MsgWaitForMultipleObjectsEx, PM_REMOVE, PeekMessageW,
        QS_ALLINPUT, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN, SW_SHOWNORMAL, SetForegroundWindow,
        ShowWindow, TranslateMessage, WNDCLASSW, WS_BORDER, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN,
        WS_EX_DLGMODALFRAME, WS_EX_TOPMOST, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
    };
    let outcome = Arc::new(Mutex::new(FirstRunOutcome::Dismissed));
    let hinst = unsafe { GetModuleHandleW(std::ptr::null()) };
    let class_w = wide(FIRST_RUN_WINDOW_CLASS);
    let mut cls: WNDCLASSW = unsafe { std::mem::zeroed() };
    cls.lpfnWndProc = Some(first_run_wnd_proc);
    cls.hInstance = hinst;
    cls.hCursor = unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) };
    cls.hbrBackground = unsafe {
        windows_sys::Win32::Graphics::Gdi::GetSysColorBrush(
            windows_sys::Win32::Graphics::Gdi::COLOR_BTNFACE,
        )
    };
    cls.lpszClassName = class_w.as_ptr();
    let atom = unsafe { RegisterClassW(&cls) };
    if atom == 0 {
        let code = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        if code != 1410 {
            return FirstRunOutcome::Dismissed;
        }
    }
    let dpi = unsafe { GetDpiForSystem() };
    let dpi = if dpi == 0 { 96 } else { dpi };
    let px = |value: i32| ((i64::from(value) * i64::from(dpi) + 48) / 96) as i32;
    let (client_w, client_h) = (px(500), px(268));
    let style = WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    let mut rect = windows_sys::Win32::Foundation::RECT {
        left: 0,
        top: 0,
        right: client_w,
        bottom: client_h,
    };
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::AdjustWindowRect(&mut rect, style, 0);
    }
    let win_w = rect.right - rect.left;
    let win_h = rect.bottom - rect.top;
    let (screen_w, screen_h) =
        unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let (pos_x, pos_y) = (
        ((screen_w - win_w) / 2).max(0),
        ((screen_h - win_h) / 2).max(0),
    );
    let font = first_run_font(dpi);
    let mut owned = Box::new(RefCell::new(FirstRunBox {
        font,
        outcome: Arc::clone(&outcome),
    }));
    let raw: *mut RefCell<FirstRunBox> = &mut *owned;
    let title_w = wide(FIRST_RUN_TITLE);
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_DLGMODALFRAME | WS_EX_TOPMOST,
            class_w.as_ptr(),
            title_w.as_ptr(),
            style,
            pos_x,
            pos_y,
            win_w,
            win_h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            raw.cast(),
        )
    };
    if hwnd.is_null() {
        if let Ok(boxed) = owned.try_borrow() {
            unsafe {
                windows_sys::Win32::Graphics::Gdi::DeleteObject(boxed.font);
            }
        }
        return FirstRunOutcome::Dismissed;
    }
    first_run_register(hwnd, raw);
    let window = FirstRunWindow {
        hwnd,
        state: owned,
        _confined: std::marker::PhantomData,
    };
    let make_child = |class: &str,
                      text: &str,
                      id: u32,
                      button_style: u32,
                      x: i32,
                      y: i32,
                      w: i32,
                      h: i32| unsafe {
        CreateWindowExW(
            0,
            wide(class).as_ptr(),
            wide(text).as_ptr(),
            WS_CHILD | WS_VISIBLE | button_style,
            px(x),
            px(y),
            px(w),
            px(h),
            hwnd,
            id as isize as windows_sys::Win32::UI::WindowsAndMessaging::HMENU,
            hinst,
            std::ptr::null(),
        )
    };
    let text_style = ES_MULTILINE as u32
        | ES_READONLY as u32
        | ES_AUTOVSCROLL as u32
        | WS_VSCROLL
        | WS_BORDER
        | WS_TABSTOP;
    let body = first_run_body();
    let text_ok = {
        let class_w = wide("EDIT");
        let body_w = wide(&body);
        unsafe {
            CreateWindowExW(
                0,
                class_w.as_ptr(),
                body_w.as_ptr(),
                WS_CHILD | WS_VISIBLE | text_style,
                px(10),
                px(10),
                px(480),
                px(196),
                hwnd,
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            )
        }
    };
    let authentic_ok = make_child(
        "BUTTON",
        "Authentic",
        FIRST_RUN_AUTHENTIC,
        BS_DEFPUSHBUTTON as u32 | WS_TABSTOP,
        230,
        218,
        124,
        30,
    );
    let compatible_ok = make_child(
        "BUTTON",
        "Compatible",
        FIRST_RUN_COMPATIBLE,
        BS_PUSHBUTTON as u32 | WS_TABSTOP,
        366,
        218,
        124,
        30,
    );
    if text_ok.is_null() || authentic_ok.is_null() || compatible_ok.is_null() {
        unsafe {
            DestroyWindow(hwnd);
        }
    } else {
        let set_font = |child: windows_sys::Win32::Foundation::HWND| unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW(
                child,
                windows_sys::Win32::UI::WindowsAndMessaging::WM_SETFONT,
                font as usize,
                1,
            );
        };
        set_font(text_ok);
        set_font(authentic_ok);
        set_font(compatible_ok);
        unsafe {
            ShowWindow(hwnd, SW_SHOWNORMAL);
            SetForegroundWindow(hwnd);
        }
    }
    loop {
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        let mut quit = false;
        while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
            if msg.message == windows_sys::Win32::UI::WindowsAndMessaging::WM_QUIT {
                // Record the thread terminal before the cleanup drain
                // below removes the queued quit(s): the latch is the
                // durable observation for the owner loop head.
                request_terminal_stop(crate::tray::TerminalStopReason::Quit);
                quit = true;
                break;
            }
            if unsafe { IsWindow(hwnd) } == 0 {
                continue;
            }
            if msg.message == windows_sys::Win32::UI::WindowsAndMessaging::WM_KEYDOWN
                && msg.wParam == 0x1B
            {
                unsafe {
                    DestroyWindow(hwnd);
                }
                continue;
            }
            let eaten = unsafe { IsDialogMessageW(hwnd, std::ptr::addr_of!(msg)) };
            if eaten == 0 {
                unsafe {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        if quit || unsafe { IsWindow(hwnd) } == 0 {
            break;
        }
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(&stop)).unwrap_or(false)
            || terminal_stop_requested()
        {
            unsafe {
                DestroyWindow(hwnd);
            }
            continue;
        }
        unsafe {
            MsgWaitForMultipleObjectsEx(
                0,
                std::ptr::null(),
                FIRST_RUN_STOP_POLL_MS,
                QS_ALLINPUT,
                0,
            );
        }
    }
    if unsafe { IsWindow(hwnd) } != 0 {
        unsafe {
            DestroyWindow(hwnd);
        }
    }
    {
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        while unsafe {
            PeekMessageW(
                &mut msg,
                std::ptr::null_mut(),
                windows_sys::Win32::UI::WindowsAndMessaging::WM_QUIT,
                windows_sys::Win32::UI::WindowsAndMessaging::WM_QUIT,
                PM_REMOVE,
            )
        } != 0
        {}
    }
    drop(window);
    *outcome.lock().unwrap_or_else(|poison| poison.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_proc_votes_query_and_latches_only_on_confirmed_end() {
        let _latch_guard = TERMINAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Production procedure seam with a null HWND: terminal messages
        // are handled before any validated-cell access, so no window,
        // queue, or desktop message is involved.
        // Pure ids mirror the Win32 constants exactly (typo guard).
        assert_eq!(
            crate::tray::QUERY_END_SESSION_MESSAGE,
            windows_sys::Win32::UI::WindowsAndMessaging::WM_QUERYENDSESSION
        );
        assert_eq!(
            crate::tray::END_SESSION_MESSAGE,
            windows_sys::Win32::UI::WindowsAndMessaging::WM_ENDSESSION
        );
        assert_eq!(
            crate::tray::QUIT_MESSAGE,
            windows_sys::Win32::UI::WindowsAndMessaging::WM_QUIT
        );
        reset_terminal_stop_for_test();
        let query = unsafe {
            tray_wnd_proc(
                std::ptr::null_mut(),
                crate::tray::QUERY_END_SESSION_MESSAGE,
                0,
                0,
            )
        };
        assert_eq!(query, 1, "query must vote TRUE promptly");
        assert!(!terminal_stop_requested(), "a vote alone stops nothing");

        // Canceled end (wParam FALSE): handled, but the owner stays alive.
        let canceled =
            unsafe { tray_wnd_proc(std::ptr::null_mut(), crate::tray::END_SESSION_MESSAGE, 0, 0) };
        assert_eq!(canceled, 0);
        assert!(!terminal_stop_requested(), "canceled end must not latch");

        // Confirmed end (wParam TRUE): latch only, reply 0, no teardown.
        let confirmed =
            unsafe { tray_wnd_proc(std::ptr::null_mut(), crate::tray::END_SESSION_MESSAGE, 1, 0) };
        assert_eq!(confirmed, 0);
        assert_eq!(
            terminal_stop_reason(),
            Some(crate::tray::TerminalStopReason::SessionEnd)
        );
        assert_eq!(terminal_stop_token(), Some("session-end"));

        // First initiator wins: a later quit does not rewrite the cause.
        let quit = unsafe { tray_wnd_proc(std::ptr::null_mut(), crate::tray::QUIT_MESSAGE, 0, 0) };
        assert_eq!(quit, 0);
        assert_eq!(terminal_stop_token(), Some("session-end"));
        reset_terminal_stop_for_test();
    }

    #[test]
    fn landmark_latch_replaces_stale_recovery_causally() {
        use crate::tray::LandmarkKind as K;
        let _latch_guard = TERMINAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        reset_landmark_for_test();
        assert!(take_landmark().is_none());
        assert!(!landmark_pending());

        // Plain discard: noted, taken once, then empty. Suspend is a
        // real transition into blocked, so the following resume is a
        // genuine effective recovery.
        note_landmark(K::PowerSuspend);
        assert!(landmark_pending());
        assert_eq!(
            take_landmark().map(|(_, k, eff)| (k, eff)),
            Some((K::PowerSuspend, false))
        );
        assert!(take_landmark().is_none());

        // Stale resume followed by suspend, un-consumed: the LATEST
        // note wins and recovers nothing (this was the sticky-bit
        // reorder bug). The state is blocked from the suspend above,
        // so the resume would be effective — but the suspend after
        // it supersedes before any take.
        note_landmark(K::PowerResume);
        note_landmark(K::PowerSuspend);
        assert_eq!(
            take_landmark().map(|(_, k, eff)| (k, eff)),
            Some((K::PowerSuspend, false)),
            "a later suspend supersedes an un-consumed resume"
        );

        // Resume out of the suspended state taken above (real
        // transition), then lock/unlock delivers an effective unlock.
        note_landmark(K::PowerResume);
        assert_eq!(
            take_landmark().map(|(_, k, eff)| (k, eff)),
            Some((K::PowerResume, true))
        );
        note_landmark(K::SessionLock);
        note_landmark(K::SessionUnlock);
        assert_eq!(
            take_landmark().map(|(_, k, eff)| (k, eff)),
            Some((K::SessionUnlock, true))
        );

        // Duplicate unlock while already unlocked is IGNORED entirely:
        // no latch, nothing to take (it must never cancel a pending
        // recovery or drop readiness).
        note_landmark(K::SessionUnlock);
        assert!(take_landmark().is_none());
        assert!(!landmark_pending());

        // A duplicate resume AFTER a real resume must not supersede
        // the pending genuine recovery: suspend, resume (effective,
        // pending), resume again (duplicate) — the single pending
        // recovery survives untouched.
        note_landmark(K::PowerSuspend);
        assert_eq!(
            take_landmark().map(|(_, k, eff)| (k, eff)),
            Some((K::PowerSuspend, false))
        );
        note_landmark(K::PowerResume);
        note_landmark(K::PowerResume);
        assert_eq!(
            take_landmark().map(|(_, k, eff)| (k, eff)),
            Some((K::PowerResume, true)),
            "duplicate resume preserves the one pending rebind"
        );

        // Desktop switch while blocked (locked) is likewise ignored:
        // the pending plain lock remains the latest real note.
        note_landmark(K::SessionLock);
        note_landmark(K::DesktopSwitch);
        assert_eq!(
            take_landmark().map(|(_, k, eff)| (k, eff)),
            Some((K::SessionLock, false))
        );

        // Plain disconnect packs flags == 0 (connected bit clear, no
        // lock/suspend): the decode must still read blocked, so a
        // desktop switch does not recover, and connect then recovers.
        note_landmark(K::SessionUnlock);
        assert_eq!(
            take_landmark().map(|(_, k, eff)| (k, eff)),
            Some((K::SessionUnlock, true))
        );
        note_landmark(K::SessionDisconnect);
        note_landmark(K::DesktopSwitch);
        assert_eq!(
            take_landmark().map(|(_, k, eff)| (k, eff)),
            Some((K::SessionDisconnect, false)),
            "disconnect-only blocked state survives decode (flags == 0)"
        );
        note_landmark(K::SessionConnect);
        assert_eq!(
            take_landmark().map(|(_, k, eff)| (k, eff)),
            Some((K::SessionConnect, true))
        );
        // Already interactive: a duplicate unlock is ignored and the
        // desktop switch itself recovers.
        note_landmark(K::SessionUnlock);
        note_landmark(K::DesktopSwitch);
        assert_eq!(
            take_landmark().map(|(_, k, eff)| (k, eff)),
            Some((K::DesktopSwitch, true))
        );
        reset_landmark_for_test();
    }

    #[test]
    fn landmark_dispatch_answers_zero_and_ignores_non_landmarks() {
        use crate::tray::LandmarkKind as K;
        let _latch_guard = TERMINAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Pure ids mirror the Win32 constants exactly (typo guard).
        assert_eq!(
            crate::tray::POWER_BROADCAST_MESSAGE,
            windows_sys::Win32::UI::WindowsAndMessaging::WM_POWERBROADCAST
        );
        assert_eq!(
            crate::tray::WTS_SESSION_CHANGE_MESSAGE,
            windows_sys::Win32::UI::WindowsAndMessaging::WM_WTSSESSION_CHANGE
        );
        reset_landmark_for_test();
        // Production procedure seam with a null HWND: landmark messages
        // are handled before any validated-cell access.
        let resume = unsafe {
            tray_wnd_proc(
                std::ptr::null_mut(),
                crate::tray::POWER_BROADCAST_MESSAGE,
                crate::tray::POWER_RESUME_AUTOMATIC_ID as usize,
                0,
            )
        };
        // WM_POWERBROADCAST returns TRUE (1) when handled; returning 0
        // after processing is explicitly wrong for this message.
        assert_eq!(resume, 1);
        // A resume with no preceding suspend is a duplicate echo:
        // handled (reply 1) but ignored by the latch — nothing taken.
        assert!(take_landmark().is_none());
        assert_eq!(
            handle_landmark_message(
                crate::tray::POWER_BROADCAST_MESSAGE,
                crate::tray::POWER_SUSPEND_ID as usize
            ),
            Some(1)
        );
        assert_eq!(
            take_landmark().map(|(_, k, eff)| (k, eff)),
            Some((K::PowerSuspend, false))
        );
        let resume = unsafe {
            tray_wnd_proc(
                std::ptr::null_mut(),
                crate::tray::POWER_BROADCAST_MESSAGE,
                crate::tray::POWER_RESUME_AUTOMATIC_ID as usize,
                0,
            )
        };
        assert_eq!(resume, 1);
        assert_eq!(
            take_landmark().map(|(_, k, eff)| (k, eff)),
            Some((K::PowerResume, true))
        );
        // WM_WTSSESSION_CHANGE may return 0 when handled.
        assert_eq!(
            handle_landmark_message(
                crate::tray::WTS_SESSION_CHANGE_MESSAGE,
                crate::tray::SESSION_LOCK_ID as usize
            ),
            Some(0)
        );
        assert_eq!(
            take_landmark().map(|(_, k, eff)| (k, eff)),
            Some((K::SessionLock, false))
        );
        // Battery status change is not a landmark: no latch.
        assert_eq!(
            handle_landmark_message(
                crate::tray::POWER_BROADCAST_MESSAGE,
                crate::tray::POWER_STATUS_CHANGE_ID as usize
            ),
            None
        );
        assert!(!landmark_pending());
        reset_landmark_for_test();
    }

    #[test]
    fn console_handler_latches_and_signals_only_known_controls() {
        let _latch_guard = TERMINAL_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Direct production-handler invocation on this test thread: no
        // GenerateConsoleCtrlEvent and no real console signal, so nothing
        // can reach a live terminal or a peer process.
        reset_terminal_stop_for_test();
        let guard = ConsoleControlGuard::install().expect("console guard installs");
        assert_eq!(unsafe { console_ctrl_handler(999) }, 0);
        assert!(!terminal_stop_requested());
        assert!(!crate::ffi::event_signaled(guard.wake_handle()));

        assert_eq!(
            unsafe { console_ctrl_handler(crate::tray::CTRL_C_EVENT_ID) },
            1
        );
        assert_eq!(
            terminal_stop_reason(),
            Some(crate::tray::TerminalStopReason::ConsoleControl)
        );
        assert!(
            crate::ffi::event_signaled(guard.wake_handle()),
            "known control must signal the owner wake"
        );
        // Ctrl+Break also returns immediately.
        assert_eq!(
            unsafe { console_ctrl_handler(crate::tray::CTRL_BREAK_EVENT_ID) },
            1
        );
        assert_eq!(terminal_stop_token(), Some("console-control"));

        // Termination kind (Close): per the HandlerRoutine contract,
        // returning TRUE would terminate the process immediately, so
        // the real handler must NOT return until cleanup signals
        // completion. Invoke it on a private thread (direct call only:
        // no GenerateConsoleCtrlEvent, no broadcast, no desktop effect)
        // and prove it stays parked while the guard is alive.
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::spawn(move || {
            let reply = unsafe { console_ctrl_handler(crate::tray::CTRL_CLOSE_EVENT_ID) };
            let _ = tx.send(reply);
        });
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(
            rx.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty),
            "CTRL_CLOSE handler returned before cleanup completed"
        );
        // Guard drop signals completion first, releasing the parked
        // handler with FALSE (default handler then ends the process,
        // with cleanup already done).
        drop(guard);
        let reply = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("close handler completes after guard drop");
        assert_eq!(reply, 0);
        spawned.join().expect("close handler thread");
        reset_terminal_stop_for_test();
    }

    #[test]
    fn icons_build_headless() {
        for size in crate::tray::TRAY_ICON_SIZES {
            for ordinal in [None, Some(1), Some(12)] {
                let (normal, warning) = icon_pair(size, ordinal).expect("icon pair builds");
                for icon in [normal, warning] {
                    assert!(!icon.is_null());
                    unsafe {
                        assert_ne!(
                            windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon(icon),
                            0
                        );
                    }
                }
            }
        }
    }
}
