//! Composed sticky command execution: `SetSticky`/`ToggleSticky` transitions,
//! retained saves, current-workspace landing, and `ToggleFloat` clearing
//! sticky. Both-host-absent consumes with a typed `StateUnsupported`
//! rejection. Retained projection and visibility decoration are covered
//! alongside the transitions: saves persist in `intent_desired` and the
//! composed show target decorates via `decorate_sticky_visibility`. Native
//! sticky production lives in `world_sticky_native_tests`.

use crate::boundary::CoreCommand;
use crate::connection::{HostCapabilities, RawSettingValue};
use crate::directional::{OutputId, WindowId};
use crate::geometry::Rect;
use crate::intent_data::{IntentData, encode_intent_data};
use crate::size_hints::WindowSizeHints;
use crate::world_engine::{WorldEngine, WorldOutcome};
use crate::world_report::{
    CommandRejectKind, CommandResult, IntentRecord, ScopeAuthority, StateProperty,
    VisibilityTarget, WindowDesire, WindowFact, WorldCommand, WorldReportV4,
};
use crate::world_v4_support_tests::{
    accepted, accepted_with_settlements, fact, float_fact, report_full, screen,
};

fn composed_caps() -> HostCapabilities {
    HostCapabilities {
        native_sticky: false,
        window_suppression: true,
        maximize: true,
        ..Default::default()
    }
}

fn unsupported_caps() -> HostCapabilities {
    HostCapabilities {
        native_sticky: false,
        window_suppression: false,
        ..Default::default()
    }
}

fn composed_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_capabilities("gen-1", "adapter-1", composed_caps())
        .expect("generation")
}

fn cfact(window: &str, output: &str, x: i32) -> WindowFact {
    let mut row = fact(window, output, x);
    row.sticky = None;
    row
}

fn cfloat(window: &str, output: &str, x: i32, y: i32) -> WindowFact {
    let mut row = float_fact(window, output, x, y);
    row.sticky = None;
    row
}

fn cfact_fixed(window: &str, output: &str, x: i32) -> WindowFact {
    let mut row = cfact(window, output, x);
    row.hints = Some(WindowSizeHints {
        min_w: Some(40),
        min_h: Some(90),
        max_w: Some(40),
        max_h: Some(90),
    });
    row
}

fn bootstrap(windows: Vec<WindowFact>) -> WorldReportV4 {
    report_full(
        1,
        1,
        vec![screen("out-a", 0)],
        windows,
        vec![],
        "",
        None,
        None,
    )
}

fn cmd(
    seq: u64,
    command_seq: u64,
    windows: Vec<WindowFact>,
    command: WorldCommand,
) -> WorldReportV4 {
    report_full(
        seq,
        seq,
        vec![screen("out-a", 0)],
        windows,
        vec![],
        "",
        Some(command_seq),
        Some(command),
    )
}

fn set_sticky(window: &str, value: bool) -> WorldCommand {
    WorldCommand::SetSticky {
        window: crate::directional::WindowSubject::Window(WindowId(window.to_owned())),
        value,
    }
}

fn toggle_sticky(window: &str) -> WorldCommand {
    WorldCommand::ToggleSticky {
        window: crate::directional::WindowSubject::Window(WindowId(window.to_owned())),
    }
}

fn toggle_float(window: &str) -> WorldCommand {
    WorldCommand::Operation(CoreCommand::ToggleFloat {
        window: crate::directional::WindowSubject::Window(crate::directional::WindowId(
            window.to_owned(),
        )),
        float_rect: None,
    })
}

fn toggle_float_rect(window: &str, rect: Rect) -> WorldCommand {
    WorldCommand::Operation(CoreCommand::ToggleFloat {
        window: crate::directional::WindowSubject::Window(crate::directional::WindowId(
            window.to_owned(),
        )),
        float_rect: Some(rect),
    })
}

fn is_floated(engine: &WorldEngine, win: &str) -> bool {
    let id = WindowId(win.to_owned());
    engine.world.layout.is_exception_window_any(&id)
}

fn is_tiled(engine: &WorldEngine, win: &str) -> bool {
    let id = WindowId(win.to_owned());
    engine.world.layout.is_tiled_window_any(&id)
}

fn is_automatic_fixed(engine: &WorldEngine, win: &str) -> bool {
    let id = WindowId(win.to_owned());
    engine.world.layout.is_automatic_fixed_float_any(&id)
}

fn is_fixed_pinned(engine: &WorldEngine, win: &str) -> bool {
    let id = WindowId(win.to_owned());
    engine.world.layout.is_fixed_pinned_any(&id)
}

fn staged_save(engine: &WorldEngine, win: &str) -> IntentData {
    // Retained owner: the save persists in `intent_desired` and projects
    // into the published reply; nothing drains. The reply carries the
    // whole retained map, so assert presence, not singularity.
    let retained = engine
        .world
        .intent
        .intent_desired
        .get(&WindowId(win.to_owned()))
        .and_then(|e| e.as_ref())
        .expect("retained desire")
        .clone();
    let last_reply = engine.last_reply_v4();
    let reply = last_reply.as_ref().expect("published reply");
    let projected = reply
        .intent_desired
        .iter()
        .find(|d| d.win == WindowId(win.to_owned()))
        .expect("projected desire");
    assert_eq!(*projected.data.as_ref().expect("save bytes"), retained);
    retained
}

/// Raw v4 `appRules` float leaf for the synthetic facts' class.
fn float_rule_leaf() -> RawSettingValue {
    RawSettingValue::Array(vec![RawSettingValue::Object(vec![
        (
            "key".to_owned(),
            RawSettingValue::Object(vec![
                (
                    "kind".to_owned(),
                    RawSettingValue::String("class".to_owned()),
                ),
                (
                    "value".to_owned(),
                    RawSettingValue::String("Synthetic".to_owned()),
                ),
            ]),
        ),
        (
            "action".to_owned(),
            RawSettingValue::String("float".to_owned()),
        ),
    ])])
}

fn set_app_rules(engine: &mut WorldEngine, revision: u64, leaf: RawSettingValue) {
    engine
        .apply_test_settings(revision, vec![("appRules".to_owned(), leaf)])
        .expect("appRules settings accepted");
}

fn rule_only_marker(engine: &WorldEngine, win: &str) -> bool {
    engine
        .world
        .intent
        .live_rule_only_sticky
        .contains(&WindowId(win.to_owned()))
}

fn assert_no_state_targets(engine: &WorldEngine) {
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .keys()
            .any(|(_, property)| *property == StateProperty::Sticky),
        "no native sticky bindings on the composed route"
    );
}

#[test]
fn set_sticky_on_from_tiled_floats_with_false_prior_save() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    assert!(is_tiled(&engine, "win-a"));
    let (_reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert!(matches!(
        settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId("win-a".to_owned())),
        Some(&false)
    );
    assert!(is_floated(&engine, "win-a"));
    assert!(!is_tiled(&engine, "win-a"));
    assert_eq!(
        staged_save(&engine, "win-a"),
        IntentData::new(Some(true), Some(false))
    );
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned()))
            .and_then(|e| e.as_ref()),
        Some(&IntentData::new(Some(true), Some(false)))
    );
    // Raw facts never rewrite: the staged fact stays sticky-null.
    assert_eq!(
        engine
            .world
            .staged
            .facts
            .get(&WindowId("win-a".to_owned()))
            .and_then(|fact| fact.sticky),
        None
    );
    assert_no_state_targets(&engine);
}

#[test]
fn set_sticky_on_from_float_keeps_true_prior() {
    let mut engine = composed_engine();
    accepted(
        &mut engine,
        &bootstrap(vec![cfloat("win-a", "out-a", 0, 0)]),
    );
    assert!(is_floated(&engine, "win-a"));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfloat("win-a", "out-a", 0, 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId("win-a".to_owned())),
        Some(&true)
    );
    assert!(is_floated(&engine, "win-a"));
    assert_eq!(
        staged_save(&engine, "win-a"),
        IntentData::new(Some(true), Some(true))
    );
    assert_eq!(
        engine
            .world
            .staged
            .facts
            .get(&WindowId("win-a".to_owned()))
            .and_then(|fact| fact.sticky),
        None
    );
}

#[test]
fn sticky_on_from_tiled_takes_centered_sixty_percent_placement() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert!(matches!(
        settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    // Intentional-float placement over the 800x560 work area, matching the
    // ordinary float toggle: no retained geometry exists yet, so the
    // centered 60% fallback wins (never the observed tile frame). The
    // fallback centers over the outer-gap-inset work area, exactly as the
    // session computes it for Meta+G.
    let expected = Rect {
        x: 165,
        y: 117,
        w: 470,
        h: 326,
    };
    let row = desire(&reply, "win-a");
    assert!(row.floating, "sticky floats: {row:?}");
    assert_eq!(
        row.effective_frame,
        Some(expected),
        "centered placement: {row:?}"
    );
    assert_eq!(
        row.frame_operation.as_deref(),
        Some("op-1"),
        "one-shot placement token: {row:?}"
    );
    let id = WindowId("win-a".to_owned());
    let key = engine
        .world
        .layout
        .domain_keys()
        .into_iter()
        .next()
        .expect("domain");
    assert_eq!(
        engine.world.layout.exception_float_geometry(&key, &id),
        Some(expected)
    );
    assert_eq!(
        engine.world.layout.retained_float_geometry(&key, &id),
        Some(expected)
    );
}

#[test]
fn sticky_on_from_tiled_reuses_retained_float_placement() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    // A distinct user-moved/resized placement: not the centered fallback
    // below and not the observed tile frame, so reusing it proves the
    // durable retained read instead of a recomputed fallback.
    let user = Rect {
        x: 300,
        y: 200,
        w: 250,
        h: 180,
    };
    let fallback = Rect {
        x: 165,
        y: 117,
        w: 470,
        h: 326,
    };
    assert_ne!(user, fallback);
    let (placed, placed_settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            toggle_float_rect("win-a", user),
        ),
    );
    assert_eq!(placed_settlements.len(), 1);
    match &placed_settlements[0].disposition {
        crate::world_report::CommandDisposition::Executed(Some(CommandResult::Float {
            rect,
            ..
        })) => assert_eq!(
            *rect,
            Some(user),
            "explicit float carries the user placement"
        ),
        other => panic!("expected float landing result, got {other:?}"),
    }
    assert_eq!(
        desire(&placed, "win-a").effective_frame,
        Some(user),
        "float publishes the user placement"
    );
    let unplaced = accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![cfact("win-a", "out-a", 0)],
            toggle_float("win-a"),
        ),
    );
    assert!(!desire(&unplaced, "win-a").floating, "unfloat retiles");
    let id = WindowId("win-a".to_owned());
    let key = engine
        .world
        .layout
        .domain_keys()
        .into_iter()
        .next()
        .expect("domain");
    assert_eq!(
        engine.world.layout.retained_float_geometry(&key, &id),
        Some(user),
        "unfloat keeps the durable user placement"
    );
    let reply = accepted(
        &mut engine,
        &cmd(
            4,
            3,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let row = desire(&reply, "win-a");
    assert!(row.floating, "sticky floats: {row:?}");
    assert_eq!(
        row.effective_frame,
        Some(user),
        "sticky reuses the retained user placement, not the fallback: {row:?}"
    );
    assert_eq!(
        row.frame_operation.as_deref(),
        Some("op-3"),
        "one-shot placement token: {row:?}"
    );
}

#[test]
fn sticky_on_from_float_preserves_observed_frame() {
    let mut engine = composed_engine();
    accepted(
        &mut engine,
        &bootstrap(vec![cfloat("win-a", "out-a", 0, 0)]),
    );
    let reply = accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfloat("win-a", "out-a", 0, 0)],
            set_sticky("win-a", true),
        ),
    );
    let row = desire(&reply, "win-a");
    assert!(row.floating, "sticky floats: {row:?}");
    // Float-origin preserves the observed frame by issuing no placement:
    // never the centered fallback, never a one-shot token.
    assert_eq!(
        row.frame_operation, None,
        "no placement token for float-origin: {row:?}"
    );
    assert!(
        row.effective_frame.is_none()
            || row.effective_frame
                == Some(Rect {
                    x: 0,
                    y: 0,
                    w: 200,
                    h: 200,
                }),
        "float-origin preserves frame: {row:?}"
    );
}

#[test]
fn set_sticky_off_false_prior_tiles_with_false_save() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert!(is_floated(&engine, "win-a"));
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    assert!(
        !engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert!(
        !engine
            .world
            .intent
            .pending_intent
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert!(is_tiled(&engine, "win-a"));
    assert!(!is_floated(&engine, "win-a"));
    assert!(
        !engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned()))
    );
    assert_eq!(
        staged_save(&engine, "win-a"),
        IntentData::new(Some(false), None)
    );
}

