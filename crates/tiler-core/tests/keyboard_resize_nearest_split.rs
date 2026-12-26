#![forbid(unsafe_code)]
//! Keyboard resize split-selection regressions, driven through the real
//! host -> core report/command sequence. No internal state is
//! hand-staged.

use tiler_core::boundary::CoreCommand;
use tiler_core::connection::{HostCapabilities, RawSettingValue};
use tiler_core::directional::{
    Direction, OutputId, ResizeSelector, SameAxisMove, WindowId, WindowSubject,
};
use tiler_core::geometry::Rect;
use tiler_core::size_hints::WindowSizeHints;
use tiler_core::workspace_scope::WorkspaceMode;
use tiler_core::world_engine::WorldEngine;
use tiler_core::world_report::{
    HeldWindowRow, NativeObservation, NativeWorkspaceFact, PresentationIngressV4,
    PresentationRowV4, ScreenReport, WindowFact, WorldCommand, WorldReplyV4, WorldReportV4,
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

fn allocation_of(reply: &WorldReplyV4, window: &str) -> Option<Rect> {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .and_then(|row| row.allocation)
}

fn resize_cmd(window: &str, direction: Direction, mode: ResizeSelector) -> WorldCommand {
    resize_cmd_step(window, direction, mode, 0)
}

fn resize_cmd_step(
    window: &str,
    direction: Direction,
    mode: ResizeSelector,
    press_index: u32,
) -> WorldCommand {
    WorldCommand::Operation(CoreCommand::Resize {
        window: WindowSubject::Window(WindowId(window.to_owned())),
        direction,
        mode,
        press_index,
    })
}

/// Keyboard resize acts on the nearest matching-axis split only
/// (REQ-RSZ-03). When that inner pair is below the pair minimum, the
/// resize refuses instead of climbing to the outer ancestor split.
/// Companion: a leaf with no neighbour in the resize direction inside
/// its inner group still climbs to the outer split (COSMIC behaviour),
/// because there is no nearer split to act on in that direction.
#[test]
fn keyboard_resize_stops_at_nearest_split_on_pair_minimum() {
    let screens = vec![screen("out-a", 0, 1600, 900)];
    // Flat H[A,B,C] first; a production grouping move (same-axis
    // group-with-neighbor) then nests B+C into H[A,H[B,C]]. The inner
    // pair 292+292 (+gap) is below the 720 horizontal-axis pair
    // minimum; the outer pair (A + inner group) is not.
    let windows = vec![
        fact("win-a", "out-a", rect(8, 8, 984, 884)),
        fact("win-b", "out-a", rect(1000, 8, 292, 884)),
        fact("win-c", "out-a", rect(1300, 8, 292, 884)),
    ];
    let mut engine = synthetic_engine(WorkspaceMode::PerOutputLocal);
    let first = accepted(
        &mut engine,
        &report(
            1,
            screens.clone(),
            windows.clone(),
            vec![],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let _flat: Vec<(String, Option<Rect>)> = ["win-a", "win-b", "win-c"]
        .iter()
        .map(|w| ((*w).to_owned(), allocation_of(&first, w)))
        .collect();

    // Production grouping move: B right groups B with C (REQ-MOV-03
    // default), nesting the tree to H[A,H[B,C]] at unchanged rects.
    let grouped = accepted(
        &mut engine,
        &report(
            2,
            screens.clone(),
            windows.clone(),
            vec![],
            vec![],
            "win-b",
            Some(11),
            Some(WorldCommand::MoveDirectional {
                window: WindowSubject::Window(WindowId("win-b".to_owned())),
                direction: Direction::Right,
                same_axis: SameAxisMove::GroupWithNeighbor,
            }),
        ),
    );
    let before: Vec<(String, Option<Rect>)> = ["win-a", "win-b", "win-c"]
        .iter()
        .map(|w| ((*w).to_owned(), allocation_of(&grouped, w)))
        .collect();

    let second = accepted(
        &mut engine,
        &report(
            3,
            screens.clone(),
            windows.clone(),
            vec![],
            vec![],
            "win-c",
            Some(12),
            Some(resize_cmd(
                "win-c",
                Direction::Left,
                ResizeSelector::Outwards,
            )),
        ),
    );
    let after: Vec<(String, Option<Rect>)> = ["win-a", "win-b", "win-c"]
        .iter()
        .map(|w| ((*w).to_owned(), allocation_of(&second, w)))
        .collect();
    assert_eq!(
        after, before,
        "grow-left at a below-minimum inner pair must not climb to the outer split"
    );

    // Companion: B has no left neighbour inside the inner group, so the
    // outer split is the nearest matching split with a neighbour in that
    // direction. Growing B left resizes the outer split: A shrinks by
    // the 12px first step and the whole inner group (B and C) grows.
    let mut engine2 = synthetic_engine(WorkspaceMode::PerOutputLocal);
    accepted(
        &mut engine2,
        &report(
            1,
            screens.clone(),
            windows.clone(),
            vec![],
            vec![],
            "win-b",
            None,
            None,
        ),
    );
    let grouped2 = accepted(
        &mut engine2,
        &report(
            2,
            screens.clone(),
            windows.clone(),
            vec![],
            vec![],
            "win-b",
            Some(11),
            Some(WorldCommand::MoveDirectional {
                window: WindowSubject::Window(WindowId("win-b".to_owned())),
                direction: Direction::Right,
                same_axis: SameAxisMove::GroupWithNeighbor,
            }),
        ),
    );
    let before2: Vec<(String, Option<Rect>)> = ["win-a", "win-b", "win-c"]
        .iter()
        .map(|w| ((*w).to_owned(), allocation_of(&grouped2, w)))
        .collect();
    let second2 = accepted(
        &mut engine2,
        &report(
            3,
            screens,
            windows,
            vec![],
            vec![],
            "win-b",
            Some(12),
            Some(resize_cmd(
                "win-b",
                Direction::Left,
                ResizeSelector::Outwards,
            )),
        ),
    );
    let after2: Vec<(String, Option<Rect>)> = ["win-a", "win-b", "win-c"]
        .iter()
        .map(|w| ((*w).to_owned(), allocation_of(&second2, w)))
        .collect();
    let a_before = before2
        .iter()
        .find(|(w, _)| w == "win-a")
        .and_then(|(_, r)| *r)
        .expect("a before");
    let a_after = after2
        .iter()
        .find(|(w, _)| w == "win-a")
        .and_then(|(_, r)| *r)
        .expect("a after");
    let c_before = before2
        .iter()
        .find(|(w, _)| w == "win-c")
        .and_then(|(_, r)| *r)
        .expect("c before");
    let c_after = after2
        .iter()
        .find(|(w, _)| w == "win-c")
        .and_then(|(_, r)| *r)
        .expect("c after");
    assert_eq!(
        a_before.w - a_after.w,
        12,
        "no-neighbour inner leaf still resizes the outer split by one step"
    );
    assert!(
        c_after.w > c_before.w,
        "outer resize grows the whole inner group, proving the nested tree"
    );

    // Clamp leg: drive the inner shrink side down to exactly the 360
    // child minimum with stepped presses, then press once more: the
    // inner split cannot move, so the resize must stop there instead
    // of climbing to the outer split.
    let clamp_windows = vec![
        fact("win-a", "out-a", rect(8, 8, 800, 884)),
        fact("win-b", "out-a", rect(816, 8, 360, 884)),
        fact("win-c", "out-a", rect(1184, 8, 408, 884)),
    ];
    let mut engine3 = synthetic_engine(WorkspaceMode::PerOutputLocal);
    let screens3 = vec![screen("out-a", 0, 1600, 900)];
    accepted(
        &mut engine3,
        &report(
            1,
            screens3.clone(),
            clamp_windows.clone(),
            vec![],
            vec![],
            "win-b",
            None,
            None,
        ),
    );
    let _grouped3 = accepted(
        &mut engine3,
        &report(
            2,
            screens3.clone(),
            clamp_windows.clone(),
            vec![],
            vec![],
            "win-b",
            Some(11),
            Some(WorldCommand::MoveDirectional {
                window: WindowSubject::Window(WindowId("win-b".to_owned())),
                direction: Direction::Right,
                same_axis: SameAxisMove::GroupWithNeighbor,
            }),
        ),
    );
    // Two stepped presses walk B down to the 360 child minimum
    // (382 -> 370 -> clamped 360); the third press is the clamp leg.
    accepted(
        &mut engine3,
        &report(
            3,
            screens3.clone(),
            clamp_windows.clone(),
            vec![],
            vec![],
            "win-c",
            Some(12),
            Some(resize_cmd_step(
                "win-c",
                Direction::Left,
                ResizeSelector::Outwards,
                0,
            )),
        ),
    );
    let at_minimum = accepted(
        &mut engine3,
        &report(
            4,
            screens3.clone(),
            clamp_windows.clone(),
            vec![],
            vec![],
            "win-c",
            Some(13),
            Some(resize_cmd_step(
                "win-c",
                Direction::Left,
                ResizeSelector::Outwards,
                1,
            )),
        ),
    );
    let before3: Vec<(String, Option<Rect>)> = ["win-a", "win-b", "win-c"]
        .iter()
        .map(|w| ((*w).to_owned(), allocation_of(&at_minimum, w)))
        .collect();
    let b_at_minimum = before3
        .iter()
        .find(|(w, _)| w == "win-b")
        .and_then(|(_, r)| *r)
        .expect("b at minimum");
    assert_eq!(
        b_at_minimum.w, 360,
        "stepped presses park B at the child minimum"
    );
    let second3 = accepted(
        &mut engine3,
        &report(
            5,
            screens3,
            clamp_windows,
            vec![],
            vec![],
            "win-c",
            Some(14),
            Some(resize_cmd_step(
                "win-c",
                Direction::Left,
                ResizeSelector::Outwards,
                2,
            )),
        ),
    );
    let after3: Vec<(String, Option<Rect>)> = ["win-a", "win-b", "win-c"]
        .iter()
        .map(|w| ((*w).to_owned(), allocation_of(&second3, w)))
        .collect();
    assert_eq!(
        after3, before3,
        "child-minimum clamp at the inner split must not climb to the outer split"
    );
}
