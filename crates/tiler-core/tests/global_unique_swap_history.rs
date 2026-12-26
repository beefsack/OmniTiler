#![forbid(unsafe_code)]
//! GlobalUnique visible-elsewhere swap history regressions, driven
//! through the real host -> core report/command sequence. No internal
//! state is hand-staged.

use tiler_core::connection::{HostCapabilities, RawSettingValue};
use tiler_core::directional::{OutputId, WindowId, WorkspaceId};
use tiler_core::geometry::Rect;
use tiler_core::size_hints::WindowSizeHints;
use tiler_core::workspace_scope::WorkspaceMode;
use tiler_core::world_engine::WorldEngine;
use tiler_core::world_report::{
    CommandDisposition, HeldWindowRow, NativeObservation, NativeWorkspaceFact,
    PresentationIngressV4, PresentationRowV4, ScreenReport, WindowFact, WorldCommand, WorldReplyV4,
    WorldReportV4,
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

fn ring_of(reply: &WorldReplyV4, output: &str) -> Vec<String> {
    let mut rows: Vec<(usize, String)> = reply
        .workspaces
        .iter()
        .filter(|row| row.output.0 == output)
        .map(|row| (row.order, row.id.clone()))
        .collect();
    rows.sort();
    rows.into_iter().map(|(_, id)| id).collect()
}

/// A GlobalUnique swap rotates execution-time logical history on BOTH
/// outputs. The departing workspace ids leave their output's ring (they
/// move to the other output), so each output's logical previous clears
/// instead of surviving stale: SelectPrevious right after the swap is a
/// no-op, never a jump to an older workspace. Observed history is not
/// mutated by the swap command itself.
#[test]
fn global_swap_clears_stale_logical_previous() {
    let mut engine = synthetic_engine(WorkspaceMode::GlobalUnique);
    // One minimized window on out-a only: it occupies out-a's first
    // workspace (forcing a trailing spare) while both swap sources
    // empty (out-a's trailing spare and out-b's padded spare), so the
    // swap takes the empty mapping/views path.
    let windows = vec![WindowFact {
        minimized: Some(true),
        rect: None,
        ..fact("win-a", "out-a", rect(0, 0, 400, 300))
    }];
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
    let ring_a = ring_of(&first, "out-a");
    assert_eq!(ring_a.len(), 2, "occupied plus trailing spare");
    let view_a0 = view_of(&first, "out-a").expect("view a0");
    let view_b0 = view_of(&first, "out-b").expect("view b0");
    let trailing_a = ring_a
        .iter()
        .find(|id| **id != view_a0)
        .expect("trailing a")
        .clone();

    // Ordinary select on out-a: logical previous becomes view_a0.
    let second = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows.clone(),
            vec![],
            vec![],
            "",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(trailing_a.clone()),
            }),
        ),
    );
    assert_eq!(
        view_of(&second, "out-a").as_deref(),
        Some(trailing_a.as_str())
    );

    // Swap: select out-b's visible workspace on out-a.
    let (third, third_settlements) = match eval_report(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows.clone(),
            vec![],
            vec![],
            "",
            Some(12),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(view_b0.clone()),
            }),
        ),
    ) {
        (tiler_core::world_engine::WorldOutcome::Accepted(reply), settlements) => {
            (reply, settlements)
        }
        (other, _) => panic!("swap report not accepted: {other:?}"),
    };
    assert!(
        third_settlements
            .first()
            .is_some_and(|s| matches!(s.disposition, CommandDisposition::Executed(_))),
        "swap must execute, got {third_settlements:?} views a={:?} b={:?} rings a={:?} b={:?}",
        view_of(&third, "out-a"),
        view_of(&third, "out-b"),
        ring_of(&third, "out-a"),
        ring_of(&third, "out-b")
    );
    assert_eq!(view_of(&third, "out-a").as_deref(), Some(view_b0.as_str()));
    assert_eq!(
        view_of(&third, "out-b").as_deref(),
        Some(trailing_a.as_str()),
        "rings a={:?} b={:?} settlements={:?}",
        ring_of(&third, "out-a"),
        ring_of(&third, "out-b"),
        third_settlements
    );

    // Previous right after the swap: the departing id (trailing_a) moved
    // to out-b's scope, so out-a's logical previous cleared at swap
    // execution. Toggle must be a no-op, not a jump to view_a0.
    let fourth = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            windows.clone(),
            vec![],
            vec![],
            "",
            Some(13),
            Some(WorldCommand::SelectPrevious {
                output: Some(OutputId("out-a".to_owned())),
            }),
        ),
    );
    assert_eq!(
        view_of(&fourth, "out-a").as_deref(),
        Some(view_b0.as_str()),
        "SelectPrevious after a swap must not jump to a stale previous workspace"
    );

    // Companion guard: ordinary selects after the swap still rotate and
    // toggle normally (view_a0 never left out-a's ring).
    let fifth = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            windows.clone(),
            vec![],
            vec![],
            "",
            Some(14),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(view_a0.clone()),
            }),
        ),
    );
    assert_eq!(view_of(&fifth, "out-a").as_deref(), Some(view_a0.as_str()));
    let sixth = accepted(
        &mut engine,
        &report(
            6,
            two_screens(),
            windows,
            vec![],
            vec![],
            "",
            Some(15),
            Some(WorldCommand::SelectPrevious {
                output: Some(OutputId("out-a".to_owned())),
            }),
        ),
    );
    assert_eq!(
        view_of(&sixth, "out-a").as_deref(),
        Some(view_b0.as_str()),
        "ordinary post-swap selects still toggle via Previous"
    );
}