#[test]
fn set_sticky_off_true_prior_stays_float_with_true_save() {
    let mut engine = composed_engine();
    accepted(
        &mut engine,
        &bootstrap(vec![cfloat("win-a", "out-a", 0, 0)]),
    );
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfloat("win-a", "out-a", 0, 0)],
            set_sticky("win-a", true),
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![cfloat("win-a", "out-a", 0, 0)],
            set_sticky("win-a", false),
        ),
    );
    assert!(
        !engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert!(is_floated(&engine, "win-a"));
    assert!(!is_tiled(&engine, "win-a"));
    assert!(
        engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned()))
    );
    assert_eq!(
        staged_save(&engine, "win-a"),
        IntentData::new(Some(true), None)
    );
}

#[test]
fn toggle_sticky_flips_both_ways() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            toggle_sticky("win-a"),
        ),
    );
    assert!(is_floated(&engine, "win-a"));
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId("win-a".to_owned())),
        Some(&false)
    );
    assert_eq!(
        staged_save(&engine, "win-a"),
        IntentData::new(Some(true), Some(false))
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![cfact("win-a", "out-a", 0)],
            toggle_sticky("win-a"),
        ),
    );
    assert!(is_tiled(&engine, "win-a"));
    assert!(
        !engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert_eq!(
        staged_save(&engine, "win-a"),
        IntentData::new(Some(false), None)
    );
}

#[test]
fn set_same_state_consumes_without_a_repeat_save() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    // Retained owner persists after publish: the target stays authoritative.
    assert!(
        engine
            .world
            .intent
            .intent_desired
            .contains_key(&WindowId("win-a".to_owned())),
        "retained at publish"
    );
    let before = engine.world.intent.intent_desired.clone();
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            3,
            2,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert!(matches!(
        settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    assert_eq!(reply.intent_desired.len(), 1, "retained projects again");
    assert_eq!(engine.world.intent.intent_desired, before);
    // A consumed duplicate never re-executes either: same command
    // sequence on a fresh observation reconciles without staging.
    match engine
        .handle_report(
            &cmd(
                4,
                2,
                vec![cfact("win-a", "out-a", 0)],
                set_sticky("win-a", true),
            ),
            &[],
        )
        .0
    {
        WorldOutcome::CommandConsumed(consumed) => {
            assert_eq!(consumed.intent_desired.len(), 1, "consumed retains");
        }
        other => panic!("expected consumed, got {other:?}"),
    }
    assert!(
        engine
            .world
            .intent
            .intent_desired
            .contains_key(&WindowId("win-a".to_owned())),
        "consumed retains"
    );
    assert_eq!(engine.world.intent.intent_desired, before);
}

#[test]
fn toggle_float_clears_sticky_and_tiles_for_both_priors() {
    // Prior false: tiled origin. Prior true: ordinary-float origin
    // (explicit toggle first, so no sticky-independent float origin
    // survives the clear).
    for prior in [false, true] {
        let mut engine = composed_engine();
        accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
        let mut seq = 2;
        let mut cmd_seq = 1;
        if prior {
            accepted(
                &mut engine,
                &cmd(
                    seq,
                    cmd_seq,
                    vec![cfact("win-a", "out-a", 0)],
                    toggle_float("win-a"),
                ),
            );
            assert!(is_floated(&engine, "win-a"));
            seq += 1;
            cmd_seq += 1;
        }
        accepted(
            &mut engine,
            &cmd(
                seq,
                cmd_seq,
                vec![cfact("win-a", "out-a", 0)],
                set_sticky("win-a", true),
            ),
        );
        assert_eq!(
            engine
                .world
                .intent
                .restored_sticky
                .get(&WindowId("win-a".to_owned())),
            Some(&prior)
        );
        seq += 1;
        cmd_seq += 1;
        let (_reply, settlements) = accepted_with_settlements(
            &mut engine,
            &cmd(
                seq,
                cmd_seq,
                vec![cfact("win-a", "out-a", 0)],
                toggle_float("win-a"),
            ),
        );
        assert_eq!(settlements.len(), 1);
        match &settlements[0].disposition {
            crate::world_report::CommandDisposition::Executed(Some(CommandResult::Float {
                window,
                rect,
                no_space,
            })) => {
                assert_eq!(window.0, "win-a");
                assert!(rect.is_none());
                assert!(!no_space);
            }
            other => panic!("expected tile float result, got {other:?}"),
        }
        assert!(
            !engine
                .world
                .intent
                .restored_sticky
                .contains_key(&WindowId("win-a".to_owned()))
        );
        assert!(is_tiled(&engine, "win-a"), "prior {prior} tiles");
        assert!(!is_floated(&engine, "win-a"), "prior {prior} leaves float");
        assert_eq!(
            staged_save(&engine, "win-a"),
            IntentData::new(Some(false), None)
        );
    }
}

#[test]
fn toggle_float_tiles_a_transient_origin_through_the_explicit_event() {
    // A transient float origin still classifies float after sticky
    // clears, so the clear-and-tile rides the explicit toggle event and
    // lands tiled with the ordinary unfloat vocabulary.
    let mut engine = composed_engine();
    accepted(
        &mut engine,
        &bootstrap(vec![cfloat("win-a", "out-a", 0, 0)]),
    );
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfloat("win-a", "out-a", 0, 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId("win-a".to_owned())),
        Some(&true)
    );
    let (_reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            3,
            2,
            vec![cfloat("win-a", "out-a", 0, 0)],
            toggle_float("win-a"),
        ),
    );
    assert_eq!(settlements.len(), 1);
    match &settlements[0].disposition {
        crate::world_report::CommandDisposition::Executed(Some(CommandResult::Float {
            window,
            rect,
            no_space,
        })) => {
            assert_eq!(window.0, "win-a");
            assert!(rect.is_none());
            assert!(!no_space);
        }
        other => panic!("expected tile float result, got {other:?}"),
    }
    assert!(
        !engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert!(is_tiled(&engine, "win-a"));
    assert_eq!(
        staged_save(&engine, "win-a"),
        IntentData::new(Some(false), None)
    );
}

#[test]
fn sticky_on_lands_on_the_current_workspace() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            WorldCommand::SelectTrailing { output: None },
        ),
    );
    let current = engine
        .tx_ro(|tx| tx.effective_view(&OutputId("out-a".to_owned())))
        .expect("trailing view");
    assert_ne!(current, "ws-1");
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let id = WindowId("win-a".to_owned());
    assert_eq!(
        engine
            .world
            .workspace
            .members
            .get(&id)
            .expect("member")
            .home
            .workspace
            .0,
        current
    );
    assert_eq!(
        engine
            .tx_ro(|tx| tx.staged_homing(&id))
            .expect("homing")
            .workspace
            .0,
        current
    );
    assert!(is_floated(&engine, "win-a"));
    // The source leaf is gone: exact single homing, no minimized slot left.
    assert!(!is_tiled(&engine, "win-a"));
}

#[test]
fn sticky_off_to_tile_lands_on_the_current_workspace() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            WorldCommand::SelectTrailing { output: None },
        ),
    );
    let current = engine
        .tx_ro(|tx| tx.effective_view(&OutputId("out-a".to_owned())))
        .expect("trailing view");
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert!(is_floated(&engine, "win-a"));
    accepted(
        &mut engine,
        &cmd(
            4,
            3,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    let id = WindowId("win-a".to_owned());
    assert_eq!(
        engine
            .world
            .workspace
            .members
            .get(&id)
            .expect("member")
            .home
            .workspace
            .0,
        current
    );
    assert_eq!(
        engine
            .tx_ro(|tx| tx.staged_homing(&id))
            .expect("homing")
            .workspace
            .0,
        current
    );
    assert!(is_tiled(&engine, "win-a"));
    assert_eq!(
        staged_save(&engine, "win-a"),
        IntentData::new(Some(false), None)
    );
}

#[test]
fn sticky_off_into_a_floating_workspace_lands_float_without_a_session() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId("ws-1".to_owned()),
                tiled: false,
            },
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    // A floating workspace hosts no session, so float landing shows in
    // membership rather than a session exception.
    assert!(
        engine
            .world
            .workspace
            .members
            .get(&WindowId("win-a".to_owned()))
            .expect("member")
            .floating
    );
    assert!(
        engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned()))
    );
    accepted(
        &mut engine,
        &cmd(
            4,
            3,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    // Base tile intent is saved, but no session is forced until a retiling.
    // The float landing is workspace-driven only: home on the floating
    // scope with no session and no explicit-float mark, so the saved
    // tile restores on retiling instead of pinning the float.
    assert_eq!(
        staged_save(&engine, "win-a"),
        IntentData::new(Some(false), None)
    );
    assert!(
        !engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned())),
        "tile base carries no explicit-float mark"
    );
    let dest = engine
        .tx_ro(|tx| tx.staged_homing(&WindowId("win-a".to_owned())))
        .expect("homing");
    assert!(
        !engine.world.layout.contains_domain(&dest),
        "no forced session"
    );
    // Retiling restores the saved tile base.
    accepted(
        &mut engine,
        &cmd(
            5,
            4,
            vec![cfact("win-a", "out-a", 0)],
            WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId("ws-1".to_owned()),
                tiled: true,
            },
        ),
    );
    accepted(
        &mut engine,
        &report_full(
            6,
            6,
            vec![screen("out-a", 0)],
            vec![cfact("win-a", "out-a", 0)],
            vec![],
            "",
            None,
            None,
        ),
    );
    assert!(is_tiled(&engine, "win-a"), "retile restores the tile base");
    assert!(
        !engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned()))
    );
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned()))
            .and_then(|e| e.as_ref()),
        Some(&IntentData::new(Some(false), None))
    );
}

#[test]
fn all_six_restore_shapes_turn_off_to_their_exact_prior() {
    let mut engine = composed_engine();
    let shapes: [(Option<bool>, bool); 6] = [
        (None, false),
        (None, true),
        (Some(false), false),
        (Some(false), true),
        (Some(true), false),
        (Some(true), true),
    ];
    let names: Vec<String> = (0..6).map(|i| format!("win-{i}")).collect();
    let records: Vec<IntentRecord> = names
        .iter()
        .zip(shapes)
        .map(|(name, (float, prior))| IntentRecord {
            win: WindowId(name.clone()),
            data: encode_intent_data(&IntentData::new(float, Some(prior))),
        })
        .collect();
    let mut boot = bootstrap(
        names
            .iter()
            .enumerate()
            .map(|(i, name)| cfact(name, "out-a", (i as i32) * 100))
            .collect(),
    );
    boot.intent_records = records;
    // Gapped inventory ingests the whole records pre-admission without
    // settling them away; every command report below carries the full
    // inventory so no sibling is ever implicitly departed.
    boot.inventory_complete = false;
    accepted(&mut engine, &boot);
    let all_facts: Vec<WindowFact> = names
        .iter()
        .enumerate()
        .map(|(i, name)| cfact(name, "out-a", (i as i32) * 100))
        .collect();
    for (index, name) in names.iter().enumerate() {
        let (_, prior) = shapes[index];
        let id = WindowId(name.clone());
        // Pre-command settle may already have committed the whole record
        // into restored provenance on a healthy float admission; either
        // lane carries the exact prior.
        let proven = engine
            .world
            .intent
            .restored_sticky
            .get(&id)
            .copied()
            .or_else(|| {
                engine
                    .world
                    .intent
                    .pending_intent
                    .get(&id)
                    .and_then(|data| data.sticky_prior)
            });
        assert_eq!(proven, Some(prior), "{name} restores whole");
        accepted(
            &mut engine,
            &cmd(
                (index + 2) as u64,
                (index + 1) as u64,
                all_facts.clone(),
                set_sticky(name, false),
            ),
        );
        assert!(
            !engine.world.intent.restored_sticky.contains_key(&id),
            "{name} cleared"
        );
        assert_eq!(
            is_floated(&engine, name),
            prior,
            "{name} lands on its prior"
        );
        assert_eq!(
            is_tiled(&engine, name),
            !prior,
            "{name} tiles only for false prior"
        );
        let save = staged_save(&engine, name);
        assert_eq!(
            save,
            IntentData::new(Some(prior), None),
            "{name} saves its prior"
        );
        // Staged facts stay sticky-null for every restored shape.
        assert_eq!(
            engine
                .world
                .staged
                .facts
                .get(&id)
                .and_then(|fact| fact.sticky),
            None,
            "{name} never rewrites facts"
        );
    }
    assert_no_state_targets(&engine);
}

#[test]
fn late_imports_never_clobber_runtime_sticky_knowledge() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let established = IntentData::new(Some(true), Some(false));
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned()))
            .and_then(|e| e.as_ref()),
        Some(&established)
    );
    let mut late = cmd(
        3,
        2,
        vec![cfact("win-a", "out-a", 0)],
        set_sticky("win-a", false),
    );
    late.intent_records = vec![IntentRecord {
        win: WindowId("win-a".to_owned()),
        data: encode_intent_data(&IntentData::new(Some(false), Some(true))),
    }];
    accepted(&mut engine, &late);
    // The off still honors the established prior, and the late row never
    // clobbers the saved knowledge: it records the new off instead.
    assert!(is_tiled(&engine, "win-a"));
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned()))
            .and_then(|e| e.as_ref()),
        Some(&IntentData::new(Some(false), None))
    );
}

