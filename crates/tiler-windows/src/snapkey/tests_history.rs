#![forbid(unsafe_code)]
use super::{
    BindingRoute, ChordBindings, Classified, KeyboardConfig, MaskTrigger, SnapClassify, SnapEdge,
    VK_0, VK_CONTROL, VK_DOWN, VK_H, VK_J, VK_K, VK_L, VK_LEFT, VK_LWIN, VK_MENU, VK_RIGHT,
    VK_SHIFT, VK_TAB, VK_UP, WorkspaceHistoryOp, WorkspaceOp,
};
use tiler_core::directional::Direction;
use tiler_core::shortcuts::{ActionId, ModifierMask};

fn enabled() -> KeyboardConfig {
    KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    }
}

/// Classifier with the default catalog compiled in: the flat bindings are
/// the only route source now, so direct chords dispatch only once the
/// production builder's map is installed.
fn bound() -> SnapClassify {
    let mut m = SnapClassify::new(enabled());
    m.set_bindings(crate::settings::build_bindings(
        &crate::settings::Settings::default(),
    ));
    m
}

fn bound_settings(settings: &crate::settings::Settings) -> SnapClassify {
    let mut m = SnapClassify::new(enabled());
    m.set_bindings(crate::settings::build_bindings(settings));
    m
}

fn ctrl_down(m: &mut SnapClassify) {
    SnapClassify::push(m, VK_CONTROL, false, true, false);
}

fn ctrl_up(m: &mut SnapClassify) {
    SnapClassify::push(m, VK_CONTROL, true, true, false);
}

fn history_op(m: &mut SnapClassify, vk: u32) -> WorkspaceHistoryOp {
    match SnapClassify::push(m, vk, false, true, false).expect("history down") {
        Classified::WorkspaceHistory(intent) => {
            assert!(intent.consumed && intent.announce);
            intent.op
        }
        other => panic!("expected history, got {other:?}"),
    }
}

#[test]
fn exact_ctrl_tab_routing_with_op_per_key() {
    // Win+Ctrl+Tab toggles, H/K/Left/Up step prev, J/L/Down/Right next.
    // Bare Tab/Chords without Win or Ctrl pass through untracked.
    for (vk, op) in [
        (VK_TAB, WorkspaceHistoryOp::Previous),
        (VK_H, WorkspaceHistoryOp::Prev),
        (VK_K, WorkspaceHistoryOp::Prev),
        (VK_LEFT, WorkspaceHistoryOp::Prev),
        (VK_UP, WorkspaceHistoryOp::Prev),
        (VK_J, WorkspaceHistoryOp::Next),
        (VK_L, WorkspaceHistoryOp::Next),
        (VK_DOWN, WorkspaceHistoryOp::Next),
        (VK_RIGHT, WorkspaceHistoryOp::Next),
    ] {
        let mut m = bound();
        SnapClassify::push(&mut m, VK_LWIN, false, true, false);
        ctrl_down(&mut m);
        assert_eq!(history_op(&mut m, vk), op);
        match SnapClassify::push(&mut m, vk, true, true, false).expect("history up") {
            Classified::WorkspaceHistory(intent) => {
                assert_eq!(intent.op, op);
                assert!(intent.consumed && !intent.announce);
            }
            other => panic!("expected history up, got {other:?}"),
        }
        ctrl_up(&mut m);
        assert!(!m.key_is_down(vk));
    }
    // Bare (no Win) and non-catalog Alt-modified chords refuse with no
    // pin, so their paired ups also pass. Shift+Ctrl no longer refuses:
    // item 2 routes Win+Ctrl+Shift+H to the relative-send follow arm
    // (history itself still demands unshifted Win+Ctrl), and item 5
    // routes Win+Ctrl+Alt+H to the output follow arm.
    let mut m = bound();
    assert_eq!(SnapClassify::push(&mut m, VK_TAB, false, true, false), None);
    assert_eq!(SnapClassify::push(&mut m, VK_TAB, true, true, false), None);
    let mut m = bound();
    SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    SnapClassify::push(&mut m, VK_SHIFT, false, true, false);
    ctrl_down(&mut m);
    match SnapClassify::push(&mut m, VK_H, false, true, false).expect("relative send") {
        Classified::WorkspaceSend(intent) => {
            assert_eq!((intent.delta, intent.follow), (-1, true));
            assert!(intent.consumed && intent.announce);
        }
        other => panic!("expected relative send, got {other:?}"),
    }
    let mut m = bound();
    SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    SnapClassify::push(&mut m, VK_MENU, false, true, false);
    ctrl_down(&mut m);
    match SnapClassify::push(&mut m, VK_H, false, true, false).expect("output send") {
        Classified::WorkspaceOutput(intent) => {
            assert_eq!(intent.direction, Direction::Left);
            assert!(intent.follow && intent.consumed && intent.announce);
        }
        other => panic!("expected output send, got {other:?}"),
    }
    // A non-catalog key under the same modifiers still refuses with no
    // pin, so its paired up passes too.
    let mut m = bound();
    SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    SnapClassify::push(&mut m, VK_MENU, false, true, false);
    ctrl_down(&mut m);
    assert_eq!(SnapClassify::push(&mut m, VK_TAB, false, true, false), None);
    assert_eq!(SnapClassify::push(&mut m, VK_TAB, true, true, false), None);
}

