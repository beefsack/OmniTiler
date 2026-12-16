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

// Recorder trampoline tests: real llhook trampoline + production
// callback, no hooks, no `SendInput`, no real desktop focus. The
// foreground pid / async levels / layout are thread-local fakes at
// the native edges only; the global lease is armed under the same
// serial guard the fence tests use, and every test retires it.

fn recorder_setup() -> (u32, std::num::NonZeroU64, u64) {
    // Client pid used by the fakes (never a real process).
    const CLIENT_PID: u32 = 0xC11E37;
    fresh_state();
    SNAP.with(|s| {
        if let Some(st) = s.borrow_mut().as_mut() {
            st.active = true;
        }
    });
    let lease_id = std::num::NonZeroU64::new(0x1EC_001).expect("nonzero lease id");
    let generation = super::super::recorder_lease()
        .arm(
            CLIENT_PID,
            lease_id,
            10_000,
            super::super::recorder_now_ms(),
        )
        .expect("arm recorder lease");
    test_set_foreground_pid(CLIENT_PID);
    crate::ffi::test_set_async_levels(false, false, false);
    crate::ffi::test_set_foreground_layout(0x0409_0009_0000_1234);
    (CLIENT_PID, lease_id, generation)
}

fn recorder_teardown() {
    let _ = release_recorder();
    test_clear_foreground_pid();
    crate::ffi::test_clear_input_fakes();
    test_clear_state();
}

fn queued_events() -> Vec<super::super::QueuedSnapEvent> {
    SNAP.with(|s| {
        let mut borrow = s.borrow_mut();
        let Some(st) = borrow.as_mut() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        while let Some(ev) = st.queue.pop_front() {
            out.push(ev);
        }
        out
    })
}

#[test]
fn recorder_relays_bound_chord_suppresses_tiling_and_pairs() {
    // Real trampoline: Win+H while armed in the verified foreground
    // deposits exactly one full-width raw key, queues NO tiling
    // intent, claims the recorded mask, and swallows repeat/up.
    let _guard = crate::input_handoff::fence_test_serial();
    crate::ffi::ensure_recorder_wake();
    let (_pid, _lease_id, generation) = recorder_setup();
    test_drive_llproc(super::super::VK_LWIN, 0, 0, 0);
    let verdict = test_drive_llproc(super::super::VK_H, 0x23, LLKHF_EXTENDED, 0);
    assert_eq!(verdict, 1, "bound chord consumed for recording");
    assert!(
        queued_events().is_empty(),
        "no tiling intent while capture applies"
    );
    assert!(test_mask_pending());
    let trigger = SNAP.with(|s| s.borrow().as_ref().and_then(|st| st.machine.mask_trigger));
    assert_eq!(
        trigger,
        Some(super::super::MaskTrigger::Recorded {
            key: super::super::VK_H
        })
    );
    // Repeat + paired up ride swallowed, still no tiling dispatch.
    assert_eq!(test_drive_llproc(super::super::VK_H, 0x23, 0, 0), 1);
    assert!(queued_events().is_empty());
    assert_eq!(test_drive_llproc(super::super::VK_H, 0x23, LLKHF_UP, 0), 1);
    // Delivery: take claims the slot (retained until finished);
    // fields are full width.
    let claim = take_recorded_key().expect("deposited key");
    let tgen = claim.generation();
    let key = *claim.key();
    assert_eq!(tgen, generation);
    assert_eq!(key.vk_code, super::super::VK_H);
    assert_eq!(key.scan_code, 0x23);
    assert!(key.extended);
    assert!(key.modifiers_super);
    assert_eq!(
        key.layout, 0x0409_0009_0000_1234,
        "full-width HKL preserved"
    );
    assert!(
        take_recorded_key().is_none(),
        "live claim retains the slot (no second delivery)"
    );
    finish_recorded_claim(claim);
    assert!(
        take_recorded_key().is_none(),
        "slot empty after claim finish"
    );
    assert!(delivery_still_valid(generation));
    recorder_teardown();
}

