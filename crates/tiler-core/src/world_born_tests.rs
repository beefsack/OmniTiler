//! Commandless born maximize-clear lifecycle regressions (N6):
//! WorldEngine-owned born-maximized / born-fullscreen / fixed-size gates
//! integrated from the shared stateless [`crate::window_policy`]
//! predicates, settled commandlessly through the existing `clear_operation`
//! desire and raw [`ClearAttempt`](crate::world_report::ClearAttempt) lane.
//!
//! Every test drives the retained born lifecycle through
//! [`crate::world_engine::WorldEngine`]. Shared report builders live in
//! [`crate::world_v4_support_tests`]; facts below mirror captured-shape
//! host data (maximized rows ride `fitExcluded`, fixed rows ride fixed
//! hints plus `fixedAuto`).

use crate::boundary::CoreCommand;
use crate::directional::{OutputId, WindowId};
use crate::geometry::Rect;
use crate::size_hints::WindowSizeHints;
use crate::world_engine::{RetainedFloat, RetainedTransfer, WorldEngine, WorldOutcome};
use crate::world_report::{
    CommandRejectKind, CommandResult, FrameSetter, HoldReason, ScopeAuthority, ScreenReport,
    StateAttempt, StateProperty, TransferKind, TransferTarget, WindowFact, WorldCommand,
    WorldReportV4,
};
use crate::world_v4_support_tests::{accepted, fact, float_fact, report, report_full, screen};

fn clear_attempt(
    rev_token: &str,
    window: &str,
    setter: FrameSetter,
    pre: Option<bool>,
    post: Option<bool>,
) -> StateAttempt {
    StateAttempt {
        window: WindowId(window.to_owned()),
        property: StateProperty::Maximized,
        target: false,
        revision: rev_token.parse::<u64>().unwrap_or(999_999),
        disposition: setter,
        pre,
        post,
        attempt_ms: 7,
    }
}

fn report_clears(
    request_seq: u64,
    observation_seq: u64,
    screens: Vec<ScreenReport>,
    windows: Vec<WindowFact>,
    focused: &str,
    clears: Vec<StateAttempt>,
) -> WorldReportV4 {
    let mut report = report_full(
        request_seq,
        observation_seq,
        screens,
        windows,
        Vec::new(),
        focused,
        None,
        None,
    );
    report.state_attempts = clears;
    report
}

fn born_maximized(window: &str, output: &str, x: i32) -> WindowFact {
    WindowFact {
        maximized: Some(true),
        ..fact(window, output, x)
    }
}

fn born_fullscreen(window: &str, output: &str, x: i32) -> WindowFact {
    WindowFact {
        fullscreen: Some(true),
        ..fact(window, output, x)
    }
}

fn fixed_hints() -> WindowSizeHints {
    WindowSizeHints {
        min_w: Some(400),
        min_h: Some(300),
        max_w: Some(400),
        max_h: Some(300),
    }
}

fn fixed_maximized(window: &str, output: &str, x: i32) -> WindowFact {
    WindowFact {
        maximized: Some(true),
        hints: Some(fixed_hints()),
        ..fact(window, output, x)
    }
}

fn desire_op(reply: &crate::world_report::WorldReplyV4, window: &str) -> Option<String> {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .and_then(|row| {
            row.state.iter().find(|t| {
                t.property == StateProperty::Maximized
                    && !t.value
                    && t.automatic_clear
                    && t.authority == ScopeAuthority::Controlled
            })
        })
        .map(|_| reply.state_revision.to_string())
}

fn set_born_policy(
    engine: &mut WorldEngine,
    revision: u64,
    policy: crate::born_maximized::BornMaximized,
) {
    engine
        .apply_test_settings(
            revision,
            vec![(
                "bornMaximized".to_owned(),
                crate::connection::RawSettingValue::String(policy.as_wire_str().to_owned()),
            )],
        )
        .expect("settings accepted");
}

fn born_clear_engine() -> WorldEngine {
    let capabilities = crate::connection::HostCapabilities {
        birth_clear: true,
        // Fixtures carry native sticky and maximize facts; the born lane
        // under test is the native route.
        native_sticky: true,
        maximize: true,
        ..Default::default()
    };
    WorldEngine::new_test_bound_with_capabilities("gen-1", "adapter-1", capabilities)
        .expect("generation")
}

/// Fresh birth-clear engine that has already completed its empty startup
/// baseline report, so the next report represents post-startup arrivals.
fn born_clear_engine_post_startup() -> WorldEngine {
    let mut engine = born_clear_engine();
    accepted(
        &mut engine,
        &report(0, 0, vec![screen("out-a", 0)], Vec::new(), None, None),
    );
    engine
}

#[test]
fn commandless_birth_mints_and_publishes_clear() {
    // A tiled-first born maximized window binds commandlessly and the
    // reply carries the one-shot `clear_operation` desire. No command
    // ran: the binding id comes from the core born serial.
    let mut engine = born_clear_engine_post_startup();
    let reply = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1);
    let op = engine
        .tx(|tx| tx.born_operation_for(&WindowId("win-born".to_owned())))
        .expect("born binds");
    assert!(op.starts_with("op-born-"), "commandless id, got {op}");
    assert_eq!(
        desire_op(&reply, "win-born").as_deref(),
        Some(reply.state_revision.to_string().as_str())
    );
}

#[test]
fn disabled_birth_never_mints_or_publishes() {
    // Default-disabled pin: a tiled-first maximized birth mints nothing,
    // tracks nothing, and publishes no desire when the capability is off.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = report(
        1,
        1,
        vec![screen("out-a", 0)],
        vec![born_maximized("win-born", "out-a", 100)],
        None,
        None,
    );
    let reply = accepted(&mut engine, &first);
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "disabled mints nothing"
    );
    assert_eq!(
        engine.tx(|tx| tx.born_tracked_count()),
        0,
        "disabled tracks no lifetime marks"
    );
    assert_eq!(desire_op(&reply, "win-born"), None);
}

#[test]
fn disabled_fullscreen_birth_and_exit_never_bind() {
    // Default-disabled pin: a fullscreen birth holds nothing and its exit
    // to maximized binds no held-exit lane while the capability is off.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = report(
        1,
        1,
        vec![screen("out-a", 0)],
        vec![born_fullscreen("win-fs", "out-a", 100)],
        None,
        None,
    );
    let reply = accepted(&mut engine, &first);
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "disabled holds nothing"
    );
    assert_eq!(desire_op(&reply, "win-fs"), None);
    let exit = report(
        2,
        2,
        vec![screen("out-a", 0)],
        vec![born_maximized("win-fs", "out-a", 100)],
        None,
        None,
    );
    let reply = accepted(&mut engine, &exit);
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "disabled exit binds nothing"
    );
    assert_eq!(desire_op(&reply, "win-fs"), None);
}

#[test]
fn disabled_deferred_conditions_mint_nothing() {
    // Default-disabled pin: deferred conditions (incomplete-inventory gap,
    // gesture barrier) mint nothing while the capability is off, and
    // publish no desire either way. v4 has no paused ingress slot
    // (world-contract.md:1221 removes `paused`; world_publish_v4.rs passes
    // born_paused=false), so only the gap/gesture deferred lanes remain.
    for name in ["gap", "gesture"] {
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        let mut deferred = report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        );
        match name {
            "gap" => deferred.inventory_complete = false,
            "gesture" => deferred.gesture_barrier = true,
            _ => unreachable!(),
        }
        let reply = accepted(&mut engine, &deferred);
        assert_eq!(
            engine.tx(|tx| tx.born_retained_len()),
            0,
            "{name}: disabled mints nothing"
        );
        assert_eq!(desire_op(&reply, "win-born"), None, "{name}: no desire");
    }
}

#[test]
fn rehandshake_without_birth_clear_drops_old_binding() {
    // Capabilities are immutable per connection. A fresh adapter lifetime
    // without birth-clear starts with no retained token and cannot mint one.
    let mut engine = born_clear_engine_post_startup();
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1);
    assert!(desire_op(&first, "win-born").is_some());
    let handshake = engine.handshake(&crate::connection::HandshakeRequest {
        adapter: "adapter-1".to_owned(),
        request: "test-rebind".to_owned(),
        application_identity: crate::connection::ApplicationIdentity {
            app_id: None,
            executable: None,
            process_id: None,
        },
        capabilities: crate::connection::HostCapabilities::without_native_identity(),
    });
    let generation = handshake.generation.expect("re-handshake generation");
    engine
        .handle_settings(&crate::connection::SettingsRequest {
            adapter: "adapter-1".to_owned(),
            generation: generation.clone(),
            request: "test-rebind-settings".to_owned(),
            revision: 0,
            values: vec![(
                "mode".to_owned(),
                crate::connection::RawSettingValue::String("per-output-local".to_owned()),
            )],
        })
        .expect("initial settings accepted");
    let mut off = report(
        1,
        1,
        vec![screen("out-a", 0)],
        vec![born_maximized("win-born", "out-a", 100)],
        None,
        None,
    );
    off.core_generation = generation;
    let reply = accepted(&mut engine, &off);
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "opt-out drops the binding"
    );
    assert_eq!(desire_op(&reply, "win-born"), None);
}

