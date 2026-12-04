//! Tier-1 reference-WM shortcut profiles and their default bindings.
//!
//! Profile tables are intentionally static, ordered slices: a profile describes
//! what its reference environment ships, while `ConflictMode` and user
//! overrides layer on top during resolution. Advanced actions are unbound in
//! every profile; users opt into them by rebinding.

use super::actions::ActionId;
use super::chord::{Chord, KeyCode, ModifierMask};

/// Tier-1 reference environment whose default bindings seed the catalog.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ShortcutProfile {
    #[default]
    Cosmic,
    Hyprland,
    Sway,
}

impl ShortcutProfile {
    pub const ALL: [Self; 3] = [Self::Cosmic, Self::Hyprland, Self::Sway];

    /// Stable lowercase wire/config token.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cosmic => "cosmic",
            Self::Hyprland => "hyprland",
            Self::Sway => "sway",
        }
    }

    /// Human-readable profile name for settings UI.
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Cosmic => "COSMIC",
            Self::Hyprland => "Hyprland",
            Self::Sway => "Sway",
        }
    }

    /// Parse a stable lowercase wire/config token.
    pub fn parse(token: &str) -> Option<Self> {
        match token {
            "cosmic" => Some(Self::Cosmic),
            "hyprland" => Some(Self::Hyprland),
            "sway" => Some(Self::Sway),
            _ => None,
        }
    }
}

// Compact masks mirroring the `P`/`C`/`A`/`S` shorthand in the approved
// profile tables. No profile uses all four modifiers.
const P: ModifierMask = ModifierMask {
    primary: true,
    ctrl: false,
    alt: false,
    shift: false,
};
const PS: ModifierMask = ModifierMask {
    primary: true,
    ctrl: false,
    alt: false,
    shift: true,
};
const PC: ModifierMask = ModifierMask {
    primary: true,
    ctrl: true,
    alt: false,
    shift: false,
};
const PCS: ModifierMask = ModifierMask {
    primary: true,
    ctrl: true,
    alt: false,
    shift: true,
};
const PA: ModifierMask = ModifierMask {
    primary: true,
    ctrl: false,
    alt: true,
    shift: false,
};
const PAS: ModifierMask = ModifierMask {
    primary: true,
    ctrl: false,
    alt: true,
    shift: true,
};
const PCA: ModifierMask = ModifierMask {
    primary: true,
    ctrl: true,
    alt: true,
    shift: false,
};

macro_rules! chord {
    ($modifiers:expr, $key:expr) => {
        Chord {
            modifiers: $modifiers,
            key: $key,
        }
    };
}

const NO_CHORDS: &[Chord] = &[];

/// Default chords for `action` under `profile`, in table order.
///
/// Every primary action has at least one chord in every profile; every advanced
/// action is unbound. The returned slice is static and must not be mutated.
pub fn profile_defaults(profile: ShortcutProfile, action: ActionId) -> &'static [Chord] {
    match profile {
        ShortcutProfile::Cosmic => cosmic_defaults(action),
        ShortcutProfile::Hyprland => hyprland_defaults(action),
        ShortcutProfile::Sway => sway_defaults(action),
    }
}

