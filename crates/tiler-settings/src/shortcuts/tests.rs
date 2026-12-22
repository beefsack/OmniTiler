use std::collections::BTreeMap;

use tiler_core::shortcuts::{
    ActionId, Chord, ConflictMode, ConflictSeverity, HostConflict, HostConflictRemediation,
    PhysicalChord, PrimaryModifierRole, ResolveError, ResolveRequest, ResolvedKeymap,
    ShortcutHostCapabilities, ShortcutOverrides, ShortcutProfile, detect_duplicates,
    profile_defaults, resolve_keymap,
};

use super::HostPlatform;

fn host_capabilities(host: HostPlatform) -> ShortcutHostCapabilities {
    host.capabilities()
}

fn suppresses_profile_default(host: HostPlatform, action: ActionId) -> bool {
    host.capabilities()
        .default_unbound_actions
        .contains(&action)
}

fn c(text: &str) -> Chord {
    text.parse().unwrap()
}

fn chord_list(texts: &[&str]) -> Vec<Chord> {
    texts.iter().map(|text| c(text)).collect()
}

fn binding_texts(keymap: &ResolvedKeymap, action: ActionId) -> Vec<String> {
    keymap
        .chords(action)
        .iter()
        .map(ToString::to_string)
        .collect()
}

fn assert_binding(keymap: &ResolvedKeymap, action: ActionId, expected: &[&str]) {
    assert_eq!(
        binding_texts(keymap, action),
        expected
            .iter()
            .map(|text| c(text).to_string())
            .collect::<Vec<_>>(),
        "{action:?}"
    );
}

fn resolve_with(
    host: HostPlatform,
    profile: ShortcutProfile,
    conflict_mode: ConflictMode,
    primary_role: PrimaryModifierRole,
    overrides: &ShortcutOverrides,
    live_conflicts: &[HostConflict],
) -> ResolvedKeymap {
    let capabilities = host_capabilities(host);
    resolve_keymap(&ResolveRequest {
        capabilities: &capabilities,
        profile,
        conflict_mode,
        primary_role,
        overrides,
        live_conflicts,
        static_conflicts: host.static_conflicts(),
        reserved_fallback_targets: host.reserved_fallback_targets(),
    })
    .unwrap()
}

fn resolve_default(
    host: HostPlatform,
    profile: ShortcutProfile,
    conflict_mode: ConflictMode,
) -> ResolvedKeymap {
    let primary_role = host_capabilities(host).default_primary_role;
    resolve_with(
        host,
        profile,
        conflict_mode,
        primary_role,
        &ShortcutOverrides::new(),
        &[],
    )
}

fn live_conflict(
    action: ActionId,
    chord: &str,
    severity: ConflictSeverity,
    fallback: Option<&str>,
) -> HostConflict {
    HostConflict {
        action,
        chord: c(chord),
        severity,
        remediation: HostConflictRemediation::ChangeBinding,
        holder_label: "Live Host Holder".to_owned(),
        consequence: "Live host evidence.".to_owned(),
        safe_fallback: fallback.map(c),
        settings_uri: None,
    }
}

fn find_conflict(keymap: &ResolvedKeymap, action: ActionId, chord: Chord) -> Option<&HostConflict> {
    keymap
        .conflicts
        .iter()
        .find(|conflict| conflict.action == action && conflict.chord == chord)
}

#[test]
fn capability_audit_pins_approved_platform_boundaries() {
    let kde = host_capabilities(HostPlatform::Kde);
    assert!(kde.supports(ActionId::FocusLeft));
    assert!(kde.supports(ActionId::SendOutputRight));
    assert!(!kde.supports(ActionId::LaunchBrowser));
    assert!(!kde.supports(ActionId::LaunchTerminal));
    assert_eq!(kde.allowed_primary_roles, vec![PrimaryModifierRole::Super]);
    assert_eq!(kde.default_primary_role, PrimaryModifierRole::Super);
    assert!(kde.requires_explicit_host_apply);
    assert!(kde.supports_live_conflict_probe);
    assert!(kde.supports_uninstall_restore);

    let gnome = host_capabilities(HostPlatform::Gnome);
    assert!(gnome.supports(ActionId::WorkspaceStay1));
    assert!(!gnome.supports(ActionId::LaunchBrowser));
    assert_eq!(
        gnome.allowed_primary_roles,
        vec![PrimaryModifierRole::Super]
    );
    assert!(gnome.supports_live_conflict_probe);

    let windows = host_capabilities(HostPlatform::Windows);
    for action in ActionId::ALL {
        assert!(windows.supports(action), "{action:?}");
    }
    assert_eq!(windows.supported_actions.len(), ActionId::ALL.len());
    assert_eq!(
        windows.allowed_primary_roles,
        vec![PrimaryModifierRole::Super]
    );
    assert!(!windows.requires_explicit_host_apply);
    assert!(windows.supports_live_conflict_probe);
    assert!(windows.supports_uninstall_restore);

    let macos = host_capabilities(HostPlatform::MacOs);
    assert!(macos.supports(ActionId::LaunchBrowser));
    assert!(macos.supports(ActionId::LaunchTerminal));
    assert!(macos.supports(ActionId::WorkspaceStay1));
    assert!(macos.supports(ActionId::WorkspaceSelectTrailing));
    assert!(!macos.supports(ActionId::ToggleSticky));
    assert!(!macos.supports(ActionId::ToggleFullscreen));
    assert!(!macos.supports(ActionId::WorkspaceSendPrev));
    assert!(!macos.supports(ActionId::WorkspaceStayTrailing));
    assert!(!macos.supports(ActionId::SendOutputLeft));
    assert!(!macos.supports(ActionId::MigrateWorkspaceRight));
    assert_eq!(
        macos.allowed_primary_roles,
        vec![
            PrimaryModifierRole::Control,
            PrimaryModifierRole::Command,
            PrimaryModifierRole::Option
        ]
    );
    assert_eq!(macos.default_primary_role, PrimaryModifierRole::Control);
    assert!(macos.requires_explicit_host_apply);
    assert!(!macos.supports_live_conflict_probe);
    assert!(macos.supports_uninstall_restore);

    assert!(suppresses_profile_default(
        HostPlatform::MacOs,
        ActionId::LaunchBrowser
    ));
    assert!(suppresses_profile_default(
        HostPlatform::MacOs,
        ActionId::LaunchTerminal
    ));
    assert!(!suppresses_profile_default(
        HostPlatform::MacOs,
        ActionId::FocusLeft
    ));
    assert!(!suppresses_profile_default(
        HostPlatform::Windows,
        ActionId::LaunchBrowser
    ));
}

