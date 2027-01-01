//! Cursor-first targeting regressions (stage 2c): core-resolved workspace
//! selection and fresh-window placement over cursor/focused facts.
//!
//! Covers cursor/focus disagreement in both directions under all three
//! placements, MRU versus cursor-nearest sibling anchors, quiet
//! bootstrap/restart, settings changes without rehoming, closes and
//! reused lifetimes, missing/outside cursor fallback, every switch verb
//! plus sends under disagreement, and retained-settings observability.
//! Adapter-affinity facts deliberately disagree with the policy target
//! throughout: core resolution must win, never the carried output.

use tiler_core::connection::{HostCapabilities, RawSettingValue};
use tiler_core::cursor_targeting::{FreshPlacement, SwitchTarget};
use tiler_core::directional::{
    Direction, OutputId, SameAxisMove, WindowId, WindowSubject, WorkspaceId,
};
use tiler_core::geometry::Rect;
use tiler_core::size_hints::WindowSizeHints;
use tiler_core::world_engine::WorldEngine;
use tiler_core::world_report::{
    FocusDirectionalSubject, FocusDisposition, FocusFeedback, FocusRequestCause, FrameSetter,
    MemberAttempt, ScreenReport, SendSource, VisibilityReason, WindowFact, WorkspaceRef,
    WorldCommand, WorldReplyV4, WorldReportV4,
};

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

fn screen(output: &str, x: i32) -> ScreenReport {
    ScreenReport {
        output: OutputId(output.to_owned()),
        full_rect: Some(rect(x, 0, 800, 600)),
        work_area: Some(rect(x, 0, 800, 560)),
        complete: true,
        scale: 1.0,
        identity: tiler_core::world_report::OutputIdentity::unknown(),
    }
}

fn two_screens() -> Vec<ScreenReport> {
    vec![screen("out-a", 0), screen("out-b", 800)]
}

/// Initial wire settings mirroring the original per-report values: the old
/// screens carried gap 0 / outer 0, mode was per-output-local, and every
/// report carried its own switch target / fresh placement with
/// focus-follows and warp off.
fn initial_values(
    switch_target: SwitchTarget,
    fresh_placement: FreshPlacement,
) -> Vec<(String, RawSettingValue)> {
    vec![
        (
            "mode".to_owned(),
            RawSettingValue::String("per-output-local".to_owned()),
        ),
        ("gap".to_owned(), RawSettingValue::Number(0.0)),
        ("outer".to_owned(), RawSettingValue::Number(0.0)),
        (
            "switchTarget".to_owned(),
            RawSettingValue::String(switch_target.as_wire_str().to_owned()),
        ),
        (
            "freshPlacement".to_owned(),
            RawSettingValue::String(fresh_placement.as_wire_str().to_owned()),
        ),
    ]
}

fn engine_for(switch_target: SwitchTarget, fresh_placement: FreshPlacement) -> WorldEngine {
    engine_for_with_capabilities(
        switch_target,
        fresh_placement,
        HostCapabilities {
            // Fixtures carry native sticky and maximize facts; the lane
            // under test is the native route.
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
    )
}

fn engine_for_with_capabilities(
    switch_target: SwitchTarget,
    fresh_placement: FreshPlacement,
    capabilities: HostCapabilities,
) -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        capabilities,
        initial_values(switch_target, fresh_placement),
    )
    .expect("generation")
}

/// Adapter rebind through the real handshake path: a fresh handshake for
/// the new incarnation plus revision-0 settings carrying the same initial
/// values, then reports resume with the rebound generation.
fn rebind(
    engine: &mut WorldEngine,
    adapter: &str,
    switch_target: SwitchTarget,
    fresh_placement: FreshPlacement,
) {
    use tiler_core::connection::{ApplicationIdentity, HandshakeRequest, SettingsRequest};
    let handshake = engine
        .handshake(&HandshakeRequest {
            adapter: adapter.to_owned(),
            request: "reconnect-1".to_owned(),
            application_identity: ApplicationIdentity {
                app_id: None,
                executable: None,
                process_id: None,
            },
            capabilities: HostCapabilities {
                // Fixtures carry native sticky and maximize facts; only
                // native identity is unavailable on this rebind lane.
                native_sticky: true,
                maximize: true,
                ..HostCapabilities::without_native_identity()
            },
        })
        .generation
        .expect("rebound generation");
    let settings = engine
        .handle_settings(&SettingsRequest {
            adapter: adapter.to_owned(),
            generation: handshake.clone(),
            request: "settings-1".to_owned(),
            revision: 0,
            values: initial_values(switch_target, fresh_placement),
        })
        .expect("rebind settings");
    assert_eq!(
        settings.status,
        tiler_core::connection::SettingsStatus::Accepted
    );
}

fn fact(window: &str, output: &str, x: i32) -> WindowFact {
    WindowFact {
        window: WindowId(window.to_owned()),
        output: Some(OutputId(output.to_owned())),
        rect: Some(rect(x, 0, 40, 90)),
        fullscreen: Some(false),
        maximized: Some(false),
        sticky: Some(false),
        hints: Some(WindowSizeHints::none()),
        minimized: Some(false),
        native_workspace: tiler_core::world_report::NativeWorkspaceFact::Omitted,
        host_hidden: Some(false),
        privileged: Some(false),
        managed: Some(true),
        accepts_input: Some(true),
        activation_inhibited: Some(false),
        tool_window: Some(false),
        owned: Some(false),
        transient: Some(false),
        modal: Some(false),
        resizable: Some(true),
        above: Some(false),
        below: Some(false),
        owner: None,
        parent: None,
        role: None,
        app_id: None,
        executable: Some("synthetic.exe".to_owned()),
        process_id: Some("foreign-pid".to_owned()),
        class: Some("Synthetic".to_owned()),
        title: None,
        window_type: Some(tiler_core::world_report::WindowType::Normal),
        activation_policy: Some(tiler_core::world_report::ActivationPolicy::Regular),
        layer: Some(0),
        shell_surface: Some(false),
        fullscreen_owner: None,
        fullscreen_exitable: None,
        suppression_available: None,
        visibility: tiler_core::world_report::VisibilityFact {
            visible: Some(true),
            suppression_owned: None,
        },
        detached_surface: None,
        home_seed: None,
    }
}

/// Identity-stripped fact for reports after a no-native-identity rebind:
/// the rebound handshake declares `Executable`/`ProcessId` unavailable, so
/// carried identities must be null (a carried value holds the row as a
/// `ConflictingFact` instead of homing it). Pre-rebind reports keep the
/// known foreign pid the supported handshake requires.
fn anon(fact: WindowFact) -> WindowFact {
    WindowFact {
        executable: None,
        process_id: None,
        ..fact
    }
}

#[allow(clippy::too_many_arguments)]
fn report(
    request_seq: u64,
    windows: Vec<WindowFact>,
    focused: &str,
    cursor: Option<(i32, i32)>,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
) -> WorldReportV4 {
    WorldReportV4 {
        contract_version: tiler_core::world_report::WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        observation_seq: request_seq,
        request_seq,
        request_id: format!("req-{request_seq}"),
        command_seq,
        command,
        screens: two_screens(),
        windows,
        closed: vec![],
        native: vec![],
        held_native: Vec::new(),
        cursor,
        cursor_hit: None,
        focused_global: focused.to_owned(),
        foreground_known: !focused.is_empty(),
        action_foreground: None,
        action_cached: None,
        action_outputs: Vec::new(),
        primary_output: Some(OutputId("out-a".to_owned())),
        held_screens: Vec::new(),
        held_windows: Vec::new(),
        inventory_complete: true,
        gesture_barrier: false,
        gesture: None,
        monotonic_ms: 0,
        frames: Vec::new(),
        member_attempts: Vec::new(),
        view_attempts: Vec::new(),
        creation_attempts: Vec::new(),
        held_attempts: Vec::new(),
        state_attempts: Vec::new(),
        visibility_attempts: Vec::new(),
        focus_changes: None,
        focus_feedback: Vec::new(),
        presentation: tiler_core::world_report::PresentationRowV4::Valid(
            tiler_core::world_report::PresentationIngressV4::default(),
        ),

        intent_records: Vec::new(),
        renderer_input: None,
        pointer_activity: None,
        warp_spent: None,
    }
}

#[path = "support/allow_gate.rs"]
mod allow_gate;
use allow_gate::TestGate;

fn eval_report(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
) -> tiler_core::world_engine::WorldOutcome {
    engine
        .handle_report_with_gate_and_prepare(report, &[], &TestGate, |_| {
            Ok::<(), std::convert::Infallible>(())
        })
        .unwrap_or_else(|e| match e {})
        .outcome
}

fn accepted(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
) -> tiler_core::world_report::WorldReplyV4 {
    match eval_report(engine, report) {
        tiler_core::world_engine::WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    }
}

fn homed(reply: &tiler_core::world_report::WorldReplyV4, window: &str) -> (String, String) {
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .unwrap_or_else(|| panic!("{window} present"));
    (row.output.0.clone(), row.workspace.clone())
}

fn allocation(reply: &tiler_core::world_report::WorldReplyV4, window: &str) -> Rect {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .unwrap_or_else(|| panic!("{window} present"))
        .allocation
        .expect("tiled allocation")
}

fn view_of(reply: &WorldReplyV4, output: &str) -> Option<String> {
    reply
        .outputs
        .iter()
        .find(|row| row.output.0 == output)
        .and_then(|row| row.logical_view.clone())
}

/// Retained admission focus: focus never publishes as one-shot effects on
/// the v4 wire; the newcomer carries a retained `automatic-admission`
/// request with the routed scope frozen.
fn expect_admission_request(reply: &WorldReplyV4, window: &str) {
    let request = reply
        .focus_request
        .as_ref()
        .unwrap_or_else(|| panic!("admission request for {window}: {reply:?}"));
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        window,
        "admission target"
    );
    assert_eq!(
        request.cause,
        FocusRequestCause::AutomaticAdmission,
        "admission cause"
    );
    assert_eq!(request.cmd_seq, None, "admission carries no command");
    assert_eq!(request.after_shown, None, "admission carries no selection");
    assert_eq!(
        request.id,
        format!("focus-{}", reply.state_revision),
        "admission id quotes issuing revision"
    );
    assert_eq!(
        request.issued_revision, reply.state_revision,
        "admission revision quotes publication"
    );
    let (output, workspace) = homed(reply, window);
    assert_eq!(request.output.0, output, "admission scope follows routing");
    assert_eq!(
        request.workspace, workspace,
        "admission scope follows routing"
    );
}

/// Seeds A on out-a (focused) plus B1/B2 side by side on out-b with B2
/// last-focused, then focuses A. Returns the engine ready for a fresh
/// newcomer under cursor/focus disagreement.
fn seeded_disagreement(fresh_placement: FreshPlacement) -> WorldEngine {
    let mut engine = engine_for(SwitchTarget::Active, fresh_placement);
    accepted(
        &mut engine,
        &report(
            1,
            vec![fact("win-b1", "out-b", 800)],
            "win-b1",
            None,
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("win-b1", "out-b", 800), fact("win-b2", "out-b", 1200)],
            "win-b2",
            None,
            None,
            None,
        ),
    );
    let third = accepted(
        &mut engine,
        &report(
            3,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
            ],
            "win-a",
            None,
            None,
            None,
        ),
    );
    assert_eq!(homed(&third, "win-a").0, "out-a");
    assert_eq!(homed(&third, "win-b1").0, "out-b");
    assert_eq!(homed(&third, "win-b2").0, "out-b");
    engine
}

#[test]
fn cosmic_routes_cursor_output_with_mru_anchor() {
    let mut engine = seeded_disagreement(FreshPlacement::ActiveOutputMru);
    // Cursor over B1's half, focus on A: COSMIC homes the newcomer to
    // the cursor output but splits B2, the output's last-focused
    // window, not the cursor-nearest B1. Adapter affinity (out-a) loses.
    let fourth = accepted(
        &mut engine,
        &report(
            4,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
                fact("win-c", "out-a", 100),
            ],
            "win-a",
            Some((1000, 300)),
            None,
            None,
        ),
    );
    assert_eq!(homed(&fourth, "win-c").0, "out-b");
    assert_eq!(homed(&fourth, "win-a").0, "out-a");
    // B2's column split vertically: C takes B2's bottom half.
    assert_eq!(allocation(&fourth, "win-c"), rect(1200, 280, 400, 280));
}

#[test]
fn hypr_same_output_focus_anchors_despite_cursor_on_neighbor() {
    // Same-output under Hyprland: the focused window anchors even with
    // the cursor over its neighbor (Tier 1 same-output selected-focus
    // holds in all four; the pinned active-window branch covers the
    // target workspace itself).
    let mut engine = engine_for(
        SwitchTarget::Active,
        FreshPlacement::ActiveOutputCursorClosest,
    );
    accepted(
        &mut engine,
        &report(
            1,
            vec![fact("win-a", "out-a", 0)],
            "win-a",
            None,
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 400)],
            "win-a",
            None,
            None,
            None,
        ),
    );
    // Cursor over B's right half; C homes to out-a and splits A.
    let third = accepted(
        &mut engine,
        &report(
            3,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 400),
                fact("win-c", "out-a", 100),
            ],
            "win-a",
            Some((600, 300)),
            None,
            None,
        ),
    );
    assert_eq!(homed(&third, "win-c").0, "out-a");
    assert_eq!(allocation(&third, "win-c"), rect(0, 280, 400, 280));
}

#[test]
fn restored_intent_lanes_keep_native_affinity() {
    // A sticky / floating / automatic-fixed lifetime first seen after
    // bootstrap is restored intent, not a tiled candidate: it keeps
    // native affinity instead of routing by policy.
    let mut engine = seeded_disagreement(FreshPlacement::ActiveOutputMru);
    let mut sticky = fact("win-s", "out-b", 900);
    sticky.sticky = Some(true);
    let mut floated = fact("win-f", "out-b", 900);
    floated.transient = Some(true);
    let mut automatic = fact("win-g", "out-b", 900);
    automatic.hints = Some(WindowSizeHints {
        min_w: Some(40),
        min_h: Some(90),
        max_w: Some(40),
        max_h: Some(90),
    });
    let fourth = accepted(
        &mut engine,
        &report(
            4,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
                sticky,
                floated,
                automatic,
            ],
            "win-a",
            Some((100, 300)),
            None,
            None,
        ),
    );
    assert_eq!(homed(&fourth, "win-s").0, "out-b");
    assert_eq!(homed(&fourth, "win-f").0, "out-b");
    assert_eq!(homed(&fourth, "win-g").0, "out-b");
}

#[test]
fn rebind_adopts_native_affinity_for_unknown_lifetimes() {
    // A new adapter incarnation re-adopts natively: unknown lifetimes
    // keep screen affinity on the first post-rebind report while
    // retained members stay homed.
    let mut engine = seeded_disagreement(FreshPlacement::ActiveOutputMru);
    rebind(
        &mut engine,
        "adapter-2",
        SwitchTarget::Active,
        FreshPlacement::ActiveOutputMru,
    );
    let mut rebound = report(
        4,
        vec![
            anon(fact("win-b1", "out-b", 800)),
            anon(fact("win-b2", "out-b", 1200)),
            anon(fact("win-a", "out-a", 0)),
            anon(fact("win-c", "out-b", 900)),
        ],
        "win-a",
        Some((100, 300)),
        None,
        None,
    );
    rebound.adapter_incarnation = "adapter-2".to_owned();
    rebound.core_generation = engine.core_generation().to_owned();
    let first = accepted(&mut engine, &rebound);
    assert_eq!(homed(&first, "win-c").0, "out-b");
    assert_eq!(homed(&first, "win-a").0, "out-a");
    assert_eq!(homed(&first, "win-b1").0, "out-b");
}