#[test]
fn history_repeat_dispatches_while_ctrl_live() {
    // Held-key autorepeat: repeats dispatch while Win+Ctrl holds, stay
    // swallowed (no dispatch) once Ctrl leaves, pair closes consumed.
    let mut m = bound();
    SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    ctrl_down(&mut m);
    assert_eq!(history_op(&mut m, VK_J), WorkspaceHistoryOp::Next);
    match SnapClassify::push(&mut m, VK_J, false, true, false).expect("repeat") {
        Classified::WorkspaceHistory(intent) => {
            assert_eq!(
                (intent.op, intent.edge),
                (WorkspaceHistoryOp::Next, SnapEdge::Repeat)
            );
            assert!(intent.consumed && intent.announce);
        }
        other => panic!("expected repeat, got {other:?}"),
    }
    ctrl_up(&mut m);
    match SnapClassify::push(&mut m, VK_J, false, true, false).expect("repeat") {
        Classified::WorkspaceHistory(intent) => assert!(intent.consumed && !intent.announce),
        other => panic!("expected swallowed repeat, got {other:?}"),
    }
    match SnapClassify::push(&mut m, VK_J, true, true, false).expect("up") {
        Classified::WorkspaceHistory(intent) => assert!(intent.consumed && !intent.announce),
        other => panic!("expected up, got {other:?}"),
    }
}

#[test]
fn previous_hold_repeat_swallows_without_pingpong() {
    // Win+Ctrl+Tab down dispatches once; held repeats stay consumed and
    // masked but never re-dispatch (maximize parity: otherwise the hold
    // would pingpong between the two views). The paired release closes
    // consumed with no orphan hold behind it.
    let mut m = bound();
    SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    ctrl_down(&mut m);
    assert_eq!(history_op(&mut m, VK_TAB), WorkspaceHistoryOp::Previous);
    for _ in 0..2 {
        match SnapClassify::push(&mut m, VK_TAB, false, true, false).expect("repeat") {
            Classified::WorkspaceHistory(intent) => {
                assert_eq!(
                    (intent.op, intent.edge),
                    (WorkspaceHistoryOp::Previous, SnapEdge::Repeat)
                );
                assert!(intent.consumed && !intent.announce);
            }
            other => panic!("expected swallowed repeat, got {other:?}"),
        }
    }
    match SnapClassify::push(&mut m, VK_TAB, true, true, false).expect("up") {
        Classified::WorkspaceHistory(intent) => {
            assert_eq!(intent.op, WorkspaceHistoryOp::Previous);
            assert!(intent.consumed && !intent.announce);
        }
        other => panic!("expected up, got {other:?}"),
    }
    assert!(!m.key_is_down(VK_TAB));
    assert_eq!(SnapClassify::push(&mut m, VK_TAB, true, true, false), None);
    // Relative steps still re-dispatch while live (control case).
    let mut m = bound();
    SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    ctrl_down(&mut m);
    assert_eq!(history_op(&mut m, VK_J), WorkspaceHistoryOp::Next);
    match SnapClassify::push(&mut m, VK_J, false, true, false).expect("repeat") {
        Classified::WorkspaceHistory(intent) => assert!(intent.consumed && intent.announce),
        other => panic!("expected dispatching repeat, got {other:?}"),
    }
}

