use super::*;
use tiler_settings::host_backend::PlatformSettingsSection;
use tiler_settings::schema_v2::PortableSettingsV2;
use tiler_settings::storage::{LoadedSettings, SettingsSource};

fn loaded(rev: u64, edits: &[(&str, PortableValue)]) -> LoadedSettings {
    let mut settings = PortableSettingsV2::default();
    for &(field, ref value) in edits {
        settings.set(field, value.clone()).expect("valid edit");
    }
    LoadedSettings {
        settings,
        token: RevisionToken::json_v2(rev),
        source: SettingsSource::Existing,
        refusals: Vec::new(),
        backup_path: None,
    }
}

fn ready(rev: u64, edits: &[(&str, PortableValue)]) -> LoadOutcome {
    LoadOutcome::Ready {
        loaded: Box::new(loaded(rev, edits)),
        excluded_fields: &[],
        workspace_sections: Some(Vec::new()),
        system_facts: None,
    }
}

fn ready_gnome(
    rev: u64,
    edits: &[(&str, PortableValue)],
    sections: Vec<PlatformSettingsSection>,
) -> LoadOutcome {
    LoadOutcome::Ready {
        loaded: Box::new(loaded(rev, edits)),
        excluded_fields: GNOME_EXCLUDED_FIELDS,
        workspace_sections: Some(sections),
        system_facts: None,
    }
}

/// State after a successful initial load at revision 1 with `edits` saved.
fn ready_state(edits: &[(&str, PortableValue)]) -> State {
    let mut state = State::default();
    let effects = state.apply(Message::LoadFinished {
        purpose: LoadPurpose::Initial,
        outcome: ready(1, edits),
    });
    assert!(effects.is_empty());
    state
}

fn the_save(effects: &[Effect]) -> (u64, RevisionToken, OrdinarySettingsDraft) {
    effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Save {
                save_id,
                expected,
                draft,
            } => Some((*save_id, expected.clone(), draft.clone())),
            _ => None,
        })
        .expect("one save effect")
}

fn debounce_gen(effects: &[Effect]) -> u64 {
    effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Debounce { generation } => Some(*generation),
            _ => None,
        })
        .expect("debounce effect")
}

fn saved_expiry_gen(effects: &[Effect]) -> u64 {
    effects
        .iter()
        .find_map(|effect| match effect {
            Effect::SavedExpiry { generation } => Some(*generation),
            _ => None,
        })
        .expect("saved expiry effect")
}

fn reconcile(
    state: &mut State,
    saved_draft: OrdinarySettingsDraft,
    rev: u64,
    edits: &[(&str, PortableValue)],
) -> Vec<Effect> {
    state.apply(Message::LoadFinished {
        purpose: LoadPurpose::ReconcileAfterSave {
            saved_draft,
            saved_token: RevisionToken::json_v2(rev),
            origin_page: state.page,
        },
        outcome: LoadOutcome::Ready {
            loaded: Box::new(loaded(rev, edits)),
            excluded_fields: &[],
            // Production readbacks carry no sections; existing list kept.
            workspace_sections: None,
            system_facts: None,
        },
    })
}

/// Reconcile receipt with independently chosen save/reread revisions, for
/// fail-closed mismatch cases.
fn reconcile_receipt(
    state: &mut State,
    saved_draft: OrdinarySettingsDraft,
    saved_rev: u64,
    reread_rev: u64,
    edits: &[(&str, PortableValue)],
) -> Vec<Effect> {
    state.apply(Message::LoadFinished {
        purpose: LoadPurpose::ReconcileAfterSave {
            saved_draft,
            saved_token: RevisionToken::json_v2(saved_rev),
            origin_page: state.page,
        },
        outcome: LoadOutcome::Ready {
            loaded: Box::new(loaded(reread_rev, edits)),
            excluded_fields: &[],
            workspace_sections: None,
            system_facts: None,
        },
    })
}

/// `gaps.inner=12` saving (rev 1 -> 2) with queued edits made during the
/// flight, a close requested, and the save reported successful. Returns
/// the state awaiting its reconcile readback, plus the saved draft.
fn saved_with_queued_and_close() -> (State, OrdinarySettingsDraft) {
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, _, saved_draft) = the_save(&effects);
    assert!(
        state
            .apply(Message::Edit("gaps.inner", PortableValue::Int(14)))
            .is_empty()
    );
    assert!(
        state
            .apply(Message::Edit("border.width", PortableValue::Float(5.0)))
            .is_empty()
    );
    assert!(state.apply(Message::CloseRequested).is_empty());
    state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    (state, saved_draft)
}

#[test]
fn initial_load_populates_values_and_clears_loading() {
    let mut state = State::default();
    assert_eq!(state.value("border.width"), None, "no values before load");
    let effects = state.apply(Message::LoadFinished {
        purpose: LoadPurpose::Initial,
        outcome: ready(1, &[("border.width", PortableValue::Float(4.0))]),
    });
    assert!(effects.is_empty());
    assert!(!state.is_loading());
    assert_eq!(state.value("border.width"), Some(PortableValue::Float(4.0)));
    assert_eq!(state.value("bogus.field"), None);
    assert_eq!(state.error(), None);
}

#[test]
fn initial_failure_is_global_and_holds_no_values() {
    let mut state = State::default();
    state.apply(Message::LoadFinished {
        purpose: LoadPurpose::Initial,
        outcome: LoadOutcome::Failed("no GNOME schema".to_owned()),
    });
    assert_eq!(state.value("gaps.inner"), None);
    assert!(state.error().is_some_and(|e| e.contains("no GNOME schema")));
    state.apply(Message::Navigate(SettingsPageId::System));
    assert!(state.error().is_some(), "load errors show on every page");
}

#[test]
fn edit_saves_immediately_with_observed_token() {
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (id, expected, draft) = the_save(&effects);
    let _ = id;
    assert_eq!(expected, RevisionToken::json_v2(1));
    assert_eq!(draft.get_int("gaps.inner"), Some(12));
    assert_eq!(state.value("gaps.inner"), Some(PortableValue::Int(12)));
}

#[test]
fn slide_debounce_is_trailing_and_only_latest_generation_saves() {
    let mut state = ready_state(&[]);
    let e1 = state.apply(Message::Slide("gaps.inner", PortableValue::Int(10)));
    let g1 = debounce_gen(&e1);
    assert!(the_save_opt(&e1).is_none());
    let e2 = state.apply(Message::Slide("gaps.inner", PortableValue::Int(11)));
    let g2 = debounce_gen(&e2);
    let e3 = state.apply(Message::Slide("gaps.inner", PortableValue::Int(12)));
    let g3 = debounce_gen(&e3);
    assert_eq!(state.value("gaps.inner"), Some(PortableValue::Int(12)));

    assert!(state.apply(Message::DebounceElapsed(g1)).is_empty());
    assert!(state.apply(Message::DebounceElapsed(g2)).is_empty());
    let effects = state.apply(Message::DebounceElapsed(g3));
    let (_, expected, draft) = the_save(&effects);
    assert_eq!(expected, RevisionToken::json_v2(1));
    assert_eq!(draft.get_int("gaps.inner"), Some(12));
}

fn the_save_opt(effects: &[Effect]) -> Option<(u64, RevisionToken, OrdinarySettingsDraft)> {
    effects.iter().find_map(|effect| match effect {
        Effect::Save {
            save_id,
            expected,
            draft,
        } => Some((*save_id, expected.clone(), draft.clone())),
        _ => None,
    })
}

#[test]
fn release_saves_immediately_and_cancels_pending_debounce() {
    let mut state = ready_state(&[]);
    let slid = state.apply(Message::Slide("gaps.inner", PortableValue::Int(14)));
    let generation = debounce_gen(&slid);
    let effects = state.apply(Message::Release("gaps.inner"));
    let (_, _, draft) = the_save(&effects);
    assert_eq!(draft.get_int("gaps.inner"), Some(14));
    assert!(
        state.apply(Message::DebounceElapsed(generation)).is_empty(),
        "the cancelled debounce must not save twice"
    );
}

#[test]
fn conflict_discards_edits_reloads_and_never_retries() {
    let mut state = ready_state(&[("gaps.inner", PortableValue::Int(8))]);
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, _, _) = the_save(&effects);

    let effects = state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Conflict {
            message: "changed elsewhere".to_owned(),
        },
    });
    assert_eq!(effects, vec![Effect::Load(LoadPurpose::AfterSaveFailure)]);
    assert_eq!(
        state.value("gaps.inner"),
        Some(PortableValue::Int(8)),
        "edits discarded before the reread lands"
    );
    assert!(state.error().is_some_and(|e| e.contains("not saved")));

    // A stale duplicate completion changes nothing.
    assert!(
        state
            .apply(Message::SaveFinished {
                save_id,
                outcome: SaveOutcome::Saved {
                    token: RevisionToken::json_v2(2),
                },
            })
            .is_empty()
    );

    let effects = state.apply(Message::LoadFinished {
        purpose: LoadPurpose::AfterSaveFailure,
        outcome: ready(2, &[("gaps.inner", PortableValue::Int(9))]),
    });
    assert!(effects.is_empty(), "reload must not retry the write");
    assert_eq!(state.value("gaps.inner"), Some(PortableValue::Int(9)));
    assert!(state.error().is_some(), "guidance survives the reread");

    // The next user edit saves under the freshly reread token.
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(20)));
    let (_, expected, _) = the_save(&effects);
    assert_eq!(expected, RevisionToken::json_v2(2));
}

