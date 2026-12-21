use super::*;
use crate::capture_lease::{Effect as LeaseEffect, Message as LeaseMessage};
use crate::state::RecorderView;
use iced::keyboard::key::{Code, Named, Physical};
use iced::keyboard::{Event, Key, Location, Modifiers};
use std::num::NonZeroU64;
use std::time::{Duration, Instant};
use tiler_settings::daemon_control::{CapturePauseMode, DaemonControlError};

fn start(state: &mut ParentState, slot: Option<usize>) -> (u64, u64, NonZeroU64) {
    let effects = state.apply(ParentMessage::StartCapture(ActionId::FocusLeft, slot));
    let [ParentEffect::CaptureLease(LeaseEffect::Begin { seq, lease_id })] = effects[..] else {
        panic!("expected only a Begin request, got {effects:?}");
    };
    (state.capture_input_generation().unwrap(), seq, lease_id)
}

fn begin_reply(
    seq: u64,
    lease_id: NonZeroU64,
    outcome: Result<CapturePauseMode, DaemonControlError>,
) -> ParentMessage {
    ParentMessage::CaptureLease(LeaseMessage::BeginFinished {
        seq,
        lease_id,
        started_at: Instant::now(),
        outcome,
    })
}

fn ack(state: &mut ParentState, seq: u64, lease_id: NonZeroU64) -> ParentMessage {
    let effects = state.apply(begin_reply(seq, lease_id, Ok(CapturePauseMode::Direct)));
    let [ParentEffect::CaptureLease(LeaseEffect::RenewTimer { seq, lease_id })] = effects[..]
    else {
        panic!("expected only a timer after ack, got {effects:?}");
    };
    ParentMessage::CaptureLease(LeaseMessage::RenewTimerElapsed {
        seq,
        lease_id,
        now: Instant::now(),
    })
}

fn end_reply(effects: &[ParentEffect]) -> ParentMessage {
    let [ParentEffect::CaptureLease(LeaseEffect::End { seq, lease_id })] = effects else {
        panic!("expected only an End request, got {effects:?}");
    };
    ParentMessage::CaptureLease(LeaseMessage::EndFinished {
        seq: *seq,
        lease_id: *lease_id,
        outcome: Ok(()),
    })
}

fn key(generation: u64, named: Named, code: Code, modifiers: Modifiers) -> ParentMessage {
    let key = Key::Named(named);
    ParentMessage::CaptureKey(
        generation,
        Event::KeyPressed {
            modified_key: key.clone(),
            key,
            physical_key: Physical::Code(code),
            location: Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        },
        Instant::now(),
    )
}

#[test]
fn recorder_opens_the_selected_chord_without_changing_the_draft() {
    let mut state = parent_ready_kb();
    let original = state.keybindings().draft().unwrap().settings().clone();

    assert!(
        state
            .apply(ParentMessage::StartCapture(ActionId::FocusLeft, Some(0)))
            .is_empty()
    );
    assert!(state.keybindings().manual().is_none());
    state.apply(ParentMessage::WindowFocus(true));
    start(&mut state, Some(0));

    let drawer = state.keybindings().manual().expect("inline recorder");
    assert_eq!(drawer.action, ActionId::FocusLeft);
    assert_eq!(drawer.slot, Some(0));
    assert_eq!(state.keybindings().draft().unwrap().settings(), &original);
}

#[test]
fn recorder_waits_for_ack_and_stages_one_valid_key_without_host_changes() {
    let mut state = parent_ready_kb();
    state.apply(ParentMessage::WindowFocus(true));
    parent_show_apply_preview(&mut state);
    let confirmation = state.keybindings().confirmation_generation();
    let (generation, seq, lease_id) = start(&mut state, None);
    let f24 = key(generation, Named::F24, Code::F24, Modifiers::empty());
    assert!(state.apply(f24.clone()).is_empty());
    assert!(!state.keybindings().dirty());
    assert!(
        state
            .apply(kb_message(Message::ConfirmApply(confirmation)))
            .is_empty()
    );
    let timer = ack(&mut state, seq, lease_id);

    assert!(
        state
            .apply(key(
                generation,
                Named::ArrowLeft,
                Code::ArrowLeft,
                Modifiers::SHIFT
            ))
            .is_empty()
    );
    assert!(matches!(
        state.recorder_view(),
        Some((_, RecorderView::Recording(Some(_))))
    ));
    assert!(!state.keybindings().dirty());

    let end = end_reply(&state.apply(f24));
    let draft = state.keybindings().draft().unwrap();
    assert!(
        draft
            .resolved()
            .chords(ActionId::FocusLeft)
            .iter()
            .any(|chord| chord.key == KeyCode::F24)
    );
    assert!(state.keybindings().dirty());
    assert!(state.keybindings().manual().is_none());
    assert!(state.keybindings().apply_plan().is_none());
    assert!(state.apply(timer).is_empty());
    assert!(state.apply(end).is_empty());
}

