#![allow(unsafe_code)]
//! macOS-only Window menu and all-Desktops integration for the live fixture.
//!
//! Sole `unsafe` owner in this crate on macOS (mirrors `pipe_win.rs` on
//! Windows). Both [`ensure_window_menu`] and [`apply_can_join_all_spaces`]
//! return a bool and never hand out raw pointers or validity obligations.
//! The latter sets and verifies public AppKit collection behavior on an
//! owned, still-hidden window before the caller shows it.
//!
//! Source-inspected need (winit 0.30.13,
//! `src/platform_impl/macos/menu.rs`): the default `menu::initialize` builds
//! the app menu only (About/Services/Hide/Quit) and calls `setMainMenu` - it
//! never calls `setWindowsMenu`. Without a `windowsMenu`, AppKit shows no
//! Window menu and synthesizes no Zoom/Fill/tile slots, so the
//! `fixture-menu-press` inventory has nothing to join. This module appends
//! one Window menu item holding a single `Zoom` slot (`performZoom:` on the
//! responder chain, i.e. the key window) to the existing main menu and
//! registers it with `setWindowsMenu`; AppKit is then expected to populate
//! the Fill, tile, and Return to Previous Size slots around it at display
//! time (not runtime-proven here; the live `fixture-menu-press` inventory
//! readback confirms what AppKit actually installed).
//!
//! Bounds: main thread only (winit owns the loop thread; the single call
//! site is window creation on that thread). Idempotent: a present
//! `windowsMenu` is left untouched and reports installed. Fail-closed: off
//! the main thread, or with no main menu yet, nothing is created and the
//! caller gets `false`. The existing main menu is preserved, never replaced;
//! no delegate, no custom frame, no other menu surface is touched.
//!
//! Dialogs: non-modal `NSPanel` dialogs are unsupported on this backend
//! and callers must fail closed rather than degrade. Locked winit 0.30.13
//! macOS creation allocates its own `WinitWindow` (`NSWindow` subclass)
//! with no panel/window-class attribute or hook (its `parent_window`
//! support only adds an ordinary child `NSWindow`), and converting that
//! live window would break its renderer/event identity; panel selectors
//! on a plain `NSWindow` would be pretending. Modal dialogs use sheets
//! ([`begin_modal_sheet`]), which present the same winit `NSWindow`.

/// Install the minimal standard Window menu if absent. Returns `true` when a
/// `windowsMenu` is present afterwards (already installed or just
/// installed), `false` when refused (off-main-thread call, or no main menu
/// to extend yet). Safe to call on every window creation: the present-menu
/// fast path is one AppKit read.
#[cfg(target_os = "macos")]
pub fn ensure_window_menu() -> bool {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSMenu, NSMenuItem};
    use objc2_foundation::NSString;

    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let app = NSApplication::sharedApplication(mtm);
    if app.windowsMenu().is_some() {
        return true;
    }
    let Some(main_menu) = app.mainMenu() else {
        return false;
    };
    // Single standard slot; AppKit is expected to fill Fill/tile/Return
    // slots around the registered windowsMenu at display time (live
    // inventory readback confirms). Nil target routes
    // `performZoom:` through the responder chain to the key window.
    // SAFETY: `initWithTitle` family on live objects with a valid marker;
    // the retained menus/items outlive this call via the menubar.
    let (window_menu, holder) = unsafe {
        use objc2::sel;
        let menu: objc2::rc::Retained<NSMenu> =
            NSMenu::initWithTitle(mtm.alloc::<NSMenu>(), &NSString::from_str("Window"));
        let zoom: objc2::rc::Retained<NSMenuItem> = NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc::<NSMenuItem>(),
            &NSString::from_str("Zoom"),
            Some(sel!(performZoom:)),
            &NSString::from_str(""),
        );
        menu.addItem(&zoom);
        let holder = NSMenuItem::new(mtm);
        holder.setSubmenu(Some(&menu));
        (menu, holder)
    };
    main_menu.addItem(&holder);
    app.setWindowsMenu(Some(&window_menu));
    app.windowsMenu().is_some()
}

/// Add `CanJoinAllSpaces` without replacing other collection behavior flags.
/// Call before first showing the owned window. Refuses if the AppKit view,
/// its window, or the requested flag readback is unavailable.
pub fn apply_can_join_all_spaces(window: &winit::window::Window) -> bool {
    use objc2_app_kit::NSWindowCollectionBehavior;

    let Some(ns_window) = ns_window_of(window) else {
        return false;
    };
    let requested = ns_window.collectionBehavior() | NSWindowCollectionBehavior::CanJoinAllSpaces;
    ns_window.setCollectionBehavior(requested);
    ns_window.collectionBehavior().contains(requested)
}

