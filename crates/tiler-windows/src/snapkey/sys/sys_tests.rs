#![forbid(unsafe_code)]
use super::*;
use crate::input_handoff::{global_esc_clock, global_esc_edge};
use std::sync::atomic::Ordering;

fn fresh_state() {
    let config = KeyboardConfig {
        takeover: true,
        allow_win_l: false,
    };
    test_ensure_state(config);
    apply_live_config(
        config,
        &std::sync::Arc::new(crate::settings::build_bindings(
            &crate::settings::Settings::default(),
        )),
    );
}

#[test]
fn keyless_timing_covers_every_trace_on_event_without_recording_keys() {
    // Production path (real trampoline + policy, no hooks): with trace
    // off, naked keys pass through and no timing sample is taken. With
    // trace on, EVERY trampoline invocation joins the keyless
    // aggregate exactly once (timed in the ffi trampoline through
    // `CallNextHookEx`) — naked WASD/Space down+up and an injected
    // ordinary key here, an untracked Win-up passthrough below —
    // while verdicts stay pass-through (chain preserved) and the
    // privacy-gated entries keep recording nothing for the
    // naked/injected ordinary keys. Non-`HC_ACTION` early forwarding
    // coverage lives in the ffi trampoline tests.
    fresh_state();
    const W: u32 = 0x57;
    const A: u32 = 0x41;
    const S: u32 = 0x53;
    const D: u32 = 0x44;
    const SPACE: u32 = 0x20;
    assert_ne!(test_drive_llproc(W, 0x11, 0, 0), 1);
    assert_eq!(callback_duration_summary().count, 0);

    set_callback_diag_enabled(true);
    for vk in [W, A, S, D, SPACE] {
        assert_ne!(
            test_drive_llproc(vk, 0x11, 0, 0),
            1,
            "naked down vk={vk:#x}"
        );
        assert_ne!(
            test_drive_llproc(vk, 0x11, LLKHF_UP, 0),
            1,
            "naked up vk={vk:#x}"
        );
    }
    assert_ne!(test_drive_llproc(SPACE, 0x39, LLKHF_INJECTED, 0), 1);
    let summary = callback_duration_summary();
    assert_eq!(summary.count, 11);
    assert_eq!(summary.saturated, 0);
    assert!(summary.p99_us <= summary.max_us);
    // Published cumulative bands: bounded by count, non-decreasing.
    assert!(summary.bands.iter().all(|b| *b <= summary.count));
    assert!(summary.bands.windows(2).all(|w| w[0] <= w[1]));
    // Privacy for existing entries is unchanged: naked and injected
    // ordinary keys are non-candidates — no entries, no filtered bump.
    assert!(drain_callback_diag().is_empty());
    assert_eq!(callback_diag_filtered(), 0);

    // Untracked Win-up always passes through (no mask reserve fires, so
    // no real `SendInput`), still joins the aggregate, and still earns
    // its closed-vocabulary entry exactly as before.
    assert_ne!(test_drive_llproc(super::super::VK_LWIN, 0, LLKHF_UP, 0), 1);
    let summary = callback_duration_summary();
    assert_eq!(summary.count, 12);
    let diags = drain_callback_diag();
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].reason, CallbackReason::WinUpPass);

    // Trace off again: passthrough unchanged, sampling stops.
    set_callback_diag_enabled(false);
    assert_ne!(test_drive_llproc(W, 0x11, 0, 0), 1);
    assert_eq!(callback_duration_summary().count, 12);
    test_clear_state();
}