#[test]
fn disabled_explicit_directional_clear_unaffected() {
    // The capability gates only the automatic birth lane: an explicit
    // directional clear (move-maximize-clear) still binds and publishes
    // with the capability off.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let maximized = || WindowFact {
        maximized: Some(true),
        transient: Some(true),
        ..fact("win-max", "out-a", 100)
    };
    let first = report(
        1,
        1,
        vec![screen("out-a", 0)],
        vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
        None,
        None,
    );
    accepted(&mut engine, &first);
    let commanded = report_full(
        2,
        2,
        vec![screen("out-a", 0)],
        vec![maximized(), float_fact("win-target", "out-a", 300, 100)],
        Vec::new(),
        "win-max",
        Some(13),
        Some(WorldCommand::MoveDirectional {
            window: crate::directional::WindowSubject::Window(WindowId("win-max".to_owned())),
            direction: crate::directional::Direction::Right,
            same_axis: crate::directional::SameAxisMove::default(),
        }),
    );
    let reply = accepted(&mut engine, &commanded);
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "no automatic birth beside"
    );
    assert!(
        engine
            .world
            .settlement
            .retained_states
            .get(&(WindowId("win-max".to_owned()), StateProperty::Maximized))
            .is_some_and(|b| matches!(
                b.clear_meta(),
                Some(crate::world_state::ClearProvenance::Directional(m)) if m.operation_id == "op-13"
            ))
    );
    assert_eq!(
        desire_op(&reply, "win-max").as_deref(),
        Some(reply.state_revision.to_string().as_str()),
        "directional clear still publishes while disabled"
    );
}

