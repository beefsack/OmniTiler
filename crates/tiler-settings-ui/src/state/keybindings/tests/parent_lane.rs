use super::*;
use crate::state::{
    Effect as ParentEffect, LoadOutcome as ParentLoadOutcome, LoadPurpose,
    Message as ParentMessage, State as ParentState,
};
use tiler_core::settings_catalog::SettingsPageId;
use tiler_settings::schema_v2::{PortableSettingsV2, PortableValue, RevisionToken};
use tiler_settings::storage::{LoadedSettings, SettingsSource};

mod capture;

fn ordinary_loaded(rev: u64, edits: &[(&str, PortableValue)]) -> LoadedSettings {
    let mut portable = PortableSettingsV2::default();
    for &(field, ref value) in edits {
        portable.set(field, value.clone()).expect("valid edit");
    }
    LoadedSettings {
        settings: portable,
        token: RevisionToken::json_v2(rev),
        source: SettingsSource::Existing,
        refusals: Vec::new(),
        backup_path: None,
    }
}

fn ordinary_ready(rev: u64, edits: &[(&str, PortableValue)]) -> ParentLoadOutcome {
    ParentLoadOutcome::Ready {
        loaded: Box::new(ordinary_loaded(rev, edits)),
        excluded_fields: &[],
        workspace_sections: Some(Vec::new()),
        system_facts: None,
    }
}

fn parent_ready() -> ParentState {
    let mut state = ParentState::default();
    let effects = state.apply(ParentMessage::LoadFinished {
        purpose: LoadPurpose::Initial,
        outcome: ordinary_ready(1, &[]),
    });
    assert!(effects.is_empty());
    state
}

fn kb_message(message: Message) -> ParentMessage {
    ParentMessage::Keybindings(Box::new(message))
}

fn has_parent_effect(effects: &[ParentEffect], probe: fn(&ParentEffect) -> bool) -> bool {
    effects.iter().any(probe)
}

fn kb_load_generation(effects: &[ParentEffect]) -> u64 {
    effects
        .iter()
        .find_map(|effect| match effect {
            ParentEffect::Keybindings(Effect::Load { generation }) => Some(*generation),
            _ => None,
        })
        .expect("one keybindings load effect")
}

/// Parent state with ordinary settings loaded and shortcuts loaded.
fn parent_ready_kb() -> ParentState {
    let mut state = parent_ready();
    let effects = state.apply(ParentMessage::Navigate(SettingsPageId::Keybindings));
    let generation = kb_load_generation(&effects);
    let effects = state.apply(kb_message(Message::LoadFinished {
        generation,
        outcome: ready_outcome(),
    }));
    assert!(effects.is_empty());
    assert!(state.keybindings().draft().is_some());
    state
}

/// Stage one shortcut chord through the parent message lane.
fn parent_stage_chord(state: &mut ParentState) {
    let key = free_key(state.keybindings().draft().expect("draft loaded"));
    assert!(
        state
            .apply(kb_message(Message::OpenManual(ActionId::FocusLeft, None)))
            .is_empty()
    );
    assert!(
        state
            .apply(kb_message(Message::ToggleModifier(
                LogicalModifier::Primary
            )))
            .is_empty()
    );
    assert!(state.apply(kb_message(Message::SelectKey(key))).is_empty());
    assert!(state.apply(kb_message(Message::AcceptChord)).is_empty());
    assert!(state.keybindings().dirty());
}

fn parent_kb_execute_generation(state: &mut ParentState) -> u64 {
    let effects = state.apply(kb_message(Message::PreviewApply));
    let generation = effects
        .iter()
        .find_map(|effect| match effect {
            ParentEffect::Keybindings(Effect::PlanApply { generation, .. }) => Some(*generation),
            _ => None,
        })
        .expect("one keybindings plan effect");
    assert!(
        state
            .apply(kb_message(Message::PlanApplyFinished {
                generation,
                outcome: PlanApplyOutcome::Ready(apply_plan(Vec::new())),
            }))
            .is_empty()
    );
    let confirmation = state.keybindings().confirmation_generation();
    let effects = state.apply(kb_message(Message::ConfirmApply(confirmation)));
    effects
        .iter()
        .find_map(|effect| match effect {
            ParentEffect::Keybindings(Effect::ExecuteApply { generation, .. }) => Some(*generation),
            _ => None,
        })
        .expect("one keybindings execute effect")
}

/// Show a clean apply preview through the parent message lane.
fn parent_show_apply_preview(state: &mut ParentState) {
    let effects = state.apply(kb_message(Message::PreviewApply));
    let generation = effects
        .iter()
        .find_map(|effect| match effect {
            ParentEffect::Keybindings(Effect::PlanApply { generation, .. }) => Some(*generation),
            _ => None,
        })
        .expect("one keybindings plan effect");
    assert!(
        state
            .apply(kb_message(Message::PlanApplyFinished {
                generation,
                outcome: PlanApplyOutcome::Ready(apply_plan(Vec::new())),
            }))
            .is_empty()
    );
    assert!(state.keybindings().apply_plan().is_some());
}

/// Show a restore preview through the parent message lane.
fn parent_show_restore_preview(state: &mut ParentState) {
    let effects = state.apply(kb_message(Message::PreviewRestore));
    let generation = effects
        .iter()
        .find_map(|effect| match effect {
            ParentEffect::Keybindings(Effect::PlanRestore { generation }) => Some(*generation),
            _ => None,
        })
        .expect("one keybindings restore plan effect");
    assert!(
        state
            .apply(kb_message(Message::PlanRestoreFinished {
                generation,
                outcome: PlanRestoreOutcome::Ready(restore_plan()),
            }))
            .is_empty()
    );
    assert!(state.keybindings().restore_plan().is_some());
}

