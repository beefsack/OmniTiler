//! Live app-rule report sequences (S3): rule addition/removal converges on
//! the next ordinary report through the generic lanes, explicit user
//! float/tile intent keeps winning over `Float`, `Exclude` detaches and
//! refuses commands, a retained fixed-hint pin bridges rule-only floats
//! without acquiring explicit markers, and exclusion never hides the
//! foreground border. Rules enter through the approved raw settings leaf
//! (`{key:{kind,value},action}` entries under `appRules`); this module
//! never depends on `tiler-settings`.

use crate::boundary::CoreCommand;
use crate::connection::{RawSettingValue, SettingsRequest};
use crate::directional::{OutputId, WindowId, WindowSubject};
use crate::geometry::Rect;
use crate::intent_data::{IntentData, encode_intent_data};
use crate::size_hints::WindowSizeHints;
use crate::world_engine::WorldEngine;
use crate::world_report::{
    CommandDisposition, CommandRejectKind, PresentationIngressV4, PresentationRowV4, WindowFact,
    WindowType, WorldCommand, WorldReplyV4, WorldReportV4,
};
use crate::world_v4_support_tests::{
    accepted, accepted_with_settlements, fact, report_full, screen,
};

fn engine() -> WorldEngine {
    WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation")
}

fn engine_with_settings(settings: Vec<(String, RawSettingValue)>) -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
        settings,
    )
    .expect("generation")
}

/// One approved raw rule entry: `{key:{kind,value},action}` exactly.
fn rule(kind: &str, value: &str, action: &str) -> RawSettingValue {
    let s = |text: &str| RawSettingValue::String(text.to_owned());
    RawSettingValue::Object(vec![
        (
            "key".to_owned(),
            RawSettingValue::Object(vec![
                ("kind".to_owned(), s(kind)),
                ("value".to_owned(), s(value)),
            ]),
        ),
        ("action".to_owned(), s(action)),
    ])
}

/// Push one `appRules` leaf through the connection settings owner. An
/// empty list clears every rule; the change converges next report.
fn set_rules(engine: &mut WorldEngine, revision: u64, rules: Vec<RawSettingValue>) {
    let caps = engine
        .connection
        .capabilities()
        .cloned()
        .unwrap_or_default();
    let reply = engine.connection.settings.process(
        &SettingsRequest {
            adapter: "adapter-1".to_owned(),
            generation: "gen-1".to_owned(),
            request: format!("rules-{revision}"),
            revision,
            values: vec![("appRules".to_owned(), RawSettingValue::Array(rules))],
        },
        &caps,
    );
    assert!(
        reply.diagnostics.iter().all(|d| d.key != "appRules"),
        "appRules leaf refused: {reply:?}"
    );
}

fn alpha(window: &str, x: i32) -> WindowFact {
    let mut f = fact(window, "out-a", x);
    f.app_id = Some("com.alpha".to_owned());
    f.class = Some("Alpha".to_owned());
    f.executable = Some("/usr/bin/alpha".to_owned());
    f
}

fn beta(window: &str, x: i32) -> WindowFact {
    let mut f = fact(window, "out-a", x);
    f.app_id = Some("com.beta".to_owned());
    f.class = Some("Beta".to_owned());
    f.executable = Some("/usr/bin/beta".to_owned());
    f
}

fn fixed_hints() -> WindowSizeHints {
    WindowSizeHints {
        min_w: Some(40),
        min_h: Some(90),
        max_w: Some(40),
        max_h: Some(90),
    }
}

fn fixed_alpha(window: &str, x: i32) -> WindowFact {
    let mut f = alpha(window, x);
    f.hints = Some(fixed_hints());
    f
}

fn ordinary_report(seq: u64, windows: Vec<WindowFact>) -> WorldReportV4 {
    report_full(
        seq,
        seq,
        vec![screen("out-a", 0)],
        windows,
        vec![],
        "",
        None,
        None,
    )
}

fn toggle(window: &str) -> WorldCommand {
    WorldCommand::Operation(CoreCommand::ToggleFloat {
        window: WindowSubject::Window(WindowId(window.to_owned())),
        float_rect: None,
    })
}