#[test]
fn failure_discards_edits_and_reloads_without_retry() {
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, _, _) = the_save(&effects);
    let effects = state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Failed {
            message: "io broke".to_owned(),
        },
    });
    assert_eq!(effects, vec![Effect::Load(LoadPurpose::AfterSaveFailure)]);
    assert_eq!(state.value("gaps.inner"), Some(PortableValue::Int(8)));
    assert!(
        state
            .error()
            .is_some_and(|e| e.contains("could not be saved"))
    );
}

#[test]
fn successful_save_reconciles_shows_saved_and_expires_by_generation() {
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, _, saved_draft) = the_save(&effects);

    let effects = state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    assert!(matches!(
        effects.as_slice(),
        [Effect::Load(LoadPurpose::ReconcileAfterSave { .. })]
    ));
    assert!(!state.saved_visible(), "not confirmed until reconciled");

    let effects = reconcile(
        &mut state,
        saved_draft,
        2,
        &[("gaps.inner", PortableValue::Int(12))],
    );
    let generation = saved_expiry_gen(&effects);
    assert!(state.saved_visible());

    // Wrong-page feedback: hidden on other pages, back on the origin page.
    state.apply(Message::Navigate(SettingsPageId::Appearance));
    assert!(!state.saved_visible());
    state.apply(Message::Navigate(SettingsPageId::Tiling));
    assert!(state.saved_visible());

    state.apply(Message::SavedElapsed(generation.wrapping_add(1)));
    assert!(state.saved_visible(), "stale expiry generation ignored");
    state.apply(Message::SavedElapsed(generation));
    assert!(!state.saved_visible(), "two-second expiry hides Saved");

    // Next save uses the reconciled token, never the pre-save one.
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(13)));
    let (_, expected, _) = the_save(&effects);
    assert_eq!(expected, RevisionToken::json_v2(2));
}

#[test]
fn rapid_edits_during_flight_produce_one_followup_save() {
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, _, saved_draft) = the_save(&effects);

    assert!(
        state
            .apply(Message::Edit("gaps.inner", PortableValue::Int(14)))
            .is_empty()
    );
    assert!(
        state
            .apply(Message::Edit("gaps.outer", PortableValue::Int(6)))
            .is_empty()
    );

    state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    let effects = reconcile(
        &mut state,
        saved_draft,
        2,
        &[("gaps.inner", PortableValue::Int(12))],
    );
    let (follow_id, expected, draft) = the_save(&effects);
    assert_eq!(expected, RevisionToken::json_v2(2));
    assert_eq!(draft.get_int("gaps.inner"), Some(14));
    assert_eq!(draft.get_int("gaps.outer"), Some(6));
    assert!(!state.saved_visible(), "Saved waits for the follow-up save");

    let saved_draft = draft.clone();
    state.apply(Message::SaveFinished {
        save_id: follow_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(3),
        },
    });
    let effects = reconcile(
        &mut state,
        saved_draft,
        3,
        &[
            ("gaps.inner", PortableValue::Int(14)),
            ("gaps.outer", PortableValue::Int(6)),
        ],
    );
    assert!(saved_expiry_gen(&effects) > 0 || state.saved_visible());
    assert!(state.saved_visible());
}

#[test]
fn slide_during_save_flight_defers_followup_until_debounce_after_readback() {
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, _, saved_draft) = the_save(&effects);

    // The drag resumes while the first save is in flight.
    let slid = state.apply(Message::Slide("gaps.inner", PortableValue::Int(14)));
    let generation = debounce_gen(&slid);
    assert!(
        the_save_opt(&slid).is_none(),
        "slide only arms the debounce"
    );

    state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    // The matching readback lands before the debounce timer fires: it
    // must neither save mid-drag nor claim "Saved" over the dirty draft.
    let effects = reconcile(
        &mut state,
        saved_draft,
        2,
        &[("gaps.inner", PortableValue::Int(12))],
    );
    assert!(effects.is_empty(), "readback must not bypass the debounce");
    assert!(!state.saved_visible());
    assert_eq!(state.value("gaps.inner"), Some(PortableValue::Int(14)));

    // The timer then starts exactly one follow-up save.
    let effects = state.apply(Message::DebounceElapsed(generation));
    let (follow_id, expected, draft) = the_save(&effects);
    assert_eq!(expected, RevisionToken::json_v2(2));
    assert_eq!(draft.get_int("gaps.inner"), Some(14));

    let saved_draft = draft.clone();
    state.apply(Message::SaveFinished {
        save_id: follow_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(3),
        },
    });
    reconcile(
        &mut state,
        saved_draft,
        3,
        &[("gaps.inner", PortableValue::Int(14))],
    );
    assert!(state.saved_visible(), "Saved once the follow-up reconciles");
}

#[test]
fn external_change_after_successful_write_fails_closed() {
    let (mut state, saved_draft) = saved_with_queued_and_close();
    // External writer changed gaps.inner to 15 during/after the write:
    // reread token (3) and ordinary draft both differ from the receipt.
    let effects = reconcile_receipt(
        &mut state,
        saved_draft,
        2,
        3,
        &[("gaps.inner", PortableValue::Int(15))],
    );
    assert!(
        effects.is_empty(),
        "no Saved, no close, no replay save across the external change"
    );
    assert!(!state.saved_visible());
    assert_eq!(
        state.value("gaps.inner"),
        Some(PortableValue::Int(15)),
        "actual values adopted"
    );
    assert_eq!(
        state.value("border.width"),
        Some(PortableValue::Float(3.0)),
        "queued edits discarded, not replayed under the fresh token"
    );
    assert!(
        state
            .error()
            .is_some_and(|e| e.contains("changed elsewhere"))
    );
    // The pending close was cancelled; a fresh close on the adopted
    // clean state closes without any write.
    assert_eq!(
        state.apply(Message::CloseRequested),
        vec![Effect::CloseWindow]
    );
}

#[test]
fn ordinary_mismatch_with_same_token_fails_closed() {
    let (mut state, saved_draft) = saved_with_queued_and_close();
    let effects = reconcile_receipt(
        &mut state,
        saved_draft,
        2,
        2,
        &[("gaps.inner", PortableValue::Int(15))],
    );
    assert!(effects.is_empty());
    assert!(!state.saved_visible());
    assert_eq!(state.value("gaps.inner"), Some(PortableValue::Int(15)));
    assert_eq!(state.value("border.width"), Some(PortableValue::Float(3.0)));
}

#[test]
fn token_mismatch_with_same_ordinary_fails_closed() {
    let (mut state, saved_draft) = saved_with_queued_and_close();
    // Ordinary values match the saved draft but the reread token moved.
    let effects = reconcile_receipt(
        &mut state,
        saved_draft,
        2,
        3,
        &[("gaps.inner", PortableValue::Int(12))],
    );
    assert!(effects.is_empty(), "token mismatch alone fails closed");
    assert!(!state.saved_visible());
    assert_eq!(
        state.value("gaps.inner"),
        Some(PortableValue::Int(12)),
        "queued edit discarded even though ordinary values match"
    );
}

#[test]
fn save_error_is_not_shown_on_the_wrong_page() {
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, _, _) = the_save(&effects);
    state.apply(Message::Navigate(SettingsPageId::Appearance));
    state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Conflict {
            message: "changed elsewhere".to_owned(),
        },
    });
    assert_eq!(state.error(), None, "no wrong-page feedback");
    state.apply(Message::LoadFinished {
        purpose: LoadPurpose::AfterSaveFailure,
        outcome: ready(2, &[]),
    });
    assert_eq!(state.error(), None);
    state.apply(Message::Navigate(SettingsPageId::Tiling));
    assert!(state.error().is_some(), "guidance waits on the origin page");
}

#[test]
fn awaiting_reload_load_failures_are_global_on_other_pages() {
    // AfterSaveFailure reread fails after navigating away: the
    // global-blocking error must explain the lock on the new page too.
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, _, _) = the_save(&effects);
    state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Conflict {
            message: "changed elsewhere".to_owned(),
        },
    });
    state.apply(Message::Navigate(SettingsPageId::Appearance));
    assert_eq!(
        state.error(),
        None,
        "the save guidance itself stays bound to the origin page"
    );
    state.apply(Message::LoadFinished {
        purpose: LoadPurpose::AfterSaveFailure,
        outcome: LoadOutcome::Failed("boom".to_owned()),
    });
    assert!(!state.can_edit());
    assert!(
        state
            .error()
            .is_some_and(|e| e.contains("could not be reloaded")),
        "reload-recovery failure is global"
    );
    state.apply(Message::Navigate(SettingsPageId::System));
    assert!(state.error().is_some(), "global on every page");

    // ReconcileAfterSave readback fails after navigating away.
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, _, saved_draft) = the_save(&effects);
    state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    state.apply(Message::Navigate(SettingsPageId::Appearance));
    state.apply(Message::LoadFinished {
        purpose: LoadPurpose::ReconcileAfterSave {
            saved_draft,
            saved_token: RevisionToken::json_v2(2),
            origin_page: SettingsPageId::Tiling,
        },
        outcome: LoadOutcome::Failed("boom".to_owned()),
    });
    assert!(!state.can_edit());
    assert!(
        state
            .error()
            .is_some_and(|e| e.contains("could not be reread")),
        "reconcile-failure error is global, not bound to the origin page"
    );
    state.apply(Message::Navigate(SettingsPageId::System));
    assert!(state.error().is_some(), "global on every page");
}