#[test]
fn history_held_rebind_disable_gate_repeat_but_keep_pair() {
    // Rebound history (Win+Ctrl+U -> Prev/H) dispatches; removing the
    // route mid-hold swallows repeats without dispatching while the pair
    // still closes consumed; disabling the row mid-hold does the same;
    // fresh presses afterwards pass through.
    let mut settings = crate::settings::Settings::default();
    settings.bindings.insert(
        "workspace-prev-h".to_owned(),
        crate::settings::BindingSetting {
            state: crate::settings::BindingState::Rebind,
            chord: Some("Win+Ctrl+U".to_owned()),
        },
    );
    let mut m = bound_settings(&settings);
    SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    ctrl_down(&mut m);
    assert_eq!(history_op(&mut m, 0x55), WorkspaceHistoryOp::Prev);
    m.set_bindings(crate::snapkey::ChordBindings::default());
    match SnapClassify::push(&mut m, 0x55, false, true, false).expect("repeat") {
        Classified::WorkspaceHistory(intent) => assert!(intent.consumed && !intent.announce),
        other => panic!("expected swallowed repeat, got {other:?}"),
    }
    match SnapClassify::push(&mut m, 0x55, true, true, false).expect("up") {
        Classified::WorkspaceHistory(intent) => assert!(intent.consumed),
        other => panic!("expected up, got {other:?}"),
    }
    assert_eq!(SnapClassify::push(&mut m, 0x55, false, true, false), None);
    // Row disabled mid-hold gates dispatch but keeps the pair.
    let mut m = bound();
    SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    ctrl_down(&mut m);
    assert_eq!(history_op(&mut m, VK_H), WorkspaceHistoryOp::Prev);
    let mut disabled = crate::settings::Settings::default();
    disabled.bindings.insert(
        "workspace-prev-h".to_owned(),
        crate::settings::BindingSetting {
            state: crate::settings::BindingState::Disabled,
            chord: None,
        },
    );
    m.set_bindings(crate::settings::build_bindings(&disabled));
    match SnapClassify::push(&mut m, VK_H, false, true, false).expect("repeat") {
        Classified::WorkspaceHistory(intent) => assert!(intent.consumed && !intent.announce),
        other => panic!("expected swallowed repeat, got {other:?}"),
    }
    match SnapClassify::push(&mut m, VK_H, true, true, false).expect("up") {
        Classified::WorkspaceHistory(intent) => assert!(intent.consumed),
        other => panic!("expected up, got {other:?}"),
    }
}

