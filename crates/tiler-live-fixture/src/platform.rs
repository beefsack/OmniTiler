//! Minimal platform-extension entry points.
//!
//! The portable core covers geometry, hints, modes, decorations and
//! description. Host-specific creation options live here as small,
//! explicitly gated helpers. The pattern for a future Windows or macOS action
//! is: add one `action_*` function plus one capability flag, report
//! unsupported everywhere else, no plugin framework.
//!
//! Shipped example: creation-only X11 `_NET_WM_WINDOW_TYPE`
//! normal/dialog/utility/splash. It exercises tiler classification and automatic
//! float paths without scripts or access to foreign windows. Runtime changes
//! to this creation-only value are reported as unsupported, never applied by
//! recreating the window.
//!
//! The same creation-only pattern covers X11 `override_redirect`: unmanaged
//! windows for negative-path tests. Runtime changes are reported as
//! unsupported everywhere.
//!
//! The runtime counterpart is `pause_ui`: Windows only, it blocks the
//! fixture UI thread after queueing the acknowledgement to its IO thread,
//! so a caller can overlap known daemon control with an unresponsive
//! window while transport threads stay alive and queue requests for
//! resumption. Two bands are accepted: the short 200..=500 ms overlap
//! probe and the hard-capped long 3000..=10000 ms band that forces a 2 s
//! hide timeout; the gap between them is rejected. The fixture stamps
//! actual start/end evidence around the sleep itself. Everywhere else it
//! is refused and nothing pauses.
//!
//! `set_modal` is the Wayland counterpart: runtime modal hints via the
//! staging `xdg_wm_dialog_v1` protocol (the Linux-only `dialog_wayland`
//! module). Linux/X11, Windows and macOS refuse with the typed
//! unsupported error, as does a Wayland compositor that never advertises
//! the global.

#[cfg(target_os = "linux")]
use crate::protocol::X11WindowType;

/// Extension action names accepted by [`action_supported`].
pub const EXTENSION_ACTIONS: &[&str] = &[
    "x11_window_type",
    "x11_override_redirect",
    "pause_ui",
    "set_modal",
];

/// Actions supported on a live backend, derived from [`EXTENSION_ACTIONS`].
/// Future Windows/macOS actions extend the catalog, not the call pattern.
pub fn supported_actions(backend: &str) -> Vec<&'static str> {
    EXTENSION_ACTIONS
        .iter()
        .copied()
        .filter(|action| action_supported(action, backend))
        .collect()
}

/// Whether a named extension action applies to a live backend. Unknown
/// actions are unsupported by definition, which keeps future Windows/macOS
/// additions additive.
pub fn action_supported(action: &str, backend: &str) -> bool {
    match action {
        "x11_window_type" => backend == "x11",
        "x11_override_redirect" => backend == "x11",
        "pause_ui" => backend == "windows",
        "set_modal" => backend == "wayland",
        _ => false,
    }
}

/// Typed refusal of a `set_modal` request. The server turns the detail
/// into the per-window `modal` field outcome; platform and missing-global
/// refusals are distinct variants so callers never string-match. Safe on
/// every platform: the live Linux manager returns these, every other
/// backend refuses with `UnsupportedPlatform` without touching native code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModalError {
    /// This backend cannot express modal dialogs at all: Linux/X11,
    /// Windows, macOS, or a window with no Wayland toplevel/display.
    UnsupportedPlatform,
    /// Wayland backend, but the compositor has not advertised
    /// `xdg_wm_dialog_v1` (yet, or at all), or the binding was removed.
    #[cfg(any(target_os = "linux", test))]
    NoGlobal,
}

impl ModalError {
    /// Human-readable detail carried by the `modal` field outcome.
    pub fn detail(&self) -> String {
        match self {
            ModalError::UnsupportedPlatform => {
                "set_modal is only supported on the Wayland backend (xdg_wm_dialog_v1)".to_string()
            }
            #[cfg(any(target_os = "linux", test))]
            ModalError::NoGlobal => {
                "xdg_wm_dialog_v1 global is not available from the compositor".to_string()
            }
        }
    }
}

impl std::fmt::Display for ModalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.detail())
    }
}

impl std::error::Error for ModalError {}