#[test]
fn save_origin_page_is_the_page_the_edit_was_made_on() {
    // Navigating away mid-debounce must not move the eventual "Saved"
    // to the new page.
    let mut state = ready_state(&[]);
    let slid = state.apply(Message::Slide("gaps.inner", PortableValue::Int(10)));
    let generation = debounce_gen(&slid);
    state.apply(Message::Navigate(SettingsPageId::Appearance));
    let effects = state.apply(Message::DebounceElapsed(generation));
    let (save_id, _, _) = the_save(&effects);

    let effects = state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    let purpose = match effects.as_slice() {
        [Effect::Load(purpose)] => purpose.clone(),
        other => panic!("expected reconcile load, got {other:?}"),
    };
    assert!(
        matches!(
            purpose,
            LoadPurpose::ReconcileAfterSave {
                origin_page: SettingsPageId::Tiling,
                ..
            }
        ),
        "origin is the edit page, not the page current at save start"
    );
    state.apply(Message::LoadFinished {
        purpose,
        outcome: ready(2, &[("gaps.inner", PortableValue::Int(10))]),
    });
    assert!(!state.saved_visible(), "Saved waits on the edit page");
    state.apply(Message::Navigate(SettingsPageId::Tiling));
    assert!(state.saved_visible());
}

#[test]
fn queued_edit_origin_page_survives_navigation_before_reconcile() {
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, _, saved_draft) = the_save(&effects);

    // A queued edit made on Appearance while the Tiling save flies...
    state.apply(Message::Navigate(SettingsPageId::Appearance));
    let effects = state.apply(Message::Edit(
        "border.color",
        PortableValue::Text("#112233".to_owned()),
    ));
    assert!(effects.is_empty(), "queued behind the in-flight save");
    // ...then the user returns to Tiling before the save completes.
    state.apply(Message::Navigate(SettingsPageId::Tiling));

    state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    let effects = reconcile(
        &mut state,
        saved_draft,
        2,
        &[("gaps.inner", PortableValue::Int(12))],
    );
    let (follow_id, expected, follow_draft) = the_save(&effects);
    assert_eq!(expected, RevisionToken::json_v2(2));
    assert_eq!(
        follow_draft.get_text("border.color"),
        Some("#112233".to_owned())
    );

    let effects = state.apply(Message::SaveFinished {
        save_id: follow_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(3),
        },
    });
    let purpose = match effects.as_slice() {
        [Effect::Load(purpose)] => purpose.clone(),
        other => panic!("expected reconcile load, got {other:?}"),
    };
    assert!(
        matches!(
            purpose,
            LoadPurpose::ReconcileAfterSave {
                origin_page: SettingsPageId::Appearance,
                ..
            }
        ),
        "follow-up save keeps the queued edit's page"
    );
    state.apply(Message::LoadFinished {
        purpose,
        outcome: ready(
            3,
            &[
                ("gaps.inner", PortableValue::Int(12)),
                ("border.color", PortableValue::Text("#112233".to_owned())),
            ],
        ),
    });
    assert!(!state.saved_visible());
    state.apply(Message::Navigate(SettingsPageId::Appearance));
    assert!(state.saved_visible());
}

#[test]
fn failed_manual_reload_clears_saved_indicator() {
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, _, saved_draft) = the_save(&effects);
    state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    reconcile(
        &mut state,
        saved_draft,
        2,
        &[("gaps.inner", PortableValue::Int(12))],
    );
    assert!(state.saved_visible());

    assert_eq!(
        state.apply(Message::Reload),
        vec![Effect::Load(LoadPurpose::Manual)]
    );
    state.apply(Message::LoadFinished {
        purpose: LoadPurpose::Manual,
        outcome: LoadOutcome::Failed("boom".to_owned()),
    });
    assert!(
        !state.saved_visible(),
        "Saved must not show alongside the reload error"
    );
    assert!(state.error().is_some_and(|e| e.contains("boom")));
    assert_eq!(
        state.value("gaps.inner"),
        Some(PortableValue::Int(12)),
        "failed reload keeps the settled draft"
    );
}

#[test]
fn hex_commit_validates_retains_invalid_text_and_saves_valid() {
    let mut state = ready_state(&[]);
    let before = state.value("border.color");
    state.apply(Message::HexDraft("border.color", "not-a-color".to_owned()));
    assert_eq!(state.hex_draft("border.color"), Some("not-a-color"));
    let effects = state.apply(Message::CommitHex("border.color"));
    assert!(the_save_opt(&effects).is_none());
    assert_eq!(state.hex_draft("border.color"), Some("not-a-color"));
    assert!(
        state
            .hex_error("border.color")
            .is_some_and(|e| e.contains("border.color"))
    );
    assert_eq!(state.value("border.color"), before);

    state.apply(Message::Navigate(SettingsPageId::Appearance));
    assert!(state.error().is_some_and(|e| e.contains("border.color")));

    state.apply(Message::HexDraft("border.color", "#112233".to_owned()));
    let effects = state.apply(Message::CommitHex("border.color"));
    let (_, _, draft) = the_save(&effects);
    assert_eq!(draft.get_text("border.color"), Some("#112233".to_owned()));
    assert_eq!(state.hex_draft("border.color"), None);
    assert_eq!(state.hex_error("border.color"), None);

    // Another edit of the same colour clears a fresh hex draft.
    state.apply(Message::HexDraft("border.color", "#445566".to_owned()));
    state.apply(Message::Edit(
        "border.color",
        PortableValue::Text("#778899".to_owned()),
    ));
    assert_eq!(state.hex_draft("border.color"), None);
    assert_eq!(
        state.value("border.color"),
        Some(PortableValue::Text("#778899".to_owned()))
    );
}

#[test]
fn hex_commit_normalizes_missing_hash_and_case() {
    let mut state = ready_state(&[]);
    state.apply(Message::HexDraft("border.color", "AABBCC".to_owned()));
    let effects = state.apply(Message::CommitHex("border.color"));
    let (_, _, draft) = the_save(&effects);
    assert_eq!(draft.get_text("border.color"), Some("#aabbcc".to_owned()));
}

#[test]
fn manual_reload_discards_edits_on_success_and_keeps_them_on_failure() {
    let mut state = ready_state(&[]);
    // A pending debounce drag blocks reload: it must never be stranded
    // across the reread that would silently discard it.
    state.apply(Message::Slide("gaps.inner", PortableValue::Int(21)));
    assert!(
        state.apply(Message::Reload).is_empty(),
        "reload with pending unsaved intent ignored"
    );
    assert_eq!(state.value("gaps.inner"), Some(PortableValue::Int(21)));
    // Settle the drag, then reload is allowed and adopts authoritatively.
    let effects = state.apply(Message::Release("gaps.inner"));
    let (save_id, _, saved_draft) = the_save(&effects);
    state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    reconcile(
        &mut state,
        saved_draft,
        2,
        &[("gaps.inner", PortableValue::Int(21))],
    );
    let effects = state.apply(Message::Reload);
    assert_eq!(effects, vec![Effect::Load(LoadPurpose::Manual)]);
    state.apply(Message::LoadFinished {
        purpose: LoadPurpose::Manual,
        outcome: ready(3, &[("gaps.inner", PortableValue::Int(8))]),
    });
    assert_eq!(state.value("gaps.inner"), Some(PortableValue::Int(8)));

    // Failed reload keeps the settled draft and values.
    state.apply(Message::Slide("gaps.inner", PortableValue::Int(22)));
    let effects = state.apply(Message::Release("gaps.inner"));
    let (save_id, _, saved_draft) = the_save(&effects);
    state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(4),
        },
    });
    reconcile(
        &mut state,
        saved_draft,
        4,
        &[("gaps.inner", PortableValue::Int(22))],
    );
    assert_eq!(
        state.apply(Message::Reload),
        vec![Effect::Load(LoadPurpose::Manual)]
    );
    state.apply(Message::LoadFinished {
        purpose: LoadPurpose::Manual,
        outcome: LoadOutcome::Failed("boom".to_owned()),
    });
    assert_eq!(
        state.value("gaps.inner"),
        Some(PortableValue::Int(22)),
        "failed reload keeps the draft"
    );
    assert!(state.error().is_some_and(|e| e.contains("boom")));
}

#[test]
fn reload_is_ignored_while_a_save_is_in_flight() {
    let mut state = ready_state(&[]);
    state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    assert!(state.apply(Message::Reload).is_empty());
    assert!(!state.is_loading());
}

#[test]
fn validation_refusal_sets_inline_error_without_saving() {
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::Edit(
        "gaps.inner",
        PortableValue::Text("nope".to_owned()),
    ));
    assert!(effects.is_empty());
    assert!(state.error().is_some_and(|e| e.contains("gaps.inner")));
    assert_eq!(state.value("gaps.inner"), Some(PortableValue::Int(8)));

    let effects = state.apply(Message::Edit("bogus.field", PortableValue::Bool(true)));
    assert!(effects.is_empty());
    assert_eq!(state.value("bogus.field"), None);
}