fn toggle_report(seq: u64, windows: Vec<WindowFact>, window: &str) -> WorldReportV4 {
    report_full(
        seq,
        seq,
        vec![screen("out-a", 0)],
        windows,
        vec![],
        "",
        Some(seq),
        Some(toggle(window)),
    )
}

fn layout(engine: &WorldEngine) -> &crate::world_layout::WorldLayout {
    engine.world.layout()
}

fn is_tiled(engine: &WorldEngine, win: &str) -> bool {
    layout(engine).is_tiled_window_any(&WindowId(win.to_owned()))
}

fn is_floated(engine: &WorldEngine, win: &str) -> bool {
    layout(engine).is_exception_window_any(&WindowId(win.to_owned()))
}

fn is_automatic(engine: &WorldEngine, win: &str) -> bool {
    layout(engine).is_automatic_fixed_float_any(&WindowId(win.to_owned()))
}

fn has_override(engine: &WorldEngine, win: &str) -> bool {
    layout(engine).has_fixed_tile_override_any(&WindowId(win.to_owned()))
}

fn is_pinned(engine: &WorldEngine, win: &str) -> bool {
    layout(engine).is_fixed_pinned_any(&WindowId(win.to_owned()))
}

fn is_member(engine: &WorldEngine, win: &str) -> bool {
    engine
        .world
        .workspace
        .members
        .contains_key(&WindowId(win.to_owned()))
}

fn has_save(reply: &WorldReplyV4, win: &str, data: &str) -> bool {
    reply.intent_desired.iter().any(|row| {
        row.win == WindowId(win.to_owned())
            && row.data.as_ref().map(encode_intent_data).as_deref() == Some(data)
    })
}

fn has_any_save(reply: &WorldReplyV4, win: &str) -> bool {
    reply
        .intent_desired
        .iter()
        .any(|row| row.win == WindowId(win.to_owned()) && row.data.is_some())
}

fn tile_false() -> String {
    encode_intent_data(&IntentData::new(Some(false), None))
}

fn float_true() -> String {
    encode_intent_data(&IntentData::new(Some(true), None))
}

fn seed_tiled(engine: &mut WorldEngine) {
    accepted(
        engine,
        &ordinary_report(1, vec![alpha("win-a", 0), beta("win-b", 400)]),
    );
    assert!(is_tiled(engine, "win-a") && is_tiled(engine, "win-b"));
}

#[test]
fn live_float_rule_addition_and_removal_tiles_without_markers() {
    let mut engine = engine();
    seed_tiled(&mut engine);

    // Live addition converges on the next report: ordinary floating
    // exception, no automatic/override/restored provenance, no save.
    set_rules(&mut engine, 10, vec![rule("class", "Alpha", "float")]);
    for seq in [2, 3] {
        let reply = accepted(
            &mut engine,
            &ordinary_report(seq, vec![alpha("win-a", 0), beta("win-b", 400)]),
        );
        assert!(is_floated(&engine, "win-a"), "seq {seq}: rule floats win-a");
        assert!(!is_tiled(&engine, "win-a"), "seq {seq}");
        assert!(!is_automatic(&engine, "win-a"), "seq {seq}");
        assert!(!has_override(&engine, "win-a"), "seq {seq}");
        assert!(
            !engine
                .world
                .intent
                .restored_floats
                .contains(&WindowId("win-a".to_owned())),
            "seq {seq}: rule float must not become restored intent"
        );
        assert!(!has_any_save(&reply, "win-a"), "seq {seq}: {reply:?}");
        assert!(is_tiled(&engine, "win-b"), "seq {seq}: control stays tiled");
    }

    // Live removal retiles through the generic lane, still marker-free.
    set_rules(&mut engine, 11, vec![]);
    for seq in [4, 5] {
        let reply = accepted(
            &mut engine,
            &ordinary_report(seq, vec![alpha("win-a", 0), beta("win-b", 400)]),
        );
        assert!(is_tiled(&engine, "win-a"), "seq {seq}: removal retiles");
        assert!(!is_floated(&engine, "win-a"), "seq {seq}");
        assert!(!has_override(&engine, "win-a"), "seq {seq}");
        assert!(!has_any_save(&reply, "win-a"), "seq {seq}: {reply:?}");
    }
}

