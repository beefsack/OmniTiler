//! Pure staged GNOME-backed keymap model for the Keybindings page.
//!
//! A [`Draft`] owns one staged [`ShortcutSettings`] plus the host
//! capabilities it was created with, and pre-resolves the effective keymap
//! through `tiler-core`'s resolver with the GNOME static host policy
//! (the view carries no platform facts). Every mutation resolves a candidate first
//! and commits only on success, so a refused edit never leaves a
//! half-updated draft behind.
//!
//! Editing is sparse-aware: chords shown to the user come from the
//! resolved keymap, and the first edit to an inherited action materialises
//! the full resolved list as that action's override, preserving sibling
//! chords exactly and in order. Removing the last chord stores an explicit
//! empty override (disabled), which stays distinct from inheriting.
//!
//! Resolution here uses static policy only: no live host conflicts are
//! injected. Live probing belongs to the explicit Apply/Restore preview in
//! the staging layer, which re-plans against the host before executing.
//!
//! A chord that collides with another action is not applied silently:
//! [`Draft::change`] returns a [`Swap`] proposal and leaves the draft
//! unchanged until [`Draft::apply_swap`] confirms it. Appending (`slot:
//! None`) has no chord to give back, so the proposal *moves* the chord
//! from its existing owner (the owner loses it, with no replacement).
//! Replacing a slot *exchanges* the two chords in place: the owner takes
//! the edited slot's old chord where the moved chord was, with siblings
//! preserved on both sides. Collisions with unclear semantics (the same
//! action twice, or several owners) are refused with no change instead
//! of proposing a swap.

use tiler_core::shortcuts::{
    ActionId, Chord, ConflictMode, KeyCode, LogicalModifier, ModifierMask, PhysicalModifiers,
    PrimaryModifierRole, ResolveError, ResolveRequest, ResolvedKeymap, ShortcutHostCapabilities,
    ShortcutProfile, detect_duplicates, resolve_keymap,
};
use tiler_settings::schema_v2::ShortcutSettings;
use tiler_settings::shortcuts::HostPlatform;

/// A proposed resolution of a chord collision with another action.
///
/// Returned by [`Draft::change`] without mutating the draft; pass it to
/// [`Draft::apply_swap`] to perform it. For an append the chord moves
/// from its existing owner, which loses it with no replacement. For a
/// replacement the two chords exchange in place: `other` takes
/// `replaced_chord` where `chord` was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Swap {
    /// Existing owner of `chord`; the inline UI labels the resolution
    /// with this action (append: "move from Focus left"; replacement:
    /// "swap with Focus left").
    pub other: ActionId,
    /// Action that receives `chord`.
    pub action: ActionId,
    /// Slot to replace on `action`, or `None` to append (move semantics).
    pub slot: Option<usize>,
    /// Chord being moved to `action`.
    pub chord: Chord,
    /// Chord `other` held for `chord` when the proposal was made.
    pub(crate) other_chord: Chord,
    /// Chord at `slot` on `action` when the proposal was made; `Some`
    /// exactly when `slot` is `Some` (exchange semantics). Confirmed
    /// unchanged at apply.
    pub(crate) replaced_chord: Option<Chord>,
}

/// Staged GNOME keymap: sparse shortcut settings plus their resolved
/// effective bindings.
#[derive(Debug)]
pub(crate) struct Draft {
    settings: ShortcutSettings,
    capabilities: ShortcutHostCapabilities,
    resolved: ResolvedKeymap,
}

impl Draft {
    /// Create a draft from staged `settings` and host `capabilities`,
    /// resolving the effective keymap with GNOME static policy.
    ///
    /// Resolution refusals (unsupported primary role, invalid override
    /// chord) reject the draft. Duplicates already present in `settings`
    /// are not rejected: they stay visible in [`Draft::resolved`] so the
    /// UI can surface and repair them.
    pub(crate) fn new(
        settings: ShortcutSettings,
        capabilities: ShortcutHostCapabilities,
    ) -> Result<Self, String> {
        let resolved = resolve_settings(&settings, &capabilities)?;
        Ok(Self {
            settings,
            capabilities,
            resolved,
        })
    }

    /// The staged settings underlying this draft.
    #[must_use]
    pub(crate) fn settings(&self) -> &ShortcutSettings {
        &self.settings
    }