#[test]
fn recorder_releases_before_offering_a_duplicate_move() {
    let mut state = parent_ready_kb();
    state.apply(ParentMessage::WindowFocus(true));
    let (generation, seq, lease_id) = start(&mut state, None);
    ack(&mut state, seq, lease_id);

    let end = end_reply(&state.apply(key(
        generation,
        Named::ArrowRight,
        Code::ArrowRight,
        Modifiers::LOGO,
    )));
    assert!(!state.keybindings().dirty());
    assert!(state.recorder_view().is_none());
    let drawer = state.keybindings().manual().unwrap();
    assert_eq!(drawer.swap.as_ref().unwrap().other, ActionId::FocusRight);

    assert!(state.apply(end).is_empty());
    assert!(state.apply(kb_message(Message::Swap)).is_empty());
    let draft = state.keybindings().draft().unwrap();
    assert!(
        draft
            .resolved()
            .chords(ActionId::FocusLeft)
            .iter()
            .any(|chord| chord.key == KeyCode::ArrowRight)
    );
    assert!(
        !draft
            .resolved()
            .chords(ActionId::FocusRight)
            .iter()
            .any(|chord| chord.key == KeyCode::ArrowRight)
    );
}

#[test]
fn recorder_escape_outside_click_focus_loss_and_navigation_discard_and_release() {
    for cause in 0..4 {
        let mut state = parent_ready_kb();
        state.apply(ParentMessage::WindowFocus(true));
        let (generation, seq, lease_id) = start(&mut state, None);
        let timer = ack(&mut state, seq, lease_id);
        let cancel = match cause {
            0 => key(generation, Named::Escape, Code::Escape, Modifiers::empty()),
            1 => ParentMessage::CancelCapture(generation),
            2 => ParentMessage::WindowFocus(false),
            _ => ParentMessage::Navigate(SettingsPageId::Appearance),
        };

        let end = end_reply(&state.apply(cancel));
        assert!(!state.keybindings().dirty());
        assert!(state.keybindings().manual().is_none());
        assert!(state.apply(timer).is_empty());
        assert!(state.apply(end).is_empty());
        assert_eq!(
            state.page(),
            if cause == 3 {
                SettingsPageId::Appearance
            } else {
                SettingsPageId::Keybindings
            }
        );
    }
}

#[test]
fn recorder_close_drains_late_begin_and_waits_for_end() {
    let mut state = parent_ready_kb();
    state.apply(ParentMessage::WindowFocus(true));
    let (_, seq, lease_id) = start(&mut state, None);
    assert!(state.apply(ParentMessage::CloseRequested).is_empty());
    assert!(state.keybindings().manual().is_none());
    let end = end_reply(&state.apply(begin_reply(seq, lease_id, Ok(CapturePauseMode::Direct))));
    assert_eq!(state.apply(end), [ParentEffect::CloseWindow]);
}

#[test]
fn recorder_failure_leaves_manual_entry_and_rejects_late_keys() {
    let mut state = parent_ready_kb();
    state.apply(ParentMessage::WindowFocus(true));
    let (old, seq, lease_id) = start(&mut state, Some(0));
    assert!(
        state
            .apply(begin_reply(
                seq,
                lease_id,
                Err(DaemonControlError::Transport)
            ))
            .is_empty()
    );
    assert!(matches!(
        state.recorder_view(),
        Some((_, RecorderView::Unavailable))
    ));
    assert!(state.apply(ParentMessage::CaptureManual(old)).is_empty());
    assert_eq!(state.keybindings().manual().unwrap().slot, Some(0));

    let (new, seq, lease_id) = start(&mut state, None);
    ack(&mut state, seq, lease_id);
    assert!(
        state
            .apply(key(old, Named::F24, Code::F24, Modifiers::empty()))
            .is_empty()
    );
    assert!(state.apply(ParentMessage::CancelCapture(old)).is_empty());
    assert_eq!(state.capture_input_generation(), Some(new));
    assert!(!state.keybindings().dirty());
}