#[test]
fn floating_scope_still_supports_later_fresh_placement() {
    // A stored floating output view owns no Engine session, yet a later
    // tiled lifetime still routes by fresh-placement policy.
    let mut engine = seeded_disagreement(FreshPlacement::ActiveOutputMru);
    let base = accepted(
        &mut engine,
        &report(
            4,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
            ],
            "win-a",
            None,
            None,
            None,
        ),
    );
    let view_b = view_of(&base, "out-b").expect("view b");
    accepted(
        &mut engine,
        &report(
            5,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
            ],
            "win-a",
            None,
            Some(11),
            Some(WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-b".to_owned()),
                workspace: tiler_core::directional::WorkspaceId(view_b),
                tiled: false,
            }),
        ),
    );
    let sixth = accepted(
        &mut engine,
        &report(
            6,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
                fact("win-c", "out-b", 900),
            ],
            "win-a",
            Some((100, 300)),
            None,
            None,
        ),
    );
    assert_eq!(homed(&sixth, "win-c").0, "out-a");
}

#[test]
fn hypr_routes_cursor_output_with_cursor_closest_anchor() {
    let mut engine = seeded_disagreement(FreshPlacement::ActiveOutputCursorClosest);
    // Same disagreement, cursor over B1: Hyprland splits B1, the
    // cursor-closest node, while MRU would split B2.
    let fourth = accepted(
        &mut engine,
        &report(
            4,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
                fact("win-c", "out-a", 100),
            ],
            "win-a",
            Some((900, 300)),
            None,
            None,
        ),
    );
    assert_eq!(homed(&fourth, "win-c").0, "out-b");
    assert_eq!(allocation(&fourth, "win-c"), rect(800, 280, 400, 280));
}

#[test]
fn i3_sway_ignores_cursor_for_output_and_anchor() {
    let mut engine = seeded_disagreement(FreshPlacement::FocusedOutputMru);
    // Cursor on out-b, focus on A: i3/sway admit into the focused
    // output, splitting its last-focused window A.
    let fourth = accepted(
        &mut engine,
        &report(
            4,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
                fact("win-c", "out-a", 100),
            ],
            "win-a",
            Some((1000, 300)),
            None,
            None,
        ),
    );
    assert_eq!(homed(&fourth, "win-c").0, "out-a");
    // A filled out-a alone, wide: horizontal split, C takes the right half.
    assert_eq!(allocation(&fourth, "win-c"), rect(400, 0, 400, 560));
}

#[test]
fn cursor_output_wins_against_adapter_affinity_in_both_directions() {
    let mut engine = seeded_disagreement(FreshPlacement::ActiveOutputMru);
    // Cursor on out-a, newcomer natively on out-b: cursor output wins.
    let fourth = accepted(
        &mut engine,
        &report(
            4,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
                fact("win-d", "out-b", 900),
            ],
            "win-b2",
            Some((100, 300)),
            None,
            None,
        ),
    );
    assert_eq!(homed(&fourth, "win-d").0, "out-a");
}

#[test]
fn missing_and_outside_cursor_fall_back_to_focused_then_primary() {
    let mut engine = seeded_disagreement(FreshPlacement::ActiveOutputMru);
    // No cursor: focused output wins over adapter affinity.
    let fourth = accepted(
        &mut engine,
        &report(
            4,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
                fact("win-e", "out-b", 900),
            ],
            "win-a",
            None,
            None,
            None,
        ),
    );
    assert_eq!(homed(&fourth, "win-e").0, "out-a");
    // Cursor outside every screen: same focused fallback.
    let fifth = accepted(
        &mut engine,
        &report(
            5,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
                fact("win-e", "out-a", 100),
                fact("win-f", "out-b", 900),
            ],
            "win-a",
            Some((5000, 5000)),
            None,
            None,
        ),
    );
    assert_eq!(homed(&fifth, "win-f").0, "out-a");
}

#[test]
fn no_facts_at_all_falls_back_to_primary() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    accepted(
        &mut engine,
        &report(1, vec![fact("win-a", "out-a", 0)], "", None, None, None),
    );
    // No cursor and no focus: the primary output wins over adapter
    // affinity, never an invented focus.
    let second = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("win-a", "out-a", 0), fact("win-g", "out-b", 900)],
            "",
            None,
            None,
            None,
        ),
    );
    assert_eq!(homed(&second, "win-g").0, "out-a");
}

#[test]
fn bootstrap_adopts_native_affinity_despite_cursor() {
    // First report on a fresh engine: native affinity wins, the cursor
    // never routes. This is the startup/restart quiet path.
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![fact("win-a", "out-a", 0)],
            "",
            Some((1000, 300)),
            None,
            None,
        ),
    );
    assert_eq!(homed(&first, "win-a").0, "out-a");
}

#[test]
fn restart_initial_report_adopts_native_affinity() {
    // A restarted engine (no retained sessions) adopts native affinity
    // for the whole roster even under cursor/focus disagreement.
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
            ],
            "win-a",
            Some((1000, 300)),
            None,
            None,
        ),
    );
    assert_eq!(homed(&first, "win-a").0, "out-a");
    assert_eq!(homed(&first, "win-b1").0, "out-b");
    assert_eq!(homed(&first, "win-b2").0, "out-b");
}

#[test]
fn settings_change_moves_no_member() {
    let mut engine = seeded_disagreement(FreshPlacement::ActiveOutputMru);
    let before = accepted(
        &mut engine,
        &report(
            4,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
            ],
            "win-a",
            Some((1000, 300)),
            None,
            None,
        ),
    );
    // Flip placement and move the cursor with an identical roster:
    // membership must read exactly as before. The flip travels through
    // the revisioned settings channel, mirroring the original report's
    // carried values.
    let flipped = engine
        .apply_test_settings(
            1,
            vec![
                (
                    "switchTarget".to_owned(),
                    RawSettingValue::String("focused-output".to_owned()),
                ),
                (
                    "freshPlacement".to_owned(),
                    RawSettingValue::String("active-output-cursor-closest".to_owned()),
                ),
            ],
        )
        .expect("settings flip");
    assert_eq!(
        flipped.status,
        tiler_core::connection::SettingsStatus::Accepted
    );
    let after = accepted(
        &mut engine,
        &report(
            5,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
            ],
            "win-b2",
            Some((100, 300)),
            None,
            None,
        ),
    );
    for window in ["win-a", "win-b1", "win-b2"] {
        assert_eq!(homed(&after, window), homed(&before, window), "{window}");
    }
}

#[test]
fn closed_lifetime_reused_as_fresh_newcomer() {
    let mut engine = seeded_disagreement(FreshPlacement::ActiveOutputMru);
    // Close B2, then re-admit the same id natively on out-a: the reused
    // lifetime routes as a fresh newcomer to the cursor output.
    let mut closed = report(
        4,
        vec![fact("win-b1", "out-b", 800), fact("win-a", "out-a", 0)],
        "win-a",
        Some((1000, 300)),
        None,
        None,
    );
    closed.closed = vec![WindowId("win-b2".to_owned())];
    accepted(&mut engine, &closed);
    let fifth = accepted(
        &mut engine,
        &report(
            5,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-a", "out-a", 0),
                fact("win-b2", "out-a", 100),
            ],
            "win-a",
            Some((1000, 300)),
            None,
            None,
        ),
    );
    assert_eq!(homed(&fifth, "win-b2").0, "out-b");
}

#[test]
fn all_switch_verbs_resolve_cursor_output_under_disagreement() {
    let mut engine = seeded_disagreement(FreshPlacement::ActiveOutputMru);
    let view_a = view_of(
        &accepted(
            &mut engine,
            &report(
                4,
                vec![
                    fact("win-b1", "out-b", 800),
                    fact("win-b2", "out-b", 1200),
                    fact("win-a", "out-a", 0),
                ],
                "win-a",
                Some((1000, 300)),
                None,
                None,
            ),
        ),
        "out-a",
    )
    .expect("view a");
    // Trailing creation lands on the cursor output, never the focused one.
    let fifth = accepted(
        &mut engine,
        &report(
            5,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
            ],
            "win-a",
            Some((1000, 300)),
            Some(11),
            Some(WorldCommand::SelectTrailing { output: None }),
        ),
    );
    let trailing_b = view_of(&fifth, "out-b").expect("trailing on out-b");
    assert_ne!(
        Some(trailing_b.as_str()),
        view_of(&fifth, "out-a").as_deref()
    );
    assert_eq!(view_of(&fifth, "out-a").as_deref(), Some(view_a.as_str()));
    // Numbered selection on the cursor output's ring.
    let sixth = accepted(
        &mut engine,
        &report(
            6,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
            ],
            "win-a",
            Some((1000, 300)),
            Some(12),
            Some(WorldCommand::SelectNumbered {
                output: None,
                index: 1,
            }),
        ),
    );
    assert_eq!(view_of(&sixth, "out-a").as_deref(), Some(view_a.as_str()));
    // Relative step on the cursor output's ring.
    let seventh = accepted(
        &mut engine,
        &report(
            7,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
            ],
            "win-a",
            Some((1000, 300)),
            Some(13),
            Some(WorldCommand::SelectRelative {
                output: None,
                delta: 1,
            }),
        ),
    );
    assert_eq!(view_of(&seventh, "out-a").as_deref(), Some(view_a.as_str()));
    assert_ne!(
        view_of(&seventh, "out-b").as_deref(),
        view_of(&sixth, "out-b").as_deref()
    );
    // Previous toggle walks the cursor output's history only.
    let eighth = accepted(
        &mut engine,
        &report(
            8,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
            ],
            "win-a",
            Some((1000, 300)),
            Some(14),
            Some(WorldCommand::SelectPrevious { output: None }),
        ),
    );
    assert_eq!(view_of(&eighth, "out-a").as_deref(), Some(view_a.as_str()));
    assert_eq!(
        view_of(&eighth, "out-b").as_deref(),
        view_of(&sixth, "out-b").as_deref()
    );
}

#[test]
fn focused_switch_target_and_explicit_output_ignore_cursor() {
    let mut engine = seeded_disagreement(FreshPlacement::ActiveOutputMru);
    let base = accepted(
        &mut engine,
        &report(
            4,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
            ],
            "win-a",
            Some((1000, 300)),
            None,
            None,
        ),
    );
    let view_b = view_of(&base, "out-b").expect("view b");
    // Focused switch target acts on out-a despite the out-b cursor. The
    // target travels through the revisioned settings channel, mirroring
    // the original report's carried value.
    let focused = engine
        .apply_test_settings(
            1,
            vec![(
                "switchTarget".to_owned(),
                RawSettingValue::String("focused-output".to_owned()),
            )],
        )
        .expect("focused switch");
    assert_eq!(
        focused.status,
        tiler_core::connection::SettingsStatus::Accepted
    );
    let fifth = accepted(
        &mut engine,
        &report(
            5,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
            ],
            "win-a",
            Some((1000, 300)),
            Some(11),
            Some(WorldCommand::SelectRelative {
                output: None,
                delta: 1,
            }),
        ),
    );
    assert_eq!(view_of(&fifth, "out-b").as_deref(), Some(view_b.as_str()));
    // A genuinely semantic explicit output passes through untouched.
    // (The live trailing empty selected above is reused, so the out-a
    // view reads the same trailing id while out-b stays put.)
    let sixth = accepted(
        &mut engine,
        &report(
            6,
            vec![
                fact("win-b1", "out-b", 800),
                fact("win-b2", "out-b", 1200),
                fact("win-a", "out-a", 0),
            ],
            "win-a",
            Some((1000, 300)),
            Some(12),
            Some(WorldCommand::SelectTrailing {
                output: Some(OutputId("out-a".to_owned())),
            }),
        ),
    );
    assert_eq!(view_of(&sixth, "out-b").as_deref(), Some(view_b.as_str()));
    assert_eq!(
        view_of(&sixth, "out-a").as_deref(),
        view_of(&fifth, "out-a").as_deref()
    );
}

#[test]
fn sends_resolve_on_focused_member_output_despite_cursor() {
    let mut engine = seeded_disagreement(FreshPlacement::ActiveOutputMru);
    // Cursor on out-b throughout: sends still resolve on each mover's own
    // (focused-claim) output. Explicit send contracts are unchanged: the
    // adapter claim must name the mover's output.
    for (seq, window, expect, command) in [
        (
            4u64,
            "win-a",
            "out-a",
            WorldCommand::SendNumbered {
                window: tiler_core::directional::WindowSubject::Window(WindowId(
                    "win-a".to_owned(),
                )),
                source: SendSource::Explicit(OutputId("out-a".to_owned())),
                index: 2,
                follow: false,
            },
        ),
        (
            5u64,
            "win-b1",
            "out-b",
            WorldCommand::SendRelative {
                window: tiler_core::directional::WindowSubject::Window(WindowId(
                    "win-b1".to_owned(),
                )),
                source: SendSource::Explicit(OutputId("out-b".to_owned())),
                delta: 1,
                follow: false,
            },
        ),
    ] {
        let reply = accepted(
            &mut engine,
            &report(
                seq,
                vec![
                    fact("win-b1", "out-b", 800),
                    fact("win-b2", "out-b", 1200),
                    fact("win-a", "out-a", 0),
                ],
                window,
                Some((1000, 300)),
                Some(10 + seq),
                Some(command),
            ),
        );
        assert!(
            reply.transfers.iter().any(|t| t.target_output.0 == expect),
            "homed-output send for {window}: {reply:?}",
        );
        assert!(
            reply
                .transfers
                .iter()
                .filter(|t| t.operation_id == format!("op-{}", 10 + seq))
                .all(|t| t.target_output.0 == expect),
            "send resolves on mover output for {window}: {reply:?}",
        );
    }
}

