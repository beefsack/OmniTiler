//! Host shortcut policy: platform identity, native modifier labels, approved
//! capabilities, static conflict rules, and reserved fallback targets.
//!
//! `tiler-core::shortcuts` owns portable chords, profiles, and resolution
//! mechanics. Every OS-specific fact lives here so the resolver never carries
//! host names, host branches, or host-supplied prose. Static conflict rules are
//! physical chords, so one table applies under every primary-role mapping.

use std::collections::BTreeSet;

use tiler_core::shortcuts::{
    ActionId, Chord, ConflictSeverity, KeepOsPolicy, KeyCode, ModifierLabels, ModifierMask,
    PhysicalChord, PhysicalModifiers, PrimaryModifierRole, ShortcutHostCapabilities,
    StaticConflictRule,
};

/// Host that supplies shortcut policy and native modifier names.
///
/// This is host identity only: it is not stored in a chord and not part of the
/// portable catalog. Adapters translate a request for host facts into
/// [`HostPlatform::capabilities`], [`HostPlatform::modifier_labels`],
/// [`HostPlatform::static_conflicts`], and
/// [`HostPlatform::reserved_fallback_targets`] before calling the resolver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum HostPlatform {
    /// KDE Plasma: `Meta`, `Ctrl`, `Alt`, `Shift`.
    Kde,
    /// GNOME: `Super`, `Ctrl`, `Alt`, `Shift`.
    Gnome,
    /// Windows: `Win`, `Ctrl`, `Alt`, `Shift`.
    Windows,
    /// macOS: `Cmd`, `Ctrl`, `Opt`, `Shift`.
    MacOs,
}

impl HostPlatform {
    /// Every approved 0.1 host.
    pub const ALL: [Self; 4] = [Self::Kde, Self::Gnome, Self::Windows, Self::MacOs];

    /// UI names for the four physical modifier categories on this host.
    #[must_use]
    pub const fn modifier_labels(self) -> ModifierLabels {
        match self {
            Self::Kde => ModifierLabels {
                super_or_cmd: "Meta",
                ctrl: "Ctrl",
                alt_or_opt: "Alt",
                shift: "Shift",
            },
            Self::Gnome => ModifierLabels {
                super_or_cmd: "Super",
                ctrl: "Ctrl",
                alt_or_opt: "Alt",
                shift: "Shift",
            },
            Self::Windows => ModifierLabels {
                super_or_cmd: "Win",
                ctrl: "Ctrl",
                alt_or_opt: "Alt",
                shift: "Shift",
            },
            Self::MacOs => ModifierLabels {
                super_or_cmd: "Cmd",
                ctrl: "Ctrl",
                alt_or_opt: "Opt",
                shift: "Shift",
            },
        }
    }

    /// Approved 0.1 capability contract from `omnitiler-settings`.
    ///
    /// This documents the planned adapter contract; it does not assert that
    /// every shipped adapter wires every listed action. Profile defaults and
    /// supported actions are separate concepts: a host may support an action
    /// while deliberately leaving it unbound until the user opts in.
    #[must_use]
    pub fn capabilities(self) -> ShortcutHostCapabilities {
        let supported_actions = ActionId::ALL
            .into_iter()
            .filter(|&action| self.supports_action(action))
            .collect();

        ShortcutHostCapabilities {
            supported_actions,
            default_unbound_actions: self.default_unbound_actions(),
            allowed_primary_roles: self.allowed_primary_roles().to_vec(),
            default_primary_role: self.default_primary_role(),
            requires_explicit_host_apply: self != Self::Windows,
            supports_live_conflict_probe: self != Self::MacOs,
            // All four backends have reversible host mutations: KDE/GNOME/JSON
            // preimages, Windows session snap-back, macOS SkyLight preimages.
            supports_uninstall_restore: true,
        }
    }