#[test]
fn own_host_write_flight_shows_no_notice_but_still_gates_edits() {
    // A host toggle's own write in flight disables editing (no
    // edit queues behind it) but must not raise the header lock
    // notice: the notice would flash at the top and shift every
    // field down and back. The toggle's own "Saving..." text is
    // the only in-flight feedback.
    let mut state = ready_state(&[]);
    assert_eq!(state.edit_notice(), None);
    state.apply(Message::LoadFinished {
        purpose: LoadPurpose::Initial,
        outcome: LoadOutcome::Ready {
            loaded: Box::new(loaded(1, &[])),
            excluded_fields: &[],
            workspace_sections: Some(Vec::new()),
            system_facts: Some(system::SystemFacts {
                health: Vec::new(),
                destination_suggestion: "/tmp/suggested.zip".to_owned(),
                debug: Ok(Some(false)),
                top_bar_pager: Ok(Some(true)),
                replace_activities_button: Ok(Some(false)),
            }),
        },
    });
    state.apply(Message::Navigate(SettingsPageId::System));
    for field_id in [
        system::TOP_BAR_PAGER_FIELD_ID,
        system::REPLACE_ACTIVITIES_BUTTON_FIELD_ID,
        system::DEBUG_LOGGING_FIELD_ID,
    ] {
        let effects = state.apply(Message::System(Box::new(system::Message::HostToggle(
            field_id, true,
        ))));
        assert!(
            effects.iter().any(|effect| matches!(
                effect,
                Effect::System(system::Effect::WriteHostField(found, true)) if *found == field_id
            )),
            "toggle admitted for {field_id}: {effects:?}"
        );
        assert!(state.system().host_busy(), "{field_id} in flight");
        assert!(!state.can_edit(), "{field_id} flight still gates edits");
        assert_eq!(
            state.edit_notice(),
            None,
            "{field_id} flight raises no lock notice"
        );
        // Ordinary edits are still refused while the flight runs.
        assert!(
            state
                .apply(Message::Edit("gaps.inner", PortableValue::Int(30)))
                .is_empty(),
            "{field_id} flight refuses edits outright"
        );
        state.apply(Message::System(Box::new(system::Message::HostFinished(
            system::HostOutcome::Adopted {
                loaded: Box::new(loaded(1, &[])),
                field_id,
                value: Ok(Some(true)),
                workspace_sections: None,
            },
        ))));
        assert!(state.can_edit(), "{field_id} completion re-enables edits");
        assert_eq!(state.edit_notice(), None);
    }
}

#[test]
fn real_blocks_still_raise_the_lock_notice() {
    // Not loaded yet.
    let state = State::default();
    assert_eq!(state.edit_notice(), Some(EditNotice::NotLoaded));

    // Manual reload in flight.
    let mut state = ready_state(&[]);
    state.apply(Message::Reload);
    assert!(!state.can_edit());
    assert_eq!(state.edit_notice(), Some(EditNotice::Blocked));

    // Awaiting reload after an unverified reconcile.
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, _, saved_draft) = the_save(&effects);
    state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    state.apply(Message::LoadFinished {
        purpose: LoadPurpose::ReconcileAfterSave {
            saved_draft,
            saved_token: RevisionToken::json_v2(2),
            origin_page: SettingsPageId::Tiling,
        },
        outcome: LoadOutcome::Failed("boom".to_owned()),
    });
    assert!(!state.can_edit());
    assert_eq!(state.edit_notice(), Some(EditNotice::Blocked));

    // Close pending.
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let _ = the_save(&effects);
    state.apply(Message::CloseRequested);
    assert!(!state.can_edit());
    assert_eq!(state.edit_notice(), Some(EditNotice::Blocked));
}

#[test]
fn edits_rejected_while_saving_unavailable() {
    // Manual load in flight: Edit/Slide/CommitHex/HexDraft are rejected,
    // the draft is untouched, and no new error appears.
    let mut state = ready_state(&[]);
    state.apply(Message::HexDraft("border.color", "#112233".to_owned()));
    assert_eq!(
        state.apply(Message::Reload),
        vec![Effect::Load(LoadPurpose::Manual)]
    );
    assert!(!state.can_edit());
    assert!(
        state
            .apply(Message::Edit("gaps.inner", PortableValue::Int(30)))
            .is_empty()
    );
    assert!(
        state
            .apply(Message::Slide("gaps.inner", PortableValue::Int(31)))
            .is_empty()
    );
    assert!(state.apply(Message::CommitHex("border.color")).is_empty());
    assert!(
        state
            .apply(Message::HexDraft("border.color", "#445566".to_owned()))
            .is_empty()
    );
    assert_eq!(state.value("gaps.inner"), Some(PortableValue::Int(8)));
    assert!(state.error().is_none(), "rejected edits preserve the error");
    state.apply(Message::LoadFinished {
        purpose: LoadPurpose::Manual,
        outcome: ready(2, &[]),
    });
    assert!(state.can_edit(), "edits available again after the reload");

    // Awaiting reload after an unverified reconcile: the existing error
    // is preserved verbatim and the verified values stay.
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, _, saved_draft) = the_save(&effects);
    state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    state.apply(Message::LoadFinished {
        purpose: LoadPurpose::ReconcileAfterSave {
            saved_draft,
            saved_token: RevisionToken::json_v2(2),
            origin_page: SettingsPageId::Tiling,
        },
        outcome: LoadOutcome::Failed("boom".to_owned()),
    });
    assert!(!state.can_edit());
    let error_before = state.error().map(|e| e.to_owned());
    assert!(
        state
            .apply(Message::Edit("gaps.inner", PortableValue::Int(30)))
            .is_empty()
    );
    assert!(
        state
            .apply(Message::Slide("border.width", PortableValue::Float(9.0)))
            .is_empty()
    );
    assert_eq!(state.value("gaps.inner"), Some(PortableValue::Int(8)));
    assert_eq!(
        state.error().map(|e| e.to_owned()),
        error_before,
        "rejected edits preserve the existing error"
    );

    // Close pending: edits after the close request are rejected; the
    // in-flight save still completes the close.
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, _, saved_draft) = the_save(&effects);
    assert!(state.apply(Message::CloseRequested).is_empty());
    assert!(!state.can_edit());
    assert!(
        state
            .apply(Message::Edit("gaps.inner", PortableValue::Int(15)))
            .is_empty()
    );
    assert_eq!(state.value("gaps.inner"), Some(PortableValue::Int(12)));
    state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    let effects = reconcile(
        &mut state,
        saved_draft,
        2,
        &[("gaps.inner", PortableValue::Int(12))],
    );
    assert_eq!(effects, vec![Effect::CloseWindow]);
}

#[test]
fn is_loading_means_initial_load_only() {
    let mut state = State {
        loading: true,
        ..State::default()
    };
    assert!(state.is_loading(), "initial load in flight");
    state.apply(Message::LoadFinished {
        purpose: LoadPurpose::Initial,
        outcome: ready(1, &[]),
    });
    state.loading = true;
    assert!(
        !state.is_loading(),
        "post-load readbacks must not replace the page"
    );
}

#[test]
fn traverse_focus_is_a_pure_reducer_noop() {
    // The shell intercepts this before `State::update`; if it ever
    // reaches `apply` it must change nothing.
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::TraverseFocus(true));
    assert!(effects.is_empty());
    assert_eq!(state.page(), SettingsPageId::Tiling);
    assert_eq!(state.value("gaps.inner"), Some(PortableValue::Int(8)));
}

#[test]
fn gnome_excluded_fields_are_hidden_and_rejected() {
    let section = PlatformSettingsSection {
        id: "gnome-workspaces".to_owned(),
        page: SettingsPageId::Workspaces,
        title: "GNOME workspaces".to_owned(),
        subtitle: None,
        fields: Vec::new(),
        actions: Vec::new(),
    };
    let mut state = State::default();
    assert!(state.workspace_sections().is_empty());
    state.apply(Message::LoadFinished {
        purpose: LoadPurpose::Initial,
        outcome: ready_gnome(1, &[], vec![section.clone()]),
    });
    assert_eq!(state.workspace_sections(), &[section]);
    assert_eq!(
        state.value("workspace.mode"),
        None,
        "stored but never adopted"
    );
    assert_eq!(state.value("output.cursor-warp"), None);

    let effects = state.apply(Message::Edit(
        "workspace.mode",
        PortableValue::Text("global-unique".to_owned()),
    ));
    assert!(effects.is_empty(), "excluded edit must not save");
    assert_eq!(state.draft, state.persisted.clone().expect("persisted"));
    state.apply(Message::Navigate(SettingsPageId::Workspaces));
    assert!(
        state.error().is_some_and(|e| e.contains("on this desktop")),
        "excluded-field wording is host-neutral"
    );

    let effects = state.apply(Message::Slide(
        "output.cursor-warp",
        PortableValue::Bool(true),
    ));
    assert!(effects.is_empty());
    state.apply(Message::HexDraft(
        "output.cursor-warp",
        "#112233".to_owned(),
    ));
    assert_eq!(state.hex_draft("output.cursor-warp"), None);

    // Other fields on the same page still save normally.
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (_, _, draft) = the_save(&effects);
    assert_eq!(draft.get_int("gaps.inner"), Some(12));
}

