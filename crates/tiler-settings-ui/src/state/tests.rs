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
