#![forbid(unsafe_code)]
use super::{KeyboardConfig, SnapOp, VK_LWIN};

fn enabled() -> KeyboardConfig {
    KeyboardConfig {
        takeover: true,
        allow_win_l: true,
    }
}

/// Classifier with the default catalog compiled in (see tests_history).
fn bound() -> super::SnapClassify {
    let mut m = super::SnapClassify::new(enabled());
    m.set_bindings(crate::settings::build_bindings(
        &crate::settings::Settings::default(),
    ));
    m
}

#[test]
fn preheld_shift_selects_move_on_fresh_down() {
    // Preheld Shift (held before install, tracked state clear) binds from
    // the async sample so the fresh down resolves move, not focus.
    let mut m = bound();
    super::SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    assert!(!m.tracked_modifiers().2);
    m.sync_shift_from_async(true);
    let down = super::SnapClassify::push(&mut m, super::VK_H, false, true, false)
        .and_then(|ev| match ev {
            super::Classified::Snap(intent) => Some(intent),
            _ => None,
        })
        .expect("fresh down");
    assert_eq!(down.op, SnapOp::Move);
    assert!(down.consumed);
}

#[test]
fn missed_shift_up_resolves_focus_on_fresh_down() {
    // Missed Shift-up (tracked held, physical released) syncs back so a
    // fresh down resolves focus, not a stale move.
    let mut m = bound();
    super::SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    super::SnapClassify::push(&mut m, super::VK_SHIFT, false, true, false);
    assert!(m.tracked_modifiers().2);
    m.sync_shift_from_async(false);
    let down = super::SnapClassify::push(&mut m, super::VK_H, false, true, false)
        .and_then(|ev| match ev {
            super::Classified::Snap(intent) => Some(intent),
            _ => None,
        })
        .expect("fresh down");
    assert_eq!(down.op, SnapOp::Focus);
}

#[test]
fn armed_hold_keeps_down_time_op_across_sync() {
    // Syncing Shift mid-hold never flips the armed op: repeats and the
    // paired up ride the pinned down-time op.
    let mut m = bound();
    super::SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    let down = super::SnapClassify::push(&mut m, super::VK_H, false, true, false)
        .and_then(|ev| match ev {
            super::Classified::Snap(intent) => Some(intent),
            _ => None,
        })
        .expect("fresh down");
    assert_eq!(down.op, SnapOp::Focus);
    m.sync_shift_from_async(true);
    let repeat = super::SnapClassify::push(&mut m, super::VK_H, false, true, false)
        .and_then(|ev| match ev {
            super::Classified::Snap(intent) => Some(intent),
            _ => None,
        })
        .expect("repeat");
    assert_eq!(repeat.op, SnapOp::Focus);
    assert!(repeat.consumed);
    assert!(
        !repeat.announce,
        "shift-flipped repeat swallows without dispatch"
    );
    let up = super::SnapClassify::push(&mut m, super::VK_H, true, true, false)
        .and_then(|ev| match ev {
            super::Classified::Snap(intent) => Some(intent),
            _ => None,
        })
        .expect("paired up");
    assert_eq!(up.op, SnapOp::Focus);
    assert!(up.consumed);
}

#[test]
fn discard_carried_forgets_holds_keeps_config_and_counts() {
    // Landmark discard: a consumed chord held across the discontinuity
    // forgets its modifier levels, hold slots, and pins — the paired
    // key-up passes through with no intent — while config (enabled,
    // bindings) and aggregate counters survive, and a fresh chord
    // dispatches normally afterwards.
    let mut m = bound();
    super::SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    let down = super::SnapClassify::push(&mut m, super::VK_H, false, true, false)
        .and_then(|ev| match ev {
            super::Classified::Snap(intent) => Some(intent),
            _ => None,
        })
        .expect("fresh down");
    assert!(down.consumed);
    let counts_before: u32 = m.counts.iter().map(|c| c.down).sum();
    assert!(counts_before > 0);

    m.discard_carried();
    assert_eq!(m.tracked_modifiers(), (false, false, false));
    assert!(!m.win_held());
    assert!(m.enabled, "takeover policy survives the discard");
    assert!(
        m.is_owned_physical(super::VK_H),
        "bindings survive the discard"
    );
    let counts_after: u32 = m.counts.iter().map(|c| c.down).sum();
    assert_eq!(counts_after, counts_before, "counters survive the discard");

    // The pre-landmark paired ups pass through: no intent, no mask owed.
    assert!(
        super::SnapClassify::push(&mut m, super::VK_H, true, true, false).is_none(),
        "discarded hold's up must not dispatch"
    );
    assert!(!m.mask_pending, "no Start-menu mask is owed after discard");

    // A fresh chord after the landmark dispatches normally.
    super::SnapClassify::push(&mut m, VK_LWIN, false, true, false);
    let fresh = super::SnapClassify::push(&mut m, super::VK_H, false, true, false)
        .and_then(|ev| match ev {
            super::Classified::Snap(intent) => Some(intent),
            _ => None,
        })
        .expect("fresh down after discard");
    assert!(fresh.consumed);
}