#[test]
fn live_exclude_detaches_refuses_toggle_then_readmits() {
    let mut engine = engine();
    seed_tiled(&mut engine);

    set_rules(&mut engine, 10, vec![rule("class", "Alpha", "exclude")]);
    let reply = accepted(
        &mut engine,
        &ordinary_report(2, vec![alpha("win-a", 0), beta("win-b", 400)]),
    );
    assert!(!is_member(&engine, "win-a"), "excluded member drops");
    assert!(!is_tiled(&engine, "win-a") && !is_floated(&engine, "win-a"));
    assert!(
        reply.windows.iter().all(|row| row.lifetime.0 != "win-a"),
        "excluded window publishes no row: {reply:?}"
    );
    assert!(is_tiled(&engine, "win-b"));

    // Explicit toggle on the excluded window is refused, mutation-free.
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &toggle_report(3, vec![alpha("win-a", 0), beta("win-b", 400)], "win-a"),
    );
    assert_eq!(
        settlements.first().map(|s| s.disposition.clone()),
        Some(CommandDisposition::Refused(
            CommandRejectKind::OperationRefused
        )),
        "{settlements:?}"
    );
    assert!(!has_any_save(&reply, "win-a"), "{reply:?}");
    assert!(!is_member(&engine, "win-a") && is_tiled(&engine, "win-b"));

    // Lifting the exclusion readmits the lifetime as an ordinary tile.
    set_rules(&mut engine, 11, vec![]);
    accepted(
        &mut engine,
        &ordinary_report(4, vec![alpha("win-a", 0), beta("win-b", 400)]),
    );
    assert!(is_member(&engine, "win-a") && is_tiled(&engine, "win-a"));
}

#[test]
fn exclude_beats_float_across_fields_live() {
    let mut engine = engine();
    seed_tiled(&mut engine);

    // Float on class loses to Exclude on the executable basename of the
    // fact's full path (slash-first normalization, live).
    set_rules(
        &mut engine,
        10,
        vec![
            rule("class", "Alpha", "float"),
            rule("executable", "alpha", "exclude"),
        ],
    );
    accepted(
        &mut engine,
        &ordinary_report(2, vec![alpha("win-a", 0), beta("win-b", 400)]),
    );
    assert!(
        !is_member(&engine, "win-a")
            && !is_tiled(&engine, "win-a")
            && !is_floated(&engine, "win-a"),
        "Exclude must win over Float"
    );

    // With only the Float rule left, the same window floats ordinarily.
    set_rules(&mut engine, 11, vec![rule("class", "Alpha", "float")]);
    accepted(
        &mut engine,
        &ordinary_report(3, vec![alpha("win-a", 0), beta("win-b", 400)]),
    );
    assert!(is_floated(&engine, "win-a") && !is_automatic(&engine, "win-a"));

    // Reverse field pairing: Float on app-id loses to Exclude on class.
    set_rules(
        &mut engine,
        12,
        vec![
            rule("app-id", "com.alpha", "float"),
            rule("class", "Alpha", "exclude"),
        ],
    );
    accepted(
        &mut engine,
        &ordinary_report(4, vec![alpha("win-a", 0), beta("win-b", 400)]),
    );
    assert!(!is_member(&engine, "win-a") && !is_floated(&engine, "win-a"));
}

#[test]
fn natural_dialog_float_is_independent_of_float_rule() {
    let mut engine = engine();
    let mut dialog = alpha("win-a", 0);
    dialog.window_type = Some(WindowType::Dialog);
    accepted(
        &mut engine,
        &ordinary_report(1, vec![dialog.clone(), beta("win-b", 400)]),
    );
    assert!(is_floated(&engine, "win-a") && !is_automatic(&engine, "win-a"));

    // A matching Float rule changes nothing about the natural origin.
    set_rules(&mut engine, 10, vec![rule("class", "Alpha", "float")]);
    let reply = accepted(
        &mut engine,
        &ordinary_report(2, vec![dialog.clone(), beta("win-b", 400)]),
    );
    assert!(is_floated(&engine, "win-a"));
    assert!(!is_automatic(&engine, "win-a") && !has_override(&engine, "win-a"));
    assert!(!has_any_save(&reply, "win-a"), "{reply:?}");

    // Rule removal does not tile a natural float: causes stay separate.
    set_rules(&mut engine, 11, vec![]);
    accepted(
        &mut engine,
        &ordinary_report(3, vec![dialog, beta("win-b", 400)]),
    );
    assert!(is_floated(&engine, "win-a") && !is_tiled(&engine, "win-a"));
    assert!(is_tiled(&engine, "win-b"));
}