#[test]
fn own_e8_reentry_passes_through_with_no_state_change() {
    // The mask `SendInput` pair reenters this callback on the same
    // thread as injected E8 with `dwExtraInfo` 0: product filters ALL
    // injected, so the reentry passes through with no borrow held,
    // no queue push, no sequence bump, and no panic.
    fresh_state();
    let tls_before = SNAP.with(|s| {
        s.borrow()
            .as_ref()
            .map(|st| (st.queue.len(), st.queue.dropped, st.esc_seq))
            .unwrap_or((0, 0, 0))
    });
    test_drive_llproc(super::super::VK_MASK, 0, LLKHF_INJECTED, 0);
    test_drive_llproc(super::super::VK_MASK, 0, LLKHF_INJECTED | LLKHF_UP, 0);
    // Thread-local state untouched (process-global clocks are shared
    // with parallel tests, so only TLS effects assert exactly here).
    let tls_after = SNAP.with(|s| {
        s.borrow()
            .as_ref()
            .map(|st| (st.queue.len(), st.queue.dropped, st.esc_seq))
            .unwrap_or((0, 0, 0))
    });
    assert_eq!(tls_before, tls_after);
    // The reentry is trace-visible (closed E8 vocabulary) but never
    // classifier state: enabling trace records exactly the two
    // filtered summaries and nothing else.
    SNAP.with(|s| {
        if let Some(st) = s.borrow_mut().as_mut() {
            st.cb_diag_enabled = true;
        }
    });
    test_drive_llproc(super::super::VK_MASK, 0, LLKHF_INJECTED, 0);
    let diags = drain_callback_diag();
    assert_eq!(diags.len(), 1);
    assert_eq!(diags[0].reason, CallbackReason::InjectedFiltered);
    assert!(!diags[0].consumed);
    test_clear_state();
}

#[test]
fn physical_esc_sets_edge_and_bumps_clock() {
    // Serial guard: the global edge assertions race a concurrent
    // pump `ClearEsc` apply (which stores false).
    let _guard = crate::input_handoff::fence_test_serial();
    fresh_state();
    let esc_before = global_esc_clock().load();
    test_drive_llproc(super::super::VK_ESCAPE, 1, 0, 0);
    let edge = SNAP.with(|s| s.borrow().as_ref().map(|st| st.esc_edge).unwrap_or(false));
    assert!(edge);
    assert!(global_esc_clock().load() >= esc_before.wrapping_add(1));
    assert!(global_esc_edge().load(Ordering::SeqCst));
    test_clear_state();
}

#[test]
fn injected_esc_sets_no_edge() {
    // Synthetic Esc (injected, like a `SendInput` cancel): never a
    // command, never the native edge, passes through untouched.
    // Serial guard: same global-edge race as the physical Esc test above.
    let _guard = crate::input_handoff::fence_test_serial();
    fresh_state();
    test_drive_llproc(super::super::VK_ESCAPE, 1, LLKHF_INJECTED, 0);
    let (edge, esc_seq_delta) = SNAP.with(|s| {
        s.borrow()
            .as_ref()
            .map(|st| (st.esc_edge, st.esc_seq))
            .unwrap_or((true, 1))
    });
    assert!(!edge);
    assert_eq!(esc_seq_delta, 0);
    test_clear_state();
}

#[test]
fn untracked_win_up_passes_without_mask_send() {
    // A Win-up with no tracked hold reserves nothing, sends nothing
    // (no real `SendInput`), and always passes through.
    fresh_state();
    let (sends_before, _) = mask_send_stats();
    test_drive_llproc(super::super::VK_LWIN, 0, LLKHF_UP, 0);
    let (sends_after, _) = mask_send_stats();
    assert_eq!(sends_before, sends_after);
    test_clear_state();
}