#[test]
fn accepted_attempt_plus_unmaximized_proves_and_retires() {
    // The spent operation never re-actuates: a correlated accepted
    // attempt plus complete readable unmaximized facts retires the
    // binding, and the next report carries no desire and mints nothing.
    let mut engine = born_clear_engine_post_startup();
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    let op = desire_op(&first, "win-born").expect("desire rides");
    let cleared = WindowFact {
        maximized: Some(false),
        ..fact("win-born", "out-a", 100)
    };
    let second = accepted(
        &mut engine,
        &report_clears(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![cleared.clone()],
            "",
            vec![clear_attempt(
                &op,
                "win-born",
                FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    assert_eq!(desire_op(&second, "win-born"), None);
    // A further report never re-mints for the same lifetime: the attempt
    // set holds at most once.
    let third = accepted(
        &mut engine,
        &report(3, 3, vec![screen("out-a", 0)], vec![cleared], None, None),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    assert_eq!(desire_op(&third, "win-born"), None);
}

#[test]
fn external_clear_without_attempt_abandons() {
    // Unmaximized facts with no correlated attempt name newer external
    // input, not our clear: the binding abandons with no continuation
    // and never re-mints.
    let mut engine = born_clear_engine_post_startup();
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1);
    let cleared = WindowFact {
        maximized: Some(false),
        ..fact("win-born", "out-a", 100)
    };
    accepted(
        &mut engine,
        &report(2, 2, vec![screen("out-a", 0)], vec![cleared], None, None),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
}

#[test]
fn proven_refusal_retires_and_never_retries() {
    // An explicit refusal with an unchanged readable maximized preimage
    // proves refusal: the binding retires and later maximized reports
    // never re-mint.
    let mut engine = born_clear_engine_post_startup();
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    let op = desire_op(&first, "win-born").expect("desire rides");
    let second = accepted(
        &mut engine,
        &report_clears(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            "",
            vec![clear_attempt(
                &op,
                "win-born",
                FrameSetter::Refused,
                Some(true),
                Some(true),
            )],
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    assert_eq!(desire_op(&second, "win-born"), None);
    let third = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "refused never retries"
    );
    assert_eq!(desire_op(&third, "win-born"), None);
}

#[test]
fn throw_latches_ambiguity_through_unchanged_reads() {
    // A throw may have executed: the binding holds with no retry, and
    // the staged pending attempt survives a later unmaximized read
    // without proving an external clear.
    let mut engine = born_clear_engine_post_startup();
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    let op = desire_op(&first, "win-born").expect("desire rides");
    let second = accepted(
        &mut engine,
        &report_clears(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            "",
            vec![clear_attempt(
                &op,
                "win-born",
                FrameSetter::Threw,
                Some(true),
                None,
            )],
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1, "throw holds");
    assert_eq!(desire_op(&second, "win-born"), None, "spent withholds");
    // Unmaximized facts arrive with no new attempt: the staged throw is
    // ambiguous evidence, never external-clear proof.
    let cleared = WindowFact {
        maximized: Some(false),
        ..fact("win-born", "out-a", 100)
    };
    accepted(
        &mut engine,
        &report(3, 3, vec![screen("out-a", 0)], vec![cleared], None, None),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        1,
        "ambiguity persists"
    );
}

#[test]
fn unreadable_proof_holds_without_spend() {
    // An accepted attempt with an unreadable post latches ambiguity:
    // never success, never retry.
    let mut engine = born_clear_engine_post_startup();
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    let op = desire_op(&first, "win-born").expect("desire rides");
    accepted(
        &mut engine,
        &report_clears(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            "",
            vec![clear_attempt(
                &op,
                "win-born",
                FrameSetter::Accepted,
                Some(true),
                None,
            )],
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1);
}

#[test]
fn async_success_completes_on_later_unmaximized_facts() {
    // Setter acceptance is never synchronous completion: the binding
    // holds while the window still reads maximized, then retires when
    // later readable facts prove the async clear landed.
    let mut engine = born_clear_engine_post_startup();
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    let op = desire_op(&first, "win-born").expect("desire rides");
    accepted(
        &mut engine,
        &report_clears(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            "",
            vec![clear_attempt(
                &op,
                "win-born",
                FrameSetter::Accepted,
                Some(true),
                Some(true),
            )],
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        1,
        "still maximized holds"
    );
    let cleared = WindowFact {
        maximized: Some(false),
        ..fact("win-born", "out-a", 100)
    };
    accepted(
        &mut engine,
        &report(3, 3, vec![screen("out-a", 0)], vec![cleared], None, None),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "later proof retires"
    );
}

#[test]
fn fullscreen_birth_holds_then_exit_clears() {
    // A first-seen fullscreen birth holds slotless with no clear; its
    // first exit to maximized binds the held-exit lane commandlessly.
    let mut engine = born_clear_engine();
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_fullscreen("win-fs", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "held birth never clears"
    );
    assert_eq!(desire_op(&first, "win-fs"), None);
    let second = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-fs", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1, "held exit binds");
    let op = desire_op(&second, "win-fs").expect("held exit desires");
    assert!(
        engine
            .tx(|tx| tx.born_operation_for(&WindowId("win-fs".to_owned())))
            .as_deref()
            .is_some_and(|id| id.starts_with("op-born-"))
    );
    // Proof retires the exit with no re-entry into the held set.
    let cleared = WindowFact {
        maximized: Some(false),
        ..fact("win-fs", "out-a", 100)
    };
    accepted(
        &mut engine,
        &report_clears(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![cleared],
            "",
            vec![clear_attempt(
                &op,
                "win-fs",
                FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
}

#[test]
fn fullscreen_exit_to_plain_consumes_hold_without_clear() {
    // A held birth that exits to plain (non-maximized) ends the hold:
    // a later user maximize is never mistaken for the held exit.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_fullscreen("win-fs", "out-a", 100)],
            None,
            None,
        ),
    );
    let plain = WindowFact {
        ..fact("win-fs", "out-a", 100)
    };
    accepted(
        &mut engine,
        &report(2, 2, vec![screen("out-a", 0)], vec![plain], None, None),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    let third = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-fs", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "consumed hold never re-clears"
    );
    assert_eq!(desire_op(&third, "win-fs"), None);
}

#[test]
fn later_fullscreen_on_admitted_tile_never_enters_held() {
    // A fullscreen that arrives on an already-admitted tile is a managed
    // overlay transition, never a birth: no hold, no clear, and no exit
    // clear when it restores to maximized.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let plain = WindowFact {
        ..fact("win-a", "out-a", 100)
    };
    accepted(
        &mut engine,
        &report(1, 1, vec![screen("out-a", 0)], vec![plain], None, None),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![born_fullscreen("win-a", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "admitted fullscreen never holds"
    );
    let third = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-a", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "admitted restore never clears"
    );
    assert_eq!(desire_op(&third, "win-a"), None);
}

#[test]
fn fixed_size_birth_floats_without_clear() {
    // A fixed-size maximized birth floats beneath its overlay with no
    // clear and no tile slot fight.
    use crate::born_maximized::BornMaximized::{KeepMaximizedOverlay, TileOnLaunch};

    for mode in [TileOnLaunch, KeepMaximizedOverlay] {
        let mut engine = born_clear_engine();
        set_born_policy(&mut engine, 1, mode);
        let reply = accepted(
            &mut engine,
            &report(
                1,
                1,
                vec![screen("out-a", 0)],
                vec![fixed_maximized("win-fixed", "out-a", 100)],
                None,
                None,
            ),
        );
        let row = reply
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-fixed")
            .expect("fixed keeps a row");
        assert!(row.floating, "{mode:?}: fixed floats beneath the overlay");
        assert!(
            !engine.world.layout.is_tiled_window_any(&row.lifetime),
            "{mode:?}: automatic fixed float reserves no tile"
        );
        assert!(!row.state.iter().any(|t| t.automatic_clear));
        assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    }
}

#[test]
fn fixed_fullscreen_exit_skips_clear() {
    // A held fullscreen birth whose exit still carries fixed hints
    // floats automatic with no clear, consuming the hold.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_fullscreen("win-fs", "out-a", 100)],
            None,
            None,
        ),
    );
    let exit = WindowFact {
        maximized: Some(true),
        hints: Some(fixed_hints()),
        ..fact("win-fs", "out-a", 100)
    };
    let second = accepted(
        &mut engine,
        &report(2, 2, vec![screen("out-a", 0)], vec![exit], None, None),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "fixed exit never clears"
    );
    assert_eq!(desire_op(&second, "win-fs"), None);
}

#[test]
fn keep_overlay_skips_born_but_clears_held_exit() {
    // Under `keep-maximized-overlay` a tiled-first born maximized window
    // keeps its overlay with no clear; the held-fullscreen exit lane
    // still clears once. The kept lifetime stays present throughout, so a
    // later flip to tile-on-launch never reclears it.
    let mut engine = born_clear_engine();
    set_born_policy(
        &mut engine,
        1,
        crate::born_maximized::BornMaximized::KeepMaximizedOverlay,
    );
    let first_report = report(
        1,
        1,
        vec![screen("out-a", 0)],
        vec![born_maximized("win-born", "out-a", 100)],
        None,
        None,
    );
    let first = accepted(&mut engine, &first_report);
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "keep mode never clears births"
    );
    assert_eq!(desire_op(&first, "win-born"), None);
    // Held-fullscreen exit still clears under both modes.
    let fs_report = report(
        2,
        2,
        vec![screen("out-a", 0)],
        vec![
            born_maximized("win-born", "out-a", 100),
            born_fullscreen("win-fs", "out-a", 200),
        ],
        None,
        None,
    );
    accepted(&mut engine, &fs_report);
    let exit_report = report(
        3,
        3,
        vec![screen("out-a", 0)],
        vec![
            born_maximized("win-born", "out-a", 100),
            born_maximized("win-fs", "out-a", 200),
        ],
        None,
        None,
    );
    let exit_reply = accepted(&mut engine, &exit_report);
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        1,
        "held exit clears under both modes"
    );
    assert!(desire_op(&exit_reply, "win-fs").is_some());
    assert_eq!(desire_op(&exit_reply, "win-born"), None);
    // A later flip to tile-on-launch never reclears the previously kept
    // lifetime: the keep decision latched at tiled-first evaluation and
    // the lifetime stayed known throughout.
    let flipped = report(
        4,
        4,
        vec![screen("out-a", 0)],
        vec![born_maximized("win-born", "out-a", 100)],
        None,
        None,
    );
    set_born_policy(
        &mut engine,
        2,
        crate::born_maximized::BornMaximized::TileOnLaunch,
    );
    let flipped_reply = accepted(&mut engine, &flipped);
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "kept lifetime never rebinds"
    );
    assert_eq!(desire_op(&flipped_reply, "win-born"), None);
}

#[test]
fn floating_scope_never_clears_and_latches_floating_first() {
    // A maximized birth on a floating workspace keeps its overlay, and a
    // later tiled admission of the same lifetime never clears either.
    let mut engine = born_clear_engine_post_startup();
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1);
    // Flip the workspace to floating via the retained neutral command.
    // The binding abandons on the next observation (settlement runs
    // before command execution in the toggle report itself).
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            Vec::new(),
            "",
            Some(7),
            Some(WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId("ws-1".to_owned()),
                tiled: false,
            }),
        ),
    );
    let after_flip = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "tiling flip abandons"
    );
    assert_eq!(desire_op(&after_flip, "win-born"), None);
    // Re-tile the same lifetime: floating-first latches, no second clear.
    let retiled = accepted(
        &mut engine,
        &report_full(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            Vec::new(),
            "",
            Some(8),
            Some(WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId("ws-1".to_owned()),
                tiled: true,
            }),
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "floating-first never re-clears"
    );
    assert_eq!(desire_op(&retiled, "win-born"), None);
}

#[test]
fn close_prunes_and_replacement_rearms() {
    // An explicit close prunes every born lifetime set, so a replacement
    // lifetime under the same id binds fresh with a new operation id.
    use crate::directional::WindowId as W;
    let mut engine = born_clear_engine_post_startup();
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    let op = desire_op(&first, "win-born").expect("desire rides");
    let mut closed_report = report(2, 2, vec![screen("out-a", 0)], vec![], None, None);
    closed_report.closed = vec![W("win-born".to_owned())];
    accepted(&mut engine, &closed_report);
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    let third = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    let op2 = desire_op(&third, "win-born").expect("replacement re-binds");
    assert_ne!(op, op2, "fresh operation id per lifetime");
}

#[test]
fn minimized_and_unreadable_hold_without_spend() {
    // Minimized and unreadable facts hold the binding with no attempt
    // and no spent mark: a later readable reply retries the desire.
    let mut engine = born_clear_engine_post_startup();
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    let _op = desire_op(&first, "win-born").expect("desire rides");
    let minimized = WindowFact {
        minimized: Some(true),
        ..born_maximized("win-born", "out-a", 100)
    };
    let second = accepted(
        &mut engine,
        &report(2, 2, vec![screen("out-a", 0)], vec![minimized], None, None),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1, "minimized holds");
    assert_eq!(desire_op(&second, "win-born"), None, "minimized withholds");
    let unreadable = WindowFact {
        rect: None,
        ..born_maximized("win-born", "out-a", 100)
    };
    accepted(
        &mut engine,
        &report(3, 3, vec![screen("out-a", 0)], vec![unreadable], None, None),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        1,
        "unreadable holds"
    );
    // The readable retry carries the same operation id: dedup, no second
    // binding.
    let fourth = accepted(
        &mut engine,
        &report(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1);
    assert_eq!(
        desire_op(&fourth, "win-born").as_deref(),
        Some(fourth.state_revision.to_string().as_str())
    );
    assert_eq!(
        engine
            .tx(|tx| tx.born_operation_for(&WindowId("win-born".to_owned())))
            .as_deref(),
        Some("op-born-1")
    );
}

#[test]
fn gap_arrival_decides_immediately() {
    // Establish readiness first. A later inventory gap does not block a
    // birth decision on the still-provable tile scope; settlement and
    // publish hold while gapped, so no write fires before readable proof.
    let mut engine = born_clear_engine();
    accepted(
        &mut engine,
        &report(1, 1, vec![screen("out-a", 0)], vec![], None, None),
    );
    let mut gapped = report(
        2,
        2,
        vec![screen("out-a", 0)],
        vec![born_maximized("win-born", "out-a", 100)],
        None,
        None,
    );
    gapped.inventory_complete = false;
    let reply = accepted(&mut engine, &gapped);
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        1,
        "gap arrival still binds"
    );
    assert!(desire_op(&reply, "win-born").is_some());
    // The binding holds across the gap with no attempt and no spend: the
    // next readable report retries the same desire.
    let mut still_gapped = report(
        3,
        3,
        vec![screen("out-a", 0)],
        vec![born_maximized("win-born", "out-a", 100)],
        None,
        None,
    );
    still_gapped.inventory_complete = false;
    accepted(&mut engine, &still_gapped);
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        1,
        "gap holds without spend"
    );
}

#[test]
fn sticky_birth_never_clears() {
    // Sticky identities keep their overlay: no mint, no retry loop.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let sticky = WindowFact {
        sticky: Some(true),
        ..born_maximized("win-sticky", "out-a", 100)
    };
    let reply = accepted(
        &mut engine,
        &report(1, 1, vec![screen("out-a", 0)], vec![sticky], None, None),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    assert_eq!(desire_op(&reply, "win-sticky"), None);
}