#[test]
fn recorder_occupied_suppresses_newer_and_keeps_first() {
    // While the single slot is occupied the newer chord is not
    // relayed, still never dispatches tiling, and keeps the
    // classifier's own mask trigger (no in-slot down, no recorded
    // claim); its paired up closes swallowed. Retirement on
    // delivery frees the slot for the next chord.
    let _guard = crate::input_handoff::fence_test_serial();
    let (_pid, _lease_id, generation) = recorder_setup();
    test_drive_llproc(super::super::VK_LWIN, 0, 0, 0);
    assert_eq!(test_drive_llproc(super::super::VK_H, 0x23, 0, 0), 1);
    // J fresh down while H's key is still outstanding.
    assert_eq!(test_drive_llproc(super::super::VK_J, 0x24, 0, 0), 1);
    assert!(
        queued_events().is_empty(),
        "occupied chord never dispatches tiling"
    );
    let trigger = SNAP.with(|s| s.borrow().as_ref().and_then(|st| st.machine.mask_trigger));
    assert!(
        !matches!(trigger, Some(super::super::MaskTrigger::Recorded { .. })),
        "occupying chord must not claim the recorded mask, got {trigger:?}"
    );
    assert_eq!(test_drive_llproc(super::super::VK_J, 0x24, LLKHF_UP, 0), 1);
    assert_eq!(test_drive_llproc(super::super::VK_H, 0x23, LLKHF_UP, 0), 1);
    let claim = take_recorded_key().expect("first chord kept");
    assert_eq!(claim.generation(), generation);
    assert_eq!(claim.key().vk_code, super::super::VK_H);
    // While the claim is alive the slot stays occupied: a blocked
    // pipe write cannot accumulate a second pending chord behind it.
    assert!(
        take_recorded_key().is_none(),
        "claimed slot cannot re-deliver"
    );
    // After delivery retirement a fresh chord relays again.
    finish_recorded_claim(claim);
    assert_eq!(test_drive_llproc(super::super::VK_J, 0x24, 0, 0), 1);
    let claim2 = take_recorded_key().expect("next chord after retirement");
    assert_eq!(claim2.key().vk_code, super::super::VK_J);
    finish_recorded_claim(claim2);
    assert_eq!(test_drive_llproc(super::super::VK_J, 0x24, LLKHF_UP, 0), 1);
    recorder_teardown();
}

#[test]
fn recorder_old_generation_hold_never_dispatches_after_focus_switch() {
    // A consumed hold opened under lease generation g, then the
    // lease is released/re-armed (g+1) and focus moves away mid-hold:
    // repeats/up still close swallowed — no tiling intent is ever
    // queued for the old hold — and only a fresh press under the new
    // lease records.
    let _guard = crate::input_handoff::fence_test_serial();
    let (pid, lease_id, generation) = recorder_setup();
    test_drive_llproc(super::super::VK_LWIN, 0, 0, 0);
    assert_eq!(test_drive_llproc(super::super::VK_H, 0x23, 0, 0), 1);
    let first = take_recorded_key().expect("first key");
    assert_eq!(first.key().vk_code, super::super::VK_H);
    finish_recorded_claim(first);
    // Re-arm under a new generation (release bumps, arm bumps) and
    // move the fake foreground away mid-hold.
    assert!(super::super::recorder_lease().release(lease_id).is_ok());
    let lease2 = std::num::NonZeroU64::new(0x1EC_002).expect("nonzero");
    let generation2 = super::super::recorder_lease()
        .arm(pid, lease2, 10_000, super::super::recorder_now_ms())
        .expect("re-arm");
    assert!(generation2 > generation);
    test_set_foreground_pid(pid.wrapping_add(1));
    // Old-generation repeat rides swallowed, queues nothing.
    assert_eq!(test_drive_llproc(super::super::VK_H, 0x23, 0, 0), 1);
    assert!(
        queued_events().is_empty(),
        "old hold must never dispatch as tiling"
    );
    assert_eq!(test_drive_llproc(super::super::VK_H, 0x23, LLKHF_UP, 0), 1);
    assert!(queued_events().is_empty());
    // Fresh press back in the verified foreground records anew.
    test_set_foreground_pid(pid);
    assert_eq!(test_drive_llproc(super::super::VK_H, 0x23, 0, 0), 1);
    let fresh = take_recorded_key().expect("fresh key under new lease");
    assert_eq!(fresh.generation(), generation2);
    assert_eq!(fresh.key().vk_code, super::super::VK_H);
    finish_recorded_claim(fresh);
    assert_eq!(test_drive_llproc(super::super::VK_H, 0x23, LLKHF_UP, 0), 1);
    recorder_teardown();
}