#[test]
fn explicit_toggle_on_rule_float_records_durable_tile() {
    let mut engine = engine();
    seed_tiled(&mut engine);

    set_rules(&mut engine, 10, vec![rule("class", "Alpha", "float")]);
    accepted(
        &mut engine,
        &ordinary_report(2, vec![alpha("win-a", 0), beta("win-b", 400)]),
    );
    assert!(is_floated(&engine, "win-a"));

    // User toggle on the rule float is an explicit tile preference:
    // durable false save plus the layout override marker.
    let reply = accepted(
        &mut engine,
        &toggle_report(3, vec![alpha("win-a", 0), beta("win-b", 400)], "win-a"),
    );
    assert_save(&reply, "win-a", &tile_false());
    assert!(is_tiled(&engine, "win-a") && has_override(&engine, "win-a"));
    assert!(
        !engine
            .world
            .intent
            .restored_floats
            .contains(&WindowId("win-a".to_owned()))
    );

    // The still-live Float rule loses to the explicit tile next report.
    accepted(
        &mut engine,
        &ordinary_report(4, vec![alpha("win-a", 0), beta("win-b", 400)]),
    );
    assert!(is_tiled(&engine, "win-a") && !is_floated(&engine, "win-a"));
}

#[test]
fn explicit_float_survives_float_rule_removal() {
    let mut engine = engine();
    seed_tiled(&mut engine);

    let reply = accepted(
        &mut engine,
        &toggle_report(2, vec![alpha("win-a", 0), beta("win-b", 400)], "win-a"),
    );
    assert_save(&reply, "win-a", &float_true());
    assert!(is_floated(&engine, "win-a"));

    // A Float rule arriving on an explicit float changes no provenance,
    // and removing it must not tile the user's manual float.
    set_rules(&mut engine, 10, vec![rule("class", "Alpha", "float")]);
    accepted(
        &mut engine,
        &ordinary_report(3, vec![alpha("win-a", 0), beta("win-b", 400)]),
    );
    assert!(is_floated(&engine, "win-a") && !is_automatic(&engine, "win-a"));

    set_rules(&mut engine, 11, vec![]);
    let reply = accepted(
        &mut engine,
        &ordinary_report(4, vec![alpha("win-a", 0), beta("win-b", 400)]),
    );
    assert!(is_floated(&engine, "win-a") && !is_tiled(&engine, "win-a"));
    assert_save(&reply, "win-a", &float_true());
}

fn assert_save(reply: &WorldReplyV4, win: &str, data: &str) {
    assert!(has_save(reply, win, data), "missing save {win} {data}");
}