#[test]
fn publication_fence_refuses_fresh_chord_through_real_callback() {
    // Real policy through the test-drive seam: while the fence is
    // pending (policy published, pump not yet applied) a fresh chord
    // passes through instead of consuming under stale policy; after
    // the pump applies, fresh chords consume, and a consumed hold
    // rides its stored verdict (repeat, paired Up, mask obligation)
    // across a later fence window. No `SendInput` here: Win-up is
    // never driven (the mask reserve is asserted directly).
    use crate::input_handoff::{
        fence_test_allocate, fence_test_serial, keyboard_fresh_gate, note_policy_applied,
        note_policy_published,
    };
    let _guard = fence_test_serial();
    let base = fence_test_allocate();
    fresh_state();
    SNAP.with(|s| {
        if let Some(st) = s.borrow_mut().as_mut() {
            st.active = true;
        }
    });
    test_drive_llproc(super::super::VK_LWIN, 0, 0, 0);
    assert!(SNAP.with(|s| { s.borrow().as_ref().is_some_and(|st| st.machine.win_held()) }));
    // Fence pending: the fresh H down passes through the real
    // callback (never swallowed under stale policy).
    note_policy_published(base + 1);
    assert!(!keyboard_fresh_gate(true));
    let verdict = test_drive_llproc(super::super::VK_H, 0, 0, 0);
    assert_ne!(verdict, 1);
    assert!(SNAP.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|st| st.machine.key_is_down(super::super::VK_H))
    }));
    // Pump applies: a new fresh chord consumes through the callback.
    note_policy_applied(base + 1);
    assert!(keyboard_fresh_gate(true));
    let verdict = test_drive_llproc(super::super::VK_J, 0, 0, 0);
    assert_eq!(verdict, 1);
    // A newer policy publishes mid-hold: the repeat still rides the
    // stored consumed verdict, the mask obligation survives, and the
    // paired Up stays swallowed; the passed H pair still closes
    // passing (never stolen).
    note_policy_published(base + 2);
    assert!(!keyboard_fresh_gate(true));
    let verdict = test_drive_llproc(super::super::VK_J, 0, 0, 0);
    assert_eq!(verdict, 1);
    let mask_armed = SNAP.with(|s| {
        let mut borrow = s.borrow_mut();
        let st = borrow.as_mut().expect("hook state");
        super::super::win_up_mask_reserve(
            &mut st.machine,
            &mut st.queue,
            super::super::VK_LWIN,
            true,
            std::time::Instant::now(),
        )
    });
    assert!(mask_armed);
    let verdict = test_drive_llproc(super::super::VK_J, 0, LLKHF_UP, 0);
    assert_eq!(verdict, 1);
    let verdict = test_drive_llproc(super::super::VK_H, 0, LLKHF_UP, 0);
    assert_ne!(verdict, 1);
    note_policy_applied(base + 2);
    assert!(keyboard_fresh_gate(true));
    test_clear_state();
}

#[test]
fn product_never_accepts_injected() {
    // Actual production dispatch (real trampoline + `handle_key_event` +
    // classifier, no hooks, no `SendInput`): every injected event passes
    // through untouched for any `dwExtraInfo`, including the formerly
    // accepted marker value, and never tracks state or queues an
    // intent. Chord/modifier VKs only here (never a Win-up, which is the
    // mask-send path). The same physical sequence right after proves the
    // rejection above is the injection filter, not a dead gate.
    // Serial guard: the physical-consume contrast reads the shared
    // publication fence (`keyboard_fresh_gate`), which the fence test
    // mutates under the same guard.
    let _guard = crate::input_handoff::fence_test_serial();
    fresh_state();
    SNAP.with(|s| {
        if let Some(st) = s.borrow_mut().as_mut() {
            st.active = true;
        }
    });
    for extra in [0, 0x544C52_50524F4F46, 0x1234] {
        let verdict = test_drive_llproc(super::super::VK_LWIN, 0, LLKHF_INJECTED, extra);
        assert_ne!(verdict, 1, "injected Win down must pass (extra={extra:#x})");
    }
    assert!(!SNAP.with(|s| { s.borrow().as_ref().is_some_and(|st| st.machine.win_held()) }));
    // Physical Win down tracks state; injected catalog downs still pass
    // untouched (no hold slot, no queued intent) for every extra value.
    test_drive_llproc(super::super::VK_LWIN, 0, 0, 0);
    assert!(SNAP.with(|s| { s.borrow().as_ref().is_some_and(|st| st.machine.win_held()) }));
    for extra in [0, 0x544C52_50524F4F46, 0x1234] {
        let verdict = test_drive_llproc(super::super::VK_H, 0, LLKHF_INJECTED, extra);
        assert_ne!(verdict, 1, "injected H down must pass (extra={extra:#x})");
    }
    let (h_down, queued) = SNAP.with(|s| {
        s.borrow().as_ref().map_or((true, 1), |st| {
            (st.machine.key_is_down(super::super::VK_H), st.queue.len())
        })
    });
    assert!(!h_down);
    assert_eq!(queued, 0);
    // The identical physical chord consumes and queues exactly one intent.
    let verdict = test_drive_llproc(super::super::VK_H, 0, 0, 0);
    assert_eq!(verdict, 1);
    let queued = SNAP.with(|s| s.borrow().as_ref().map_or(0, |st| st.queue.len()));
    assert_eq!(queued, 1);
    test_clear_state();
}