#[test]
fn close_idle_emits_close_window() {
    let mut state = ready_state(&[]);
    assert_eq!(
        state.apply(Message::CloseRequested),
        vec![Effect::CloseWindow]
    );
}

#[test]
fn close_flushes_debounce_and_waits_for_save_and_reconcile() {
    let mut state = ready_state(&[]);
    state.apply(Message::Slide("gaps.inner", PortableValue::Int(14)));
    let effects = state.apply(Message::CloseRequested);
    let (save_id, _, saved_draft) = the_save(&effects);
    assert!(!effects.contains(&Effect::CloseWindow));

    let effects = state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    assert!(!effects.contains(&Effect::CloseWindow));
    let effects = reconcile(
        &mut state,
        saved_draft,
        2,
        &[("gaps.inner", PortableValue::Int(14))],
    );
    assert_eq!(effects, vec![Effect::CloseWindow]);
}

#[test]
fn close_during_flight_saves_queued_edits_before_closing() {
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, _, saved_draft) = the_save(&effects);
    assert!(
        state
            .apply(Message::Edit("gaps.inner", PortableValue::Int(14)))
            .is_empty()
    );
    assert!(state.apply(Message::CloseRequested).is_empty());

    state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    let effects = reconcile(
        &mut state,
        saved_draft,
        2,
        &[("gaps.inner", PortableValue::Int(12))],
    );
    let (follow_id, _, follow_draft) = the_save(&effects);
    assert_eq!(follow_draft.get_int("gaps.inner"), Some(14));

    state.apply(Message::SaveFinished {
        save_id: follow_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(3),
        },
    });
    let effects = reconcile(
        &mut state,
        follow_draft,
        3,
        &[("gaps.inner", PortableValue::Int(14))],
    );
    assert_eq!(effects, vec![Effect::CloseWindow]);
}

#[test]
fn close_does_not_commit_unsubmitted_hex() {
    let mut state = ready_state(&[]);
    state.apply(Message::HexDraft("border.color", "#112233".to_owned()));
    let effects = state.apply(Message::CloseRequested);
    assert_eq!(effects, vec![Effect::CloseWindow]);
    assert_eq!(
        state.value("border.color"),
        Some(PortableValue::Text("#2a82da".to_owned())),
        "unsubmitted hex never entered the draft"
    );
}

#[test]
fn close_after_conflict_cancels_close_and_fresh_close_does_not_retry() {
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, _, _) = the_save(&effects);
    assert!(state.apply(Message::CloseRequested).is_empty());
    let effects = state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Conflict {
            message: "changed elsewhere".to_owned(),
        },
    });
    assert_eq!(effects, vec![Effect::Load(LoadPurpose::AfterSaveFailure)]);
    let effects = state.apply(Message::LoadFinished {
        purpose: LoadPurpose::AfterSaveFailure,
        outcome: ready(2, &[("gaps.inner", PortableValue::Int(9))]),
    });
    assert!(
        effects.is_empty(),
        "pending close cancelled on failure; window stays open"
    );
    assert!(state.error().is_some(), "inline error stays visible");

    let effects = state.apply(Message::CloseRequested);
    assert_eq!(
        effects,
        vec![Effect::CloseWindow],
        "fresh close closes normally without retrying the refused write"
    );
}

#[test]
fn close_after_reconcile_failure_cancels_close_and_keeps_error() {
    let mut state = ready_state(&[]);
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, _, saved_draft) = the_save(&effects);
    assert!(
        state
            .apply(Message::Edit("gaps.inner", PortableValue::Int(14)))
            .is_empty()
    );
    assert!(state.apply(Message::CloseRequested).is_empty());
    state.apply(Message::SaveFinished {
        save_id,
        outcome: SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    let effects = state.apply(Message::LoadFinished {
        purpose: LoadPurpose::ReconcileAfterSave {
            saved_draft,
            saved_token: RevisionToken::json_v2(2),
            origin_page: SettingsPageId::Tiling,
        },
        outcome: LoadOutcome::Failed("boom".to_owned()),
    });
    assert!(effects.is_empty(), "reconcile failure cancels the close");
    assert!(
        state
            .error()
            .is_some_and(|e| e.contains("could not be reread"))
    );

    assert_eq!(
        state.value("gaps.inner"),
        Some(PortableValue::Int(8)),
        "last verified value kept; queued edit discarded, nothing fabricated"
    );
    // Fresh close on the clean settled state closes directly: a manual
    // reload reads only, and no write is retried or rebased.
    assert_eq!(
        state.apply(Message::CloseRequested),
        vec![Effect::CloseWindow]
    );
}

#[test]
fn gnome_selection_matches_broker_convention() {
    assert!(gnome_selected(Some("GNOME"), false));
    assert!(gnome_selected(Some("ubuntu:GNOME"), false));
    assert!(gnome_selected(Some("gnome"), false));
    assert!(!gnome_selected(Some("KDE:GNOME"), false), "KDE wins");
    assert!(!gnome_selected(Some("GNOME:Plasma"), false), "Plasma wins");
    assert!(!gnome_selected(Some("X-Cinnamon"), false));
    assert!(!gnome_selected(None, false));
    assert!(!gnome_selected(Some(""), false));
    assert!(gnome_selected(Some("KDE"), true), "explicit override wins");
}

#[test]
fn classify_json_stale_revision_as_conflict() {
    let error: SettingsBackendError = Box::new(SettingsStoreError::StaleRevision {
        expected: RevisionToken::json_v2(1),
        actual: RevisionToken::json_v2(2),
    });
    assert!(matches!(
        classify_save_error(error),
        SaveOutcome::Conflict { .. }
    ));
}

#[test]
fn classify_other_errors_as_failed() {
    let error: SettingsBackendError =
        Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, "boom"));
    assert!(matches!(
        classify_save_error(error),
        SaveOutcome::Failed { ref message } if message.contains("boom")
    ));
}

#[cfg(target_os = "linux")]
#[test]
fn classify_gnome_stale_revision_as_conflict() {
    let error: SettingsBackendError = Box::new(GnomeSettingsError::StaleRevision);
    assert!(matches!(
        classify_save_error(error),
        SaveOutcome::Conflict { .. }
    ));
    let error: SettingsBackendError = Box::new(GnomeSettingsError::Io {
        detail: "nope".to_owned(),
    });
    assert!(matches!(
        classify_save_error(error),
        SaveOutcome::Failed { .. }
    ));
}

fn system_ready_state() -> State {
    system_ready_state_with_pager(Ok(Some(true)), Ok(Some(true)))
}

fn system_ready_state_with_pager(
    top_bar_pager: Result<Option<bool>, String>,
    replace_activities_button: Result<Option<bool>, String>,
) -> State {
    let mut state = State::default();
    let effects = state.apply(Message::LoadFinished {
        purpose: LoadPurpose::Initial,
        outcome: LoadOutcome::Ready {
            loaded: Box::new(loaded(1, &[])),
            excluded_fields: &[],
            workspace_sections: Some(Vec::new()),
            system_facts: Some(system::SystemFacts {
                health: Vec::new(),
                destination_suggestion: "/tmp/suggested.zip".to_owned(),
                debug: Ok(Some(false)),
                top_bar_pager,
                replace_activities_button,
            }),
        },
    });
    assert!(effects.is_empty());
    state.apply(Message::Navigate(SettingsPageId::System));
    state
}

#[test]
fn host_toggle_gated_on_its_owning_page() {
    use tiler_settings::host_backend::{PlatformFieldDescriptor, PlatformFieldKind};

    let section = PlatformSettingsSection {
        id: "gnome-workspaces".to_owned(),
        page: SettingsPageId::Workspaces,
        title: "GNOME workspaces".to_owned(),
        subtitle: None,
        fields: vec![PlatformFieldDescriptor {
            id: system::PER_DISPLAY_WORKSPACES_FIELD_ID.to_owned(),
            label: "Workspaces per display (GNOME 50+)".to_owned(),
            description: "Experimental".to_owned(),
            kind: PlatformFieldKind::Toggle { value: true },
            mutates_host_os: false,
            advanced: false,
        }],
        actions: Vec::new(),
    };
    let mut state = State::default();
    state.apply(Message::LoadFinished {
        purpose: LoadPurpose::Initial,
        outcome: LoadOutcome::Ready {
            loaded: Box::new(loaded(1, &[])),
            excluded_fields: &[],
            workspace_sections: Some(vec![section]),
            system_facts: Some(system::SystemFacts {
                health: Vec::new(),
                destination_suggestion: String::new(),
                debug: Ok(Some(false)),
                top_bar_pager: Ok(None),
                replace_activities_button: Ok(None),
            }),
        },
    });

    // Per-display belongs to Workspaces: refused from System even
    // though the lane is settled and the field verified.
    state.apply(Message::Navigate(SettingsPageId::System));
    let effects = state.apply(Message::System(Box::new(system::Message::HostToggle(
        system::PER_DISPLAY_WORKSPACES_FIELD_ID,
        false,
    ))));
    assert!(effects.is_empty(), "per-display on System: {effects:?}");
    assert!(!state.system().host_busy());

    // Debug logging belongs to System: refused from Workspaces.
    state.apply(Message::Navigate(SettingsPageId::Workspaces));
    let effects = state.apply(Message::System(Box::new(system::Message::HostToggle(
        system::DEBUG_LOGGING_FIELD_ID,
        true,
    ))));
    assert!(effects.is_empty(), "debug on Workspaces: {effects:?}");
    assert!(!state.system().host_busy());
}

