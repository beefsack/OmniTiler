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
    super::super::observe::observe_window(
        hwnd as isize as HWND,
        me,
        fulls,
        tokens,
        super::super::trace::ObserveSite::ApplyPrim,
    )
    .map_err(|_| ObserveError::Unknown)
}

fn real_observe_hidden(
    hwnd: u64,
    me: &ProcessIdentity,
    fulls: &[Rect],
    tokens: &mut TokenMap,
) -> Result<ObservedWindow, ObserveError> {
    super::super::observe::observe_window_hidden_verified(
        hwnd as isize as HWND,
        me,
        fulls,
        tokens,
        super::super::trace::ObserveSite::ApplyPrimHidden,
    )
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

/// Map one typed product teardown onto the [`Revealed`] lane vocabulary.
/// A verified still-visible marked claim reports typed
/// `ProductTeardown::Uncertain` with no post: it must never read as
/// `Shown` (the queued hide may yet land), so it surfaces on the lane's
/// existing `uncertain:` error vocabulary, which the actuator settles as
/// an ambiguous hold that keeps the claim. Exhaustive on purpose: a new
/// teardown variant refuses to compile until it is classified here.
fn map_revealed(teardown: crate::product_hide::ProductTeardown) -> Result<Revealed, String> {
    use crate::product_hide::ProductTeardown;
    match teardown {
        ProductTeardown::Retired => Ok(Revealed::Retired),
        ProductTeardown::Uncertain => {
            Err("uncertain: reveal marked claim still visible".to_owned())
        }
        ProductTeardown::Revealed | ProductTeardown::AlreadyVisible => Ok(Revealed::Shown),
    }
}

fn real_reveal_claim(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    minimized: bool,
    sink: Option<&mut crate::product_hide::sys::VisibilityPostTrace>,
) -> Result<Revealed, String> {
    use crate::product_hide::sys::VisibilityMode;
    map_revealed(
        crate::product_hide::sys::reveal_product_claim_to_with_mode_traced(
            store,
            owner,
            claim,
            minimized,
            VisibilityMode::PumpedShowAsync,
            sink,
        )
        .map_err(|e| e.to_string())?,
    )
}

fn real_batch_hide_claims(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    requests: &[crate::product_hide::sys::BatchHideRequest],
    ctx: crate::product_hide::sys::BatchHideContext<'_>,
) -> Vec<crate::product_hide::sys::BatchHideOutcome> {
    crate::product_hide::sys::hide_claims_batch(store, owner, requests, ctx)
}
fn real_batch_reveal_claims(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    requests: &[crate::product_hide::sys::BatchRevealRequest],
    ctx: crate::product_hide::sys::BatchRevealContext<'_>,
) -> Vec<crate::product_hide::sys::BatchRevealOutcome> {
    crate::product_hide::sys::reveal_claims_batch(store, owner, requests, ctx)
}
fn real_reveal_claim_nonactivating(
    store: &LedgerStore,
    owner: &ProcessIdentity,
    claim: &WindowIdentity,
    minimized: bool,
    sink: Option<&mut crate::product_hide::sys::VisibilityPostTrace>,
) -> Result<Revealed, String> {
    map_revealed(
        crate::product_hide::sys::reveal_product_claim_to_nonactivating_traced(
            store, owner, claim, minimized, sink,
        )
        .map_err(|e| e.to_string())?,
    )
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
            reveal_claim_na: real_reveal_claim_nonactivating,
            batch_hide_claims: real_batch_hide_claims,
            batch_reveal_claims: real_batch_reveal_claims,
            move_size: real_move_size,
            observe_hidden: real_observe_hidden,
        }
    }
}

#[cfg(test)]
mod reveal_mapping_tests {
    use super::*;
    use crate::model::{
        LEDGER_SCHEMA_VERSION, ProcessIdentity, RecoveryLedger, WindowClaimKind, WindowIdentity,
        WindowShowState,
    };
    use crate::product_hide::sys::fake::{FakeWindow, unregister_all};

    const TAG: &str = "abcdef0123456789";

    fn owner() -> ProcessIdentity {
        ProcessIdentity {
            pid: 999,
            process_creation: "owner-creation".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\owner.exe".to_owned(),
        }
    }

    fn target() -> ProcessIdentity {
        ProcessIdentity {
            pid: 4242,
            process_creation: "proc-creation".to_owned(),
            user_sid: "S-1-5-21-1000".to_owned(),
            session_id: 1,
            exe_path: "C:\\Apps\\app.exe".to_owned(),
        }
    }

    fn claim(hwnd: u64, marked: bool) -> WindowIdentity {
        WindowIdentity {
            hwnd,
            process: target(),
            tag: TAG.to_owned(),
            kind: WindowClaimKind::Product,
            show: WindowShowState::default(),
            hide_uncertain: marked,
        }
    }

    fn register(hwnd: u64, visible: bool, alive: bool) {
        crate::product_hide::sys::fake::register(
            hwnd,
            FakeWindow {
                pid: 4242,
                process: target(),
                nonce: Some(TAG.to_owned()),
                member_tag: Some("member-tag-1".to_owned()),
                visible,
                iconic: false,
                maximized: false,
                alive,
                post_ok: true,
                defer: false,
            },
        );
    }

    #[test]
    fn marked_still_visible_maps_uncertain_in_both_modes() {
        let owner = owner();
        let marked = claim(8101, true);
        let unmarked = claim(8102, false);
        let gone = claim(8103, false);
        let dir = std::env::temp_dir().join(format!("omnitiler-reveal-map-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let store = LedgerStore::open(&dir).expect("store open");
        store
            .commit(&RecoveryLedger {
                v: LEDGER_SCHEMA_VERSION,
                owner: owner.clone(),
                windows: vec![marked.clone(), unmarked.clone(), gone.clone()],
                mouse_snap: None,
            })
            .expect("seed ledger");
        register(8101, true, true);
        register(8102, true, true);
        register(8103, true, false);

        for reveal in [real_reveal_claim, real_reveal_claim_nonactivating] {
            let mapped = reveal(&store, &owner, &marked, false, None);
            assert!(
                matches!(
                    &mapped,
                    Err(message) if message.as_str() == "uncertain: reveal marked claim still visible"
                ),
                "typed Uncertain never reads as Shown in either mode"
            );
            register(8102, true, true);
            assert_eq!(
                reveal(&store, &owner, &unmarked, false, None),
                Ok(Revealed::Shown),
                "an unmarked already-visible claim still shows in either mode"
            );
        }
        assert_eq!(
            real_reveal_claim(&store, &owner, &gone, false, None),
            Ok(Revealed::Retired),
            "a destroyed claim still retires"
        );
        let committed = store.committed().expect("committed").expect("ledger");
        assert!(
            committed.windows.iter().any(|w| w.hwnd == 8101),
            "the marked note survives both uncertain reveals"
        );
        unregister_all();
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
