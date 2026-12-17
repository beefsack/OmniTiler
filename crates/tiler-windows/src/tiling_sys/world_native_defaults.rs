#![forbid(unsafe_code)]
//! FFI default lanes for the world actuator seam: every `real_*` call site
//! behind [`NativePrimitives`](super::NativePrimitives) plus its `Default`
//! wiring. Bodies are the production call sites verbatim; tests override
//! individual `NativePrimitives` pointers instead of these functions.

use super::super::{ObservedWindow, TokenMap};
use super::{AdmitOutcome, NativePrimitives, ObserveError, Revealed};
use crate::model::{ProcessIdentity, WindowIdentity};
use crate::native::HeldProcess;
use crate::storage::LedgerStore;
use std::path::Path;
use tiler_core::geometry::Rect;
use windows_sys::Win32::Foundation::HWND;

fn real_observe(
    hwnd: u64,
    me: &ProcessIdentity,
    fulls: &[Rect],
    tokens: &mut TokenMap,
) -> Result<ObservedWindow, ObserveError> {
    super::super::observe::observe_window(hwnd as isize as HWND, me, fulls, tokens)
        .map_err(|_| ObserveError::Unknown)
}

fn real_observe_hidden(
    hwnd: u64,
    me: &ProcessIdentity,
    fulls: &[Rect],
    tokens: &mut TokenMap,
) -> Result<ObservedWindow, ObserveError> {
    super::super::observe::observe_window_hidden_verified(hwnd as isize as HWND, me, fulls, tokens)
        .map_err(|_| ObserveError::Unknown)
}

fn real_window_pid(hwnd: u64) -> u32 {
    crate::ffi::window_pid(hwnd)
}

fn real_shell_window() -> u64 {
    crate::ffi::shell_window()
}

fn real_system_shell_path() -> Option<String> {
    crate::ffi::windows_directory()
        .map(|dir| dir.join("explorer.exe").to_string_lossy().into_owned())
}

fn real_is_visible(hwnd: u64) -> bool {
    super::super::pending_seams::live_is_visible(hwnd)
}

fn real_is_iconic(hwnd: u64) -> bool {
    super::super::pending_seams::live_is_iconic(hwnd)
}

fn real_set_outer(hwnd: u64, outer: Rect) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SWP_NOACTIVATE, SWP_NOZORDER};
    crate::ffi::set_window_pos(
        hwnd,
        outer.x,
        outer.y,
        outer.w,
        outer.h,
        SWP_NOACTIVATE | SWP_NOZORDER,
    )
}

fn real_foreground() -> u64 {
    crate::ffi::foreground_window()
}

fn real_focus(hwnd: u64) -> bool {
    crate::ffi::set_foreground_window(hwnd)
}

fn real_member_tag(hwnd: u64) -> Option<String> {
    super::super::pending_seams::live_member_tag(hwnd)
}

/// Non-consuming pending guard over *promoted* owner queue edges.
/// Location edges delivered on the dedicated pump thread stay in a
/// private stash invisible here until an outer owner pump/drain
/// boundary promotes them, so the owner's own `SetWindowPos` location
/// echo can never abort sibling writes mid-batch (the historical
/// same-thread delivery property). Once promoted, this probe still
/// only peeks: it consumes nothing. A latched terminal stop (session
/// end / quit / console) blocks identically: staged callbacks known
/// after the signal must not send fresh native writes, so the batch
/// defers (and the exiting loop abandons it) instead of writing.
fn real_hook_pending() -> bool {
    crate::tray::apply_write_blocked(
        super::super::hook_edges_pending(),
        crate::tray_sys::terminal_stop_requested(),
    )
}

fn real_read_cursor() -> Option<(i32, i32)> {
    crate::ffi::cursor_pos()
}

fn real_warp_cursor(x: i32, y: i32) -> bool {
    crate::ffi::set_cursor_pos(x, y)
}

fn real_dpi(hwnd: u64) -> Option<u32> {
    let dpi = crate::ffi::dpi_for_window(hwnd);
    (dpi != 0).then_some(dpi)
}

fn real_process_identity(hwnd: u64) -> Option<ProcessIdentity> {
    let pid = crate::ffi::window_pid(hwnd);
    if pid == 0 {
        return None;
    }
    let held = HeldProcess::open(pid).ok()?;
    let ident = held.identity().ok()?;
    (ident.pid == pid).then_some(ident)
}