#[test]
fn unsupported_route_consumes_with_state_unsupported() {
    let mut engine =
        WorldEngine::new_test_bound_with_capabilities("gen-1", "adapter-1", unsupported_caps())
            .expect("generation");
    // All sticky routes stay absent here: the null native maximize claim
    // reaches the intended sticky-unsupported gate instead of grading.
    let mut seed = cfact("win-a", "out-a", 0);
    seed.maximized = None;
    accepted(&mut engine, &bootstrap(vec![seed.clone()]));
    let (_reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(2, 1, vec![seed], set_sticky("win-a", true)),
    );
    assert_eq!(settlements.len(), 1);
    assert_eq!(
        settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(Some(CommandResult::Rejected {
            kind: CommandRejectKind::StateUnsupported
        }))
    );
    assert!(engine.world.intent.restored_sticky.is_empty());
    assert!(
        engine.world.intent.intent_desired.is_empty(),
        "no save on refusal"
    );
    assert!(engine.world.intent.intent_desired.is_empty());
}

#[test]
fn native_route_accepts_sticky_on_with_target() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(&mut engine, &bootstrap(vec![fact("win-a", "out-a", 0)]));
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            2,
            1,
            vec![fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert!(matches!(
        settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId("win-a".to_owned())),
        Some(&false)
    );
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(
            WindowId("win-a".to_owned()),
            crate::world_report::StateProperty::Sticky,
        ))
        .expect("native sticky binding");
    assert!(binding.sticky_meta().is_some());
    assert!(binding.target.value);
    assert_eq!(binding.target.revision, 2);
    assert_eq!(binding.sticky_meta().expect("meta").command_seq, Some(1));
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime == WindowId("win-a".to_owned()))
        .expect("published row");
    assert_eq!(row.state.len(), 1);
    assert_eq!(
        row.state[0].property,
        crate::world_report::StateProperty::Sticky
    );
    assert!(row.state[0].value);
    assert_eq!(row.state[0].command_seq, Some(1));
    assert!(
        engine
            .world
            .intent
            .intent_desired
            .contains_key(&WindowId("win-a".to_owned())),
        "retained after publish"
    );
    assert_eq!(reply.intent_desired.len(), 1);
}

#[test]
fn held_scope_refuses_without_mutation() {
    let mut engine = composed_engine();
    accepted(
        &mut engine,
        &bootstrap(vec![
            cfact("win-a", "out-a", 0),
            cfact("win-b", "out-a", 100),
        ]),
    );
    // `win-b` grades to a narrow hold (non-null sticky without native
    // support) while keeping its retained home, so its scope holds and the
    // sibling command must refuse without touching anything.
    let mut held_fact = fact("win-b", "out-a", 100);
    held_fact.sticky = Some(false);
    match engine.handle_report(
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0), held_fact],
            set_sticky("win-a", true),
        ),
        &[],
    ) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(CommandRejectKind::ScopeHeld),
                "expected held refusal"
            );
        }
        (other, _) => panic!("expected held refusal, got {other:?}"),
    }
    assert!(engine.world.intent.restored_sticky.is_empty());
    assert!(
        engine.world.intent.intent_desired.is_empty(),
        "held refusal stores nothing"
    );
    assert!(!is_floated(&engine, "win-a"));
}

#[test]
fn minimized_and_excluded_subjects_refuse_without_mutation() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    let mut minimized = cfact("win-a", "out-a", 0);
    minimized.minimized = Some(true);
    match engine.handle_report(&cmd(2, 1, vec![minimized], set_sticky("win-a", true)), &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    CommandRejectKind::OperationRefused
                ),
                "expected refusal"
            );
        }
        (other, _) => panic!("expected refusal, got {other:?}"),
    }
    let mut excluded = cfact("win-a", "out-a", 0);
    excluded.privileged = Some(true);
    match engine.handle_report(&cmd(3, 2, vec![excluded], set_sticky("win-a", true)), &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    CommandRejectKind::OperationRefused
                ),
                "expected refusal"
            );
        }
        (other, _) => panic!("expected refusal, got {other:?}"),
    }
    assert!(engine.world.intent.restored_sticky.is_empty());
    assert!(
        engine.world.intent.intent_desired.is_empty(),
        "refusal stores nothing"
    );
}

fn assert_sticky_overlay_refusals(native_sticky: bool) {
    for (fullscreen, maximized) in [(true, false), (false, true), (true, true)] {
        for (name, command) in [
            ("SetSticky", set_sticky("win-a", true)),
            ("ToggleSticky", toggle_sticky("win-a")),
        ] {
            let caps = HostCapabilities {
                native_sticky,
                ..composed_caps()
            };
            let mut engine =
                WorldEngine::new_test_bound_with_capabilities("gen-1", "adapter-1", caps)
                    .expect("generation");
            let seed = if native_sticky {
                fact("win-a", "out-a", 0)
            } else {
                cfact("win-a", "out-a", 0)
            };
            let mut overlay = seed.clone();
            overlay.sticky = None;
            overlay.fullscreen = Some(fullscreen);
            overlay.maximized = Some(maximized);
            accepted(&mut engine, &bootstrap(vec![seed]));
            let was_tiled = is_tiled(&engine, "win-a");
            let was_floated = is_floated(&engine, "win-a");

            let (reply, settlements) =
                accepted_with_settlements(&mut engine, &cmd(2, 1, vec![overlay], command));
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    CommandRejectKind::OperationRefused
                ),
                "{name}, fullscreen={fullscreen}, maximized={maximized}"
            );
            assert!(engine.world.intent.restored_sticky.is_empty());
            assert!(reply.intent_desired.is_empty());
            assert!(
                !engine
                    .world
                    .settlement
                    .retained_states
                    .contains_key(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
            );
            assert_eq!(is_tiled(&engine, "win-a"), was_tiled);
            assert_eq!(is_floated(&engine, "win-a"), was_floated);
        }
    }
}

#[test]
fn composed_sticky_overlay_refusals_preserve_membership() {
    assert_sticky_overlay_refusals(false);
}

#[test]
fn native_unknown_sticky_overlay_refusals_preserve_membership() {
    assert_sticky_overlay_refusals(true);
}

#[test]
fn unknown_window_refuses_without_mutation() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    match engine.handle_report(
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-ghost", true),
        ),
        &[],
    ) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    CommandRejectKind::OperationRefused
                ),
                "expected refusal"
            );
        }
        (other, _) => panic!("expected refusal, got {other:?}"),
    }
    assert!(engine.world.intent.restored_sticky.is_empty());
    assert!(
        engine.world.intent.intent_desired.is_empty(),
        "unknown refusal stores nothing"
    );
}

#[test]
fn sticky_on_publishes_once_then_commandless_retains() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    let reply = accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(reply.intent_desired.len(), 1);
    assert_eq!(
        (*reply.intent_desired[0].data.as_ref().expect("bytes")),
        IntentData::new(Some(true), Some(false))
    );
    assert!(
        engine
            .world
            .intent
            .intent_desired
            .contains_key(&WindowId("win-a".to_owned())),
        "retained after publish"
    );
    let idle = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![cfact("win-a", "out-a", 0)],
            vec![],
            "",
            None,
            None,
        ),
    );
    assert_eq!(idle.intent_desired.len(), 1, "observation retains");
    assert!(
        engine
            .world
            .intent
            .intent_desired
            .contains_key(&WindowId("win-a".to_owned())),
        "retained across observation"
    );
}

#[test]
fn sticky_toggle_float_clear_publishes_tile_save() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let reply = accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![cfact("win-a", "out-a", 0)],
            toggle_float("win-a"),
        ),
    );
    assert_eq!(reply.intent_desired.len(), 1);
    assert_eq!(
        (*reply.intent_desired[0].data.as_ref().expect("bytes")),
        IntentData::new(Some(false), None)
    );
    assert!(
        engine
            .world
            .intent
            .intent_desired
            .contains_key(&WindowId("win-a".to_owned())),
        "retained clear"
    );
}

#[test]
fn duplicate_repeats_save_while_consumed_retains() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    let fresh = cmd(
        2,
        1,
        vec![cfact("win-a", "out-a", 0)],
        toggle_sticky("win-a"),
    );
    let reply = accepted(&mut engine, &fresh);
    assert_eq!(reply.intent_desired.len(), 1);
    match engine.handle_report(&fresh, &[]).0 {
        WorldOutcome::Duplicate(cached) => {
            assert_eq!(cached.intent_desired, reply.intent_desired)
        }
        other => panic!("expected duplicate, got {other:?}"),
    }
    match engine
        .handle_report(
            &cmd(
                3,
                1,
                vec![cfact("win-a", "out-a", 0)],
                toggle_sticky("win-a"),
            ),
            &[],
        )
        .0
    {
        WorldOutcome::CommandConsumed(consumed) => {
            assert_eq!(
                consumed.intent_desired, reply.intent_desired,
                "consumed retains"
            )
        }
        other => panic!("expected consumed, got {other:?}"),
    }
    assert!(
        engine
            .world
            .intent
            .intent_desired
            .contains_key(&WindowId("win-a".to_owned())),
        "consumed retains"
    );
}

#[test]
fn ordinary_toggle_float_publishes_and_upserts_saved_knowledge() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    assert!(engine.world.intent.intent_desired.is_empty());
    let reply = accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            toggle_float("win-a"),
        ),
    );
    assert_eq!(reply.intent_desired.len(), 1);
    assert_eq!(
        (*reply.intent_desired[0].data.as_ref().expect("bytes")),
        IntentData::new(Some(true), None)
    );
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned()))
            .and_then(|e| e.as_ref()),
        Some(&IntentData::new(Some(true), None))
    );
}

// --- Composed sticky visibility lane: stable `sticky_visible_rev`
// decoration over the assembled publish rows. ---

fn sup_fact(window: &str, output: &str, x: i32) -> WindowFact {
    let mut row = cfact(window, output, x);
    row.suppression_available = Some(true);
    row.visibility.suppression_owned = Some(false);
    row
}

fn sup_float(window: &str, output: &str, x: i32, y: i32) -> WindowFact {
    let mut row = cfloat(window, output, x, y);
    row.suppression_available = Some(true);
    row.visibility.suppression_owned = Some(false);
    row
}

fn desire<'a>(reply: &'a crate::world_report::WorldReplyV4, win: &str) -> &'a WindowDesire {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime == WindowId(win.to_owned()))
        .unwrap_or_else(|| panic!("row for {win}"))
}

fn assert_fact_sticky_none(engine: &WorldEngine, win: &str) {
    assert_eq!(
        engine
            .world
            .staged
            .facts
            .get(&WindowId(win.to_owned()))
            .and_then(|fact| fact.sticky),
        None,
        "{win} never rewrites raw sticky facts"
    );
}

#[test]
fn sticky_on_decorates_visibility_with_reply_rev() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![sup_fact("win-a", "out-a", 0)]));
    let reply = accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![sup_fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let row = desire(&reply, "win-a");
    assert_eq!(
        row.visibility,
        Some(VisibilityTarget {
            shown: true,
            revision: reply.state_revision,
            fallback: false,
        })
    );
    assert_eq!(row.visibility_authority, ScopeAuthority::Controlled);
    assert!(row.state.is_empty(), "no state writes on this lane");
    assert_eq!(
        engine
            .world
            .intent
            .sticky_visible_rev
            .get(&WindowId("win-a".to_owned())),
        Some(&reply.state_revision)
    );
    assert_fact_sticky_none(&engine, "win-a");
    // The legacy wire-encoding assertion has no v4 core counterpart (the
    // canonical reply encoder is legacy-typed): the typed assertions above
    // already pin the composed target, authority, revision, and the empty
    // state lane.
}

#[test]
fn view_change_without_a_save_keeps_visibility_rev_stable() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![sup_fact("win-a", "out-a", 0)]));
    let reply = accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![sup_fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let rev = reply.state_revision;
    assert_eq!(
        desire(&reply, "win-a").visibility_authority,
        ScopeAuthority::Controlled
    );
    // Record-free view change: no save may emit and the home must not
    // move the sticky window off its output.
    let moved = accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![sup_fact("win-a", "out-a", 0)],
            WorldCommand::SelectTrailing { output: None },
        ),
    );
    assert_eq!(moved.intent_desired.len(), 1, "view change stages no save");
    assert_eq!(
        moved.intent_desired[0].data,
        Some(IntentData::new(Some(true), Some(false)))
    );
    assert_eq!(
        engine
            .world
            .intent
            .sticky_visible_rev
            .get(&WindowId("win-a".to_owned())),
        Some(&rev),
        "observation never renews the stable rev"
    );
    let row = desire(&moved, "win-a");
    assert_eq!(
        row.visibility,
        Some(VisibilityTarget {
            shown: true,
            revision: rev,
            fallback: false,
        })
    );
    assert_eq!(row.visibility_authority, ScopeAuthority::Controlled);
    assert_eq!(row.output, OutputId("out-a".to_owned()));
    assert!(row.state.is_empty());
    assert_fact_sticky_none(&engine, "win-a");
}

