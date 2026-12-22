use super::*;
use std::collections::{BTreeMap, BTreeSet};
use tiler_core::shortcuts::{
    ActionId, Chord, ConflictMode, ConflictSeverity, HostConflict, HostConflictRemediation,
    KeyCode, LogicalModifier, ModifierMask, PhysicalModifiers, PrimaryModifierRole, ResolvedKeymap,
    ShortcutProfile,
};
use tiler_settings::host_backend::{ApplyPlan, RestoreEntryPreview, RestorePlan, SnapshotToken};
use tiler_settings::schema_v2::ShortcutSettings;
use tiler_settings::shortcuts::HostPlatform;

mod parent_lane;
mod runner_cases;

fn capabilities() -> ShortcutHostCapabilities {
    // Fake backend reports the real GNOME contract (launchers excluded).
    HostPlatform::Gnome.capabilities()
}

fn settings() -> ShortcutSettings {
    ShortcutSettings {
        primary_modifier: PrimaryModifierRole::Super,
        ..ShortcutSettings::default()
    }
}

fn ready_outcome() -> LoadOutcome {
    LoadOutcome::Ready {
        settings: settings(),
        capabilities: capabilities(),
    }
}

fn load_generation(effects: &[Effect]) -> u64 {
    effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Load { generation } => Some(*generation),
            _ => None,
        })
        .expect("one load effect")
}

fn plan_generation(effects: &[Effect]) -> u64 {
    effects
        .iter()
        .find_map(|effect| match effect {
            Effect::PlanApply { generation, .. } => Some(*generation),
            _ => None,
        })
        .expect("one plan-apply effect")
}

fn execute_generation(effects: &[Effect]) -> u64 {
    effects
        .iter()
        .find_map(|effect| match effect {
            Effect::ExecuteApply { generation, .. } => Some(*generation),
            _ => None,
        })
        .expect("one execute-apply effect")
}

/// State after a successful lazy load of the default settings.
fn loaded_state() -> State {
    let mut state = State::default();
    let effects = state.apply(Message::Reload);
    let generation = load_generation(&effects);
    let effects = state.apply(Message::LoadFinished {
        generation,
        outcome: ready_outcome(),
    });
    assert!(effects.is_empty());
    assert!(state.draft().is_some());
    assert!(!state.dirty());
    state
}

fn physical(chord: Chord) -> (PhysicalModifiers, KeyCode) {
    (
        PrimaryModifierRole::Super.resolve(chord.modifiers),
        chord.key,
    )
}

/// A `Primary+key` chord no action currently resolves to.
fn free_key(draft: &Draft) -> KeyCode {
    let used: BTreeSet<(PhysicalModifiers, KeyCode)> = draft
        .resolved()
        .bindings
        .values()
        .flatten()
        .map(|chord| physical(*chord))
        .collect();
    let mask = ModifierMask {
        primary: true,
        ..ModifierMask::EMPTY
    };
    KeyCode::ALL
        .iter()
        .copied()
        .find(|key| {
            !used.contains(&physical(Chord {
                modifiers: mask,
                key: *key,
            }))
        })
        .expect("a free key")
}

/// The first resolved chord owned by an action other than `skip`.
fn foreign_chord(draft: &Draft, skip: ActionId) -> (ActionId, Chord) {
    for action in ActionId::ALL {
        if action == skip {
            continue;
        }
        if let Some(chord) = draft.resolved().chords(action).first() {
            return (action, *chord);
        }
    }
    panic!("some action must own a chord");
}

/// Stage one new chord on `action` through the manual drawer.
fn accept_new_chord(state: &mut State, action: ActionId) {
    let key = free_key(state.draft().expect("draft loaded"));
    assert!(state.apply(Message::OpenManual(action, None)).is_empty());
    assert!(
        state
            .apply(Message::ToggleModifier(LogicalModifier::Primary))
            .is_empty()
    );
    assert!(state.apply(Message::SelectKey(key)).is_empty());
    assert!(state.apply(Message::AcceptChord).is_empty());
    assert!(state.manual().is_none(), "plain accept closes the drawer");
    assert!(state.dirty());
}

fn blocker() -> HostConflict {
    HostConflict {
        action: ActionId::FocusLeft,
        chord: Chord {
            modifiers: ModifierMask {
                primary: true,
                ..ModifierMask::EMPTY
            },
            key: KeyCode::KeyH,
        },
        severity: ConflictSeverity::Blocker,
        remediation: HostConflictRemediation::RestoreFirst,
        holder_label: "GNOME Shell".to_owned(),
        consequence: "Held by GNOME Shell.".to_owned(),
        safe_fallback: None,
        settings_uri: None,
    }
}

fn apply_plan(blockers: Vec<HostConflict>) -> ApplyPlan {
    ApplyPlan {
        token: SnapshotToken("plan-token".to_owned()),
        target: ResolvedKeymap {
            profile: ShortcutProfile::Cosmic,
            conflict_mode: ConflictMode::OverrideOs,
            primary_role: PrimaryModifierRole::Super,
            bindings: BTreeMap::new(),
            conflicts: Vec::new(),
        },
        host_mutations: Vec::new(),
        blockers,
        requires_confirmation: false,
    }
}