#[test]
fn retained_settings_are_observable() {
    // Cursor warp needs the warp capability; the rest rides the handshake.
    let mut engine = engine_for_with_capabilities(
        SwitchTarget::Active,
        FreshPlacement::ActiveOutputMru,
        HostCapabilities {
            warp: true,
            // Fixtures carry native sticky and maximize facts; the lane
            // under test is the native route.
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
    );
    accepted(
        &mut engine,
        &report(
            1,
            vec![fact("win-a", "out-a", 0)],
            "win-a",
            Some((100, 300)),
            None,
            None,
        ),
    );
    assert_eq!(engine.switch_target(), SwitchTarget::Active);
    assert_eq!(engine.fresh_placement(), FreshPlacement::ActiveOutputMru);
    assert!(!engine.focus_follows_cursor());
    assert!(!engine.cursor_warp());
    assert_eq!(engine.last_cursor(), Some((100, 300)));
    // The flipped settings arrive through the revisioned settings channel,
    // mirroring the original second report's carried values.
    let flipped = engine
        .apply_test_settings(
            1,
            vec![
                (
                    "switchTarget".to_owned(),
                    RawSettingValue::String("focused-output".to_owned()),
                ),
                (
                    "freshPlacement".to_owned(),
                    RawSettingValue::String("focused-output-last-focused".to_owned()),
                ),
                ("focusFollowsCursor".to_owned(), RawSettingValue::Bool(true)),
                ("cursorWarp".to_owned(), RawSettingValue::Bool(true)),
            ],
        )
        .expect("settings flip");
    assert_eq!(
        flipped.status,
        tiler_core::connection::SettingsStatus::Accepted
    );
    let warped = report(
        2,
        vec![fact("win-a", "out-a", 0)],
        "win-a",
        None,
        None,
        None,
    );
    accepted(&mut engine, &warped);
    assert_eq!(engine.switch_target(), SwitchTarget::Focused);
    assert_eq!(engine.fresh_placement(), FreshPlacement::FocusedOutputMru);
    assert!(engine.focus_follows_cursor());
    assert!(engine.cursor_warp());
    assert_eq!(engine.last_cursor(), None);
}

#[test]
fn out_of_bounds_cursor_refuses_at_validation() {
    use tiler_core::world_report_v4_checks::{report_digest_v4, validate_report_v4_reason};
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let bad = report(
        1,
        vec![fact("win-a", "out-a", 0)],
        "",
        Some((40_000, 0)),
        None,
        None,
    );
    assert!(validate_report_v4_reason(&bad).is_some());
    assert_eq!(validate_report_v4_reason(&bad), Some("cursor-invalid"));
    match eval_report(&mut engine, &bad) {
        tiler_core::world_engine::WorldOutcome::Rejected { kind, .. } => {
            assert_eq!(kind, "snapshot-invalid")
        }
        other => panic!("expected snapshot-invalid, got {other:?}"),
    }
    // The digest seats the cursor: a carried cursor never aliases the
    // cursor-absent digest, so a cursor move never replays as a duplicate.
    let with_cursor = report(
        1,
        vec![fact("win-a", "out-a", 0)],
        "",
        Some((100, 300)),
        None,
        None,
    );
    let plain = report(1, vec![fact("win-a", "out-a", 0)], "", None, None, None);
    assert_ne!(report_digest_v4(&with_cursor), report_digest_v4(&plain));
}

#[test]
fn empty_seed_routes_first_newcomer_by_policy_both_directions() {
    // Empty complete seed bootstraps the phase; the first newcomer still
    // routes by cursor policy in both disagreement directions with a
    // retained admission request.
    for (native, cursor, expect) in [
        ("out-a", Some((1000, 300)), "out-b"),
        ("out-b", Some((100, 300)), "out-a"),
    ] {
        let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
        let seed = accepted(&mut engine, &report(1, vec![], "", None, None, None));
        assert!(seed.focus_request.is_none());
        let arrival = accepted(
            &mut engine,
            &report(
                2,
                vec![fact("win-n", native, 0)],
                "win-n",
                cursor,
                None,
                None,
            ),
        );
        assert_eq!(homed(&arrival, "win-n").0, expect, "native {native}");
        expect_admission_request(&arrival, "win-n");
    }
}

#[test]
fn close_all_then_new_lifetime_routes_by_policy() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    accepted(
        &mut engine,
        &report(
            1,
            vec![fact("win-a", "out-a", 0)],
            "win-a",
            None,
            None,
            None,
        ),
    );
    let mut closed = report(2, vec![], "", None, None, None);
    closed.closed = vec![WindowId("win-a".to_owned())];
    let empty = accepted(&mut engine, &closed);
    assert!(empty.focus_request.is_none());
    let arrival = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-n", "out-b", 900)],
            "win-n",
            Some((100, 300)),
            None,
            None,
        ),
    );
    assert_eq!(homed(&arrival, "win-n").0, "out-a");
    expect_admission_request(&arrival, "win-n");
}

#[test]
fn incomplete_gap_then_complete_newcomer_routes() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    accepted(
        &mut engine,
        &report(
            1,
            vec![fact("win-a", "out-a", 0)],
            "win-a",
            None,
            None,
            None,
        ),
    );
    let mut gap = report(
        2,
        vec![fact("win-a", "out-a", 0)],
        "win-a",
        None,
        None,
        None,
    );
    gap.inventory_complete = false;
    accepted(&mut engine, &gap);
    let arrival = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-a", "out-a", 0), fact("win-n", "out-b", 900)],
            "win-a",
            Some((100, 300)),
            None,
            None,
        ),
    );
    assert_eq!(homed(&arrival, "win-n").0, "out-a");
    expect_admission_request(&arrival, "win-n");
}

#[test]
fn initial_incomplete_then_first_complete_stays_native_then_later_routes() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let mut partial = report(
        1,
        vec![fact("win-a", "out-a", 0)],
        "win-a",
        Some((1000, 300)),
        None,
        None,
    );
    partial.inventory_complete = false;
    accepted(&mut engine, &partial);
    // First complete is the startup baseline even though win-b was unseen
    // during the gap: both stay native and quiet.
    let baseline = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
            "win-a",
            Some((1000, 300)),
            None,
            None,
        ),
    );
    assert_eq!(homed(&baseline, "win-a").0, "out-a");
    assert_eq!(homed(&baseline, "win-b").0, "out-b");
    let arrival = accepted(
        &mut engine,
        &report(
            3,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-b", 800),
                fact("win-c", "out-b", 900),
            ],
            "win-a",
            Some((100, 300)),
            None,
            None,
        ),
    );
    assert_eq!(homed(&arrival, "win-c").0, "out-a");
    expect_admission_request(&arrival, "win-c");
}

#[test]
fn floating_newcomer_keeps_native_then_tiled_routes() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    accepted(&mut engine, &report(1, vec![], "", None, None, None));
    let mut floated = fact("win-f", "out-b", 900);
    floated.transient = Some(true);
    let first = accepted(
        &mut engine,
        &report(2, vec![floated], "win-f", Some((100, 300)), None, None),
    );
    assert_eq!(homed(&first, "win-f").0, "out-b");
    let arrival = accepted(
        &mut engine,
        &report(
            3,
            vec![
                {
                    let mut f = fact("win-f", "out-b", 900);
                    f.transient = Some(true);
                    f
                },
                fact("win-t", "out-b", 950),
            ],
            "win-f",
            Some((100, 300)),
            None,
            None,
        ),
    );
    assert_eq!(homed(&arrival, "win-t").0, "out-a");
}

#[test]
fn rebind_baseline_quiet_then_later_newcomer_routes() {
    let mut engine = seeded_disagreement(FreshPlacement::ActiveOutputMru);
    rebind(
        &mut engine,
        "adapter-2",
        SwitchTarget::Active,
        FreshPlacement::ActiveOutputMru,
    );
    let mut rebound = report(
        4,
        vec![
            anon(fact("win-b1", "out-b", 800)),
            anon(fact("win-b2", "out-b", 1200)),
            anon(fact("win-a", "out-a", 0)),
            anon(fact("win-c", "out-b", 900)),
        ],
        "win-a",
        Some((100, 300)),
        None,
        None,
    );
    rebound.adapter_incarnation = "adapter-2".to_owned();
    rebound.core_generation = engine.core_generation().to_owned();
    let first = accepted(&mut engine, &rebound);
    assert_eq!(homed(&first, "win-c").0, "out-b");
    assert_eq!(homed(&first, "win-a").0, "out-a");
    let mut later = report(
        5,
        vec![
            anon(fact("win-b1", "out-b", 800)),
            anon(fact("win-b2", "out-b", 1200)),
            anon(fact("win-a", "out-a", 0)),
            anon(fact("win-c", "out-b", 900)),
            anon(fact("win-d", "out-b", 950)),
        ],
        "win-a",
        Some((100, 300)),
        None,
        None,
    );
    later.adapter_incarnation = "adapter-2".to_owned();
    later.core_generation = engine.core_generation().to_owned();
    let arrival = accepted(&mut engine, &later);
    assert_eq!(homed(&arrival, "win-d").0, "out-a");
    expect_admission_request(&arrival, "win-d");
}

// ---------------------------------------------------------------------------
// Sampled active-output latch (option A): core retains one active output
// seeded by the first usable pointer sample. A sampled pointer crossing
// updates it; a confirmed cross-output directional focus or send-follow
// updates it without moving the pointer baseline; ordinary focus evidence
// (app activation, native refusal, a stay send) never does. Implicit
// (active) switch/fresh resolution reads the latch, never the live
// sampled pointer, so these tests keep the pointer parked on out-a while
// the latch sits on out-b wherever the two must disagree.
// ---------------------------------------------------------------------------

const CURSOR_L: (i32, i32) = (100, 300);
const CURSOR_R: (i32, i32) = (900, 300);
const OUT_A: &str = "out-a";
const OUT_B: &str = "out-b";
const OUT_C: &str = "out-c";

fn wide_fact(window: &str, output: &str, x: i32) -> WindowFact {
    let mut fact = fact(window, output, x);
    fact.rect = Some(rect(x, 0, 400, 300));
    fact
}

fn ab_windows() -> Vec<WindowFact> {
    vec![wide_fact("win-a", OUT_A, 0), wide_fact("win-b", OUT_B, 800)]
}

/// Seeds win-a on out-a and win-b on out-b with the pointer sampled on
/// out-a (the latch seeds out-a) and win-a focused. Returns the window
/// facts plus each output's shown workspace.
fn seed_ab(engine: &mut WorldEngine) -> (Vec<WindowFact>, String, String) {
    let windows = ab_windows();
    accepted(
        engine,
        &report(1, windows.clone(), "win-a", Some(CURSOR_L), None, None),
    );
    let seeded = accepted(
        engine,
        &report(2, windows.clone(), "win-a", Some(CURSOR_L), None, None),
    );
    (
        windows,
        homed(&seeded, "win-a").1,
        homed(&seeded, "win-b").1,
    )
}

#[allow(clippy::too_many_arguments)]
fn directional(
    engine: &mut WorldEngine,
    windows: &[WindowFact],
    seq: u64,
    cmd_seq: u64,
    window: &str,
    direction: Direction,
    focused: &str,
    cursor: (i32, i32),
    expect_target: &str,
) -> WorldReplyV4 {
    let reply = accepted(
        engine,
        &report(
            seq,
            windows.to_vec(),
            focused,
            Some(cursor),
            Some(cmd_seq),
            Some(WorldCommand::FocusDirectional {
                window: FocusDirectionalSubject::Window(WindowId(window.to_owned())),
                direction,
            }),
        ),
    );
    let request = reply
        .focus_request
        .as_ref()
        .unwrap_or_else(|| panic!("directional focus request: {reply:?}"));
    assert_eq!(
        request.target,
        tiler_core::world_report::FocusTarget::Window(WindowId(expect_target.to_owned())),
        "directional target"
    );
    reply
}

/// Confirms a pending focus by reporting the target as native foreground.
fn confirm_focus(
    engine: &mut WorldEngine,
    windows: &[WindowFact],
    seq: u64,
    focused: &str,
    cursor: (i32, i32),
) -> WorldReplyV4 {
    accepted(
        engine,
        &report(seq, windows.to_vec(), focused, Some(cursor), None, None),
    )
}

/// Adds a fresh newcomer (adapter affinity out-a) and returns the reply;
/// the probe window joins `windows` for later reports in the sequence.
fn probe_fresh(
    engine: &mut WorldEngine,
    windows: &mut Vec<WindowFact>,
    seq: u64,
    window: &str,
    focused: &str,
    cursor: (i32, i32),
) -> WorldReplyV4 {
    windows.push(fact(window, OUT_A, 100));
    accepted(
        engine,
        &report(seq, windows.clone(), focused, Some(cursor), None, None),
    )
}

#[test]
fn active_output_confirmed_directional_crossing_latches_switch_and_fresh() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (windows, view_a, view_b) = seed_ab(&mut engine);
    // Keyboard crosses to out-b; the pointer never leaves out-a.
    directional(
        &mut engine,
        &windows,
        3,
        21,
        "win-a",
        Direction::Right,
        "win-a",
        CURSOR_L,
        "win-b",
    );
    confirm_focus(&mut engine, &windows, 4, "win-b", CURSOR_L);
    // Pointer motion within out-a must not move the latch back.
    confirm_focus(&mut engine, &windows, 5, "win-b", (700, 300));
    // The next implicit active switch resolves on the latched out-b ring.
    let switched = accepted(
        &mut engine,
        &report(
            6,
            windows.clone(),
            "win-b",
            Some((700, 300)),
            Some(22),
            Some(WorldCommand::SelectRelative {
                output: None,
                delta: 1,
            }),
        ),
    );
    assert_ne!(
        view_of(&switched, OUT_B).as_deref(),
        Some(view_b.as_str()),
        "implicit switch must act on latched out-b"
    );
    assert_eq!(
        view_of(&switched, OUT_A).as_deref(),
        Some(view_a.as_str()),
        "implicit switch must not act on pointer-sampled out-a"
    );
    // And a fresh birth chooses the latched output.
    let mut windows = windows;
    let probe = probe_fresh(&mut engine, &mut windows, 7, "win-c", "win-b", (700, 300));
    assert_eq!(
        homed(&probe, "win-c").0,
        OUT_B,
        "fresh birth must choose latched out-b"
    );
}

#[test]
fn active_output_sample_crossing_latches_and_within_output_movement_does_not() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (mut windows, _view_a, _view_b) = seed_ab(&mut engine);
    // Movement within out-a: latch stays out-a.
    confirm_focus(&mut engine, &windows, 3, "win-a", (700, 300));
    let within_l = probe_fresh(&mut engine, &mut windows, 4, "win-c", "win-a", (700, 300));
    assert_eq!(homed(&within_l, "win-c").0, OUT_A);
    // Sampled crossing to out-b (focus unchanged on out-a) latches out-b.
    confirm_focus(&mut engine, &windows, 5, "win-a", CURSOR_R);
    let crossed = probe_fresh(&mut engine, &mut windows, 6, "win-d", "win-a", CURSOR_R);
    assert_eq!(homed(&crossed, "win-d").0, OUT_B);
    // Movement within out-b keeps the latch.
    confirm_focus(&mut engine, &windows, 7, "win-a", (1500, 300));
    let within_r = probe_fresh(&mut engine, &mut windows, 8, "win-e", "win-a", (1500, 300));
    assert_eq!(homed(&within_r, "win-e").0, OUT_B);
    // Sampled crossing back latches out-a again.
    confirm_focus(&mut engine, &windows, 9, "win-a", CURSOR_L);
    let back = probe_fresh(&mut engine, &mut windows, 10, "win-f", "win-a", CURSOR_L);
    assert_eq!(homed(&back, "win-f").0, OUT_A);
}

#[test]
fn active_output_app_activation_and_native_refusal_do_not_latch() {
    // Native refusal: the directional request is refused by the setter
    // (pre == post), so the latch must stay on out-a.
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (mut windows, _view_a, _view_b) = seed_ab(&mut engine);
    let issued = directional(
        &mut engine,
        &windows,
        3,
        21,
        "win-a",
        Direction::Right,
        "win-a",
        CURSOR_L,
        "win-b",
    );
    let request = issued.focus_request.as_ref().expect("issued request");
    let mut refused = report(4, windows.clone(), "win-a", Some(CURSOR_L), None, None);
    refused.focus_feedback = vec![FocusFeedback {
        id: request.id.clone(),
        target: Some(WindowId("win-b".to_owned())),
        revision: request.issued_revision,
        disposition: FocusDisposition::Called {
            setter: FrameSetter::Refused,
            reason: VisibilityReason::NativeRefused,
        },
        pre: Some(WindowId("win-a".to_owned())),
        post: Some(WindowId("win-a".to_owned())),
        foreground_proven: true,
        arrival: vec![],
        attempt_ms: 1,
    }];
    accepted(&mut engine, &refused);
    let after_refusal = probe_fresh(&mut engine, &mut windows, 5, "win-c", "win-a", CURSOR_L);
    assert_eq!(
        homed(&after_refusal, "win-c").0,
        OUT_A,
        "a refused crossing must not latch out-b"
    );

    // App activation: foreground returns to win-a with no keyboard cause
    // and no pointer crossing; the latched out-b must survive it.
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (mut windows, _view_a, _view_b) = seed_ab(&mut engine);
    directional(
        &mut engine,
        &windows,
        3,
        21,
        "win-a",
        Direction::Right,
        "win-a",
        CURSOR_L,
        "win-b",
    );
    confirm_focus(&mut engine, &windows, 4, "win-b", CURSOR_L);
    confirm_focus(&mut engine, &windows, 5, "win-a", CURSOR_L);
    let activated = probe_fresh(&mut engine, &mut windows, 6, "win-c", "win-a", CURSOR_L);
    assert_eq!(
        homed(&activated, "win-c").0,
        OUT_B,
        "app activation must not pull the latch back to out-a"
    );
}