#[test]
fn suppression_hold_then_recovery_keeps_the_same_rev() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![sup_fact("win-a", "out-a", 0)]));
    let reply = accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![sup_fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let rev = reply.state_revision;
    let mut denied = sup_fact("win-a", "out-a", 0);
    denied.suppression_available = Some(false);
    let held = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![denied],
            vec![],
            "",
            None,
            None,
        ),
    );
    assert_eq!(held.intent_desired.len(), 1);
    assert_eq!(
        held.intent_desired[0].data,
        Some(IntentData::new(Some(true), Some(false)))
    );
    let row = desire(&held, "win-a");
    assert_eq!(
        row.visibility,
        Some(VisibilityTarget {
            shown: true,
            revision: rev,
            fallback: false,
        }),
        "gated rows retain the stable target"
    );
    assert_ne!(
        row.visibility_authority,
        ScopeAuthority::Controlled,
        "suppression false never controls"
    );
    let mut unknown = sup_fact("win-a", "out-a", 0);
    unknown.suppression_available = None;
    let unknown_reply = accepted(
        &mut engine,
        &report_full(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![unknown],
            vec![],
            "",
            None,
            None,
        ),
    );
    assert_ne!(
        desire(&unknown_reply, "win-a").visibility_authority,
        ScopeAuthority::Controlled,
        "suppression null never controls"
    );
    assert_eq!(
        desire(&unknown_reply, "win-a").visibility,
        Some(VisibilityTarget {
            shown: true,
            revision: rev,
            fallback: false,
        })
    );
    let recovered = accepted(
        &mut engine,
        &report_full(
            5,
            5,
            vec![screen("out-a", 0)],
            vec![sup_fact("win-a", "out-a", 0)],
            vec![],
            "",
            None,
            None,
        ),
    );
    let row = desire(&recovered, "win-a");
    assert_eq!(row.visibility_authority, ScopeAuthority::Controlled);
    assert_eq!(
        row.visibility,
        Some(VisibilityTarget {
            shown: true,
            revision: rev,
            fallback: false,
        }),
        "recovery reuses the same stable rev"
    );
    assert_eq!(
        engine
            .world
            .intent
            .sticky_visible_rev
            .get(&WindowId("win-a".to_owned())),
        Some(&rev)
    );
    assert_fact_sticky_none(&engine, "win-a");
    assert!(row.state.is_empty());
}

#[test]
fn gated_windows_never_control_visibility() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![sup_fact("win-a", "out-a", 0)]));
    let reply = accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![sup_fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let rev = reply.state_revision;
    // Unknown maximized never defaults false: held, same stable target.
    let mut unknown_max = sup_fact("win-a", "out-a", 0);
    unknown_max.maximized = None;
    let gated = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![unknown_max],
            vec![],
            "",
            None,
            None,
        ),
    );
    assert_ne!(
        desire(&gated, "win-a").visibility_authority,
        ScopeAuthority::Controlled
    );
    assert_eq!(
        desire(&gated, "win-a").visibility,
        Some(VisibilityTarget {
            shown: true,
            revision: rev,
            fallback: false,
        })
    );
    // Minimized never controls.
    let mut minimized = sup_fact("win-a", "out-a", 0);
    minimized.minimized = Some(true);
    let gated = accepted(
        &mut engine,
        &report_full(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![minimized],
            vec![],
            "",
            None,
            None,
        ),
    );
    assert_ne!(
        desire(&gated, "win-a").visibility_authority,
        ScopeAuthority::Controlled
    );
    assert_eq!(
        desire(&gated, "win-a").visibility,
        Some(VisibilityTarget {
            shown: true,
            revision: rev,
            fallback: false,
        })
    );
    // Gesture barrier never controls.
    let mut barrier = report_full(
        5,
        5,
        vec![screen("out-a", 0)],
        vec![sup_fact("win-a", "out-a", 0)],
        vec![],
        "",
        None,
        None,
    );
    barrier.gesture_barrier = true;
    let gated = accepted(&mut engine, &barrier);
    let row = desire(&gated, "win-a");
    assert_ne!(row.visibility_authority, ScopeAuthority::Controlled);
    assert_eq!(
        row.visibility,
        Some(VisibilityTarget {
            shown: true,
            revision: rev,
            fallback: false,
        })
    );
    assert!(row.state.is_empty());
    // Held scope (retained sibling turns unreadable, holding the shared
    // scope) never controls.
    accepted(
        &mut engine,
        &report_full(
            6,
            6,
            vec![screen("out-a", 0)],
            vec![
                sup_fact("win-a", "out-a", 0),
                sup_fact("win-b", "out-a", 100),
            ],
            vec![],
            "",
            None,
            None,
        ),
    );
    let mut unreadable_sibling = sup_fact("win-b", "out-a", 100);
    unreadable_sibling.rect = None;
    let gated = accepted(
        &mut engine,
        &report_full(
            7,
            7,
            vec![screen("out-a", 0)],
            vec![sup_fact("win-a", "out-a", 0), unreadable_sibling],
            vec![],
            "",
            None,
            None,
        ),
    );
    assert_ne!(
        desire(&gated, "win-a").visibility_authority,
        ScopeAuthority::Controlled
    );
    assert_eq!(
        desire(&gated, "win-a").visibility,
        Some(VisibilityTarget {
            shown: true,
            revision: rev,
            fallback: false,
        })
    );
    assert_eq!(
        engine
            .world
            .intent
            .sticky_visible_rev
            .get(&WindowId("win-a".to_owned())),
        Some(&rev)
    );
    assert_fact_sticky_none(&engine, "win-a");
}

#[test]
fn visibility_stays_on_the_owning_output_only() {
    let mut engine = composed_engine();
    accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![
                sup_fact("win-a", "out-a", 0),
                sup_fact("win-b", "out-b", 800),
            ],
            vec![],
            "",
            None,
            None,
        ),
    );
    let reply = accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![
                sup_fact("win-a", "out-a", 0),
                sup_fact("win-b", "out-b", 800),
            ],
            vec![],
            "",
            Some(1),
            Some(set_sticky("win-a", true)),
        ),
    );
    let sticky_row = desire(&reply, "win-a");
    assert_eq!(sticky_row.output, OutputId("out-a".to_owned()));
    assert_eq!(
        sticky_row.visibility,
        Some(VisibilityTarget {
            shown: true,
            revision: reply.state_revision,
            fallback: false,
        })
    );
    assert_eq!(sticky_row.visibility_authority, ScopeAuthority::Controlled);
    let plain_row = desire(&reply, "win-b");
    assert_eq!(plain_row.visibility, None, "ordinary rows stay untouched");
    assert_eq!(plain_row.visibility_authority, ScopeAuthority::Untouched);
    assert!(
        reply
            .windows
            .iter()
            .filter(|row| row.lifetime == WindowId("win-a".to_owned()))
            .all(|row| row.output == OutputId("out-a".to_owned())),
        "sticky target never leaks onto the second output"
    );
    assert!(sticky_row.state.is_empty() && plain_row.state.is_empty());
    assert_fact_sticky_none(&engine, "win-a");
    assert_fact_sticky_none(&engine, "win-b");
}

#[test]
fn restore_admits_a_visibility_target_without_a_save() {
    let mut engine = composed_engine();
    let mut boot = bootstrap(vec![sup_float("win-a", "out-a", 0, 0)]);
    boot.intent_records = vec![IntentRecord {
        win: WindowId("win-a".to_owned()),
        data: encode_intent_data(&IntentData::new(None, Some(true))),
    }];
    let reply = accepted(&mut engine, &boot);
    assert_eq!(reply.intent_desired.len(), 1, "restore stages no save");
    assert_eq!(
        reply.intent_desired[0].data,
        Some(IntentData::new(None, Some(true)))
    );
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId("win-a".to_owned())),
        Some(&true)
    );
    assert_eq!(
        engine
            .world
            .intent
            .sticky_visible_rev
            .get(&WindowId("win-a".to_owned())),
        Some(&reply.state_revision),
        "first safe admission initializes the stable rev"
    );
    let row = desire(&reply, "win-a");
    assert_eq!(
        row.visibility,
        Some(VisibilityTarget {
            shown: true,
            revision: reply.state_revision,
            fallback: false,
        })
    );
    assert_eq!(row.visibility_authority, ScopeAuthority::Controlled);
    assert!(row.state.is_empty());
    assert_fact_sticky_none(&engine, "win-a");
}

#[test]
fn sticky_reply_bound_rejects_before_mutation_and_small_retry_wins() {
    // Pre-mutation REPLY bound refusal driven by the new sticky reserves
    // (the save row plus the composed-show lanes), not the request-size
    // gate: the local format-neutral gate observes the exact preflight
    // facts and command, refuses before any mutation, and the same command
    // sequence still wins once the gate allows the smaller retry. Protocol
    // byte-sizing crossings live in `tiler-protocol/tests/world_envelope_budget.rs`.
    use crate::world_engine::{
        AdmissionGateDecision, CoreAdmissionGate, ExactInnerCheck, ExactInnerDecision,
        FutureReserveGateFacts, KIND_REPLY_SIZE, PreflightGateFacts,
    };
    use std::cell::{Cell, RefCell};

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct ObservedPreflight {
        effective_command: Option<WorldCommand>,
        effective_queued_len: usize,
        domain_count: usize,
        screen_count: usize,
        staged_window_count: usize,
        retained_publish_footprint: usize,
        intent_desired_count: usize,
        home_intent_count: usize,
        windows_len: usize,
        held_windows_len: usize,
    }

    struct LocalStickyPreflightGate {
        refuse_preflight: Cell<bool>,
        observed: RefCell<Option<ObservedPreflight>>,
    }

    impl LocalStickyPreflightGate {
        fn new(refuse_preflight: bool) -> Self {
            Self {
                refuse_preflight: Cell::new(refuse_preflight),
                observed: RefCell::new(None),
            }
        }
    }

    impl CoreAdmissionGate for LocalStickyPreflightGate {
        fn check_request_size(&self, _report: &WorldReportV4) -> AdmissionGateDecision {
            AdmissionGateDecision::Allow
        }

        fn check_preflight(
            &self,
            report: &WorldReportV4,
            facts: &PreflightGateFacts<'_>,
        ) -> AdmissionGateDecision {
            *self.observed.borrow_mut() = Some(ObservedPreflight {
                effective_command: facts.effective_command.cloned(),
                effective_queued_len: facts.effective_queued.len(),
                domain_count: facts.domain_count,
                screen_count: facts.screen_count,
                staged_window_count: facts.staged_window_count,
                retained_publish_footprint: facts.retained_publish_footprint,
                intent_desired_count: facts.intent_desired_count,
                home_intent_count: facts.home_intent_count,
                windows_len: report.windows.len(),
                held_windows_len: report.held_windows.len(),
            });
            if self.refuse_preflight.get() {
                AdmissionGateDecision::Refuse
            } else {
                AdmissionGateDecision::Allow
            }
        }

        fn check_exact_inner(
            &self,
            _reply: &crate::world_report::WorldReplyV4,
        ) -> ExactInnerDecision {
            ExactInnerDecision::Allow(ExactInnerCheck::new(0))
        }

        fn check_future_reserve(
            &self,
            _reply: &crate::world_report::WorldReplyV4,
            _facts: &FutureReserveGateFacts,
            _exact: ExactInnerCheck,
        ) -> AdmissionGateDecision {
            AdmissionGateDecision::Allow
        }
    }

    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![sup_fact("win-a", "out-a", 0)]));
    let logical = engine.world.layout.domain_keys().len();
    let staged = engine.world.staged.facts.len() + engine.world.staged.held_windows.len();
    let retained = engine.world.retained_publish_footprint();
    let report = cmd(
        2,
        1,
        vec![sup_fact("win-a", "out-a", 0), cfact("win-b", "out-a", 400)],
        set_sticky("win-a", true),
    );
    let revision = engine.state_revision();
    let sticky = engine.world.intent.restored_sticky.clone();
    let saved = engine.world.intent.intent_desired.clone();
    let gate = LocalStickyPreflightGate::new(true);
    let res = engine
        .handle_report_with_gate_and_prepare(&report, &[], &gate, |_| {
            Ok::<(), std::convert::Infallible>(())
        })
        .unwrap_or_else(|e| match e {});
    assert!(
        res.dispositions
            .iter()
            .all(|d| d.disposition == crate::world_report::CommandDisposition::NotRun)
    );
    match res.outcome {
        WorldOutcome::Rejected { kind, .. } => {
            assert_eq!(kind, KIND_REPLY_SIZE);
        }
        other => panic!("expected reply-oversize, got {other:?}"),
    }
    assert_eq!(
        *gate.observed.borrow(),
        Some(ObservedPreflight {
            effective_command: Some(set_sticky("win-a", true)),
            effective_queued_len: 0,
            domain_count: logical,
            screen_count: 1,
            staged_window_count: staged,
            retained_publish_footprint: retained,
            intent_desired_count: 0,
            home_intent_count: 0,
            windows_len: 2,
            held_windows_len: 0,
        })
    );
    assert_eq!(engine.state_revision(), revision, "refusal mutates nothing");
    assert!(
        engine.world.command_highwater.is_none(),
        "command unconsumed"
    );
    assert_eq!(
        engine.world.intent.restored_sticky, sticky,
        "provenance intact"
    );
    assert_eq!(
        engine.world.intent.intent_desired, saved,
        "no staged save leaks"
    );
    // The same command sequence still wins once the gate allows the smaller
    // retry: it publishes the sticky save and the composed show.
    gate.refuse_preflight.set(false);
    let retry = cmd(
        2,
        1,
        vec![sup_fact("win-a", "out-a", 0)],
        set_sticky("win-a", true),
    );
    let retry_outcome = engine
        .handle_report_with_gate_and_prepare(&retry, &[], &gate, |_| {
            Ok::<(), std::convert::Infallible>(())
        })
        .unwrap_or_else(|e| match e {})
        .outcome;
    let reply = match retry_outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted retry, got {other:?}"),
    };
    assert_eq!(
        *gate.observed.borrow(),
        Some(ObservedPreflight {
            effective_command: Some(set_sticky("win-a", true)),
            effective_queued_len: 0,
            domain_count: logical,
            screen_count: 1,
            staged_window_count: staged,
            retained_publish_footprint: retained,
            intent_desired_count: 0,
            home_intent_count: 0,
            windows_len: 1,
            held_windows_len: 0,
        })
    );
    assert_eq!(
        (*reply.intent_desired[0].data.as_ref().expect("save")),
        IntentData::new(Some(true), Some(false))
    );
    let row = desire(&reply, "win-a");
    assert_eq!(
        row.visibility,
        Some(VisibilityTarget {
            shown: true,
            revision: reply.state_revision,
            fallback: false,
        })
    );
    assert_eq!(row.visibility_authority, ScopeAuthority::Controlled);
    assert!(row.state.is_empty());
}