fn cosmic_defaults(action: ActionId) -> &'static [Chord] {
    match action {
        ActionId::FocusLeft => &[chord!(P, KeyCode::KeyH), chord!(P, KeyCode::ArrowLeft)],
        ActionId::FocusDown => &[chord!(P, KeyCode::KeyJ), chord!(P, KeyCode::ArrowDown)],
        ActionId::FocusUp => &[chord!(P, KeyCode::KeyK), chord!(P, KeyCode::ArrowUp)],
        ActionId::FocusRight => &[chord!(P, KeyCode::KeyL), chord!(P, KeyCode::ArrowRight)],

        ActionId::MoveLeft => &[chord!(PS, KeyCode::KeyH), chord!(PS, KeyCode::ArrowLeft)],
        ActionId::MoveDown => &[chord!(PS, KeyCode::KeyJ), chord!(PS, KeyCode::ArrowDown)],
        ActionId::MoveUp => &[chord!(PS, KeyCode::KeyK), chord!(PS, KeyCode::ArrowUp)],
        ActionId::MoveRight => &[chord!(PS, KeyCode::KeyL), chord!(PS, KeyCode::ArrowRight)],

        ActionId::ResizeGrowLeft => &[chord!(PA, KeyCode::KeyH), chord!(PA, KeyCode::ArrowLeft)],
        ActionId::ResizeGrowDown => &[chord!(PA, KeyCode::KeyJ), chord!(PA, KeyCode::ArrowDown)],
        ActionId::ResizeGrowUp => &[chord!(PA, KeyCode::KeyK), chord!(PA, KeyCode::ArrowUp)],
        ActionId::ResizeGrowRight => &[chord!(PA, KeyCode::KeyL), chord!(PA, KeyCode::ArrowRight)],
        ActionId::ResizeShrinkLeft => {
            &[chord!(PAS, KeyCode::KeyH), chord!(PAS, KeyCode::ArrowLeft)]
        }
        ActionId::ResizeShrinkDown => {
            &[chord!(PAS, KeyCode::KeyJ), chord!(PAS, KeyCode::ArrowDown)]
        }
        ActionId::ResizeShrinkUp => &[chord!(PAS, KeyCode::KeyK), chord!(PAS, KeyCode::ArrowUp)],
        ActionId::ResizeShrinkRight => {
            &[chord!(PAS, KeyCode::KeyL), chord!(PAS, KeyCode::ArrowRight)]
        }

        ActionId::ToggleFloat => &[chord!(P, KeyCode::KeyG)],
        ActionId::ToggleSticky => &[chord!(PS, KeyCode::KeyG)],
        ActionId::ToggleMaximize => &[chord!(P, KeyCode::KeyM)],
        ActionId::ToggleFullscreen => &[chord!(P, KeyCode::F11)],
        ActionId::ToggleOrientation => &[chord!(P, KeyCode::KeyO)],
        ActionId::ToggleWorkspaceTiling => &[chord!(P, KeyCode::KeyY)],

        ActionId::WorkspaceSelect1 => &[chord!(P, KeyCode::Digit1)],
        ActionId::WorkspaceSelect2 => &[chord!(P, KeyCode::Digit2)],
        ActionId::WorkspaceSelect3 => &[chord!(P, KeyCode::Digit3)],
        ActionId::WorkspaceSelect4 => &[chord!(P, KeyCode::Digit4)],
        ActionId::WorkspaceSelect5 => &[chord!(P, KeyCode::Digit5)],
        ActionId::WorkspaceSelect6 => &[chord!(P, KeyCode::Digit6)],
        ActionId::WorkspaceSelect7 => &[chord!(P, KeyCode::Digit7)],
        ActionId::WorkspaceSelect8 => &[chord!(P, KeyCode::Digit8)],
        ActionId::WorkspaceSelect9 => &[chord!(P, KeyCode::Digit9)],
        ActionId::WorkspaceSelectTrailing => &[chord!(P, KeyCode::Digit0)],
        ActionId::WorkspaceSend1 => &[chord!(PS, KeyCode::Digit1)],
        ActionId::WorkspaceSend2 => &[chord!(PS, KeyCode::Digit2)],
        ActionId::WorkspaceSend3 => &[chord!(PS, KeyCode::Digit3)],
        ActionId::WorkspaceSend4 => &[chord!(PS, KeyCode::Digit4)],
        ActionId::WorkspaceSend5 => &[chord!(PS, KeyCode::Digit5)],
        ActionId::WorkspaceSend6 => &[chord!(PS, KeyCode::Digit6)],
        ActionId::WorkspaceSend7 => &[chord!(PS, KeyCode::Digit7)],
        ActionId::WorkspaceSend8 => &[chord!(PS, KeyCode::Digit8)],
        ActionId::WorkspaceSend9 => &[chord!(PS, KeyCode::Digit9)],
        ActionId::WorkspaceSendTrailing => &[chord!(PS, KeyCode::Digit0)],
        ActionId::WorkspacePrevious => &[chord!(PC, KeyCode::Tab)],
        ActionId::WorkspaceSelectPrev => &[
            chord!(PC, KeyCode::KeyH),
            chord!(PC, KeyCode::KeyK),
            chord!(PC, KeyCode::ArrowLeft),
            chord!(PC, KeyCode::ArrowUp),
        ],
        ActionId::WorkspaceSelectNext => &[
            chord!(PC, KeyCode::KeyJ),
            chord!(PC, KeyCode::KeyL),
            chord!(PC, KeyCode::ArrowDown),
            chord!(PC, KeyCode::ArrowRight),
        ],
        ActionId::WorkspaceSendPrev => &[
            chord!(PCS, KeyCode::KeyH),
            chord!(PCS, KeyCode::KeyK),
            chord!(PCS, KeyCode::ArrowLeft),
            chord!(PCS, KeyCode::ArrowUp),
        ],
        ActionId::WorkspaceSendNext => &[
            chord!(PCS, KeyCode::KeyJ),
            chord!(PCS, KeyCode::KeyL),
            chord!(PCS, KeyCode::ArrowDown),
            chord!(PCS, KeyCode::ArrowRight),
        ],

        ActionId::SendOutputLeft => &[chord!(PCA, KeyCode::KeyH), chord!(PCA, KeyCode::ArrowLeft)],
        ActionId::SendOutputDown => &[chord!(PCA, KeyCode::KeyJ), chord!(PCA, KeyCode::ArrowDown)],
        ActionId::SendOutputUp => &[chord!(PCA, KeyCode::KeyK), chord!(PCA, KeyCode::ArrowUp)],
        ActionId::SendOutputRight => {
            &[chord!(PCA, KeyCode::KeyL), chord!(PCA, KeyCode::ArrowRight)]
        }

        ActionId::LaunchBrowser => &[chord!(P, KeyCode::KeyB)],
        ActionId::LaunchTerminal => &[chord!(P, KeyCode::KeyT)],

        ActionId::WorkspaceStay1
        | ActionId::WorkspaceStay2
        | ActionId::WorkspaceStay3
        | ActionId::WorkspaceStay4
        | ActionId::WorkspaceStay5
        | ActionId::WorkspaceStay6
        | ActionId::WorkspaceStay7
        | ActionId::WorkspaceStay8
        | ActionId::WorkspaceStay9
        | ActionId::WorkspaceStayTrailing
        | ActionId::WorkspaceStayPrev
        | ActionId::WorkspaceStayNext
        | ActionId::SendOutputLeftStay
        | ActionId::SendOutputDownStay
        | ActionId::SendOutputUpStay
        | ActionId::SendOutputRightStay
        | ActionId::MigrateWorkspaceLeft
        | ActionId::MigrateWorkspaceDown
        | ActionId::MigrateWorkspaceUp
        | ActionId::MigrateWorkspaceRight => NO_CHORDS,
    }
}