#[test]
fn fullscreen_flip_abandons_into_held_lane() {
    // A fullscreen flip while a born clear is outstanding abandons the
    // born binding and re-arms the held lane for the eventual exit.
    let mut engine = born_clear_engine_post_startup();
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1);
    accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![born_fullscreen("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "fullscreen abandons born"
    );
    let third = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        1,
        "exit re-binds through held lane"
    );
    assert!(desire_op(&third, "win-born").is_some());
}

#[test]
fn distinct_births_dedup_per_window() {
    // Two births on separate outputs bind independently with distinct
    // operation ids; a repeat report mints nothing further. (Two
    // maximized windows sharing one domain hold at engine converge, so
    // the dedup pair rides separate outputs like a real two-display
    // capture.)
    let mut engine = born_clear_engine_post_startup();
    let screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let reply = accepted(
        &mut engine,
        &report(
            1,
            1,
            screens.clone(),
            vec![
                born_maximized("win-a", "out-a", 100),
                born_maximized("win-b", "out-b", 900),
            ],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 2);
    let opa = desire_op(&reply, "win-a").expect("a desires");
    let opb = desire_op(&reply, "win-b").expect("b desires");
    assert_eq!(opa, reply.state_revision.to_string());
    assert_eq!(opb, reply.state_revision.to_string());
    assert_ne!(
        engine.tx(|tx| tx.born_operation_for(&WindowId("win-a".to_owned()))),
        engine.tx(|tx| tx.born_operation_for(&WindowId("win-b".to_owned()))),
    );
    accepted(
        &mut engine,
        &report(
            2,
            2,
            screens,
            vec![
                born_maximized("win-a", "out-a", 100),
                born_maximized("win-b", "out-b", 900),
            ],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        2,
        "no duplicate bindings"
    );
}

#[test]
fn later_maximize_of_admitted_tile_never_mints() {
    // A plain admission followed by a later maximize keeps its overlay:
    // only first-sightings bind, never later transitions of admitted tiles.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let plain = WindowFact {
        ..fact("win-a", "out-a", 100)
    };
    accepted(
        &mut engine,
        &report(1, 1, vec![screen("out-a", 0)], vec![plain], None, None),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    let reply = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-a", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "later maximize never mints"
    );
    assert_eq!(desire_op(&reply, "win-a"), None);
}

#[test]
fn delayed_fixed_transition_abandons_without_retry() {
    // A birth that reads fixed only after minting abandons with no retry:
    // fixed births float beneath their overlay. The first report mints on
    // non-fixed hints; the fixed report retires the binding.
    let mut engine = born_clear_engine_post_startup();
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    let _op = desire_op(&first, "win-born").expect("desire rides");
    assert!(
        engine
            .tx(|tx| tx.born_operation_for(&WindowId("win-born".to_owned())))
            .as_deref()
            .is_some_and(|id| id.starts_with("op-born-"))
    );
    let second = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![fixed_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "delayed fixed abandons"
    );
    assert_eq!(desire_op(&second, "win-born"), None);
    // No retry even if hints unfix later: the resolution latched.
    let third = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "abandoned never retries"
    );
    assert_eq!(desire_op(&third, "win-born"), None);
}

#[test]
fn delayed_unreadable_late_admission_binds() {
    // An unreadable birth (no rect) marks nothing and never mints; the
    // first readable maximized report binds it. Late admission is never
    // defeated by the earlier non-decision.
    let mut engine = born_clear_engine_post_startup();
    let unreadable = WindowFact {
        rect: None,
        ..born_maximized("win-born", "out-a", 100)
    };
    let first = accepted(
        &mut engine,
        &report(1, 1, vec![screen("out-a", 0)], vec![unreadable], None, None),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "unreadable mints nothing"
    );
    assert_eq!(desire_op(&first, "win-born"), None);
    let second = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        1,
        "readable arrival binds late"
    );
    assert!(desire_op(&second, "win-born").is_some());
}

#[test]
fn implicit_departure_restore_is_not_birth() {
    // A sole-window implicit departure retains a minimized slot (D23
    // restore), so a maximized restore is a restore, not a birth: no
    // binding mints. The departure still prunes every born lifetime set
    // (boundedness), and the slot — not stale marks — governs the restore.
    // (Explicit close forgets the slot; replacement re-mint is covered by
    // close_prunes_and_replacement_rearms.)
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let plain = WindowFact {
        ..fact("win-a", "out-a", 100)
    };
    accepted(
        &mut engine,
        &report(1, 1, vec![screen("out-a", 0)], vec![plain], None, None),
    );
    // Implicit departure: complete inventory, window absent, no close.
    accepted(
        &mut engine,
        &report(2, 2, vec![screen("out-a", 0)], vec![], None, None),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_tracked_count()),
        0,
        "departure prunes all marks"
    );
    // Restore maximized: the retained slot proves it is no birth.
    let reply = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-a", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "restore is not a birth"
    );
    assert_eq!(desire_op(&reply, "win-a"), None);
}

#[test]
fn complete_departures_bound_all_born_sets() {
    // Resolved, held and seen lifetimes all prune on complete-inventory
    // departure: born memory stays bounded across churn. Arrivals stagger
    // across reports on the established domain (a fullscreen+plain
    // first-seed mix holds at engine converge, unrelated to born policy).
    // (A returning id re-evaluates against retained slots, covered by
    // implicit_departure_restore_is_not_birth; replacement after explicit
    // close is covered by close_prunes_and_replacement_rearms.)
    let mut engine = born_clear_engine_post_startup();
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-old", "out-a", 100)],
            None,
            None,
        ),
    );
    let op = desire_op(&first, "win-old").expect("old binds");
    // win-old resolves (attempted) while win-hold holds fullscreen on the
    // established domain.
    let cleared = WindowFact {
        maximized: Some(false),
        ..fact("win-old", "out-a", 100)
    };
    accepted(
        &mut engine,
        &report_clears(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![cleared, born_fullscreen("win-hold", "out-a", 200)],
            "",
            vec![clear_attempt(
                &op,
                "win-old",
                FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    // win-seen admits plain on the established domain.
    accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![
                WindowFact {
                    maximized: Some(false),
                    ..fact("win-old", "out-a", 100)
                },
                born_fullscreen("win-hold", "out-a", 200),
                WindowFact {
                    ..fact("win-seen", "out-a", 300)
                },
            ],
            None,
            None,
        ),
    );
    assert!(
        engine.tx(|tx| tx.born_tracked_count()) > 0,
        "departure test needs live marks"
    );
    // All three lifetimes depart implicitly on a complete inventory.
    accepted(
        &mut engine,
        &report(4, 4, vec![screen("out-a", 0)], vec![], None, None),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_tracked_count()),
        0,
        "departure prunes all marks"
    );
}

#[test]
fn same_domain_cohort_clear_admission_parked_b1() {
    // N6 tentative property authority (2026-10-26): two maximized births
    // arriving in the SAME report on one domain bind despite the sweep
    // geometry hold (`Unreadable` overlap). Maximize-clear is a
    // birth-authorized mode transition proven by the windows' own birth
    // facts and the shared `window_policy` gates, not a geometry write;
    // requiring converged geometry deadlocks because maximized frames
    // stay host-controlled until the clear lands. Geometry writes stay
    // held; only the clear token rides, settled solely by fresh native
    // evidence plus the correlated raw attempt. Sequential arrival binds
    // both (see distinct_births_dedup_per_window).
    let mut engine = born_clear_engine_post_startup();
    let reply = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![
                born_maximized("win-a", "out-a", 100),
                born_maximized("win-b", "out-a", 300),
            ],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        2,
        "B1 parked: cohort binds"
    );
    assert!(desire_op(&reply, "win-a").is_some());
    assert!(desire_op(&reply, "win-b").is_some());
}

fn cohort_pair() -> Vec<WindowFact> {
    vec![
        born_maximized("win-a", "out-a", 100),
        born_maximized("win-b", "out-a", 300),
    ]
}

fn cohort_report(request_seq: u64, observation_seq: u64) -> WorldReportV4 {
    report(
        request_seq,
        observation_seq,
        vec![screen("out-a", 0)],
        cohort_pair(),
        None,
        None,
    )
}

#[test]
fn cohort_clear_publishes_held_property_tokens() {
    // The held cohort publishes the clear token on held rows: the KDE
    // actuator consumes `clear_operation` without any frame/member
    // authority, so geometry writes stay held while the property clear
    // proceeds. Both rows carry no allocation and hold both authorities.
    let mut engine = born_clear_engine_post_startup();
    let reply = accepted(&mut engine, &cohort_report(1, 1));
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 2);
    for win in ["win-a", "win-b"] {
        let row = reply
            .windows
            .iter()
            .find(|row| row.lifetime.0 == win)
            .expect("held cohort row");
        assert!(
            row.state
                .iter()
                .any(|t| t.automatic_clear && t.authority == ScopeAuthority::Controlled),
            "{win}: held row still carries the controlled automaticClear target"
        );
        assert_eq!(row.allocation, None, "{win}: no geometry write rides");
        assert!(
            matches!(row.frame_authority, ScopeAuthority::Hold(_)),
            "{win}: frame authority stays held"
        );
        assert!(
            matches!(row.membership_authority, ScopeAuthority::Hold(_)),
            "{win}: membership authority stays held"
        );
    }
    let scope = reply
        .scopes
        .iter()
        .find(|scope| {
            scope
                .scope
                .covers_workspace(&OutputId("out-a".into()), "ws-1")
        })
        .expect("cohort scope row");
    assert_eq!(
        scope.authority,
        ScopeAuthority::Hold(HoldReason::Unreadable),
        "geometry hold is unchanged"
    );
}