    /// True when the approved 0.1 catalog supports `action` on this host.
    ///
    /// KDE and GNOME leave the two launcher actions host-gated in 0.1. Windows
    /// supports the full catalog. macOS supports a strict subset; its
    /// launchers are supported but unbound by default (see
    /// [`Self::default_unbound_actions`]).
    #[must_use]
    pub fn supports_action(self, action: ActionId) -> bool {
        match self {
            Self::Kde | Self::Gnome => {
                !matches!(action, ActionId::LaunchBrowser | ActionId::LaunchTerminal)
            }
            Self::Windows => true,
            Self::MacOs => !matches!(
                action,
                ActionId::ToggleSticky
                    | ActionId::ToggleFullscreen
                    | ActionId::WorkspaceSendPrev
                    | ActionId::WorkspaceSendNext
                    | ActionId::WorkspaceStayTrailing
                    | ActionId::WorkspaceStayPrev
                    | ActionId::WorkspaceStayNext
                    | ActionId::SendOutputLeft
                    | ActionId::SendOutputDown
                    | ActionId::SendOutputUp
                    | ActionId::SendOutputRight
                    | ActionId::SendOutputLeftStay
                    | ActionId::SendOutputDownStay
                    | ActionId::SendOutputUpStay
                    | ActionId::SendOutputRightStay
                    | ActionId::MigrateWorkspaceLeft
                    | ActionId::MigrateWorkspaceDown
                    | ActionId::MigrateWorkspaceUp
                    | ActionId::MigrateWorkspaceRight
            ),
        }
    }

    /// Actions that are supported but deliberately unbound by profile
    /// defaults on this host.
    ///
    /// Explicit user overrides still resolve normally. macOS launchers are
    /// configurable but unbound in both conflict modes; that is a default
    /// decision, not a capability omission.
    #[must_use]
    pub fn default_unbound_actions(self) -> BTreeSet<ActionId> {
        match self {
            Self::MacOs => BTreeSet::from([ActionId::LaunchBrowser, ActionId::LaunchTerminal]),
            Self::Kde | Self::Gnome | Self::Windows => BTreeSet::new(),
        }
    }

    /// Approved static conflict rules for this host, keyed by physical
    /// modifier state.
    ///
    /// The resolver matches `(role.resolve(chord.modifiers), chord.key)`
    /// against each rule, so the same rule set applies under every accepted
    /// primary-role mapping.
    #[must_use]
    pub const fn static_conflicts(self) -> &'static [StaticConflictRule] {
        match self {
            Self::Kde => KDE_CONFLICT_RULES,
            Self::Gnome => GNOME_CONFLICT_RULES,
            Self::Windows => WINDOWS_CONFLICT_RULES,
            Self::MacOs => MACOS_CONFLICT_RULES,
        }
    }

    /// Physical chords this host reserves as fallback targets.
    #[must_use]
    pub const fn reserved_fallback_targets(self) -> &'static [PhysicalChord] {
        match self {
            Self::Windows => WINDOWS_RESERVED_FALLBACK_TARGETS,
            Self::Kde | Self::Gnome | Self::MacOs => &[],
        }
    }

    fn allowed_primary_roles(self) -> &'static [PrimaryModifierRole] {
        match self {
            Self::Kde | Self::Gnome | Self::Windows => SUPER_ONLY_ROLES,
            Self::MacOs => MACOS_ROLES,
        }
    }

    fn default_primary_role(self) -> PrimaryModifierRole {
        match self {
            Self::Kde | Self::Gnome | Self::Windows => PrimaryModifierRole::Super,
            Self::MacOs => PrimaryModifierRole::Control,
        }
    }
}

static SUPER_ONLY_ROLES: &[PrimaryModifierRole] = &[PrimaryModifierRole::Super];
static MACOS_ROLES: &[PrimaryModifierRole] = &[
    PrimaryModifierRole::Control,
    PrimaryModifierRole::Command,
    PrimaryModifierRole::Option,
];

// ---------------------------------------------------------------------------
// Static host conflict policy
// ---------------------------------------------------------------------------

