use super::super::ModifierMask;
use super::*;
use std::collections::{BTreeMap, BTreeSet};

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

fn physical(super_or_cmd: bool, ctrl: bool, alt_or_opt: bool, shift: bool) -> PhysicalModifiers {
    PhysicalModifiers {
        super_or_cmd,
        ctrl,
        alt_or_opt,
        shift,
    }
}

fn physical_chord(modifiers: PhysicalModifiers, key: KeyCode) -> PhysicalChord {
    PhysicalChord { modifiers, key }
}

fn capabilities_with(
    roles: &[PrimaryModifierRole],
    default: PrimaryModifierRole,
    default_unbound: &[ActionId],
) -> ShortcutHostCapabilities {
    ShortcutHostCapabilities {
        supported_actions: ActionId::ALL.into_iter().collect(),
        default_unbound_actions: default_unbound.iter().copied().collect(),
        allowed_primary_roles: roles.to_vec(),
        default_primary_role: default,
        requires_explicit_host_apply: true,
        supports_live_conflict_probe: true,
        supports_uninstall_restore: true,
    }
}

fn super_capabilities() -> ShortcutHostCapabilities {
    capabilities_with(
        &[PrimaryModifierRole::Super],
        PrimaryModifierRole::Super,
        &[],
    )
}

fn all_role_capabilities() -> ShortcutHostCapabilities {
    capabilities_with(
        &[
            PrimaryModifierRole::Super,
            PrimaryModifierRole::Control,
            PrimaryModifierRole::Command,
            PrimaryModifierRole::Option,
        ],
        PrimaryModifierRole::Super,
        &[],
    )
}

static EMPTY_OVERRIDES: ShortcutOverrides = BTreeMap::new();

struct RequestFixture<'a> {
    request: ResolveRequest<'a>,
}

impl<'a> RequestFixture<'a> {
    fn new(capabilities: &'a ShortcutHostCapabilities) -> Self {
        Self {
            request: ResolveRequest {
                capabilities,
                profile: ShortcutProfile::Cosmic,
                conflict_mode: ConflictMode::OverrideOs,
                primary_role: PrimaryModifierRole::Super,
                overrides: &EMPTY_OVERRIDES,
                live_conflicts: &[],
                static_conflicts: &[],
                reserved_fallback_targets: &[],
            },
        }
    }

    fn profile(mut self, profile: ShortcutProfile) -> Self {
        self.request.profile = profile;
        self
    }

    fn mode(mut self, mode: ConflictMode) -> Self {
        self.request.conflict_mode = mode;
        self
    }

    fn role(mut self, role: PrimaryModifierRole) -> Self {
        self.request.primary_role = role;
        self
    }

    fn overrides(mut self, overrides: &'a ShortcutOverrides) -> Self {
        self.request.overrides = overrides;
        self
    }

    fn live(mut self, live_conflicts: &'a [HostConflict]) -> Self {
        self.request.live_conflicts = live_conflicts;
        self
    }

    fn rules(mut self, static_conflicts: &'a [StaticConflictRule]) -> Self {
        self.request.static_conflicts = static_conflicts;
        self
    }

    fn reserved(mut self, reserved_fallback_targets: &'a [PhysicalChord]) -> Self {
        self.request.reserved_fallback_targets = reserved_fallback_targets;
        self
    }

    fn resolve(self) -> ResolvedKeymap {
        resolve_keymap(&self.request).unwrap()
    }

    fn try_resolve(self) -> Result<ResolvedKeymap, ResolveError> {
        resolve_keymap(&self.request)
    }
}

fn drop_rule(
    modifiers: PhysicalModifiers,
    key: KeyCode,
    holder_label: &'static str,
) -> StaticConflictRule {
    StaticConflictRule {
        chord: physical_chord(modifiers, key),
        policy: KeepOsPolicy::Drop,
        severity: ConflictSeverity::Overrideable,
        fallback: None,
        holder_label,
        consequence: "Test take-over consequence.",
        warn_when_kept: true,
    }
}

fn fallback_rule(
    modifiers: PhysicalModifiers,
    key: KeyCode,
    holder_label: &'static str,
    fallback: Chord,
) -> StaticConflictRule {
    StaticConflictRule {
        fallback: Some(fallback),
        ..drop_rule(modifiers, key, holder_label)
    }
}