#[test]
fn every_supported_combination_resolves_without_physical_duplicates() {
    for host in [
        HostPlatform::Kde,
        HostPlatform::Gnome,
        HostPlatform::Windows,
        HostPlatform::MacOs,
    ] {
        let capabilities = host_capabilities(host);
        for &primary_role in &capabilities.allowed_primary_roles {
            for profile in ShortcutProfile::ALL {
                for conflict_mode in ConflictMode::ALL {
                    let overrides = ShortcutOverrides::new();
                    let keymap = resolve_keymap(&ResolveRequest {
                        capabilities: &capabilities,
                        profile,
                        conflict_mode,
                        primary_role,
                        overrides: &overrides,
                        live_conflicts: &[],
                        static_conflicts: host.static_conflicts(),
                        reserved_fallback_targets: host.reserved_fallback_targets(),
                    })
                    .unwrap();

                    assert!(
                        detect_duplicates(&keymap).is_empty(),
                        "{host:?} {primary_role:?} {profile:?} {conflict_mode:?}"
                    );
                    for action in ActionId::ALL {
                        assert_eq!(
                            keymap.bindings.contains_key(&action),
                            capabilities.supports(action),
                            "{host:?} {action:?}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn kde_keep_os_drops_only_documented_static_conflicts() {
    let overrides = ShortcutOverrides::new();

    let cosmic_keep = resolve_with(
        HostPlatform::Kde,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &overrides,
        &[],
    );
    assert_binding(&cosmic_keep, ActionId::FocusLeft, &["Primary+H"]);
    assert_binding(&cosmic_keep, ActionId::ResizeGrowDown, &["Primary+Alt+J"]);
    assert_binding(&cosmic_keep, ActionId::ResizeGrowUp, &[]);
    assert_binding(
        &cosmic_keep,
        ActionId::WorkspaceSelectPrev,
        &["Primary+Ctrl+H", "Primary+Ctrl+K"],
    );
    assert_binding(
        &cosmic_keep,
        ActionId::WorkspaceSendPrev,
        &["Primary+Ctrl+Shift+H", "Primary+Ctrl+Shift+K"],
    );
    assert_binding(&cosmic_keep, ActionId::ToggleFloat, &[]);
    assert_binding(&cosmic_keep, ActionId::ToggleMaximize, &["Primary+M"]);
    assert_binding(&cosmic_keep, ActionId::ToggleOrientation, &["Primary+O"]);
    assert!(find_conflict(&cosmic_keep, ActionId::ToggleMaximize, c("Primary+M")).is_none());

    let cosmic_override = resolve_with(
        HostPlatform::Kde,
        ShortcutProfile::Cosmic,
        ConflictMode::OverrideOs,
        PrimaryModifierRole::Super,
        &overrides,
        &[],
    );
    assert_binding(
        &cosmic_override,
        ActionId::FocusLeft,
        &["Primary+H", "Primary+Left"],
    );
    let quick_tile = find_conflict(&cosmic_override, ActionId::FocusLeft, c("Primary+Left"))
        .expect("KDE quick-tile conflict");
    assert_eq!(quick_tile.severity, ConflictSeverity::Overrideable);
    assert_eq!(quick_tile.holder_label, "KDE Quick Tile");
    assert_eq!(quick_tile.safe_fallback, None);

    let hyprland_keep = resolve_with(
        HostPlatform::Kde,
        ShortcutProfile::Hyprland,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &overrides,
        &[],
    );
    assert_binding(&hyprland_keep, ActionId::ToggleFloat, &[]);
    assert_binding(&hyprland_keep, ActionId::ToggleSticky, &["Primary+Shift+V"]);
    // KDE has no approved browser launcher surface, so the profile default is
    // filtered even though Hyprland itself binds Primary+B.
    assert_binding(&hyprland_keep, ActionId::LaunchBrowser, &[]);
    assert_binding(&hyprland_keep, ActionId::LaunchTerminal, &[]);

    let sway_keep = resolve_with(
        HostPlatform::Kde,
        ShortcutProfile::Sway,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &overrides,
        &[],
    );
    assert_binding(&sway_keep, ActionId::ToggleOrientation, &[]);
    assert_binding(&sway_keep, ActionId::ToggleWorkspaceTiling, &["Primary+Y"]);
}

#[test]
fn gnome_keep_os_drops_static_conflicts_and_never_binds_lock() {
    let overrides = ShortcutOverrides::new();

    let cosmic_keep = resolve_with(
        HostPlatform::Gnome,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &overrides,
        &[],
    );
    assert_binding(&cosmic_keep, ActionId::FocusLeft, &[]);
    assert_binding(&cosmic_keep, ActionId::FocusRight, &[]);
    assert_binding(&cosmic_keep, ActionId::MoveLeft, &["Primary+Shift+H"]);
    assert_binding(&cosmic_keep, ActionId::ToggleFloat, &["Primary+G"]);
    assert_binding(&cosmic_keep, ActionId::ToggleMaximize, &[]);
    assert_binding(
        &cosmic_keep,
        ActionId::ToggleWorkspaceTiling,
        &["Primary+Y"],
    );
    assert_binding(&cosmic_keep, ActionId::WorkspaceSelect1, &[]);
    assert_binding(
        &cosmic_keep,
        ActionId::WorkspaceSelectTrailing,
        &["Primary+0"],
    );
    assert_binding(&cosmic_keep, ActionId::WorkspaceSend1, &["Primary+Shift+1"]);

    let cosmic_override = resolve_with(
        HostPlatform::Gnome,
        ShortcutProfile::Cosmic,
        ConflictMode::OverrideOs,
        PrimaryModifierRole::Super,
        &overrides,
        &[],
    );
    assert_binding(
        &cosmic_override,
        ActionId::FocusLeft,
        &["Primary+H", "Primary+Left"],
    );
    assert_binding(&cosmic_override, ActionId::FocusRight, &["Primary+Right"]);
    assert_binding(&cosmic_override, ActionId::WorkspaceSelect1, &["Primary+1"]);

    let hyprland_keep = resolve_with(
        HostPlatform::Gnome,
        ShortcutProfile::Hyprland,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &overrides,
        &[],
    );
    assert_binding(&hyprland_keep, ActionId::ToggleFloat, &[]);
    assert_binding(
        &hyprland_keep,
        ActionId::ToggleMaximize,
        &["Primary+Shift+F"],
    );

    let sway_keep = resolve_with(
        HostPlatform::Gnome,
        ShortcutProfile::Sway,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &overrides,
        &[],
    );
    assert_binding(&sway_keep, ActionId::ToggleFloat, &[]);
    assert_binding(&sway_keep, ActionId::ToggleSticky, &["Primary+Shift+G"]);
}

#[test]
fn windows_keep_os_uses_only_approved_safe_fallbacks() {
    let overrides = ShortcutOverrides::new();

    let cosmic_keep = resolve_with(
        HostPlatform::Windows,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &overrides,
        &[],
    );
    assert_binding(&cosmic_keep, ActionId::ToggleFloat, &["Primary+Ctrl+G"]);
    assert_binding(
        &cosmic_keep,
        ActionId::ToggleFullscreen,
        &["Primary+Ctrl+F11"],
    );
    assert_binding(&cosmic_keep, ActionId::FocusLeft, &[]);
    assert_binding(&cosmic_keep, ActionId::FocusRight, &[]);
    assert_binding(&cosmic_keep, ActionId::MoveLeft, &["Primary+Shift+H"]);
    assert_binding(&cosmic_keep, ActionId::WorkspaceSelect1, &[]);
    assert_binding(&cosmic_keep, ActionId::WorkspaceSend1, &[]);
    assert_binding(
        &cosmic_keep,
        ActionId::WorkspaceSelectPrev,
        &["Primary+Ctrl+H", "Primary+Ctrl+K", "Primary+Ctrl+Up"],
    );
    assert_binding(
        &cosmic_keep,
        ActionId::WorkspaceSendPrev,
        &[
            "Primary+Ctrl+Shift+H",
            "Primary+Ctrl+Shift+K",
            "Primary+Ctrl+Shift+Left",
            "Primary+Ctrl+Shift+Up",
        ],
    );
    assert_binding(&cosmic_keep, ActionId::ToggleMaximize, &[]);
    assert_binding(&cosmic_keep, ActionId::ToggleOrientation, &[]);
    assert_binding(&cosmic_keep, ActionId::ToggleWorkspaceTiling, &[]);
    assert_binding(&cosmic_keep, ActionId::LaunchBrowser, &[]);
    assert_binding(&cosmic_keep, ActionId::LaunchTerminal, &[]);

    let hyprland_keep = resolve_with(
        HostPlatform::Windows,
        ShortcutProfile::Hyprland,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &overrides,
        &[],
    );
    assert_binding(&hyprland_keep, ActionId::ToggleFloat, &["Primary+Ctrl+V"]);
    assert_binding(
        &hyprland_keep,
        ActionId::ToggleFullscreen,
        &["Primary+Ctrl+F"],
    );
    assert_binding(&hyprland_keep, ActionId::ToggleOrientation, &[]);
    assert_binding(
        &hyprland_keep,
        ActionId::LaunchTerminal,
        &["Primary+Ctrl+Q"],
    );
    assert_binding(&hyprland_keep, ActionId::ToggleSticky, &[]);

    let sway_keep = resolve_with(
        HostPlatform::Windows,
        ShortcutProfile::Sway,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &overrides,
        &[],
    );
    assert_binding(
        &sway_keep,
        ActionId::ToggleFloat,
        &["Primary+Ctrl+Shift+Space"],
    );
    assert_binding(&sway_keep, ActionId::ToggleFullscreen, &["Primary+Ctrl+F"]);
    assert_binding(&sway_keep, ActionId::ToggleOrientation, &["Primary+Ctrl+E"]);
    assert_binding(&sway_keep, ActionId::LaunchTerminal, &["Primary+Return"]);

    for keymap in [&cosmic_keep, &hyprland_keep, &sway_keep] {
        for chords in keymap.bindings.values() {
            for chord in chords {
                assert_ne!(chord, &c("Primary+Ctrl+Left"));
                assert_ne!(chord, &c("Primary+Ctrl+Right"));
                assert_ne!(chord, &c("Primary+Ctrl+D"));
            }
        }
    }

    let cosmic_override = resolve_with(
        HostPlatform::Windows,
        ShortcutProfile::Cosmic,
        ConflictMode::OverrideOs,
        PrimaryModifierRole::Super,
        &overrides,
        &[],
    );
    assert_binding(&cosmic_override, ActionId::ToggleFloat, &["Primary+G"]);
    assert_binding(
        &cosmic_override,
        ActionId::ToggleFullscreen,
        &["Primary+F11"],
    );
    assert_binding(
        &cosmic_override,
        ActionId::FocusLeft,
        &["Primary+H", "Primary+Left"],
    );
    assert_binding(
        &cosmic_override,
        ActionId::FocusRight,
        &["Primary+L", "Primary+Right"],
    );
    let lock = find_conflict(&cosmic_override, ActionId::FocusRight, c("Primary+L"))
        .expect("Windows profile lock chord must still require native opt-in");
    assert_eq!(lock.severity, ConflictSeverity::UninterceptableOptIn);
}

#[test]
fn windows_override_os_warns_that_shift_v_cycles_notifications() {
    let windows_override = resolve_with(
        HostPlatform::Windows,
        ShortcutProfile::Hyprland,
        ConflictMode::OverrideOs,
        PrimaryModifierRole::Super,
        &ShortcutOverrides::new(),
        &[],
    );
    assert_binding(
        &windows_override,
        ActionId::ToggleSticky,
        &["Primary+Shift+V"],
    );
    assert_binding(&windows_override, ActionId::ToggleFloat, &["Primary+V"]);
    let cycle = find_conflict(
        &windows_override,
        ActionId::ToggleSticky,
        c("Primary+Shift+V"),
    )
    .expect("Windows notifications cycle override warning");
    assert_eq!(cycle.severity, ConflictSeverity::Overrideable);
    assert_eq!(cycle.holder_label, "Windows Notifications Cycle");
    assert_eq!(cycle.safe_fallback, None);

    let kde_keep = resolve_with(
        HostPlatform::Kde,
        ShortcutProfile::Hyprland,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &ShortcutOverrides::new(),
        &[],
    );
    assert_binding(&kde_keep, ActionId::ToggleSticky, &["Primary+Shift+V"]);
    assert!(find_conflict(&kde_keep, ActionId::ToggleSticky, c("Primary+Shift+V")).is_none());
}

#[test]
fn macos_control_keep_os_keeps_non_conflicting_siblings() {
    let overrides = ShortcutOverrides::new();

    let control_keep = resolve_with(
        HostPlatform::MacOs,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Control,
        &overrides,
        &[],
    );
    assert_binding(&control_keep, ActionId::FocusLeft, &["Primary+H"]);
    assert_binding(&control_keep, ActionId::WorkspaceSelect1, &[]);
    assert_binding(
        &control_keep,
        ActionId::WorkspaceSend1,
        &["Primary+Shift+1"],
    );
    assert_binding(
        &control_keep,
        ActionId::WorkspaceSelectPrev,
        &[
            "Primary+Ctrl+H",
            "Primary+Ctrl+K",
            "Primary+Ctrl+Left",
            "Primary+Ctrl+Up",
        ],
    );

    let control_override = resolve_with(
        HostPlatform::MacOs,
        ShortcutProfile::Cosmic,
        ConflictMode::OverrideOs,
        PrimaryModifierRole::Control,
        &overrides,
        &[],
    );
    assert_binding(
        &control_override,
        ActionId::FocusLeft,
        &["Primary+H", "Primary+Left"],
    );
    assert_binding(
        &control_override,
        ActionId::WorkspaceSelect1,
        &["Primary+1"],
    );
    let mission_control = find_conflict(&control_override, ActionId::FocusLeft, c("Primary+Left"))
        .expect("macOS Mission Control conflict");
    assert_eq!(mission_control.severity, ConflictSeverity::Overrideable);
    assert_eq!(mission_control.holder_label, "macOS Mission Control");
}

#[test]
fn macos_command_advisories_keep_bindings_in_both_modes() {
    let overrides = ShortcutOverrides::new();

    for conflict_mode in ConflictMode::ALL {
        let keymap = resolve_with(
            HostPlatform::MacOs,
            ShortcutProfile::Cosmic,
            conflict_mode,
            PrimaryModifierRole::Command,
            &overrides,
            &[],
        );
        assert_binding(&keymap, ActionId::FocusLeft, &["Primary+H", "Primary+Left"]);
        assert_binding(&keymap, ActionId::ToggleMaximize, &["Primary+M"]);

        let cmd_h =
            find_conflict(&keymap, ActionId::FocusLeft, c("Primary+H")).expect("Cmd+H advisory");
        assert_eq!(cmd_h.severity, ConflictSeverity::Overrideable);
        assert_eq!(cmd_h.holder_label, "macOS Application Shortcuts");
        assert_eq!(cmd_h.safe_fallback, None);
        assert!(!cmd_h.is_blocker());

        let cmd_m = find_conflict(&keymap, ActionId::ToggleMaximize, c("Primary+M"))
            .expect("Cmd+M advisory");
        assert_eq!(cmd_m.severity, ConflictSeverity::Overrideable);
    }

    let option_mode = resolve_with(
        HostPlatform::MacOs,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Option,
        &overrides,
        &[],
    );
    assert_binding(
        &option_mode,
        ActionId::FocusLeft,
        &["Primary+H", "Primary+Left"],
    );
    assert!(option_mode.conflicts.is_empty());
}

#[test]
fn macos_launchers_are_supported_but_unbound_by_default() {
    for profile in ShortcutProfile::ALL {
        for conflict_mode in ConflictMode::ALL {
            let keymap = resolve_default(HostPlatform::MacOs, profile, conflict_mode);
            assert!(keymap.bindings.contains_key(&ActionId::LaunchBrowser));
            assert!(keymap.bindings.contains_key(&ActionId::LaunchTerminal));
            assert_binding(&keymap, ActionId::LaunchBrowser, &[]);
            assert_binding(&keymap, ActionId::LaunchTerminal, &[]);
        }
    }

    let overrides: ShortcutOverrides = BTreeMap::from([
        (ActionId::LaunchBrowser, chord_list(&["Primary+Alt+B"])),
        (ActionId::LaunchTerminal, chord_list(&["Primary+Alt+T"])),
    ]);
    let keymap = resolve_with(
        HostPlatform::MacOs,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Control,
        &overrides,
        &[],
    );
    assert_binding(&keymap, ActionId::LaunchBrowser, &["Primary+Alt+B"]);
    assert_binding(&keymap, ActionId::LaunchTerminal, &["Primary+Alt+T"]);
}

#[test]
fn profile_defaults_cannot_unconditionally_arm_lock_chords() {
    for host in [HostPlatform::Gnome, HostPlatform::Windows] {
        for profile in ShortcutProfile::ALL {
            for conflict_mode in ConflictMode::ALL {
                let keymap = resolve_default(host, profile, conflict_mode);
                let lock = c("Primary+L");
                for (&action, chords) in &keymap.bindings {
                    if chords.contains(&lock) {
                        assert_eq!(host, HostPlatform::Windows);
                        assert_eq!(conflict_mode, ConflictMode::OverrideOs);
                        assert_eq!(
                            find_conflict(&keymap, action, lock).map(|conflict| conflict.severity),
                            Some(ConflictSeverity::UninterceptableOptIn)
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn exact_overrides_survive_host_protection_with_typed_warnings() {
    let windows_lock: ShortcutOverrides = BTreeMap::from([(
        ActionId::FocusRight,
        chord_list(&["Primary+L", "Primary+Right"]),
    )]);
    for conflict_mode in ConflictMode::ALL {
        let keymap = resolve_with(
            HostPlatform::Windows,
            ShortcutProfile::Cosmic,
            conflict_mode,
            PrimaryModifierRole::Super,
            &windows_lock,
            &[],
        );
        assert_binding(
            &keymap,
            ActionId::FocusRight,
            &["Primary+L", "Primary+Right"],
        );
        // Resolution never reads the host allow_win_l opt-in. It preserves the
        // exact override and surfaces the typed reserved warning; Apply owns
        // the runtime opt-in/refusal decision.
        let lock = find_conflict(&keymap, ActionId::FocusRight, c("Primary+L"))
            .expect("Windows lock warning");
        assert_eq!(lock.severity, ConflictSeverity::UninterceptableOptIn);
        assert_eq!(lock.safe_fallback, None);
        assert!(!lock.is_blocker());
    }

    let gnome_lock: ShortcutOverrides =
        BTreeMap::from([(ActionId::FocusRight, chord_list(&["Primary+L"]))]);
    for conflict_mode in ConflictMode::ALL {
        let keymap = resolve_with(
            HostPlatform::Gnome,
            ShortcutProfile::Cosmic,
            conflict_mode,
            PrimaryModifierRole::Super,
            &gnome_lock,
            &[],
        );
        assert_binding(&keymap, ActionId::FocusRight, &["Primary+L"]);
        let lock = find_conflict(&keymap, ActionId::FocusRight, c("Primary+L"))
            .expect("GNOME lock blocker");
        assert_eq!(lock.severity, ConflictSeverity::Blocker);
        assert!(lock.is_blocker());
    }

    let kde_lock: ShortcutOverrides =
        BTreeMap::from([(ActionId::FocusRight, chord_list(&["Primary+L"]))]);
    for conflict_mode in ConflictMode::ALL {
        let keymap = resolve_with(
            HostPlatform::Kde,
            ShortcutProfile::Cosmic,
            conflict_mode,
            PrimaryModifierRole::Super,
            &kde_lock,
            &[],
        );
        assert_binding(&keymap, ActionId::FocusRight, &["Primary+L"]);
        let lock = find_conflict(&keymap, ActionId::FocusRight, c("Primary+L"))
            .expect("KDE relocation warning");
        assert_eq!(lock.severity, ConflictSeverity::Relocatable);
    }

    let mac_mission_control: ShortcutOverrides = BTreeMap::from([(
        ActionId::FocusLeft,
        chord_list(&["Primary+Left", "Primary+H"]),
    )]);
    let macos = resolve_with(
        HostPlatform::MacOs,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Control,
        &mac_mission_control,
        &[],
    );
    assert_binding(&macos, ActionId::FocusLeft, &["Primary+Left", "Primary+H"]);
    let mac_conflict = find_conflict(&macos, ActionId::FocusLeft, c("Primary+Left"))
        .expect("macOS override warning");
    assert_eq!(mac_conflict.severity, ConflictSeverity::Overrideable);

    let cmd_q: ShortcutOverrides =
        BTreeMap::from([(ActionId::LaunchTerminal, chord_list(&["Primary+Q"]))]);
    let command = resolve_with(
        HostPlatform::MacOs,
        ShortcutProfile::Hyprland,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Command,
        &cmd_q,
        &[],
    );
    assert_binding(&command, ActionId::LaunchTerminal, &["Primary+Q"]);
    let cmd_q_conflict =
        find_conflict(&command, ActionId::LaunchTerminal, c("Primary+Q")).expect("Cmd+Q advisory");
    assert_eq!(cmd_q_conflict.holder_label, "macOS Application Shortcuts");

    let xbox_override: ShortcutOverrides =
        BTreeMap::from([(ActionId::ToggleFloat, chord_list(&["Primary+G"]))]);
    let xbox = resolve_with(
        HostPlatform::Windows,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &xbox_override,
        &[],
    );
    assert_binding(&xbox, ActionId::ToggleFloat, &["Primary+G"]);
    assert!(
        xbox.conflicts
            .iter()
            .all(|conflict| conflict.action != ActionId::ToggleFloat)
    );

    let windows_search: ShortcutOverrides =
        BTreeMap::from([(ActionId::LaunchTerminal, chord_list(&["Primary+Q"]))]);
    let search = resolve_with(
        HostPlatform::Windows,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &windows_search,
        &[],
    );
    assert_binding(&search, ActionId::LaunchTerminal, &["Primary+Q"]);
    let search_conflict = find_conflict(&search, ActionId::LaunchTerminal, c("Primary+Q"))
        .expect("Windows Search override warning");
    assert_eq!(search_conflict.severity, ConflictSeverity::Overrideable);
    assert_eq!(search_conflict.safe_fallback, Some(c("Primary+Ctrl+Q")));
}

#[test]
fn empty_override_disables_without_a_fallback() {
    let overrides: ShortcutOverrides = BTreeMap::from([
        (ActionId::ToggleFloat, Vec::new()),
        (ActionId::LaunchBrowser, Vec::new()),
    ]);
    let keymap = resolve_with(
        HostPlatform::Windows,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &overrides,
        &[],
    );
    assert_binding(&keymap, ActionId::ToggleFloat, &[]);
    assert_binding(&keymap, ActionId::LaunchBrowser, &[]);
    assert!(
        keymap
            .conflicts
            .iter()
            .all(|conflict| conflict.action != ActionId::ToggleFloat)
    );
}

#[test]
fn fallbacks_never_displace_accepted_overrides_or_blocked_targets() {
    let claimed: ShortcutOverrides =
        BTreeMap::from([(ActionId::LaunchTerminal, chord_list(&["Primary+Ctrl+G"]))]);
    let keymap = resolve_with(
        HostPlatform::Windows,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &claimed,
        &[],
    );
    assert_binding(&keymap, ActionId::LaunchTerminal, &["Primary+Ctrl+G"]);
    assert_binding(&keymap, ActionId::ToggleFloat, &[]);

    let live_blocked = [live_conflict(
        ActionId::ToggleFloat,
        "Primary+Ctrl+G",
        ConflictSeverity::Overrideable,
        None,
    )];
    let keymap = resolve_with(
        HostPlatform::Windows,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &ShortcutOverrides::new(),
        &live_blocked,
    );
    assert_binding(&keymap, ActionId::ToggleFloat, &[]);

    let unapproved_live_fallback = [live_conflict(
        ActionId::ToggleFloat,
        "Primary+G",
        ConflictSeverity::Overrideable,
        Some("Primary+Ctrl+J"),
    )];
    let keymap = resolve_with(
        HostPlatform::Windows,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &ShortcutOverrides::new(),
        &unapproved_live_fallback,
    );
    assert_binding(&keymap, ActionId::ToggleFloat, &["Primary+Ctrl+G"]);
}

#[test]
fn live_conflicts_never_supply_replacement_chords() {
    let kde_live = [live_conflict(
        ActionId::ToggleMaximize,
        "Primary+M",
        ConflictSeverity::Overrideable,
        Some("Primary+Ctrl+M"),
    )];
    let kde_keep = resolve_with(
        HostPlatform::Kde,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &ShortcutOverrides::new(),
        &kde_live,
    );
    assert_binding(&kde_keep, ActionId::ToggleMaximize, &[]);

    let macos_live = [live_conflict(
        ActionId::FocusLeft,
        "Primary+Left",
        ConflictSeverity::Overrideable,
        Some("Primary+Ctrl+N"),
    )];
    let macos_keep = resolve_with(
        HostPlatform::MacOs,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Control,
        &ShortcutOverrides::new(),
        &macos_live,
    );
    assert_binding(&macos_keep, ActionId::FocusLeft, &["Primary+H"]);

    let gnome_live = [live_conflict(
        ActionId::WorkspaceSelectPrev,
        "Primary+Ctrl+Left",
        ConflictSeverity::Overrideable,
        Some("Primary+Ctrl+N"),
    )];
    let gnome_keep = resolve_with(
        HostPlatform::Gnome,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &ShortcutOverrides::new(),
        &gnome_live,
    );
    assert_binding(
        &gnome_keep,
        ActionId::WorkspaceSelectPrev,
        &["Primary+Ctrl+H", "Primary+Ctrl+K", "Primary+Ctrl+Up"],
    );

    let windows_live = [live_conflict(
        ActionId::ToggleMaximize,
        "Primary+M",
        ConflictSeverity::Overrideable,
        Some("Primary+Ctrl+M"),
    )];
    let windows_keep = resolve_with(
        HostPlatform::Windows,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &ShortcutOverrides::new(),
        &windows_live,
    );
    assert_binding(&windows_keep, ActionId::ToggleMaximize, &[]);

    let lock_live = [live_conflict(
        ActionId::FocusRight,
        "Primary+L",
        ConflictSeverity::Overrideable,
        Some("Primary+Ctrl+L"),
    )];
    let lock_keep = resolve_with(
        HostPlatform::Windows,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &ShortcutOverrides::new(),
        &lock_live,
    );
    assert_binding(&lock_keep, ActionId::FocusRight, &[]);
}

#[test]
fn approved_windows_fallbacks_are_static_single_chord_and_never_reserved() {
    for profile in ShortcutProfile::ALL {
        for action in [
            ActionId::ToggleFloat,
            ActionId::ToggleFullscreen,
            ActionId::ToggleOrientation,
            ActionId::LaunchTerminal,
        ] {
            assert_eq!(
                profile_defaults(profile, action).len(),
                1,
                "{profile:?} {action:?} has a fallback tie"
            );
        }
    }

    for rule in HostPlatform::Windows.static_conflicts() {
        if let Some(fallback) = rule.fallback {
            let physical = PhysicalChord {
                modifiers: PrimaryModifierRole::Super.resolve(fallback.modifiers),
                key: fallback.key,
            };
            assert!(
                !HostPlatform::Windows
                    .reserved_fallback_targets()
                    .contains(&physical),
                "{} uses a reserved fallback target",
                rule.holder_label
            );
        }
    }

    for reserved in ["Primary+Ctrl+Left", "Primary+Ctrl+Right", "Primary+Ctrl+D"] {
        let physical = PhysicalChord {
            modifiers: PrimaryModifierRole::Super.resolve(c(reserved).modifiers),
            key: c(reserved).key,
        };
        assert!(
            HostPlatform::Windows
                .reserved_fallback_targets()
                .contains(&physical)
        );
    }
}

#[test]
fn live_evidence_drives_conditional_kde_and_gnome_arms() {
    let no_live = resolve_default(
        HostPlatform::Kde,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
    );
    assert_binding(&no_live, ActionId::ToggleMaximize, &["Primary+M"]);
    assert!(
        no_live
            .conflicts
            .iter()
            .all(|conflict| conflict.action != ActionId::ToggleMaximize)
    );

    let kde_live = [live_conflict(
        ActionId::ToggleMaximize,
        "Primary+M",
        ConflictSeverity::Overrideable,
        None,
    )];
    let kde_keep = resolve_with(
        HostPlatform::Kde,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &ShortcutOverrides::new(),
        &kde_live,
    );
    assert_binding(&kde_keep, ActionId::ToggleMaximize, &[]);

    let kde_override = resolve_with(
        HostPlatform::Kde,
        ShortcutProfile::Cosmic,
        ConflictMode::OverrideOs,
        PrimaryModifierRole::Super,
        &ShortcutOverrides::new(),
        &kde_live,
    );
    assert_binding(&kde_override, ActionId::ToggleMaximize, &["Primary+M"]);
    let kde_warning = find_conflict(&kde_override, ActionId::ToggleMaximize, c("Primary+M"))
        .expect("live KDE monocle warning");
    assert_eq!(kde_warning.severity, ConflictSeverity::Overrideable);

    let gnome_live = [live_conflict(
        ActionId::WorkspaceSelectPrev,
        "Primary+Ctrl+Left",
        ConflictSeverity::Overrideable,
        None,
    )];
    let gnome_keep = resolve_with(
        HostPlatform::Gnome,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &ShortcutOverrides::new(),
        &gnome_live,
    );
    assert_binding(
        &gnome_keep,
        ActionId::WorkspaceSelectPrev,
        &["Primary+Ctrl+H", "Primary+Ctrl+K", "Primary+Ctrl+Up"],
    );
    let gnome_override = resolve_with(
        HostPlatform::Gnome,
        ShortcutProfile::Cosmic,
        ConflictMode::OverrideOs,
        PrimaryModifierRole::Super,
        &ShortcutOverrides::new(),
        &gnome_live,
    );
    assert_binding(
        &gnome_override,
        ActionId::WorkspaceSelectPrev,
        &[
            "Primary+Ctrl+H",
            "Primary+Ctrl+K",
            "Primary+Ctrl+Left",
            "Primary+Ctrl+Up",
        ],
    );
    assert!(
        find_conflict(
            &gnome_override,
            ActionId::WorkspaceSelectPrev,
            c("Primary+Ctrl+Left")
        )
        .is_some()
    );
}

#[test]
fn xbox_static_policy_never_raises_containment_warnings() {
    for profile in ShortcutProfile::ALL {
        for conflict_mode in ConflictMode::ALL {
            let keymap = resolve_default(HostPlatform::Windows, profile, conflict_mode);
            assert!(
                keymap
                    .conflicts
                    .iter()
                    .all(|conflict| conflict.severity != ConflictSeverity::IncompleteContainment),
                "{profile:?} {conflict_mode:?}"
            );
            assert!(
                keymap
                    .conflicts
                    .iter()
                    .all(|conflict| conflict.holder_label != "Xbox Game Bar"
                        && conflict.holder_label != "Xbox Mode"),
                "{profile:?} {conflict_mode:?}"
            );
        }
    }

    let positive_live = [live_conflict(
        ActionId::ToggleFloat,
        "Primary+G",
        ConflictSeverity::IncompleteContainment,
        Some("Primary+Ctrl+J"),
    )];
    let override_os = resolve_with(
        HostPlatform::Windows,
        ShortcutProfile::Cosmic,
        ConflictMode::OverrideOs,
        PrimaryModifierRole::Super,
        &ShortcutOverrides::new(),
        &positive_live,
    );
    assert_binding(&override_os, ActionId::ToggleFloat, &["Primary+G"]);
    let containment = find_conflict(&override_os, ActionId::ToggleFloat, c("Primary+G"))
        .expect("positive Xbox containment warning");
    assert_eq!(
        containment.severity,
        ConflictSeverity::IncompleteContainment
    );

    let keep_os = resolve_with(
        HostPlatform::Windows,
        ShortcutProfile::Cosmic,
        ConflictMode::KeepOs,
        PrimaryModifierRole::Super,
        &ShortcutOverrides::new(),
        &positive_live,
    );
    assert_binding(&keep_os, ActionId::ToggleFloat, &["Primary+Ctrl+G"]);
}

#[test]
fn inconsistent_role_requests_are_refused() {
    let overrides = ShortcutOverrides::new();

    let macos = host_capabilities(HostPlatform::MacOs);
    let error = resolve_keymap(&ResolveRequest {
        capabilities: &macos,
        profile: ShortcutProfile::Cosmic,
        conflict_mode: ConflictMode::OverrideOs,
        primary_role: PrimaryModifierRole::Super,
        overrides: &overrides,
        live_conflicts: &[],
        static_conflicts: HostPlatform::MacOs.static_conflicts(),
        reserved_fallback_targets: HostPlatform::MacOs.reserved_fallback_targets(),
    })
    .unwrap_err();
    assert_eq!(
        error,
        ResolveError::UnsupportedPrimaryRole {
            role: PrimaryModifierRole::Super,
        }
    );

    let windows = host_capabilities(HostPlatform::Windows);
    assert_eq!(
        windows.allowed_primary_roles,
        vec![PrimaryModifierRole::Super]
    );
    let error = resolve_keymap(&ResolveRequest {
        capabilities: &windows,
        profile: ShortcutProfile::Cosmic,
        conflict_mode: ConflictMode::OverrideOs,
        primary_role: PrimaryModifierRole::Control,
        overrides: &overrides,
        live_conflicts: &[],
        static_conflicts: HostPlatform::Windows.static_conflicts(),
        reserved_fallback_targets: HostPlatform::Windows.reserved_fallback_targets(),
    })
    .unwrap_err();
    assert_eq!(
        error,
        ResolveError::UnsupportedPrimaryRole {
            role: PrimaryModifierRole::Control,
        }
    );
}

#[test]
fn macos_static_conflicts_cover_both_physical_groups_in_every_role() {
    // Regression for the role-keyed macOS tables: every rule is a physical
    // chord, so each role must surface both the Control-arrow/digit group and
    // the Command-application group through its own logical modifier names.
    let cases: [(PrimaryModifierRole, &str, &str, [&str; 3]); 3] = [
        (
            PrimaryModifierRole::Control,
            "Primary+Left",
            "Primary+1",
            ["Ctrl+Q", "Ctrl+H", "Ctrl+M"],
        ),
        (
            PrimaryModifierRole::Command,
            "Ctrl+Left",
            "Ctrl+1",
            ["Primary+Q", "Primary+H", "Primary+M"],
        ),
        (
            PrimaryModifierRole::Option,
            "Ctrl+Left",
            "Ctrl+1",
            ["Alt+Q", "Alt+H", "Alt+M"],
        ),
    ];
    for (role, mission_chord, desktop_chord, app_chords) in cases {
        let overrides: ShortcutOverrides = BTreeMap::from([
            (
                ActionId::FocusLeft,
                chord_list(&[mission_chord, app_chords[0], app_chords[1], app_chords[2]]),
            ),
            (ActionId::WorkspaceSelect1, chord_list(&[desktop_chord])),
        ]);
        let keymap = resolve_with(
            HostPlatform::MacOs,
            ShortcutProfile::Cosmic,
            ConflictMode::KeepOs,
            role,
            &overrides,
            &[],
        );
        let mission =
            find_conflict(&keymap, ActionId::FocusLeft, c(mission_chord)).unwrap_or_else(|| {
                panic!("{role:?} missing Mission Control warning for {mission_chord}")
            });
        assert_eq!(mission.holder_label, "macOS Mission Control");
        for app_chord in app_chords {
            let app = find_conflict(&keymap, ActionId::FocusLeft, c(app_chord))
                .unwrap_or_else(|| panic!("{role:?} missing application warning for {app_chord}"));
            assert_eq!(app.holder_label, "macOS Application Shortcuts");
        }
        let desktop = find_conflict(&keymap, ActionId::WorkspaceSelect1, c(desktop_chord))
            .unwrap_or_else(|| panic!("{role:?} missing Desktop warning for {desktop_chord}"));
        assert_eq!(desktop.holder_label, "macOS Desktop Shortcut");
    }
}

#[test]
fn lock_opt_in_wording_is_accurate_for_defaults_and_overrides() {
    let expected = "This lock chord is reserved by the host and requires explicit opt-in before interception is attempted.";
    let defaults = resolve_with(
        HostPlatform::Windows,
        ShortcutProfile::Cosmic,
        ConflictMode::OverrideOs,
        PrimaryModifierRole::Super,
        &ShortcutOverrides::new(),
        &[],
    );
    let default_lock = find_conflict(&defaults, ActionId::FocusRight, c("Primary+L"))
        .expect("Windows profile lock warning");
    assert_eq!(default_lock.consequence, expected);

    let overrides: ShortcutOverrides =
        BTreeMap::from([(ActionId::FocusRight, chord_list(&["Primary+L"]))]);
    for conflict_mode in ConflictMode::ALL {
        let keymap = resolve_with(
            HostPlatform::Windows,
            ShortcutProfile::Cosmic,
            conflict_mode,
            PrimaryModifierRole::Super,
            &overrides,
            &[],
        );
        let lock = find_conflict(&keymap, ActionId::FocusRight, c("Primary+L"))
            .expect("explicit override lock warning");
        assert_eq!(lock.consequence, expected);
    }
}

#[test]
fn host_labels_match_native_modifier_names() {
    use tiler_core::shortcuts::ModifierLabels;

    let labels: ModifierLabels = HostPlatform::Kde.modifier_labels();
    assert_eq!(labels.super_or_cmd, "Meta");
    assert_eq!(labels.ctrl, "Ctrl");
    assert_eq!(labels.alt_or_opt, "Alt");
    assert_eq!(labels.shift, "Shift");
    assert_eq!(HostPlatform::Gnome.modifier_labels().super_or_cmd, "Super");
    assert_eq!(HostPlatform::Windows.modifier_labels().super_or_cmd, "Win");
    let macos = HostPlatform::MacOs.modifier_labels();
    assert_eq!(macos.super_or_cmd, "Cmd");
    assert_eq!(macos.alt_or_opt, "Opt");

    let tab = c("Primary+Ctrl+Alt+Shift+Tab");
    for (host, role, expected) in [
        (
            HostPlatform::Kde,
            PrimaryModifierRole::Super,
            "Meta+Ctrl+Alt+Shift+Tab",
        ),
        (
            HostPlatform::Gnome,
            PrimaryModifierRole::Super,
            "Super+Ctrl+Alt+Shift+Tab",
        ),
        (
            HostPlatform::Windows,
            PrimaryModifierRole::Super,
            "Win+Ctrl+Alt+Shift+Tab",
        ),
        (
            HostPlatform::MacOs,
            PrimaryModifierRole::Super,
            "Cmd+Ctrl+Opt+Shift+Tab",
        ),
        (
            HostPlatform::MacOs,
            PrimaryModifierRole::Control,
            "Ctrl+Cmd+Opt+Shift+Tab",
        ),
        (
            HostPlatform::MacOs,
            PrimaryModifierRole::Command,
            "Cmd+Ctrl+Opt+Shift+Tab",
        ),
        (
            HostPlatform::MacOs,
            PrimaryModifierRole::Option,
            "Opt+Ctrl+Cmd+Shift+Tab",
        ),
    ] {
        assert_eq!(
            tab.format_with_labels(host.modifier_labels(), role),
            expected
        );
    }

    assert_eq!(
        c("Primary+Ctrl+Tab").format_with_labels(
            HostPlatform::MacOs.modifier_labels(),
            PrimaryModifierRole::Control
        ),
        "Ctrl+Cmd+Tab",
        "must never render Primary+Ctrl on macOS"
    );
    assert_eq!(
        c("Primary+Alt+H").format_with_labels(
            HostPlatform::MacOs.modifier_labels(),
            PrimaryModifierRole::Control
        ),
        "Ctrl+Opt+H"
    );
    assert_eq!(
        c("Primary+Ctrl+Alt+H").format_with_labels(
            HostPlatform::MacOs.modifier_labels(),
            PrimaryModifierRole::Option
        ),
        "Opt+Ctrl+Cmd+H"
    );
    assert_eq!(
        c("Primary+H").format_with_labels(
            HostPlatform::Kde.modifier_labels(),
            PrimaryModifierRole::Super
        ),
        "Meta+H"
    );
    assert_eq!(
        c("Primary+Shift+1").format_with_labels(
            HostPlatform::Kde.modifier_labels(),
            PrimaryModifierRole::Super
        ),
        "Meta+Shift+1"
    );
    assert_eq!(
        c("Shift+F1").format_with_labels(
            HostPlatform::Windows.modifier_labels(),
            PrimaryModifierRole::Super
        ),
        "Shift+F1"
    );
    assert_eq!(
        c("F1").format_with_labels(
            HostPlatform::Gnome.modifier_labels(),
            PrimaryModifierRole::Super
        ),
        "F1"
    );
}