fn hyprland_defaults(action: ActionId) -> &'static [Chord] {
    match action {
        ActionId::FocusLeft => &[chord!(P, KeyCode::ArrowLeft)],
        ActionId::FocusDown => &[chord!(P, KeyCode::ArrowDown)],
        ActionId::FocusUp => &[chord!(P, KeyCode::ArrowUp)],
        ActionId::FocusRight => &[chord!(P, KeyCode::ArrowRight)],

        ActionId::MoveLeft => &[chord!(PS, KeyCode::ArrowLeft)],
        ActionId::MoveDown => &[chord!(PS, KeyCode::ArrowDown)],
        ActionId::MoveUp => &[chord!(PS, KeyCode::ArrowUp)],
        ActionId::MoveRight => &[chord!(PS, KeyCode::ArrowRight)],

        ActionId::ResizeGrowLeft => &[chord!(PA, KeyCode::ArrowLeft)],
        ActionId::ResizeGrowDown => &[chord!(PA, KeyCode::ArrowDown)],
        ActionId::ResizeGrowUp => &[chord!(PA, KeyCode::ArrowUp)],
        ActionId::ResizeGrowRight => &[chord!(PA, KeyCode::ArrowRight)],
        ActionId::ResizeShrinkLeft => &[chord!(PAS, KeyCode::ArrowLeft)],
        ActionId::ResizeShrinkDown => &[chord!(PAS, KeyCode::ArrowDown)],
        ActionId::ResizeShrinkUp => &[chord!(PAS, KeyCode::ArrowUp)],
        ActionId::ResizeShrinkRight => &[chord!(PAS, KeyCode::ArrowRight)],

        ActionId::ToggleFloat => &[chord!(P, KeyCode::KeyV)],
        ActionId::ToggleSticky => &[chord!(PS, KeyCode::KeyV)],
        ActionId::ToggleMaximize => &[chord!(PS, KeyCode::KeyF)],
        ActionId::ToggleFullscreen => &[chord!(P, KeyCode::KeyF)],
        ActionId::ToggleOrientation => &[chord!(P, KeyCode::KeyJ)],
        ActionId::ToggleWorkspaceTiling => &[chord!(P, KeyCode::KeyY)],

        ActionId::WorkspaceSelect1 => &[chord!(P, KeyCode::Digit1)],
        ActionId::WorkspaceSelect2 => &[chord!(P, KeyCode::Digit2)],
        ActionId::WorkspaceSelect3 => &[chord!(P, KeyCode::Digit3)],
        ActionId::WorkspaceSelect4 => &[chord!(P, KeyCode::Digit4)],
        ActionId::WorkspaceSelect5 => &[chord!(P, KeyCode::Digit5)],
        ActionId::WorkspaceSelect6 => &[chord!(P, KeyCode::Digit6)],
        ActionId::WorkspaceSelect7 => &[chord!(P, KeyCode::Digit7)],
        ActionId::WorkspaceSelect8 => &[chord!(P, KeyCode::Digit8)],
        ActionId::WorkspaceSelect9 => &[chord!(P, KeyCode::Digit9)],
        ActionId::WorkspaceSelectTrailing => &[chord!(P, KeyCode::Digit0)],
        ActionId::WorkspaceSend1 => &[chord!(PS, KeyCode::Digit1)],
        ActionId::WorkspaceSend2 => &[chord!(PS, KeyCode::Digit2)],
        ActionId::WorkspaceSend3 => &[chord!(PS, KeyCode::Digit3)],
        ActionId::WorkspaceSend4 => &[chord!(PS, KeyCode::Digit4)],
        ActionId::WorkspaceSend5 => &[chord!(PS, KeyCode::Digit5)],
        ActionId::WorkspaceSend6 => &[chord!(PS, KeyCode::Digit6)],
        ActionId::WorkspaceSend7 => &[chord!(PS, KeyCode::Digit7)],
        ActionId::WorkspaceSend8 => &[chord!(PS, KeyCode::Digit8)],
        ActionId::WorkspaceSend9 => &[chord!(PS, KeyCode::Digit9)],
        ActionId::WorkspaceSendTrailing => &[chord!(PS, KeyCode::Digit0)],
        ActionId::WorkspacePrevious => &[chord!(PC, KeyCode::Tab)],
        ActionId::WorkspaceSelectPrev => {
            &[chord!(PC, KeyCode::ArrowLeft), chord!(PC, KeyCode::ArrowUp)]
        }
        ActionId::WorkspaceSelectNext => &[
            chord!(PC, KeyCode::ArrowDown),
            chord!(PC, KeyCode::ArrowRight),
        ],
        ActionId::WorkspaceSendPrev => &[
            chord!(PCS, KeyCode::ArrowLeft),
            chord!(PCS, KeyCode::ArrowUp),
        ],
        ActionId::WorkspaceSendNext => &[
            chord!(PCS, KeyCode::ArrowDown),
            chord!(PCS, KeyCode::ArrowRight),
        ],

        ActionId::SendOutputLeft => &[chord!(PCA, KeyCode::ArrowLeft)],
        ActionId::SendOutputDown => &[chord!(PCA, KeyCode::ArrowDown)],
        ActionId::SendOutputUp => &[chord!(PCA, KeyCode::ArrowUp)],
        ActionId::SendOutputRight => &[chord!(PCA, KeyCode::ArrowRight)],

        ActionId::LaunchBrowser => &[chord!(P, KeyCode::KeyB)],
        ActionId::LaunchTerminal => &[chord!(P, KeyCode::KeyQ)],

        ActionId::WorkspaceStay1
        | ActionId::WorkspaceStay2
        | ActionId::WorkspaceStay3
        | ActionId::WorkspaceStay4
        | ActionId::WorkspaceStay5
        | ActionId::WorkspaceStay6
        | ActionId::WorkspaceStay7
        | ActionId::WorkspaceStay8
        | ActionId::WorkspaceStay9
        | ActionId::WorkspaceStayTrailing
        | ActionId::WorkspaceStayPrev
        | ActionId::WorkspaceStayNext
        | ActionId::SendOutputLeftStay
        | ActionId::SendOutputDownStay
        | ActionId::SendOutputUpStay
        | ActionId::SendOutputRightStay
        | ActionId::MigrateWorkspaceLeft
        | ActionId::MigrateWorkspaceDown
        | ActionId::MigrateWorkspaceUp
        | ActionId::MigrateWorkspaceRight => NO_CHORDS,
    }
}