#[test]
fn active_output_pointer_crossing_before_confirmation_wins() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (mut windows, _view_a, _view_b) = seed_ab(&mut engine);
    // Latch out-b by a confirmed crossing; the pointer baseline stays out-a.
    directional(
        &mut engine,
        &windows,
        3,
        21,
        "win-a",
        Direction::Right,
        "win-a",
        CURSOR_L,
        "win-b",
    );
    confirm_focus(&mut engine, &windows, 4, "win-b", CURSOR_L);
    // Keyboard now crosses back toward out-a...
    directional(
        &mut engine,
        &windows,
        5,
        22,
        "win-b",
        Direction::Left,
        "win-b",
        CURSOR_L,
        "win-a",
    );
    // ...but the pointer sample crosses onto out-b in the same report
    // that confirms the crossing to out-a. The sampled crossing wins.
    confirm_focus(&mut engine, &windows, 6, "win-a", CURSOR_R);
    let probe = probe_fresh(&mut engine, &mut windows, 7, "win-c", "win-a", (1000, 300));
    assert_eq!(
        homed(&probe, "win-c").0,
        OUT_B,
        "a pointer crossing sampled before confirmation must win over it"
    );
}

#[test]
fn active_output_send_follow_latches_on_confirmation() {
    // Follow: the mover lands on out-b and focus follows it; the
    // confirmation latches out-b while the pointer stays on out-a.
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (windows, _view_a, _view_b) = seed_ab(&mut engine);
    let sent = accepted(
        &mut engine,
        &report(
            3,
            windows.clone(),
            "win-a",
            Some(CURSOR_L),
            Some(21),
            Some(WorldCommand::SendDirectional {
                window: WindowSubject::Window(WindowId("win-a".to_owned())),
                direction: Direction::Right,
                follow: true,
            }),
        ),
    );
    assert!(
        sent.transfers.iter().any(|t| t.target_output.0 == OUT_B),
        "follow send targets out-b: {sent:?}"
    );
    let mut arrived = vec![
        wide_fact("win-b", OUT_B, 800),
        wide_fact("win-a", OUT_B, 1200),
    ];
    confirm_focus(&mut engine, &arrived, 4, "win-a", CURSOR_L);
    let probe = probe_fresh(&mut engine, &mut arrived, 5, "win-c", "win-a", CURSOR_L);
    assert_eq!(
        homed(&probe, "win-c").0,
        OUT_B,
        "confirmed send-follow must latch the mover's output"
    );
}

#[test]
fn active_output_stay_send_does_not_latch() {
    // Stay: the mover lands on out-a but focus stays on out-b (the
    // latch); a stay send must not move the latch to the mover's output.
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    accepted(
        &mut engine,
        &report(
            1,
            vec![
                wide_fact("win-a", OUT_A, 0),
                wide_fact("win-b1", OUT_B, 800),
                wide_fact("win-b2", OUT_B, 1200),
            ],
            "win-a",
            Some(CURSOR_L),
            None,
            None,
        ),
    );
    let seeded = accepted(
        &mut engine,
        &report(
            2,
            vec![
                wide_fact("win-a", OUT_A, 0),
                wide_fact("win-b1", OUT_B, 800),
                wide_fact("win-b2", OUT_B, 1200),
            ],
            "win-a",
            Some(CURSOR_L),
            None,
            None,
        ),
    );
    let stay_windows = vec![
        wide_fact("win-a", OUT_A, 0),
        wide_fact("win-b1", OUT_B, 800),
        wide_fact("win-b2", OUT_B, 1200),
    ];
    let _view_a = homed(&seeded, "win-a").1;
    directional(
        &mut engine,
        &stay_windows,
        3,
        21,
        "win-a",
        Direction::Right,
        "win-a",
        CURSOR_L,
        "win-b2",
    );
    confirm_focus(&mut engine, &stay_windows, 4, "win-b2", CURSOR_L);
    let sent = accepted(
        &mut engine,
        &report(
            5,
            stay_windows.clone(),
            "win-b2",
            Some(CURSOR_L),
            Some(22),
            Some(WorldCommand::SendDirectional {
                window: WindowSubject::Window(WindowId("win-b2".to_owned())),
                direction: Direction::Left,
                follow: false,
            }),
        ),
    );
    assert!(
        sent.transfers.iter().any(|t| t.target_output.0 == OUT_A),
        "stay send targets out-a: {sent:?}"
    );
    let mut arrived = vec![
        wide_fact("win-a", OUT_A, 0),
        wide_fact("win-b2", OUT_A, 400),
        wide_fact("win-b1", OUT_B, 800),
    ];
    confirm_focus(&mut engine, &arrived, 6, "win-b1", CURSOR_L);
    let probe = probe_fresh(&mut engine, &mut arrived, 7, "win-c", "win-b1", CURSOR_L);
    assert_eq!(
        homed(&probe, "win-c").0,
        OUT_B,
        "a stay send must not move the latch to the mover's output"
    );
}

#[test]
fn active_output_send_follow_native_refusal_keeps_source_latch() {
    // A follow send whose native membership write is refused, with
    // foreground never leaving the mover: neither the delayed report
    // (destination membership still unknown) nor the refusal may latch
    // the destination. Latch success needs observed foreground AND
    // settled observed membership at the destination, keyed to the
    // one candidate (command/window/destination).
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (mut windows, view_a, view_b) = seed_ab(&mut engine);
    let sent = accepted(
        &mut engine,
        &report(
            3,
            windows.clone(),
            "win-a",
            Some(CURSOR_L),
            Some(21),
            Some(WorldCommand::SendDirectional {
                window: WindowSubject::Window(WindowId("win-a".to_owned())),
                direction: Direction::Right,
                follow: true,
            }),
        ),
    );
    let transfer = sent
        .transfers
        .iter()
        .find(|t| t.target_output.0 == OUT_B)
        .unwrap_or_else(|| panic!("follow send transfer to out-b: {sent:?}"))
        .clone();
    // Delayed destination: observation unchanged, foreground still the
    // mover on out-a, membership unsettled. Fresh birth stays out-a.
    confirm_focus(&mut engine, &windows, 4, "win-a", CURSOR_L);
    let delayed = probe_fresh(&mut engine, &mut windows, 5, "win-c", "win-a", CURSOR_L);
    assert_eq!(
        homed(&delayed, "win-c").0,
        OUT_A,
        "an unsettled follow destination must not latch out-b"
    );
    // Native refusal of the membership write (pre == post == source).
    let mut refused = report(6, windows.clone(), "win-a", Some(CURSOR_L), None, None);
    refused.member_attempts = vec![MemberAttempt {
        operation_id: "op-21".to_owned(),
        window: WindowId("win-a".to_owned()),
        target_output: OutputId(OUT_B.to_owned()),
        target_workspace: transfer.target_workspace.clone(),
        disposition: FrameSetter::Refused.into(),
        pre: Some(WorkspaceRef::Logical {
            output: OutputId(OUT_A.to_owned()),
            workspace: WorkspaceId(view_a.clone()),
        }),
        post: Some(WorkspaceRef::Logical {
            output: OutputId(OUT_A.to_owned()),
            workspace: WorkspaceId(view_a.clone()),
        }),
        attempt_ms: 3,
    }];
    accepted(&mut engine, &refused);
    let after = probe_fresh(&mut engine, &mut windows, 7, "win-d", "win-a", CURSOR_L);
    assert_eq!(
        homed(&after, "win-d").0,
        OUT_A,
        "a natively refused follow send must keep the latch on the source"
    );
    let _ = view_b;
    let view_a_before = view_of(&after, OUT_A).expect("out-a view before switch");
    let view_b_before = view_of(&after, OUT_B).expect("out-b view before switch");
    // The implicit active switch likewise stays on the source ring.
    let switched = accepted(
        &mut engine,
        &report(
            8,
            windows.clone(),
            "win-a",
            Some(CURSOR_L),
            Some(22),
            Some(WorldCommand::SelectRelative {
                output: None,
                delta: 1,
            }),
        ),
    );
    assert_ne!(
        view_of(&switched, OUT_A).as_deref(),
        Some(view_a_before.as_str()),
        "implicit switch must stay on out-a after a refused follow send"
    );
    assert_eq!(
        view_of(&switched, OUT_B).as_deref(),
        Some(view_b_before.as_str()),
        "implicit switch must not move to the refused destination"
    );
}

#[test]
fn active_output_initial_single_output_and_focused_settings() {
    // Initial: no usable pointer sample yet seats the latch through the
    // existing fallback chain; the first usable sample then seeds it.
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let mut windows = vec![wide_fact("win-b", OUT_B, 800)];
    accepted(
        &mut engine,
        &report(1, windows.clone(), "win-b", None, None, None),
    );
    windows.push(fact("win-c", OUT_A, 100));
    let initial = accepted(
        &mut engine,
        &report(2, windows.clone(), "win-b", None, None, None),
    );
    assert_eq!(
        homed(&initial, "win-c").0,
        OUT_B,
        "initial fallback follows the focused output"
    );
    confirm_focus(&mut engine, &windows, 3, "win-b", CURSOR_L);
    let seeded = probe_fresh(&mut engine, &mut windows, 4, "win-d", "win-b", CURSOR_L);
    assert_eq!(
        homed(&seeded, "win-d").0,
        OUT_A,
        "the first usable pointer sample seeds the latch"
    );
    // Removal + single output: a complete topology without out-b drops
    // the latch to the live pointer output, out-a.
    confirm_focus(&mut engine, &windows, 5, "win-b", CURSOR_R);
    let mut single = report(
        6,
        vec![wide_fact("win-a", OUT_A, 0)],
        "win-a",
        Some(CURSOR_L),
        None,
        None,
    );
    single.screens = vec![screen(OUT_A, 0)];
    accepted(&mut engine, &single);
    let mut single_windows = vec![wide_fact("win-a", OUT_A, 0)];
    let mut single_probe = report(
        7,
        vec![wide_fact("win-a", OUT_A, 0), fact("win-e", OUT_A, 100)],
        "win-a",
        Some(CURSOR_L),
        None,
        None,
    );
    single_probe.screens = vec![screen(OUT_A, 0)];
    let after_removal = accepted(&mut engine, &single_probe);
    assert_eq!(
        homed(&after_removal, "win-e").0,
        OUT_A,
        "removing the latched output falls back to the live pointer output"
    );
    single_windows.clear();
    let mut switched = report(
        8,
        single_probe.windows.clone(),
        "win-a",
        Some(CURSOR_L),
        Some(21),
        Some(WorldCommand::SelectRelative {
            output: None,
            delta: 1,
        }),
    );
    switched.screens = vec![screen(OUT_A, 0)];
    let view_before = view_of(&after_removal, OUT_A).expect("single-output view before switch");
    let switched = accepted(&mut engine, &switched);
    assert_ne!(
        view_of(&switched, OUT_A).as_deref(),
        Some(view_before.as_str()),
        "a single-output implicit switch must advance the out-a view"
    );

    // Focused settings bypass the latch entirely, even with the pointer
    // sampled on the other output.
    let mut engine = engine_for(SwitchTarget::Focused, FreshPlacement::FocusedOutputMru);
    accepted(
        &mut engine,
        &report(
            1,
            vec![wide_fact("win-a", OUT_A, 0)],
            "win-a",
            Some(CURSOR_R),
            None,
            None,
        ),
    );
    let mut windows = ab_windows();
    let seeded = accepted(
        &mut engine,
        &report(2, windows.clone(), "win-a", Some(CURSOR_R), None, None),
    );
    let view_a = view_of(&seeded, OUT_A).expect("view a");
    let view_b = view_of(&seeded, OUT_B).expect("view b");
    let probe = probe_fresh(&mut engine, &mut windows, 3, "win-c", "win-a", CURSOR_R);
    assert_eq!(
        homed(&probe, "win-c").0,
        OUT_A,
        "focused fresh placement ignores the latch and the pointer"
    );
    let switched = accepted(
        &mut engine,
        &report(
            4,
            windows.clone(),
            "win-a",
            Some(CURSOR_R),
            Some(21),
            Some(WorldCommand::SelectRelative {
                output: None,
                delta: 1,
            }),
        ),
    );
    assert_eq!(
        view_of(&switched, OUT_B).as_deref(),
        Some(view_b.as_str()),
        "focused switch target ignores the latch and the pointer"
    );
    assert_ne!(
        view_of(&switched, OUT_A).as_deref(),
        Some(view_a.as_str()),
        "focused switch target acts on the focused output"
    );
}

#[test]
fn active_output_null_gap_retains_pointer_baseline_then_crossing_wins() {
    // Active R (out-b) latched by a confirmed crossing while the pointer
    // samples stay on L (out-a). A null sample must leave that baseline
    // alone: a later observed crossing to R still wins over a candidate
    // confirmation staged before the gap, instead of the post-gap point
    // being reseeded as stationary.
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (mut windows, _view_a, _view_b) = seed_ab(&mut engine);
    directional(
        &mut engine,
        &windows,
        3,
        21,
        "win-a",
        Direction::Right,
        "win-a",
        CURSOR_L,
        "win-b",
    );
    confirm_focus(&mut engine, &windows, 4, "win-b", CURSOR_L);
    // Keyboard crosses back toward out-a, then the sample goes null.
    directional(
        &mut engine,
        &windows,
        5,
        22,
        "win-b",
        Direction::Left,
        "win-b",
        CURSOR_L,
        "win-a",
    );
    accepted(
        &mut engine,
        &report(6, windows.clone(), "win-b", None, None, None),
    );
    // The sample reappears across the boundary on out-b in the very
    // report that confirms the crossing to out-a. The retained L
    // baseline makes this an observed crossing, so it wins.
    confirm_focus(&mut engine, &windows, 7, "win-a", CURSOR_R);
    let probe = probe_fresh(&mut engine, &mut windows, 8, "win-c", "win-a", CURSOR_R);
    assert_eq!(
        homed(&probe, "win-c").0,
        OUT_B,
        "a post-null observed crossing must win over the pending confirmation"
    );

    // Distinguish the rules on a fresh engine (no probe windows to be
    // picked as directional targets): latch R by a sampled crossing,
    // issue the crossing back to L, gap null, then reappear at the
    // retained point R. No movement means no crossing clear, so the
    // confirmation latches L normally.
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (mut windows, _view_a, _view_b) = seed_ab(&mut engine);
    confirm_focus(&mut engine, &windows, 3, "win-a", CURSOR_R);
    confirm_focus(&mut engine, &windows, 4, "win-b", CURSOR_R);
    directional(
        &mut engine,
        &windows,
        5,
        21,
        "win-b",
        Direction::Left,
        "win-b",
        CURSOR_R,
        "win-a",
    );
    accepted(
        &mut engine,
        &report(6, windows.clone(), "win-b", None, None, None),
    );
    confirm_focus(&mut engine, &windows, 7, "win-a", CURSOR_R);
    let probe = probe_fresh(&mut engine, &mut windows, 8, "win-c", "win-a", CURSOR_R);
    assert_eq!(
        homed(&probe, "win-c").0,
        OUT_A,
        "same-point confirmation after a null gap latches the candidate output"
    );
}

#[test]
fn active_output_removal_during_null_reseeds_on_next_usable_sample() {
    // Latch out-b by a confirmed crossing while the pointer baseline
    // stays on out-a at L. Removing out-b during a null sample clears
    // the baseline (the one exception to null preserving it), so the
    // next usable sample at the same L reseeds the latch on out-a
    // instead of leaving it unset for the fallback chain to mask.
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (windows, _view_a, _view_b) = seed_ab(&mut engine);
    directional(
        &mut engine,
        &windows,
        3,
        21,
        "win-a",
        Direction::Right,
        "win-a",
        CURSOR_L,
        "win-b",
    );
    confirm_focus(&mut engine, &windows, 4, "win-b", CURSOR_L);
    let mut removal = report(
        5,
        vec![wide_fact("win-a", OUT_A, 0)],
        "win-a",
        None,
        None,
        None,
    );
    removal.screens = vec![screen(OUT_A, 0)];
    accepted(&mut engine, &removal);
    // Next usable sample, unchanged from the retained baseline point.
    confirm_focus(&mut engine, &windows, 6, "win-a", CURSOR_L);
    // With the pointer null again and focus on out-b, only a reseeded
    // latch (not the focused/primary fallback) homes the newcomer out-a.
    let mut probe_windows = windows.clone();
    probe_windows.push(fact("win-c", OUT_A, 100));
    let probe = accepted(
        &mut engine,
        &report(7, probe_windows, "win-b", None, None, None),
    );
    assert_eq!(
        homed(&probe, "win-c").0,
        OUT_A,
        "the first usable sample after a null-gap removal must reseed the latch"
    );
}