#[test]
fn history_arms_mask_and_survives_saturation() {
    // A consumed history chord arms the Start-menu mask; saturation drops
    // only queued evidence while the verdict still swallows.
    use super::{SnapQueue, classify_and_queue, win_up_mask_reserve};
    let mut m = bound();
    let mut q = SnapQueue::new();
    SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    ctrl_down(&mut m);
    let down = SnapClassify::push(&mut m, VK_TAB, false, true, false).expect("down");
    assert!(down.consumed() && down.announce());
    assert!(win_up_mask_reserve(
        &mut m,
        &mut q,
        VK_LWIN,
        true,
        std::time::Instant::now()
    ));
    match q.pop_front().expect("mask") {
        super::QueuedSnapEvent::Mask(mask) => {
            assert_eq!(
                mask.trigger,
                MaskTrigger::WorkspaceHistory {
                    op: WorkspaceHistoryOp::Previous
                }
            )
        }
        other => panic!("expected mask, got {other:?}"),
    }
    // Queue/mask routing: history classifies and queues with announce.
    let mut m = bound();
    let mut q = SnapQueue::new();
    let tick = std::time::Instant::now();
    assert_eq!(
        classify_and_queue(&mut m, &mut q, VK_LWIN, false, None, false, tick, true),
        None
    );
    assert_eq!(
        classify_and_queue(&mut m, &mut q, VK_CONTROL, false, None, false, tick, true),
        None
    );
    assert_eq!(
        classify_and_queue(&mut m, &mut q, VK_J, false, None, false, tick, true),
        Some(true)
    );
    match q.pop_front().expect("history") {
        super::QueuedSnapEvent::WorkspaceHistory(queued) => {
            assert_eq!(queued.op, WorkspaceHistoryOp::Next);
            assert!(queued.consumed && queued.announce);
        }
        other => panic!("expected history, got {other:?}"),
    }
}

#[test]
fn history_cross_arm_holds_never_collide() {
    // Win+H (focus) and Win+Ctrl+H (history-prev) share VK_H across
    // separate slots: both hold independently, release in any order.
    let mut m = bound();
    SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    match SnapClassify::push(&mut m, VK_H, false, true, false).expect("focus") {
        Classified::Snap(intent) => assert!(intent.consumed),
        other => panic!("expected focus, got {other:?}"),
    }
    ctrl_down(&mut m);
    // Same physical H is already pinned to focus: this is the owner's
    // repeat (swallowed, no dispatch flip into history).
    match SnapClassify::push(&mut m, VK_H, false, true, false).expect("repeat") {
        Classified::Snap(intent) => assert!(intent.consumed && !intent.announce),
        other => panic!("expected pinned focus repeat, got {other:?}"),
    }
    ctrl_up(&mut m);
    match SnapClassify::push(&mut m, VK_H, true, true, false).expect("up") {
        Classified::Snap(intent) => assert!(intent.consumed),
        other => panic!("expected focus up, got {other:?}"),
    }
    // Fresh history after the focus hold closed.
    ctrl_down(&mut m);
    assert_eq!(history_op(&mut m, VK_H), WorkspaceHistoryOp::Prev);
}

#[test]
fn alias_default_resize_holds_stay_distinct() {
    // Default Win+Alt+H and Win+Alt+Left both grow left through distinct
    // physical hold slots: holding both dispatches both downs, and each
    // key-up closes only its own pair.
    let mut m = bound();
    SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    SnapClassify::push(&mut m, VK_MENU, false, true, false);
    for vk in [VK_H, VK_LEFT] {
        match SnapClassify::push(&mut m, vk, false, true, false).expect("resize down") {
            Classified::Resize(intent) => {
                assert!(intent.consumed && intent.announce, "{intent:?}");
                assert_eq!(intent.direction, Direction::Left);
            }
            other => panic!("expected resize, got {other:?}"),
        }
    }
    for vk in [VK_H, VK_LEFT] {
        match SnapClassify::push(&mut m, vk, true, true, false).expect("resize up") {
            Classified::Resize(intent) => assert!(intent.consumed && !intent.announce),
            other => panic!("expected resize up, got {other:?}"),
        }
    }
}