    /// The effective keymap resolved from [`Draft::settings`].
    #[must_use]
    pub(crate) fn resolved(&self) -> &ResolvedKeymap {
        &self.resolved
    }

    pub(crate) fn resolve_snapshot(
        &self,
        settings: &ShortcutSettings,
    ) -> Result<ResolvedKeymap, String> {
        resolve_settings(settings, &self.capabilities)
    }

    /// Display text for `chord` with GNOME physical modifier names under
    /// the staged primary role (for example `Super+H`).
    pub(crate) fn chord_label(&self, chord: Chord) -> String {
        chord_label(self.settings.primary_modifier, chord)
    }

    /// GNOME display name for one logical modifier under the staged
    /// primary role (for example `Super` for `Primary` under Super).
    /// Allocation-free: resolves a one-hot mask and picks the label for
    /// the physical flag it sets.
    pub(crate) fn modifier_label(&self, modifier: LogicalModifier) -> &'static str {
        let mut mask = ModifierMask::EMPTY;
        mask.insert(modifier);
        let physical = self.settings.primary_modifier.resolve(mask);
        let labels = HostPlatform::Gnome.modifier_labels();
        if physical.super_or_cmd {
            labels.super_or_cmd
        } else if physical.ctrl {
            labels.ctrl
        } else if physical.alt_or_opt {
            labels.alt_or_opt
        } else {
            labels.shift
        }
    }

    /// Stage a different reference profile. Explicit overrides are kept
    /// verbatim; only inherited actions switch their defaults.
    pub(crate) fn set_profile(&mut self, profile: ShortcutProfile) -> Result<(), String> {
        let mut candidate = self.settings.clone();
        candidate.profile = profile;
        self.commit(candidate)
    }

    /// Stage a different conflict mode. Explicit overrides are kept
    /// verbatim; only inherited defaults are re-filtered.
    pub(crate) fn set_conflict_mode(&mut self, mode: ConflictMode) -> Result<(), String> {
        let mut candidate = self.settings.clone();
        candidate.conflict_mode = mode;
        self.commit(candidate)
    }

    /// Bind `chord` on `action`: appends when `slot` is `None`, replaces
    /// slot `slot` otherwise.
    ///
    /// On a clean bind the change is applied to the draft and `Ok(None)`
    /// is returned. When `chord` is already bound to a single other
    /// action, the draft is left unchanged and `Ok(Some(swap))` returns a
    /// proposed resolution: a move of the chord from that owner when
    /// appending, or an in-place exchange with the owner when replacing
    /// a slot; confirm it with [`Draft::apply_swap`]. Unclear collisions
    /// (same action twice, or several owners) and invalid input are
    /// refused with `Err` and no change.
    pub(crate) fn change(
        &mut self,
        action: ActionId,
        slot: Option<usize>,
        chord: Chord,
    ) -> Result<Option<Swap>, String> {
        chord.validate().map_err(|error| {
            format!(
                "invalid chord '{}' for action '{}': {error}",
                self.chord_label(chord),
                action.meta().label
            )
        })?;
        let mut chords = self.effective(action)?;
        let replaced_chord = match slot {
            Some(index) => {
                let Some(target) = chords.get_mut(index) else {
                    return Err(format!(
                        "action '{}' has no chord at slot {index}",
                        action.meta().label
                    ));
                };
                let replaced = *target;
                *target = chord;
                Some(replaced)
            }
            None => {
                chords.push(chord);
                None
            }
        };
        let mut candidate = self.settings.clone();
        candidate.overrides.insert(action, chords);
        let resolved = resolve_settings(&candidate, &self.capabilities)?;
        if let Some(swap) = swap_proposal(
            &candidate,
            &self.capabilities,
            &resolved,
            action,
            slot,
            chord,
            replaced_chord,
        )? {
            return Ok(Some(swap));
        }
        self.settings = candidate;
        self.resolved = resolved;
        Ok(None)
    }

    /// Apply a resolution previously returned by [`Draft::change`].
    ///
    /// Revalidates the proposal against the current resolved keymap: the
    /// existing owner must still hold the chord, an edited slot must
    /// still hold the recorded replaced chord, and neither chord may end
    /// up duplicated. Any mismatch refuses with no change. On success an
    /// append moves the chord (the owner loses it) and a replacement
    /// exchanges the two chords in place, with siblings preserved in
    /// order on both sides.
    pub(crate) fn apply_swap(&mut self, swap: Swap) -> Result<(), String> {
        if swap.action == swap.other {
            return Err(format!(
                "cannot move '{}' within the same action '{}'",
                self.chord_label(swap.chord),
                swap.action.meta().label
            ));
        }
        swap.chord.validate().map_err(|error| {
            format!(
                "invalid chord '{}' for action '{}': {error}",
                self.chord_label(swap.chord),
                swap.action.meta().label
            )
        })?;
        let role = self.settings.primary_modifier;
        let wanted = physical_key(role, swap.chord);
        if physical_key(role, swap.other_chord) != wanted {
            return Err(format!(
                "swap proposal for '{}' no longer matches action '{}'",
                self.chord_label(swap.chord),
                swap.other.meta().label
            ));
        }
        match (swap.slot, swap.replaced_chord) {
            (None, None) | (Some(_), Some(_)) => {}
            _ => {
                return Err(format!(
                    "swap proposal for '{}' is inconsistent; no change was made",
                    self.chord_label(swap.chord)
                ));
            }
        }

        let mut target = self.effective(swap.action)?;
        match swap.slot {
            Some(index) => {
                let Some(slot_chord) = target.get_mut(index) else {
                    return Err(format!(
                        "action '{}' has no chord at slot {index}",
                        swap.action.meta().label
                    ));
                };
                if swap.replaced_chord != Some(*slot_chord) {
                    return Err(format!(
                        "slot {index} of '{}' has changed since the swap was proposed; no change was made",
                        swap.action.meta().label
                    ));
                }
                *slot_chord = swap.chord;
            }
            None => target.push(swap.chord),
        }

        let mut other = self.effective(swap.other)?;
        let Some(other_index) = other
            .iter()
            .position(|held| physical_key(role, *held) == wanted)
        else {
            return Err(format!(
                "'{}' is no longer bound to '{}'",
                self.chord_label(swap.chord),
                swap.other.meta().label
            ));
        };
        match swap.replaced_chord {
            // Replacement exchanges in place; append moves the chord away.
            Some(replaced) => other[other_index] = replaced,
            None => {
                other.remove(other_index);
            }
        }

        let mut candidate = self.settings.clone();
        candidate.overrides.insert(swap.action, target);
        candidate.overrides.insert(swap.other, other);
        let resolved = resolve_settings(&candidate, &self.capabilities)?;
        let replaced_key = swap
            .replaced_chord
            .map(|replaced| physical_key(role, replaced));
        let still_duplicated = detect_duplicates(&resolved).iter().any(|duplicate| {
            let key = (duplicate.physical, duplicate.chord.key);
            key == wanted || Some(key) == replaced_key
        });
        if still_duplicated {
            return Err(format!(
                "'{}' would still be bound to more than one action after the swap; no change was made",
                self.chord_label(swap.chord)
            ));
        }
        self.settings = candidate;
        self.resolved = resolved;
        Ok(())
    }

    /// Remove the chord at `slot` from `action`, preserving its remaining
    /// chords in order. Removing the last chord stages an explicit empty
    /// override (the action is disabled), not inheritance.
    pub(crate) fn remove(&mut self, action: ActionId, slot: usize) -> Result<(), String> {
        let mut chords = self.effective(action)?;
        if slot >= chords.len() {
            return Err(format!(
                "action '{}' has no chord at slot {slot}",
                action.meta().label
            ));
        }
        chords.remove(slot);
        let mut candidate = self.settings.clone();
        candidate.overrides.insert(action, chords);
        self.commit(candidate)
    }

    /// Drop any staged override for `action`, returning it to the
    /// effective profile defaults for the staged profile and conflict
    /// mode. A no-op when the action already inherits.
    pub(crate) fn inherit(&mut self, action: ActionId) -> Result<(), String> {
        if !self.settings.overrides.contains_key(&action) {
            return Ok(());
        }
        let mut candidate = self.settings.clone();
        candidate.overrides.remove(&action);
        self.commit(candidate)
    }

    /// Effective (resolved) chords for a supported action, materialised as
    /// the base list for an edit so sibling chords survive verbatim.
    fn effective(&self, action: ActionId) -> Result<Vec<Chord>, String> {
        if !self.capabilities.supports(action) {
            return Err(format!(
                "action '{}' is not supported on this host",
                action.meta().label
            ));
        }
        Ok(self.resolved.chords(action).to_vec())
    }

    /// Resolve `candidate` and commit it only on success.
    fn commit(&mut self, candidate: ShortcutSettings) -> Result<(), String> {
        let resolved = resolve_settings(&candidate, &self.capabilities)?;
        self.settings = candidate;
        self.resolved = resolved;
        Ok(())
    }
}