const TAKE_OVER_CONSEQUENCE: &str = "This host chord may be taken over while OmniTiler owns the binding, subject to the host Apply step.";
const RELOCATE_CONSEQUENCE: &str = "The host holder may be relocated through the approved Apply flow; preview makes no host change.";
const LOCK_BLOCKED_CONSEQUENCE: &str =
    "This lock chord is reserved by the host; OmniTiler does not replace the host holder.";
const LOCK_OPT_IN_CONSEQUENCE: &str = "This lock chord is reserved by the host and requires explicit opt-in before interception is attempted.";
const ADVISORY_CONSEQUENCE: &str = "Application-level shortcut; OmniTiler may take precedence while active, subject to the host Apply step.";

const SUPER_CMD: PhysicalModifiers = PhysicalModifiers {
    super_or_cmd: true,
    ctrl: false,
    alt_or_opt: false,
    shift: false,
};
const SUPER_CMD_SHIFT: PhysicalModifiers = PhysicalModifiers {
    super_or_cmd: true,
    ctrl: false,
    alt_or_opt: false,
    shift: true,
};
const SUPER_CMD_CTRL: PhysicalModifiers = PhysicalModifiers {
    super_or_cmd: true,
    ctrl: true,
    alt_or_opt: false,
    shift: false,
};
const SUPER_CMD_CTRL_SHIFT: PhysicalModifiers = PhysicalModifiers {
    super_or_cmd: true,
    ctrl: true,
    alt_or_opt: false,
    shift: true,
};
const SUPER_CMD_ALT: PhysicalModifiers = PhysicalModifiers {
    super_or_cmd: true,
    ctrl: false,
    alt_or_opt: true,
    shift: false,
};
const CTRL: PhysicalModifiers = PhysicalModifiers {
    super_or_cmd: false,
    ctrl: true,
    alt_or_opt: false,
    shift: false,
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

const fn physical_chord(modifiers: PhysicalModifiers, key: KeyCode) -> PhysicalChord {
    PhysicalChord { modifiers, key }
}

const fn chord_of(modifiers: ModifierMask, key: KeyCode) -> Chord {
    Chord { modifiers, key }
}

const fn drop_rule(chord: PhysicalChord, holder_label: &'static str) -> StaticConflictRule {
    StaticConflictRule {
        chord,
        policy: KeepOsPolicy::Drop,
        severity: ConflictSeverity::Overrideable,
        fallback: None,
        holder_label,
        consequence: TAKE_OVER_CONSEQUENCE,
        warn_when_kept: true,
    }
}

const fn relocatable_rule(chord: PhysicalChord, holder_label: &'static str) -> StaticConflictRule {
    StaticConflictRule {
        chord,
        policy: KeepOsPolicy::Drop,
        severity: ConflictSeverity::Relocatable,
        fallback: None,
        holder_label,
        consequence: RELOCATE_CONSEQUENCE,
        warn_when_kept: true,
    }
}

const fn fallback_rule(
    chord: PhysicalChord,
    holder_label: &'static str,
    fallback: Chord,
) -> StaticConflictRule {
    StaticConflictRule {
        chord,
        policy: KeepOsPolicy::Drop,
        severity: ConflictSeverity::Overrideable,
        fallback: Some(fallback),
        holder_label,
        consequence: TAKE_OVER_CONSEQUENCE,
        warn_when_kept: true,
    }
}

/// Xbox static policy exists only so `KeepOs` can apply approved fallbacks.
/// Its warning is positive-only, so static policy never produces
/// `IncompleteContainment` or any Xbox warning.
const fn positive_only_fallback_rule(
    chord: PhysicalChord,
    holder_label: &'static str,
    fallback: Chord,
) -> StaticConflictRule {
    StaticConflictRule {
        chord,
        policy: KeepOsPolicy::Drop,
        severity: ConflictSeverity::Overrideable,
        fallback: Some(fallback),
        holder_label,
        consequence: "Xbox capture containment is unproven without positive evidence.",
        warn_when_kept: false,
    }
}

const fn blocker_rule(chord: PhysicalChord, holder_label: &'static str) -> StaticConflictRule {
    StaticConflictRule {
        chord,
        policy: KeepOsPolicy::Unoverrideable,
        severity: ConflictSeverity::Blocker,
        fallback: None,
        holder_label,
        consequence: LOCK_BLOCKED_CONSEQUENCE,
        warn_when_kept: true,
    }
}

const fn opt_in_rule(chord: PhysicalChord, holder_label: &'static str) -> StaticConflictRule {
    StaticConflictRule {
        chord,
        policy: KeepOsPolicy::Drop,
        severity: ConflictSeverity::UninterceptableOptIn,
        fallback: None,
        holder_label,
        consequence: LOCK_OPT_IN_CONSEQUENCE,
        warn_when_kept: true,
    }
}

const fn advisory_rule(chord: PhysicalChord, holder_label: &'static str) -> StaticConflictRule {
    StaticConflictRule {
        chord,
        policy: KeepOsPolicy::Advisory,
        severity: ConflictSeverity::Overrideable,
        fallback: None,
        holder_label,
        consequence: ADVISORY_CONSEQUENCE,
        warn_when_kept: true,
    }
}

static KDE_CONFLICT_RULES: &[StaticConflictRule] = &[
    relocatable_rule(physical_chord(SUPER_CMD, KeyCode::KeyL), "KDE Lock Session"),
    drop_rule(physical_chord(SUPER_CMD, KeyCode::KeyG), "KDE Grid View"),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::ArrowLeft),
        "KDE Quick Tile",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::ArrowDown),
        "KDE Quick Tile",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::ArrowUp),
        "KDE Quick Tile",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::ArrowRight),
        "KDE Quick Tile",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::ArrowLeft),
        "KDE Previous Screen",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::ArrowRight),
        "KDE Next Screen",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_ALT, KeyCode::KeyK),
        "KDE Keyboard Layout Switcher",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_ALT, KeyCode::KeyL),
        "KDE Keyboard Layout Switcher",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_ALT, KeyCode::ArrowLeft),
        "KDE Window Switcher",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_ALT, KeyCode::ArrowDown),
        "KDE Window Switcher",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_ALT, KeyCode::ArrowUp),
        "KDE Window Switcher",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_ALT, KeyCode::ArrowRight),
        "KDE Window Switcher",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_CTRL, KeyCode::ArrowLeft),
        "KDE Desktop Navigation",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_CTRL, KeyCode::ArrowDown),
        "KDE Desktop Navigation",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_CTRL, KeyCode::ArrowUp),
        "KDE Desktop Navigation",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_CTRL, KeyCode::ArrowRight),
        "KDE Desktop Navigation",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_CTRL_SHIFT, KeyCode::ArrowLeft),
        "KDE Desktop Move",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_CTRL_SHIFT, KeyCode::ArrowDown),
        "KDE Desktop Move",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_CTRL_SHIFT, KeyCode::ArrowUp),
        "KDE Desktop Move",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_CTRL_SHIFT, KeyCode::ArrowRight),
        "KDE Desktop Move",
    ),
    drop_rule(physical_chord(SUPER_CMD, KeyCode::KeyV), "KDE Clipboard"),
    drop_rule(physical_chord(SUPER_CMD, KeyCode::KeyE), "KDE File Manager"),
    drop_rule(physical_chord(SUPER_CMD, KeyCode::KeyQ), "KDE Activities"),
];