// ---------------------------------------------------------------------------
// Review findings 1-7 and 11: ordinary variants that left the wrong
// output latched. Each expects the latched destination output.
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn directional_current(
    engine: &mut WorldEngine,
    windows: &[WindowFact],
    seq: u64,
    cmd_seq: u64,
    direction: Direction,
    focused: &str,
    cursor: (i32, i32),
    expect_target: &str,
) -> WorldReplyV4 {
    let reply = accepted(
        engine,
        &report(
            seq,
            windows.to_vec(),
            focused,
            Some(cursor),
            Some(cmd_seq),
            Some(WorldCommand::FocusDirectional {
                window: FocusDirectionalSubject::CurrentFocus,
                direction,
            }),
        ),
    );
    let request = reply
        .focus_request
        .as_ref()
        .unwrap_or_else(|| panic!("current-focus directional request: {reply:?}"));
    assert_eq!(
        request.target,
        tiler_core::world_report::FocusTarget::Window(WindowId(expect_target.to_owned())),
        "current-focus directional target"
    );
    reply
}

#[test]
fn active_output_finding1_second_crossing_before_confirmation_retargets() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    accepted(
        &mut engine,
        &report(
            1,
            vec![
                wide_fact("win-a", OUT_A, 0),
                wide_fact("win-b", OUT_B, 800),
                wide_fact("win-c", OUT_B, 1200),
            ],
            "win-a",
            Some(CURSOR_L),
            None,
            None,
        ),
    );
    let mut windows = ab_windows();
    windows.push(wide_fact("win-c", OUT_B, 1200));
    accepted(
        &mut engine,
        &report(2, windows.clone(), "win-a", Some(CURSOR_L), None, None),
    );
    directional(
        &mut engine,
        &windows,
        3,
        21,
        "win-a",
        Direction::Right,
        "win-a",
        CURSOR_L,
        "win-c",
    );
    // Second move before win-c is confirmed (foreground still win-a).
    let second = directional_current(
        &mut engine,
        &windows,
        4,
        22,
        Direction::Right,
        "win-a",
        CURSOR_L,
        "win-b",
    );
    assert_eq!(
        second
            .focus_request
            .as_ref()
            .and_then(|request| request.cmd_seq),
        Some(22)
    );
    confirm_focus(&mut engine, &windows, 5, "win-b", CURSOR_L);
    let probe = probe_fresh(&mut engine, &mut windows, 6, "win-d", "win-b", CURSOR_L);
    assert_eq!(
        homed(&probe, "win-d").0,
        OUT_B,
        "finding 1: retargeted crossing must latch out-b"
    );
}

#[test]
fn active_output_finding2_move_directional_follow_latches_destination() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (windows, _view_a, _view_b) = seed_ab(&mut engine);
    let moved = accepted(
        &mut engine,
        &report(
            3,
            windows.clone(),
            "win-a",
            Some(CURSOR_L),
            Some(21),
            Some(WorldCommand::MoveDirectional {
                window: WindowSubject::Window(WindowId("win-a".to_owned())),
                direction: Direction::Right,
                same_axis: SameAxisMove::default(),
            }),
        ),
    );
    assert!(
        moved.transfers.iter().any(|t| t.target_output.0 == OUT_B),
        "finding 2 setup: cross-output move transfers to out-b: {moved:?}"
    );
    // Mover arrives on out-b still focused (pair swap puts win-b on out-a).
    let arrived = vec![
        wide_fact("win-b", OUT_A, 0),
        wide_fact("win-a", OUT_B, 1200),
    ];
    confirm_focus(&mut engine, &arrived, 4, "win-a", CURSOR_L);
    let mut arrived = arrived;
    let probe = probe_fresh(&mut engine, &mut arrived, 5, "win-c", "win-a", CURSOR_L);
    assert_eq!(
        homed(&probe, "win-c").0,
        OUT_B,
        "finding 2: follow move must latch out-b"
    );
}

#[test]
fn active_output_finding3_unchanged_foreground_after_supersession_keeps_candidate() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    accepted(
        &mut engine,
        &report(
            1,
            vec![
                wide_fact("win-a", OUT_A, 0),
                wide_fact("win-a2", OUT_A, 400),
                wide_fact("win-b", OUT_B, 800),
            ],
            "win-a",
            Some(CURSOR_L),
            None,
            None,
        ),
    );
    let windows = vec![
        wide_fact("win-a", OUT_A, 0),
        wide_fact("win-a2", OUT_A, 400),
        wide_fact("win-b", OUT_B, 800),
    ];
    accepted(
        &mut engine,
        &report(2, windows.clone(), "win-a", Some(CURSOR_L), None, None),
    );
    directional(
        &mut engine,
        &windows,
        3,
        21,
        "win-a",
        Direction::Right,
        "win-a",
        CURSOR_L,
        "win-a2",
    );
    directional_current(
        &mut engine,
        &windows,
        4,
        22,
        Direction::Right,
        "win-a",
        CURSOR_L,
        "win-b",
    );
    // Foreground still names win-a: neither the superseded source
    // (win-a2) nor the target, so the crossing candidate must survive.
    confirm_focus(&mut engine, &windows, 5, "win-a", CURSOR_L);
    confirm_focus(&mut engine, &windows, 6, "win-b", CURSOR_L);
    let mut windows = windows;
    let probe = probe_fresh(&mut engine, &mut windows, 7, "win-c", "win-b", CURSOR_L);
    assert_eq!(
        homed(&probe, "win-c").0,
        OUT_B,
        "finding 3: pending crossing must survive the unchanged-foreground report"
    );
}

#[test]
fn active_output_finding4_no_focus_crossing_latches_destination() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    accepted(
        &mut engine,
        &report(1, ab_windows(), "win-a", Some(CURSOR_L), None, None),
    );
    let windows = ab_windows();
    accepted(
        &mut engine,
        &report(2, windows.clone(), "win-a", Some(CURSOR_L), None, None),
    );
    // Host-caused focus loss: nothing is focused any more.
    accepted(
        &mut engine,
        &report(3, windows.clone(), "", Some(CURSOR_L), None, None),
    );
    let mut cmd = report(
        4,
        windows.clone(),
        "",
        Some(CURSOR_L),
        Some(21),
        Some(WorldCommand::FocusDirectional {
            window: FocusDirectionalSubject::NoFocus,
            direction: Direction::Right,
        }),
    );
    cmd.foreground_known = true;
    cmd.action_foreground = Some(OutputId(OUT_A.to_owned()));
    cmd.action_outputs = vec![OutputId(OUT_A.to_owned()), OutputId(OUT_B.to_owned())];
    let issued = accepted(&mut engine, &cmd);
    assert_eq!(
        issued.focus_request.as_ref().map(|r| r.target.clone()),
        Some(tiler_core::world_report::FocusTarget::Window(WindowId(
            "win-b".to_owned()
        ))),
        "finding 4 setup: no-focus directional targets win-b: {issued:?}"
    );
    confirm_focus(&mut engine, &windows, 5, "win-b", CURSOR_L);
    let mut windows = windows;
    let probe = probe_fresh(&mut engine, &mut windows, 6, "win-c", "win-b", CURSOR_L);
    assert_eq!(
        homed(&probe, "win-c").0,
        OUT_B,
        "finding 4: no-focus crossing must latch out-b"
    );
}

#[test]
fn active_output_finding5_pinned_target_on_host_owned_latches() {
    use tiler_core::world_report::{NativeObservation, NativeOccupancy};
    fn native_rows() -> Vec<NativeObservation> {
        [("out-a", "native-a-0"), ("out-b", "native-b-0")]
            .into_iter()
            .map(|(output, current)| NativeObservation {
                output: OutputId(output.to_owned()),
                native_order: vec![current.to_owned()],
                current_native: Some(current.to_owned()),
                occupancy: vec![NativeOccupancy {
                    native: current.to_owned(),
                    count: None,
                }],
                current_known: true,
                detached_current: None,
            })
            .collect()
    }
    fn nat(mut fact: WindowFact, native: &str) -> WindowFact {
        fact.native_workspace =
            tiler_core::world_report::NativeWorkspaceFact::Value(native.to_owned());
        fact
    }
    let mut engine = engine_for_with_capabilities(
        SwitchTarget::Active,
        FreshPlacement::ActiveOutputMru,
        HostCapabilities {
            host_owned: true,
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
    );
    let a_fact = || nat(wide_fact("win-a", OUT_A, 0), "native-a-0");
    let mut first = report(1, vec![a_fact()], "win-a", Some(CURSOR_L), None, None);
    first.native = native_rows();
    accepted(&mut engine, &first);
    let mut pinned = nat(wide_fact("win-b", OUT_B, 800), "native-b-0");
    pinned.sticky = Some(true);
    let windows = vec![a_fact(), pinned];
    let mut seed = report(2, windows.clone(), "win-a", Some(CURSOR_L), None, None);
    seed.native = native_rows();
    accepted(&mut engine, &seed);
    let mut issued_report = report(
        3,
        windows.clone(),
        "win-a",
        Some(CURSOR_L),
        Some(21),
        Some(WorldCommand::FocusDirectional {
            window: FocusDirectionalSubject::Window(WindowId("win-a".to_owned())),
            direction: Direction::Right,
        }),
    );
    issued_report.native = native_rows();
    let issued = accepted(&mut engine, &issued_report);
    assert_eq!(
        issued.focus_request.as_ref().map(|r| r.target.clone()),
        Some(tiler_core::world_report::FocusTarget::Window(WindowId(
            "win-b".to_owned()
        ))),
        "finding 5 setup: directional targets the pinned win-b"
    );
    let mut confirm = report(4, windows.clone(), "win-b", Some(CURSOR_L), None, None);
    confirm.native = native_rows();
    accepted(&mut engine, &confirm);
    let mut probe_report = report(
        5,
        windows,
        "",
        Some(CURSOR_L),
        Some(22),
        Some(WorldCommand::ToggleActiveWorkspaceTiling),
    );
    probe_report.native = native_rows();
    let probe = accepted(&mut engine, &probe_report);
    let view_b = view_of(&probe, OUT_B).expect("out-b view");
    assert_eq!(
        probe
            .workspaces
            .iter()
            .find(|row| row.id == view_b)
            .expect("out-b workspace")
            .tiling_mode,
        tiler_core::world_report::TilingMode::Floating,
        "finding 5: pinned (sticky) target must latch its display",
    );
}

#[test]
fn active_output_finding6_removal_under_incomplete_inventory_switches_on_pointer_output() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (windows, view_a, _view_b) = seed_ab(&mut engine);
    directional(
        &mut engine,
        &windows,
        3,
        21,
        "win-a",
        Direction::Right,
        "win-a",
        CURSOR_L,
        "win-b",
    );
    let latched = confirm_focus(&mut engine, &windows, 4, "win-b", CURSOR_L);
    let _ = latched;
    // out-b unplugged while the window list is incomplete; the pointer
    // sits on out-a, so the implicit switch must act on out-a.
    let only_a = vec![wide_fact("win-a", OUT_A, 0)];
    let mut removal = report(5, only_a.clone(), "win-a", Some(CURSOR_L), None, None);
    removal.screens = vec![screen(OUT_A, 0)];
    removal.inventory_complete = false;
    accepted(&mut engine, &removal);
    let mut switch = report(
        6,
        only_a,
        "win-a",
        Some(CURSOR_L),
        Some(22),
        Some(WorldCommand::SelectRelative {
            output: None,
            delta: 1,
        }),
    );
    switch.screens = vec![screen(OUT_A, 0)];
    switch.inventory_complete = false;
    let switched = accepted(&mut engine, &switch);
    assert_ne!(
        view_of(&switched, OUT_A).as_deref(),
        Some(view_a.as_str()),
        "finding 6: switch after incomplete-inventory removal must act on pointer out-a"
    );
}

#[test]
fn active_output_finding7_no_pointer_reading_ever_focus_fallback_after_click() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let windows = ab_windows();
    accepted(
        &mut engine,
        &report(1, windows.clone(), "win-a", None, None, None),
    );
    let issued = accepted(
        &mut engine,
        &report(
            2,
            windows.clone(),
            "win-a",
            None,
            Some(21),
            Some(WorldCommand::FocusDirectional {
                window: FocusDirectionalSubject::Window(WindowId("win-a".to_owned())),
                direction: Direction::Right,
            }),
        ),
    );
    assert_eq!(
        issued.focus_request.as_ref().map(|r| r.target.clone()),
        Some(tiler_core::world_report::FocusTarget::Window(WindowId(
            "win-b".to_owned()
        ))),
        "finding 7 setup: directional targets win-b: {issued:?}"
    );
    accepted(
        &mut engine,
        &report(3, windows.clone(), "win-b", None, None, None),
    );
    // Click back on out-a, still with no pointer reading ever.
    accepted(
        &mut engine,
        &report(4, windows.clone(), "win-a", None, None, None),
    );
    let mut windows = windows;
    windows.push(fact("win-c", OUT_A, 100));
    let probe = accepted(&mut engine, &report(5, windows, "win-a", None, None, None));
    assert_eq!(
        homed(&probe, "win-c").0,
        OUT_A,
        "finding 7: with no pointer reading, focus fallback must win over a pre-pointer latch"
    );
}

#[test]
fn active_output_finding11_vanished_target_does_not_confirm_on_return() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (windows, _view_a, _view_b) = seed_ab(&mut engine);
    directional(
        &mut engine,
        &windows,
        3,
        21,
        "win-a",
        Direction::Right,
        "win-a",
        CURSOR_L,
        "win-b",
    );
    // Target vanishes from a complete list (no closed row): the
    // crossing must be dropped, so its return under the same id
    // focused does not latch out-b.
    accepted(
        &mut engine,
        &report(
            4,
            vec![wide_fact("win-a", OUT_A, 0)],
            "win-a",
            Some(CURSOR_L),
            None,
            None,
        ),
    );
    confirm_focus(&mut engine, &windows, 5, "win-b", CURSOR_L);
    let mut windows = windows;
    let probe = probe_fresh(&mut engine, &mut windows, 6, "win-c", "win-b", CURSOR_L);
    assert_eq!(
        homed(&probe, "win-c").0,
        OUT_A,
        "finding 11: a target missing from a complete list must drop the crossing"
    );
}

#[test]
fn active_output_fullscreen_target_actual_result() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    accepted(
        &mut engine,
        &report(
            1,
            vec![wide_fact("win-a", OUT_A, 0)],
            "win-a",
            Some(CURSOR_L),
            None,
            None,
        ),
    );
    let mut full = wide_fact("win-b", OUT_B, 800);
    full.fullscreen = Some(true);
    let windows = vec![wide_fact("win-a", OUT_A, 0), full];
    accepted(
        &mut engine,
        &report(2, windows.clone(), "win-a", Some(CURSOR_L), None, None),
    );
    // Actual existing result is proved by the helper: it panics unless
    // a focus request for win-b is issued.
    let issued = accepted(
        &mut engine,
        &report(
            3,
            windows.clone(),
            "win-a",
            Some(CURSOR_L),
            Some(21),
            Some(WorldCommand::FocusDirectional {
                window: FocusDirectionalSubject::Window(WindowId("win-a".to_owned())),
                direction: Direction::Right,
            }),
        ),
    );
    // Actual existing result (proved by running it): no focus request
    // is issued for a fullscreen target, so no crossing is pending and
    // a later external focus of win-b is ordinary focus evidence that
    // must not move the latch.
    assert_eq!(
        issued.focus_request, None,
        "fullscreen target: actual result is no focus request"
    );
    confirm_focus(&mut engine, &windows, 4, "win-b", CURSOR_L);
    let mut windows = windows;
    let probe = probe_fresh(&mut engine, &mut windows, 5, "win-c", "win-b", CURSOR_L);
    assert_eq!(
        homed(&probe, "win-c").0,
        OUT_A,
        "fullscreen target: no request issued, latch must stay out-a"
    );
}