#[test]
fn rebound_resize_shares_canonical_slot_and_collides() {
    // resize-out-left rebound to Win+Alt+U pins the canonical H slot.
    // A concurrent Win+Alt+Shift+H (resize-shrink-left default, also
    // pinning H) is a consumed refusal, never an owner repeat; ups close
    // their own pairs.
    let mut settings = crate::settings::Settings::default();
    settings.bindings.insert(
        "resize-out-left".to_owned(),
        crate::settings::BindingSetting {
            state: crate::settings::BindingState::Rebind,
            chord: Some("Win+Alt+U".to_owned()),
        },
    );
    assert!(crate::settings::validate_settings(&settings).is_ok());
    let mut m = bound_settings(&settings);
    SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    SnapClassify::push(&mut m, VK_MENU, false, true, false);
    match SnapClassify::push(&mut m, 0x55, false, true, false).expect("grow down") {
        Classified::Resize(intent) => assert!(intent.consumed && intent.announce),
        other => panic!("expected grow, got {other:?}"),
    }
    SnapClassify::push(&mut m, VK_SHIFT, false, true, false);
    match SnapClassify::push(&mut m, VK_H, false, true, false).expect("collider") {
        Classified::Resize(intent) => assert!(intent.consumed && !intent.announce),
        other => panic!("expected consumed refusal, got {other:?}"),
    }
    match SnapClassify::push(&mut m, VK_H, false, true, false).expect("collider repeat") {
        Classified::Resize(intent) => assert!(intent.consumed && !intent.announce),
        other => panic!("expected swallowed collider repeat, got {other:?}"),
    }
    match SnapClassify::push(&mut m, VK_H, true, true, false).expect("collider up") {
        Classified::Resize(intent) => assert!(intent.consumed),
        other => panic!("expected collider up, got {other:?}"),
    }
    match SnapClassify::push(&mut m, 0x55, true, true, false).expect("grow up") {
        Classified::Resize(intent) => assert!(intent.consumed),
        other => panic!("expected grow up, got {other:?}"),
    }
}

#[test]
fn rebound_stay_digit_collides_with_held_send_digit() {
    // Win+Shift+1 holds the send slot for digit 1; a stay rebind pinned
    // to the same digit slot (Win+Ctrl+Shift+U) refuses consumed instead
    // of flipping the held send into a stay.
    const VK_U: u32 = 0x55;
    let mut settings = crate::settings::Settings::default();
    settings.bindings.insert(
        "stay-workspace-1".to_owned(),
        crate::settings::BindingSetting {
            state: crate::settings::BindingState::Rebind,
            chord: Some("Win+Ctrl+Shift+U".to_owned()),
        },
    );
    assert!(crate::settings::validate_settings(&settings).is_ok());
    let mut m = bound_settings(&settings);
    let digit1 = VK_0 + 1;
    SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    SnapClassify::push(&mut m, VK_SHIFT, false, true, false);
    match SnapClassify::push(&mut m, digit1, false, true, false).expect("send down") {
        Classified::Workspace(intent) => {
            assert!(intent.consumed && intent.announce);
            assert_eq!(intent.op, WorkspaceOp::Send);
        }
        other => panic!("expected send, got {other:?}"),
    }
    ctrl_down(&mut m);
    match SnapClassify::push(&mut m, VK_U, false, true, false).expect("collider") {
        Classified::Workspace(intent) => assert!(intent.consumed && !intent.announce),
        other => panic!("expected consumed refusal, got {other:?}"),
    }
    match SnapClassify::push(&mut m, VK_U, true, true, false).expect("collider up") {
        Classified::Workspace(intent) => assert!(intent.consumed),
        other => panic!("expected collider up, got {other:?}"),
    }
    ctrl_up(&mut m);
    match SnapClassify::push(&mut m, digit1, true, true, false).expect("send up") {
        Classified::Workspace(intent) => assert!(intent.consumed),
        other => panic!("expected send up, got {other:?}"),
    }
}

