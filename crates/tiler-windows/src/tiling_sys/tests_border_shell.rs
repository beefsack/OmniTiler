#![forbid(unsafe_code)]
use crate::tiling::{ShellKind, shell_kind_of};

/// Parity with the former core shell-class predicate: the five exact
/// membership classes map to `Desktop`/`Dock`, the popup four plus the
/// product-hide-only two are border-only, and generic-XAML islands need
/// one of the six exact shell experience host basenames.
#[test]
fn desktop_and_dock_exact_bases() {
    for class in ["Progman", "WorkerW"] {
        let kind = shell_kind_of(class, "C:\\Windows\\explorer.exe");
        assert_eq!(kind, ShellKind::Desktop, "{class}");
        assert!(kind.is_membership_shell(), "{class}");
        assert!(kind.hide_excluded(), "{class}");
        assert_eq!(kind.surface_fact(), Some(true), "{class}");
        assert!(kind.border_suppressed(), "{class}");
    }
    for class in ["Shell_TrayWnd", "Shell_SecondaryTrayWnd", "DV2ControlHost"] {
        let kind = shell_kind_of(class, "C:\\Windows\\explorer.exe");
        assert_eq!(kind, ShellKind::Dock, "{class}");
        assert!(kind.is_membership_shell(), "{class}");
        assert!(kind.hide_excluded(), "{class}");
        assert_eq!(kind.surface_fact(), Some(true), "{class}");
        assert!(kind.border_suppressed(), "{class}");
    }
}

#[test]
fn popup_and_hide_only_classes_are_border_only() {
    for class in [
        "MultitaskingViewFrame",
        "TaskSwitcherWnd",
        "NotifyIconOverflowWindow",
        "Shell_Flyout",
    ] {
        let kind = shell_kind_of(class, "explorer.exe");
        assert_eq!(kind, ShellKind::Popup, "{class}");
        assert!(!kind.is_membership_shell(), "{class}: popup stays eligible");
        assert!(!kind.hide_excluded(), "{class}: popup hide gate unchanged");
        assert_eq!(kind.surface_fact(), Some(true), "{class}");
        assert!(kind.border_suppressed(), "{class}");
    }
    for class in ["MSCTFIME UI", "SystemTray_Main"] {
        let kind = shell_kind_of(class, "explorer.exe");
        assert_eq!(kind, ShellKind::HideOnly, "{class}");
        assert!(!kind.is_membership_shell(), "{class}");
        assert!(kind.hide_excluded(), "{class}");
        assert_eq!(kind.surface_fact(), Some(true), "{class}");
        assert!(kind.border_suppressed(), "{class}");
    }
    // The product-hide exclusion keeps its exact former set.
    assert!(crate::product_hide::shell_class_excluded("Shell_TrayWnd"));
    assert!(crate::product_hide::shell_class_excluded("MSCTFIME UI"));
    assert!(!crate::product_hide::shell_class_excluded(
        "MultitaskingViewFrame"
    ));
    assert!(!crate::product_hide::shell_class_excluded("Notepad"));
}

#[test]
fn xaml_islands_gated_by_six_exact_basenames() {
    let hosts = [
        "startmenuexperiencehost.exe",
        "shellexperiencehost.exe",
        "searchhost.exe",
        "searchui.exe",
        "widgets.exe",
        "textinputhost.exe",
    ];
    for class in ["Windows.UI.Core.CoreWindow", "XamlExplorerHostIslandWindow"] {
        for host in hosts {
            for path in [
                format!("C:\\Windows\\System32\\{host}"),
                format!("C:/Windows/System32/{host}"),
                format!("C:\\dir/{host}"),
            ] {
                let kind = shell_kind_of(class, &path);
                assert_eq!(kind, ShellKind::Popup, "{class} {path}");
                assert!(!kind.is_membership_shell(), "{class} {path}");
                assert_eq!(kind.surface_fact(), Some(true), "{class} {path}");
            }
        }
        // Case and separator normalization, in place.
        let upper = "C:\\WINDOWS\\System32\\STARTMENUEXPERIENCEHOST.EXE";
        assert_eq!(shell_kind_of(class, upper), ShellKind::Popup, "{class}");
        let bare = "SearchHost.EXE";
        assert_eq!(shell_kind_of(class, bare), ShellKind::Popup, "{class}");
    }
}

#[test]
fn foreign_xaml_and_explorer_browsers_stay_clear() {
    for exe in [
        "C:\\Windows\\explorer.exe",
        "C:\\Windows\\System32\\ApplicationFrameHost.exe",
        "C:\\Apps\\notepad.exe",
        "C:\\Apps\\fake-startmenuexperiencehost.exe",
        "C:\\Apps\\startmenuexperiencehost.exe.bak",
    ] {
        for class in ["Windows.UI.Core.CoreWindow", "XamlExplorerHostIslandWindow"] {
            let kind = shell_kind_of(class, exe);
            assert_eq!(kind, ShellKind::Clear, "{class} {exe}");
            assert_eq!(kind.surface_fact(), Some(false), "{class} {exe}");
            assert!(!kind.border_suppressed(), "{class} {exe}");
        }
    }
    // Explorer file browsers and ordinary classes are known non-shell.
    for (class, exe) in [
        ("CabinetWClass", "C:\\Windows\\explorer.exe"),
        ("Notepad", "notepad.exe"),
        ("#32770", "notepad.exe"),
        ("MSPaintApp", "mspaint.exe"),
    ] {
        let kind = shell_kind_of(class, exe);
        assert_eq!(kind, ShellKind::Clear, "{class}");
        assert_eq!(kind.surface_fact(), Some(false), "{class}");
        assert!(!kind.border_suppressed(), "{class}");
    }
}

#[test]
fn unreadable_class_or_xaml_identity_stays_unknown() {
    // Unreadable class (the native read's empty sentinel).
    let kind = shell_kind_of("", "C:\\Windows\\explorer.exe");
    assert_eq!(kind, ShellKind::Unknown);
    assert_eq!(
        kind.surface_fact(),
        None,
        "supported unknown, never fake false"
    );
    assert!(kind.border_suppressed(), "unknown fails closed on the ring");
    assert!(!kind.is_membership_shell());
    // Generic XAML with unreadable executable identity.
    for exe in ["", "C:\\Windows\\", "C:/"] {
        for class in ["Windows.UI.Core.CoreWindow", "XamlExplorerHostIslandWindow"] {
            let kind = shell_kind_of(class, exe);
            assert_eq!(kind, ShellKind::Unknown, "{class} exe={exe:?}");
            assert_eq!(kind.surface_fact(), None, "{class} exe={exe:?}");
            assert!(kind.border_suppressed(), "{class} exe={exe:?}");
        }
    }
}