fn sway_defaults(action: ActionId) -> &'static [Chord] {
    match action {
        ActionId::FocusLeft => &[chord!(P, KeyCode::KeyH), chord!(P, KeyCode::ArrowLeft)],
        ActionId::FocusDown => &[chord!(P, KeyCode::KeyJ), chord!(P, KeyCode::ArrowDown)],
        ActionId::FocusUp => &[chord!(P, KeyCode::KeyK), chord!(P, KeyCode::ArrowUp)],
        ActionId::FocusRight => &[chord!(P, KeyCode::KeyL), chord!(P, KeyCode::ArrowRight)],

        ActionId::MoveLeft => &[chord!(PS, KeyCode::KeyH), chord!(PS, KeyCode::ArrowLeft)],
        ActionId::MoveDown => &[chord!(PS, KeyCode::KeyJ), chord!(PS, KeyCode::ArrowDown)],
        ActionId::MoveUp => &[chord!(PS, KeyCode::KeyK), chord!(PS, KeyCode::ArrowUp)],
        ActionId::MoveRight => &[chord!(PS, KeyCode::KeyL), chord!(PS, KeyCode::ArrowRight)],

        ActionId::ResizeGrowLeft => &[chord!(PA, KeyCode::KeyH), chord!(PA, KeyCode::ArrowLeft)],
        ActionId::ResizeGrowDown => &[chord!(PA, KeyCode::KeyJ), chord!(PA, KeyCode::ArrowDown)],
        ActionId::ResizeGrowUp => &[chord!(PA, KeyCode::KeyK), chord!(PA, KeyCode::ArrowUp)],
        ActionId::ResizeGrowRight => &[chord!(PA, KeyCode::KeyL), chord!(PA, KeyCode::ArrowRight)],
        ActionId::ResizeShrinkLeft => {
            &[chord!(PAS, KeyCode::KeyH), chord!(PAS, KeyCode::ArrowLeft)]
        }
        ActionId::ResizeShrinkDown => {
            &[chord!(PAS, KeyCode::KeyJ), chord!(PAS, KeyCode::ArrowDown)]
        }
        ActionId::ResizeShrinkUp => &[chord!(PAS, KeyCode::KeyK), chord!(PAS, KeyCode::ArrowUp)],
        ActionId::ResizeShrinkRight => {
            &[chord!(PAS, KeyCode::KeyL), chord!(PAS, KeyCode::ArrowRight)]
        }

        ActionId::ToggleFloat => &[chord!(PS, KeyCode::Space)],
        ActionId::ToggleSticky => &[chord!(PS, KeyCode::KeyG)],
        ActionId::ToggleMaximize => &[chord!(P, KeyCode::KeyM)],
        ActionId::ToggleFullscreen => &[chord!(P, KeyCode::KeyF)],
        ActionId::ToggleOrientation => &[chord!(P, KeyCode::KeyE)],
        ActionId::ToggleWorkspaceTiling => &[chord!(P, KeyCode::KeyY)],

        ActionId::WorkspaceSelect1 => &[chord!(P, KeyCode::Digit1)],
        ActionId::WorkspaceSelect2 => &[chord!(P, KeyCode::Digit2)],
        ActionId::WorkspaceSelect3 => &[chord!(P, KeyCode::Digit3)],
        ActionId::WorkspaceSelect4 => &[chord!(P, KeyCode::Digit4)],
        ActionId::WorkspaceSelect5 => &[chord!(P, KeyCode::Digit5)],
        ActionId::WorkspaceSelect6 => &[chord!(P, KeyCode::Digit6)],
        ActionId::WorkspaceSelect7 => &[chord!(P, KeyCode::Digit7)],
        ActionId::WorkspaceSelect8 => &[chord!(P, KeyCode::Digit8)],
        ActionId::WorkspaceSelect9 => &[chord!(P, KeyCode::Digit9)],
        ActionId::WorkspaceSelectTrailing => &[chord!(P, KeyCode::Digit0)],
        ActionId::WorkspaceSend1 => &[chord!(PS, KeyCode::Digit1)],
        ActionId::WorkspaceSend2 => &[chord!(PS, KeyCode::Digit2)],
        ActionId::WorkspaceSend3 => &[chord!(PS, KeyCode::Digit3)],
        ActionId::WorkspaceSend4 => &[chord!(PS, KeyCode::Digit4)],
        ActionId::WorkspaceSend5 => &[chord!(PS, KeyCode::Digit5)],
        ActionId::WorkspaceSend6 => &[chord!(PS, KeyCode::Digit6)],
        ActionId::WorkspaceSend7 => &[chord!(PS, KeyCode::Digit7)],
        ActionId::WorkspaceSend8 => &[chord!(PS, KeyCode::Digit8)],
        ActionId::WorkspaceSend9 => &[chord!(PS, KeyCode::Digit9)],
        ActionId::WorkspaceSendTrailing => &[chord!(PS, KeyCode::Digit0)],
        ActionId::WorkspacePrevious => &[chord!(PC, KeyCode::Tab)],
        ActionId::WorkspaceSelectPrev => &[
            chord!(PC, KeyCode::KeyH),
            chord!(PC, KeyCode::KeyK),
            chord!(PC, KeyCode::ArrowLeft),
            chord!(PC, KeyCode::ArrowUp),
        ],
        ActionId::WorkspaceSelectNext => &[
            chord!(PC, KeyCode::KeyJ),
            chord!(PC, KeyCode::KeyL),
            chord!(PC, KeyCode::ArrowDown),
            chord!(PC, KeyCode::ArrowRight),
        ],
        ActionId::WorkspaceSendPrev => &[
            chord!(PCS, KeyCode::KeyH),
            chord!(PCS, KeyCode::KeyK),
            chord!(PCS, KeyCode::ArrowLeft),
            chord!(PCS, KeyCode::ArrowUp),
        ],
        ActionId::WorkspaceSendNext => &[
            chord!(PCS, KeyCode::KeyJ),
            chord!(PCS, KeyCode::KeyL),
            chord!(PCS, KeyCode::ArrowDown),
            chord!(PCS, KeyCode::ArrowRight),
        ],

        ActionId::SendOutputLeft => &[chord!(PCA, KeyCode::KeyH), chord!(PCA, KeyCode::ArrowLeft)],
        ActionId::SendOutputDown => &[chord!(PCA, KeyCode::KeyJ), chord!(PCA, KeyCode::ArrowDown)],
        ActionId::SendOutputUp => &[chord!(PCA, KeyCode::KeyK), chord!(PCA, KeyCode::ArrowUp)],
        ActionId::SendOutputRight => {
            &[chord!(PCA, KeyCode::KeyL), chord!(PCA, KeyCode::ArrowRight)]
        }

        ActionId::LaunchBrowser => &[chord!(P, KeyCode::KeyB)],
        ActionId::LaunchTerminal => &[chord!(P, KeyCode::Return)],

        ActionId::WorkspaceStay1
        | ActionId::WorkspaceStay2
        | ActionId::WorkspaceStay3
        | ActionId::WorkspaceStay4
        | ActionId::WorkspaceStay5
        | ActionId::WorkspaceStay6
        | ActionId::WorkspaceStay7
        | ActionId::WorkspaceStay8
        | ActionId::WorkspaceStay9
        | ActionId::WorkspaceStayTrailing
        | ActionId::WorkspaceStayPrev
        | ActionId::WorkspaceStayNext
        | ActionId::SendOutputLeftStay
        | ActionId::SendOutputDownStay
        | ActionId::SendOutputUpStay
        | ActionId::SendOutputRightStay
        | ActionId::MigrateWorkspaceLeft
        | ActionId::MigrateWorkspaceDown
        | ActionId::MigrateWorkspaceUp
        | ActionId::MigrateWorkspaceRight => NO_CHORDS,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn assert_chords(profile: ShortcutProfile, action: ActionId, expected: &[Chord]) {
        assert_eq!(
            profile_defaults(profile, action),
            expected,
            "{profile:?} {action:?}"
        );
    }

    #[test]
    fn profile_tokens_and_display_names_are_stable() {
        assert_eq!(ShortcutProfile::default(), ShortcutProfile::Cosmic);
        assert_eq!(ShortcutProfile::Cosmic.as_str(), "cosmic");
        assert_eq!(ShortcutProfile::Hyprland.as_str(), "hyprland");
        assert_eq!(ShortcutProfile::Sway.as_str(), "sway");
        assert_eq!(ShortcutProfile::Cosmic.display_name(), "COSMIC");
        assert_eq!(ShortcutProfile::Hyprland.display_name(), "Hyprland");
        assert_eq!(ShortcutProfile::Sway.display_name(), "Sway");

        for profile in ShortcutProfile::ALL {
            assert_eq!(ShortcutProfile::parse(profile.as_str()), Some(profile));
        }

        assert_eq!(ShortcutProfile::parse("Sway"), None);
        assert_eq!(ShortcutProfile::parse("i3"), None);
        assert_eq!(ShortcutProfile::parse("i3-sway"), None);
    }

    #[test]
    fn action_metadata_and_tokens_round_trip() {
        let mut tokens = BTreeSet::new();
        let mut ids = BTreeSet::new();
        for action in ActionId::ALL {
            let meta = action.meta();
            assert_eq!(meta.id, action);
            assert_eq!(meta.token, action.as_str());
            assert_eq!(ActionId::parse(action.as_str()), Some(action));
            assert!(!meta.label.is_empty(), "{action:?}");
            assert!(!meta.description.is_empty(), "{action:?}");
            assert!(
                meta.token
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'),
                "non-kebab token {}",
                meta.token
            );
            assert!(tokens.insert(meta.token), "duplicate token {}", meta.token);
            assert!(ids.insert(action));
        }
    }

    #[test]
    fn action_tokens_pin_directions_and_workspace_numbers() {
        let cases: &[(&str, ActionId)] = &[
            ("focus-left", ActionId::FocusLeft),
            ("focus-down", ActionId::FocusDown),
            ("focus-up", ActionId::FocusUp),
            ("focus-right", ActionId::FocusRight),
            ("move-left", ActionId::MoveLeft),
            ("move-down", ActionId::MoveDown),
            ("move-up", ActionId::MoveUp),
            ("move-right", ActionId::MoveRight),
            ("resize-grow-left", ActionId::ResizeGrowLeft),
            ("resize-grow-down", ActionId::ResizeGrowDown),
            ("resize-grow-up", ActionId::ResizeGrowUp),
            ("resize-grow-right", ActionId::ResizeGrowRight),
            ("resize-shrink-left", ActionId::ResizeShrinkLeft),
            ("resize-shrink-down", ActionId::ResizeShrinkDown),
            ("resize-shrink-up", ActionId::ResizeShrinkUp),
            ("resize-shrink-right", ActionId::ResizeShrinkRight),
            ("toggle-float", ActionId::ToggleFloat),
            ("toggle-sticky", ActionId::ToggleSticky),
            ("toggle-maximize", ActionId::ToggleMaximize),
            ("toggle-fullscreen", ActionId::ToggleFullscreen),
            ("toggle-orientation", ActionId::ToggleOrientation),
            ("toggle-workspace-tiling", ActionId::ToggleWorkspaceTiling),
            ("workspace-select-1", ActionId::WorkspaceSelect1),
            ("workspace-select-2", ActionId::WorkspaceSelect2),
            ("workspace-select-8", ActionId::WorkspaceSelect8),
            ("workspace-select-9", ActionId::WorkspaceSelect9),
            ("workspace-select-0", ActionId::WorkspaceSelectTrailing),
            ("workspace-send-1", ActionId::WorkspaceSend1),
            ("workspace-send-2", ActionId::WorkspaceSend2),
            ("workspace-send-8", ActionId::WorkspaceSend8),
            ("workspace-send-9", ActionId::WorkspaceSend9),
            ("workspace-send-0", ActionId::WorkspaceSendTrailing),
            ("workspace-previous", ActionId::WorkspacePrevious),
            ("workspace-select-prev", ActionId::WorkspaceSelectPrev),
            ("workspace-select-next", ActionId::WorkspaceSelectNext),
            ("workspace-send-prev", ActionId::WorkspaceSendPrev),
            ("workspace-send-next", ActionId::WorkspaceSendNext),
            ("workspace-stay-1", ActionId::WorkspaceStay1),
            ("workspace-stay-9", ActionId::WorkspaceStay9),
            ("workspace-stay-0", ActionId::WorkspaceStayTrailing),
            ("workspace-stay-prev", ActionId::WorkspaceStayPrev),
            ("workspace-stay-next", ActionId::WorkspaceStayNext),
            ("send-output-left", ActionId::SendOutputLeft),
            ("send-output-down", ActionId::SendOutputDown),
            ("send-output-up", ActionId::SendOutputUp),
            ("send-output-right", ActionId::SendOutputRight),
            ("send-output-left-stay", ActionId::SendOutputLeftStay),
            ("send-output-down-stay", ActionId::SendOutputDownStay),
            ("send-output-up-stay", ActionId::SendOutputUpStay),
            ("send-output-right-stay", ActionId::SendOutputRightStay),
            ("migrate-workspace-left", ActionId::MigrateWorkspaceLeft),
            ("migrate-workspace-down", ActionId::MigrateWorkspaceDown),
            ("migrate-workspace-up", ActionId::MigrateWorkspaceUp),
            ("migrate-workspace-right", ActionId::MigrateWorkspaceRight),
            ("launch-browser", ActionId::LaunchBrowser),
            ("launch-terminal", ActionId::LaunchTerminal),
        ];
        for &(token, action) in cases {
            assert_eq!(ActionId::parse(token), Some(action), "{token}");
        }

        for rejected in [
            "",
            "FocusLeft",
            "focus_left",
            "focus-left-arrow",
            "focus-left-symbol",
            "focus-left-trailing",
            "workspace-select-trailing",
            "workspace-send-last",
            "workspace-select-10",
            "workspace-stay-10",
        ] {
            assert_eq!(ActionId::parse(rejected), None, "{rejected}");
        }
    }

    #[test]
    fn every_primary_is_bound_and_every_advanced_action_is_unbound() {
        for profile in ShortcutProfile::ALL {
            for action in ActionId::ALL {
                let defaults = profile_defaults(profile, action);
                let meta = action.meta();
                if meta.advanced {
                    assert!(defaults.is_empty(), "{profile:?} {action:?}");
                } else {
                    assert!(!defaults.is_empty(), "{profile:?} {action:?}");
                    for &chord in defaults {
                        assert_eq!(Chord::parse(&chord.to_string()), Ok(chord));
                    }
                }
            }
        }
    }

    #[test]
    fn no_profile_binds_one_physical_chord_twice() {
        for profile in ShortcutProfile::ALL {
            let mut seen: Vec<(ActionId, Chord)> = Vec::new();
            for action in ActionId::ALL {
                for &binding in profile_defaults(profile, action) {
                    if let Some((other, _)) = seen.iter().find(|(_, existing)| *existing == binding)
                    {
                        panic!("{profile:?} binds {binding:?} to both {other:?} and {action:?}");
                    }
                    seen.push((action, binding));
                }
            }
        }
    }

    #[test]
    fn workspace_number_actions_use_physical_digit_keys() {
        let selects: &[(ActionId, KeyCode)] = &[
            (ActionId::WorkspaceSelect1, KeyCode::Digit1),
            (ActionId::WorkspaceSelect2, KeyCode::Digit2),
            (ActionId::WorkspaceSelect3, KeyCode::Digit3),
            (ActionId::WorkspaceSelect4, KeyCode::Digit4),
            (ActionId::WorkspaceSelect5, KeyCode::Digit5),
            (ActionId::WorkspaceSelect6, KeyCode::Digit6),
            (ActionId::WorkspaceSelect7, KeyCode::Digit7),
            (ActionId::WorkspaceSelect8, KeyCode::Digit8),
            (ActionId::WorkspaceSelect9, KeyCode::Digit9),
            (ActionId::WorkspaceSelectTrailing, KeyCode::Digit0),
        ];
        let sends: &[(ActionId, KeyCode)] = &[
            (ActionId::WorkspaceSend1, KeyCode::Digit1),
            (ActionId::WorkspaceSend2, KeyCode::Digit2),
            (ActionId::WorkspaceSend3, KeyCode::Digit3),
            (ActionId::WorkspaceSend4, KeyCode::Digit4),
            (ActionId::WorkspaceSend5, KeyCode::Digit5),
            (ActionId::WorkspaceSend6, KeyCode::Digit6),
            (ActionId::WorkspaceSend7, KeyCode::Digit7),
            (ActionId::WorkspaceSend8, KeyCode::Digit8),
            (ActionId::WorkspaceSend9, KeyCode::Digit9),
            (ActionId::WorkspaceSendTrailing, KeyCode::Digit0),
        ];
        for &(action, key) in selects {
            assert_eq!(
                action.as_str(),
                format!("workspace-select-{}", key.as_str())
            );
        }
        for &(action, key) in sends {
            assert_eq!(action.as_str(), format!("workspace-send-{}", key.as_str()));
        }

        for profile in ShortcutProfile::ALL {
            for &(action, key) in selects {
                assert_chords(profile, action, &[chord!(P, key)]);
            }
            for &(action, key) in sends {
                assert_chords(profile, action, &[chord!(PS, key)]);
            }
        }
    }

    #[test]
    fn cosmic_defaults_pin_cardinal_and_layout_keys() {
        let profile = ShortcutProfile::Cosmic;

        assert_chords(
            profile,
            ActionId::FocusLeft,
            &[chord!(P, KeyCode::KeyH), chord!(P, KeyCode::ArrowLeft)],
        );
        assert_chords(
            profile,
            ActionId::FocusDown,
            &[chord!(P, KeyCode::KeyJ), chord!(P, KeyCode::ArrowDown)],
        );
        assert_chords(
            profile,
            ActionId::FocusUp,
            &[chord!(P, KeyCode::KeyK), chord!(P, KeyCode::ArrowUp)],
        );
        assert_chords(
            profile,
            ActionId::FocusRight,
            &[chord!(P, KeyCode::KeyL), chord!(P, KeyCode::ArrowRight)],
        );
        assert_chords(
            profile,
            ActionId::MoveLeft,
            &[chord!(PS, KeyCode::KeyH), chord!(PS, KeyCode::ArrowLeft)],
        );
        assert_chords(
            profile,
            ActionId::ResizeGrowLeft,
            &[chord!(PA, KeyCode::KeyH), chord!(PA, KeyCode::ArrowLeft)],
        );
        assert_chords(
            profile,
            ActionId::ResizeShrinkRight,
            &[chord!(PAS, KeyCode::KeyL), chord!(PAS, KeyCode::ArrowRight)],
        );

        assert_chords(profile, ActionId::ToggleFloat, &[chord!(P, KeyCode::KeyG)]);
        assert_chords(
            profile,
            ActionId::ToggleSticky,
            &[chord!(PS, KeyCode::KeyG)],
        );
        assert_chords(
            profile,
            ActionId::ToggleMaximize,
            &[chord!(P, KeyCode::KeyM)],
        );
        assert_chords(
            profile,
            ActionId::ToggleFullscreen,
            &[chord!(P, KeyCode::F11)],
        );
        assert_chords(
            profile,
            ActionId::ToggleOrientation,
            &[chord!(P, KeyCode::KeyO)],
        );
        assert_chords(
            profile,
            ActionId::ToggleWorkspaceTiling,
            &[chord!(P, KeyCode::KeyY)],
        );

        assert_chords(
            profile,
            ActionId::WorkspacePrevious,
            &[chord!(PC, KeyCode::Tab)],
        );
        assert_chords(
            profile,
            ActionId::WorkspaceSelectPrev,
            &[
                chord!(PC, KeyCode::KeyH),
                chord!(PC, KeyCode::KeyK),
                chord!(PC, KeyCode::ArrowLeft),
                chord!(PC, KeyCode::ArrowUp),
            ],
        );
        assert_chords(
            profile,
            ActionId::WorkspaceSendNext,
            &[
                chord!(PCS, KeyCode::KeyJ),
                chord!(PCS, KeyCode::KeyL),
                chord!(PCS, KeyCode::ArrowDown),
                chord!(PCS, KeyCode::ArrowRight),
            ],
        );
        assert_chords(
            profile,
            ActionId::SendOutputLeft,
            &[chord!(PCA, KeyCode::KeyH), chord!(PCA, KeyCode::ArrowLeft)],
        );
        assert_chords(
            profile,
            ActionId::LaunchTerminal,
            &[chord!(P, KeyCode::KeyT)],
        );
    }

    #[test]
    fn hyprland_defaults_pin_da1_arrows_and_orientation() {
        let profile = ShortcutProfile::Hyprland;

        // DA.1: focus is arrows-only; `Primary+J` is split orientation.
        assert_chords(
            profile,
            ActionId::FocusLeft,
            &[chord!(P, KeyCode::ArrowLeft)],
        );
        assert_chords(
            profile,
            ActionId::FocusDown,
            &[chord!(P, KeyCode::ArrowDown)],
        );
        assert_chords(profile, ActionId::FocusUp, &[chord!(P, KeyCode::ArrowUp)]);
        assert_chords(
            profile,
            ActionId::FocusRight,
            &[chord!(P, KeyCode::ArrowRight)],
        );
        assert_chords(
            profile,
            ActionId::MoveLeft,
            &[chord!(PS, KeyCode::ArrowLeft)],
        );
        assert_chords(
            profile,
            ActionId::ResizeGrowLeft,
            &[chord!(PA, KeyCode::ArrowLeft)],
        );
        assert_chords(
            profile,
            ActionId::ResizeShrinkRight,
            &[chord!(PAS, KeyCode::ArrowRight)],
        );
        assert_chords(
            profile,
            ActionId::ToggleOrientation,
            &[chord!(P, KeyCode::KeyJ)],
        );

        assert_chords(profile, ActionId::ToggleFloat, &[chord!(P, KeyCode::KeyV)]);
        assert_chords(
            profile,
            ActionId::ToggleSticky,
            &[chord!(PS, KeyCode::KeyV)],
        );
        assert_chords(
            profile,
            ActionId::ToggleMaximize,
            &[chord!(PS, KeyCode::KeyF)],
        );
        assert_chords(
            profile,
            ActionId::ToggleFullscreen,
            &[chord!(P, KeyCode::KeyF)],
        );
        assert_chords(
            profile,
            ActionId::WorkspaceSelectPrev,
            &[chord!(PC, KeyCode::ArrowLeft), chord!(PC, KeyCode::ArrowUp)],
        );
        assert_chords(
            profile,
            ActionId::SendOutputLeft,
            &[chord!(PCA, KeyCode::ArrowLeft)],
        );
        assert_chords(
            profile,
            ActionId::LaunchTerminal,
            &[chord!(P, KeyCode::KeyQ)],
        );
    }

    #[test]
    fn sway_defaults_pin_da2_hjkl_and_arrows() {
        let profile = ShortcutProfile::Sway;

        assert_chords(
            profile,
            ActionId::FocusLeft,
            &[chord!(P, KeyCode::KeyH), chord!(P, KeyCode::ArrowLeft)],
        );
        assert_chords(
            profile,
            ActionId::FocusDown,
            &[chord!(P, KeyCode::KeyJ), chord!(P, KeyCode::ArrowDown)],
        );
        assert_chords(
            profile,
            ActionId::FocusUp,
            &[chord!(P, KeyCode::KeyK), chord!(P, KeyCode::ArrowUp)],
        );
        assert_chords(
            profile,
            ActionId::FocusRight,
            &[chord!(P, KeyCode::KeyL), chord!(P, KeyCode::ArrowRight)],
        );
        assert_chords(
            profile,
            ActionId::MoveLeft,
            &[chord!(PS, KeyCode::KeyH), chord!(PS, KeyCode::ArrowLeft)],
        );
        assert_chords(
            profile,
            ActionId::ResizeGrowLeft,
            &[chord!(PA, KeyCode::KeyH), chord!(PA, KeyCode::ArrowLeft)],
        );
        assert_chords(
            profile,
            ActionId::ResizeShrinkRight,
            &[chord!(PAS, KeyCode::KeyL), chord!(PAS, KeyCode::ArrowRight)],
        );
        assert_chords(
            profile,
            ActionId::ToggleOrientation,
            &[chord!(P, KeyCode::KeyE)],
        );

        assert_chords(
            profile,
            ActionId::ToggleFloat,
            &[chord!(PS, KeyCode::Space)],
        );
        assert_chords(
            profile,
            ActionId::ToggleSticky,
            &[chord!(PS, KeyCode::KeyG)],
        );
        assert_chords(
            profile,
            ActionId::ToggleMaximize,
            &[chord!(P, KeyCode::KeyM)],
        );
        assert_chords(
            profile,
            ActionId::ToggleFullscreen,
            &[chord!(P, KeyCode::KeyF)],
        );
        assert_chords(
            profile,
            ActionId::WorkspaceSelectPrev,
            &[
                chord!(PC, KeyCode::KeyH),
                chord!(PC, KeyCode::KeyK),
                chord!(PC, KeyCode::ArrowLeft),
                chord!(PC, KeyCode::ArrowUp),
            ],
        );
        assert_chords(
            profile,
            ActionId::WorkspaceSendPrev,
            &[
                chord!(PCS, KeyCode::KeyH),
                chord!(PCS, KeyCode::KeyK),
                chord!(PCS, KeyCode::ArrowLeft),
                chord!(PCS, KeyCode::ArrowUp),
            ],
        );
        assert_chords(
            profile,
            ActionId::SendOutputLeft,
            &[chord!(PCA, KeyCode::KeyH), chord!(PCA, KeyCode::ArrowLeft)],
        );
        assert_chords(
            profile,
            ActionId::LaunchTerminal,
            &[chord!(P, KeyCode::Return)],
        );
    }

    #[test]
    fn shared_defaults_match_across_every_profile() {
        for profile in ShortcutProfile::ALL {
            assert_chords(
                profile,
                ActionId::ToggleWorkspaceTiling,
                &[chord!(P, KeyCode::KeyY)],
            );
            assert_chords(
                profile,
                ActionId::WorkspacePrevious,
                &[chord!(PC, KeyCode::Tab)],
            );
            assert_chords(
                profile,
                ActionId::LaunchBrowser,
                &[chord!(P, KeyCode::KeyB)],
            );
        }
    }

    #[test]
    fn cardinal_direction_actions_use_matching_letters_and_arrows() {
        let directions: [(ActionId, KeyCode, KeyCode, ModifierMask); 16] = [
            (ActionId::FocusLeft, KeyCode::ArrowLeft, KeyCode::KeyH, P),
            (ActionId::FocusDown, KeyCode::ArrowDown, KeyCode::KeyJ, P),
            (ActionId::FocusUp, KeyCode::ArrowUp, KeyCode::KeyK, P),
            (ActionId::FocusRight, KeyCode::ArrowRight, KeyCode::KeyL, P),
            (ActionId::MoveLeft, KeyCode::ArrowLeft, KeyCode::KeyH, PS),
            (ActionId::MoveDown, KeyCode::ArrowDown, KeyCode::KeyJ, PS),
            (ActionId::MoveUp, KeyCode::ArrowUp, KeyCode::KeyK, PS),
            (ActionId::MoveRight, KeyCode::ArrowRight, KeyCode::KeyL, PS),
            (
                ActionId::ResizeGrowLeft,
                KeyCode::ArrowLeft,
                KeyCode::KeyH,
                PA,
            ),
            (
                ActionId::ResizeGrowDown,
                KeyCode::ArrowDown,
                KeyCode::KeyJ,
                PA,
            ),
            (ActionId::ResizeGrowUp, KeyCode::ArrowUp, KeyCode::KeyK, PA),
            (
                ActionId::ResizeGrowRight,
                KeyCode::ArrowRight,
                KeyCode::KeyL,
                PA,
            ),
            (
                ActionId::ResizeShrinkLeft,
                KeyCode::ArrowLeft,
                KeyCode::KeyH,
                PAS,
            ),
            (
                ActionId::ResizeShrinkDown,
                KeyCode::ArrowDown,
                KeyCode::KeyJ,
                PAS,
            ),
            (
                ActionId::ResizeShrinkUp,
                KeyCode::ArrowUp,
                KeyCode::KeyK,
                PAS,
            ),
            (
                ActionId::ResizeShrinkRight,
                KeyCode::ArrowRight,
                KeyCode::KeyL,
                PAS,
            ),
        ];

        for profile in ShortcutProfile::ALL {
            for &(action, arrow, letter, modifiers) in &directions {
                if profile == ShortcutProfile::Hyprland {
                    // DA.1: directional actions are arrows-only on Hyprland.
                    assert_chords(profile, action, &[chord!(modifiers, arrow)]);
                } else {
                    assert_chords(
                        profile,
                        action,
                        &[chord!(modifiers, letter), chord!(modifiers, arrow)],
                    );
                }
            }
        }
    }

    #[test]
    fn resize_actions_are_the_only_repeatable_actions() {
        for action in ActionId::ALL {
            let is_resize = matches!(
                action,
                ActionId::ResizeGrowLeft
                    | ActionId::ResizeGrowDown
                    | ActionId::ResizeGrowUp
                    | ActionId::ResizeGrowRight
                    | ActionId::ResizeShrinkLeft
                    | ActionId::ResizeShrinkDown
                    | ActionId::ResizeShrinkUp
                    | ActionId::ResizeShrinkRight
            );
            assert_eq!(action.meta().repeatable, is_resize, "{action:?}");
        }
    }
}