#[test]
fn active_output_minimised_target_actual_result() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    accepted(
        &mut engine,
        &report(
            1,
            vec![wide_fact("win-a", OUT_A, 0)],
            "win-a",
            Some(CURSOR_L),
            None,
            None,
        ),
    );
    let mut mini = wide_fact("win-b", OUT_B, 800);
    mini.minimized = Some(true);
    let windows = vec![wide_fact("win-a", OUT_A, 0), mini];
    accepted(
        &mut engine,
        &report(2, windows.clone(), "win-a", Some(CURSOR_L), None, None),
    );
    let issued = accepted(
        &mut engine,
        &report(
            3,
            windows.clone(),
            "win-a",
            Some(CURSOR_L),
            Some(21),
            Some(WorldCommand::FocusDirectional {
                window: FocusDirectionalSubject::Window(WindowId("win-a".to_owned())),
                direction: Direction::Right,
            }),
        ),
    );
    // Actual existing result (proved by running it): no focus request
    // is issued for a minimised target, so no crossing is pending and
    // a later external focus of win-b is ordinary focus evidence that
    // must not move the latch.
    assert_eq!(
        issued.focus_request, None,
        "minimised target: actual result is no focus request"
    );
    confirm_focus(&mut engine, &windows, 4, "win-b", CURSOR_L);
    let mut windows = windows;
    let probe = probe_fresh(&mut engine, &mut windows, 5, "win-c", "win-b", CURSOR_L);
    assert_eq!(
        homed(&probe, "win-c").0,
        OUT_A,
        "minimised target: no request issued, latch must stay out-a"
    );
}

#[test]
fn active_output_same_window_second_move_before_settlement_keeps_destination() {
    // Move win-a right to out-b, then move the same window right again
    // before the transfer settles (reports still show win-a on out-a).
    // The second command must inherit the first move's destination, so
    // the eventual arrival latches out-b, not the old home out-a.
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (windows, _view_a, _view_b) = seed_ab(&mut engine);
    let first = accepted(
        &mut engine,
        &report(
            3,
            windows.clone(),
            "win-a",
            Some(CURSOR_L),
            Some(21),
            Some(WorldCommand::MoveDirectional {
                window: WindowSubject::Window(WindowId("win-a".to_owned())),
                direction: Direction::Right,
                same_axis: SameAxisMove::default(),
            }),
        ),
    );
    assert!(
        first.transfers.iter().any(|t| t.target_output.0 == OUT_B),
        "setup: first move transfers win-a to out-b: {first:?}"
    );
    accepted(
        &mut engine,
        &report(
            4,
            windows.clone(),
            "win-a",
            Some(CURSOR_L),
            Some(22),
            Some(WorldCommand::MoveDirectional {
                window: WindowSubject::Window(WindowId("win-a".to_owned())),
                direction: Direction::Right,
                same_axis: SameAxisMove::default(),
            }),
        ),
    );
    // Mover arrives on out-b still focused (pair swap puts win-b on out-a).
    let arrived = vec![
        wide_fact("win-b", OUT_A, 0),
        wide_fact("win-a", OUT_B, 1200),
    ];
    confirm_focus(&mut engine, &arrived, 5, "win-a", CURSOR_L);
    let mut arrived = arrived;
    let probe = probe_fresh(&mut engine, &mut arrived, 6, "win-c", "win-a", CURSOR_L);
    assert_eq!(
        homed(&probe, "win-c").0,
        OUT_B,
        "second same-window move before settlement must keep the out-b destination"
    );
}

#[test]
fn active_output_second_same_output_focus_inherits_slot_after_incomplete_list() {
    // Focus reaches out-b while the window list is incomplete, so the
    // crossing cannot latch yet but its settlement slot must survive.
    // A newer focus command to another window on the same output must
    // inherit that slot; confirming the newer window latches out-b.
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    accepted(
        &mut engine,
        &report(
            1,
            vec![
                wide_fact("win-a", OUT_A, 0),
                wide_fact("win-b", OUT_B, 800),
                wide_fact("win-b2", OUT_B, 1200),
            ],
            "win-a",
            Some(CURSOR_L),
            None,
            None,
        ),
    );
    let windows = vec![
        wide_fact("win-a", OUT_A, 0),
        wide_fact("win-b", OUT_B, 800),
        wide_fact("win-b2", OUT_B, 1200),
    ];
    accepted(
        &mut engine,
        &report(2, windows.clone(), "win-a", Some(CURSOR_L), None, None),
    );
    directional(
        &mut engine,
        &windows,
        3,
        21,
        "win-a",
        Direction::Right,
        "win-a",
        CURSOR_L,
        "win-b2",
    );
    // Both reports leave destination membership unproved.
    let mut incomplete = report(4, windows.clone(), "win-b2", Some(CURSOR_L), None, None);
    incomplete.inventory_complete = false;
    accepted(&mut engine, &incomplete);
    incomplete = report(
        5,
        windows.clone(),
        "win-b2",
        Some(CURSOR_L),
        Some(22),
        Some(WorldCommand::FocusDirectional {
            window: FocusDirectionalSubject::CurrentFocus,
            direction: Direction::Right,
        }),
    );
    incomplete.inventory_complete = false;
    let second = accepted(&mut engine, &incomplete);
    let request = second.focus_request.expect("newer focus request");
    assert_eq!(request.cmd_seq, Some(22));
    assert_eq!(
        request.target.window_id().expect("window target").0,
        "win-b"
    );
    confirm_focus(&mut engine, &windows, 6, "win-b", CURSOR_L);
    let mut windows = windows;
    let probe = probe_fresh(&mut engine, &mut windows, 7, "win-c", "win-b", CURSOR_L);
    assert_eq!(
        homed(&probe, "win-c").0,
        OUT_B,
        "same-output focus after an incomplete list must inherit the pending out-b slot"
    );
}

#[test]
fn active_output_removal_of_active_keeps_pending_crossing_to_third_output() {
    // Three outputs: out-a latched while the pointer baseline sits on
    // out-b. Focus crosses toward out-c, then out-a is unplugged before
    // the crossing confirms. The removal reset must not drop the pending
    // crossing, so confirming win-c latches out-c, not the pointer's out-b.
    #[allow(clippy::too_many_arguments)]
    fn rep(
        seq: u64,
        windows: Vec<WindowFact>,
        focused: &str,
        cursor: (i32, i32),
        command_seq: Option<u64>,
        command: Option<WorldCommand>,
        screens: Vec<ScreenReport>,
    ) -> WorldReportV4 {
        let mut built = report(seq, windows, focused, Some(cursor), command_seq, command);
        built.screens = screens;
        built
    }
    let three = || vec![screen(OUT_A, 0), screen(OUT_B, 800), screen(OUT_C, 1600)];
    let two_bc = || vec![screen(OUT_B, 800), screen(OUT_C, 1600)];
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let win_a = wide_fact("win-a", OUT_A, 0);
    let win_b = wide_fact("win-b", OUT_B, 800);
    let win_c = wide_fact("win-c", OUT_C, 1600);
    let windows = vec![win_a.clone(), win_b.clone(), win_c.clone()];
    // Seed on out-a with the pointer on out-a: out-a latched.
    accepted(
        &mut engine,
        &rep(1, windows.clone(), "win-a", CURSOR_L, None, None, three()),
    );
    accepted(
        &mut engine,
        &rep(2, windows.clone(), "win-a", CURSOR_L, None, None, three()),
    );
    // Pointer crosses to out-b (baseline out-b, latch follows), then a
    // confirmed focus crossing back latches out-a while the pointer
    // baseline stays on out-b.
    accepted(
        &mut engine,
        &rep(3, windows.clone(), "win-a", CURSOR_R, None, None, three()),
    );
    accepted(
        &mut engine,
        &rep(4, windows.clone(), "win-b", CURSOR_R, None, None, three()),
    );
    accepted(
        &mut engine,
        &rep(
            5,
            windows.clone(),
            "win-b",
            CURSOR_R,
            Some(21),
            Some(WorldCommand::FocusDirectional {
                window: FocusDirectionalSubject::Window(WindowId("win-b".to_owned())),
                direction: Direction::Left,
            }),
            three(),
        ),
    );
    accepted(
        &mut engine,
        &rep(6, windows.clone(), "win-a", CURSOR_R, None, None, three()),
    );
    // Focus win-b again (ordinary focus; latch stays out-a), then cross
    // toward out-c. The crossing to out-c is now pending.
    accepted(
        &mut engine,
        &rep(7, windows.clone(), "win-b", CURSOR_R, None, None, three()),
    );
    let issued = accepted(
        &mut engine,
        &rep(
            8,
            windows.clone(),
            "win-b",
            CURSOR_R,
            Some(22),
            Some(WorldCommand::FocusDirectional {
                window: FocusDirectionalSubject::Window(WindowId("win-b".to_owned())),
                direction: Direction::Right,
            }),
            three(),
        ),
    );
    assert_eq!(
        issued.focus_request.as_ref().map(|r| r.target.clone()),
        Some(tiler_core::world_report::FocusTarget::Window(WindowId(
            "win-c".to_owned()
        ))),
        "setup: directional from win-b must target win-c on out-c: {issued:?}"
    );
    // out-a (the latched output) is unplugged before win-c confirms; the
    // pointer sits on out-b. Only win-b and win-c remain.
    let remaining = vec![win_b.clone(), win_c.clone()];
    accepted(
        &mut engine,
        &rep(
            9,
            remaining.clone(),
            "win-b",
            CURSOR_R,
            None,
            None,
            two_bc(),
        ),
    );
    // win-c confirms on out-c.
    accepted(
        &mut engine,
        &rep(
            10,
            remaining.clone(),
            "win-c",
            CURSOR_R,
            None,
            None,
            two_bc(),
        ),
    );
    // A newcomer with out-b adapter affinity must home on the latched
    // out-c, not on the pointer baseline out-b.
    let mut probed = remaining;
    probed.push(fact("win-d", OUT_B, 900));
    let probe = accepted(
        &mut engine,
        &rep(11, probed, "win-c", CURSOR_R, None, None, two_bc()),
    );
    assert_eq!(
        homed(&probe, "win-d").0,
        OUT_C,
        "removing the active output must not drop the pending crossing to out-c"
    );
}

#[test]
fn active_output_visible_newcomer_waits_for_cross_output_frame_readback() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (mut windows, _, _) = seed_ab(&mut engine);
    directional(
        &mut engine,
        &windows,
        3,
        21,
        "win-a",
        Direction::Right,
        "win-a",
        CURSOR_L,
        "win-b",
    );
    confirm_focus(&mut engine, &windows, 4, "win-b", CURSOR_L);

    let fresh = probe_fresh(&mut engine, &mut windows, 5, "win-new", "win-b", CURSOR_L);
    assert_eq!(homed(&fresh, "win-new").0, OUT_B, "initial placement");
    let lagged = confirm_focus(&mut engine, &windows, 6, "win-b", CURSOR_L);
    assert_eq!(
        homed(&lagged, "win-new").0,
        OUT_B,
        "a repeated source frame must not undo the placement",
    );
}

#[test]
fn active_output_places_host_hidden_newcomer_when_it_becomes_visible() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (mut windows, _, _) = seed_ab(&mut engine);
    directional(
        &mut engine,
        &windows,
        3,
        21,
        "win-a",
        Direction::Right,
        "win-a",
        CURSOR_L,
        "win-b",
    );
    confirm_focus(&mut engine, &windows, 4, "win-b", CURSOR_L);

    let mut newcomer = fact("win-new", OUT_A, 100);
    newcomer.host_hidden = Some(true);
    // The v4 decoder holds the 0x0 window row rather than passing it to core.
    let mut first = report(5, windows.clone(), "win-b", Some(CURSOR_L), None, None);
    first
        .held_windows
        .push(tiler_core::world_report::HeldWindowRow {
            window: newcomer.window.clone(),
            ordinal: windows.len(),
            output: newcomer.output.clone(),
            has_native_workspace: false,
            diagnostic: None,
            kind: tiler_core::world_report::RowDiagnosticKind::InvalidFact,
        });
    let zero = accepted(&mut engine, &first);
    assert!(!zero.windows.iter().any(|row| row.lifetime.0 == "win-new"));

    windows.push(newcomer.clone());
    accepted(
        &mut engine,
        &report(6, windows.clone(), "win-b", Some(CURSOR_L), None, None),
    );

    newcomer.host_hidden = Some(false);
    *windows.last_mut().expect("newcomer") = newcomer.clone();
    let visible = accepted(
        &mut engine,
        &report(7, windows.clone(), "win-b", Some(CURSOR_L), None, None),
    );
    assert_eq!(homed(&visible, "win-new").0, OUT_B);

    newcomer.output = Some(OutputId(OUT_B.to_owned()));
    newcomer.rect = Some(rect(900, 0, 40, 90));
    *windows.last_mut().expect("newcomer") = newcomer;
    let settled = accepted(
        &mut engine,
        &report(8, windows, "win-b", Some(CURSOR_L), None, None),
    );
    assert_eq!(homed(&settled, "win-new").0, OUT_B);
}

#[test]
fn hidden_fresh_placement_rolls_back_a_proven_refusal_without_replaying() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (mut windows, view_a, _) = seed_ab(&mut engine);
    let baseline = confirm_focus(&mut engine, &windows, 3, "win-b", CURSOR_R);
    let mut newcomer = fact("win-new", OUT_A, 100);
    newcomer.host_hidden = Some(true);
    windows.push(newcomer);
    let hidden = confirm_focus(&mut engine, &windows, 4, "win-b", CURSOR_R);
    assert_eq!(homed(&hidden, "win-new").0, OUT_A);
    assert!(hidden.transfers.is_empty());

    windows.last_mut().unwrap().host_hidden = Some(false);
    let shown = confirm_focus(&mut engine, &windows, 5, "win-b", CURSOR_R);
    let flight = &shown.transfers[0];
    assert_eq!(homed(&shown, "win-new").0, OUT_B);
    assert!(!flight.follow);
    assert!(shown.warp_request.is_none());
    assert!(shown.focus_request.is_none());
    assert_eq!(allocation(&shown, "win-a"), allocation(&baseline, "win-a"));
    assert!(allocation(&shown, "win-new").x >= 800);

    let source = WorkspaceRef::Logical {
        output: OutputId(OUT_A.to_owned()),
        workspace: WorkspaceId(view_a),
    };
    let mut refused = report(6, windows.clone(), "win-b", Some(CURSOR_R), None, None);
    refused.member_attempts.push(MemberAttempt {
        operation_id: flight.operation_id.clone(),
        window: WindowId("win-new".to_owned()),
        target_output: flight.target_output.clone(),
        target_workspace: flight.target_workspace.clone(),
        disposition: FrameSetter::Refused.into(),
        pre: Some(source.clone()),
        post: Some(source),
        attempt_ms: 5,
    });
    let rolled_back = accepted(&mut engine, &refused);
    assert_eq!(homed(&rolled_back, "win-new").0, OUT_A);
    assert!(allocation(&rolled_back, "win-new").x < 800);
    assert_eq!(
        allocation(&rolled_back, "win-b"),
        allocation(&baseline, "win-b")
    );
    assert!(rolled_back.transfers.is_empty());
    assert!(rolled_back.focus_request.is_none());

    let later = confirm_focus(&mut engine, &windows, 7, "win-b", CURSOR_R);
    assert_eq!(homed(&later, "win-new").0, OUT_A);
    assert!(later.transfers.is_empty());
}

