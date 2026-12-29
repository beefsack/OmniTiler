#![forbid(unsafe_code)]
//! Cross-output move/focus destination regressions, driven through the
//! real host -> core report/command sequence: every test stages screens
//! and window facts in v4 reports, issues production commands in later
//! reports, and asserts on reply rows/dispositions and public engine
//! queries. No internal state is hand-staged.

use tiler_core::connection::{HostCapabilities, RawSettingValue};
use tiler_core::directional::{Direction, OutputId, SameAxisMove, WindowId, WindowSubject};
use tiler_core::geometry::Rect;
use tiler_core::size_hints::WindowSizeHints;
use tiler_core::workspace_scope::WorkspaceMode;
use tiler_core::world_engine::WorldEngine;
use tiler_core::world_report::{
    CommandDisposition, HeldWindowRow, NativeObservation, NativeWorkspaceFact,
    PresentationIngressV4, PresentationRowV4, ScreenReport, WindowFact, WindowType, WorldCommand,
    WorldReplyV4, WorldReportV4,
};

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

fn screen(output: &str, x: i32, w: i32, h: i32) -> ScreenReport {
    ScreenReport {
        output: OutputId(output.to_owned()),
        full_rect: Some(rect(x, 0, w, h)),
        work_area: Some(rect(x, 0, w, h)),
        complete: true,
        scale: 1.0,
        identity: tiler_core::world_report::OutputIdentity::unknown(),
    }
}