fn restore_plan() -> RestorePlan {
    RestorePlan {
        token: SnapshotToken("restore-token".to_owned()),
        entries: vec![RestoreEntryPreview(
            "org.gnome.shell.keybindings".to_owned(),
        )],
        preserved_external_edits: vec!["external edit kept".to_owned()],
    }
}

fn applied_outcome(settings: ShortcutSettings) -> ExecuteOutcome {
    ExecuteOutcome::Applied {
        settings,
        capabilities: capabilities(),
        summary: "Applied.".to_owned(),
    }
}

/// Preview apply and land `plan` as the showing preview.
fn showing_apply_plan(state: &mut State, plan: ApplyPlan) {
    let effects = state.apply(Message::PreviewApply);
    let generation = plan_generation(&effects);
    assert!(state.busy());
    let effects = state.apply(Message::PlanApplyFinished {
        generation,
        outcome: PlanApplyOutcome::Ready(plan),
    });
    assert!(effects.is_empty());
    assert!(!state.busy());
    assert!(state.apply_plan().is_some());
}

/// Open the drawer, compose `chord`, accept it; a collision leaves a pending swap.
fn offer_chord(state: &mut State, action: ActionId, slot: Option<usize>, chord: Chord) {
    assert!(state.apply(Message::OpenManual(action, slot)).is_empty());
    for modifier in LogicalModifier::ALL {
        let held = state.manual().expect("drawer").modifiers.contains(modifier);
        if held != chord.modifiers.contains(modifier) {
            assert!(state.apply(Message::ToggleModifier(modifier)).is_empty());
        }
    }
    assert!(state.apply(Message::SelectKey(chord.key)).is_empty());
    assert!(state.apply(Message::AcceptChord).is_empty());
}

/// Preview restore and land the showing restore plan.
fn showing_restore_plan(state: &mut State) {
    let effects = state.apply(Message::PreviewRestore);
    let generation = restore_plan_generation(&effects);
    let outcome = PlanRestoreOutcome::Ready(restore_plan());
    let effects = state.apply(Message::PlanRestoreFinished {
        generation,
        outcome,
    });
    assert!(effects.is_empty());
    assert!(!state.busy());
    assert!(state.restore_plan().is_some());
}

/// Confirm the showing restore plan; return the execute generation.
fn confirming_restore(state: &mut State) -> u64 {
    let effects = state.apply(Message::ConfirmRestore(state.confirmation_generation()));
    let generation = restore_execute_generation(&effects);
    assert!(state.busy());
    generation
}

/// Loaded state: FocusRight override staged, pending-swap drawer on
/// FocusLeft slot 0 (a replacement, not an append).
fn state_with_pending_swap() -> State {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusRight);
    let (_owner, chord) = foreign_chord(state.draft().expect("draft"), ActionId::FocusLeft);
    offer_chord(&mut state, ActionId::FocusLeft, Some(0), chord);
    let manual = state.manual().expect("drawer");
    assert_eq!(manual.slot, Some(0));
    assert!(manual.swap.is_some());
    state
}

#[test]
fn lazy_load_defers_until_backend_ready_and_ignores_stale_completion() {
    let mut state = State::default();
    assert!(state.on_enter(false).is_empty());
    assert!(!state.busy());
    assert!(state.draft().is_none());

    let effects = state.on_backend_ready();
    let generation = load_generation(&effects);
    assert!(state.busy());

    // A completion for any other generation is stale and ignored.
    let effects = state.apply(Message::LoadFinished {
        generation: generation + 9,
        outcome: ready_outcome(),
    });
    assert!(effects.is_empty());
    assert!(state.busy());
    assert!(state.draft().is_none());

    let effects = state.apply(Message::LoadFinished {
        generation,
        outcome: ready_outcome(),
    });
    assert!(effects.is_empty());
    assert!(!state.busy());
    assert!(state.draft().is_some());
    assert!(!state.dirty());
}

#[test]
fn reload_adopts_current_and_discards_staged_edits() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    showing_apply_plan(&mut state, apply_plan(Vec::new()));

    let effects = state.apply(Message::Reload);
    let generation = load_generation(&effects);
    let effects = state.apply(Message::LoadFinished {
        generation,
        outcome: ready_outcome(),
    });
    assert!(effects.is_empty());
    assert!(!state.dirty());
    assert!(state.apply_plan().is_none());
}

#[test]
fn draft_change_clears_showing_apply_plan() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    showing_apply_plan(&mut state, apply_plan(Vec::new()));

    assert!(
        state
            .apply(Message::Inherit(ActionId::FocusLeft))
            .is_empty()
    );
    assert!(
        state.apply_plan().is_none(),
        "stale preview must not confirm"
    );
    assert!(!state.dirty(), "inheriting again restores the saved draft");
    assert!(
        state
            .apply(Message::ConfirmApply(state.confirmation_generation()))
            .is_empty()
    );
}