#[test]
fn visible_fresh_placement_holds_without_a_preimage_until_arrival() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (mut windows, _, _) = seed_ab(&mut engine);
    let placed = probe_fresh(&mut engine, &mut windows, 3, "win-new", "win-b", CURSOR_R);
    let flight = &placed.transfers[0];
    let mut refused = report(4, windows.clone(), "win-b", Some(CURSOR_R), None, None);
    refused.member_attempts.push(MemberAttempt {
        operation_id: flight.operation_id.clone(),
        window: WindowId("win-new".to_owned()),
        target_output: flight.target_output.clone(),
        target_workspace: flight.target_workspace.clone(),
        disposition: FrameSetter::Refused.into(),
        pre: None,
        post: None,
        attempt_ms: 3,
    });
    let held = accepted(&mut engine, &refused);
    assert_eq!(homed(&held, "win-new").0, OUT_B);
    assert!(held.transfers[0].held);
    *windows.last_mut().unwrap() = fact("win-new", OUT_B, 900);
    let arrived = confirm_focus(&mut engine, &windows, 5, "win-new", CURSOR_R);
    assert_eq!(homed(&arrived, "win-new").0, OUT_B);
    assert!(arrived.transfers.is_empty());
}

#[test]
fn hidden_fresh_placement_does_not_rehome_minimized_closed_or_startup_windows() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let mut windows = ab_windows();
    let hidden = |id| {
        let mut window = fact(id, OUT_A, 100);
        window.host_hidden = Some(true);
        window
    };
    windows.push(hidden("win-startup"));
    confirm_focus(&mut engine, &windows, 1, "win-b", CURSOR_R);
    windows.push(hidden("win-minimized"));
    windows.push(hidden("win-closed"));
    confirm_focus(&mut engine, &windows, 2, "win-b", CURSOR_R);
    windows[3].minimized = Some(true);
    windows.pop();
    let mut snapshot = report(3, windows.clone(), "win-b", Some(CURSOR_R), None, None);
    snapshot.closed.push(WindowId("win-closed".to_owned()));
    let closed = accepted(&mut engine, &snapshot);
    assert!(
        !closed
            .windows
            .iter()
            .any(|row| row.lifetime.0 == "win-closed")
    );
    for row in &mut windows[2..] {
        row.host_hidden = Some(false);
        row.minimized = Some(false);
    }
    let revealed = confirm_focus(&mut engine, &windows, 4, "win-b", CURSOR_R);
    assert_eq!(homed(&revealed, "win-startup").0, OUT_A);
    assert_eq!(homed(&revealed, "win-minimized").0, OUT_A);
    assert!(revealed.transfers.is_empty());
}

#[test]
fn hidden_fresh_placement_does_not_override_user_send() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (mut windows, _, _) = seed_ab(&mut engine);
    let mut newcomer = fact("win-new", OUT_A, 100);
    newcomer.host_hidden = Some(true);
    windows.push(newcomer);
    let hidden = confirm_focus(&mut engine, &windows, 3, "win-a", CURSOR_R);
    let target = hidden
        .workspaces
        .iter()
        .find(|row| row.output.0 == OUT_A && row.trailing)
        .unwrap()
        .id
        .clone();
    let sent = accepted(
        &mut engine,
        &report(
            4,
            windows.clone(),
            "win-new",
            Some(CURSOR_R),
            Some(21),
            Some(WorldCommand::Send {
                window: WindowSubject::Window(WindowId("win-new".to_owned())),
                target_output: OutputId(OUT_A.to_owned()),
                target_workspace: WorkspaceId(target.clone()),
                follow: false,
            }),
        ),
    );
    let transfer = sent
        .transfers
        .first()
        .expect("explicit transfer while hidden");
    assert_eq!(transfer.command_seq, Some(21));
    windows.last_mut().unwrap().host_hidden = Some(false);
    let revealed = confirm_focus(&mut engine, &windows, 5, "win-b", CURSOR_R);
    assert_eq!(homed(&revealed, "win-new"), (OUT_A.to_owned(), target));
    assert!(
        revealed
            .transfers
            .iter()
            .all(|transfer| transfer.command_seq == Some(21))
    );
}

#[test]
fn fresh_crossing_review_user_float_wins() {
    for same_report in [false, true] {
        let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
        let (mut windows, _, _) = seed_ab(&mut engine);
        windows.push(fact("win-new", OUT_A, 100));
        let seq = if same_report {
            3
        } else {
            let placed = confirm_focus(&mut engine, &windows, 3, "win-b", CURSOR_R);
            assert_eq!(placed.transfers.len(), 1);
            4
        };
        let floated = accepted(
            &mut engine,
            &report(
                seq,
                windows,
                "win-new",
                Some(CURSOR_R),
                Some(21),
                Some(WorldCommand::Operation(
                    tiler_core::boundary::CoreCommand::ToggleFloat {
                        window: WindowSubject::Window(WindowId("win-new".into())),
                        float_rect: None,
                    },
                )),
            ),
        );
        assert!(floated.transfers.is_empty());
        assert!(
            floated
                .windows
                .iter()
                .any(|row| row.lifetime.0 == "win-new" && row.floating)
        );
    }
}

#[test]
fn fresh_crossing_review_fullscreen_birth_keeps_physical_home() {
    for hidden in [false, true] {
        let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
        let (mut windows, _, _) = seed_ab(&mut engine);
        if hidden {
            windows.push(fully_hidden_window("win-new"));
            confirm_focus(&mut engine, &windows, 3, "win-b", CURSOR_R);
            windows.pop();
        }
        let mut full = fact("win-new", OUT_A, 100);
        full.fullscreen = Some(true);
        full.rect = Some(rect(0, 0, 800, 600));
        windows.push(full);
        let shown = confirm_focus(
            &mut engine,
            &windows,
            if hidden { 4 } else { 3 },
            "win-new",
            CURSOR_R,
        );
        assert_eq!(homed(&shown, "win-new").0, OUT_A);
        assert!(shown.transfers.is_empty());
    }
}

#[test]
fn fresh_crossing_review_maximised_crosses_but_unknown_fullscreen_holds() {
    for fullscreen in [None, Some(false)] {
        let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
        let (mut windows, _, _) = seed_ab(&mut engine);
        let mut new = fact("win-new", OUT_A, 100);
        new.fullscreen = fullscreen;
        new.maximized = Some(true);
        windows.push(new);
        let placed = confirm_focus(&mut engine, &windows, 3, "win-b", CURSOR_R);
        if fullscreen.is_some() {
            assert_eq!(homed(&placed, "win-new").0, OUT_B);
            assert_eq!(placed.transfers.len(), 1);
        } else {
            assert!(placed.windows.iter().all(|row| row.lifetime.0 != "win-new"));
            assert!(placed.transfers.is_empty());
        }
    }
}

#[test]
fn fresh_crossing_review_focused_birth_uses_prior_output() {
    for hidden in [false, true] {
        let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::FocusedOutputMru);
        let (mut windows, _, _) = seed_ab(&mut engine);
        confirm_focus(&mut engine, &windows, 3, "win-b", CURSOR_L);
        if hidden {
            windows.push(fully_hidden_window("win-new"));
            confirm_focus(&mut engine, &windows, 4, "win-b", CURSOR_L);
            windows.pop();
        }
        windows.push(fact("win-new", OUT_A, 100));
        let shown = confirm_focus(
            &mut engine,
            &windows,
            if hidden { 5 } else { 4 },
            "win-new",
            CURSOR_L,
        );
        assert_eq!(homed(&shown, "win-new").0, OUT_B, "hidden={hidden}");
    }
}

#[test]
fn fresh_crossing_review_refusal_restores_recorded_source_after_switch() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (mut windows, source, _) = seed_ab(&mut engine);
    let placed = probe_fresh(&mut engine, &mut windows, 3, "win-birth", "win-b", CURSOR_R);
    let flight = &placed.transfers[0];
    let switched = accepted(
        &mut engine,
        &report(
            4,
            windows.clone(),
            "win-b",
            Some(CURSOR_R),
            Some(21),
            Some(WorldCommand::SelectRelative {
                output: Some(OutputId(OUT_A.into())),
                delta: 1,
            }),
        ),
    );
    assert_ne!(view_of(&switched, OUT_A), Some(source.clone()));
    let src = WorkspaceRef::Logical {
        output: OutputId(OUT_A.into()),
        workspace: WorkspaceId(source.clone()),
    };
    let mut refused = report(5, windows, "win-b", Some(CURSOR_R), None, None);
    refused.member_attempts.push(MemberAttempt {
        operation_id: flight.operation_id.clone(),
        window: WindowId("win-birth".into()),
        target_output: flight.target_output.clone(),
        target_workspace: flight.target_workspace.clone(),
        disposition: FrameSetter::Refused.into(),
        pre: Some(src.clone()),
        post: Some(src),
        attempt_ms: 3,
    });
    let rolled_back = accepted(&mut engine, &refused);
    assert_eq!(homed(&rolled_back, "win-birth"), (OUT_A.into(), source));
    assert!(
        rolled_back
            .transfers
            .iter()
            .all(|transfer| transfer.operation_id != flight.operation_id)
    );
}

#[test]
fn fresh_crossing_review_reveal_leaves_empty_trailing_workspace() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let mut windows = vec![wide_fact("win-a", OUT_A, 0)];
    confirm_focus(&mut engine, &windows, 1, "win-a", CURSOR_R);
    windows.push(fully_hidden_window("win-new"));
    confirm_focus(&mut engine, &windows, 2, "win-a", CURSOR_R);
    windows[1] = fact("win-new", OUT_A, 100);
    let revealed = confirm_focus(&mut engine, &windows, 3, "win-a", CURSOR_R);
    let home = homed(&revealed, "win-new");
    assert_eq!(home.0, OUT_B);
    assert!(
        revealed
            .workspaces
            .iter()
            .any(|row| row.output.0 == OUT_B && row.trailing && row.id != home.1)
    );
}

#[test]
fn fresh_crossing_review_lost_target_rehomes_to_physical_output() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (mut windows, _, _) = seed_ab(&mut engine);
    let placed = probe_fresh(&mut engine, &mut windows, 3, "win-new", "win-b", CURSOR_R);
    assert_eq!(placed.transfers.len(), 1);
    windows.remove(1);
    let mut unplugged = report(4, windows, "win-a", Some(CURSOR_L), None, None);
    unplugged.screens.pop();
    unplugged.closed.push(WindowId("win-b".into()));
    let result = accepted(&mut engine, &unplugged);
    assert_eq!(homed(&result, "win-new").0, OUT_A);
    assert!(result.transfers.is_empty());
}

#[test]
fn fresh_crossing_review_send_wins_over_late_fresh_evidence() {
    for arrives in [false, true] {
        let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
        let (mut windows, source, _) = seed_ab(&mut engine);
        let placed = probe_fresh(&mut engine, &mut windows, 3, "win-new", "win-b", CURSOR_R);
        let flight = &placed.transfers[0];
        let target = placed
            .workspaces
            .iter()
            .find(|row| row.output.0 == OUT_B && row.trailing)
            .unwrap()
            .id
            .clone();
        let sent = accepted(
            &mut engine,
            &report(
                4,
                windows.clone(),
                "win-new",
                Some(CURSOR_R),
                Some(21),
                Some(WorldCommand::Send {
                    window: WindowSubject::Window(WindowId("win-new".into())),
                    target_output: OutputId(OUT_B.into()),
                    target_workspace: WorkspaceId(target.clone()),
                    follow: false,
                }),
            ),
        );
        assert_eq!(homed(&sent, "win-new"), (OUT_B.into(), target.clone()));
        assert_eq!(sent.transfers.len(), 1);
        assert_ne!(sent.transfers[0].operation_id, flight.operation_id);
        let src = WorkspaceRef::Logical {
            output: OutputId(OUT_A.into()),
            workspace: WorkspaceId(source),
        };
        let post = if arrives {
            windows[2] = fact("win-new", OUT_B, 900);
            WorkspaceRef::Logical {
                output: flight.target_output.clone(),
                workspace: WorkspaceId(flight.target_workspace.clone()),
            }
        } else {
            src.clone()
        };
        let mut late = report(5, windows, "win-new", Some(CURSOR_R), None, None);
        late.member_attempts.push(MemberAttempt {
            operation_id: flight.operation_id.clone(),
            window: WindowId("win-new".into()),
            target_output: flight.target_output.clone(),
            target_workspace: flight.target_workspace.clone(),
            disposition: if arrives {
                FrameSetter::Accepted
            } else {
                FrameSetter::Refused
            }
            .into(),
            pre: Some(src),
            post: Some(post),
            attempt_ms: 5,
        });
        let latest = accepted(&mut engine, &late);
        assert_eq!(homed(&latest, "win-new"), (OUT_B.into(), target));
        assert!(
            latest
                .transfers
                .iter()
                .all(|flight| flight.operation_id == sent.transfers[0].operation_id)
        );
    }
}

#[test]
fn fresh_crossing_review_directional_send_and_move_replace_fresh_flight() {
    let subject = || WindowSubject::Window(WindowId("win-new".into()));
    for command in [
        WorldCommand::SendDirectional {
            window: subject(),
            direction: Direction::Left,
            follow: false,
        },
        WorldCommand::MoveDirectional {
            window: subject(),
            direction: Direction::Left,
            same_axis: SameAxisMove::SwapWithNeighbor,
        },
    ] {
        let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
        let mut windows = vec![fact("win-a", OUT_A, 0)];
        confirm_focus(&mut engine, &windows, 1, "win-a", CURSOR_R);
        let seeded = confirm_focus(&mut engine, &windows, 2, "win-a", CURSOR_R);
        let source = view_of(&seeded, OUT_A).unwrap();
        let placed = probe_fresh(&mut engine, &mut windows, 3, "win-new", "win-a", CURSOR_R);
        let commanded = accepted(
            &mut engine,
            &report(
                4,
                windows,
                "win-new",
                Some(CURSOR_R),
                Some(21),
                Some(command),
            ),
        );
        assert_eq!(homed(&commanded, "win-new"), (OUT_A.into(), source));
        assert_eq!(commanded.transfers.len(), 1);
        assert_ne!(
            commanded.transfers[0].operation_id,
            placed.transfers[0].operation_id
        );
        assert_eq!(commanded.transfers[0].command_seq, Some(21));
    }
}

#[test]
fn fresh_crossing_review_visible_modal_keeps_hidden_parent_home() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (mut windows, _, _) = seed_ab(&mut engine);
    windows.push(fully_hidden_window("win-parent"));
    confirm_focus(&mut engine, &windows, 3, "win-b", CURSOR_R);
    let mut modal = fact("win-modal", OUT_A, 100);
    modal.modal = Some(true);
    modal.transient = Some(true);
    modal.owner = Some(WindowId("win-parent".into()));
    windows.push(modal);
    let shown = confirm_focus(&mut engine, &windows, 4, "win-modal", CURSOR_R);
    assert_eq!(homed(&shown, "win-modal"), homed(&shown, "win-parent"));
    assert!(shown.transfers.is_empty());
}

#[test]
fn fresh_crossing_review_gesture_during_flight_keeps_one_home() {
    use tiler_core::gesture::{GestureIngress, GestureKind, GesturePhase};
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (mut windows, _, _) = seed_ab(&mut engine);
    let placed = probe_fresh(&mut engine, &mut windows, 3, "win-new", "win-b", CURSOR_R);
    let mut started = report(4, windows.clone(), "win-a", Some(CURSOR_L), None, None);
    started.gesture_barrier = true;
    started.gesture = Some(GestureIngress {
        id: 1,
        window: WindowId("win-a".into()),
        kind: GestureKind::Resize,
        cursor: Some(CURSOR_L),
        start_cursor: None,
        phase: GesturePhase::Started,
        esc: false,
        modal_move: false,
        start_frame: windows[0].rect.unwrap(),
    });
    let gestured = accepted(&mut engine, &started);
    assert_eq!(homed(&gestured, "win-new"), homed(&placed, "win-new"));
    assert_eq!(
        gestured.transfers[0].operation_id,
        placed.transfers[0].operation_id
    );
}