static GNOME_CONFLICT_RULES: &[StaticConflictRule] = &[
    blocker_rule(
        physical_chord(SUPER_CMD, KeyCode::KeyL),
        "GNOME Lock Screen",
    ),
    drop_rule(physical_chord(SUPER_CMD, KeyCode::KeyH), "GNOME Minimize"),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::KeyM),
        "GNOME Message Tray",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::KeyV),
        "GNOME Message Tray",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::ArrowLeft),
        "GNOME Window Tiling",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::ArrowDown),
        "GNOME Window Tiling",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::ArrowUp),
        "GNOME Window Tiling",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::ArrowRight),
        "GNOME Window Tiling",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::ArrowLeft),
        "GNOME Move to Monitor",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::ArrowDown),
        "GNOME Move to Monitor",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::ArrowUp),
        "GNOME Move to Monitor",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::ArrowRight),
        "GNOME Move to Monitor",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::Space),
        "GNOME Input Source",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::Digit1),
        "GNOME Application Switch",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::Digit2),
        "GNOME Application Switch",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::Digit3),
        "GNOME Application Switch",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::Digit4),
        "GNOME Application Switch",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::Digit5),
        "GNOME Application Switch",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::Digit6),
        "GNOME Application Switch",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::Digit7),
        "GNOME Application Switch",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::Digit8),
        "GNOME Application Switch",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::Digit9),
        "GNOME Application Switch",
    ),
];