/// Nonempty-branch twin: both swap sources carry windows, so the swap
/// rekeys layout sessions and retained transfers instead of taking the
/// empty mapping/views path. Execution-time logical rotation must
/// still clear both outputs' logical previous; observed history
/// changes only when the arrival report proves the exchanged views.
#[test]
fn global_swap_with_windows_clears_stale_logical_previous() {
    let mut engine = synthetic_engine(WorkspaceMode::GlobalUnique);
    let windows = vec![
        fact("win-a", "out-a", rect(0, 0, 400, 300)),
        fact("win-b", "out-b", rect(800, 0, 400, 300)),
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
    let view_a0 = view_of(&first, "out-a").expect("view a0");
    let view_b0 = view_of(&first, "out-b").expect("view b0");
    let ring_a = ring_of(&first, "out-a");
    let trailing_a = ring_a
        .iter()
        .find(|id| **id != view_a0)
        .expect("trailing a")
        .clone();

    // Ordinary select on out-a: logical previous becomes view_a0.
    let second = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows.clone(),
            vec![],
            vec![],
            "",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(trailing_a.clone()),
            }),
        ),
    );
    assert_eq!(
        view_of(&second, "out-a").as_deref(),
        Some(trailing_a.as_str())
    );

    // Nonempty swap: select out-b's visible workspace (win-b's home) on
    // out-a, exchanging the two views and rekeying win-b's session.
    let _third = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows.clone(),
            vec![],
            vec![],
            "",
            Some(12),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(view_b0.clone()),
            }),
        ),
    );
    // Arrival report: the adapter observes win-b on out-a's screen and
    // the exchanged views settle. Only now may observed history move.
    let arrived = vec![
        fact("win-a", "out-a", rect(0, 0, 400, 300)),
        fact("win-b", "out-a", rect(0, 0, 400, 300)),
    ];
    let fourth = accepted(
        &mut engine,
        &report(4, two_screens(), arrived, vec![], vec![], "", None, None),
    );
    assert_eq!(view_of(&fourth, "out-a").as_deref(), Some(view_b0.as_str()));

    // Previous after the nonempty swap: departing id left out-a's
    // scope at execution, so the toggle is a no-op, never a jump to
    // the stale view_a0.
    let fifth = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            vec![
                fact("win-a", "out-a", rect(0, 0, 400, 300)),
                fact("win-b", "out-a", rect(0, 0, 400, 300)),
            ],
            vec![],
            vec![],
            "",
            Some(13),
            Some(WorldCommand::SelectPrevious {
                output: Some(OutputId("out-a".to_owned())),
            }),
        ),
    );
    assert_eq!(
        view_of(&fifth, "out-a").as_deref(),
        Some(view_b0.as_str()),
        "SelectPrevious after a nonempty swap must not jump to a stale previous workspace"
    );
}