#[test]
fn per_display_write_adopts_fresh_workspace_sections() {
    use tiler_settings::host_backend::{
        HealthSeverity, PlatformFieldDescriptor, PlatformFieldKind,
    };

    fn section(badge: &str) -> PlatformSettingsSection {
        PlatformSettingsSection {
            id: "gnome-workspaces".to_owned(),
            page: SettingsPageId::Workspaces,
            title: "GNOME workspaces".to_owned(),
            subtitle: None,
            fields: vec![
                PlatformFieldDescriptor {
                    id: system::PER_DISPLAY_WORKSPACES_FIELD_ID.to_owned(),
                    label: "Workspaces per display (GNOME 50+)".to_owned(),
                    description: "Experimental".to_owned(),
                    kind: PlatformFieldKind::Toggle { value: false },
                    mutates_host_os: false,
                    advanced: false,
                },
                PlatformFieldDescriptor {
                    id: "workspaces.scope".to_owned(),
                    label: "Workspaces only on primary".to_owned(),
                    description: "Current scope".to_owned(),
                    kind: PlatformFieldKind::ReadOnlyStatus {
                        badge: badge.to_owned(),
                        severity: HealthSeverity::Healthy,
                    },
                    mutates_host_os: false,
                    advanced: false,
                },
            ],
            actions: Vec::new(),
        }
    }

    let mut state = State::default();
    state.apply(Message::LoadFinished {
        purpose: LoadPurpose::Initial,
        outcome: LoadOutcome::Ready {
            loaded: Box::new(loaded(1, &[])),
            excluded_fields: &[],
            workspace_sections: Some(vec![section("Primary only")]),
            system_facts: None,
        },
    });
    assert_eq!(state.workspace_sections(), &[section("Primary only")]);

    // The write lane reread the Workspaces descriptors; the fresh
    // sibling status must replace the stale loaded copy.
    let fresh = vec![section("Per display")];
    state.apply(Message::System(Box::new(system::Message::HostFinished(
        system::HostOutcome::Adopted {
            loaded: Box::new(loaded(2, &[])),
            field_id: system::PER_DISPLAY_WORKSPACES_FIELD_ID,
            value: Ok(Some(true)),
            workspace_sections: Some(fresh.clone()),
        },
    ))));
    assert_eq!(state.workspace_sections(), fresh.as_slice());
}

#[test]
fn debug_toggle_refused_while_save_in_flight_draft_preserved() {
    let mut state = system_ready_state();
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, _expected, _saved_draft) = the_save(&effects);
    assert!(!state.host_toggle_admissible());

    // Nothing queues: the toggle is refused outright, the in-flight
    // save and the user's draft are untouched.
    let effects = state.apply(Message::System(Box::new(system::Message::HostToggle(
        system::DEBUG_LOGGING_FIELD_ID,
        true,
    ))));
    assert!(
        effects.is_empty(),
        "busy toggle must refuse, not queue: {effects:?}"
    );
    assert!(!state.system().host_busy());
    assert!(state.in_flight.is_some());
    assert_eq!(state.in_flight.as_ref().map(|f| f.save_id), Some(save_id));
    let persisted = state.persisted.clone().expect("persisted snapshot");
    assert_ne!(state.draft, persisted, "the edit survives the refusal");

    // CloseRequested still waits only for the save itself (no queued
    // debug write can strand it), and settles normally afterwards.
    let effects = state.apply(Message::CloseRequested);
    assert!(
        effects
            .iter()
            .all(|effect| !matches!(effect, Effect::CloseWindow)),
        "close waits for the in-flight save: {effects:?}"
    );
}

#[test]
fn debug_toggle_refused_while_debounce_pending() {
    let mut state = system_ready_state();
    state.apply(Message::Slide("gaps.inner", PortableValue::Int(12)));
    assert!(!state.host_toggle_admissible());
    let effects = state.apply(Message::System(Box::new(system::Message::HostToggle(
        system::DEBUG_LOGGING_FIELD_ID,
        true,
    ))));
    assert!(effects.is_empty());
    assert!(!state.system().host_busy());
}

#[test]
fn debug_toggle_admitted_when_clean_and_adopts_readback() {
    let mut state = system_ready_state();
    assert!(state.host_toggle_admissible());
    let effects = state.apply(Message::System(Box::new(system::Message::HostToggle(
        system::DEBUG_LOGGING_FIELD_ID,
        true,
    ))));
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::System(system::Effect::WriteHostField(
            system::DEBUG_LOGGING_FIELD_ID,
            true
        ))
    )));
    assert!(state.system().host_busy());
    // A second toggle while the write is in flight is refused.
    assert!(!state.host_toggle_admissible());
    let effects = state.apply(Message::System(Box::new(system::Message::HostToggle(
        system::DEBUG_LOGGING_FIELD_ID,
        false,
    ))));
    assert!(effects.is_empty());

    // The landed write's readback is adopted as the authoritative pair.
    let effects = state.apply(Message::System(Box::new(system::Message::HostFinished(
        system::HostOutcome::Adopted {
            loaded: Box::new(loaded(2, &[])),
            field_id: system::DEBUG_LOGGING_FIELD_ID,
            value: Ok(Some(true)),
            workspace_sections: None,
        },
    ))));
    assert!(effects.is_empty());
    assert_eq!(state.system().debug(), Some(&Ok(Some(true))));
    assert_eq!(state.token, Some(RevisionToken::json_v2(2)));
    assert!(!state.system().host_busy());
}

#[test]
fn debug_failure_is_unavailable_never_false_off() {
    let mut state = system_ready_state();
    let effects = state.apply(Message::System(Box::new(system::Message::HostToggle(
        system::DEBUG_LOGGING_FIELD_ID,
        true,
    ))));
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::System(system::Effect::WriteHostField(
            system::DEBUG_LOGGING_FIELD_ID,
            true
        ))
    )));
    let effects = state.apply(Message::System(Box::new(system::Message::HostFinished(
        system::HostOutcome::Failed {
            message: "boom".to_owned(),
            written: false,
            field_id: system::DEBUG_LOGGING_FIELD_ID,
            value: Err("boom".to_owned()),
        },
    ))));
    assert!(effects.is_empty());
    assert_eq!(
        state.system().debug(),
        Some(&Err("boom".to_owned())),
        "a failed read/write must surface as unavailable, not off"
    );
    assert_eq!(state.system().error(), Some("boom"));
    // Nothing landed, so editing stays available.
    assert!(state.can_edit());
}

#[test]
fn debug_write_landed_but_reread_failed_blocks_edits() {
    let mut state = system_ready_state();
    state.apply(Message::System(Box::new(system::Message::HostToggle(
        system::DEBUG_LOGGING_FIELD_ID,
        true,
    ))));
    state.apply(Message::System(Box::new(system::Message::HostFinished(
        system::HostOutcome::Failed {
            message: "reread failed".to_owned(),
            written: true,
            field_id: system::DEBUG_LOGGING_FIELD_ID,
            value: Err("reread failed".to_owned()),
        },
    ))));
    assert!(state.awaiting_reload);
    assert!(!state.can_edit());
    assert_eq!(
        state.system().debug(),
        Some(&Err("reread failed".to_owned()))
    );
    // Recovery stays reachable: Reload is not stranded by the failure.
    let effects = state.apply(Message::Reload);
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::Load(LoadPurpose::Manual))),
        "Reload must remain reachable: {effects:?}"
    );
}

#[test]
fn debug_error_cleared_by_successful_reload() {
    let mut state = system_ready_state();
    state.apply(Message::System(Box::new(system::Message::HostToggle(
        system::DEBUG_LOGGING_FIELD_ID,
        true,
    ))));
    state.apply(Message::System(Box::new(system::Message::HostFinished(
        system::HostOutcome::Failed {
            message: "boom".to_owned(),
            written: false,
            field_id: system::DEBUG_LOGGING_FIELD_ID,
            value: Err("boom".to_owned()),
        },
    ))));
    assert_eq!(state.system().error(), Some("boom"));

    let effects = state.apply(Message::Reload);
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::Load(LoadPurpose::Manual))),
        "Reload must stay reachable after a debug failure: {effects:?}"
    );
    let effects = state.apply(Message::LoadFinished {
        purpose: LoadPurpose::Manual,
        outcome: LoadOutcome::Ready {
            loaded: Box::new(loaded(2, &[])),
            excluded_fields: &[],
            workspace_sections: Some(Vec::new()),
            system_facts: Some(system::SystemFacts {
                health: Vec::new(),
                destination_suggestion: String::new(),
                debug: Ok(Some(false)),
                top_bar_pager: Ok(Some(true)),
                replace_activities_button: Ok(Some(true)),
            }),
        },
    });
    assert!(effects.is_empty());
    assert_eq!(state.system().debug(), Some(&Ok(Some(false))));
    assert_eq!(
        state.system().error(),
        None,
        "fresh load facts must not leave the stale debug error below the toggle"
    );
    assert_eq!(state.error(), None);
}