/// The live `NSWindow` behind a fixture window (retained), or `None`
/// off the main thread / without an AppKit window. Main-thread only,
/// like [`apply_can_join_all_spaces`]; the retained handle is used
/// synchronously by the caller and never stored or sent.
fn ns_window_of(
    window: &winit::window::Window,
) -> Option<objc2::rc::Retained<objc2_app_kit::NSWindow>> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSView;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    MainThreadMarker::new()?;
    let handle = window.window_handle().ok()?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return None;
    };
    // SAFETY: `ns_view` is the live `NSView` (winit's content view) of
    // the caller-owned `window`, which outlives this call by the borrow.
    let view: &NSView = unsafe { &*appkit.ns_view.as_ptr().cast::<NSView>() };
    view.window()
}

fn same_ns_window(
    a: &objc2::rc::Retained<objc2_app_kit::NSWindow>,
    b: &objc2::rc::Retained<objc2_app_kit::NSWindow>,
) -> bool {
    objc2::rc::Retained::as_ptr(a) == objc2::rc::Retained::as_ptr(b)
}

/// Begin `child` as a modal sheet of `parent` (`beginSheet:` with no
/// completion handler), keeping the child's winit renderer/event
/// identity: the sheet is the same `NSWindow` winit created, now
/// presented by AppKit attached to the parent.
///
/// Preflight (before any `beginSheet:` call, so no queued ghost sheet
/// can be created): refuses when `parent` already has an attached or
/// queued sheet (`attachedSheet()` / `sheets()` non-empty). AppKit
/// would otherwise queue a second sibling sheet behind the first,
/// presenting a dialog the fixture thinks was refused. Nested modal
/// sheets remain allowed: the parent may itself be a sheet with no
/// sheet of its own yet. Evidence for nesting is the locked
/// objc2-app-kit 0.3.2 binding docs for `NSWindow::sheets` ("does not
/// include nested/sub-sheets"), i.e. AppKit tracks sub-sheets attached
/// to a sheet window separately; this is binding-documented, not
/// runtime-proven. If a live run ever shows AppKit queueing or
/// refusing a sub-sheet instead, gate nested creation fail-closed in
/// the caller before creating the child (this helper can only refuse
/// at presentation time, after creation).
///
/// Refuses clearly, without touching AppKit, when either window is
/// unavailable, the windows are the same, or the child is already a
/// sheet. Verifies `sheetParent` reads back as `parent` afterwards.
pub fn begin_modal_sheet(
    child: &winit::window::Window,
    parent: &winit::window::Window,
) -> Result<(), String> {
    let (Some(child_ns), Some(parent_ns)) = (ns_window_of(child), ns_window_of(parent)) else {
        return Err("modal sheet refused: AppKit window unavailable (off main \
                    thread or no window)"
            .to_string());
    };
    if same_ns_window(&child_ns, &parent_ns) {
        return Err("modal sheet refused: child and parent are the same window".to_string());
    }
    if child_ns.isSheet() || child_ns.sheetParent().is_some() {
        return Err("modal sheet refused: child is already presented as a sheet".to_string());
    }
    if parent_ns.attachedSheet().is_some() || !parent_ns.sheets().is_empty() {
        return Err("modal sheet refused: parent already has an attached or \
                    queued sheet (sibling sheets are unsupported)"
            .to_string());
    }
    parent_ns.beginSheet_completionHandler(&child_ns, None);
    match child_ns.sheetParent() {
        Some(actual) if same_ns_window(&actual, &parent_ns) => Ok(()),
        _ => Err("modal sheet refused: sheetParent did not read back as the parent".to_string()),
    }
}

/// End the modal sheet `child` on `parent` (`endSheet:`). Refuses
/// without calling AppKit when the sheet is not attached to exactly
/// this parent (ending through the wrong window is an AppKit error,
/// never silently attempted). The sheet/parent relationship may
/// persist briefly while the sheet slides out, so success is the
/// verified pre-state plus the `endSheet:` call, not an immediate
/// detached readback.
pub fn end_modal_sheet(
    child: &winit::window::Window,
    parent: &winit::window::Window,
) -> Result<(), String> {
    let (Some(child_ns), Some(parent_ns)) = (ns_window_of(child), ns_window_of(parent)) else {
        return Err(
            "end modal sheet refused: AppKit window unavailable (off main \
                    thread or no window)"
                .to_string(),
        );
    };
    match child_ns.sheetParent() {
        Some(actual) if same_ns_window(&actual, &parent_ns) => {}
        _ => {
            return Err("end modal sheet refused: child is not a sheet of this parent".to_string());
        }
    }
    parent_ns.endSheet(&child_ns);
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn refuses_off_the_main_thread() {
        // Unit tests run off the main thread: the installer must fail
        // closed (no menu, `false`) rather than touch AppKit.
        assert!(
            main_thread_marker_is_absent_here(),
            "test precondition: unit tests run off the main thread"
        );
        assert!(!super::ensure_window_menu());
    }

    fn main_thread_marker_is_absent_here() -> bool {
        #[cfg(target_os = "macos")]
        {
            objc2::MainThreadMarker::new().is_none()
        }
        #[cfg(not(target_os = "macos"))]
        {
            true
        }
    }
}