static WINDOWS_CONFLICT_RULES: &[StaticConflictRule] = &[
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::KeyH),
        "Windows Voice Typing",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::KeyJ),
        "Windows System Shortcut",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::KeyK),
        "Windows System Shortcut",
    ),
    opt_in_rule(
        physical_chord(SUPER_CMD, KeyCode::KeyL),
        "Windows Lock Screen",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::KeyM),
        "Windows Minimize All",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::KeyO),
        "Windows Orientation Lock",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::KeyY),
        "Windows System Shortcut",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::KeyB),
        "Windows Notification Area",
    ),
    drop_rule(physical_chord(SUPER_CMD, KeyCode::KeyT), "Windows Taskbar"),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::ArrowLeft),
        "Windows Snap",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::ArrowDown),
        "Windows Snap",
    ),
    drop_rule(physical_chord(SUPER_CMD, KeyCode::ArrowUp), "Windows Snap"),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::ArrowRight),
        "Windows Snap",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::ArrowLeft),
        "Windows Move to Monitor",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::ArrowDown),
        "Windows Move to Monitor",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::ArrowUp),
        "Windows Move to Monitor",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::ArrowRight),
        "Windows Move to Monitor",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::Digit1),
        "Windows Taskbar",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::Digit2),
        "Windows Taskbar",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::Digit3),
        "Windows Taskbar",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::Digit4),
        "Windows Taskbar",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::Digit5),
        "Windows Taskbar",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::Digit6),
        "Windows Taskbar",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::Digit7),
        "Windows Taskbar",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::Digit8),
        "Windows Taskbar",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::Digit9),
        "Windows Taskbar",
    ),
    drop_rule(
        physical_chord(SUPER_CMD, KeyCode::Digit0),
        "Windows Taskbar",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::Digit1),
        "Windows New Instance",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::Digit2),
        "Windows New Instance",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::Digit3),
        "Windows New Instance",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::Digit4),
        "Windows New Instance",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::Digit5),
        "Windows New Instance",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::Digit6),
        "Windows New Instance",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::Digit7),
        "Windows New Instance",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::Digit8),
        "Windows New Instance",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::Digit9),
        "Windows New Instance",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::Digit0),
        "Windows New Instance",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_CTRL, KeyCode::ArrowLeft),
        "Windows Virtual Desktop",
    ),
    drop_rule(
        physical_chord(SUPER_CMD_CTRL, KeyCode::ArrowRight),
        "Windows Virtual Desktop",
    ),
    positive_only_fallback_rule(
        physical_chord(SUPER_CMD, KeyCode::KeyG),
        "Xbox Game Bar",
        chord_of(PC, KeyCode::KeyG),
    ),
    positive_only_fallback_rule(
        physical_chord(SUPER_CMD, KeyCode::F11),
        "Xbox Mode",
        chord_of(PC, KeyCode::F11),
    ),
    fallback_rule(
        physical_chord(SUPER_CMD, KeyCode::KeyV),
        "Windows Clipboard History",
        chord_of(PC, KeyCode::KeyV),
    ),
    drop_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::KeyV),
        "Windows Notifications Cycle",
    ),
    fallback_rule(
        physical_chord(SUPER_CMD, KeyCode::KeyF),
        "Windows Feedback Hub",
        chord_of(PC, KeyCode::KeyF),
    ),
    fallback_rule(
        physical_chord(SUPER_CMD, KeyCode::KeyE),
        "Windows File Explorer",
        chord_of(PC, KeyCode::KeyE),
    ),
    fallback_rule(
        physical_chord(SUPER_CMD, KeyCode::KeyQ),
        "Windows Search",
        chord_of(PC, KeyCode::KeyQ),
    ),
    fallback_rule(
        physical_chord(SUPER_CMD_SHIFT, KeyCode::Space),
        "Windows Input Language",
        chord_of(PCS, KeyCode::Space),
    ),
];