#[test]
fn win_l_runtime_opt_in_survives_rebuilt_bindings() {
    // The Win+L route is always compiled; the runtime opt-in (merged
    // CLI/persisted policy) fences it. Rebuilding bindings from raw
    // persisted settings (opt-in off) never drops a CLI opt-in.
    let mut opted = SnapClassify::new(KeyboardConfig {
        takeover: true,
        allow_win_l: true,
    });
    opted.set_bindings(crate::settings::build_bindings(
        &crate::settings::Settings::default(),
    ));
    SnapClassify::push(&mut opted, VK_LWIN, false, true, false);
    match SnapClassify::push(&mut opted, VK_L, false, true, false).expect("win l") {
        Classified::Snap(intent) => assert!(intent.consumed && intent.announce),
        other => panic!("expected focus right, got {other:?}"),
    }
    assert!(SnapClassify::push(&mut opted, VK_L, true, true, false).is_some());
    let mut fenced = bound();
    SnapClassify::push(&mut fenced, VK_LWIN, false, true, false);
    assert_eq!(
        SnapClassify::push(&mut fenced, VK_L, false, true, false),
        None
    );
    assert_eq!(
        SnapClassify::push(&mut fenced, VK_L, true, true, false),
        None
    );
}

/// Classifier whose only route sits on physical `VK_L` under `mask` with
/// the Win+L opt-in off, isolating the runtime fence from the compiled
/// catalog (which routes modified `L` chords to other arms). The fence
/// must key on the plain chord alone: no Shift, Ctrl, or Alt held.
fn win_l_fence_classifier(mask: ModifierMask) -> SnapClassify {
    let mut bindings = ChordBindings::new();
    bindings.insert(
        (mask, VK_L),
        BindingRoute {
            action: ActionId::FocusRight,
            hold_slot: VK_L,
        },
    );
    let mut m = SnapClassify::new(KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    });
    m.set_bindings(bindings);
    m
}

fn assert_win_l_down_dispatches(m: &mut SnapClassify) {
    match SnapClassify::push(m, VK_L, false, true, false).expect("win l down") {
        Classified::Snap(intent) => assert!(intent.consumed && intent.announce),
        other => panic!("expected focus right, got {other:?}"),
    }
    match SnapClassify::push(m, VK_L, true, true, false).expect("win l up") {
        Classified::Snap(intent) => assert!(intent.consumed),
        other => panic!("expected consumed focus-right up, got {other:?}"),
    }
}

#[test]
fn win_l_plain_chord_still_fenced_without_opt_in() {
    let mut m = win_l_fence_classifier(ModifierMask {
        primary: true,
        ctrl: false,
        alt: false,
        shift: false,
    });
    SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    assert_eq!(SnapClassify::push(&mut m, VK_L, false, true, false), None);
    assert_eq!(SnapClassify::push(&mut m, VK_L, true, true, false), None);
}

#[test]
fn win_l_shift_chord_is_not_fenced_without_opt_in() {
    let mut m = win_l_fence_classifier(ModifierMask {
        primary: true,
        ctrl: false,
        alt: false,
        shift: true,
    });
    SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    SnapClassify::push(&mut m, VK_SHIFT, false, true, false);
    assert_win_l_down_dispatches(&mut m);
}

#[test]
fn win_l_ctrl_chord_is_not_fenced_without_opt_in() {
    let mut m = win_l_fence_classifier(ModifierMask {
        primary: true,
        ctrl: true,
        alt: false,
        shift: false,
    });
    SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    ctrl_down(&mut m);
    assert_win_l_down_dispatches(&mut m);
}

#[test]
fn win_l_alt_chord_is_not_fenced_without_opt_in() {
    let mut m = win_l_fence_classifier(ModifierMask {
        primary: true,
        ctrl: false,
        alt: true,
        shift: false,
    });
    SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    SnapClassify::push(&mut m, VK_MENU, false, true, false);
    assert_win_l_down_dispatches(&mut m);
}