#[test]
fn toggle_float_clears_sticky_on_the_current_workspace_for_both_priors() {
    for prior in [false, true] {
        let mut engine = composed_engine();
        accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
        let mut seq = 2;
        let mut cmd_seq = 1;
        if prior {
            accepted(
                &mut engine,
                &cmd(
                    seq,
                    cmd_seq,
                    vec![cfact("win-a", "out-a", 0)],
                    toggle_float("win-a"),
                ),
            );
            seq += 1;
            cmd_seq += 1;
        }
        accepted(
            &mut engine,
            &cmd(
                seq,
                cmd_seq,
                vec![cfact("win-a", "out-a", 0)],
                set_sticky("win-a", true),
            ),
        );
        seq += 1;
        cmd_seq += 1;
        accepted(
            &mut engine,
            &cmd(
                seq,
                cmd_seq,
                vec![cfact("win-a", "out-a", 0)],
                WorldCommand::SelectTrailing { output: None },
            ),
        );
        let current = engine
            .tx_ro(|tx| tx.effective_view(&OutputId("out-a".to_owned())))
            .expect("trailing view");
        seq += 1;
        cmd_seq += 1;
        let (_reply, settlements) = accepted_with_settlements(
            &mut engine,
            &cmd(
                seq,
                cmd_seq,
                vec![cfact("win-a", "out-a", 0)],
                toggle_float("win-a"),
            ),
        );
        assert_eq!(settlements.len(), 1);
        match &settlements[0].disposition {
            crate::world_report::CommandDisposition::Executed(Some(CommandResult::Float {
                window,
                rect,
                no_space,
            })) => {
                assert_eq!(window.0, "win-a");
                assert!(rect.is_none());
                assert!(!no_space);
            }
            other => panic!("prior {prior}: expected tile float result, got {other:?}"),
        }
        let id = WindowId("win-a".to_owned());
        assert_eq!(
            engine
                .world
                .workspace
                .members
                .get(&id)
                .expect("member")
                .home
                .workspace
                .0,
            current,
            "prior {prior} tiles at the current workspace"
        );
        assert_eq!(
            engine
                .tx_ro(|tx| tx.staged_homing(&id))
                .expect("homing")
                .workspace
                .0,
            current,
            "prior {prior} homing follows the current workspace"
        );
        assert!(is_tiled(&engine, "win-a"), "prior {prior} tiles");
        assert!(!is_floated(&engine, "win-a"), "prior {prior} leaves float");
        assert_eq!(
            staged_save(&engine, "win-a"),
            IntentData::new(Some(false), None),
            "prior {prior} saves the tile base"
        );
        // Source cleanup: no stale minimized slot survives the move and no
        // sticky provenance leaks.
        assert!(
            !engine
                .world
                .intent
                .restored_sticky
                .contains_key(&WindowId("win-a".to_owned())),
            "prior {prior} clears sticky"
        );
    }
}

#[test]
fn toggle_float_from_a_floating_source_still_tiles_the_current_workspace() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![cfact("win-a", "out-a", 0)],
            WorldCommand::SelectTrailing { output: None },
        ),
    );
    let current = engine
        .tx_ro(|tx| tx.effective_view(&OutputId("out-a".to_owned())))
        .expect("trailing view");
    // Float the source workspace after the sticky move: the blanket source
    // refusal must not fire; mode policy on the destination still tiles.
    accepted(
        &mut engine,
        &cmd(
            4,
            3,
            vec![cfact("win-a", "out-a", 0)],
            WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId("ws-1".to_owned()),
                tiled: false,
            },
        ),
    );
    assert!(
        engine
            .world
            .floating_scopes
            .iter()
            .any(|key| key.workspace.0 == "ws-1")
    );
    let (_reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            5,
            4,
            vec![cfact("win-a", "out-a", 0)],
            toggle_float("win-a"),
        ),
    );
    assert_eq!(settlements.len(), 1);
    match &settlements[0].disposition {
        crate::world_report::CommandDisposition::Executed(Some(CommandResult::Float {
            rect: None,
            no_space: false,
            ..
        })) => {}
        other => panic!("expected tile float result, got {other:?}"),
    }
    let id = WindowId("win-a".to_owned());
    assert_eq!(
        engine
            .world
            .workspace
            .members
            .get(&id)
            .expect("member")
            .home
            .workspace
            .0,
        current
    );
    assert!(is_tiled(&engine, "win-a"));
    assert_eq!(
        staged_save(&engine, "win-a"),
        IntentData::new(Some(false), None)
    );
}

#[test]
fn toggle_float_into_a_floating_destination_lands_float_with_tile_base() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![cfact("win-a", "out-a", 0)],
            WorldCommand::SelectTrailing { output: None },
        ),
    );
    let current = engine
        .tx_ro(|tx| tx.effective_view(&OutputId("out-a".to_owned())))
        .expect("trailing view");
    accepted(
        &mut engine,
        &cmd(
            4,
            3,
            vec![cfact("win-a", "out-a", 0)],
            WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(current.clone()),
                tiled: false,
            },
        ),
    );
    let (_reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            5,
            4,
            vec![cfact("win-a", "out-a", 0)],
            toggle_float("win-a"),
        ),
    );
    assert_eq!(settlements.len(), 1);
    match &settlements[0].disposition {
        crate::world_report::CommandDisposition::Executed(Some(CommandResult::Float {
            window,
            rect,
            no_space,
        })) => {
            assert_eq!(window.0, "win-a");
            assert!(rect.is_none());
            assert!(!no_space);
        }
        other => panic!("expected float landing result, got {other:?}"),
    }
    let id = WindowId("win-a".to_owned());
    assert_eq!(
        engine
            .world
            .workspace
            .members
            .get(&id)
            .expect("member")
            .home
            .workspace
            .0,
        current
    );
    // Workspace-driven float landing: home on the floating scope with no
    // session, no explicit-float mark, and the tile base saved.
    assert!(
        !engine.world.intent.restored_floats.contains(&id),
        "tile base carries no explicit-float mark"
    );
    assert_eq!(
        staged_save(&engine, "win-a"),
        IntentData::new(Some(false), None),
        "base tile intent is saved under the float landing"
    );
    let dest = engine.tx_ro(|tx| tx.staged_homing(&id)).expect("homing");
    assert!(
        !engine.world.layout.contains_domain(&dest),
        "no forced session"
    );
    // Retiling restores the saved tile base.
    accepted(
        &mut engine,
        &cmd(
            6,
            5,
            vec![cfact("win-a", "out-a", 0)],
            WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(current.clone()),
                tiled: true,
            },
        ),
    );
    accepted(
        &mut engine,
        &report_full(
            7,
            7,
            vec![screen("out-a", 0)],
            vec![cfact("win-a", "out-a", 0)],
            vec![],
            "",
            None,
            None,
        ),
    );
    assert!(is_tiled(&engine, "win-a"), "retile restores the tile base");
    assert!(!engine.world.intent.restored_floats.contains(&id));
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&id)
            .and_then(|e| e.as_ref()),
        Some(&IntentData::new(Some(false), None))
    );
}

#[test]
fn set_sticky_off_prior_false_with_transient_origin_tiles_via_explicit() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId("win-a".to_owned())),
        Some(&false)
    );
    // The raw origin turns transient while sticky: convergence alone keeps
    // classifying float, so off-to-tile must ride the explicit event rather
    // than refuse.
    let (_reply, settlements) = accepted_with_settlements(
        &mut engine,
        &cmd(
            3,
            2,
            vec![cfloat("win-a", "out-a", 0, 0)],
            set_sticky("win-a", false),
        ),
    );
    assert_eq!(settlements.len(), 1);
    assert!(
        matches!(
            settlements[0].disposition,
            crate::world_report::CommandDisposition::Executed(None)
        ),
        "off carries no float result"
    );
    assert!(
        !engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert!(is_tiled(&engine, "win-a"), "transient origin still tiles");
    assert!(!is_floated(&engine, "win-a"));
    assert_eq!(
        staged_save(&engine, "win-a"),
        IntentData::new(Some(false), None)
    );
}

#[test]
fn sticky_on_refuses_when_the_joint_ledger_is_full_without_mutation() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    for i in 0..crate::world_report::MAX_INTENT_RECORDS {
        engine.world.intent.pending_intent.insert(
            WindowId(format!("win-fill-{i:05}")),
            IntentData::new(Some(false), None),
        );
    }
    assert_eq!(
        engine.tx_ro(|tx| tx.intent_ledger_used()),
        crate::world_report::MAX_INTENT_RECORDS
    );
    let revision = engine.state_revision();
    let sticky = engine.world.intent.restored_sticky.clone();
    let saved = engine.world.intent.intent_desired.clone();
    match engine.handle_report(
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
        &[],
    ) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    CommandRejectKind::OperationRefused
                ),
                "expected joint-cap refusal"
            );
        }
        (other, _) => panic!("expected joint-cap refusal, got {other:?}"),
    }
    assert_eq!(engine.state_revision(), revision + 1, "refusal issues");
    assert_eq!(engine.world.command_highwater, Some(1), "command consumed");
    assert_eq!(
        engine.world.intent.restored_sticky, sticky,
        "no provenance leaks"
    );
    assert_eq!(engine.world.intent.intent_desired, saved, "no save leaks");
}

#[test]
fn sticky_on_refuses_when_saved_knowledge_is_full_without_mutation() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    for i in 0..crate::world_report::MAX_INTENT_DESIRED {
        engine.world.intent.intent_desired.insert(
            WindowId(format!("win-saved-{i:05}")),
            Some(IntentData::new(Some(false), None)),
        );
    }
    let revision = engine.state_revision();
    let highwater = engine.world.command_highwater;
    let cached = engine.last_reply_v4().clone();
    let refused_obs = cmd(
        2,
        1,
        vec![cfact("win-a", "out-a", 0)],
        set_sticky("win-a", true),
    );
    match engine.handle_report(&refused_obs, &[]).0 {
        WorldOutcome::Rejected { kind, message } => {
            assert_eq!(kind, crate::world_engine::KIND_SNAPSHOT);
            assert_eq!(message, "section-over-cap");
        }
        other => panic!("expected transactional cap refusal, got {other:?}"),
    }
    assert_eq!(
        engine.state_revision(),
        revision,
        "refusal advances nothing"
    );
    assert_eq!(
        engine.world.command_highwater, highwater,
        "refusal consumes nothing"
    );
    assert_eq!(
        engine.world.intent.intent_desired.len(),
        crate::world_report::MAX_INTENT_DESIRED,
        "refusal mutates no ledger"
    );
    assert!(
        !engine.world.intent.sticky_saved_incomplete,
        "transactional refusal never latches incomplete"
    );
    assert_eq!(engine.last_reply_v4(), cached, "refusal preserves cache");
}