fn real_read_topmost(hwnd: u64) -> Option<bool> {
    super::super::workspace_mode::read_topmost_now(hwnd)
}

fn real_set_topmost(hwnd: u64, top: bool) -> bool {
    super::super::workspace_mode::set_topmost_band(hwnd, top)
}

fn real_move_size(hwnd: u64) -> Option<bool> {
    crate::ffi::move_size_active(hwnd)
}

fn real_admit(
    hwnd: u64,
    me: &ProcessIdentity,
    expected: &ProcessIdentity,
    member_tag: &str,
    allow_project_topmost: bool,
) -> Result<WindowIdentity, AdmitOutcome> {
    use crate::product_hide::sys::ManagedAdmitError;
    match crate::product_hide::sys::admit_managed_claim_for_hide(
        hwnd,
        me,
        expected,
        member_tag,
        allow_project_topmost,
    ) {
        Ok(claim) => Ok(claim),
        Err(ManagedAdmitError::Absent) => Err(AdmitOutcome::OriginVanished),
        Err(ManagedAdmitError::Uncertain) => Err(AdmitOutcome::Uncertain),
        Err(ManagedAdmitError::WrongIdentity) => Err(AdmitOutcome::IdentityChanged),
        Err(ManagedAdmitError::Refused(_)) => Err(AdmitOutcome::Refused),
    }
}

fn real_hide_claim(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    dir: &Path,
    sink: Option<&mut crate::product_hide::sys::VisibilityPostTrace>,
) -> Result<WindowIdentity, String> {
    use crate::product_hide::sys::VisibilityMode;
    crate::product_hide::sys::hide_managed_claim_with_mode_traced(
        store,
        owner,
        claim,
        dir,
        VisibilityMode::PumpedShowAsync,
        sink,
    )
    .map_err(|e| e.to_string())
}

fn real_reveal_claim(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    minimized: bool,
    sink: Option<&mut crate::product_hide::sys::VisibilityPostTrace>,
) -> Result<Revealed, String> {
    use crate::product_hide::sys::VisibilityMode;
    match crate::product_hide::sys::reveal_product_claim_to_with_mode_traced(
        store,
        owner,
        claim,
        minimized,
        VisibilityMode::PumpedShowAsync,
        sink,
    )
    .map_err(|e| e.to_string())?
    {
        crate::product_hide::ProductTeardown::Retired => Ok(Revealed::Retired),
        _ => Ok(Revealed::Shown),
    }
}

fn real_hide_claim_nonactivating(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    dir: &Path,
    sink: Option<&mut crate::product_hide::sys::VisibilityPostTrace>,
) -> Result<WindowIdentity, String> {
    crate::product_hide::sys::hide_managed_claim_nonactivating_traced(
        store, owner, claim, dir, sink,
    )
    .map_err(|e| e.to_string())
}

fn real_reveal_claim_nonactivating(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    minimized: bool,
    sink: Option<&mut crate::product_hide::sys::VisibilityPostTrace>,
) -> Result<Revealed, String> {
    match crate::product_hide::sys::reveal_product_claim_to_nonactivating_traced(
        store, owner, claim, minimized, sink,
    )
    .map_err(|e| e.to_string())?
    {
        crate::product_hide::ProductTeardown::Retired => Ok(Revealed::Retired),
        _ => Ok(Revealed::Shown),
    }
}

impl Default for NativePrimitives {
    fn default() -> Self {
        Self {
            observe: real_observe,
            window_pid: real_window_pid,
            shell_window: real_shell_window,
            system_shell_path: real_system_shell_path,
            is_visible: real_is_visible,
            is_iconic: real_is_iconic,
            set_outer: real_set_outer,
            foreground: real_foreground,
            focus: real_focus,
            member_tag: real_member_tag,
            hook_pending: real_hook_pending,
            read_cursor: real_read_cursor,
            warp_cursor: real_warp_cursor,
            dpi: real_dpi,
            process_identity: real_process_identity,
            read_topmost: real_read_topmost,
            set_topmost: real_set_topmost,
            admit: real_admit,
            hide_claim: real_hide_claim,
            reveal_claim: real_reveal_claim,
            hide_claim_na: real_hide_claim_nonactivating,
            reveal_claim_na: real_reveal_claim_nonactivating,
            move_size: real_move_size,
            observe_hidden: real_observe_hidden,
        }
    }
}