/// Resolve `settings` under the GNOME static host policy.
fn resolve_settings(
    settings: &ShortcutSettings,
    capabilities: &ShortcutHostCapabilities,
) -> Result<ResolvedKeymap, String> {
    resolve_keymap(&ResolveRequest {
        capabilities,
        profile: settings.profile,
        conflict_mode: settings.conflict_mode,
        primary_role: settings.primary_modifier,
        overrides: &settings.overrides,
        live_conflicts: &[],
        static_conflicts: HostPlatform::Gnome.static_conflicts(),
        reserved_fallback_targets: HostPlatform::Gnome.reserved_fallback_targets(),
    })
    .map_err(|error| match error {
        ResolveError::InvalidChord {
            action,
            chord,
            reason,
        } => format!(
            "invalid override chord '{}' for action '{}': {reason}",
            chord_label(settings.primary_modifier, chord),
            action.meta().label
        ),
        ResolveError::UnsupportedPrimaryRole { .. } => error.to_string(),
    })
}

fn chord_label(role: PrimaryModifierRole, chord: Chord) -> String {
    chord.format_with_labels(HostPlatform::Gnome.modifier_labels(), role)
}

/// The physical identity of `chord` under `role`: what the host input
/// layer actually sees, and what duplicate detection compares.
fn physical_key(role: PrimaryModifierRole, chord: Chord) -> (PhysicalModifiers, KeyCode) {
    (role.resolve(chord.modifiers), chord.key)
}