fn recorder_with_ordinary_save() -> (ParentState, u64, NonZeroU64, u64) {
    let mut state = parent_ready();
    let effects = state.apply(ParentMessage::Slide("gaps.inner", PortableValue::Int(12)));
    let [ParentEffect::Debounce { generation }] = effects[..] else {
        panic!("expected debounce, got {effects:?}");
    };
    let effects = state.apply(ParentMessage::Navigate(SettingsPageId::Keybindings));
    let load_generation = kb_load_generation(&effects);
    assert!(
        state
            .apply(kb_message(Message::LoadFinished {
                generation: load_generation,
                outcome: ready_outcome(),
            }))
            .is_empty()
    );
    state.apply(ParentMessage::WindowFocus(true));
    let (capture_generation, seq, lease_id) = start(&mut state, None);
    ack(&mut state, seq, lease_id);
    let effects = state.apply(ParentMessage::DebounceElapsed(generation));
    let [ParentEffect::Save { save_id, .. }] = effects[..] else {
        panic!("expected ordinary save, got {effects:?}");
    };
    (state, capture_generation, lease_id, save_id)
}

fn assert_recorder_released_for_recovery(
    state: &mut ParentState,
    generation: u64,
    lease_id: NonZeroU64,
    effects: &[ParentEffect],
) {
    assert!(!state.can_edit());
    assert!(state.recorder_view().is_none());
    assert!(state.keybindings().manual().is_none());
    assert!(effects.iter().any(|effect| matches!(
        effect,
        ParentEffect::CaptureLease(LeaseEffect::End { lease_id: ending, .. }) if *ending == lease_id
    )));
    assert!(
        state
            .apply(key(generation, Named::F24, Code::F24, Modifiers::empty()))
            .is_empty()
    );
    assert!(!state.keybindings().dirty());
}

#[test]
fn recorder_releases_when_ordinary_save_fails() {
    let (mut state, generation, lease_id, save_id) = recorder_with_ordinary_save();
    let effects = state.apply(ParentMessage::SaveFinished {
        save_id,
        outcome: crate::state::SaveOutcome::Failed {
            message: "write failed".to_owned(),
        },
    });
    assert!(effects.contains(&ParentEffect::Load(LoadPurpose::AfterSaveFailure)));
    assert_recorder_released_for_recovery(&mut state, generation, lease_id, &effects);
}

#[test]
fn recorder_releases_when_ordinary_save_readback_fails() {
    let (mut state, generation, lease_id, save_id) = recorder_with_ordinary_save();
    let effects = state.apply(ParentMessage::SaveFinished {
        save_id,
        outcome: crate::state::SaveOutcome::Saved {
            token: RevisionToken::json_v2(2),
        },
    });
    let [ParentEffect::Load(purpose @ LoadPurpose::ReconcileAfterSave { .. })] = effects.as_slice()
    else {
        panic!("expected reconcile load, got {effects:?}");
    };
    assert_eq!(state.capture_input_generation(), Some(generation));

    let effects = state.apply(ParentMessage::LoadFinished {
        purpose: purpose.clone(),
        outcome: ParentLoadOutcome::Failed("readback failed".to_owned()),
    });
    assert_recorder_released_for_recovery(&mut state, generation, lease_id, &effects);
}

#[test]
fn recorder_refuses_a_key_after_the_guaranteed_lease_window() {
    let mut state = parent_ready_kb();
    state.apply(ParentMessage::WindowFocus(true));
    let (generation, seq, lease_id) = start(&mut state, None);
    ack(&mut state, seq, lease_id);
    let ParentMessage::CaptureKey(_, event, now) =
        key(generation, Named::F24, Code::F24, Modifiers::empty())
    else {
        unreachable!()
    };
    let end = end_reply(&state.apply(ParentMessage::CaptureKey(
        generation,
        event,
        now + Duration::from_secs(11),
    )));
    assert!(!state.keybindings().dirty());
    assert!(state.apply(end).is_empty());
    assert!(matches!(
        state.recorder_view(),
        Some((_, RecorderView::Unavailable))
    ));
}