#[test]
fn blocked_apply_cannot_confirm_but_restore_refreshes_preview_only() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    showing_apply_plan(&mut state, apply_plan(vec![blocker()]));

    // Blocked: confirm is refused and the preview stays for the
    // explicit restore path out.
    assert!(
        state
            .apply(Message::ConfirmApply(state.confirmation_generation()))
            .is_empty()
    );
    assert!(!state.busy());
    assert!(state.apply_plan().is_some());

    let effects = state.apply(Message::PreviewRestore);
    let restore_gen = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::PlanRestore { generation } => Some(*generation),
            _ => None,
        })
        .expect("one plan-restore effect");
    assert!(
        state
            .apply(Message::PlanRestoreFinished {
                generation: restore_gen,
                outcome: PlanRestoreOutcome::Ready(restore_plan()),
            })
            .is_empty()
    );
    assert!(state.restore_plan().is_some());
    assert!(state.apply_plan().is_none());

    let effects = state.apply(Message::ConfirmRestore(state.confirmation_generation()));
    let execute_gen = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::ExecuteRestore { generation, .. } => Some(*generation),
            _ => None,
        })
        .expect("one execute-restore effect");
    let effects = state.apply(Message::ExecuteRestoreFinished {
        generation: execute_gen,
        outcome: applied_outcome(settings()),
    });
    // Successful restore from a blocked apply refreshes the staged
    // apply preview - preview only, never an execution.
    let refresh_gen = plan_generation(&effects);
    assert!(state.busy(), "re-preview is in flight");
    assert!(state.apply_plan().is_none());
    assert!(state.dirty(), "staged edits survive the restore");

    assert!(
        state
            .apply(Message::PlanApplyFinished {
                generation: refresh_gen,
                outcome: PlanApplyOutcome::Ready(apply_plan(Vec::new())),
            })
            .is_empty()
    );
    assert!(state.apply_plan().is_some());
    assert!(!state.busy());
    assert!(state.dirty());
    // The rebuilt preview is inert until explicitly confirmed.
    let effects = state.apply(Message::ConfirmApply(state.confirmation_generation()));
    assert!(
        matches!(effects.first(), Some(Effect::ExecuteApply { .. })),
        "only the explicit confirm executes the rebuilt plan"
    );
    assert!(state.busy());
}

#[test]
fn change_binding_blocker_does_not_refresh_apply_after_restore() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    let mut held = blocker();
    held.remediation = HostConflictRemediation::ChangeBinding;
    showing_apply_plan(&mut state, apply_plan(vec![held]));

    // Still blocked for Apply...
    assert!(
        state
            .apply(Message::ConfirmApply(state.confirmation_generation()))
            .is_empty()
    );
    // ...but Restore is not its remedy, so previewing Restore must
    // not queue an apply re-preview afterwards.
    let effects = state.apply(Message::PreviewRestore);
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::PlanRestore { .. }))
    );
    assert!(!state.refresh_apply_after_restore);
}

#[test]
fn stale_execute_consumes_plan_keeps_draft_and_blocks_ops_while_busy() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    showing_apply_plan(&mut state, apply_plan(Vec::new()));

    let effects = state.apply(Message::ConfirmApply(state.confirmation_generation()));
    let generation = execute_generation(&effects);
    assert!(state.busy());
    // No second operation starts while execution is in flight.
    assert!(state.apply(Message::PreviewApply).is_empty());
    assert!(state.apply(Message::PreviewRestore).is_empty());
    assert!(state.apply(Message::Reload).is_empty());

    assert!(
        state
            .apply(Message::ExecuteApplyFinished {
                generation,
                outcome: ExecuteOutcome::Stale,
            })
            .is_empty()
    );
    assert!(!state.busy());
    assert!(state.apply_plan().is_none(), "stale plan is consumed");
    assert!(state.dirty(), "staged draft is kept for a fresh preview");
    assert!(
        state
            .status()
            .is_some_and(|text| text.contains("preview again"))
    );
}

#[test]
fn failed_execute_consumes_plan_and_keeps_draft() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    showing_apply_plan(&mut state, apply_plan(Vec::new()));

    let effects = state.apply(Message::ConfirmApply(state.confirmation_generation()));
    let generation = execute_generation(&effects);
    assert!(
        state
            .apply(Message::ExecuteApplyFinished {
                generation,
                outcome: ExecuteOutcome::Failed("host write refused".to_owned()),
            })
            .is_empty()
    );
    assert!(state.apply_plan().is_none());
    assert!(state.dirty());
    assert_eq!(state.status(), Some("host write refused"));
}

#[test]
fn successful_execute_adopts_reread_current() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    showing_apply_plan(&mut state, apply_plan(Vec::new()));

    let staged = state.draft().expect("draft").settings().clone();
    // Reread differs from staged, proving adoption trusts the reread.
    let reread = ShortcutSettings {
        profile: ShortcutProfile::Sway,
        ..staged.clone()
    };
    let effects = state.apply(Message::ConfirmApply(state.confirmation_generation()));
    let generation = execute_generation(&effects);
    assert!(
        state
            .apply(Message::ExecuteApplyFinished {
                generation,
                outcome: applied_outcome(reread.clone()),
            })
            .is_empty()
    );
    assert!(!state.dirty());
    assert_eq!(state.draft().expect("draft").settings(), &reread);
    assert_ne!(state.draft().expect("draft").settings(), &staged);
    assert_eq!(state.status(), Some("Applied."));
}