#[test]
fn recorder_landmark_discard_does_not_swallow_the_next_fresh_press() {
    let _guard = crate::input_handoff::fence_test_serial();
    let (_pid, lease_id, generation) = recorder_setup();
    test_drive_llproc(super::super::VK_LWIN, 0, 0, 0);
    assert_eq!(test_drive_llproc(super::super::VK_H, 0x23, 0, 0), 1);
    assert!(release_recorder_if_current(lease_id, generation));
    discard_carried_state(); // The paired up happened away from this desktop.
    SNAP.with(|s| s.borrow_mut().as_mut().unwrap().active = true);

    test_drive_llproc(super::super::VK_LWIN, 0, 0, 0);
    assert_eq!(test_drive_llproc(super::super::VK_H, 0x23, 0, 0), 1);
    assert_eq!(queued_events().len(), 1, "fresh chord reaches tiling");
    assert!(take_recorded_key().is_none());
    recorder_teardown();
}

#[test]
fn recorder_held_repeat_cannot_remove_another_intent_from_a_full_queue() {
    use super::super::{VK_H, VK_J, VK_LWIN};

    let _guard = crate::input_handoff::fence_test_serial();
    let (pid, _, _) = recorder_setup();
    test_drive_llproc(VK_LWIN, 0, 0, 0);
    assert_eq!(test_drive_llproc(VK_H, 0x23, 0, 0), 1);
    test_set_foreground_pid(pid + 1);
    assert_eq!(test_drive_llproc(VK_J, 0x24, 0, 0), 1);
    let capacity = SNAP.with(|s| {
        let mut borrow = s.borrow_mut();
        let queue = &mut borrow.as_mut().unwrap().queue;
        let unrelated = queue.pop_front().expect("unrelated tiling intent");
        while !queue.is_full() {
            assert!(queue.push(unrelated.clone()));
        }
        queue.len()
    });

    assert_eq!(test_drive_llproc(VK_H, 0x23, 0, 0), 1);
    assert_eq!(
        queued_events().len(),
        capacity,
        "all earlier tiling intents survive"
    );
    recorder_teardown();
}