#[test]
fn cohort_clear_settles_and_converges_frames() {
    // Full journey: cohort binds under the geometry hold, both clears
    // dispatch, and fresh native evidence (correlated accepted attempts
    // plus readable unmaximized facts) retires both bindings with no
    // re-mint. The converged scope then tiles the proven frames.
    let mut engine = born_clear_engine_post_startup();
    let first = accepted(&mut engine, &cohort_report(1, 1));
    let opa = desire_op(&first, "win-a").expect("a desires");
    let opb = desire_op(&first, "win-b").expect("b desires");
    assert_eq!(opa, first.state_revision.to_string());
    assert_eq!(opb, first.state_revision.to_string());
    assert_ne!(
        engine.tx(|tx| tx.born_operation_for(&WindowId("win-a".to_owned()))),
        engine.tx(|tx| tx.born_operation_for(&WindowId("win-b".to_owned()))),
        "distinct one-shot tokens"
    );
    let cleared_a = WindowFact {
        maximized: Some(false),
        ..fact("win-a", "out-a", 100)
    };
    let cleared_b = WindowFact {
        maximized: Some(false),
        ..fact("win-b", "out-a", 300)
    };
    let second = accepted(
        &mut engine,
        &report_clears(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![cleared_a.clone(), cleared_b.clone()],
            "",
            vec![
                clear_attempt(
                    &opa,
                    "win-a",
                    FrameSetter::Accepted,
                    Some(true),
                    Some(false),
                ),
                clear_attempt(
                    &opb,
                    "win-b",
                    FrameSetter::Accepted,
                    Some(true),
                    Some(false),
                ),
            ],
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "proof retires both"
    );
    assert_eq!(desire_op(&second, "win-a"), None);
    assert_eq!(desire_op(&second, "win-b"), None);
    let scope = second
        .scopes
        .iter()
        .find(|scope| {
            scope
                .scope
                .covers_workspace(&OutputId("out-a".into()), "ws-1")
        })
        .expect("converged scope row");
    assert_eq!(
        scope.authority,
        ScopeAuthority::Controlled,
        "proven frames converge after the clear lands"
    );
    // A further report never re-mints either lifetime: at-most-once holds
    // across the cohort.
    let third = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![cleared_a, cleared_b],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    assert_eq!(desire_op(&third, "win-a"), None);
    assert_eq!(desire_op(&third, "win-b"), None);
}

#[test]
fn cohort_clear_capability_off_mints_nothing() {
    // Capability-off pin: a cohort birth mints nothing and publishes no
    // token while the birth-clear capability is off. v4 has no paused
    // ingress slot (world-contract.md:1221 removes `paused`;
    // world_publish_v4.rs passes born_paused=false), so there is no
    // game-lane born-mint gate to cover.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let reply = accepted(&mut engine, &cohort_report(1, 1));
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "capability-off mints nothing"
    );
    assert_eq!(desire_op(&reply, "win-a"), None);
    assert_eq!(desire_op(&reply, "win-b"), None);
}

#[test]
fn cohort_clear_held_for_gesture() {
    // An active gesture barrier defers birth admission: nothing mints.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut gated = cohort_report(1, 1);
    gated.gesture_barrier = true;
    let reply = accepted(&mut engine, &gated);
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "gesture defers birth"
    );
    assert_eq!(desire_op(&reply, "win-a"), None);
    assert_eq!(desire_op(&reply, "win-b"), None);
}

#[test]
fn cohort_clear_held_for_incomplete_screen() {
    // An incomplete screen capture proves nothing: the staged domain is
    // unreadable, so no binding mints.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut incomplete_screen = screen("out-a", 0);
    incomplete_screen.complete = false;
    let reply = accepted(
        &mut engine,
        &report(1, 1, vec![incomplete_screen], cohort_pair(), None, None),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "incomplete proves nothing"
    );
    assert_eq!(desire_op(&reply, "win-a"), None);
    assert_eq!(desire_op(&reply, "win-b"), None);
}

#[test]
fn cohort_clear_held_for_unknown_host_owned_homing() {
    // Host-owned unknown membership never proves a home: with the
    // capability set and no native receipt, the cohort holds.
    let mut engine = WorldEngine::new_test_host_owned("gen-1", "adapter-1").expect("generation");
    let unknown = cohort_report(1, 1);
    let reply = accepted(&mut engine, &unknown);
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "unknown native homing holds"
    );
    assert_eq!(desire_op(&reply, "win-a"), None);
    assert_eq!(desire_op(&reply, "win-b"), None);
}

#[test]
fn cohort_fullscreen_pair_holds_slotless() {
    // Fullscreen safety wins for the whole cohort: both births hold
    // slotless with no clear, like the single fullscreen birth.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let reply = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![
                born_fullscreen("win-a", "out-a", 100),
                born_fullscreen("win-b", "out-a", 300),
            ],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "fullscreen never clears"
    );
    assert_eq!(desire_op(&reply, "win-a"), None);
    assert_eq!(desire_op(&reply, "win-b"), None);
}

#[test]
fn cohort_keep_mode_skips_born() {
    // Keep-maximized-overlay vetoes the whole cohort birth lane.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    set_born_policy(
        &mut engine,
        1,
        crate::born_maximized::BornMaximized::KeepMaximizedOverlay,
    );
    let kept = cohort_report(1, 1);
    let reply = accepted(&mut engine, &kept);
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "keep mode never clears"
    );
    assert_eq!(desire_op(&reply, "win-a"), None);
    assert_eq!(desire_op(&reply, "win-b"), None);
}

#[test]
fn cohort_fixed_pair_floats_without_clear() {
    // Fixed-size cohort births float beneath their overlay with no clear.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let reply = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![
                fixed_maximized("win-a", "out-a", 100),
                fixed_maximized("win-b", "out-a", 300),
            ],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "fixed never clears"
    );
    assert_eq!(desire_op(&reply, "win-a"), None);
    assert_eq!(desire_op(&reply, "win-b"), None);
    for win in ["win-a", "win-b"] {
        let row = reply
            .windows
            .iter()
            .find(|row| row.lifetime.0 == win)
            .expect("fixed row");
        assert!(row.floating, "{win}: fixed floats beneath the overlay");
    }
}

#[test]
fn cohort_minimized_pair_holds_without_spend() {
    // Minimized cohort facts prove nothing: no binding mints.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let minimized_a = WindowFact {
        minimized: Some(true),
        ..born_maximized("win-a", "out-a", 100)
    };
    let minimized_b = WindowFact {
        minimized: Some(true),
        ..born_maximized("win-b", "out-a", 300)
    };
    let reply = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![minimized_a, minimized_b],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "minimized proves nothing"
    );
    assert_eq!(desire_op(&reply, "win-a"), None);
    assert_eq!(desire_op(&reply, "win-b"), None);
}

#[test]
fn cohort_floating_pair_never_clears() {
    // Floating cohort identities keep their overlay with no clear.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let floating_a = WindowFact {
        transient: Some(true),
        ..born_maximized("win-a", "out-a", 100)
    };
    let floating_b = WindowFact {
        transient: Some(true),
        ..born_maximized("win-b", "out-a", 300)
    };
    let reply = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![floating_a, floating_b],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "floating never clears"
    );
    assert_eq!(desire_op(&reply, "win-a"), None);
    assert_eq!(desire_op(&reply, "win-b"), None);
}