fn blocker_rule(
    modifiers: PhysicalModifiers,
    key: KeyCode,
    holder_label: &'static str,
) -> StaticConflictRule {
    StaticConflictRule {
        policy: KeepOsPolicy::Unoverrideable,
        severity: ConflictSeverity::Blocker,
        warn_when_kept: true,
        ..drop_rule(modifiers, key, holder_label)
    }
}

fn advisory_rule(
    modifiers: PhysicalModifiers,
    key: KeyCode,
    holder_label: &'static str,
) -> StaticConflictRule {
    StaticConflictRule {
        policy: KeepOsPolicy::Advisory,
        warn_when_kept: true,
        ..drop_rule(modifiers, key, holder_label)
    }
}

#[test]
fn conflict_mode_tokens_round_trip_and_accept_legacy_aliases() {
    assert_eq!(ConflictMode::default(), ConflictMode::OverrideOs);
    assert_eq!(ConflictMode::OverrideOs.as_str(), "override-os");
    assert_eq!(ConflictMode::KeepOs.as_str(), "keep-os");

    for mode in ConflictMode::ALL {
        assert_eq!(ConflictMode::parse(mode.as_str()), Some(mode));
    }
    assert_eq!(
        ConflictMode::parse("authentic"),
        Some(ConflictMode::OverrideOs)
    );
    assert_eq!(
        ConflictMode::parse("compatible"),
        Some(ConflictMode::KeepOs)
    );
    assert_eq!(
        ConflictMode::parse("OVERRIDE-OS"),
        Some(ConflictMode::OverrideOs)
    );
    assert_eq!(ConflictMode::parse("keep"), None);
    assert_eq!(ConflictMode::parse(""), None);
}