#[test]
fn landed_debug_failure_cancels_close_and_shows_globally_until_reload() {
    let mut state = system_ready_state();
    state.apply(Message::System(Box::new(system::Message::HostToggle(
        system::DEBUG_LOGGING_FIELD_ID,
        true,
    ))));
    state.apply(Message::Navigate(SettingsPageId::Tiling));
    let effects = state.apply(Message::CloseRequested);
    assert!(
        effects
            .iter()
            .all(|effect| !matches!(effect, Effect::CloseWindow)),
        "close waits for the debug write: {effects:?}"
    );
    assert!(state.close_pending);

    let effects = state.apply(Message::System(Box::new(system::Message::HostFinished(
        system::HostOutcome::Failed {
            message: "reread failed exactly".to_owned(),
            written: true,
            field_id: system::DEBUG_LOGGING_FIELD_ID,
            value: Ok(Some(true)),
        },
    ))));
    assert!(
        effects.is_empty(),
        "landed failure must not close: {effects:?}"
    );
    assert!(
        !state.close_pending,
        "landed failure cancels the pending close"
    );
    assert!(state.awaiting_reload);
    assert!(!state.can_edit());
    assert_eq!(
        state.error(),
        Some("reread failed exactly"),
        "exact reason must be visible off the System page"
    );
    assert_eq!(
        state.system().debug(),
        Some(&Ok(Some(true))),
        "readable debug readback survives the landed load failure"
    );
    state.apply(Message::Navigate(SettingsPageId::System));
    assert_eq!(state.error(), Some("reread failed exactly"));
    assert_eq!(
        state.system().error(),
        None,
        "global banner already shows it; the debug card must not duplicate it"
    );

    let effects = state.apply(Message::Reload);
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::Load(LoadPurpose::Manual))),
        "Reload must remain reachable: {effects:?}"
    );
    state.apply(Message::LoadFinished {
        purpose: LoadPurpose::Manual,
        outcome: LoadOutcome::Ready {
            loaded: Box::new(loaded(2, &[])),
            excluded_fields: &[],
            workspace_sections: Some(Vec::new()),
            system_facts: Some(system::SystemFacts {
                health: Vec::new(),
                destination_suggestion: String::new(),
                debug: Ok(Some(true)),
                top_bar_pager: Ok(Some(true)),
                replace_activities_button: Ok(Some(true)),
            }),
        },
    });
    assert_eq!(
        state.error(),
        None,
        "successful reload clears the global error"
    );
    assert_eq!(state.system().error(), None);
    assert!(!state.awaiting_reload);
    assert!(state.can_edit());
}

#[test]
fn failed_debug_set_reread_classification() {
    assert_eq!(
        super::system_lane::host_outcome_after_failed_set(
            system::DEBUG_LOGGING_FIELD_ID,
            true,
            "setter boom".to_owned(),
            Ok(Some(true)),
        ),
        None,
        "a reread showing the requested value continues the adopt path"
    );
    assert_eq!(
        super::system_lane::host_outcome_after_failed_set(
            system::DEBUG_LOGGING_FIELD_ID,
            true,
            "setter boom".to_owned(),
            Ok(Some(false)),
        ),
        Some(system::HostOutcome::Failed {
            message: "setter boom".to_owned(),
            written: false,
            field_id: system::DEBUG_LOGGING_FIELD_ID,
            value: Ok(Some(false)),
        })
    );
    assert_eq!(
        super::system_lane::host_outcome_after_failed_set(
            system::DEBUG_LOGGING_FIELD_ID,
            true,
            "setter boom".to_owned(),
            Ok(None),
        ),
        Some(system::HostOutcome::Failed {
            message: "setter boom".to_owned(),
            written: false,
            field_id: system::DEBUG_LOGGING_FIELD_ID,
            value: Ok(None),
        })
    );
    assert_eq!(
        super::system_lane::host_outcome_after_failed_set(
            system::DEBUG_LOGGING_FIELD_ID,
            true,
            "setter boom".to_owned(),
            Err("read boom".to_owned()),
        ),
        Some(system::HostOutcome::Failed {
            message: "setter boom".to_owned(),
            written: false,
            field_id: system::DEBUG_LOGGING_FIELD_ID,
            value: Err("read boom".to_owned()),
        })
    );
}

#[test]
fn debug_failed_with_differing_verified_value_stays_usable() {
    let mut state = system_ready_state();
    state.apply(Message::System(Box::new(system::Message::HostToggle(
        system::DEBUG_LOGGING_FIELD_ID,
        true,
    ))));
    let effects = state.apply(Message::System(Box::new(system::Message::HostFinished(
        system::HostOutcome::Failed {
            message: "setter boom".to_owned(),
            written: false,
            field_id: system::DEBUG_LOGGING_FIELD_ID,
            value: Ok(Some(false)),
        },
    ))));
    assert!(effects.is_empty());
    assert_eq!(state.system().debug(), Some(&Ok(Some(false))));
    assert_eq!(state.system().error(), Some("setter boom"));
    assert!(!state.system().host_busy());
    assert!(!state.awaiting_reload);
    assert!(state.can_edit());
    assert!(
        state.host_toggle_admissible(),
        "verified differing value must leave the toggle usable"
    );
}

#[test]
fn debug_failed_unavailable_readback_never_false_off() {
    let cases: [Result<Option<bool>, String>; 2] = [Ok(None), Err("read boom".to_owned())];
    for debug in cases {
        let expected = debug.clone();
        let mut state = system_ready_state();
        state.apply(Message::System(Box::new(system::Message::HostToggle(
            system::DEBUG_LOGGING_FIELD_ID,
            true,
        ))));
        let effects = state.apply(Message::System(Box::new(system::Message::HostFinished(
            system::HostOutcome::Failed {
                message: "setter boom".to_owned(),
                written: false,
                field_id: system::DEBUG_LOGGING_FIELD_ID,
                value: debug,
            },
        ))));
        assert!(effects.is_empty());
        assert_eq!(
            state.system().debug(),
            Some(&expected),
            "unavailable reread stays unavailable"
        );
        assert_ne!(
            state.system().debug(),
            Some(&Ok(Some(false))),
            "unavailable must never collapse to off"
        );
        assert_eq!(
            state.system().error(),
            Some("setter boom"),
            "original setter error is retained for display"
        );
        assert!(!state.awaiting_reload);
        assert!(state.can_edit());
    }
}

#[test]
fn pager_toggle_admitted_when_clean_and_adopts_readback() {
    let mut state = system_ready_state();
    assert!(state.host_toggle_admissible());
    assert_eq!(state.system().top_bar_pager(), Some(&Ok(Some(true))));
    let effects = state.apply(Message::System(Box::new(system::Message::HostToggle(
        system::TOP_BAR_PAGER_FIELD_ID,
        false,
    ))));
    assert!(
        effects.iter().any(|effect| matches!(
            effect,
            Effect::System(system::Effect::WriteHostField(id, false))
                if *id == system::TOP_BAR_PAGER_FIELD_ID
        )),
        "{effects:?}"
    );
    assert!(state.system().host_busy());
    // The other pager toggle shares the same serialised lane: while
    // one write is in flight the other is refused, not queued.
    let effects = state.apply(Message::System(Box::new(system::Message::HostToggle(
        system::REPLACE_ACTIVITIES_BUTTON_FIELD_ID,
        false,
    ))));
    assert!(effects.is_empty());
    assert!(!state.host_toggle_admissible());

    let effects = state.apply(Message::System(Box::new(system::Message::HostFinished(
        system::HostOutcome::Adopted {
            loaded: Box::new(loaded(2, &[])),
            field_id: system::TOP_BAR_PAGER_FIELD_ID,
            value: Ok(Some(false)),
            workspace_sections: None,
        },
    ))));
    assert!(effects.is_empty());
    assert_eq!(state.system().top_bar_pager(), Some(&Ok(Some(false))));
    assert_eq!(
        state.system().replace_activities_button(),
        Some(&Ok(Some(true))),
        "the unwritten field keeps its verified value"
    );
    assert_eq!(state.system().debug(), Some(&Ok(Some(false))));
    assert_eq!(state.token, Some(RevisionToken::json_v2(2)));
    assert!(!state.system().host_busy());
    assert!(state.host_toggle_admissible());
}

#[test]
fn pager_toggle_refused_while_save_in_flight() {
    let mut state = system_ready_state();
    let effects = state.apply(Message::Edit("gaps.inner", PortableValue::Int(12)));
    let (save_id, _expected, _saved_draft) = the_save(&effects);
    assert!(!state.host_toggle_admissible());
    let effects = state.apply(Message::System(Box::new(system::Message::HostToggle(
        system::REPLACE_ACTIVITIES_BUTTON_FIELD_ID,
        false,
    ))));
    assert!(
        effects.is_empty(),
        "busy pager toggle must refuse, not queue: {effects:?}"
    );
    assert!(!state.system().host_busy());
    assert_eq!(state.in_flight.as_ref().map(|f| f.save_id), Some(save_id));
}