#[test]
fn migration_gap_defers_born_mint_until_complete_inventory() {
    // Migration-gap safety journey: an outstanding workspace migration
    // touching the born window's home holds the birth while the inventory
    // is incomplete (matching the sweep gap fence); the next complete
    // report mints normally. The retained transfer outlives the gap.
    use crate::directional::OutputId;
    let mut engine = born_clear_engine();
    let screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let plain = WindowFact {
        ..fact("win-keep", "out-a", 100)
    };
    let first = accepted(
        &mut engine,
        &report(1, 1, screens.clone(), vec![plain.clone()], None, None),
    );
    let view_a = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("out-a views a workspace");
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            screens.clone(),
            vec![plain.clone()],
            Vec::new(),
            "",
            Some(11),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-a".to_owned()),
                target_output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(view_a),
            }),
        ),
    );
    // Gapped report: born maximized window arrives on the migration target
    // while the transfer is still outstanding. No binding mints.
    let mut gapped = report(
        3,
        3,
        screens.clone(),
        vec![plain.clone(), born_maximized("win-born", "out-b", 900)],
        None,
        None,
    );
    gapped.inventory_complete = false;
    let gap_reply = accepted(&mut engine, &gapped);
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "migration gap defers mint"
    );
    assert_eq!(desire_op(&gap_reply, "win-born"), None);
    // Complete inventory with the same facts mints the outstanding birth:
    // the retained transfer alone never gates a provable report.
    let minted = accepted(
        &mut engine,
        &report(
            4,
            4,
            screens,
            vec![plain, born_maximized("win-born", "out-b", 900)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        1,
        "complete inventory mints"
    );
    assert!(desire_op(&minted, "win-born").is_some());
}

#[test]
fn sticky_flip_abandons_with_no_retry() {
    // A sticky flip ends the automatic clear with no retry: the retained
    // binding abandons on the flip report, publishes no desire there or
    // later, and never re-mints even if the window unstickies while
    // still maximized.
    let mut engine = born_clear_engine_post_startup();
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1);
    let sticky = WindowFact {
        sticky: Some(true),
        ..born_maximized("win-born", "out-a", 100)
    };
    let flipped = accepted(
        &mut engine,
        &report(2, 2, vec![screen("out-a", 0)], vec![sticky], None, None),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "sticky flip abandons"
    );
    assert_eq!(desire_op(&flipped, "win-born"), None);
    let unsticky = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "abandoned sticky never re-mints"
    );
    assert_eq!(desire_op(&unsticky, "win-born"), None);
}

#[test]
fn floating_fact_flip_abandons_and_latches() {
    // A floating-fact flip ends the automatic clear with no retry and
    // latches floating-first: the flip report abandons, and a later
    // return to maximized-tiled facts never re-mints.
    let mut engine = born_clear_engine_post_startup();
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1);
    let floating = WindowFact {
        transient: Some(true),
        window_type: Some(crate::world_report::WindowType::Dialog),
        ..born_maximized("win-born", "out-a", 100)
    };
    let flipped = accepted(
        &mut engine,
        &report(2, 2, vec![screen("out-a", 0)], vec![floating], None, None),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "floating flip abandons"
    );
    assert_eq!(desire_op(&flipped, "win-born"), None);
    let retiled = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "floating-first latch holds, no re-mint"
    );
    assert_eq!(desire_op(&retiled, "win-born"), None);
}

#[test]
fn floating_flip_gapped_withholds_desire_then_abandons() {
    // Gap plus floating flip: settlement holds the binding (never settles
    // from absence), but publish withholds the desire through the
    // per-window reproof. The next complete report abandons, and the
    // spent token never rides.
    let mut engine = born_clear_engine_post_startup();
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    let op = desire_op(&first, "win-born").expect("desire rides");
    let floating = WindowFact {
        transient: Some(true),
        window_type: Some(crate::world_report::WindowType::Dialog),
        ..born_maximized("win-born", "out-a", 100)
    };
    let mut gapped = report(
        2,
        2,
        vec![screen("out-a", 0)],
        vec![floating.clone()],
        None,
        None,
    );
    gapped.inventory_complete = false;
    let held = accepted(&mut engine, &gapped);
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        1,
        "gap holds the binding"
    );
    assert_eq!(
        desire_op(&held, "win-born"),
        None,
        "publish reproof withholds across the flip"
    );
    let abandoned = accepted(
        &mut engine,
        &report(3, 3, vec![screen("out-a", 0)], vec![floating], None, None),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "complete flip abandons"
    );
    assert_eq!(desire_op(&abandoned, "win-born"), None);
    let _ = op;
}

#[test]
fn sticky_flip_gapped_withholds_desire() {
    // Gap plus sticky flip: the binding holds across the gap with no
    // desire, then abandons on the complete report with no retry.
    let mut engine = born_clear_engine_post_startup();
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1);
    let sticky = WindowFact {
        sticky: Some(true),
        ..born_maximized("win-born", "out-a", 100)
    };
    let mut gapped = report(
        2,
        2,
        vec![screen("out-a", 0)],
        vec![sticky.clone()],
        None,
        None,
    );
    gapped.inventory_complete = false;
    let held = accepted(&mut engine, &gapped);
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        1,
        "gap holds the binding"
    );
    assert_eq!(desire_op(&held, "win-born"), None);
    let abandoned = accepted(
        &mut engine,
        &report(3, 3, vec![screen("out-a", 0)], vec![sticky], None, None),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "complete sticky abandons"
    );
    assert_eq!(desire_op(&abandoned, "win-born"), None);
    let retiled = accepted(
        &mut engine,
        &report(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "no re-mint after sticky"
    );
    assert_eq!(desire_op(&retiled, "win-born"), None);
}

#[test]
fn explicit_float_intent_supersedes_birth() {
    // Outstanding session float placement (the state a same-report
    // ToggleFloat commits before publish) supersedes the automatic birth:
    // settlement abandons with no retry, and no desire rides. A
    // ToggleFloat command on a maximized born-pending window refuses at
    // the session (only unflagged members float), so the intent is staged
    // directly here; the command-refusal path is pinned separately below.
    let mut engine = born_clear_engine_post_startup();
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1);
    engine.world.settlement.retained_floats.push(RetainedFloat {
        operation_id: "op-7".to_owned(),
        command_seq: 7,
        window: WindowId("win-born".to_owned()),
        target: Rect {
            x: 600,
            y: 400,
            w: 150,
            h: 120,
        },
        source: None,
        output: OutputId("out-a".to_owned()),
        workspace: "ws-1".to_owned(),
        pending: None,
    });
    let superseded = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "session float intent abandons the birth"
    );
    assert_eq!(desire_op(&superseded, "win-born"), None);
    let later = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0, "no re-actuation");
    assert_eq!(desire_op(&later, "win-born"), None);
}

#[test]
fn toggle_float_on_maximized_birth_refuses_without_clear() {
    // A ToggleFloat command on a maximized born-pending window refuses
    // (the session floats only unflagged members): no float intent is
    // created, ToggleFloat geometry/command semantics are unchanged, and
    // the automatic birth is correctly NOT superseded — the clear must
    // land before any float (clear-then-float coherence). The binding
    // survives the refusal and the desire rides the next report.
    let mut engine = born_clear_engine_post_startup();
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1);
    let target = Rect {
        x: 600,
        y: 400,
        w: 150,
        h: 120,
    };
    match engine.handle_report(
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            Vec::new(),
            "",
            Some(7),
            Some(WorldCommand::Operation(CoreCommand::ToggleFloat {
                window: crate::directional::WindowSubject::Window(crate::directional::WindowId(
                    "win-born".to_owned(),
                )),
                float_rect: Some(target),
            })),
        ),
        &[],
    ) {
        (WorldOutcome::Accepted(_), settlements) => assert_eq!(
            settlements.first().and_then(|s| s.result.clone()),
            Some(CommandResult::Rejected {
                kind: CommandRejectKind::OperationRefused
            }),
            "expected ToggleFloat refusal"
        ),
        (other, _) => panic!("expected ToggleFloat refusal, got {other:?}"),
    }
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        1,
        "refusal keeps the binding"
    );
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "refused command creates no float intent"
    );
    let third = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1);
    assert!(desire_op(&third, "win-born").is_some());
}

#[test]
fn mode_flip_does_not_reclear_retained_lifetime() {
    // A global born-maximized setting flip never reclears or reclassifies
    // a retained lifetime: the outstanding binding keeps its operation id
    // across TileOnLaunch -> KeepMaximizedOverlay -> TileOnLaunch with no
    // second mint.
    let mut engine = born_clear_engine_post_startup();
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    let _op = desire_op(&first, "win-born").expect("desire rides");
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1);
    set_born_policy(
        &mut engine,
        1,
        crate::born_maximized::BornMaximized::KeepMaximizedOverlay,
    );
    let kept = report(
        2,
        2,
        vec![screen("out-a", 0)],
        vec![born_maximized("win-born", "out-a", 100)],
        None,
        None,
    );
    accepted(&mut engine, &kept);
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        1,
        "flip keeps the binding"
    );
    assert_eq!(
        engine
            .tx(|tx| tx.born_operation_for(&WindowId("win-born".to_owned())))
            .as_deref(),
        Some("op-born-1"),
        "flip never re-mints"
    );
    let restored = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1);
    assert_eq!(
        desire_op(&restored, "win-born").as_deref(),
        Some(restored.state_revision.to_string().as_str()),
        "same token resumes, no second clear"
    );
    assert_eq!(
        engine
            .tx(|tx| tx.born_operation_for(&WindowId("win-born".to_owned())))
            .as_deref(),
        Some("op-born-1")
    );
}