/// The retained fixed-hint pin bridges a rule-only float: tiled ->
/// fixed hints (pinned, still tiled) -> rule floats -> rule removal
/// retiles (never an automatic float, never a false explicit marker),
/// and the whole cycle repeats because no marker was recorded.
#[test]
fn retained_fixed_pin_survives_rule_only_float_cycle() {
    let mut engine = engine();
    seed_tiled(&mut engine);
    assert!(!is_pinned(&engine, "win-a"), "ordinary hints take no pin");

    // Hints become fixed while admitted tiled: the D2 pin suppresses
    // the automatic float without any explicit marker.
    accepted(
        &mut engine,
        &ordinary_report(2, vec![fixed_alpha("win-a", 0), beta("win-b", 400)]),
    );
    assert!(is_tiled(&engine, "win-a") && is_pinned(&engine, "win-a"));
    assert!(!has_override(&engine, "win-a") && !is_automatic(&engine, "win-a"));

    for cycle in 0..2 {
        let base = 3 + cycle * 4;
        set_rules(
            &mut engine,
            10 + cycle * 2,
            vec![rule("class", "Alpha", "float")],
        );
        for seq in [base, base + 1] {
            let reply = accepted(
                &mut engine,
                &ordinary_report(seq, vec![fixed_alpha("win-a", 0), beta("win-b", 400)]),
            );
            assert!(
                is_floated(&engine, "win-a") && !is_tiled(&engine, "win-a"),
                "cycle {cycle} seq {seq}: rule floats the pinned tile"
            );
            assert!(
                !is_automatic(&engine, "win-a") && !has_override(&engine, "win-a"),
                "cycle {cycle} seq {seq}: no false markers"
            );
            assert!(
                is_pinned(&engine, "win-a"),
                "cycle {cycle} seq {seq}: pin bridged"
            );
            assert!(!has_any_save(&reply, "win-a"), "cycle {cycle} seq {seq}");
        }

        set_rules(&mut engine, 11 + cycle * 2, vec![]);
        let reply = accepted(
            &mut engine,
            &ordinary_report(base + 2, vec![fixed_alpha("win-a", 0), beta("win-b", 400)]),
        );
        assert!(
            is_tiled(&engine, "win-a") && !is_floated(&engine, "win-a"),
            "cycle {cycle}: rule removal retiles the pinned window"
        );
        assert!(
            !is_automatic(&engine, "win-a") && !has_override(&engine, "win-a"),
            "cycle {cycle}: no automatic float, no false explicit marker"
        );
        assert!(!has_any_save(&reply, "win-a"), "cycle {cycle}: {reply:?}");
        assert!(
            is_tiled(&engine, "win-b"),
            "cycle {cycle}: control unaffected"
        );
    }
}

fn foreground_ingress(window: &str) -> PresentationIngressV4 {
    let frame = Rect {
        x: 0,
        y: 0,
        w: 40,
        h: 90,
    };
    PresentationIngressV4 {
        foreground: window.to_owned(),
        foreground_minimized: Some(false),
        foreground_maximized: Some(false),
        foreground_fullscreen: Some(false),
        foreground_host_hidden: Some(false),
        foreground_hidden_workspace: Some(false),
        foreground_frame: Some(frame),
        chord_held: false,
        move_window: String::new(),
        pager_order: Vec::new(),
        pager_frames: Vec::new(),
        witness: Some(crate::world_report::FrameWitness {
            win: WindowId(window.to_owned()),
            obs: 3,
            frame,
            foreground: WindowId(window.to_owned()),
        }),
        foreground_out: Some(OutputId("out-a".to_owned())),
    }
}

/// Exclusion refuses membership only: the foreground border presentation
/// for the excluded window is unchanged.
#[test]
fn excluded_foreground_border_unchanged() {
    let mut engine = engine_with_settings(vec![
        ("borderWidth".to_owned(), RawSettingValue::Number(4.0)),
        ("borderGap".to_owned(), RawSettingValue::Number(2.0)),
        ("borderRadius".to_owned(), RawSettingValue::Number(6.0)),
    ]);
    let report_with_border = |seq: u64| {
        let mut report = report_full(
            seq,
            seq,
            vec![screen("out-a", 0)],
            vec![alpha("win-a", 0), beta("win-b", 400)],
            vec![],
            "win-a",
            None,
            None,
        );
        report.presentation = PresentationRowV4::Valid(foreground_ingress("win-a"));
        report
    };

    let baseline = accepted(&mut engine, &report_with_border(1));
    assert!(is_tiled(&engine, "win-a"));
    assert!(
        baseline.presentation.border.visible
            && baseline.presentation.border.subject == Some(WindowId("win-a".to_owned())),
        "baseline border: {:?}",
        baseline.presentation.border
    );

    set_rules(&mut engine, 10, vec![rule("class", "Alpha", "exclude")]);
    let excluded = accepted(&mut engine, &report_with_border(2));
    assert!(!is_member(&engine, "win-a") && !is_tiled(&engine, "win-a"));
    assert!(
        excluded.presentation.border.visible
            && excluded.presentation.border.subject == Some(WindowId("win-a".to_owned())),
        "excluded border must be unchanged: {:?}",
        excluded.presentation.border
    );
}