#[test]
fn recorder_secure_gate_lock_and_unbound_stay_native() {
    // Ctrl+Alt chord, unshifted Win+L, and an unbound physical key
    // while capture applies: pass-through verdicts (never consumed
    // for recording), nothing deposited, nothing queued as tiling.
    let _guard = crate::input_handoff::fence_test_serial();
    recorder_setup();
    test_drive_llproc(super::super::VK_LWIN, 0, 0, 0);
    // Secure gate: tracked Ctrl (async fake follows) + Alt arrive
    // before the chord so classification sees the combination.
    test_drive_llproc(super::super::VK_LCONTROL, 0x1D, 0, 0);
    test_drive_llproc(super::super::VK_LMENU, 0x38, 0, 0);
    crate::ffi::test_set_async_levels(true, true, false);
    let secure = test_drive_llproc(super::super::VK_H, 0x23, 0, 0);
    assert_ne!(secure, 1, "Ctrl+Alt chord must stay native");
    assert!(!SNAP.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|st| st.machine.key_is_down(super::super::VK_H))
    }));
    assert!(take_recorded_key().is_none());
    test_drive_llproc(super::super::VK_LMENU, 0x38, LLKHF_UP, 0);
    test_drive_llproc(super::super::VK_LCONTROL, 0x1D, LLKHF_UP, 0);
    crate::ffi::test_set_async_levels(false, false, false);
    // Lock chord: unshifted Win+L passes natively (never consumed).
    let lock = test_drive_llproc(super::super::VK_L, 0x26, 0, 0);
    assert_ne!(lock, 1, "Win+L must stay native");
    assert!(!SNAP.with(|s| {
        s.borrow()
            .as_ref()
            .is_some_and(|st| st.machine.key_is_down(super::super::VK_L))
    }));
    assert!(take_recorded_key().is_none());
    // The lock chord's paired up passes natively too (the down never
    // opened a hold), and an unbound non-catalog key (VK_F9: no route,
    // no classifier hold) stays native with nothing deposited.
    assert_ne!(test_drive_llproc(super::super::VK_L, 0x26, LLKHF_UP, 0), 1);
    let f9 = test_drive_llproc(0x78, 0x43, 0, 0);
    assert_ne!(
        f9, 1,
        "unbound chord must stay native (manual entry fallback)"
    );
    assert!(take_recorded_key().is_none());
    assert!(queued_events().is_empty());
    recorder_teardown();
}

#[test]
fn recorder_delivery_wake_and_exact_generation_release() {
    // Off-hook wake: the deposit signals the stable event handle and
    // `wait_for_recorded_key` returns the key without polling. The
    // exact-generation release on delivery/write loss retires only
    // that generation — a successor lease armed afterwards survives.
    let _guard = crate::input_handoff::fence_test_serial();
    crate::ffi::ensure_recorder_wake();
    let handle = record_delivery_wake_handle();
    assert_ne!(handle, 0, "wake event created at install");
    let (pid, lease_id, generation) = recorder_setup();
    test_drive_llproc(super::super::VK_LWIN, 0, 0, 0);
    assert_eq!(test_drive_llproc(super::super::VK_H, 0x23, 0, 0), 1);
    assert_eq!(test_drive_llproc(super::super::VK_H, 0x23, LLKHF_UP, 0), 1);
    let woken = wait_for_recorded_key(1_000).expect("woken delivery");
    assert_eq!(woken.generation(), generation);
    assert_eq!(woken.key().vk_code, super::super::VK_H);
    assert!(take_recorded_key().is_none(), "live claim retains the slot");
    finish_recorded_claim(woken);
    // Write-loss path: release the exact (lease, generation) taken.
    assert!(release_recorder_if_current(lease_id, generation));
    assert_eq!(super::super::recorder_lease().snapshot().lease_id(), None);
    // Arm a successor; a stale write-loss release for the old
    // generation must not clear it.
    let lease2 = std::num::NonZeroU64::new(0x1EC_003).expect("nonzero");
    let generation2 = super::super::recorder_lease()
        .arm(pid, lease2, 10_000, super::super::recorder_now_ms())
        .expect("successor arm");
    assert!(!release_recorder_if_current(lease_id, generation));
    assert!(
        super::super::recorder_lease()
            .snapshot()
            .live_at(super::super::recorder_now_ms())
    );
    assert_eq!(
        super::super::recorder_lease().snapshot().generation,
        generation2
    );
    assert!(release_recorder_if_current(lease2, generation2));
    recorder_teardown();
}