/// Preview a restore and confirm it through the parent lane.
fn parent_restore_execute_generation(state: &mut ParentState) -> u64 {
    parent_show_restore_preview(state);
    let confirmation = state.keybindings().confirmation_generation();
    let effects = state.apply(kb_message(Message::ConfirmRestore(confirmation)));
    effects
        .iter()
        .find_map(|effect| match effect {
            ParentEffect::Keybindings(Effect::ExecuteRestore { generation, .. }) => {
                Some(*generation)
            }
            _ => None,
        })
        .expect("one keybindings restore execute effect")
}

/// Drive the ordinary lane into awaiting-reload via a reconcile
/// readback failure, leaving both lanes otherwise idle.
fn parent_enter_awaiting_reload(state: &mut ParentState) {
    let effects = state.apply(ParentMessage::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, saved_draft) = effects
        .iter()
        .find_map(|effect| match effect {
            ParentEffect::Save { save_id, draft, .. } => Some((*save_id, draft.clone())),
            _ => None,
        })
        .expect("one ordinary save effect");
    state.apply(ParentMessage::SaveFinished {
        save_id,
        outcome: crate::state::SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    state.apply(ParentMessage::LoadFinished {
        purpose: LoadPurpose::ReconcileAfterSave {
            saved_draft,
            saved_token: RevisionToken::json_v2(2),
            origin_page: state.page(),
        },
        outcome: ParentLoadOutcome::Failed("boom".to_owned()),
    });
    assert!(!state.can_edit(), "awaiting reload blocks editing");
}

#[test]
fn navigate_during_initial_load_triggers_lazy_kb_load_once_ready() {
    let mut state = ParentState::default();
    let effects = state.apply(ParentMessage::Navigate(SettingsPageId::Keybindings));
    assert!(
        !has_parent_effect(&effects, |effect| matches!(
            effect,
            ParentEffect::Keybindings(_)
        )),
        "no backend yet; only the want is recorded"
    );

    let effects = state.apply(ParentMessage::LoadFinished {
        purpose: LoadPurpose::Initial,
        outcome: ordinary_ready(1, &[]),
    });
    let generation = kb_load_generation(&effects);
    assert!(
        state
            .apply(kb_message(Message::LoadFinished {
                generation,
                outcome: ready_outcome(),
            }))
            .is_empty()
    );
    assert!(state.keybindings().draft().is_some());

    // Re-entering the page does not reload an adopted draft.
    assert!(
        state
            .apply(ParentMessage::Navigate(SettingsPageId::Tiling))
            .is_empty()
    );
    assert!(
        state
            .apply(ParentMessage::Navigate(SettingsPageId::Keybindings))
            .is_empty()
    );
}

#[test]
fn ordinary_edit_queues_behind_kb_execute_then_flushes() {
    let mut state = parent_ready_kb();
    parent_stage_chord(&mut state);
    let generation = parent_kb_execute_generation(&mut state);
    state.apply(ParentMessage::Navigate(SettingsPageId::Tiling));

    let effects = state.apply(ParentMessage::Edit("gaps.inner", PortableValue::Int(12)));
    assert!(
        !has_parent_effect(&effects, |effect| matches!(
            effect,
            ParentEffect::Save { .. }
        )),
        "ordinary save must not race the shortcut execute"
    );
    assert_eq!(state.value("gaps.inner"), Some(PortableValue::Int(12)));

    let staged = state
        .keybindings()
        .draft()
        .expect("draft")
        .settings()
        .clone();
    let effects = state.apply(kb_message(Message::ExecuteApplyFinished {
        generation,
        outcome: applied_outcome(staged),
    }));
    assert!(
        has_parent_effect(&effects, |effect| matches!(
            effect,
            ParentEffect::Save { .. }
        )),
        "queued ordinary edit flushes once shortcut work settles"
    );
}

#[test]
fn kb_preview_queues_behind_ordinary_save_and_readback() {
    let mut state = parent_ready_kb();
    parent_stage_chord(&mut state);

    let effects = state.apply(ParentMessage::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, saved_draft) = effects
        .iter()
        .find_map(|effect| match effect {
            ParentEffect::Save { save_id, draft, .. } => Some((*save_id, draft.clone())),
            _ => None,
        })
        .expect("one ordinary save effect");

    let effects = state.apply(kb_message(Message::PreviewApply));
    assert!(
        !has_parent_effect(&effects, |effect| matches!(
            effect,
            ParentEffect::Keybindings(_)
        )),
        "shortcut planning waits for the ordinary lane"
    );
    assert!(
        state.keybindings().busy(),
        "the operation is queued, not lost"
    );

    let effects = state.apply(ParentMessage::SaveFinished {
        save_id,
        outcome: crate::state::SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    assert!(
        has_parent_effect(&effects, |effect| matches!(effect, ParentEffect::Load(_))),
        "reconcile readback runs before queued shortcut work"
    );

    let effects = state.apply(ParentMessage::LoadFinished {
        purpose: LoadPurpose::ReconcileAfterSave {
            saved_draft,
            saved_token: RevisionToken::json_v2(2),
            origin_page: SettingsPageId::Tiling,
        },
        outcome: ordinary_ready(2, &[("gaps.inner", PortableValue::Int(12))]),
    });
    assert!(
        has_parent_effect(&effects, |effect| {
            matches!(effect, ParentEffect::Keybindings(Effect::PlanApply { .. }))
        }),
        "queued shortcut preview dispatches at the settle point"
    );
}

#[test]
fn close_waits_for_kb_execute_and_failure_cancels_close() {
    let mut state = parent_ready_kb();
    parent_stage_chord(&mut state);
    let generation = parent_kb_execute_generation(&mut state);

    let effects = state.apply(ParentMessage::CloseRequested);
    assert!(
        !has_parent_effect(&effects, |effect| matches!(
            effect,
            ParentEffect::CloseWindow
        )),
        "close waits for the explicit execute to settle"
    );

    let effects = state.apply(kb_message(Message::ExecuteApplyFinished {
        generation,
        outcome: ExecuteOutcome::Failed("host write refused".to_owned()),
    }));
    assert!(
        !has_parent_effect(&effects, |effect| matches!(
            effect,
            ParentEffect::CloseWindow
        )),
        "failed execute cancels the pending close"
    );

    // A fresh close from the settled state closes normally.
    let effects = state.apply(ParentMessage::CloseRequested);
    assert!(has_parent_effect(&effects, |effect| matches!(
        effect,
        ParentEffect::CloseWindow
    )));
}

#[test]
fn close_completes_after_kb_execute_success() {
    let mut state = parent_ready_kb();
    parent_stage_chord(&mut state);
    let generation = parent_kb_execute_generation(&mut state);

    let effects = state.apply(ParentMessage::CloseRequested);
    assert!(!has_parent_effect(&effects, |effect| matches!(
        effect,
        ParentEffect::CloseWindow
    )));

    let staged = state
        .keybindings()
        .draft()
        .expect("draft")
        .settings()
        .clone();
    let effects = state.apply(kb_message(Message::ExecuteApplyFinished {
        generation,
        outcome: applied_outcome(staged),
    }));
    assert!(has_parent_effect(&effects, |effect| matches!(
        effect,
        ParentEffect::CloseWindow
    )));
}

#[test]
fn edit_origin_resets_on_snapshot_adoption() {
    let mut state = parent_ready();
    let effects = state.apply(ParentMessage::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, saved_draft) = effects
        .iter()
        .find_map(|effect| match effect {
            ParentEffect::Save { save_id, draft, .. } => Some((*save_id, draft.clone())),
            _ => None,
        })
        .expect("one ordinary save effect");
    assert_eq!(state.edit_origin_page, Some(SettingsPageId::Tiling));

    assert!(
        state
            .apply(ParentMessage::SaveFinished {
                save_id,
                outcome: crate::state::SaveOutcome::Saved {
                    token: RevisionToken::json_v2(2),
                },
            })
            .iter()
            .any(|effect| matches!(effect, ParentEffect::Load(_)))
    );
    assert!(
        state
            .apply(ParentMessage::LoadFinished {
                purpose: LoadPurpose::ReconcileAfterSave {
                    saved_draft,
                    saved_token: RevisionToken::json_v2(2),
                    origin_page: SettingsPageId::Tiling,
                },
                outcome: ordinary_ready(2, &[("gaps.inner", PortableValue::Int(12))]),
            })
            .iter()
            .any(|effect| matches!(effect, ParentEffect::SavedExpiry { .. }))
    );
    assert_eq!(
        state.edit_origin_page, None,
        "clean reconcile clears the origin"
    );
    assert!(
        state
            .apply(ParentMessage::Edit("gaps.inner", PortableValue::Int(12)))
            .is_empty()
    );

    let effects = state.apply(ParentMessage::Reload);
    assert!(has_parent_effect(&effects, |effect| matches!(
        effect,
        ParentEffect::Load(LoadPurpose::Manual)
    )));
    assert!(
        state
            .apply(ParentMessage::LoadFinished {
                purpose: LoadPurpose::Manual,
                outcome: ordinary_ready(3, &[("gaps.inner", PortableValue::Int(12))]),
            })
            .is_empty()
    );
    assert_eq!(
        state.edit_origin_page, None,
        "snapshot adoption clears the stale edit origin"
    );
}

#[test]
fn kb_completion_does_not_flush_pending_debounce() {
    let mut state = parent_ready_kb();
    parent_stage_chord(&mut state);
    let generation = parent_kb_execute_generation(&mut state);

    let effects = state.apply(ParentMessage::Slide("gaps.inner", PortableValue::Int(12)));
    let slide_generation = effects
        .iter()
        .find_map(|effect| match effect {
            ParentEffect::Debounce { generation } => Some(*generation),
            _ => None,
        })
        .expect("one debounce effect");

    let staged = state
        .keybindings()
        .draft()
        .expect("draft")
        .settings()
        .clone();
    let effects = state.apply(kb_message(Message::ExecuteApplyFinished {
        generation,
        outcome: applied_outcome(staged),
    }));
    assert!(
        !has_parent_effect(&effects, |effect| matches!(
            effect,
            ParentEffect::Save { .. }
        )),
        "shortcut settling must not flush a slider drag early"
    );
    assert_eq!(state.value("gaps.inner"), Some(PortableValue::Int(12)));

    let effects = state.apply(ParentMessage::DebounceElapsed(slide_generation));
    assert!(
        has_parent_effect(&effects, |effect| matches!(
            effect,
            ParentEffect::Save { .. }
        )),
        "the debounce timer itself flushes the save"
    );
}

#[test]
fn close_with_queued_ordinary_edit_saves_before_closing() {
    let mut state = parent_ready_kb();
    parent_stage_chord(&mut state);
    let generation = parent_kb_execute_generation(&mut state);

    let effects = state.apply(ParentMessage::Edit("gaps.inner", PortableValue::Int(12)));
    assert!(!has_parent_effect(&effects, |effect| matches!(
        effect,
        ParentEffect::Save { .. }
    )));
    let effects = state.apply(ParentMessage::CloseRequested);
    assert!(effects.is_empty(), "close waits for the shortcut execute");

    let staged = state
        .keybindings()
        .draft()
        .expect("draft")
        .settings()
        .clone();
    let effects = state.apply(kb_message(Message::ExecuteApplyFinished {
        generation,
        outcome: applied_outcome(staged),
    }));
    assert!(
        has_parent_effect(&effects, |effect| matches!(
            effect,
            ParentEffect::Save { .. }
        )),
        "the queued ordinary edit saves first"
    );
    assert!(!has_parent_effect(&effects, |effect| matches!(
        effect,
        ParentEffect::CloseWindow
    )));
    let (save_id, saved_draft) = effects
        .iter()
        .find_map(|effect| match effect {
            ParentEffect::Save { save_id, draft, .. } => Some((*save_id, draft.clone())),
            _ => None,
        })
        .expect("one ordinary save effect");

    let effects = state.apply(ParentMessage::SaveFinished {
        save_id,
        outcome: crate::state::SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    assert!(has_parent_effect(&effects, |effect| matches!(
        effect,
        ParentEffect::Load(_)
    )));
    let effects = state.apply(ParentMessage::LoadFinished {
        purpose: LoadPurpose::ReconcileAfterSave {
            saved_draft,
            saved_token: RevisionToken::json_v2(2),
            origin_page: SettingsPageId::Keybindings,
        },
        outcome: ordinary_ready(2, &[("gaps.inner", PortableValue::Int(12))]),
    });
    assert!(
        has_parent_effect(&effects, |effect| matches!(
            effect,
            ParentEffect::CloseWindow
        )),
        "close completes after the queued save reconciles"
    );
}

#[test]
fn confirm_declined_while_ordinary_lane_busy_keeps_preview() {
    let mut state = parent_ready_kb();
    parent_stage_chord(&mut state);

    // Show a clean preview without confirming it.
    let effects = state.apply(kb_message(Message::PreviewApply));
    let generation = effects
        .iter()
        .find_map(|effect| match effect {
            ParentEffect::Keybindings(Effect::PlanApply { generation, .. }) => Some(*generation),
            _ => None,
        })
        .expect("one keybindings plan effect");
    assert!(
        state
            .apply(kb_message(Message::PlanApplyFinished {
                generation,
                outcome: PlanApplyOutcome::Ready(apply_plan(Vec::new())),
            }))
            .is_empty()
    );
    assert!(state.keybindings().apply_plan().is_some());

    // Ordinary save in flight.
    let effects = state.apply(ParentMessage::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, saved_draft) = effects
        .iter()
        .find_map(|effect| match effect {
            ParentEffect::Save { save_id, draft, .. } => Some((*save_id, draft.clone())),
            _ => None,
        })
        .expect("one ordinary save effect");
    assert!(!state.shortcut_confirmation_available());

    // A confirm click now is declined at the parent: nothing is
    // dispatched and the preview is not consumed.
    let confirmation = state.keybindings().confirmation_generation();
    assert!(
        state
            .apply(kb_message(Message::ConfirmApply(confirmation)))
            .is_empty()
    );
    assert!(
        state.keybindings().apply_plan().is_some(),
        "declined confirm keeps the preview"
    );
    assert!(!state.keybindings().busy());

    // Settle the ordinary lane; the preview survives and a fresh
    // confirm executes.
    state.apply(ParentMessage::SaveFinished {
        save_id,
        outcome: crate::state::SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    state.apply(ParentMessage::LoadFinished {
        purpose: LoadPurpose::ReconcileAfterSave {
            saved_draft,
            saved_token: RevisionToken::json_v2(2),
            origin_page: SettingsPageId::Keybindings,
        },
        outcome: ordinary_ready(2, &[("gaps.inner", PortableValue::Int(12))]),
    });
    let confirmation = state.keybindings().confirmation_generation();
    state.apply(ParentMessage::Navigate(SettingsPageId::Tiling));
    assert!(
        state
            .apply(kb_message(Message::ConfirmApply(confirmation)))
            .is_empty(),
        "an off-page confirmation cannot start a write"
    );
    state.apply(ParentMessage::Navigate(SettingsPageId::Keybindings));
    assert!(state.shortcut_confirmation_available());
    assert!(state.keybindings().apply_plan().is_some());
    let effects = state.apply(kb_message(Message::ConfirmApply(confirmation)));
    assert!(has_parent_effect(&effects, |effect| matches!(
        effect,
        ParentEffect::Keybindings(Effect::ExecuteApply { .. })
    )));
}

#[test]
fn failed_execute_canceling_close_routes_to_keybindings() {
    let mut state = parent_ready_kb();
    parent_stage_chord(&mut state);
    let generation = parent_kb_execute_generation(&mut state);

    // Navigate away mid-execute, then request close: it waits.
    state.apply(ParentMessage::Navigate(SettingsPageId::Tiling));
    assert!(state.apply(ParentMessage::CloseRequested).is_empty());

    // The confirmed failure cancels the close and routes back to
    // Keybindings so the explanation (kept in shortcut status) is
    // visible instead of stranded on the page navigated to.
    let effects = state.apply(kb_message(Message::ExecuteApplyFinished {
        generation,
        outcome: ExecuteOutcome::Failed("boom".to_owned()),
    }));
    assert!(!has_parent_effect(&effects, |effect| matches!(
        effect,
        ParentEffect::CloseWindow
    )));
    assert_eq!(state.page(), SettingsPageId::Keybindings);
    assert!(
        state
            .keybindings()
            .status()
            .is_some_and(|text| text.contains("boom"))
    );
}

#[test]
fn awaiting_reload_refuses_both_confirms_and_new_work() {
    // Apply: a showing preview cannot be confirmed while awaiting
    // reload, even with both lanes otherwise idle on Keybindings.
    let mut state = parent_ready_kb();
    parent_stage_chord(&mut state);
    parent_show_apply_preview(&mut state);
    parent_enter_awaiting_reload(&mut state);
    assert!(state.has_loaded_settings());
    assert!(!state.shortcut_confirmation_available());
    let confirmation = state.keybindings().confirmation_generation();
    assert!(
        state
            .apply(kb_message(Message::ConfirmApply(confirmation)))
            .is_empty(),
        "awaiting-reload apply confirm is refused"
    );
    assert!(
        state.keybindings().apply_plan().is_some(),
        "refused confirm keeps the preview"
    );
    assert!(!state.keybindings().busy());
    // New user work cannot start either, and the showing preview is
    // left untouched by every refused message.
    for message in [
        Message::PreviewApply,
        Message::PreviewRestore,
        Message::Reload,
    ] {
        assert!(state.apply(kb_message(message)).is_empty());
    }
    assert!(
        state.keybindings().apply_plan().is_some(),
        "refused preview/reload leaves the preview untouched"
    );
    assert!(!state.keybindings().busy());

    // In-memory draft/drawer/filter mutations are gated the same
    // way: forwarded neither to the draft nor the drawer.
    let profile = state
        .keybindings()
        .draft()
        .expect("draft loaded")
        .settings()
        .profile;
    let key = free_key(state.keybindings().draft().expect("draft loaded"));
    for message in [
        Message::Search("nope".to_owned()),
        Message::Category(Some(tiler_core::shortcuts::ActionCategory::Focus)),
        Message::Profile(ShortcutProfile::Sway),
        Message::OpenManual(ActionId::FocusLeft, None),
        Message::ToggleModifier(LogicalModifier::Primary),
        Message::KeySearch("a".to_owned()),
        Message::SelectKey(key),
        Message::AcceptChord,
        Message::Swap,
        Message::Remove(ActionId::FocusLeft, 0),
        Message::Inherit(ActionId::FocusLeft),
    ] {
        assert!(
            state.apply(kb_message(message)).is_empty(),
            "awaiting-reload in-memory mutation must not forward"
        );
    }
    assert_eq!(state.keybindings().query(), "");
    assert_eq!(state.keybindings().category(), None);
    assert!(state.keybindings().manual().is_none());
    assert_eq!(
        state
            .keybindings()
            .draft()
            .expect("draft loaded")
            .settings()
            .profile,
        profile,
        "gated profile switch leaves the staged draft untouched"
    );

    // Restore parity (only one preview can show at a time, so this
    // needs a fresh state with the restore preview showing instead).
    let mut state = parent_ready_kb();
    parent_show_restore_preview(&mut state);
    parent_enter_awaiting_reload(&mut state);
    assert!(!state.shortcut_confirmation_available());
    let confirmation = state.keybindings().confirmation_generation();
    assert!(
        state
            .apply(kb_message(Message::ConfirmRestore(confirmation)))
            .is_empty(),
        "awaiting-reload restore confirm is refused"
    );
    assert!(
        state.keybindings().restore_plan().is_some(),
        "refused confirm keeps the preview"
    );
    assert!(!state.keybindings().busy());
}

#[test]
fn close_pending_refuses_confirm_preview_and_reload() {
    let mut state = parent_ready_kb();
    parent_stage_chord(&mut state);
    parent_show_apply_preview(&mut state);

    let effects = state.apply(ParentMessage::CloseRequested);
    assert!(has_parent_effect(&effects, |effect| matches!(
        effect,
        ParentEffect::CloseWindow
    )));
    assert!(!state.can_edit());
    assert!(!state.shortcut_confirmation_available());

    let confirmation = state.keybindings().confirmation_generation();
    assert!(
        state
            .apply(kb_message(Message::ConfirmApply(confirmation)))
            .is_empty(),
        "close-pending confirm is refused"
    );
    for message in [
        Message::PreviewApply,
        Message::PreviewRestore,
        Message::Reload,
    ] {
        assert!(
            state.apply(kb_message(message)).is_empty(),
            "close-pending user work must not start"
        );
    }
    assert!(
        state.keybindings().apply_plan().is_some(),
        "refused work leaves the preview untouched"
    );
    assert!(!state.keybindings().busy());

    // Restore direction from the same already-idle close.
    let mut state = parent_ready_kb();
    parent_show_restore_preview(&mut state);
    let effects = state.apply(ParentMessage::CloseRequested);
    assert!(has_parent_effect(&effects, |effect| matches!(
        effect,
        ParentEffect::CloseWindow
    )));
    assert!(!state.shortcut_confirmation_available());
    let confirmation = state.keybindings().confirmation_generation();
    assert!(
        state
            .apply(kb_message(Message::ConfirmRestore(confirmation)))
            .is_empty(),
        "close-pending restore confirm is refused"
    );
    assert!(
        state.keybindings().restore_plan().is_some(),
        "refused restore confirm leaves the preview untouched"
    );
    assert!(!state.keybindings().busy());
}

#[test]
fn initial_load_failure_refuses_preview_and_reload() {
    let mut state = ParentState::default();
    state.apply(ParentMessage::Navigate(SettingsPageId::Keybindings));
    state.apply(ParentMessage::LoadFinished {
        purpose: LoadPurpose::Initial,
        outcome: ParentLoadOutcome::Failed("boom".to_owned()),
    });
    assert!(!state.has_loaded_settings());
    assert!(!state.can_edit());
    assert!(
        !state.shortcut_confirmation_available(),
        "no snapshot loaded: confirmation must not read as available"
    );
    for message in [
        Message::PreviewApply,
        Message::PreviewRestore,
        Message::Reload,
    ] {
        assert!(
            state.apply(kb_message(message)).is_empty(),
            "no snapshot loaded: user shortcut work must not start"
        );
    }
    assert!(!state.keybindings().busy());
    assert!(state.keybindings().draft().is_none());
}

#[test]
fn restore_confirm_declined_while_busy_and_off_page_keeps_preview() {
    let mut state = parent_ready_kb();
    parent_show_restore_preview(&mut state);

    // Ordinary save in flight.
    let effects = state.apply(ParentMessage::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, saved_draft) = effects
        .iter()
        .find_map(|effect| match effect {
            ParentEffect::Save { save_id, draft, .. } => Some((*save_id, draft.clone())),
            _ => None,
        })
        .expect("one ordinary save effect");
    assert!(!state.shortcut_confirmation_available());

    let confirmation = state.keybindings().confirmation_generation();
    assert!(
        state
            .apply(kb_message(Message::ConfirmRestore(confirmation)))
            .is_empty(),
        "busy restore confirm is declined at the parent"
    );
    assert!(
        state.keybindings().restore_plan().is_some(),
        "declined confirm keeps the preview"
    );
    assert!(!state.keybindings().busy());

    // Settle the ordinary lane; the preview survives.
    state.apply(ParentMessage::SaveFinished {
        save_id,
        outcome: crate::state::SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    state.apply(ParentMessage::LoadFinished {
        purpose: LoadPurpose::ReconcileAfterSave {
            saved_draft,
            saved_token: RevisionToken::json_v2(2),
            origin_page: SettingsPageId::Keybindings,
        },
        outcome: ordinary_ready(2, &[("gaps.inner", PortableValue::Int(12))]),
    });

    // Off-page confirms are declined too.
    state.apply(ParentMessage::Navigate(SettingsPageId::Tiling));
    assert!(
        state
            .apply(kb_message(Message::ConfirmRestore(confirmation)))
            .is_empty(),
        "an off-page restore confirmation cannot start a write"
    );
    assert!(state.keybindings().restore_plan().is_some());

    // Back on Keybindings with both lanes idle, the same confirm runs.
    state.apply(ParentMessage::Navigate(SettingsPageId::Keybindings));
    assert!(state.shortcut_confirmation_available());
    let effects = state.apply(kb_message(Message::ConfirmRestore(confirmation)));
    assert!(has_parent_effect(&effects, |effect| matches!(
        effect,
        ParentEffect::Keybindings(Effect::ExecuteRestore { .. })
    )));
}

#[test]
fn restore_stale_or_failed_execute_cancels_close_and_routes() {
    for (outcome, expected) in [
        (ExecuteOutcome::Failed("boom".to_owned()), "boom"),
        (ExecuteOutcome::Stale, "preview the restore again"),
    ] {
        let mut state = parent_ready_kb();
        let generation = parent_restore_execute_generation(&mut state);

        // Navigate away mid-execute, then request close: it waits.
        state.apply(ParentMessage::Navigate(SettingsPageId::Tiling));
        assert!(state.apply(ParentMessage::CloseRequested).is_empty());

        // The stale/failed restore cancels the close and routes back
        // to Keybindings so the explanation stays visible.
        let effects = state.apply(kb_message(Message::ExecuteRestoreFinished {
            generation,
            outcome,
        }));
        assert!(!has_parent_effect(&effects, |effect| matches!(
            effect,
            ParentEffect::CloseWindow
        )));
        assert_eq!(state.page(), SettingsPageId::Keybindings);
        assert!(
            state
                .keybindings()
                .status()
                .is_some_and(|text| text.contains(expected)),
            "status should explain the refused restore"
        );

        // A fresh close from the settled state closes normally.
        let effects = state.apply(ParentMessage::CloseRequested);
        assert!(has_parent_effect(&effects, |effect| matches!(
            effect,
            ParentEffect::CloseWindow
        )));
    }
}

#[test]
fn queued_canceled_preview_never_dispatches() {
    let mut state = parent_ready_kb();
    parent_stage_chord(&mut state);

    // Ordinary save in flight, so the preview queues in the lane.
    let effects = state.apply(ParentMessage::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, saved_draft) = effects
        .iter()
        .find_map(|effect| match effect {
            ParentEffect::Save { save_id, draft, .. } => Some((*save_id, draft.clone())),
            _ => None,
        })
        .expect("one ordinary save effect");
    let effects = state.apply(kb_message(Message::PreviewApply));
    assert!(
        !has_parent_effect(&effects, |effect| matches!(
            effect,
            ParentEffect::Keybindings(_)
        )),
        "preview queues behind the save"
    );
    assert!(state.keybindings().busy(), "the queued preview is tracked");

    // Canceling the queued preview settles it without dispatching
    // the read-only planning effect at the next settle point.
    assert!(state.apply(kb_message(Message::CancelPreview)).is_empty());
    assert!(
        !state.keybindings().busy(),
        "queued canceled preview settles immediately"
    );

    state.apply(ParentMessage::SaveFinished {
        save_id,
        outcome: crate::state::SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    let effects = state.apply(ParentMessage::LoadFinished {
        purpose: LoadPurpose::ReconcileAfterSave {
            saved_draft,
            saved_token: RevisionToken::json_v2(2),
            origin_page: SettingsPageId::Keybindings,
        },
        outcome: ordinary_ready(2, &[("gaps.inner", PortableValue::Int(12))]),
    });
    assert!(
        !has_parent_effect(&effects, |effect| matches!(
            effect,
            ParentEffect::Keybindings(_)
        )),
        "the canceled preview never dispatches"
    );
    assert!(!state.keybindings().busy());
    assert!(state.keybindings().apply_plan().is_none());
}

#[test]
fn close_pending_skips_post_restore_refresh_preview() {
    let mut state = parent_ready_kb();
    parent_stage_chord(&mut state);

    // A blocked apply preview is showing, so the restore preview
    // below arms the automatic post-Restore apply refresh.
    let effects = state.apply(kb_message(Message::PreviewApply));
    let generation = effects
        .iter()
        .find_map(|effect| match effect {
            ParentEffect::Keybindings(Effect::PlanApply { generation, .. }) => Some(*generation),
            _ => None,
        })
        .expect("one keybindings plan effect");
    state.apply(kb_message(Message::PlanApplyFinished {
        generation,
        outcome: PlanApplyOutcome::Ready(apply_plan(vec![blocker()])),
    }));
    assert!(
        state
            .keybindings()
            .apply_plan()
            .is_some_and(|plan| !plan.blockers.is_empty())
    );

    parent_show_restore_preview(&mut state);
    let confirmation = state.keybindings().confirmation_generation();
    let effects = state.apply(kb_message(Message::ConfirmRestore(confirmation)));
    let generation = effects
        .iter()
        .find_map(|effect| match effect {
            ParentEffect::Keybindings(Effect::ExecuteRestore { generation, .. }) => {
                Some(*generation)
            }
            _ => None,
        })
        .expect("one keybindings restore execute effect");

    // Close requested while the restore execute is running: it waits.
    assert!(state.apply(ParentMessage::CloseRequested).is_empty());

    // The applied restore lands while close is pending: the automatic
    // refresh preview is settled undispatched and the close completes.
    let effects = state.apply(kb_message(Message::ExecuteRestoreFinished {
        generation,
        outcome: applied_outcome(settings()),
    }));
    assert!(
        !has_parent_effect(&effects, |effect| matches!(
            effect,
            ParentEffect::Keybindings(Effect::PlanApply { .. })
        )),
        "no read-only refresh preview runs against a closing window"
    );
    assert!(!state.keybindings().busy());
    assert!(has_parent_effect(&effects, |effect| matches!(
        effect,
        ParentEffect::CloseWindow
    )));
}

#[test]
fn close_flushes_ordinary_edits_after_dropping_queued_preview() {
    for restore in [false, true] {
        let mut state = parent_ready_kb();
        parent_stage_chord(&mut state);

        // Ordinary Save 1 in flight.
        let effects = state.apply(ParentMessage::Edit("gaps.inner", PortableValue::Int(12)));
        let (save_id, saved_draft) = effects
            .iter()
            .find_map(|effect| match effect {
                ParentEffect::Save { save_id, draft, .. } => Some((*save_id, draft.clone())),
                _ => None,
            })
            .expect("one ordinary save effect");

        // The read-only preview queues behind Save 1.
        let preview = if restore {
            Message::PreviewRestore
        } else {
            Message::PreviewApply
        };
        let effects = state.apply(kb_message(preview));
        assert!(
            !has_parent_effect(&effects, |effect| matches!(
                effect,
                ParentEffect::Keybindings(_)
            )),
            "preview queues behind the save"
        );
        assert!(state.keybindings().busy(), "the queued preview is tracked");

        // Ordinary Edit 2 queues over Save 1's draft.
        assert!(
            state
                .apply(ParentMessage::Edit("gaps.inner", PortableValue::Int(13)))
                .is_empty(),
            "no second save can start while Save 1 is in flight"
        );

        // Close waits for Save 1, but the queued preview is retired
        // at close so it cannot strand Edit 2 or the close.
        assert!(
            state.apply(ParentMessage::CloseRequested).is_empty(),
            "close waits for the save in flight"
        );
        assert!(
            !state.keybindings().busy(),
            "queued preview retired at close"
        );
        assert!(!state.can_edit());

        // Save 1 readback: Edit 2 must flush as Save 2, and the
        // retired preview must never dispatch.
        state.apply(ParentMessage::SaveFinished {
            save_id,
            outcome: crate::state::SaveOutcome::Saved {
                token: RevisionToken::json_v2(2),
            },
        });
        let effects = state.apply(ParentMessage::LoadFinished {
            purpose: LoadPurpose::ReconcileAfterSave {
                saved_draft,
                saved_token: RevisionToken::json_v2(2),
                origin_page: SettingsPageId::Keybindings,
            },
            outcome: ordinary_ready(2, &[("gaps.inner", PortableValue::Int(12))]),
        });
        assert!(
            !has_parent_effect(&effects, |effect| matches!(
                effect,
                ParentEffect::Keybindings(Effect::PlanApply { .. } | Effect::PlanRestore { .. })
            )),
            "the retired preview never dispatches"
        );
        let (save_id, saved_draft) = effects
            .iter()
            .find_map(|effect| match effect {
                ParentEffect::Save { save_id, draft, .. } => Some((*save_id, draft.clone())),
                _ => None,
            })
            .expect("queued ordinary edit flushes as a second save");
        assert_eq!(
            saved_draft.get("gaps.inner"),
            Some(PortableValue::Int(13)),
            "Save 2 carries Edit 2, not Save 1's draft"
        );

        // Save 2 readback is clean: the pending close completes.
        state.apply(ParentMessage::SaveFinished {
            save_id,
            outcome: crate::state::SaveOutcome::Saved {
                token: RevisionToken::json_v2(3),
            },
        });
        let effects = state.apply(ParentMessage::LoadFinished {
            purpose: LoadPurpose::ReconcileAfterSave {
                saved_draft,
                saved_token: RevisionToken::json_v2(3),
                origin_page: SettingsPageId::Keybindings,
            },
            outcome: ordinary_ready(3, &[("gaps.inner", PortableValue::Int(13))]),
        });
        assert!(
            has_parent_effect(&effects, |effect| matches!(
                effect,
                ParentEffect::CloseWindow
            )),
            "close completes after the flushed save reconciles"
        );
        assert!(!state.keybindings().busy());
    }
}

#[test]
fn close_pending_on_save_refuses_both_confirms() {
    for restore in [false, true] {
        let mut state = parent_ready_kb();
        if restore {
            parent_show_restore_preview(&mut state);
        } else {
            parent_stage_chord(&mut state);
            parent_show_apply_preview(&mut state);
        }

        // Ordinary save in flight, then close requested: the close
        // waits on the save rather than completing from idle.
        let effects = state.apply(ParentMessage::Edit("gaps.inner", PortableValue::Int(12)));
        assert!(
            has_parent_effect(&effects, |effect| matches!(
                effect,
                ParentEffect::Save { .. }
            )),
            "one ordinary save in flight"
        );
        assert!(
            state.apply(ParentMessage::CloseRequested).is_empty(),
            "close waits for the save in flight"
        );
        assert!(!state.can_edit());
        assert!(!state.shortcut_confirmation_available());

        let confirmation = state.keybindings().confirmation_generation();
        let confirm = if restore {
            Message::ConfirmRestore(confirmation)
        } else {
            Message::ConfirmApply(confirmation)
        };
        assert!(
            state.apply(kb_message(confirm)).is_empty(),
            "close-pending-on-save confirm is refused in both directions"
        );
        if restore {
            assert!(
                state.keybindings().restore_plan().is_some(),
                "refused restore confirm leaves the preview untouched"
            );
        } else {
            assert!(
                state.keybindings().apply_plan().is_some(),
                "refused apply confirm leaves the preview untouched"
            );
        }
        assert!(!state.keybindings().busy());
    }
}

#[test]
fn finished_preview_settles_while_awaiting_reload() {
    let mut state = parent_ready_kb();
    parent_stage_chord(&mut state);

    // Ordinary save in flight, with the apply preview queued behind it.
    let effects = state.apply(ParentMessage::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, saved_draft) = effects
        .iter()
        .find_map(|effect| match effect {
            ParentEffect::Save { save_id, draft, .. } => Some((*save_id, draft.clone())),
            _ => None,
        })
        .expect("one ordinary save effect");
    let effects = state.apply(kb_message(Message::PreviewApply));
    assert!(
        !has_parent_effect(&effects, |effect| matches!(
            effect,
            ParentEffect::Keybindings(_)
        )),
        "preview queues behind the save"
    );
    assert!(state.keybindings().busy());

    // The reconcile readback fails: awaiting-reload locks new work,
    // and the queued preview dispatches as the ordinary lane settles.
    state.apply(ParentMessage::SaveFinished {
        save_id,
        outcome: crate::state::SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    let effects = state.apply(ParentMessage::LoadFinished {
        purpose: LoadPurpose::ReconcileAfterSave {
            saved_draft,
            saved_token: RevisionToken::json_v2(2),
            origin_page: SettingsPageId::Keybindings,
        },
        outcome: ParentLoadOutcome::Failed("boom".to_owned()),
    });
    assert!(!state.can_edit(), "awaiting reload blocks editing");
    assert!(!state.shortcut_confirmation_available());
    let generation = effects
        .iter()
        .find_map(|effect| match effect {
            ParentEffect::Keybindings(Effect::PlanApply { generation, .. }) => Some(*generation),
            _ => None,
        })
        .expect("queued preview dispatches once the failed reconcile settles");
    assert!(
        state.keybindings().busy(),
        "dispatched preview is in flight"
    );

    // The completion itself is never gated: it settles the preview
    // even while awaiting reload, without starting any new work.
    let effects = state.apply(kb_message(Message::PlanApplyFinished {
        generation,
        outcome: PlanApplyOutcome::Ready(apply_plan(Vec::new())),
    }));
    assert!(
        effects.is_empty(),
        "settling starts no save or close while awaiting reload"
    );
    assert!(
        !state.keybindings().busy(),
        "the finished preview settles while awaiting reload"
    );
    assert!(
        state.keybindings().apply_plan().is_some(),
        "the completed preview is adopted"
    );
    assert!(!state.shortcut_confirmation_available());
}