#[test]
fn baseline_change_at_preview_adopts_current_without_planning() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);

    let effects = state.apply(Message::PreviewApply);
    let generation = plan_generation(&effects);
    let changed = ShortcutSettings {
        profile: ShortcutProfile::Sway,
        ..settings()
    };
    assert!(
        state
            .apply(Message::PlanApplyFinished {
                generation,
                outcome: PlanApplyOutcome::BaselineChanged {
                    settings: changed.clone(),
                    capabilities: capabilities(),
                },
            })
            .is_empty()
    );
    assert_eq!(state.draft().expect("draft").settings(), &changed);
    assert!(!state.dirty());
    assert!(state.apply_plan().is_none());
    assert!(state.status().is_some());
}

#[test]
fn collision_offers_move_and_swap_applies_both_sides() {
    let mut state = loaded_state();
    let (owner, chord) = foreign_chord(state.draft().expect("draft"), ActionId::FocusLeft);

    offer_chord(&mut state, ActionId::FocusLeft, None, chord);

    let swap = state
        .manual()
        .expect("drawer stays open")
        .swap
        .clone()
        .expect("move proposed");
    assert_eq!(swap.other, owner);
    assert_eq!(swap.action, ActionId::FocusLeft);
    assert_eq!(swap.chord, chord);
    assert!(!state.dirty(), "proposal alone changes nothing");

    assert!(state.apply(Message::Swap).is_empty());
    assert!(state.manual().is_none());
    assert!(state.dirty());
    let resolved = state.draft().expect("draft").resolved();
    assert!(resolved.chords(ActionId::FocusLeft).contains(&chord));
    assert!(!resolved.chords(owner).contains(&chord));
}

#[test]
fn draft_mutations_dismiss_open_drawer_with_pending_swap() {
    // B1 regression: successful draft mutations close the drawer,
    // pending swap included, so nothing replays against the new draft.
    let mut state = state_with_pending_swap();
    let swap = state
        .manual()
        .expect("drawer")
        .swap
        .clone()
        .expect("pending swap");
    let owned = state.draft().expect("draft").resolved().chords(swap.other);
    let slot = owned
        .iter()
        .position(|held| *held == swap.chord)
        .expect("owner holds it");
    assert!(state.apply(Message::Remove(swap.other, slot)).is_empty());
    assert!(state.manual().is_none());
    assert!(
        !state
            .draft()
            .expect("draft")
            .resolved()
            .chords(swap.other)
            .contains(&swap.chord)
    );

    let mut state = state_with_pending_swap();
    assert!(
        state
            .apply(Message::Inherit(ActionId::FocusRight))
            .is_empty()
    );
    assert!(state.manual().is_none());
    assert!(!state.dirty(), "override dropped, back to the saved draft");

    let mut state = state_with_pending_swap();
    assert!(
        state
            .apply(Message::Profile(ShortcutProfile::Sway))
            .is_empty()
    );
    assert!(state.manual().is_none());
    assert_eq!(
        state.draft().expect("draft").settings().profile,
        ShortcutProfile::Sway
    );

    let mut state = state_with_pending_swap();
    assert!(
        state
            .apply(Message::ConflictMode(ConflictMode::KeepOs))
            .is_empty()
    );
    assert!(state.manual().is_none());
    assert_eq!(
        state.draft().expect("draft").settings().conflict_mode,
        ConflictMode::KeepOs
    );
}

#[test]
fn replacement_swap_exchanges_chords_through_reducer() {
    let mut state = loaded_state();
    let action = ActionId::ToggleFloat;
    let owner = ActionId::FocusLeft;
    let resolved = state.draft().expect("draft").resolved().clone();
    let replaced = resolved
        .chords(action)
        .first()
        .copied()
        .expect("slot 0 exists");
    let chord = resolved
        .chords(owner)
        .first()
        .copied()
        .expect("owner chord");
    let mut action_chords = resolved.chords(action).to_vec();
    let mut owner_chords = resolved.chords(owner).to_vec();
    offer_chord(&mut state, action, Some(0), chord);
    let swap = state
        .manual()
        .expect("drawer")
        .swap
        .clone()
        .expect("exchange proposed");
    assert_eq!(
        (swap.other, swap.action, swap.slot, swap.chord),
        (owner, action, Some(0), chord)
    );
    assert_eq!(swap.replaced_chord, Some(replaced));
    // Nothing is applied until the swap is confirmed.
    assert_eq!(
        state.draft().expect("draft").resolved().chords(action),
        action_chords.as_slice()
    );

    action_chords[0] = chord;
    let owner_slot = owner_chords.iter().position(|held| *held == chord);
    let owner_slot = owner_slot.expect("owner holds chord");
    owner_chords[owner_slot] = replaced;
    assert!(state.apply(Message::Swap).is_empty());
    assert!(state.manual().is_none());
    assert!(state.dirty());
    assert_eq!(
        state.draft().expect("draft").resolved().chords(action),
        action_chords.as_slice()
    );
    assert_eq!(
        state.draft().expect("draft").resolved().chords(owner),
        owner_chords.as_slice()
    );
}