#[test]
fn every_supported_combination_resolves_without_physical_duplicates() {
    let capabilities = all_role_capabilities();
    for &primary_role in &capabilities.allowed_primary_roles {
        for profile in ShortcutProfile::ALL {
            for conflict_mode in ConflictMode::ALL {
                let overrides = ShortcutOverrides::new();
                let keymap = RequestFixture::new(&capabilities)
                    .profile(profile)
                    .mode(conflict_mode)
                    .role(primary_role)
                    .overrides(&overrides)
                    .resolve();

                assert!(
                    detect_duplicates(&keymap).is_empty(),
                    "{primary_role:?} {profile:?} {conflict_mode:?}"
                );
                for action in ActionId::ALL {
                    assert_eq!(
                        keymap.bindings.contains_key(&action),
                        capabilities.supports(action),
                        "{action:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn capabilities_filter_defaults_and_overrides() {
    let mut capabilities = super_capabilities();
    assert!(capabilities.supported_actions.remove(&ActionId::FocusLeft));
    let overrides: ShortcutOverrides =
        BTreeMap::from([(ActionId::FocusLeft, chord_list(&["Primary+H"]))]);
    let keymap = RequestFixture::new(&capabilities)
        .overrides(&overrides)
        .resolve();
    assert!(!keymap.bindings.contains_key(&ActionId::FocusLeft));
    assert!(keymap.chords(ActionId::FocusLeft).is_empty());
}

#[test]
fn default_unbound_actions_are_supported_but_unbound_until_overridden() {
    let capabilities = capabilities_with(
        &[PrimaryModifierRole::Super],
        PrimaryModifierRole::Super,
        &[ActionId::LaunchBrowser],
    );
    assert!(capabilities.supports(ActionId::LaunchBrowser));
    assert!(
        capabilities
            .default_unbound_actions
            .contains(&ActionId::LaunchBrowser)
    );

    for conflict_mode in ConflictMode::ALL {
        let keymap = RequestFixture::new(&capabilities)
            .mode(conflict_mode)
            .resolve();
        assert_binding(&keymap, ActionId::LaunchBrowser, &[]);
    }

    let overrides: ShortcutOverrides =
        BTreeMap::from([(ActionId::LaunchBrowser, chord_list(&["Primary+Alt+B"]))]);
    let keymap = RequestFixture::new(&capabilities)
        .mode(ConflictMode::KeepOs)
        .overrides(&overrides)
        .resolve();
    assert_binding(&keymap, ActionId::LaunchBrowser, &["Primary+Alt+B"]);
}

#[test]
fn static_conflicts_match_physical_chords_across_every_role() {
    let static_conflicts = [advisory_rule(
        physical(true, false, false, false),
        KeyCode::KeyQ,
        "Synthetic Application Shortcut",
    )];
    let capabilities = all_role_capabilities();
    let cases = [
        (PrimaryModifierRole::Super, "Primary+Q"),
        (PrimaryModifierRole::Control, "Ctrl+Q"),
        (PrimaryModifierRole::Command, "Primary+Q"),
        (PrimaryModifierRole::Option, "Alt+Q"),
    ];
    for (role, matching) in cases {
        let overrides: ShortcutOverrides =
            BTreeMap::from([(ActionId::FocusLeft, chord_list(&[matching]))]);
        let keymap = RequestFixture::new(&capabilities)
            .mode(ConflictMode::KeepOs)
            .role(role)
            .overrides(&overrides)
            .rules(&static_conflicts)
            .resolve();
        let conflict = find_conflict(&keymap, ActionId::FocusLeft, c(matching))
            .unwrap_or_else(|| panic!("{role:?} missing physical match for {matching}"));
        assert_eq!(conflict.holder_label, "Synthetic Application Shortcut");
    }

    // Primary+Q resolves to physical Control under the Control role, so it
    // must not match the physical Command rule.
    let overrides: ShortcutOverrides =
        BTreeMap::from([(ActionId::FocusLeft, chord_list(&["Primary+Q"]))]);
    let keymap = RequestFixture::new(&capabilities)
        .mode(ConflictMode::KeepOs)
        .role(PrimaryModifierRole::Control)
        .overrides(&overrides)
        .rules(&static_conflicts)
        .resolve();
    assert!(find_conflict(&keymap, ActionId::FocusLeft, c("Primary+Q")).is_none());
}

#[test]
fn static_drop_rules_fall_back_only_in_keep_os() {
    let static_conflicts = [fallback_rule(
        physical(true, false, false, false),
        KeyCode::KeyG,
        "Synthetic Host Launcher",
        c("Primary+Ctrl+G"),
    )];
    let capabilities = super_capabilities();

    let keep = RequestFixture::new(&capabilities)
        .mode(ConflictMode::KeepOs)
        .rules(&static_conflicts)
        .resolve();
    assert_binding(&keep, ActionId::ToggleFloat, &["Primary+Ctrl+G"]);

    let override_os = RequestFixture::new(&capabilities)
        .rules(&static_conflicts)
        .resolve();
    assert_binding(&override_os, ActionId::ToggleFloat, &["Primary+G"]);
    let conflict = find_conflict(&override_os, ActionId::ToggleFloat, c("Primary+G"))
        .expect("OverrideOs keeps the default with a typed warning");
    assert_eq!(conflict.holder_label, "Synthetic Host Launcher");

    let reserved = [physical_chord(
        physical(true, true, false, false),
        KeyCode::KeyG,
    )];
    let reserved_keep = RequestFixture::new(&capabilities)
        .mode(ConflictMode::KeepOs)
        .rules(&static_conflicts)
        .reserved(&reserved)
        .resolve();
    assert_binding(&reserved_keep, ActionId::ToggleFloat, &[]);
}

#[test]
fn fallbacks_never_displace_accepted_overrides_or_blocked_targets() {
    let static_conflicts = [fallback_rule(
        physical(true, false, false, false),
        KeyCode::KeyG,
        "Synthetic Host Launcher",
        c("Primary+Ctrl+G"),
    )];
    let capabilities = super_capabilities();

    let claimed: ShortcutOverrides =
        BTreeMap::from([(ActionId::LaunchTerminal, chord_list(&["Primary+Ctrl+G"]))]);
    let keymap = RequestFixture::new(&capabilities)
        .mode(ConflictMode::KeepOs)
        .overrides(&claimed)
        .rules(&static_conflicts)
        .resolve();
    assert_binding(&keymap, ActionId::LaunchTerminal, &["Primary+Ctrl+G"]);
    assert_binding(&keymap, ActionId::ToggleFloat, &[]);

    let live_blocked = [live_conflict(
        ActionId::ToggleFloat,
        "Primary+Ctrl+G",
        ConflictSeverity::Overrideable,
        None,
    )];
    let keymap = RequestFixture::new(&capabilities)
        .mode(ConflictMode::KeepOs)
        .live(&live_blocked)
        .rules(&static_conflicts)
        .resolve();
    assert_binding(&keymap, ActionId::ToggleFloat, &[]);

    let unapproved_live_fallback = [live_conflict(
        ActionId::ToggleFloat,
        "Primary+G",
        ConflictSeverity::Overrideable,
        Some("Primary+Ctrl+J"),
    )];
    let keymap = RequestFixture::new(&capabilities)
        .mode(ConflictMode::KeepOs)
        .live(&unapproved_live_fallback)
        .rules(&static_conflicts)
        .resolve();
    assert_binding(&keymap, ActionId::ToggleFloat, &["Primary+Ctrl+G"]);
}

#[test]
fn live_conflicts_never_supply_replacement_chords() {
    let capabilities = super_capabilities();
    let live = [live_conflict(
        ActionId::ToggleMaximize,
        "Primary+M",
        ConflictSeverity::Overrideable,
        Some("Primary+Ctrl+M"),
    )];
    let keep = RequestFixture::new(&capabilities)
        .mode(ConflictMode::KeepOs)
        .live(&live)
        .resolve();
    assert_binding(&keep, ActionId::ToggleMaximize, &[]);

    let override_os = RequestFixture::new(&capabilities).live(&live).resolve();
    assert_binding(&override_os, ActionId::ToggleMaximize, &["Primary+M"]);
    let warning = find_conflict(&override_os, ActionId::ToggleMaximize, c("Primary+M"))
        .expect("live warning under OverrideOs");
    assert_eq!(warning.severity, ConflictSeverity::Overrideable);
}

#[test]
fn live_conflicts_are_action_scoped_and_not_duplicated() {
    let duplicate = live_conflict(
        ActionId::FocusLeft,
        "Primary+Left",
        ConflictSeverity::Overrideable,
        None,
    );
    let live = [
        duplicate.clone(),
        duplicate,
        live_conflict(
            ActionId::FocusRight,
            "Primary+Left",
            ConflictSeverity::Overrideable,
            None,
        ),
    ];
    let overrides: ShortcutOverrides = BTreeMap::from([
        (ActionId::FocusLeft, chord_list(&["Primary+Left"])),
        (ActionId::FocusRight, chord_list(&["Primary+Left"])),
    ]);
    let keymap = RequestFixture::new(&super_capabilities())
        .overrides(&overrides)
        .live(&live)
        .resolve();
    let left: Vec<_> = keymap
        .conflicts
        .iter()
        .filter(|conflict| {
            conflict.action == ActionId::FocusLeft && conflict.chord == c("Primary+Left")
        })
        .collect();
    assert_eq!(left.len(), 1, "duplicate live rows must collapse: {left:?}");
    let right: Vec<_> = keymap
        .conflicts
        .iter()
        .filter(|conflict| {
            conflict.action == ActionId::FocusRight && conflict.chord == c("Primary+Left")
        })
        .collect();
    assert_eq!(right.len(), 1, "one row for the owning action: {right:?}");
}

#[test]
fn live_conflicts_block_fallbacks_only_for_their_action() {
    let static_conflicts = [fallback_rule(
        physical(true, false, false, false),
        KeyCode::KeyG,
        "Synthetic Host Launcher",
        c("Primary+Ctrl+G"),
    )];
    let capabilities = super_capabilities();

    let owning = [live_conflict(
        ActionId::ToggleFloat,
        "Primary+Ctrl+G",
        ConflictSeverity::Overrideable,
        None,
    )];
    let blocked = RequestFixture::new(&capabilities)
        .mode(ConflictMode::KeepOs)
        .live(&owning)
        .rules(&static_conflicts)
        .resolve();
    assert_binding(&blocked, ActionId::ToggleFloat, &[]);

    let other_action = [live_conflict(
        ActionId::ToggleMaximize,
        "Primary+Ctrl+G",
        ConflictSeverity::Overrideable,
        None,
    )];
    let fallback = RequestFixture::new(&capabilities)
        .mode(ConflictMode::KeepOs)
        .live(&other_action)
        .rules(&static_conflicts)
        .resolve();
    assert_binding(&fallback, ActionId::ToggleFloat, &["Primary+Ctrl+G"]);
}

#[test]
fn advisory_fallbacks_keep_their_host_warning() {
    let static_conflicts = [
        fallback_rule(
            physical(true, false, false, false),
            KeyCode::KeyG,
            "Synthetic Host Launcher",
            c("Primary+Ctrl+G"),
        ),
        advisory_rule(
            physical(true, true, false, false),
            KeyCode::KeyG,
            "Synthetic Advisory Target",
        ),
    ];
    let keymap = RequestFixture::new(&super_capabilities())
        .mode(ConflictMode::KeepOs)
        .rules(&static_conflicts)
        .resolve();
    assert_binding(&keymap, ActionId::ToggleFloat, &["Primary+Ctrl+G"]);
    let warning = find_conflict(&keymap, ActionId::ToggleFloat, c("Primary+Ctrl+G"))
        .expect("advisory fallback warning");
    assert_eq!(warning.holder_label, "Synthetic Advisory Target");
}

#[test]
fn unoverrideable_rules_never_assign_defaults_but_preserve_overrides() {
    let static_conflicts = [blocker_rule(
        physical(true, false, false, false),
        KeyCode::KeyL,
        "Synthetic Host Lock",
    )];
    let capabilities = super_capabilities();

    for conflict_mode in ConflictMode::ALL {
        let keymap = RequestFixture::new(&capabilities)
            .mode(conflict_mode)
            .rules(&static_conflicts)
            .resolve();
        assert_binding(&keymap, ActionId::FocusRight, &["Primary+Right"]);
        assert!(find_conflict(&keymap, ActionId::FocusRight, c("Primary+L")).is_none());
    }

    let overrides: ShortcutOverrides =
        BTreeMap::from([(ActionId::FocusRight, chord_list(&["Primary+L"]))]);
    for conflict_mode in ConflictMode::ALL {
        let keymap = RequestFixture::new(&capabilities)
            .mode(conflict_mode)
            .overrides(&overrides)
            .rules(&static_conflicts)
            .resolve();
        assert_binding(&keymap, ActionId::FocusRight, &["Primary+L"]);
        let lock =
            find_conflict(&keymap, ActionId::FocusRight, c("Primary+L")).expect("override warning");
        assert_eq!(lock.severity, ConflictSeverity::Blocker);
        assert!(lock.is_blocker());
        assert_eq!(lock.remediation, HostConflictRemediation::ChangeBinding);
        assert!(!lock.offers_restore());
    }
}

#[test]
fn advisory_rules_keep_bindings_in_both_modes() {
    let static_conflicts = [advisory_rule(
        physical(true, false, false, false),
        KeyCode::KeyH,
        "Synthetic Application Shortcuts",
    )];
    for conflict_mode in ConflictMode::ALL {
        let keymap = RequestFixture::new(&super_capabilities())
            .mode(conflict_mode)
            .rules(&static_conflicts)
            .resolve();
        assert_binding(&keymap, ActionId::FocusLeft, &["Primary+H", "Primary+Left"]);
        let warning =
            find_conflict(&keymap, ActionId::FocusLeft, c("Primary+H")).expect("advisory warning");
        assert_eq!(warning.holder_label, "Synthetic Application Shortcuts");
        assert!(!warning.is_blocker());
    }
}

#[test]
fn empty_override_disables_without_a_fallback() {
    let static_conflicts = [fallback_rule(
        physical(true, false, false, false),
        KeyCode::KeyG,
        "Synthetic Host Launcher",
        c("Primary+Ctrl+G"),
    )];
    let overrides: ShortcutOverrides = BTreeMap::from([
        (ActionId::ToggleFloat, Vec::new()),
        (ActionId::LaunchBrowser, Vec::new()),
    ]);
    let keymap = RequestFixture::new(&super_capabilities())
        .mode(ConflictMode::KeepOs)
        .overrides(&overrides)
        .rules(&static_conflicts)
        .resolve();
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
fn duplicate_detection_uses_resolved_physical_chords() {
    let mut bindings = BTreeMap::new();
    bindings.insert(ActionId::FocusLeft, chord_list(&["Primary+H"]));
    bindings.insert(ActionId::FocusRight, chord_list(&["Primary+H"]));
    bindings.insert(
        ActionId::MoveLeft,
        chord_list(&["Primary+Shift+H", "Primary+Shift+H"]),
    );
    let keymap = ResolvedKeymap {
        profile: ShortcutProfile::Cosmic,
        conflict_mode: ConflictMode::OverrideOs,
        primary_role: PrimaryModifierRole::Super,
        bindings,
        conflicts: Vec::new(),
    };

    let duplicates = detect_duplicates(&keymap);
    assert_eq!(duplicates.len(), 2);
    assert_eq!(
        duplicates[0],
        DuplicateConflict {
            first_action: ActionId::FocusLeft,
            second_action: ActionId::FocusRight,
            chord: c("Primary+H"),
            physical: PrimaryModifierRole::Super.resolve(c("Primary+H").modifiers),
        }
    );
    assert_eq!(
        duplicates[1],
        DuplicateConflict {
            first_action: ActionId::MoveLeft,
            second_action: ActionId::MoveLeft,
            chord: c("Primary+Shift+H"),
            physical: PrimaryModifierRole::Super.resolve(c("Primary+Shift+H").modifiers),
        }
    );
    assert!(duplicates[1].physical.shift);
}

#[test]
fn invalid_programmatic_override_chords_are_refused() {
    let capabilities = super_capabilities();
    let invalid_chords = [
        Chord {
            modifiers: ModifierMask::EMPTY,
            key: KeyCode::KeyA,
        },
        Chord {
            modifiers: ModifierMask {
                shift: true,
                ..ModifierMask::EMPTY
            },
            key: KeyCode::KeyA,
        },
    ];
    for invalid in invalid_chords {
        let overrides: ShortcutOverrides = BTreeMap::from([(ActionId::FocusLeft, vec![invalid])]);
        let error = RequestFixture::new(&capabilities)
            .overrides(&overrides)
            .try_resolve()
            .unwrap_err();
        assert_eq!(
            error,
            ResolveError::InvalidChord {
                action: ActionId::FocusLeft,
                chord: invalid,
                reason: ChordParseError::RequiresModifier(KeyCode::KeyA),
            }
        );
    }

    let overrides: ShortcutOverrides = BTreeMap::from([(
        ActionId::FocusLeft,
        vec![Chord {
            modifiers: ModifierMask::EMPTY,
            key: KeyCode::F1,
        }],
    )]);
    let keymap = RequestFixture::new(&capabilities)
        .overrides(&overrides)
        .resolve();
    assert_binding(&keymap, ActionId::FocusLeft, &["F1"]);
}

#[test]
fn invalid_overrides_are_refused_even_for_unsupported_actions() {
    let mut capabilities = super_capabilities();
    assert!(capabilities.supported_actions.remove(&ActionId::FocusLeft));
    let overrides: ShortcutOverrides = BTreeMap::from([(
        ActionId::FocusLeft,
        vec![Chord {
            modifiers: ModifierMask::EMPTY,
            key: KeyCode::KeyA,
        }],
    )]);
    let error = RequestFixture::new(&capabilities)
        .overrides(&overrides)
        .try_resolve()
        .unwrap_err();
    assert_eq!(
        error,
        ResolveError::InvalidChord {
            action: ActionId::FocusLeft,
            chord: Chord {
                modifiers: ModifierMask::EMPTY,
                key: KeyCode::KeyA,
            },
            reason: ChordParseError::RequiresModifier(KeyCode::KeyA),
        }
    );
}

#[test]
fn inconsistent_role_requests_are_refused() {
    let overrides = ShortcutOverrides::new();

    let super_only = capabilities_with(
        &[PrimaryModifierRole::Super],
        PrimaryModifierRole::Super,
        &[],
    );
    let error = RequestFixture::new(&super_only)
        .role(PrimaryModifierRole::Control)
        .overrides(&overrides)
        .try_resolve()
        .unwrap_err();
    assert_eq!(
        error,
        ResolveError::UnsupportedPrimaryRole {
            role: PrimaryModifierRole::Control,
        }
    );

    let control_only = capabilities_with(
        &[PrimaryModifierRole::Control],
        PrimaryModifierRole::Control,
        &[],
    );
    let error = RequestFixture::new(&control_only)
        .role(PrimaryModifierRole::Super)
        .overrides(&overrides)
        .try_resolve()
        .unwrap_err();
    assert_eq!(
        error,
        ResolveError::UnsupportedPrimaryRole {
            role: PrimaryModifierRole::Super,
        }
    );
}

#[test]
fn default_unbound_actions_can_be_empty_and_supported_actions_match_the_set() {
    let capabilities = super_capabilities();
    assert!(capabilities.default_unbound_actions.is_empty());
    assert_eq!(
        capabilities.supported_actions,
        ActionId::ALL.into_iter().collect::<BTreeSet<_>>()
    );
}