#[test]
fn fresh_crossing_review_migration_during_flight_keeps_newcomer_home() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (mut windows, source, _) = seed_ab(&mut engine);
    let placed = probe_fresh(&mut engine, &mut windows, 3, "win-new", "win-b", CURSOR_R);
    let migrated = accepted(
        &mut engine,
        &report(
            4,
            windows,
            "win-a",
            Some(CURSOR_R),
            Some(21),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId(OUT_B.into()),
                target_output: OutputId(OUT_A.into()),
                workspace: WorkspaceId(homed(&placed, "win-new").1),
            }),
        ),
    );
    assert_eq!(view_of(&migrated, OUT_A), Some(homed(&placed, "win-new").1));
    assert_eq!(homed(&migrated, "win-new"), (OUT_A.into(), source));
    assert_live_fresh_review_homes(&migrated);
}

#[test]
fn fresh_crossing_directional_migration_retires_even_when_refused() {
    use tiler_core::world_report::CommandDisposition;
    for direction in [Direction::Left, Direction::Right] {
        let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
        let (mut windows, source, target) = seed_ab(&mut engine);
        let placed = probe_fresh(&mut engine, &mut windows, 3, "win-new", "win-b", CURSOR_R);
        assert_eq!(placed.transfers.len(), 1);
        let mut input = report(
            4,
            windows.clone(),
            "win-b",
            Some(CURSOR_R),
            Some(21),
            Some(WorldCommand::MigrateDirectional { direction }),
        );
        input.action_outputs = vec![OutputId(OUT_A.into()), OutputId(OUT_B.into())];
        let run = engine
            .handle_report_with_gate_and_prepare(&input, &[], &TestGate, |_| {
                Ok::<(), std::convert::Infallible>(())
            })
            .unwrap();
        let tiler_core::world_engine::WorldOutcome::Accepted(reply) = run.outcome else {
            panic!("directional migration report should be accepted");
        };
        assert_eq!(homed(&reply, "win-new"), (OUT_A.into(), source.clone()));
        assert_live_fresh_review_homes(&reply);
        if direction == Direction::Left {
            assert_eq!(view_of(&reply, OUT_A), Some(target));
            assert!(
                reply
                    .transfers
                    .iter()
                    .all(|row| row.operation_id != placed.transfers[0].operation_id)
            );
        } else {
            assert!(matches!(
                run.dispositions[0].disposition,
                CommandDisposition::Refused(_)
            ));
            assert_eq!(view_of(&reply, OUT_A), Some(source.clone()));
            assert!(reply.transfers.is_empty());
            let next = confirm_focus(&mut engine, &windows, 5, "win-b", CURSOR_R);
            assert_eq!(homed(&next, "win-new"), (OUT_A.into(), source));
            assert!(next.transfers.is_empty());
        }
    }
}

#[test]
fn fresh_crossing_review_swap_does_not_orphan_flight_target() {
    use tiler_core::world_report::{
        CommandDisposition, CommandRejectKind, FocusRequestCause, FocusTarget,
    };

    const OUT_C: &str = "out-c";
    for (left, right, hold, arrives) in [
        (OUT_A, OUT_B, false, false),
        (OUT_C, OUT_B, false, false),
        (OUT_A, OUT_C, false, false),
        (OUT_C, OUT_B, true, false),
        (OUT_C, OUT_B, true, true),
    ] {
        let mut settings = initial_values(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
        settings
            .iter_mut()
            .find(|(key, _)| key == "mode")
            .unwrap()
            .1 = RawSettingValue::String("global-unique".into());
        settings.push(("focusFollowsCursor".into(), RawSettingValue::Bool(true)));
        let mut engine = WorldEngine::new_test_bound_with_initial_settings(
            "gen-1",
            "adapter-1",
            HostCapabilities {
                native_sticky: true,
                maximize: true,
                ..HostCapabilities::default()
            },
            settings,
        )
        .unwrap();
        let capture = |seq, windows: &[WindowFact], command: Option<WorldCommand>| {
            let mut captured = report(
                seq,
                windows.to_vec(),
                "win-b",
                Some(CURSOR_R),
                command.as_ref().map(|_| seq + 20),
                command,
            );
            captured.screens.push(screen(OUT_C, 1600));
            captured
        };
        let mut windows = vec![fact("win-a", OUT_A, 0), fact("win-b", OUT_B, 800)];
        if hold && !arrives {
            windows.push(fact("win-c", OUT_C, 1600));
        }
        accepted(&mut engine, &capture(1, &windows, None));
        let seeded = accepted(&mut engine, &capture(2, &windows, None));
        let source = view_of(&seeded, OUT_A).unwrap();
        let a = view_of(&seeded, left).unwrap();
        let b = view_of(&seeded, right).unwrap();
        windows.push(fact("win-new", OUT_A, 100));
        let placed = accepted(&mut engine, &capture(3, &windows, None));
        let flight = &placed.transfers[0];
        let mut seq = 4;
        let arrival = |disposition, pre, post| MemberAttempt {
            operation_id: flight.operation_id.clone(),
            window: WindowId("win-new".into()),
            target_output: flight.target_output.clone(),
            target_workspace: flight.target_workspace.clone(),
            disposition,
            pre,
            post,
            attempt_ms: 4,
        };
        if hold {
            let mut unclear = capture(seq, &windows, None);
            unclear
                .member_attempts
                .push(arrival(FrameSetter::Refused.into(), None, None));
            let held = accepted(&mut engine, &unclear);
            assert!(
                held.transfers
                    .iter()
                    .any(|row| row.operation_id == flight.operation_id && row.held)
            );
            seq += 1;
        }
        let swap = WorldCommand::SelectWorkspace {
            output: OutputId(left.into()),
            workspace: WorkspaceId(b.clone()),
        };
        if hold && !arrives {
            let mut incomplete = capture(seq, &windows, Some(swap.clone()));
            incomplete.screens[0].complete = false;
            incomplete.cursor = Some((1620, 30));
            incomplete.cursor_hit = Some(WindowId("win-c".into()));
            #[derive(Default)]
            struct Refusals(Vec<String>);
            impl tiler_core::DiagnosticSink for Refusals {
                fn debug_enabled(&self) -> bool {
                    false
                }

                fn emit(&mut self, record: tiler_core::DiagnosticRecord<'_>) {
                    if record.kind == tiler_core::DiagnosticKind::CommandRefused {
                        self.0.push(record.fields.to_owned());
                    }
                }
            }
            let mut refusals = Refusals::default();
            let result = engine
                .handle_report_with_gate_and_prepare_with_diagnostics(
                    &incomplete,
                    &[],
                    &TestGate,
                    Some(&mut refusals),
                    |_| Ok::<(), std::convert::Infallible>(()),
                )
                .unwrap();
            let tiler_core::world_engine::WorldOutcome::Accepted(unready) = result.outcome else {
                panic!("report with an incomplete screen should be accepted");
            };
            assert_eq!(
                result.dispositions[0].disposition,
                CommandDisposition::Refused(CommandRejectKind::MigrationRefused)
            );
            let focus = unready.focus_request.as_ref().expect("hover focus request");
            assert_eq!(focus.cause, FocusRequestCause::FocusFollowsCursor);
            assert_eq!(focus.target, FocusTarget::Window(WindowId("win-c".into())));
            assert!(
                refusals
                    .0
                    .iter()
                    .any(|line| line.contains("migration-refused"))
            );
            assert_eq!(view_of(&unready, left), Some(a.clone()));
            assert_eq!(view_of(&unready, right), Some(b.clone()));
            assert!(
                unready
                    .transfers
                    .iter()
                    .any(|row| row.operation_id == flight.operation_id)
            );
            seq += 1;
        }
        let swapped = accepted(&mut engine, &capture(seq, &windows, Some(swap)));
        assert_eq!(view_of(&swapped, left), Some(b.clone()));
        assert_eq!(view_of(&swapped, right), Some(a.clone()));
        assert!(
            swapped
                .transfers
                .iter()
                .all(|row| row.operation_id != flight.operation_id)
        );
        assert_live_fresh_review_homes(&swapped);
        assert!(
            swapped
                .windows
                .iter()
                .any(|row| row.lifetime.0 == "win-new")
        );
        if arrives {
            windows[2] = fact("win-new", OUT_B, 900);
        }
        let src = WorkspaceRef::Logical {
            output: OutputId(OUT_A.into()),
            workspace: WorkspaceId(source),
        };
        let post = if arrives {
            WorkspaceRef::Logical {
                output: flight.target_output.clone(),
                workspace: WorkspaceId(flight.target_workspace.clone()),
            }
        } else {
            src.clone()
        };
        let mut late = capture(seq + 1, &windows, None);
        late.member_attempts.push(arrival(
            if arrives {
                FrameSetter::Accepted
            } else {
                FrameSetter::Refused
            }
            .into(),
            Some(src),
            Some(post),
        ));
        let done = accepted(&mut engine, &late);
        assert_eq!(view_of(&done, left), Some(b));
        assert_eq!(view_of(&done, right), Some(a));
        if arrives {
            assert_eq!(homed(&done, "win-new").0, OUT_B);
        }
        assert!(
            done.transfers
                .iter()
                .all(|row| row.operation_id != flight.operation_id)
        );
        assert_live_fresh_review_homes(&done);
    }
}

fn assert_live_fresh_review_homes(reply: &WorldReplyV4) {
    let mut windows = std::collections::BTreeSet::new();
    for row in &reply.windows {
        assert!(windows.insert(&row.lifetime), "duplicate window: {row:?}");
        assert!(
            reply
                .workspaces
                .iter()
                .any(|ws| ws.output == row.output && ws.id == row.workspace),
            "orphaned home: {row:?}"
        );
    }
    for transfer in &reply.transfers {
        assert!(
            reply
                .workspaces
                .iter()
                .any(|row| row.output == transfer.target_output
                    && row.id == transfer.target_workspace),
            "orphaned transfer: {transfer:?}"
        );
    }
}

fn fully_hidden_window(id: &str) -> WindowFact {
    let mut window = fact(id, OUT_A, 100);
    window.host_hidden = Some(true);
    window.visibility.visible = Some(false);
    window
}

#[test]
fn hidden_fresh_placement_tiles_two_same_report_reveals_without_stealing_focus() {
    let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
    let (mut windows, _, _) = seed_ab(&mut engine);
    let baseline = confirm_focus(&mut engine, &windows, 3, "win-b", CURSOR_R);
    windows.extend([fully_hidden_window("win-c"), fully_hidden_window("win-d")]);
    confirm_focus(&mut engine, &windows, 4, "win-b", CURSOR_R);
    for row in &mut windows[2..] {
        row.host_hidden = Some(false);
        row.visibility.visible = Some(true);
    }
    let revealed = confirm_focus(&mut engine, &windows, 5, "win-d", CURSOR_R);
    assert_eq!(revealed.transfers.len(), 2);
    assert!(revealed.transfers.iter().all(|flight| !flight.follow));
    assert!(revealed.focus_request.is_none() && revealed.warp_request.is_none());
    assert_eq!(
        allocation(&revealed, "win-a"),
        allocation(&baseline, "win-a")
    );
    let c = allocation(&revealed, "win-c");
    let d = allocation(&revealed, "win-d");
    assert!(c.x >= 800 && d.x >= 800);
    assert!(c.x + c.w <= d.x || d.x + d.w <= c.x || c.y + c.h <= d.y || d.y + d.h <= c.y);
    let out_b = revealed
        .presentation
        .pager
        .iter()
        .find(|screen| screen.output == OUT_B)
        .unwrap();
    let current = out_b
        .workspaces
        .iter()
        .find(|workspace| workspace.current)
        .unwrap();
    assert!(current.contains_focused);
}

#[test]
fn hidden_fresh_placement_keeps_a_stored_home() {
    use tiler_core::intent_data::{IntentData, IntentHome, encode_intent_data};
    use tiler_core::world_report::IntentRecord;
    let mut engine = engine_for_with_capabilities(
        SwitchTarget::Active,
        FreshPlacement::ActiveOutputMru,
        HostCapabilities {
            window_suppression: true,
            level_triggered_visibility: true,
            maximize: true,
            native_sticky: true,
            ..HostCapabilities::default()
        },
    );
    let (mut windows, _, _) = seed_ab(&mut engine);
    windows.push(fully_hidden_window("win-new"));
    let mut hidden = report(3, windows.clone(), "win-b", Some(CURSOR_R), None, None);
    hidden.screens[0].identity.connector = Some("DP-1".to_owned());
    hidden.intent_records.push(IntentRecord {
        win: WindowId("win-new".to_owned()),
        data: encode_intent_data(&IntentData::new(None, None).with_home(IntentHome {
            ordinal: 1,
            manufacturer: None,
            model: None,
            serial: None,
            connector: Some("DP-1".to_owned()),
        })),
    });
    accepted(&mut engine, &hidden);
    let restored = confirm_focus(&mut engine, &windows, 4, "win-b", CURSOR_R);
    let home = homed(&restored, "win-new");
    assert_eq!(home.0, OUT_A);
    assert_ne!(Some(home.1.as_str()), view_of(&restored, OUT_A).as_deref());
    let reveal = windows.last_mut().unwrap();
    reveal.host_hidden = Some(false);
    reveal.visibility.visible = Some(true);
    let shown = confirm_focus(&mut engine, &windows, 5, "win-b", CURSOR_R);
    assert_eq!(homed(&shown, "win-new"), home);
    assert!(shown.transfers.is_empty());
}

#[test]
fn hidden_fresh_placement_uses_the_active_output_at_each_reveal() {
    for (first, last) in [(2, 3), (3, 2)] {
        let mut engine = engine_for(SwitchTarget::Active, FreshPlacement::ActiveOutputMru);
        let (mut windows, _, _) = seed_ab(&mut engine);
        for id in ["win-c", "win-d"] {
            let mut row = fact(id, OUT_A, 100);
            row.host_hidden = Some(true);
            windows.push(row);
        }
        let hidden = confirm_focus(&mut engine, &windows, 3, "win-a", CURSOR_L);
        for row in &windows[2..] {
            assert_eq!(homed(&hidden, &row.window.0).0, OUT_A);
        }

        windows[first].host_hidden = Some(false);
        let id = windows[first].window.0.clone();
        let mut incomplete = report(4, windows.clone(), &id, Some(CURSOR_R), None, None);
        incomplete.inventory_complete = false;
        let pending = accepted(&mut engine, &incomplete);
        assert!(pending.transfers.is_empty());
        let revealed = confirm_focus(&mut engine, &windows, 5, &id, CURSOR_R);
        assert_eq!(homed(&revealed, &id).0, OUT_B);
        assert_eq!(homed(&revealed, &windows[last].window.0).0, OUT_A);
        let operation = &revealed.transfers[0].operation_id;
        for seq in 6..=8 {
            let delayed = confirm_focus(&mut engine, &windows, seq, &id, CURSOR_R);
            assert_eq!(homed(&delayed, &id).0, OUT_B);
            assert_eq!(&delayed.transfers[0].operation_id, operation);
        }

        windows[first].output = Some(OutputId(OUT_B.to_owned()));
        windows[last].host_hidden = Some(false);
        let revealed = confirm_focus(&mut engine, &windows, 9, &id, CURSOR_L);
        assert_eq!(homed(&revealed, &id).0, OUT_B);
        assert_eq!(homed(&revealed, &windows[last].window.0).0, OUT_A);
        assert!(revealed.transfers.is_empty());
        assert!(revealed.warp_request.is_none());
    }
}