#[test]
fn cancel_drawer_closes_drawer_then_preview_and_focus_search_is_noop() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    showing_apply_plan(&mut state, apply_plan(Vec::new()));

    assert!(state.apply(Message::FocusSearch).is_empty());
    assert!(state.apply_plan().is_some());

    assert!(
        state
            .apply(Message::OpenManual(ActionId::FocusLeft, None))
            .is_empty()
    );
    assert!(state.apply(Message::CancelDrawer).is_empty());
    assert!(state.manual().is_none());
    assert!(state.apply_plan().is_some(), "drawer cancel leaves preview");

    assert!(state.apply(Message::CancelDrawer).is_empty());
    assert!(
        state.apply_plan().is_none(),
        "second Escape cancels preview"
    );
}

#[test]
fn manual_drawer_prefills_existing_slot() {
    let mut state = loaded_state();
    let existing = state
        .draft()
        .expect("draft")
        .resolved()
        .chords(ActionId::FocusLeft)
        .first()
        .copied()
        .expect("slot exists");
    assert!(
        state
            .apply(Message::OpenManual(ActionId::FocusLeft, Some(0)))
            .is_empty()
    );
    let manual = state.manual().expect("drawer");
    assert_eq!(manual.modifiers, existing.modifiers);
    assert_eq!(manual.key, Some(existing.key));
    assert_eq!(manual.slot, Some(0));
}

#[test]
fn accept_without_usable_chord_reports_and_keeps_drawer() {
    let mut state = loaded_state();
    assert!(
        state
            .apply(Message::OpenManual(ActionId::FocusLeft, None))
            .is_empty()
    );

    assert!(state.apply(Message::AcceptChord).is_empty());
    assert!(state.status().is_some());
    assert!(state.manual().is_some());
    assert!(!state.dirty());

    // Shift alone cannot carry a bare letter.
    assert!(
        state
            .apply(Message::ToggleModifier(LogicalModifier::Shift))
            .is_empty()
    );
    assert!(state.apply(Message::SelectKey(KeyCode::KeyA)).is_empty());
    assert!(state.apply(Message::AcceptChord).is_empty());
    assert!(state.status().is_some());
    assert!(state.manual().is_some());
    assert!(!state.dirty());
}

fn restore_plan_generation(effects: &[Effect]) -> u64 {
    effects
        .iter()
        .find_map(|effect| match effect {
            Effect::PlanRestore { generation } => Some(*generation),
            _ => None,
        })
        .expect("one plan-restore effect")
}

fn restore_execute_generation(effects: &[Effect]) -> u64 {
    effects
        .iter()
        .find_map(|effect| match effect {
            Effect::ExecuteRestore { generation, .. } => Some(*generation),
            _ => None,
        })
        .expect("one execute-restore effect")
}

#[test]
fn canceled_preview_in_flight_drops_completion_but_stays_tracked() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    let effects = state.apply(Message::PreviewApply);
    let generation = plan_generation(&effects);
    assert!(state.busy());

    assert!(state.apply(Message::CancelPreview).is_empty());
    assert!(state.busy(), "canceled preview stays tracked for the lane");
    assert!(state.apply_plan().is_none());

    let effects = state.apply(Message::PlanApplyFinished {
        generation,
        outcome: PlanApplyOutcome::Ready(apply_plan(Vec::new())),
    });
    assert!(effects.is_empty());
    assert!(!state.busy());
    assert!(
        state.apply_plan().is_none(),
        "canceled preview must not resurrect"
    );
    assert_eq!(state.status(), None);
}

#[test]
fn drawer_escape_cancels_in_flight_restore_preview() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    showing_apply_plan(&mut state, apply_plan(vec![blocker()]));

    let effects = state.apply(Message::PreviewRestore);
    let generation = restore_plan_generation(&effects);
    assert!(state.busy());

    assert!(state.apply(Message::CancelDrawer).is_empty());
    assert!(state.busy(), "still tracked until the completion lands");
    assert!(state.apply_plan().is_none());

    let effects = state.apply(Message::PlanRestoreFinished {
        generation,
        outcome: PlanRestoreOutcome::Ready(restore_plan()),
    });
    assert!(
        effects.is_empty(),
        "dropped: no restore plan and no apply refresh"
    );
    assert!(!state.busy());
    assert!(state.restore_plan().is_none());
    assert!(
        state.dirty(),
        "staged draft untouched by the canceled restore preview"
    );
}

#[test]
fn fresh_preview_failure_does_not_leave_older_plan() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    showing_apply_plan(&mut state, apply_plan(Vec::new()));

    let effects = state.apply(Message::PreviewApply);
    let generation = plan_generation(&effects);
    assert!(
        state.apply_plan().is_none(),
        "a fresh preview supersedes the older plan at start"
    );
    assert!(
        state
            .apply(Message::PlanApplyFinished {
                generation,
                outcome: PlanApplyOutcome::Failed("host unavailable".to_owned()),
            })
            .is_empty()
    );
    assert!(state.apply_plan().is_none());
    assert_eq!(state.status(), Some("host unavailable"));
}

#[test]
fn reload_failure_does_not_leave_older_plan() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    showing_apply_plan(&mut state, apply_plan(Vec::new()));

    let effects = state.apply(Message::Reload);
    let generation = load_generation(&effects);
    assert!(state.apply_plan().is_none());
    assert!(
        state
            .apply(Message::LoadFinished {
                generation,
                outcome: LoadOutcome::Failed("backend down".to_owned()),
            })
            .is_empty()
    );
    assert!(state.apply_plan().is_none());
    assert!(state.dirty(), "staged edits survive a failed reload");
    assert_eq!(state.status(), Some("backend down"));
}