#[test]
fn visibility_unsupported_maximize_null_stays_controlled() {
    // Contract-valid absent `maximized: null` with `maximize: false` must
    // not hold the composed show.
    let caps = HostCapabilities {
        native_sticky: false,
        window_suppression: true,
        maximize: false,
        ..Default::default()
    };
    let mut engine = WorldEngine::new_test_bound_with_capabilities("gen-1", "adapter-1", caps)
        .expect("generation");
    let mut row = sup_fact("win-a", "out-a", 0);
    row.maximized = None;
    accepted(&mut engine, &bootstrap(vec![row.clone()]));
    let reply = accepted(
        &mut engine,
        &cmd(2, 1, vec![row], set_sticky("win-a", true)),
    );
    let shown = desire(&reply, "win-a");
    assert_eq!(
        shown.visibility,
        Some(VisibilityTarget {
            shown: true,
            revision: reply.state_revision,
            fallback: false,
        })
    );
    assert_eq!(shown.visibility_authority, ScopeAuthority::Controlled);
}

#[test]
fn visibility_supported_maximize_null_holds_frame_only() {
    // Supported-but-null `maximized` holds the dependent lane: the stable
    // target is retained with a non-Controlled authority.
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![sup_fact("win-a", "out-a", 0)]));
    let reply = accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![sup_fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let rev = reply.state_revision;
    assert_eq!(
        desire(&reply, "win-a").visibility_authority,
        ScopeAuthority::Controlled
    );
    let mut unknown_max = sup_fact("win-a", "out-a", 0);
    unknown_max.maximized = None;
    let gated = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![unknown_max],
            vec![],
            "",
            None,
            None,
        ),
    );
    assert_eq!(gated.intent_desired.len(), 1);
    assert_eq!(
        gated.intent_desired[0].data,
        Some(IntentData::new(Some(true), Some(false)))
    );
    let row = desire(&gated, "win-a");
    assert_eq!(
        row.visibility,
        Some(VisibilityTarget {
            shown: true,
            revision: rev,
            fallback: false,
        }),
        "gated rows retain the stable target"
    );
    assert_ne!(
        row.visibility_authority,
        ScopeAuthority::Controlled,
        "supported null never controls"
    );
}

#[test]
fn visibility_owned_unavailable_null_stays_controlled() {
    // `owned` listed unavailable skips the gate: null must not hold.
    let caps = HostCapabilities {
        native_sticky: false,
        window_suppression: true,
        maximize: true,
        unavailable_facts: vec![crate::connection::FactName::Owned],
        ..Default::default()
    };
    let mut engine = WorldEngine::new_test_bound_with_capabilities("gen-1", "adapter-1", caps)
        .expect("generation");
    let mut row = sup_fact("win-a", "out-a", 0);
    row.owned = None;
    accepted(&mut engine, &bootstrap(vec![row.clone()]));
    let reply = accepted(
        &mut engine,
        &cmd(2, 1, vec![row], set_sticky("win-a", true)),
    );
    let shown = desire(&reply, "win-a");
    assert_eq!(
        shown.visibility,
        Some(VisibilityTarget {
            shown: true,
            revision: reply.state_revision,
            fallback: false,
        })
    );
    assert_eq!(shown.visibility_authority, ScopeAuthority::Controlled);
}

#[test]
fn visibility_owned_supported_null_holds_frame_only() {
    // Supported-but-null `owned` holds: same stable target, no control.
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![sup_fact("win-a", "out-a", 0)]));
    let reply = accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![sup_fact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    let rev = reply.state_revision;
    let mut unknown_owned = sup_fact("win-a", "out-a", 0);
    unknown_owned.owned = None;
    let gated = accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![unknown_owned],
            vec![],
            "",
            None,
            None,
        ),
    );
    assert_eq!(gated.intent_desired.len(), 1);
    assert_eq!(
        gated.intent_desired[0].data,
        Some(IntentData::new(Some(true), Some(false)))
    );
    let row = desire(&gated, "win-a");
    assert_eq!(
        row.visibility,
        Some(VisibilityTarget {
            shown: true,
            revision: rev,
            fallback: false,
        })
    );
    assert_ne!(
        row.visibility_authority,
        ScopeAuthority::Controlled,
        "supported owned-null never controls"
    );
}

#[test]
fn sticky_on_replaces_superseded_block_at_exact_cap() {
    // A superseded save block is removed on candidate success before the
    // joint cap check, so block-to-provenance transfer at exactly MAX
    // holds steady instead of refusing.
    use crate::world_report::MAX_INTENT_RECORDS;
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    engine
        .world
        .intent
        .intent_sticky_blocks
        .insert(WindowId("win-a".to_owned()));
    for i in 0..(MAX_INTENT_RECORDS - 1) {
        engine.world.intent.pending_intent.insert(
            WindowId(format!("win-fill-{i:05}")),
            IntentData::new(Some(false), None),
        );
    }
    assert_eq!(
        engine.tx_ro(|tx| tx.intent_ledger_used()),
        MAX_INTENT_RECORDS
    );
    // Incomplete inventory keeps the filler lifetimes live (no proven
    // departure prunes them) while the sticky transition still runs.
    let mut command = cmd(
        2,
        1,
        vec![cfact("win-a", "out-a", 0)],
        set_sticky("win-a", true),
    );
    command.inventory_complete = false;
    let (_reply, settlements) = accepted_with_settlements(&mut engine, &command);
    assert_eq!(settlements.len(), 1);
    assert!(matches!(
        settlements[0].disposition,
        crate::world_report::CommandDisposition::Executed(None)
    ));
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId("win-a".to_owned())),
        Some(&false)
    );
    assert!(
        !engine
            .world
            .intent
            .intent_sticky_blocks
            .contains(&WindowId("win-a".to_owned())),
        "superseded block removed"
    );
    assert_eq!(
        engine.tx_ro(|tx| tx.intent_ledger_used()),
        MAX_INTENT_RECORDS,
        "transfer holds the joint count steady"
    );
    assert!(
        !engine.world.intent.intent_sticky_saturated,
        "latch untouched"
    );
    assert_eq!(
        staged_save(&engine, "win-a"),
        IntentData::new(Some(true), Some(false))
    );
}

#[test]
fn sticky_clear_refuses_whole_candidate_when_no_space_and_smaller_retry_wins() {
    // Tiny zero-gap exhaustion, same geometry as the ordinary
    // `no_space_retry_emits_no_save_and_stays_float` witness: the seed
    // capacity-floats one window; sticky-on adopts that float, and the
    // sticky clear rides the explicit `ToggleFloat` event (transient
    // echo) which re-floats for lack of space. The no-space outcome
    // refuses the whole candidate with no false tile save; the same
    // command retries smaller (one filler closed) and tiles with its
    // save.
    use crate::connection::RawSettingValue;
    use crate::geometry::Rect;
    let engine_of = || {
        WorldEngine::new_test_bound_with_initial_settings(
            "gen-1",
            "adapter-1",
            composed_caps(),
            vec![("outer".to_owned(), RawSettingValue::Number(0.0))],
        )
        .expect("generation")
    };
    let tiny = || crate::world_report::ScreenReport {
        output: OutputId("out-a".to_owned()),
        full_rect: Some(Rect {
            x: 0,
            y: 0,
            w: 10,
            h: 10,
        }),
        work_area: Some(Rect {
            x: 0,
            y: 0,
            w: 10,
            h: 10,
        }),
        complete: true,
        scale: 1.0,
        identity: crate::world_report::OutputIdentity::unknown(),
    };
    let tiny_report = |seq: u64, windows: Vec<WindowFact>| {
        report_full(seq, seq, vec![tiny()], windows, vec![], "", None, None)
    };
    let tiny_cmd = |seq: u64, cseq: u64, windows: Vec<WindowFact>, command: WorldCommand| {
        report_full(
            seq,
            seq,
            vec![tiny()],
            windows,
            vec![],
            "",
            Some(cseq),
            Some(command),
        )
    };
    let mut engine = engine_of();
    let seed: Vec<WindowFact> = (0..5)
        .map(|i| cfact(&format!("w{i}"), "out-a", i * 10))
        .collect();
    let first = accepted(&mut engine, &tiny_report(1, seed.clone()));
    let victim = first
        .windows
        .iter()
        .find(|row| row.floating)
        .map(|row| row.lifetime.0.clone())
        .expect("exhaustion floats one window");
    accepted(
        &mut engine,
        &tiny_cmd(2, 1, seed.clone(), set_sticky(&victim, true)),
    );
    assert!(is_floated(&engine, &victim));
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId(victim.clone())),
        Some(&true),
        "sticky adopts the capacity float"
    );
    // The clear echoes the floated observation, so it rides the explicit
    // event exactly like the ordinary witness.
    let echo: Vec<WindowFact> = seed
        .iter()
        .map(|w| {
            let mut w = w.clone();
            if w.window.0 == victim {
                w.transient = Some(true);
            }
            w
        })
        .collect();
    let revision = engine.state_revision();
    let highwater = engine.world.command_highwater;
    let sticky = engine.world.intent.restored_sticky.clone();
    let saved = engine.world.intent.intent_desired.clone();
    match engine.handle_report(&tiny_cmd(3, 2, echo.clone(), toggle_float(&victim)), &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    CommandRejectKind::OperationRefused
                ),
                "expected no-space refusal"
            );
        }
        (other, _) => panic!("expected no-space refusal, got {other:?}"),
    }
    assert_eq!(engine.state_revision(), revision + 1, "refusal issues");
    assert_eq!(
        engine.world.command_highwater,
        Some(2),
        "refused sequence still consumes"
    );
    assert_eq!(highwater, Some(1), "sticky-on consumed its own sequence");
    assert_eq!(
        engine.world.intent.restored_sticky, sticky,
        "sticky retained"
    );
    assert_eq!(
        engine.world.intent.intent_desired, saved,
        "no false save staged"
    );
    assert!(is_floated(&engine, &victim), "victim stays floated");
    assert!(!is_tiled(&engine, &victim), "never retiled by refusal");
    // Smaller retry: the closed filler frees one tile slot; the same
    // command sequence tiles with its save.
    let dropped = seed
        .iter()
        .map(|w| w.window.0.clone())
        .find(|name| *name != victim)
        .expect("a filler to close");
    let smaller: Vec<WindowFact> = echo.into_iter().filter(|w| w.window.0 != dropped).collect();
    let (retry, retry_settlements) =
        accepted_with_settlements(&mut engine, &tiny_cmd(4, 3, smaller, toggle_float(&victim)));
    assert_eq!(retry_settlements.len(), 1);
    match &retry_settlements[0].disposition {
        crate::world_report::CommandDisposition::Executed(Some(CommandResult::Float {
            rect: None,
            no_space: false,
            ..
        })) => {}
        other => panic!("expected tile float result, got {other:?}"),
    }
    assert!(is_tiled(&engine, &victim));
    assert_eq!(
        (*retry.intent_desired[0].data.as_ref().expect("save")),
        IntentData::new(Some(false), None)
    );
}

#[test]
fn null_null_import_caches_exact_saved_without_pending_authority() {
    let mut engine = composed_engine();
    let data = encode_intent_data(&IntentData::new(None, None));
    let mut boot = bootstrap(vec![cfact("win-n", "out-a", 0)]);
    boot.intent_records = vec![IntentRecord {
        win: WindowId("win-n".to_owned()),
        data,
    }];
    boot.inventory_complete = false;
    accepted(&mut engine, &boot);
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-n".to_owned()))
            .and_then(|e| e.as_ref()),
        Some(&IntentData::new(None, None)),
        "null/null exact shape cached"
    );
    assert!(
        !engine
            .world
            .intent
            .pending_intent
            .contains_key(&WindowId("win-n".to_owned())),
        "null/null confers no restore authority"
    );
    assert!(
        !engine
            .world
            .intent
            .intent_conflicts
            .contains(&WindowId("win-n".to_owned())),
        "null/null is not a conflict"
    );
    assert!(
        !engine.world.intent.sticky_saved_incomplete,
        "null/null hit never latches"
    );
}