fn fact(window: &str, output: &str, frame: Rect) -> WindowFact {
    WindowFact {
        window: WindowId(window.to_owned()),
        output: Some(OutputId(output.to_owned())),
        rect: Some(frame),
        fullscreen: Some(false),
        maximized: Some(false),
        sticky: Some(false),
        hints: Some(WindowSizeHints::none()),
        minimized: Some(false),
        native_workspace: NativeWorkspaceFact::Omitted,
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

#[allow(clippy::too_many_arguments)]
fn report(
    seq: u64,
    screens: Vec<ScreenReport>,
    windows: Vec<WindowFact>,
    native: Vec<NativeObservation>,
    held_windows: Vec<HeldWindowRow>,
    focused: &str,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
) -> WorldReportV4 {
    WorldReportV4 {
        contract_version: tiler_core::world_report::WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        observation_seq: seq,
        request_seq: seq,
        request_id: format!("req-{seq}"),
        command_seq,
        command,
        screens,
        held_screens: Vec::new(),
        windows,
        held_windows,
        closed: Vec::new(),
        native,
        held_native: Vec::new(),
        cursor: None,
        cursor_hit: None,
        focused_global: focused.to_owned(),
        foreground_known: !focused.is_empty(),
        action_foreground: None,
        action_cached: None,
        action_outputs: Vec::new(),
        primary_output: None,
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
        presentation: PresentationRowV4::Valid(PresentationIngressV4::default()),
        intent_records: Vec::new(),
        renderer_input: None,
        pointer_activity: None,
        warp_spent: None,
    }
}

fn two_screens() -> Vec<ScreenReport> {
    vec![screen("out-a", 0, 800, 600), screen("out-b", 800, 800, 600)]
}

fn engine_with(mode: Option<WorkspaceMode>, caps: HostCapabilities) -> WorldEngine {
    let values = match mode {
        Some(mode) => {
            let token = match mode {
                WorkspaceMode::PerOutputLocal => "per-output-local",
                WorkspaceMode::GlobalUnique => "global-unique",
                WorkspaceMode::Shared => "shared",
            };
            vec![("mode".to_owned(), RawSettingValue::String(token.to_owned()))]
        }
        None => Vec::new(),
    };
    WorldEngine::new_test_bound_with_initial_settings("gen-1", "adapter-1", caps, values)
        .expect("generation")
}

fn synthetic_engine(mode: WorkspaceMode) -> WorldEngine {
    engine_with(
        Some(mode),
        HostCapabilities {
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
    )
}

#[path = "support/allow_gate.rs"]
mod allow_gate;
use allow_gate::TestGate;

fn eval_report(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
) -> (
    tiler_core::world_engine::WorldOutcome,
    Vec<tiler_core::world_report::BatchDisposition>,
) {
    let run = engine
        .handle_report_with_gate_and_prepare(report, &[], &TestGate, |_| {
            Ok::<(), std::convert::Infallible>(())
        })
        .unwrap_or_else(|e| match e {});
    (run.outcome, run.dispositions)
}

fn accepted(engine: &mut WorldEngine, report: &WorldReportV4) -> WorldReplyV4 {
    match eval_report(engine, report).0 {
        tiler_core::world_engine::WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    }
}

fn view_of(reply: &WorldReplyV4, output: &str) -> Option<String> {
    reply
        .outputs
        .iter()
        .find(|row| row.output.0 == output)
        .and_then(|row| row.logical_view.clone())
}

fn allocation_of(reply: &WorldReplyV4, window: &str) -> Option<Rect> {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .and_then(|row| row.allocation)
}

fn members(engine: &WorldEngine, output: &str, workspace: &str) -> Vec<String> {
    engine
        .logical_members(output, workspace)
        .into_iter()
        .map(|w| w.0)
        .collect()
}

/// Exhausted cross-output move must land on the target output's
/// currently shown workspace (REQ-MOV-08 / REQ-OUT-01). When that shown
/// workspace domain is unreadable while a hidden workspace on the same
/// output is readable, the move must refuse instead of silently
/// landing on the hidden workspace. The companion leg proves the same
/// move still crosses when the shown workspace is readable.
#[test]
fn cross_output_move_refuses_when_target_shown_workspace_unreadable() {
    // Companion: readable current view receives the mover.
    {
        let mut engine = synthetic_engine(WorkspaceMode::PerOutputLocal);
        let windows = vec![
            fact("win-a", "out-a", rect(0, 0, 400, 300)),
            fact("win-b", "out-b", rect(800, 0, 400, 300)),
        ];
        accepted(
            &mut engine,
            &report(
                1,
                two_screens(),
                windows.clone(),
                vec![],
                vec![],
                "",
                None,
                None,
            ),
        );
        let (_outcome, settlements) = eval_report(
            &mut engine,
            &report(
                2,
                two_screens(),
                windows,
                vec![],
                vec![],
                "win-a",
                Some(11),
                Some(WorldCommand::MoveDirectional {
                    window: WindowSubject::Window(WindowId("win-a".to_owned())),
                    direction: Direction::Right,
                    same_axis: SameAxisMove::GroupWithNeighbor,
                }),
            ),
        );
        assert!(
            matches!(
                settlements.first().map(|s| &s.disposition),
                Some(CommandDisposition::Executed(_))
            ),
            "readable current view must receive the cross-output move, got {settlements:?}"
        );
    }

    // Bug leg: shown workspace on out-b is unreadable, hidden trailing
    // workspace is readable. The move must refuse, never pick hidden.
    // The unreadable holder is host-shaped after the KWin adapter: a
    // window whose kind matches no recognized flag is reported with
    // windowType "other" while the inventory stays complete, and core
    // holds its classification, homing it (with its rect) into the
    // shown workspace's unreadable list.
    let mut engine = synthetic_engine(WorkspaceMode::PerOutputLocal);
    let mut bad = fact("win-bad", "out-b", rect(800, 0, 400, 300));
    bad.window_type = Some(WindowType::Other);
    let windows = vec![
        fact("win-a", "out-a", rect(0, 0, 400, 300)),
        fact("win-b", "out-b", rect(800, 0, 400, 300)),
        bad,
    ];
    let first = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            windows.clone(),
            vec![],
            vec![],
            "",
            None,
            None,
        ),
    );
    let view_a = view_of(&first, "out-a").expect("view a");
    let view_b = view_of(&first, "out-b").expect("view b");
    let (_outcome, settlements) = eval_report(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows,
            vec![],
            vec![],
            "win-a",
            Some(11),
            Some(WorldCommand::MoveDirectional {
                window: WindowSubject::Window(WindowId("win-a".to_owned())),
                direction: Direction::Right,
                same_axis: SameAxisMove::GroupWithNeighbor,
            }),
        ),
    );
    assert!(
        matches!(
            settlements.first().map(|s| &s.disposition),
            Some(CommandDisposition::Refused(_))
        ),
        "move must refuse when the target output's shown workspace is unreadable, got {settlements:?}"
    );
    assert!(
        members(&engine, "out-a", &view_a)
            .iter()
            .any(|w| w == "win-a"),
        "win-a must stay homed on out-a's shown workspace"
    );
    assert!(
        !members(&engine, "out-b", &view_b)
            .iter()
            .any(|w| w == "win-a"),
        "win-a must not land on out-b's shown workspace via a hidden pick"
    );
}