#[test]
fn successful_reload_clears_stale_status() {
    let mut state = loaded_state();
    assert!(
        state
            .apply(Message::OpenManual(ActionId::FocusLeft, None))
            .is_empty()
    );
    assert!(state.apply(Message::AcceptChord).is_empty());
    assert!(state.status().is_some());
    assert!(state.apply(Message::CancelDrawer).is_empty());

    let effects = state.apply(Message::Reload);
    let generation = load_generation(&effects);
    assert!(
        state
            .apply(Message::LoadFinished {
                generation,
                outcome: ready_outcome(),
            })
            .is_empty()
    );
    assert_eq!(state.status(), None, "adoption clears stale feedback");
}

#[test]
fn execute_consumes_plan_even_when_adoption_refuses_reread() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    let staged = state.draft().expect("draft").settings().clone();
    showing_apply_plan(&mut state, apply_plan(Vec::new()));

    let effects = state.apply(Message::ConfirmApply(state.confirmation_generation()));
    let generation = execute_generation(&effects);
    // Reread snapshot whose primary role the capabilities reject:
    // adoption refuses, but the executed plan is still consumed.
    let refused = ShortcutSettings {
        primary_modifier: PrimaryModifierRole::Control,
        ..settings()
    };
    assert!(
        state
            .apply(Message::ExecuteApplyFinished {
                generation,
                outcome: applied_outcome(refused),
            })
            .is_empty()
    );
    assert!(
        state.apply_plan().is_none(),
        "an executed plan never stays reusable"
    );
    assert_eq!(state.draft().expect("draft").settings(), &staged);
    assert!(state.dirty());
    assert!(state.status().is_some());
}

#[test]
fn empty_restore_plan_cannot_be_confirmed() {
    let mut state = loaded_state();
    let effects = state.apply(Message::PreviewRestore);
    let generation = restore_plan_generation(&effects);
    let mut empty = restore_plan();
    empty.entries.clear();
    assert!(
        state
            .apply(Message::PlanRestoreFinished {
                generation,
                outcome: PlanRestoreOutcome::Ready(empty),
            })
            .is_empty()
    );
    assert!(state.restore_plan().is_some());
    assert!(
        state
            .apply(Message::ConfirmRestore(state.confirmation_generation()))
            .is_empty()
    );
    assert!(!state.busy());
}

#[test]
fn restore_readback_drift_adopts_and_refuses_refresh() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    showing_apply_plan(&mut state, apply_plan(vec![blocker()]));

    let effects = state.apply(Message::PreviewRestore);
    let plan_generation = restore_plan_generation(&effects);
    assert!(
        state
            .apply(Message::PlanRestoreFinished {
                generation: plan_generation,
                outcome: PlanRestoreOutcome::Ready(restore_plan()),
            })
            .is_empty()
    );
    let effects = state.apply(Message::ConfirmRestore(state.confirmation_generation()));
    let execute_generation = restore_execute_generation(&effects);

    let changed = ShortcutSettings {
        profile: ShortcutProfile::Sway,
        ..settings()
    };
    let effects = state.apply(Message::ExecuteRestoreFinished {
        generation: execute_generation,
        outcome: ExecuteOutcome::Applied {
            summary: "Restored.".to_owned(),
            settings: changed.clone(),
            capabilities: capabilities(),
        },
    });
    assert!(
        effects.is_empty(),
        "no apply refresh against a drifted baseline"
    );
    assert!(!state.busy());
    assert_eq!(state.draft().expect("draft").settings(), &changed);
    assert!(
        !state.dirty(),
        "old draft is not replayed under the new baseline"
    );
    assert!(state.apply_plan().is_none());
    // The restore result is included in the drift messaging.
    assert!(
        state.status().is_some_and(|text| {
            text.contains("Restored.") && text.contains("changed elsewhere")
        })
    );
}

#[test]
fn late_old_restore_confirmation_cannot_confirm_newer_preview() {
    let mut state = loaded_state();
    showing_restore_plan(&mut state);
    let stale = state.confirmation_generation();
    showing_restore_plan(&mut state);
    assert!(state.apply(Message::ConfirmRestore(stale)).is_empty());
    assert!(!state.busy());
    assert!(state.restore_plan().is_some(), "newer preview untouched");
    let effects = state.apply(Message::ConfirmRestore(state.confirmation_generation()));
    assert!(matches!(
        effects.first(),
        Some(Effect::ExecuteRestore { .. })
    ));
    assert!(state.busy());
}