/// What one `set_modal` call must do, given the stored modal flag
/// (`None` = no dialog object exists for the window yet). Pure and
/// platform-independent so the idempotence table is testable offline:
/// repeating the current state is always `Noop`, and `false` with no
/// dialog object creates nothing.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalAction {
    CreateAndSetModal,
    SetModal,
    UnsetModal,
    Noop,
}

/// Decide the native action for one `set_modal` request.
#[cfg(any(target_os = "linux", test))]
pub fn modal_action(existing: Option<bool>, want: bool) -> ModalAction {
    match (existing, want) {
        (None, true) => ModalAction::CreateAndSetModal,
        (Some(false), true) => ModalAction::SetModal,
        (Some(true), false) => ModalAction::UnsetModal,
        _ => ModalAction::Noop,
    }
}

/// Map the portable creation type to the winit X11 window type.
///
/// Only `Normal`, `Dialog`, `Utility` and `Splash` are exposed: they are useful
/// classification/automatic-float witnesses. Everything else stays out of
/// scope for this dev helper.
#[cfg(target_os = "linux")]
pub fn winit_x11_types(kind: X11WindowType) -> Vec<winit::platform::x11::WindowType> {
    use winit::platform::x11::WindowType;
    vec![match kind {
        X11WindowType::Normal => WindowType::Normal,
        X11WindowType::Dialog => WindowType::Dialog,
        X11WindowType::Utility => WindowType::Utility,
        X11WindowType::Splash => WindowType::Splash,
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn x11_type_is_gated_to_x11() {
        assert!(action_supported("x11_window_type", "x11"));
        assert!(!action_supported("x11_window_type", "wayland"));
        assert!(!action_supported("x11_window_type", "windows"));
        assert!(action_supported("x11_override_redirect", "x11"));
        assert!(!action_supported("x11_override_redirect", "wayland"));
        assert!(!action_supported("future_action", "x11"));
    }

    #[test]
    fn catalog_matches_gating() {
        assert_eq!(
            supported_actions("x11"),
            vec!["x11_window_type", "x11_override_redirect"]
        );
        assert_eq!(supported_actions("windows"), vec!["pause_ui"]);
        assert_eq!(supported_actions("wayland"), vec!["set_modal"]);
    }

    #[test]
    fn modal_action_table_is_idempotent() {
        // First true creates the one dialog object; repeats are no-ops.
        assert_eq!(modal_action(None, true), ModalAction::CreateAndSetModal);
        assert_eq!(modal_action(Some(true), true), ModalAction::Noop);
        assert_eq!(modal_action(Some(false), true), ModalAction::SetModal);
        // False unsets an existing dialog but never creates one.
        assert_eq!(modal_action(Some(true), false), ModalAction::UnsetModal);
        assert_eq!(modal_action(Some(false), false), ModalAction::Noop);
        assert_eq!(modal_action(None, false), ModalAction::Noop);
    }

    #[test]
    fn modal_error_details_are_typed_and_distinct() {
        let platform = ModalError::UnsupportedPlatform.detail();
        let no_global = ModalError::NoGlobal.detail();
        assert!(
            platform.contains("only supported on the Wayland backend"),
            "{platform}"
        );
        assert!(no_global.contains("xdg_wm_dialog_v1 global"), "{no_global}");
        assert_ne!(platform, no_global);
        assert_ne!(ModalError::UnsupportedPlatform, ModalError::NoGlobal);
    }

    #[test]
    fn set_modal_is_gated_to_wayland() {
        assert!(action_supported("set_modal", "wayland"));
        assert!(!action_supported("set_modal", "x11"));
        assert!(!action_supported("set_modal", "windows"));
        assert!(!action_supported("set_modal", "macos"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn mapping_covers_all_creation_types() {
        use winit::platform::x11::WindowType;
        assert_eq!(
            winit_x11_types(X11WindowType::Normal),
            vec![WindowType::Normal]
        );
        assert_eq!(
            winit_x11_types(X11WindowType::Dialog),
            vec![WindowType::Dialog]
        );
        assert_eq!(
            winit_x11_types(X11WindowType::Utility),
            vec![WindowType::Utility]
        );
        assert_eq!(
            winit_x11_types(X11WindowType::Splash),
            vec![WindowType::Splash]
        );
    }
}