/// Interpret the duplicates in a candidate resolution for a `change`:
/// `Ok(Some(swap))` for exactly one cross-action owner whose append move
/// or replacement exchange leaves neither chord duplicated, `Ok(None)`
/// when `chord` introduces no duplicate, `Err` when the collision has no
/// clear resolution semantics. Duplicates unrelated to `chord`
/// (pre-existing in the loaded settings) do not block the change.
fn swap_proposal(
    candidate: &ShortcutSettings,
    capabilities: &ShortcutHostCapabilities,
    resolved: &ResolvedKeymap,
    action: ActionId,
    slot: Option<usize>,
    chord: Chord,
    replaced_chord: Option<Chord>,
) -> Result<Option<Swap>, String> {
    let role = candidate.primary_modifier;
    let wanted = physical_key(role, chord);
    let involves_chord = detect_duplicates(resolved)
        .iter()
        .any(|duplicate| (duplicate.physical, duplicate.chord.key) == wanted);
    if !involves_chord {
        return Ok(None);
    }

    let mut target_count = 0usize;
    let mut owners: Vec<(ActionId, Chord)> = Vec::new();
    for (&owner, chords) in &resolved.bindings {
        for &held in chords {
            if physical_key(role, held) != wanted {
                continue;
            }
            if owner == action {
                target_count += 1;
            } else {
                owners.push((owner, held));
            }
        }
    }

    let label = || chord_label(role, chord);
    if target_count > 1 {
        return Err(format!(
            "'{}' is already bound to '{}' in another slot",
            label(),
            action.meta().label
        ));
    }
    match owners.as_slice() {
        [(other, other_chord)] => {
            if let Some(replaced) = replaced_chord {
                // Replacing exchanges in place: simulate the owner taking
                // the replaced chord, and refuse if either chord would
                // still be duplicated anywhere.
                let mut other_chords = resolved.chords(*other).to_vec();
                let Some(other_index) = other_chords
                    .iter()
                    .position(|held| physical_key(role, *held) == wanted)
                else {
                    return Err(format!("'{}' is a duplicate binding", label()));
                };
                other_chords[other_index] = replaced;
                let mut exchanged = candidate.clone();
                exchanged.overrides.insert(*other, other_chords);
                let exchanged_resolved = resolve_settings(&exchanged, capabilities)?;
                let replaced_key = physical_key(role, replaced);
                let still_duplicated =
                    detect_duplicates(&exchanged_resolved)
                        .iter()
                        .any(|duplicate| {
                            let key = (duplicate.physical, duplicate.chord.key);
                            key == wanted || key == replaced_key
                        });
                if still_duplicated {
                    return Err(format!(
                        "swapping '{}' with '{}' would still leave a duplicate binding; no change was made",
                        label(),
                        chord_label(role, replaced)
                    ));
                }
            }
            Ok(Some(Swap {
                other: *other,
                action,
                slot,
                chord,
                other_chord: *other_chord,
                replaced_chord,
            }))
        }
        [] => Err(format!("'{}' is a duplicate binding", label())),
        [(first, _), ..] => Err(format!(
            "'{}' is already bound to '{}' and other actions; remove it there first",
            label(),
            first.meta().label
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use tiler_core::shortcuts::{KeyCode, ModifierMask};

    fn chord(text: &str) -> Chord {
        text.parse().unwrap()
    }

    fn settings() -> ShortcutSettings {
        ShortcutSettings {
            profile: ShortcutProfile::Cosmic,
            conflict_mode: ConflictMode::OverrideOs,
            primary_modifier: PrimaryModifierRole::Super,
            overrides: BTreeMap::new(),
        }
    }

    fn draft() -> Draft {
        Draft::new(settings(), HostPlatform::Gnome.capabilities()).unwrap()
    }

    fn texts(draft: &Draft, action: ActionId) -> Vec<String> {
        draft
            .resolved()
            .chords(action)
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    fn override_texts(draft: &Draft, action: ActionId) -> Option<Vec<String>> {
        draft
            .settings()
            .overrides
            .get(&action)
            .map(|chords| chords.iter().map(ToString::to_string).collect())
    }

    #[test]
    fn new_resolves_profile_defaults_and_stays_sparse() {
        let draft = draft();

        assert_eq!(
            texts(&draft, ActionId::FocusLeft),
            ["Primary+H", "Primary+Left"]
        );
        assert_eq!(texts(&draft, ActionId::ToggleFloat), ["Primary+G"]);
        assert!(draft.settings().overrides.is_empty());
        assert!(detect_duplicates(draft.resolved()).is_empty());
    }

    #[test]
    fn new_rejects_unsupported_primary_role_and_invalid_chord() {
        let mut role = settings();
        role.primary_modifier = PrimaryModifierRole::Control;
        let error = Draft::new(role, HostPlatform::Gnome.capabilities()).unwrap_err();
        assert!(error.contains("not allowed"), "{error}");

        let mut invalid = settings();
        invalid.overrides.insert(
            ActionId::ToggleFloat,
            vec![Chord {
                modifiers: ModifierMask::EMPTY,
                key: KeyCode::KeyF,
            }],
        );
        let error = Draft::new(invalid, HostPlatform::Gnome.capabilities()).unwrap_err();
        assert!(error.contains("invalid override chord"), "{error}");
    }

    #[test]
    fn append_materialises_override_preserving_siblings() {
        let mut draft = draft();

        let proposed = draft
            .change(ActionId::FocusLeft, None, chord("Primary+Ctrl+F"))
            .unwrap();

        assert_eq!(proposed, None);
        assert_eq!(
            texts(&draft, ActionId::FocusLeft),
            ["Primary+H", "Primary+Left", "Primary+Ctrl+F"]
        );
        assert_eq!(
            override_texts(&draft, ActionId::FocusLeft).unwrap(),
            ["Primary+H", "Primary+Left", "Primary+Ctrl+F"]
        );
        // Sibling actions stay inherited and untouched.
        assert_eq!(
            texts(&draft, ActionId::FocusDown),
            ["Primary+J", "Primary+Down"]
        );
        assert_eq!(override_texts(&draft, ActionId::FocusDown), None);
    }

    #[test]
    fn replace_slot_preserves_sibling_chords() {
        let mut draft = draft();

        let proposed = draft
            .change(ActionId::FocusLeft, Some(0), chord("Primary+Ctrl+F"))
            .unwrap();

        assert_eq!(proposed, None);
        assert_eq!(
            texts(&draft, ActionId::FocusLeft),
            ["Primary+Ctrl+F", "Primary+Left"]
        );
    }

    #[test]
    fn replace_out_of_range_refuses_without_change() {
        let mut draft = draft();

        let error = draft
            .change(ActionId::FocusLeft, Some(2), chord("Primary+Ctrl+F"))
            .unwrap_err();

        assert!(error.contains("no chord at slot 2"), "{error}");
        assert_eq!(
            texts(&draft, ActionId::FocusLeft),
            ["Primary+H", "Primary+Left"]
        );
        assert!(draft.settings().overrides.is_empty());
    }

    #[test]
    fn remove_preserves_siblings_and_last_removal_disables() {
        let mut draft = draft();

        draft.remove(ActionId::FocusLeft, 0).unwrap();
        assert_eq!(texts(&draft, ActionId::FocusLeft), ["Primary+Left"]);
        assert_eq!(
            override_texts(&draft, ActionId::FocusLeft).unwrap(),
            ["Primary+Left"]
        );

        draft.remove(ActionId::FocusLeft, 0).unwrap();
        assert!(texts(&draft, ActionId::FocusLeft).is_empty());
        // Explicitly disabled (present, empty), not back to inheriting.
        assert_eq!(
            override_texts(&draft, ActionId::FocusLeft),
            Some(Vec::new())
        );

        let error = draft.remove(ActionId::FocusLeft, 0).unwrap_err();
        assert!(error.contains("no chord at slot 0"), "{error}");
    }

    #[test]
    fn inherit_restores_profile_defaults_and_clears_override() {
        let mut draft = draft();
        draft
            .change(ActionId::FocusLeft, None, chord("Primary+Ctrl+F"))
            .unwrap();

        draft.inherit(ActionId::FocusLeft).unwrap();

        assert_eq!(override_texts(&draft, ActionId::FocusLeft), None);
        assert_eq!(
            texts(&draft, ActionId::FocusLeft),
            ["Primary+H", "Primary+Left"]
        );
        // Inheriting an already-inherited action is a harmless no-op.
        draft.inherit(ActionId::FocusLeft).unwrap();
    }

    #[test]
    fn set_profile_keeps_overrides_and_switches_inherited_defaults() {
        let mut draft = draft();
        draft
            .change(ActionId::FocusLeft, None, chord("Primary+Ctrl+F"))
            .unwrap();

        draft.set_profile(ShortcutProfile::Sway).unwrap();

        assert_eq!(draft.settings().profile, ShortcutProfile::Sway);
        assert_eq!(
            texts(&draft, ActionId::FocusLeft),
            ["Primary+H", "Primary+Left", "Primary+Ctrl+F"]
        );
        // Cosmic ToggleFloat is Primary+G; Sway's is Primary+Shift+Space.
        assert_eq!(
            texts(&draft, ActionId::ToggleFloat),
            ["Primary+Shift+Space"]
        );
        assert_eq!(override_texts(&draft, ActionId::ToggleFloat), None);
    }

    #[test]
    fn keep_os_drops_conflicting_default_but_preserves_sibling_and_overrides() {
        let mut draft = draft();
        // Explicitly bind ToggleMaximize's GNOME-conflicting default chord.
        draft
            .change(ActionId::ToggleMaximize, Some(0), chord("Primary+M"))
            .unwrap();

        draft.set_conflict_mode(ConflictMode::KeepOs).unwrap();

        // Cosmic MoveLeft is Primary+Shift+H then Primary+Shift+Left; the
        // arrow chord is a GNOME drop rule, its sibling survives.
        assert_eq!(texts(&draft, ActionId::MoveLeft), ["Primary+Shift+H"]);
        // The explicit override is preserved exactly under KeepOs.
        assert_eq!(texts(&draft, ActionId::ToggleMaximize), ["Primary+M"]);
        assert_eq!(
            override_texts(&draft, ActionId::ToggleMaximize).unwrap(),
            ["Primary+M"]
        );
    }

    #[test]
    fn cross_action_collision_proposes_move_without_mutating() {
        let mut draft = draft();

        let proposed = draft
            .change(ActionId::ToggleFloat, None, chord("Primary+H"))
            .unwrap();

        let swap = proposed.expect("collision must propose a move");
        assert_eq!(swap.other, ActionId::FocusLeft);
        assert_eq!(swap.action, ActionId::ToggleFloat);
        assert_eq!(swap.slot, None);
        assert_eq!(swap.chord, chord("Primary+H"));
        assert_eq!(swap.other_chord, chord("Primary+H"));
        // Append has no chord to exchange: move semantics.
        assert_eq!(swap.replaced_chord, None);

        // Nothing was applied yet.
        assert_eq!(texts(&draft, ActionId::ToggleFloat), ["Primary+G"]);
        assert_eq!(
            texts(&draft, ActionId::FocusLeft),
            ["Primary+H", "Primary+Left"]
        );
        assert!(draft.settings().overrides.is_empty());
    }

    #[test]
    fn apply_swap_moves_chord_and_preserves_siblings_on_both_sides() {
        let mut draft = draft();
        let swap = draft
            .change(ActionId::ToggleFloat, None, chord("Primary+H"))
            .unwrap()
            .expect("collision must propose a move");

        draft.apply_swap(swap).unwrap();

        assert_eq!(
            texts(&draft, ActionId::ToggleFloat),
            ["Primary+G", "Primary+H"]
        );
        // FocusLeft loses Primary+H (no replacement) and keeps its sibling
        // as an explicit override, so the chord is not resurrected.
        assert_eq!(texts(&draft, ActionId::FocusLeft), ["Primary+Left"]);
        assert_eq!(
            override_texts(&draft, ActionId::FocusLeft).unwrap(),
            ["Primary+Left"]
        );
        assert!(detect_duplicates(draft.resolved()).is_empty());
    }

    #[test]
    fn replace_collision_exchanges_chords_in_place() {
        let mut draft = draft();

        let swap = draft
            .change(ActionId::ToggleFloat, Some(0), chord("Primary+H"))
            .unwrap()
            .expect("collision must propose a swap");
        assert_eq!(swap.other, ActionId::FocusLeft);
        assert_eq!(swap.slot, Some(0));
        assert_eq!(swap.replaced_chord, Some(chord("Primary+G")));

        // Nothing applied yet.
        assert_eq!(texts(&draft, ActionId::ToggleFloat), ["Primary+G"]);
        assert_eq!(
            texts(&draft, ActionId::FocusLeft),
            ["Primary+H", "Primary+Left"]
        );

        draft.apply_swap(swap).unwrap();

        // The two chords traded places; siblings preserved on both sides.
        assert_eq!(texts(&draft, ActionId::ToggleFloat), ["Primary+H"]);
        assert_eq!(
            texts(&draft, ActionId::FocusLeft),
            ["Primary+G", "Primary+Left"]
        );
        assert_eq!(
            override_texts(&draft, ActionId::FocusLeft).unwrap(),
            ["Primary+G", "Primary+Left"]
        );
        assert!(detect_duplicates(draft.resolved()).is_empty());
    }

    #[test]
    fn stale_edited_slot_refuses_exchange_without_change() {
        let mut draft = draft();
        let swap = draft
            .change(ActionId::ToggleFloat, Some(0), chord("Primary+H"))
            .unwrap()
            .expect("collision must propose a swap");
        // The edited slot is rebound through a clean change first.
        draft
            .change(ActionId::ToggleFloat, Some(0), chord("Primary+Ctrl+T"))
            .unwrap();

        let error = draft.apply_swap(swap).unwrap_err();

        assert!(error.contains("has changed"), "{error}");
        assert_eq!(texts(&draft, ActionId::ToggleFloat), ["Primary+Ctrl+T"]);
        assert_eq!(
            texts(&draft, ActionId::FocusLeft),
            ["Primary+H", "Primary+Left"]
        );
    }

    #[test]
    fn exchange_refused_when_old_chord_would_still_be_duplicated() {
        // ToggleMaximize already holds Primary+G alongside ToggleFloat, so
        // exchanging ToggleFloat's Primary+G into FocusLeft would duplicate it.
        let mut initial = settings();
        initial
            .overrides
            .insert(ActionId::ToggleMaximize, vec![chord("Primary+G")]);
        let mut draft = Draft::new(initial, HostPlatform::Gnome.capabilities()).unwrap();

        let error = draft
            .change(ActionId::ToggleFloat, Some(0), chord("Primary+H"))
            .unwrap_err();
        assert!(error.contains("would still"), "{error}");
        assert!(error.contains("duplicate"), "{error}");

        // The same refusal holds if the swap is applied directly.
        let swap = Swap {
            other: ActionId::FocusLeft,
            action: ActionId::ToggleFloat,
            slot: Some(0),
            chord: chord("Primary+H"),
            other_chord: chord("Primary+H"),
            replaced_chord: Some(chord("Primary+G")),
        };
        let error = draft.apply_swap(swap).unwrap_err();
        assert!(error.contains("more than one action"), "{error}");

        assert_eq!(texts(&draft, ActionId::ToggleFloat), ["Primary+G"]);
        assert_eq!(
            texts(&draft, ActionId::FocusLeft),
            ["Primary+H", "Primary+Left"]
        );
        assert_eq!(override_texts(&draft, ActionId::ToggleFloat), None);
    }

    #[test]
    fn labels_use_gnome_names_under_the_staged_role() {
        let draft = draft();
        assert_eq!(draft.chord_label(chord("Primary+H")), "Super+H");
        assert_eq!(draft.modifier_label(LogicalModifier::Primary), "Super");
        assert_eq!(draft.modifier_label(LogicalModifier::Ctrl), "Ctrl");
        assert_eq!(draft.modifier_label(LogicalModifier::Alt), "Alt");
        assert_eq!(draft.modifier_label(LogicalModifier::Shift), "Shift");

        // Under a Control primary role the same logical names map the other way.
        let mut caps = HostPlatform::Gnome.capabilities();
        caps.allowed_primary_roles
            .push(PrimaryModifierRole::Control);
        let mut control_settings = settings();
        control_settings.primary_modifier = PrimaryModifierRole::Control;
        let draft = Draft::new(control_settings, caps).unwrap();
        assert_eq!(draft.chord_label(chord("Primary+H")), "Ctrl+H");
        assert_eq!(draft.modifier_label(LogicalModifier::Primary), "Ctrl");
        assert_eq!(draft.modifier_label(LogicalModifier::Ctrl), "Super");
    }

    #[test]
    fn duplicate_within_action_refuses_without_change() {
        let mut draft = draft();

        let error = draft
            .change(ActionId::FocusLeft, None, chord("Primary+H"))
            .unwrap_err();

        assert_eq!(
            error,
            "'Super+H' is already bound to 'Focus left' in another slot"
        );
        assert_eq!(
            texts(&draft, ActionId::FocusLeft),
            ["Primary+H", "Primary+Left"]
        );
        assert!(draft.settings().overrides.is_empty());
    }

    #[test]
    fn stale_swap_refuses_without_change() {
        let mut draft = draft();
        let swap = draft
            .change(ActionId::ToggleFloat, None, chord("Primary+H"))
            .unwrap()
            .expect("collision must propose a move");
        // The owner gives the chord up through a different edit first.
        draft.remove(ActionId::FocusLeft, 0).unwrap();

        let error = draft.apply_swap(swap).unwrap_err();

        assert!(error.contains("no longer bound"), "{error}");
        assert_eq!(texts(&draft, ActionId::ToggleFloat), ["Primary+G"]);
        assert_eq!(texts(&draft, ActionId::FocusLeft), ["Primary+Left"]);
    }

    #[test]
    fn unsupported_action_and_invalid_chord_refuse_without_change() {
        let mut draft = draft();

        // GNOME does not support the launcher actions.
        let error = draft
            .change(ActionId::LaunchBrowser, None, chord("Primary+B"))
            .unwrap_err();
        assert!(error.contains("not supported"), "{error}");
        let error = draft.remove(ActionId::LaunchBrowser, 0).unwrap_err();
        assert!(error.contains("not supported"), "{error}");

        let bare = Chord {
            modifiers: ModifierMask::EMPTY,
            key: KeyCode::KeyF,
        };
        let error = draft.change(ActionId::ToggleFloat, None, bare).unwrap_err();
        assert!(error.contains("invalid chord"), "{error}");

        assert_eq!(texts(&draft, ActionId::ToggleFloat), ["Primary+G"]);
        assert!(draft.settings().overrides.is_empty());
    }

    #[test]
    fn append_to_explicitly_disabled_action_starts_from_empty() {
        let mut initial = settings();
        initial.overrides.insert(ActionId::ToggleFloat, Vec::new());
        let mut draft = Draft::new(initial, HostPlatform::Gnome.capabilities()).unwrap();
        assert!(texts(&draft, ActionId::ToggleFloat).is_empty());

        let proposed = draft
            .change(ActionId::ToggleFloat, None, chord("Primary+Ctrl+G"))
            .unwrap();

        assert_eq!(proposed, None);
        assert_eq!(
            override_texts(&draft, ActionId::ToggleFloat).unwrap(),
            ["Primary+Ctrl+G"]
        );
    }
}