#[test]
fn recorder_retires_on_release_disconnect_and_capture_pause_end() {
    // Every lease end retires the outstanding slot key: explicit
    // release (capture-pause end), `release_any` (the connection-drop
    // glue's call), and arm-over-expired all leave the slot empty.
    let _guard = crate::input_handoff::fence_test_serial();
    let (_pid, lease_id, _generation) = recorder_setup();
    test_drive_llproc(super::super::VK_LWIN, 0, 0, 0);
    assert_eq!(test_drive_llproc(super::super::VK_H, 0x23, 0, 0), 1);
    assert_eq!(test_drive_llproc(super::super::VK_H, 0x23, LLKHF_UP, 0), 1);
    assert!(super::super::recorder_lease().has_outstanding());
    // Capture-pause end via named release.
    super::super::recorder_lease()
        .release(lease_id)
        .expect("release");
    assert!(!super::super::recorder_lease().has_outstanding());
    assert!(take_recorded_key().is_none());
    // Re-arm and deposit again; connection drop retires via
    // `release_any` + the sys wrapper.
    let lease_drop = std::num::NonZeroU64::new(0x1EC_004).expect("nonzero");
    super::super::recorder_lease()
        .arm(_pid, lease_drop, 10_000, super::super::recorder_now_ms())
        .expect("re-arm");
    test_drive_llproc(super::super::VK_LWIN, 0, 0, 0);
    assert_eq!(test_drive_llproc(super::super::VK_H, 0x23, 0, 0), 1);
    assert_eq!(test_drive_llproc(super::super::VK_H, 0x23, LLKHF_UP, 0), 1);
    assert!(super::super::recorder_lease().has_outstanding());
    assert!(
        release_recorder(),
        "disconnect release clears the armed lease"
    );
    assert!(!super::super::recorder_lease().has_outstanding());
    assert!(take_recorded_key().is_none());
    recorder_teardown();
}

#[test]
fn recorder_translation_uses_full_width_captured_scalars() {
    // Off-hook translation receives the captured full-width scan/VK/
    // extended/layout verbatim (fake at the native edge records its
    // args); the dead-key `None` omits `base_char` exactly as before.
    let _guard = crate::input_handoff::fence_test_serial();
    recorder_setup();
    test_drive_llproc(super::super::VK_LWIN, 0, 0, 0);
    // Extended key with a scan code above 255: nothing truncates.
    let scan: u32 = 0x1234_5678;
    assert_eq!(
        test_drive_llproc(super::super::VK_H, scan, LLKHF_EXTENDED, 0),
        1
    );
    assert_eq!(test_drive_llproc(super::super::VK_H, scan, LLKHF_UP, 0), 1);
    let wide_claim = take_recorded_key().expect("wide key");
    let key = *wide_claim.key();
    finish_recorded_claim(wide_claim);
    assert_eq!(key.scan_code, scan);
    assert_eq!(key.layout, 0x0409_0009_0000_1234);
    crate::ffi::test_set_translate(Some('h'));
    let typed = super::super::translate_raw_key(key, |raw| {
        crate::ffi::translate_key_base_char(
            raw.vk_code,
            raw.scan_code,
            raw.extended,
            raw.modifiers_super,
            raw.modifiers_ctrl,
            raw.modifiers_alt,
            raw.modifiers_shift,
            raw.layout,
        )
    });
    assert_eq!(typed.base_char, Some('h'));
    assert_eq!(
        crate::ffi::test_translate_args(),
        Some((super::super::VK_H, scan, true, 0x0409_0009_0000_1234))
    );
    assert_eq!(typed.scan_code, scan);
    crate::ffi::test_set_translate(None);
    let dead = super::super::translate_raw_key(key, |raw| {
        crate::ffi::translate_key_base_char(
            raw.vk_code,
            raw.scan_code,
            raw.extended,
            raw.modifiers_super,
            raw.modifiers_ctrl,
            raw.modifiers_alt,
            raw.modifiers_shift,
            raw.layout,
        )
    });
    assert_eq!(dead.base_char, None);
    recorder_teardown();
}