#[test]
fn empty_native_free_migration_retires_echoless_born_clear_proceeds() {
    // Native-free originally-empty migration carries zero membership to
    // await, so it retires at the earliest normal publication instead
    // of holding the parent across gaps: the born-clear authority no
    // longer withholds on its account. A memberless retained migration
    // is staged directly; only the born-authority mirror is pinned
    // here.
    use std::collections::BTreeMap;
    let mut engine = born_clear_engine_post_startup();
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1);
    assert!(engine.world.settlement.retained.is_empty());
    engine.world.settlement.retained.push(RetainedTransfer {
        target: TransferTarget {
            operation_id: "op-11".to_owned(),
            kind: TransferKind::Migration,
            target_output: OutputId("out-b".to_owned()),
            target_workspace: "ws-9".to_owned(),
            follow: false,
            held: false,
        },
        policy: false,
        command_seq: None,
        source_output: OutputId("out-a".to_owned()),
        source_workspace: "ws-1".to_owned(),
        members: Vec::new(),
        migration_refill: None,
        migration_parent_op: None,
        migration_initial_empty: true,
        migration_source_index: None,
        migration_source_view: None,
        migration_target_view: None,
        migration_terminal: None,
        migration_selection_rev: None,
        pending_member: None,
        member_predecessors: Vec::new(),
        predecessor_overflowed: false,
        view_predecessors: Vec::new(),
        view_predecessor_overflowed: false,
        pending_members: BTreeMap::new(),
        pending_view: None,
        detached_destination: None,
    });
    let mut gapped = report(
        2,
        2,
        vec![screen("out-a", 0)],
        vec![born_maximized("win-born", "out-a", 100)],
        None,
        None,
    );
    gapped.inventory_complete = false;
    let held = accepted(&mut engine, &gapped);
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        1,
        "gap holds the binding"
    );
    assert_eq!(
        desire_op(&held, "win-born").as_deref(),
        Some(held.state_revision.to_string().as_str()),
        "empty native-free migration retires echoless, token proceeds"
    );
    assert_eq!(
        engine
            .tx(|tx| tx.born_operation_for(&WindowId("win-born".to_owned())))
            .as_deref(),
        Some("op-born-1")
    );
    engine.world.settlement.retained.clear();
    let recovered = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1);
    assert!(desire_op(&recovered, "win-born").is_some());
}

#[test]
fn retained_maximized_slot_keeps_controlled_reservation() {
    // Retained maximized slots (a later maximize of an admitted tile)
    // keep their controlled reservation: no born binding mints, the row
    // keeps its allocation with controlled authorities, and no clear
    // token rides. This guards the pre-clear cohort hold (which holds
    // only homes with an outstanding born binding) against blanketing
    // retained slots or keep-maximized reservations.
    let mut engine = born_clear_engine();
    let plain = WindowFact {
        ..fact("win-keep", "out-a", 100)
    };
    accepted(
        &mut engine,
        &report(1, 1, vec![screen("out-a", 0)], vec![plain], None, None),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    let reply = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-keep", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "retained slot never mints"
    );
    assert_eq!(desire_op(&reply, "win-keep"), None);
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-keep")
        .expect("retained slot row");
    assert!(
        row.allocation.is_some(),
        "retained slot keeps its allocation"
    );
    assert_eq!(
        row.frame_authority,
        ScopeAuthority::Controlled,
        "retained slot stays controlled"
    );
    assert_eq!(
        row.membership_authority,
        ScopeAuthority::Controlled,
        "retained slot keeps membership"
    );
    let scope = reply
        .scopes
        .iter()
        .find(|scope| {
            scope
                .scope
                .covers_workspace(&OutputId("out-a".to_owned()), "ws-1")
        })
        .expect("retained scope row");
    assert_eq!(
        scope.authority,
        ScopeAuthority::Controlled,
        "retained scope stays controlled"
    );
}

#[test]
fn default_startup_maximized_keeps_overlay_with_reserved_slot() {
    let mut engine = born_clear_engine();
    let reply = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-start", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.born_retained_len()),
        0,
        "startup maximized survivor never mints a born clear"
    );
    assert_eq!(desire_op(&reply, "win-start"), None);
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-start")
        .expect("startup survivor row");
    assert!(
        row.allocation.is_some(),
        "startup maximized survivor reserves a tile slot"
    );
    assert_eq!(row.frame_authority, ScopeAuthority::Controlled);
    assert_eq!(row.membership_authority, ScopeAuthority::Controlled);
}

#[test]
fn later_born_after_startup_clears_once_then_tiles() {
    let mut engine = born_clear_engine();
    let startup = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-start", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(desire_op(&startup, "win-start"), None);
    let later = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![
                born_maximized("win-start", "out-a", 100),
                born_maximized("win-later", "out-a", 200),
            ],
            None,
            None,
        ),
    );
    assert_eq!(desire_op(&later, "win-start"), None);
    let op = desire_op(&later, "win-later").expect("later born window clears once");
    assert!(
        engine
            .tx(|tx| tx.born_operation_for(&WindowId("win-later".to_owned())))
            .as_deref()
            .is_some_and(|id| id.starts_with("op-born-"))
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 1);
    let cleared = accepted(
        &mut engine,
        &report_clears(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![
                born_maximized("win-start", "out-a", 100),
                fact("win-later", "out-a", 200),
            ],
            "",
            vec![clear_attempt(
                &op,
                "win-later",
                FrameSetter::Accepted,
                Some(true),
                Some(false),
            )],
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    assert_eq!(desire_op(&cleared, "win-later"), None);
    let later_row = cleared
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-later")
        .expect("later born tiled row");
    assert!(later_row.allocation.is_some());
    assert_eq!(later_row.frame_authority, ScopeAuthority::Controlled);
}

#[test]
fn keep_maximized_overlay_unchanged_startup_and_later() {
    let mut engine = born_clear_engine();
    set_born_policy(
        &mut engine,
        2,
        crate::born_maximized::BornMaximized::KeepMaximizedOverlay,
    );
    let startup = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-start", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(desire_op(&startup, "win-start"), None);
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    let later = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![
                born_maximized("win-start", "out-a", 100),
                born_maximized("win-later", "out-a", 200),
            ],
            None,
            None,
        ),
    );
    assert_eq!(desire_op(&later, "win-start"), None);
    assert_eq!(desire_op(&later, "win-later"), None);
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    for id in ["win-start", "win-later"] {
        let row = later
            .windows
            .iter()
            .find(|row| row.lifetime.0 == id)
            .expect("kept overlay row");
        assert!(row.allocation.is_some());
        assert_eq!(row.frame_authority, ScopeAuthority::Controlled);
    }
}

#[test]
fn startup_maximized_later_user_unmaximize_restores_reserved_slot() {
    let mut engine = born_clear_engine();
    let startup = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-start", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(desire_op(&startup, "win-start"), None);
    let reserved = startup
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-start")
        .and_then(|row| row.allocation)
        .expect("reserved slot");
    let restored = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![fact("win-start", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(desire_op(&restored, "win-start"), None);
    let restored_row = restored
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-start")
        .expect("restored row");
    assert_eq!(restored_row.allocation, Some(reserved));
    assert_eq!(restored_row.frame_authority, ScopeAuthority::Controlled);
}

#[test]
fn multiple_startup_maximized_survivors_keep_overlay_and_restore_slots() {
    let mut engine = born_clear_engine();
    let startup = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![
                born_maximized("win-a", "out-a", 100),
                born_maximized("win-b", "out-a", 200),
            ],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    assert_eq!(desire_op(&startup, "win-a"), None);
    assert_eq!(desire_op(&startup, "win-b"), None);
    let alloc_a = startup
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .and_then(|row| row.allocation)
        .expect("slot a");
    let alloc_b = startup
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-b")
        .and_then(|row| row.allocation)
        .expect("slot b");
    assert_ne!(alloc_a, alloc_b);
    let restored = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![fact("win-a", "out-a", 100), fact("win-b", "out-a", 200)],
            None,
            None,
        ),
    );
    assert_eq!(
        restored
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-a")
            .and_then(|row| row.allocation),
        Some(alloc_a)
    );
    assert_eq!(
        restored
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-b")
            .and_then(|row| row.allocation),
        Some(alloc_b)
    );
}

#[test]
fn startup_mix_maximized_and_ordinary_tiled_no_restore_reflow() {
    let mut engine = born_clear_engine();
    let startup = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![
                born_maximized("win-max", "out-a", 100),
                fact("win-tile", "out-a", 200),
            ],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    assert_eq!(desire_op(&startup, "win-max"), None);
    let max_alloc = startup
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-max")
        .and_then(|row| row.allocation)
        .expect("reserved max slot");
    let tile_alloc = startup
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-tile")
        .and_then(|row| row.allocation)
        .expect("ordinary tiled slot");
    let restored = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![
                fact("win-max", "out-a", 100),
                fact("win-tile", "out-a", 200),
            ],
            None,
            None,
        ),
    );
    assert_eq!(
        restored
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-max")
            .and_then(|row| row.allocation),
        Some(max_alloc),
        "restored startup maximized window takes its reserved slot"
    );
    assert_eq!(
        restored
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-tile")
            .and_then(|row| row.allocation),
        Some(tile_alloc),
        "ordinary tiled sibling does not reflow on unmaximize"
    );
}