#[test]
fn conflicting_import_drops_bogus_first_saved_and_latches() {
    let mut engine = composed_engine();
    let first = encode_intent_data(&IntentData::new(Some(false), Some(false)));
    let mut boot = bootstrap(vec![cfact("win-a", "out-a", 0)]);
    boot.intent_records = vec![IntentRecord {
        win: WindowId("win-a".to_owned()),
        data: first,
    }];
    boot.inventory_complete = false;
    accepted(&mut engine, &boot);
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned()))
            .and_then(|e| e.as_ref()),
        Some(&IntentData::new(Some(false), Some(false)))
    );
    let second = encode_intent_data(&IntentData::new(Some(true), Some(true)));
    let mut clash = bootstrap(vec![cfact("win-a", "out-a", 0)]);
    clash.intent_records = vec![IntentRecord {
        win: WindowId("win-a".to_owned()),
        data: second,
    }];
    clash.inventory_complete = false;
    accepted(&mut engine, &clash);
    assert!(
        !engine
            .world
            .intent
            .intent_desired
            .contains_key(&WindowId("win-a".to_owned())),
        "conflict must not leave bogus first prior"
    );
    assert!(
        engine
            .world
            .intent
            .intent_conflicts
            .contains(&WindowId("win-a".to_owned())),
        "mismatch marks conflict"
    );
    assert!(
        engine.world.intent.sticky_saved_incomplete,
        "conflicting preimage latches incomplete"
    );
    assert!(
        !engine
            .world
            .intent
            .pending_intent
            .contains_key(&WindowId("win-a".to_owned())),
        "conflict drops pending"
    );
}

#[test]
fn saved_full_import_latches_and_native_still_refuses_after_prune() {
    use crate::world_report::MAX_INTENT_DESIRED;
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(
        &mut engine,
        &bootstrap(vec![
            cfact("win-a", "out-a", 0),
            cfact("win-new", "out-a", 100),
        ]),
    );
    for i in 0..MAX_INTENT_DESIRED {
        engine.world.intent.intent_desired.insert(
            WindowId(format!("win-fill-{i:05}")),
            Some(IntentData::new(Some(false), None)),
        );
    }
    assert!(!engine.world.intent.sticky_saved_incomplete);
    let data = encode_intent_data(&IntentData::new(Some(false), Some(false)));
    let mut full = report_full(
        2,
        2,
        vec![screen("out-a", 0)],
        vec![cfact("win-a", "out-a", 0), cfact("win-new", "out-a", 100)],
        vec![],
        "",
        None,
        None,
    );
    full.intent_records = vec![IntentRecord {
        win: WindowId("win-new".to_owned()),
        data: data.clone(),
    }];
    full.inventory_complete = false;
    let revision = engine.state_revision();
    match engine.handle_report(&full, &[]).0 {
        WorldOutcome::Rejected { kind, message } => {
            assert_eq!(kind, crate::world_engine::KIND_SNAPSHOT);
            assert_eq!(message, "section-over-cap");
        }
        other => panic!("expected transactional cap refusal, got {other:?}"),
    }
    assert_eq!(
        engine.state_revision(),
        revision,
        "refusal advances nothing"
    );
    assert_eq!(engine.world.intent.intent_desired.len(), MAX_INTENT_DESIRED);
    assert!(
        !engine
            .world
            .intent
            .intent_desired
            .contains_key(&WindowId("win-new".to_owned())),
        "transactional refusal inserts nothing"
    );
    assert!(
        !engine.world.intent.sticky_saved_incomplete,
        "transactional refusal never latches incomplete"
    );
    engine
        .world
        .intent
        .intent_desired
        .remove(&WindowId("win-fill-00000".to_owned()));
    assert!(
        engine.world.intent.intent_desired.len() < MAX_INTENT_DESIRED,
        "prune frees room"
    );
    let reply = accepted(&mut engine, &full);
    assert!(
        !engine.world.intent.sticky_saved_incomplete,
        "room lets the import retain without latching"
    );
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-new".to_owned()))
            .and_then(|entry| entry.clone()),
        Some(IntentData::new(Some(false), Some(false))),
        "freed room retains the import"
    );
    assert!(
        reply
            .intent_desired
            .iter()
            .any(|row| row.win == WindowId("win-new".to_owned())),
        "freed import projects: {:?}",
        reply.intent_desired
    );
}

#[test]
fn ordinary_save_overflow_latches_and_late_ignored_never_latches() {
    use crate::world_report::MAX_INTENT_DESIRED;
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    for i in 0..MAX_INTENT_DESIRED {
        engine.world.intent.intent_desired.insert(
            WindowId(format!("win-fill-{i:05}")),
            Some(IntentData::new(Some(false), None)),
        );
    }
    assert!(!engine.world.intent.sticky_saved_incomplete);
    let revision = engine.state_revision();
    match engine
        .handle_report(
            &cmd(
                2,
                1,
                vec![cfact("win-a", "out-a", 0)],
                toggle_float("win-a"),
            ),
            &[],
        )
        .0
    {
        WorldOutcome::Rejected { kind, message } => {
            assert_eq!(kind, crate::world_engine::KIND_SNAPSHOT);
            assert_eq!(message, "section-over-cap");
        }
        other => panic!("expected transactional cap refusal, got {other:?}"),
    }
    assert_eq!(
        engine.state_revision(),
        revision,
        "refusal advances nothing"
    );
    assert_eq!(engine.world.intent.intent_desired.len(), MAX_INTENT_DESIRED);
    assert!(
        !engine
            .world
            .intent
            .intent_desired
            .contains_key(&WindowId("win-a".to_owned())),
        "transactional refusal inserts nothing"
    );
    assert!(
        !engine.world.intent.sticky_saved_incomplete,
        "transactional refusal never latches incomplete"
    );
    let mut engine2 = composed_engine();
    accepted(&mut engine2, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    accepted(
        &mut engine2,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert!(!engine2.world.intent.sticky_saved_incomplete);
    let mut late = cmd(
        3,
        2,
        vec![cfact("win-a", "out-a", 0)],
        set_sticky("win-a", false),
    );
    late.intent_records = vec![IntentRecord {
        win: WindowId("win-a".to_owned()),
        data: encode_intent_data(&IntentData::new(Some(false), Some(true))),
    }];
    accepted(&mut engine2, &late);
    assert!(
        !engine2.world.intent.sticky_saved_incomplete,
        "late ignored input never latches"
    );
}

#[test]
fn null_null_first_then_valid_differs_latches_native_refuses() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let facts = || vec![fact("win-a", "out-a", 0)];
    let mut boot = report_full(
        1,
        1,
        vec![screen("out-a", 0)],
        facts(),
        vec![],
        "",
        None,
        None,
    );
    boot.inventory_complete = false;
    accepted(&mut engine, &boot);
    let null_data = encode_intent_data(&IntentData::new(None, None));
    let mut second = report_full(
        2,
        2,
        vec![screen("out-a", 0)],
        facts(),
        vec![],
        "",
        None,
        None,
    );
    second.intent_records = vec![IntentRecord {
        win: WindowId("win-a".to_owned()),
        data: null_data,
    }];
    second.inventory_complete = false;
    accepted(&mut engine, &second);
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned()))
            .and_then(|e| e.as_ref()),
        Some(&IntentData::new(None, None)),
        "null/null cached first"
    );
    assert!(!engine.world.intent.sticky_saved_incomplete);
    let valid_data = encode_intent_data(&IntentData::new(Some(false), Some(false)));
    let mut third = report_full(
        3,
        3,
        vec![screen("out-a", 0)],
        facts(),
        vec![],
        "",
        None,
        None,
    );
    third.intent_records = vec![IntentRecord {
        win: WindowId("win-a".to_owned()),
        data: valid_data,
    }];
    third.inventory_complete = false;
    accepted(&mut engine, &third);
    assert!(
        engine.world.intent.sticky_saved_incomplete,
        "differing valid after null/null latches"
    );
    assert!(
        !engine
            .world
            .intent
            .intent_desired
            .contains_key(&WindowId("win-a".to_owned())),
        "bogus null/null prior dropped, newcomer never recached"
    );
    assert_eq!(
        engine
            .world
            .intent
            .pending_intent
            .get(&WindowId("win-a".to_owned())),
        Some(&IntentData::new(Some(false), Some(false))),
        "composed admission keeps old behavior: valid pending stands"
    );
    // Retained pending keeps sticky_current true, so same-state ON would
    // NoEffect-accept before the fence; OFF reaches the exact-knowledge
    // gate while raw stays known false (never a StateUnknown mask).
    match engine.handle_report(&cmd(4, 1, facts(), set_sticky("win-a", false)), &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    CommandRejectKind::OperationRefused
                ),
                "expected fail-closed native refusal"
            );
        }
        (other, _) => panic!("expected fail-closed native refusal, got {other:?}"),
    }
    assert!(
        engine.world.intent.intent_desired.is_empty(),
        "no save staged"
    );
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-a".to_owned()), StateProperty::Sticky)),
        "no native target minted"
    );
}

#[test]
fn valid_first_then_null_null_differs_latches_native_refuses() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let facts = || vec![fact("win-a", "out-a", 0)];
    let mut boot = report_full(
        1,
        1,
        vec![screen("out-a", 0)],
        facts(),
        vec![],
        "",
        None,
        None,
    );
    boot.inventory_complete = false;
    accepted(&mut engine, &boot);
    let valid_data = encode_intent_data(&IntentData::new(Some(false), Some(false)));
    let mut second = report_full(
        2,
        2,
        vec![screen("out-a", 0)],
        facts(),
        vec![],
        "",
        None,
        None,
    );
    second.intent_records = vec![IntentRecord {
        win: WindowId("win-a".to_owned()),
        data: valid_data,
    }];
    second.inventory_complete = false;
    accepted(&mut engine, &second);
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned()))
            .and_then(|e| e.as_ref()),
        Some(&IntentData::new(Some(false), Some(false))),
        "valid shape cached first"
    );
    assert!(!engine.world.intent.sticky_saved_incomplete);
    let null_data = encode_intent_data(&IntentData::new(None, None));
    let mut third = report_full(
        3,
        3,
        vec![screen("out-a", 0)],
        facts(),
        vec![],
        "",
        None,
        None,
    );
    third.intent_records = vec![IntentRecord {
        win: WindowId("win-a".to_owned()),
        data: null_data,
    }];
    third.inventory_complete = false;
    accepted(&mut engine, &third);
    assert!(
        engine.world.intent.sticky_saved_incomplete,
        "differing null/null after valid latches"
    );
    assert!(
        !engine
            .world
            .intent
            .intent_desired
            .contains_key(&WindowId("win-a".to_owned())),
        "bogus valid prior dropped, null/null never overwrites"
    );
    assert_eq!(
        engine
            .world
            .intent
            .pending_intent
            .get(&WindowId("win-a".to_owned())),
        Some(&IntentData::new(Some(false), Some(false))),
        "composed admission keeps old behavior: valid pending retained"
    );
    // Retained pending keeps sticky_current true, so same-state ON would
    // NoEffect-accept before the fence; OFF reaches the exact-knowledge
    // gate while raw stays known false (never a StateUnknown mask).
    match engine.handle_report(&cmd(4, 1, facts(), set_sticky("win-a", false)), &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    CommandRejectKind::OperationRefused
                ),
                "expected fail-closed native refusal"
            );
        }
        (other, _) => panic!("expected fail-closed native refusal, got {other:?}"),
    }
    assert!(
        engine.world.intent.intent_desired.is_empty(),
        "no save staged"
    );
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-a".to_owned()), StateProperty::Sticky)),
        "no native target minted"
    );
}

#[test]
fn accepted_mutation_never_drops_desired_target() {
    // Transactional whole-map budget: an accepted save into room always
    // retains its target; the reply projects it and the map grows by one.
    use crate::world_report::MAX_INTENT_DESIRED;
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    for i in 0..MAX_INTENT_DESIRED - 1 {
        engine.world.intent.intent_desired.insert(
            WindowId(format!("win-fill-{i:05}")),
            Some(IntentData::new(Some(false), None)),
        );
    }
    assert_eq!(
        engine.world.intent.intent_desired.len(),
        MAX_INTENT_DESIRED - 1
    );
    let mut second = cmd(
        2,
        1,
        vec![cfact("win-a", "out-a", 0)],
        toggle_float("win-a"),
    );
    second.inventory_complete = false;
    let reply = accepted(&mut engine, &second);
    assert_eq!(engine.world.intent.intent_desired.len(), MAX_INTENT_DESIRED);
    assert!(
        engine
            .world
            .intent
            .intent_desired
            .contains_key(&WindowId("win-a".to_owned())),
        "accepted mutation retains its target"
    );
    assert!(
        reply
            .intent_desired
            .iter()
            .any(|row| row.win == WindowId("win-a".to_owned())),
        "accepted reply projects the new target: {:?}",
        reply.intent_desired
    );
    assert!(!engine.world.intent.sticky_saved_incomplete);
}

