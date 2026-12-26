#![forbid(unsafe_code)]
//! Pointer resize split-selection regressions, driven through the real
//! host -> core report/gesture sequence. No internal state is
//! hand-staged.

use tiler_core::connection::{HostCapabilities, RawSettingValue};
use tiler_core::directional::{Direction, OutputId, SameAxisMove, WindowId, WindowSubject};
use tiler_core::geometry::Rect;
use tiler_core::gesture::{GestureIngress, GestureKind, GesturePhase};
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

fn gesture_report(
    seq: u64,
    screens: Vec<ScreenReport>,
    windows: Vec<WindowFact>,
    focused: &str,
    ingress: GestureIngress,
) -> WorldReportV4 {
    let mut report = report(seq, screens, windows, vec![], vec![], focused, None, None);
    report.gesture_barrier = true;
    report.gesture = Some(ingress);
    report
}

fn resize_ingress(
    window: &str,
    cursor: (i32, i32),
    phase: GesturePhase,
    start_frame: Rect,
) -> GestureIngress {
    GestureIngress {
        id: 1,
        window: WindowId(window.to_owned()),
        kind: GestureKind::Resize,
        cursor: Some(cursor),
        start_cursor: None,
        phase,
        esc: false,
        modal_move: false,
        start_frame,
    }
}

type Allocations = Vec<(String, Option<Rect>)>;

fn grouped_engine() -> (WorldEngine, Vec<ScreenReport>, Vec<WindowFact>, Allocations) {
    let screens = vec![screen("out-a", 0, 1600, 900)];
    // Flat H[A,B,C] first; a production grouping move (same-axis
    // group-with-neighbor) then nests B+C into H[A,H[B,C]], as in the
    // keyboard nearest-split fixture. The inner pair 292+292 (+gap)
    // is below the 720 horizontal-axis pair minimum; the outer pair
    // (A + inner group) is not.
    let windows = vec![
        fact("win-a", "out-a", rect(8, 8, 984, 884)),
        fact("win-b", "out-a", rect(1000, 8, 292, 884)),
        fact("win-c", "out-a", rect(1300, 8, 292, 884)),
    ];
    let mut engine = synthetic_engine(WorkspaceMode::PerOutputLocal);
    accepted(
        &mut engine,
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
    let before: Allocations = ["win-a", "win-b", "win-c"]
        .iter()
        .map(|w| ((*w).to_owned(), allocation_of(&grouped, w)))
        .collect();
    (engine, screens, windows, before)
}

fn allocations(reply: &WorldReplyV4) -> Allocations {
    ["win-a", "win-b", "win-c"]
        .iter()
        .map(|w| ((*w).to_owned(), allocation_of(reply, w)))
        .collect()
}

/// Pointer drags act on the nearest matching-axis split only
/// (REQ-RSZ-03), exactly like keyboard resize. When that inner pair
/// is below the pair minimum, dragging its border stops there
/// instead of climbing to the outer ancestor split and moving a
/// different edge, as COSMIC's fork grab does (its grab is bound to
/// the nearest split at drag start and clamps there). Companion:
/// B has no left neighbour inside the inner group, so dragging B's
/// left border resizes the outer split, the nearest split with a
/// neighbour in that direction.
#[test]
fn pointer_resize_stops_at_nearest_split_on_pair_minimum() {
    // Bug leg: drag C's left border 60px left across the inner pair.
    let (mut engine, screens, windows, before) = grouped_engine();
    let c_start = rect(1300, 8, 292, 884);
    accepted(
        &mut engine,
        &gesture_report(
            3,
            screens.clone(),
            windows.clone(),
            "win-c",
            resize_ingress("win-c", (1240, 450), GesturePhase::Updated, c_start),
        ),
    );
    let mut released_windows = windows.clone();
    released_windows[2] = fact("win-c", "out-a", rect(1240, 8, 352, 884));
    let released = accepted(
        &mut engine,
        &gesture_report(
            4,
            screens,
            released_windows,
            "win-c",
            resize_ingress("win-c", (1240, 450), GesturePhase::Released, c_start),
        ),
    );
    assert_eq!(
        allocations(&released),
        before,
        "dragging across a below-minimum inner pair must stop there, not climb to the outer split"
    );

    // Companion: B's left border has no inner neighbour, so the outer
    // split is the nearest matching split in that direction.
    let (mut engine, screens, windows, before) = grouped_engine();
    let b_start = rect(1000, 8, 292, 884);
    accepted(
        &mut engine,
        &gesture_report(
            3,
            screens.clone(),
            windows.clone(),
            "win-b",
            resize_ingress("win-b", (940, 450), GesturePhase::Updated, b_start),
        ),
    );
    let mut released_windows = windows.clone();
    released_windows[1] = fact("win-b", "out-a", rect(940, 8, 352, 884));
    let released = accepted(
        &mut engine,
        &gesture_report(
            4,
            screens,
            released_windows,
            "win-b",
            resize_ingress("win-b", (940, 450), GesturePhase::Released, b_start),
        ),
    );
    let after = allocations(&released);
    let a_before = before
        .iter()
        .find(|(w, _)| w == "win-a")
        .and_then(|(_, r)| *r)
        .expect("a before");
    let a_after = after
        .iter()
        .find(|(w, _)| w == "win-a")
        .and_then(|(_, r)| *r)
        .expect("a after");
    let c_before = before
        .iter()
        .find(|(w, _)| w == "win-c")
        .and_then(|(_, r)| *r)
        .expect("c before");
    let c_after = after
        .iter()
        .find(|(w, _)| w == "win-c")
        .and_then(|(_, r)| *r)
        .expect("c after");
    assert!(
        a_after.w < a_before.w,
        "no-neighbour inner leaf still drags the outer split: A {a_before:?} -> {a_after:?}"
    );
    assert!(
        c_after.w > c_before.w,
        "outer drag grows the whole inner group, proving the nested tree: C {c_before:?} -> {c_after:?}"
    );
}