#[test]
fn startup_incomplete_then_complete_adopts_complete_cohort() {
    let mut engine = born_clear_engine();
    let mut incomplete = report(
        1,
        1,
        vec![screen("out-a", 0)],
        vec![born_maximized("win-pre", "out-a", 100)],
        None,
        None,
    );
    incomplete.inventory_complete = false;
    let bootstrap = accepted(&mut engine, &incomplete);
    assert!(bootstrap.windows.is_empty(), "incomplete stays pre-ready");
    let startup = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-start", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(desire_op(&startup, "win-start"), None);
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    let later = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![
                born_maximized("win-start", "out-a", 100),
                born_maximized("win-later", "out-a", 200),
            ],
            None,
            None,
        ),
    );
    assert_eq!(desire_op(&later, "win-start"), None);
    assert!(desire_op(&later, "win-later").is_some());
}

#[test]
fn startup_held_and_minimized_and_unhomed_preserve_presence() {
    let mut engine = born_clear_engine();
    let mut startup_report = report(
        1,
        1,
        vec![screen("out-a", 0)],
        vec![
            WindowFact {
                minimized: Some(true),
                ..born_maximized("win-min", "out-a", 100)
            },
            WindowFact {
                output: None,
                ..born_maximized("win-unhomed", "out-a", 200)
            },
        ],
        None,
        None,
    );
    startup_report.held_windows = vec![crate::world_report::HeldWindowRow {
        window: WindowId("win-held".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: crate::world_report::RowDiagnosticKind::InvalidFact,
    }];
    let startup = accepted(&mut engine, &startup_report);
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    assert_eq!(desire_op(&startup, "win-min"), None);
    let recovered = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![
                born_maximized("win-min", "out-a", 100),
                born_maximized("win-unhomed", "out-a", 200),
                born_maximized("win-held", "out-a", 300),
            ],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    assert_eq!(desire_op(&recovered, "win-min"), None);
    assert_eq!(desire_op(&recovered, "win-unhomed"), None);
    assert_eq!(desire_op(&recovered, "win-held"), None);
}

#[test]
fn startup_close_and_id_reuse_rearms_born_clear() {
    let mut engine = born_clear_engine();
    let startup = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-reuse", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(desire_op(&startup, "win-reuse"), None);
    let mut close_report = report(2, 2, vec![screen("out-a", 0)], Vec::new(), None, None);
    close_report.closed = vec![WindowId("win-reuse".to_owned())];
    accepted(&mut engine, &close_report);
    let reused = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-reuse", "out-a", 100)],
            None,
            None,
        ),
    );
    assert!(
        desire_op(&reused, "win-reuse").is_some(),
        "reused id after explicit close clears as a fresh born window"
    );
}

#[test]
fn reconnect_preserves_latches_and_rehandshake_adopts_new_startup() {
    let mut engine = born_clear_engine();
    let startup = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-start", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(desire_op(&startup, "win-start"), None);
    // Transport recovery without re-handshake: known startup id stays
    // untouched while a newly appearing id uses born policy.
    let recovered = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![
                born_maximized("win-start", "out-a", 100),
                born_maximized("win-new", "out-a", 200),
            ],
            None,
            None,
        ),
    );
    assert_eq!(desire_op(&recovered, "win-start"), None);
    assert!(desire_op(&recovered, "win-new").is_some());

    // Re-handshake resets the engine baseline and adopts the new startup
    // inventory without clearing.
    let capabilities = crate::connection::HostCapabilities {
        birth_clear: true,
        native_sticky: true,
        maximize: true,
        ..Default::default()
    };
    let handshake = engine.handshake(&crate::connection::HandshakeRequest {
        adapter: "adapter-1".to_owned(),
        request: "rehandshake-1".to_owned(),
        application_identity: crate::connection::ApplicationIdentity {
            app_id: Some("app.test".to_owned()),
            executable: Some("test-app".to_owned()),
            process_id: Some("pid-1".to_owned()),
        },
        capabilities,
    });
    assert!(handshake.kind.is_none());
    let generation = handshake.generation.expect("rehandshake generation");
    engine
        .handle_settings(&crate::connection::SettingsRequest {
            adapter: "adapter-1".to_owned(),
            generation: generation.clone(),
            request: "rehandshake-settings".to_owned(),
            revision: 0,
            values: vec![(
                "bornMaximized".to_owned(),
                crate::connection::RawSettingValue::String("tile-on-launch".to_owned()),
            )],
        })
        .expect("initial settings accepted");
    let mut fresh_report = report(
        1,
        1,
        vec![screen("out-a", 0)],
        vec![born_maximized("win-rehand", "out-a", 100)],
        None,
        None,
    );
    fresh_report.core_generation = generation;
    let rehand = accepted(&mut engine, &fresh_report);
    assert_eq!(desire_op(&rehand, "win-rehand"), None);
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
}

#[test]
fn startup_float_fixed_sticky_and_fullscreen_unchanged() {
    let mut engine = born_clear_engine();
    let mut sticky = born_maximized("win-sticky", "out-a", 200);
    sticky.sticky = Some(true);
    let startup = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![
                WindowFact {
                    maximized: Some(true),
                    ..float_fact("win-float", "out-a", 50, 50)
                },
                fixed_maximized("win-fixed", "out-a", 150),
                sticky,
                born_fullscreen("win-fs", "out-a", 300),
            ],
            None,
            None,
        ),
    );
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    for id in ["win-float", "win-fixed", "win-sticky", "win-fs"] {
        assert_eq!(desire_op(&startup, id), None);
    }
    let after_fs_exit = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![
                WindowFact {
                    maximized: Some(true),
                    ..float_fact("win-float", "out-a", 50, 50)
                },
                fixed_maximized("win-fixed", "out-a", 150),
                WindowFact {
                    sticky: Some(true),
                    ..born_maximized("win-sticky", "out-a", 200)
                },
                born_maximized("win-fs", "out-a", 300),
            ],
            None,
            None,
        ),
    );
    assert!(
        desire_op(&after_fs_exit, "win-fs").is_some(),
        "fullscreen-born startup window still clears on first exit to maximized"
    );
    for id in ["win-float", "win-fixed", "win-sticky"] {
        assert_eq!(desire_op(&after_fs_exit, id), None);
    }
}

#[test]
fn born_seq_exhaustion_refuses_without_adoption_or_wrap() {
    let mut engine = born_clear_engine();
    engine.world.settlement.born_seq = u64::MAX;
    let reply = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![born_maximized("win-born", "out-a", 100)],
            None,
            None,
        ),
    );
    assert_eq!(engine.world.settlement.born_seq, u64::MAX);
    assert_eq!(engine.tx(|tx| tx.born_retained_len()), 0);
    assert_eq!(desire_op(&reply, "win-born"), None);
}

#[test]
fn born_clear_uses_controlled_maximized_false_state_lane_and_feedback() {
    let mut engine = born_clear_engine();
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![fact("win-existing", "out-a", 100)],
            None,
            None,
        ),
    );
    let reply = accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![
                fact("win-existing", "out-a", 100),
                born_maximized("win-born", "out-a", 300),
            ],
            None,
            None,
        ),
    );
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-born")
        .expect("win-born row");
    let target = row
        .state
        .iter()
        .find(|t| t.property == crate::world_report::StateProperty::Maximized)
        .expect("controlled maximized=false state target");
    assert!(!target.value);
    assert_eq!(target.authority, ScopeAuthority::Controlled);
    assert_eq!(target.command_seq, None);

    let mut settle_report = report(
        3,
        3,
        vec![screen("out-a", 0)],
        vec![
            fact("win-existing", "out-a", 100),
            fact("win-born", "out-a", 300),
        ],
        None,
        None,
    );
    settle_report.state_attempts = vec![crate::world_report::StateAttempt {
        window: WindowId("win-born".to_owned()),
        property: crate::world_report::StateProperty::Maximized,
        target: false,
        revision: reply.state_revision,
        disposition: FrameSetter::Accepted,
        pre: Some(true),
        post: Some(false),
        attempt_ms: 7,
    }];
    let after = accepted(&mut engine, &settle_report);
    let after_row = after
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-born")
        .expect("win-born row");
    assert!(
        !after_row
            .state
            .iter()
            .any(|t| t.property == crate::world_report::StateProperty::Maximized),
        "retired born clear should not re-emit maximized state target"
    );
}