/// An empty shown workspace is still a staged, readable domain on every
/// host shape: screens report a complete work area and the core stages
/// one domain per ring workspace whether or not any window is homed
/// there. Cross-output move and directional focus onto an empty display
/// must therefore execute onto its shown workspace, never refuse for
/// lack of a window.
#[test]
fn cross_output_move_and_focus_to_empty_shown_workspace_execute() {
    let mut engine = synthetic_engine(WorkspaceMode::PerOutputLocal);
    let windows = vec![fact("win-a", "out-a", rect(0, 0, 400, 300))];
    let first = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            windows.clone(),
            vec![],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let view_b = view_of(&first, "out-b").expect("empty display shown view");
    assert!(
        members(&engine, "out-b", &view_b).is_empty(),
        "out-b shown workspace starts empty"
    );

    // Move: win-a crosses onto out-b's empty shown workspace.
    let (_outcome, settlements) = eval_report(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows.clone(),
            vec![],
            vec![],
            "win-a",
            Some(11),
            Some(WorldCommand::MoveDirectional {
                window: WindowSubject::Window(WindowId("win-a".to_owned())),
                direction: Direction::Right,
                same_axis: SameAxisMove::GroupWithNeighbor,
            }),
        ),
    );
    assert!(
        matches!(
            settlements.first().map(|s| &s.disposition),
            Some(CommandDisposition::Executed(_))
        ),
        "move to an empty shown workspace must execute, got {settlements:?}"
    );
    // Arrival report: the adapter now observes win-a on out-b's screen.
    let arrived = vec![fact("win-a", "out-b", rect(800, 0, 400, 300))];
    let _ = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            arrived.clone(),
            vec![],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert!(
        members(&engine, "out-b", &view_b)
            .iter()
            .any(|w| w == "win-a"),
        "win-a lands on out-b's shown workspace"
    );

    // Focus leg (fresh engine): directional focus from out-a onto the
    // empty out-b display executes across the pair without refusal,
    // through the proven no-focus subject shape host adapters send when
    // no client owns keyboard focus.
    let mut engine = synthetic_engine(WorkspaceMode::PerOutputLocal);
    let windows = vec![fact("win-a", "out-a", rect(0, 0, 400, 300))];
    let _ = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            windows.clone(),
            vec![],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let mut loss = report(
        2,
        two_screens(),
        windows.clone(),
        vec![],
        vec![],
        "",
        None,
        None,
    );
    loss.foreground_known = true;
    let _ = accepted(&mut engine, &loss);
    let (_outcome, settlements) = eval_report(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows,
            vec![],
            vec![],
            "",
            Some(12),
            Some(WorldCommand::FocusDirectional {
                window: tiler_core::world_report::FocusDirectionalSubject::NoFocus,
                direction: Direction::Right,
            }),
        ),
    );
    assert!(
        matches!(
            settlements.first().map(|s| &s.disposition),
            Some(CommandDisposition::Executed(_))
        ),
        "directional focus onto an empty shown workspace must execute, got {settlements:?}"
    );
}