/// macOS reserves physical Control for Mission Control / Desktop shortcuts and
/// physical Command for application-level chords. These are physical groups,
/// so they warn under Control, Command, and Option primary roles alike.
static MACOS_CONFLICT_RULES: &[StaticConflictRule] = &[
    drop_rule(
        physical_chord(CTRL, KeyCode::ArrowLeft),
        "macOS Mission Control",
    ),
    drop_rule(
        physical_chord(CTRL, KeyCode::ArrowDown),
        "macOS Mission Control",
    ),
    drop_rule(
        physical_chord(CTRL, KeyCode::ArrowUp),
        "macOS Mission Control",
    ),
    drop_rule(
        physical_chord(CTRL, KeyCode::ArrowRight),
        "macOS Mission Control",
    ),
    drop_rule(
        physical_chord(CTRL, KeyCode::Digit1),
        "macOS Desktop Shortcut",
    ),
    drop_rule(
        physical_chord(CTRL, KeyCode::Digit2),
        "macOS Desktop Shortcut",
    ),
    drop_rule(
        physical_chord(CTRL, KeyCode::Digit3),
        "macOS Desktop Shortcut",
    ),
    drop_rule(
        physical_chord(CTRL, KeyCode::Digit4),
        "macOS Desktop Shortcut",
    ),
    drop_rule(
        physical_chord(CTRL, KeyCode::Digit5),
        "macOS Desktop Shortcut",
    ),
    drop_rule(
        physical_chord(CTRL, KeyCode::Digit6),
        "macOS Desktop Shortcut",
    ),
    drop_rule(
        physical_chord(CTRL, KeyCode::Digit7),
        "macOS Desktop Shortcut",
    ),
    drop_rule(
        physical_chord(CTRL, KeyCode::Digit8),
        "macOS Desktop Shortcut",
    ),
    drop_rule(
        physical_chord(CTRL, KeyCode::Digit9),
        "macOS Desktop Shortcut",
    ),
    drop_rule(
        physical_chord(CTRL, KeyCode::Digit0),
        "macOS Desktop Shortcut",
    ),
    advisory_rule(
        physical_chord(SUPER_CMD, KeyCode::KeyQ),
        "macOS Application Shortcuts",
    ),
    advisory_rule(
        physical_chord(SUPER_CMD, KeyCode::KeyH),
        "macOS Application Shortcuts",
    ),
    advisory_rule(
        physical_chord(SUPER_CMD, KeyCode::KeyM),
        "macOS Application Shortcuts",
    ),
];

static WINDOWS_RESERVED_FALLBACK_TARGETS: &[PhysicalChord] = &[
    physical_chord(SUPER_CMD_CTRL, KeyCode::ArrowLeft),
    physical_chord(SUPER_CMD_CTRL, KeyCode::ArrowRight),
    physical_chord(SUPER_CMD_CTRL, KeyCode::KeyD),
];

#[cfg(test)]
mod tests;