#[test]
fn stale_restore_execute_consumes_plan_and_keeps_draft() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    // Arm the post-restore apply refresh realistically: preview the
    // restore from a showing blocked apply preview.
    showing_apply_plan(&mut state, apply_plan(vec![blocker()]));
    showing_restore_plan(&mut state);
    assert!(
        state.refresh_apply_after_restore,
        "a blocked apply preview arms the refresh"
    );
    let generation = confirming_restore(&mut state);

    // A completion for another generation is stale and ignored.
    let finished = |generation, outcome| Message::ExecuteRestoreFinished {
        generation,
        outcome,
    };
    assert!(
        state
            .apply(finished(generation + 9, ExecuteOutcome::Stale))
            .is_empty()
    );
    assert!(state.busy());
    assert!(state.restore_plan().is_some());
    assert!(
        state.refresh_apply_after_restore,
        "wrong-generation completion leaves the refresh armed"
    );
    assert!(
        state
            .apply(finished(generation, ExecuteOutcome::Stale))
            .is_empty()
    );
    assert!(!state.busy());
    assert!(
        state.restore_plan().is_none(),
        "stale restore plan is consumed"
    );
    assert!(
        !state.refresh_apply_after_restore,
        "active stale rejection clears the refresh"
    );
    assert!(state.dirty(), "staged draft kept for a fresh preview");
    assert!(
        state
            .status()
            .is_some_and(|text| text.contains("preview the restore again"))
    );
}

#[test]
fn failed_restore_execute_consumes_plan_and_keeps_draft() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    // Arm the post-restore apply refresh realistically: preview the
    // restore from a showing blocked apply preview.
    showing_apply_plan(&mut state, apply_plan(vec![blocker()]));
    showing_restore_plan(&mut state);
    assert!(
        state.refresh_apply_after_restore,
        "a blocked apply preview arms the refresh"
    );
    let generation = confirming_restore(&mut state);

    // A completion for another generation is stale and ignored.
    assert!(
        state
            .apply(Message::ExecuteRestoreFinished {
                generation: generation + 9,
                outcome: ExecuteOutcome::Failed("host write refused".to_owned()),
            })
            .is_empty()
    );
    assert!(state.busy());
    assert!(state.restore_plan().is_some());
    assert!(
        state.refresh_apply_after_restore,
        "wrong-generation completion leaves the refresh armed"
    );
    assert!(
        state
            .apply(Message::ExecuteRestoreFinished {
                generation,
                outcome: ExecuteOutcome::Failed("host write refused".to_owned()),
            })
            .is_empty()
    );
    assert!(!state.busy());
    assert!(state.restore_plan().is_none());
    assert!(
        !state.refresh_apply_after_restore,
        "active failure clears the refresh"
    );
    assert!(state.dirty());
    assert_eq!(state.status(), Some("host write refused"));
}

#[test]
fn restore_success_without_prior_baseline_adopts_without_drift_message() {
    // No prior baseline (restore previewed after a failed load):
    // nothing drifted, so adoption carries only the summary.
    let mut state = State::default();
    showing_restore_plan(&mut state);
    let generation = confirming_restore(&mut state);
    let adopted = ShortcutSettings {
        profile: ShortcutProfile::Sway,
        ..settings()
    };
    let outcome = ExecuteOutcome::Applied {
        settings: adopted.clone(),
        capabilities: capabilities(),
        summary: "Restored.".to_owned(),
    };
    let effects = state.apply(Message::ExecuteRestoreFinished {
        generation,
        outcome,
    });
    assert!(effects.is_empty());
    assert!(!state.busy());
    assert!(state.restore_plan().is_none());
    assert_eq!(state.draft().expect("draft").settings(), &adopted);
    assert!(!state.dirty());
    assert_eq!(state.status(), Some("Restored."));
}

#[test]
fn lane_settle_hooks_settle_only_matching_preview_ops() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    let effects = state.apply(Message::PreviewApply);
    let generation = plan_generation(&effects);
    assert!(!state.settle_canceled_preview(generation), "not canceled");
    assert!(
        !state.settle_dropped_preview(generation + 9),
        "wrong generation"
    );
    assert!(state.busy());
    assert!(state.settle_dropped_preview(generation));
    assert!(!state.busy());

    // Canceled preview settles via its hook; a late completion is dropped.
    let effects = state.apply(Message::PreviewApply);
    let generation = plan_generation(&effects);
    assert!(state.apply(Message::CancelPreview).is_empty());
    assert!(state.busy());
    assert!(state.settle_canceled_preview(generation));
    assert!(!state.busy());
    let outcome = PlanApplyOutcome::Ready(apply_plan(Vec::new()));
    assert!(
        state
            .apply(Message::PlanApplyFinished {
                generation,
                outcome
            })
            .is_empty()
    );
    assert!(state.apply_plan().is_none());

    // A dispatched execute is never settled by either hook.
    showing_apply_plan(&mut state, apply_plan(Vec::new()));
    let effects = state.apply(Message::ConfirmApply(state.confirmation_generation()));
    let generation = execute_generation(&effects);
    assert!(!state.settle_dropped_preview(generation));
    assert!(!state.settle_canceled_preview(generation));
    assert!(state.busy());
}

#[test]
fn saved_keymap_resolves_persisted_snapshot_not_staged_edits() {
    let mut state = loaded_state();
    let saved = state.saved_keymap().expect("persisted snapshot resolves");
    accept_new_chord(&mut state, ActionId::FocusLeft);
    let after = state
        .saved_keymap()
        .expect("persisted snapshot still resolves");
    assert_eq!(
        after.bindings, saved.bindings,
        "staged edits do not leak into the saved keymap"
    );
    assert_ne!(
        state.draft().expect("draft").resolved().bindings,
        saved.bindings,
        "the staged draft does differ"
    );
}