#[test]
fn pager_failure_is_unavailable_never_false_off() {
    let mut state = system_ready_state();
    state.apply(Message::System(Box::new(system::Message::HostToggle(
        system::TOP_BAR_PAGER_FIELD_ID,
        false,
    ))));
    let effects = state.apply(Message::System(Box::new(system::Message::HostFinished(
        system::HostOutcome::Failed {
            field_id: system::TOP_BAR_PAGER_FIELD_ID,
            message: "setter boom".to_owned(),
            written: false,
            value: Err("read boom".to_owned()),
        },
    ))));
    assert!(effects.is_empty());
    assert_eq!(
        state.system().top_bar_pager(),
        Some(&Err("read boom".to_owned())),
        "a failed pager read must surface as unavailable, not off"
    );
    assert_eq!(state.system().error(), Some("setter boom"));
    assert_eq!(
        state.system().error_for(system::TOP_BAR_PAGER_FIELD_ID),
        Some("setter boom"),
        "the error belongs to the pager card"
    );
    assert_eq!(
        state.system().error_for(system::DEBUG_LOGGING_FIELD_ID),
        None,
        "the debug card must not show another field's failure"
    );
    assert!(!state.awaiting_reload);
    assert!(state.can_edit());
}

#[test]
fn pager_toggle_refused_when_unsupported_or_unavailable() {
    // Both non-verified states refuse writes for that field, even
    // from an otherwise settled, admissible state: an unsupported
    // host (`Ok(None)`) has no such setting to write, and a failed
    // read (`Err`) has no verified value to toggle from. Support
    // derivation for the view gate: `Err` proves the descriptor was
    // present, `Ok(None)` for both fields proves it was not.
    for value in [Ok(None), Err("read boom".to_owned())] {
        let mut state = system_ready_state_with_pager(value.clone(), Ok(Some(true)));
        assert!(
            state.host_toggle_admissible(),
            "settled and clean; only the field state gates the write"
        );
        let effects = state.apply(Message::System(Box::new(system::Message::HostToggle(
            system::TOP_BAR_PAGER_FIELD_ID,
            false,
        ))));
        assert!(
            effects.is_empty(),
            "unverified field must refuse, not queue: {value:?} {effects:?}"
        );
        assert!(!state.system().host_busy());
        // The supported sibling field is unaffected.
        let effects = state.apply(Message::System(Box::new(system::Message::HostToggle(
            system::REPLACE_ACTIVITIES_BUTTON_FIELD_ID,
            false,
        ))));
        assert!(
            effects.iter().any(|effect| matches!(
                effect,
                Effect::System(system::Effect::WriteHostField(id, false))
                    if *id == system::REPLACE_ACTIVITIES_BUTTON_FIELD_ID
            )),
            "supported sibling still admits: {effects:?}"
        );
    }
    let unsupported = system_ready_state_with_pager(Ok(None), Ok(None));
    assert!(
        !unsupported.system().pager_supported(),
        "no pager descriptors on this host"
    );
    let failed_reads =
        system_ready_state_with_pager(Err("boom".to_owned()), Err("boom".to_owned()));
    assert!(
        failed_reads.system().pager_supported(),
        "failed GNOME reads still prove descriptor support"
    );
    assert!(
        !State::default().system().pager_supported(),
        "no load facts yet means no support evidence"
    );
}

#[test]
fn unknown_host_toggle_field_is_refused() {
    let mut state = system_ready_state();
    assert!(state.host_toggle_admissible());
    let effects = state.apply(Message::System(Box::new(system::Message::HostToggle(
        "bogus-field",
        true,
    ))));
    assert!(
        effects.is_empty(),
        "unknown field writes nothing: {effects:?}"
    );
    assert!(!state.system().host_busy());
}

#[test]
fn redact_toggle_refused_during_export_flight() {
    let mut state = system_ready_state();
    let effects = state.apply(Message::System(Box::new(system::Message::BuildExport)));
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::System(system::Effect::BuildExport { redact: false })
    )));
    assert!(state.system().export_busy());
    // Refused while the build is in flight: the captured choice (and
    // therefore the eventual preview) stays accurate.
    state.apply(Message::System(Box::new(system::Message::RedactToggle(
        true,
    ))));
    assert!(!state.system().redact());
    // Once built, the same toggle is accepted and invalidates.
    let built = std::sync::Arc::new(tiler_settings::diagnostics::BuiltArchive {
        bytes: Vec::new(),
        files: Vec::new(),
        preview_manifest: String::new(),
        preview_settings: None,
    });
    state.apply(Message::System(Box::new(system::Message::ExportBuilt(
        built, None,
    ))));
    state.apply(Message::System(Box::new(system::Message::RedactToggle(
        true,
    ))));
    assert!(state.system().redact());
    assert!(state.system().built().is_none());
}

fn mini_built() -> std::sync::Arc<tiler_settings::diagnostics::BuiltArchive> {
    std::sync::Arc::new(tiler_settings::diagnostics::BuiltArchive {
        bytes: Vec::new(),
        files: Vec::new(),
        preview_manifest: String::new(),
        preview_settings: None,
    })
}

#[test]
fn destination_edit_clears_saved_marker() {
    let mut state = system_ready_state();
    let built = std::sync::Arc::new(tiler_settings::diagnostics::BuiltArchive {
        bytes: Vec::new(),
        files: Vec::new(),
        preview_manifest: String::new(),
        preview_settings: None,
    });
    state.apply(Message::System(Box::new(system::Message::ExportBuilt(
        built, None,
    ))));
    state.apply(Message::System(Box::new(system::Message::ExportSaved {
        path: std::path::PathBuf::from("/tmp/saved.zip"),
        size: 42,
    })));
    assert!(state.system().saved().is_some());
    state.apply(Message::System(Box::new(
        system::Message::DestinationEdited("/tmp/other.zip".to_owned()),
    )));
    assert!(
        state.system().saved().is_none(),
        "the saved marker must not outlive the destination it names"
    );
}

#[test]
fn destination_seeded_from_facts_never_overwritten_by_build_suggestion() {
    let mut state = system_ready_state();
    // Seeded from the load-worker facts suggestion.
    assert_eq!(state.system().destination(), "/tmp/suggested.zip");
    state.apply(Message::System(Box::new(
        system::Message::DestinationEdited("/tmp/typed.zip".to_owned()),
    )));
    state.apply(Message::System(Box::new(system::Message::ExportBuilt(
        mini_built(),
        Some("/tmp/from-build.zip".to_owned()),
    ))));
    assert_eq!(
        state.system().destination(),
        "/tmp/typed.zip",
        "a typed destination is never overwritten by a suggestion"
    );
}

#[test]
fn preview_build_seeds_empty_destination() {
    let mut state = system_ready_state();
    state.apply(Message::System(Box::new(
        system::Message::DestinationEdited(String::new()),
    )));
    assert_eq!(state.system().destination(), "");
    state.apply(Message::System(Box::new(system::Message::ExportBuilt(
        mini_built(),
        Some("/tmp/from-build.zip".to_owned()),
    ))));
    assert_eq!(state.system().destination(), "/tmp/from-build.zip");
}

#[test]
fn destination_edit_refused_during_save_flight() {
    let mut state = system_ready_state();
    state.apply(Message::System(Box::new(system::Message::ExportBuilt(
        mini_built(),
        None,
    ))));
    let effects = state.apply(Message::System(Box::new(system::Message::SaveExport)));
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::System(system::Effect::WriteExport { .. })))
    );
    assert!(state.system().export_busy());
    let before = state.system().destination().to_owned();
    let effects = state.apply(Message::System(Box::new(
        system::Message::DestinationEdited("/tmp/changed.zip".to_owned()),
    )));
    assert!(effects.is_empty());
    assert_eq!(
        state.system().destination(),
        before,
        "destination captured for the save cannot change mid-flight"
    );
}

#[test]
fn reveal_of_bare_relative_file_uses_current_directory() {
    let mut state = system_ready_state();
    state.apply(Message::System(Box::new(system::Message::ExportBuilt(
        mini_built(),
        None,
    ))));
    state.apply(Message::System(Box::new(system::Message::ExportSaved {
        path: std::path::PathBuf::from("omnitiler-diagnostics-test.zip"),
        size: 7,
    })));
    let effects = state.apply(Message::System(Box::new(system::Message::RevealSaved)));
    assert!(effects.iter().any(|effect| matches!(
        effect,
        Effect::System(system::Effect::OpenPath(path)) if path == std::path::Path::new(".")
    )));
}

#[test]
fn redact_toggle_invalidates_built_archive() {
    let mut state = system_ready_state();
    let built = std::sync::Arc::new(tiler_settings::diagnostics::BuiltArchive {
        bytes: Vec::new(),
        files: Vec::new(),
        preview_manifest: String::new(),
        preview_settings: None,
    });
    state.apply(Message::System(Box::new(system::Message::ExportBuilt(
        built, None,
    ))));
    assert!(state.system().built().is_some());
    state.apply(Message::System(Box::new(system::Message::RedactToggle(
        true,
    ))));
    assert!(
        state.system().built().is_none(),
        "changing the redact choice invalidates the built preview"
    );
}