/// A purely local directional focus/move stays on the current display:
/// an unreadable shown workspace on the next display must not refuse
/// a focus or move between two healthy tiles here. The cross-output
/// refusal itself is unchanged (see
/// `cross_output_move_refuses_when_target_shown_workspace_unreadable`):
/// this leg never falls back to a hidden workspace on the next
/// display, it simply runs the local leg first.
#[test]
fn local_focus_and_move_stay_local_when_next_display_shown_unreadable() {
    let mut engine = synthetic_engine(WorkspaceMode::PerOutputLocal);
    let mut bad = fact("win-bad", "out-b", rect(1200, 0, 400, 300));
    bad.window_type = Some(WindowType::Other);
    let windows = vec![
        fact("win-a", "out-a", rect(0, 0, 400, 300)),
        fact("win-a2", "out-a", rect(400, 0, 400, 300)),
        fact("win-b", "out-b", rect(800, 0, 400, 300)),
        bad,
    ];
    let first = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            windows.clone(),
            vec![],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let a_alloc = allocation_of(&first, "win-a").expect("win-a allocation");
    let a2_alloc = allocation_of(&first, "win-a2").expect("win-a2 allocation");
    assert_ne!(
        a_alloc.x, a2_alloc.x,
        "fixture tiles side by side on out-a: {a_alloc:?} vs {a2_alloc:?}"
    );
    // Admission order decides which named tile lands left; the local
    // legs below always start from the left tile.
    let (left, right, left_before) = if a_alloc.x < a2_alloc.x {
        ("win-a", "win-a2", a_alloc)
    } else {
        ("win-a2", "win-a", a2_alloc)
    };

    // Focus Right between the two out-a tiles executes locally.
    let (outcome, settlements) = eval_report(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows.clone(),
            vec![],
            vec![],
            left,
            Some(11),
            Some(WorldCommand::FocusDirectional {
                window: tiler_core::world_report::FocusDirectionalSubject::Window(WindowId(
                    left.to_owned(),
                )),
                direction: Direction::Right,
            }),
        ),
    );
    let reply = match outcome {
        tiler_core::world_engine::WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    assert!(
        matches!(
            settlements.first().map(|s| &s.disposition),
            Some(CommandDisposition::Executed(_))
        ),
        "local focus must execute despite the unreadable next display, got {settlements:?}"
    );
    assert_eq!(
        reply.focus_request.as_ref().map(|r| r.target.clone()),
        Some(tiler_core::world_report::FocusTarget::Window(WindowId(
            right.to_owned()
        ))),
        "local focus right must land on the neighbouring tile"
    );

    // Move Right between the same two tiles swaps them locally.
    let (outcome, settlements) = eval_report(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows,
            vec![],
            vec![],
            left,
            Some(12),
            Some(WorldCommand::MoveDirectional {
                window: WindowSubject::Window(WindowId(left.to_owned())),
                direction: Direction::Right,
                same_axis: SameAxisMove::GroupWithNeighbor,
            }),
        ),
    );
    assert!(
        matches!(
            settlements.first().map(|s| &s.disposition),
            Some(CommandDisposition::Executed(_))
        ),
        "local move must execute despite the unreadable next display, got {settlements:?}"
    );
    let settled = match outcome {
        tiler_core::world_engine::WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    let left_after = allocation_of(&settled, left).expect("left tile allocation after move");
    assert!(
        left_after.x > left_before.x,
        "local move right must swap {left} into the right tile: before {left_before:?} after {left_after:?}"
    );

    // Edge leg: with no local neighbour in the direction, focus toward
    // the unreadable next display still refuses - the local attempt
    // never relabels a refused cross as a local success.
    let mut engine = synthetic_engine(WorkspaceMode::PerOutputLocal);
    let mut bad = fact("win-bad", "out-b", rect(800, 0, 400, 300));
    bad.window_type = Some(WindowType::Other);
    let windows = vec![fact("win-a", "out-a", rect(0, 0, 400, 300)), bad];
    accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            windows.clone(),
            vec![],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let (_outcome, settlements) = eval_report(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows,
            vec![],
            vec![],
            "win-a",
            Some(13),
            Some(WorldCommand::FocusDirectional {
                window: tiler_core::world_report::FocusDirectionalSubject::Window(WindowId(
                    "win-a".to_owned(),
                )),
                direction: Direction::Right,
            }),
        ),
    );
    assert!(
        matches!(
            settlements.first().map(|s| &s.disposition),
            Some(CommandDisposition::Refused(_))
        ),
        "edge focus toward an unreadable shown workspace must refuse, got {settlements:?}"
    );
}

/// Edge-move leg of the local stay-local rule: a sole tile pressing
/// toward an unreadable next display has no local neighbour, so the
/// move must refuse with no layout change. A successful local move
/// reports `NoEffect` from the local leg, which is exactly why the
/// edge no-op (a refusal from the local planner) must not be kept as
/// a local success: the pair refusal stands instead of being
/// swallowed.
#[test]
fn edge_move_refuses_when_next_display_shown_unreadable() {
    let mut engine = synthetic_engine(WorkspaceMode::PerOutputLocal);
    let mut bad = fact("win-bad", "out-b", rect(800, 0, 400, 300));
    bad.window_type = Some(WindowType::Other);
    let windows = vec![fact("win-a", "out-a", rect(0, 0, 400, 300)), bad];
    let first = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            windows.clone(),
            vec![],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let before = allocation_of(&first, "win-a").expect("sole tile allocation");
    let view_before = view_of(&first, "out-a").expect("out-a view");

    let (outcome, settlements) = eval_report(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows,
            vec![],
            vec![],
            "win-a",
            Some(14),
            Some(WorldCommand::MoveDirectional {
                window: WindowSubject::Window(WindowId("win-a".to_owned())),
                direction: Direction::Right,
                same_axis: SameAxisMove::GroupWithNeighbor,
            }),
        ),
    );
    assert!(
        matches!(
            settlements.first().map(|s| &s.disposition),
            Some(CommandDisposition::Refused(_))
        ),
        "edge move toward an unreadable shown workspace must refuse, got {settlements:?}"
    );
    let reply = match outcome {
        tiler_core::world_engine::WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    assert_eq!(
        allocation_of(&reply, "win-a"),
        Some(before),
        "refused edge move must not change the layout"
    );
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(view_before.as_str()),
        "refused edge move must not change the shown workspace"
    );
    assert!(
        reply.focus_request.is_none()
            || reply.focus_request.as_ref().is_some_and(|r| {
                r.target
                    == tiler_core::world_report::FocusTarget::Window(WindowId("win-a".to_owned()))
            }),
        "refused edge move must not mint focus for another window, got {:?}",
        reply.focus_request
    );
}