#[test]
fn late_old_confirmation_cannot_confirm_newer_preview() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    showing_apply_plan(&mut state, apply_plan(Vec::new()));
    let stale = state.confirmation_generation();

    // A newer preview replaces the plan under a new identity.
    let effects = state.apply(Message::PreviewApply);
    let generation = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::PlanApply { generation, .. } => Some(*generation),
            _ => None,
        })
        .expect("one plan-apply effect");
    assert!(
        state
            .apply(Message::PlanApplyFinished {
                generation,
                outcome: PlanApplyOutcome::Ready(apply_plan(Vec::new())),
            })
            .is_empty()
    );
    assert!(state.apply_plan().is_some());

    // A late click carrying the old preview's identity is declined
    // and leaves the newer preview untouched.
    assert!(state.apply(Message::ConfirmApply(stale)).is_empty());
    assert!(!state.busy());
    assert!(state.apply_plan().is_some());

    // The current identity confirms.
    let current = state.confirmation_generation();
    let effects = state.apply(Message::ConfirmApply(current));
    assert!(matches!(effects.first(), Some(Effect::ExecuteApply { .. })));
}

#[test]
fn dispatched_execute_ignores_cancel_until_settled() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    showing_apply_plan(&mut state, apply_plan(Vec::new()));

    let effects = state.apply(Message::ConfirmApply(state.confirmation_generation()));
    let generation = execute_generation(&effects);
    assert!(state.busy());

    // A dispatched write cannot be canceled: Escape hides neither
    // the preview nor stops the write. Both cancel gestures are
    // ignored until execution settles.
    assert!(state.apply(Message::CancelPreview).is_empty());
    assert!(state.apply_plan().is_some());
    assert!(state.busy());
    assert!(state.apply(Message::CancelDrawer).is_empty());
    assert!(state.apply_plan().is_some());
    assert!(state.busy());

    assert!(
        state
            .apply(Message::ExecuteApplyFinished {
                generation,
                outcome: applied_outcome(settings()),
            })
            .is_empty()
    );
    assert!(!state.busy());
    assert!(state.apply_plan().is_none());
    assert!(!state.dirty());
}

#[test]
fn restore_summary_survives_auto_refresh() {
    let mut state = loaded_state();
    accept_new_chord(&mut state, ActionId::FocusLeft);
    showing_apply_plan(&mut state, apply_plan(vec![blocker()]));

    let effects = state.apply(Message::PreviewRestore);
    let restore_gen = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::PlanRestore { generation } => Some(*generation),
            _ => None,
        })
        .expect("one plan-restore effect");
    assert!(
        state
            .apply(Message::PlanRestoreFinished {
                generation: restore_gen,
                outcome: PlanRestoreOutcome::Ready(restore_plan()),
            })
            .is_empty()
    );
    let effects = state.apply(Message::ConfirmRestore(state.confirmation_generation()));
    let execute_gen = effects
        .iter()
        .find_map(|effect| match effect {
            Effect::ExecuteRestore { generation, .. } => Some(*generation),
            _ => None,
        })
        .expect("one execute-restore effect");

    let effects = state.apply(Message::ExecuteRestoreFinished {
        generation: execute_gen,
        outcome: ExecuteOutcome::Applied {
            summary: "Restored OS shortcuts.".to_owned(),
            settings: settings(),
            capabilities: capabilities(),
        },
    });
    let refresh_gen = plan_generation(&effects);
    assert!(state.busy(), "auto-refresh re-preview is in flight");

    assert!(
        state
            .apply(Message::PlanApplyFinished {
                generation: refresh_gen,
                outcome: PlanApplyOutcome::Ready(apply_plan(Vec::new())),
            })
            .is_empty()
    );
    assert!(state.apply_plan().is_some());
    assert_eq!(
        state.status(),
        Some("Restored OS shortcuts."),
        "the restore result survives the refreshed preview landing"
    );
}

#[test]
fn fresh_preview_start_clears_old_feedback() {
    let mut state = loaded_state();
    // Produce feedback (accept with no key chosen).
    assert!(
        state
            .apply(Message::OpenManual(ActionId::FocusLeft, None))
            .is_empty()
    );
    assert!(state.apply(Message::AcceptChord).is_empty());
    assert!(state.status().is_some());
    assert!(state.apply(Message::CancelDrawer).is_empty());
    assert!(state.status().is_some());

    // Starting a fresh apply preview clears it immediately.
    let effects = state.apply(Message::PreviewApply);
    assert!(matches!(effects.first(), Some(Effect::PlanApply { .. })));
    assert_eq!(state.status(), None);

    // A failed apply preview leaves feedback that a fresh restore supersedes.
    assert!(
        state
            .apply(Message::PlanApplyFinished {
                generation: plan_generation(&effects),
                outcome: PlanApplyOutcome::Failed("host unavailable".to_owned()),
            })
            .is_empty()
    );
    assert_eq!(state.status(), Some("host unavailable"));
    let effects = state.apply(Message::PreviewRestore);
    assert!(matches!(effects.first(), Some(Effect::PlanRestore { .. })));
    assert_eq!(state.status(), None);
}