#[test]
fn import_into_full_map_refuses_transactionally() {
    // Combined retained-map cap: an import needing one more slot than the
    // full physical map refuses before mutation with no latch and no
    // partial insert, even on the incomplete bootstrap-style path.
    use crate::world_report::MAX_INTENT_DESIRED;
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(
        &mut engine,
        &bootstrap(vec![
            cfact("win-a", "out-a", 0),
            cfact("win-new", "out-a", 100),
        ]),
    );
    for i in 0..MAX_INTENT_DESIRED {
        engine.world.intent.intent_desired.insert(
            WindowId(format!("win-fill-{i:05}")),
            Some(IntentData::new(Some(false), None)),
        );
    }
    assert!(!engine.world.intent.sticky_saved_incomplete);
    let data = encode_intent_data(&IntentData::new(Some(false), Some(false)));
    let mut full = report_full(
        2,
        2,
        vec![screen("out-a", 0)],
        vec![cfact("win-a", "out-a", 0), cfact("win-new", "out-a", 100)],
        vec![],
        "",
        None,
        None,
    );
    full.intent_records = vec![IntentRecord {
        win: WindowId("win-new".to_owned()),
        data,
    }];
    full.inventory_complete = false;
    let revision = engine.state_revision();
    match engine.handle_report(&full, &[]).0 {
        WorldOutcome::Rejected { kind, message } => {
            assert_eq!(kind, crate::world_engine::KIND_SNAPSHOT);
            assert_eq!(message, "section-over-cap");
        }
        other => panic!("expected transactional cap refusal, got {other:?}"),
    }
    assert_eq!(
        engine.state_revision(),
        revision,
        "refusal advances nothing"
    );
    assert_eq!(engine.world.intent.intent_desired.len(), MAX_INTENT_DESIRED);
    assert!(
        !engine
            .world
            .intent
            .intent_desired
            .contains_key(&WindowId("win-new".to_owned())),
        "refusal inserts nothing"
    );
    assert!(
        !engine.world.intent.sticky_saved_incomplete,
        "transactional refusal never latches incomplete"
    );
}

#[test]
fn replacement_at_cap_stays_accepted() {
    // Same-key replacement never grows the map, so a full map still
    // accepts an update to an existing retained target.
    use crate::world_report::MAX_INTENT_DESIRED;
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    engine.world.intent.intent_desired.insert(
        WindowId("win-a".to_owned()),
        Some(IntentData::new(Some(false), None)),
    );
    for i in 0..MAX_INTENT_DESIRED - 1 {
        engine.world.intent.intent_desired.insert(
            WindowId(format!("win-fill-{i:05}")),
            Some(IntentData::new(Some(false), None)),
        );
    }
    assert_eq!(engine.world.intent.intent_desired.len(), MAX_INTENT_DESIRED);
    let mut second = cmd(
        2,
        1,
        vec![cfact("win-a", "out-a", 0)],
        toggle_float("win-a"),
    );
    second.inventory_complete = false;
    let reply = accepted(&mut engine, &second);
    assert_eq!(engine.world.intent.intent_desired.len(), MAX_INTENT_DESIRED);
    assert!(
        engine
            .world
            .intent
            .intent_desired
            .contains_key(&WindowId("win-a".to_owned())),
        "replacement keeps its target"
    );
    assert!(
        reply
            .intent_desired
            .iter()
            .any(|row| row.win == WindowId("win-a".to_owned())),
        "replacement reply projects the target: {:?}",
        reply.intent_desired
    );
    assert!(!engine.world.intent.sticky_saved_incomplete);
}

#[test]
fn rule_only_sticky_on_saves_true_prior_and_off_clears_slot() {
    let mut engine = composed_engine();
    set_app_rules(&mut engine, 1, float_rule_leaf());
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    assert!(is_floated(&engine, "win-a"), "rule floats the window");
    assert!(!rule_only_marker(&engine, "win-a"));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    // Approved D3: sticky-on from a rule-only float saves the existing
    // `stickyPrior:true`; the live marker remembers the rule origin.
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId("win-a".to_owned())),
        Some(&true)
    );
    assert!(rule_only_marker(&engine, "win-a"));
    assert_eq!(
        staged_save(&engine, "win-a"),
        IntentData::new(Some(true), Some(true))
    );
    let reply = accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    // Live sticky-off clears the intent slot (`data: None`, never a
    // null/null record) and saves no manual float/tile provenance; the
    // still-matching rule keeps the window floated.
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned())),
        Some(&None),
        "rule-only off clears the slot"
    );
    assert_eq!(reply.intent_desired.len(), 1);
    assert_eq!(reply.intent_desired[0].data, None);
    assert!(!rule_only_marker(&engine, "win-a"));
    assert!(
        !engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned()))
    );
    assert!(
        !engine
            .world
            .layout
            .has_fixed_tile_override_any(&WindowId("win-a".to_owned()))
    );
    assert!(is_floated(&engine, "win-a"), "rule still floats it");
    // Removing the rule re-evaluates to a tile: nothing manual holds it.
    set_app_rules(&mut engine, 2, RawSettingValue::Array(vec![]));
    accepted(
        &mut engine,
        &report_full(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![cfact("win-a", "out-a", 0)],
            vec![],
            "",
            None,
            None,
        ),
    );
    assert!(is_tiled(&engine, "win-a"), "rule removal tiles it");
    assert!(!is_floated(&engine, "win-a"));
}

#[test]
fn rule_only_sticky_toggle_float_keeps_tile_authority() {
    let mut engine = composed_engine();
    set_app_rules(&mut engine, 1, float_rule_leaf());
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert!(rule_only_marker(&engine, "win-a"));
    accepted(
        &mut engine,
        &cmd(
            3,
            2,
            vec![cfact("win-a", "out-a", 0)],
            toggle_float("win-a"),
        ),
    );
    assert!(!rule_only_marker(&engine, "win-a"));
    assert!(is_tiled(&engine, "win-a"), "toggle-float tiles");
    assert!(!is_floated(&engine, "win-a"));
    assert_eq!(
        staged_save(&engine, "win-a"),
        IntentData::new(Some(false), None)
    );
    // The explicit tile wins over the still-matching rule afterwards.
    accepted(
        &mut engine,
        &report_full(
            4,
            4,
            vec![screen("out-a", 0)],
            vec![cfact("win-a", "out-a", 0)],
            vec![],
            "",
            None,
            None,
        ),
    );
    assert!(is_tiled(&engine, "win-a"), "explicit tile beats rule");
}

#[test]
fn restarted_rule_only_sticky_prior_keeps_float_after_off() {
    let mut engine = composed_engine();
    set_app_rules(&mut engine, 1, float_rule_leaf());
    let mut boot = bootstrap(vec![cfact("win-a", "out-a", 0)]);
    boot.intent_records = vec![IntentRecord {
        win: WindowId("win-a".to_owned()),
        data: encode_intent_data(&IntentData::new(Some(true), Some(true))),
    }];
    accepted(&mut engine, &boot);
    // Restart while sticky loses the live provenance: the imported
    // `stickyPrior:true` carries no rule-only marker.
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId("win-a".to_owned())),
        Some(&true)
    );
    assert!(!rule_only_marker(&engine, "win-a"));
    accepted(
        &mut engine,
        &cmd(
            2,
            1,
            vec![cfact("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    assert!(is_floated(&engine, "win-a"), "unstick keeps the float");
    assert!(
        engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned())),
        "restarted prior mints manual float provenance"
    );
    assert_eq!(
        staged_save(&engine, "win-a"),
        IntentData::new(Some(true), None)
    );
    // Later rule removal does not tile it until the user toggles.
    set_app_rules(&mut engine, 2, RawSettingValue::Array(vec![]));
    accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![cfact("win-a", "out-a", 0)],
            vec![],
            "",
            None,
            None,
        ),
    );
    assert!(is_floated(&engine, "win-a"), "still manually floated");
    assert!(!is_tiled(&engine, "win-a"));
}

#[test]
fn rule_only_sticky_off_retiles_retained_fixed_pin_without_markers() {
    let mut engine = composed_engine();
    accepted(&mut engine, &bootstrap(vec![cfact("win-a", "out-a", 0)]));
    assert!(is_tiled(&engine, "win-a"));
    assert!(
        !is_fixed_pinned(&engine, "win-a"),
        "non-fixed admission takes no pin"
    );
    assert!(!is_automatic_fixed(&engine, "win-a"));

    // Fixed hints arriving after tiled admission keep the window
    // tiled under the D2 retained pin: no automatic float and no
    // explicit tile override.
    accepted(
        &mut engine,
        &report_full(
            2,
            2,
            vec![screen("out-a", 0)],
            vec![cfact_fixed("win-a", "out-a", 0)],
            vec![],
            "",
            None,
            None,
        ),
    );
    assert!(is_tiled(&engine, "win-a"), "later fixed hints stay tiled");
    assert!(is_fixed_pinned(&engine, "win-a"));
    assert!(!is_automatic_fixed(&engine, "win-a"));
    assert!(
        !engine
            .world
            .layout
            .has_fixed_tile_override_any(&WindowId("win-a".to_owned()))
    );

    // A Float rule floats the pinned tile rule-only, pin bridged and
    // still no automatic/explicit provenance.
    set_app_rules(&mut engine, 1, float_rule_leaf());
    accepted(
        &mut engine,
        &report_full(
            3,
            3,
            vec![screen("out-a", 0)],
            vec![cfact_fixed("win-a", "out-a", 0)],
            vec![],
            "",
            None,
            None,
        ),
    );
    assert!(
        is_floated(&engine, "win-a"),
        "rule floats the pinned window"
    );
    assert!(!is_tiled(&engine, "win-a"));
    assert!(!rule_only_marker(&engine, "win-a"));
    assert!(
        is_fixed_pinned(&engine, "win-a"),
        "pin bridged by rule float"
    );
    assert!(!is_automatic_fixed(&engine, "win-a"));
    assert!(
        !engine
            .world
            .layout
            .has_fixed_tile_override_any(&WindowId("win-a".to_owned()))
    );
    assert!(
        !engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned()))
    );

    // Sticky-on captures the rule-only origin (`stickyPrior:true`).
    accepted(
        &mut engine,
        &cmd(
            4,
            1,
            vec![cfact_fixed("win-a", "out-a", 0)],
            set_sticky("win-a", true),
        ),
    );
    assert!(
        rule_only_marker(&engine, "win-a"),
        "rule-only origin captured"
    );
    assert_eq!(
        engine
            .world
            .intent
            .restored_sticky
            .get(&WindowId("win-a".to_owned())),
        Some(&true)
    );
    assert_eq!(
        staged_save(&engine, "win-a"),
        IntentData::new(Some(true), Some(true))
    );
    assert!(is_floated(&engine, "win-a"));

    // Removing the rule while sticky changes nothing yet: sticky
    // holds the float and the rule-only origin survives.
    set_app_rules(&mut engine, 2, RawSettingValue::Array(vec![]));
    accepted(
        &mut engine,
        &report_full(
            5,
            5,
            vec![screen("out-a", 0)],
            vec![cfact_fixed("win-a", "out-a", 0)],
            vec![],
            "",
            None,
            None,
        ),
    );
    assert!(
        is_floated(&engine, "win-a"),
        "sticky holds the float after rule removal"
    );
    assert!(
        rule_only_marker(&engine, "win-a"),
        "rule-only origin survives rule removal while sticky"
    );

    // Sticky-off with the fixed hints unchanged: the durable slot
    // clears with no manual provenance and the window retiles
    // through the retained pin alone.
    let reply = accepted(
        &mut engine,
        &cmd(
            6,
            2,
            vec![cfact_fixed("win-a", "out-a", 0)],
            set_sticky("win-a", false),
        ),
    );
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&WindowId("win-a".to_owned())),
        Some(&None),
        "rule-only sticky-off clears the slot"
    );
    assert_eq!(reply.intent_desired.len(), 1);
    assert_eq!(reply.intent_desired[0].data, None);
    assert!(!rule_only_marker(&engine, "win-a"));
    assert!(
        !engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned()))
    );
    assert!(
        is_tiled(&engine, "win-a"),
        "sticky-off retiles via the retained pin, hints unchanged"
    );
    assert!(!is_floated(&engine, "win-a"));
    assert!(
        !engine
            .world
            .layout
            .has_fixed_tile_override_any(&WindowId("win-a".to_owned())),
        "no explicit tile marker"
    );
    assert!(
        !is_automatic_fixed(&engine, "win-a"),
        "no automatic-fixed marker"
    );

    // The retiled state is durable: the next report with the same
    // fixed hints neither re-floats it nor mints either marker.
    accepted(
        &mut engine,
        &report_full(
            7,
            7,
            vec![screen("out-a", 0)],
            vec![cfact_fixed("win-a", "out-a", 0)],
            vec![],
            "",
            None,
            None,
        ),
    );
    assert!(is_tiled(&engine, "win-a"), "stays tiled on the next report");
    assert!(!is_floated(&engine, "win-a"));
    assert!(!is_automatic_fixed(&engine, "win-a"));
    assert!(
        !engine
            .world
            .layout
            .has_fixed_tile_override_any(&WindowId("win-a".to_owned()))
    );
}
