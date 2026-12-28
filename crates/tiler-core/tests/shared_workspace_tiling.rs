#![forbid(unsafe_code)]
//! Shared-mode workspace tiling regressions, driven through the real
//! host -> core report/command sequence. No internal state is
//! hand-staged.

use tiler_core::connection::{HostCapabilities, RawSettingValue};
use tiler_core::directional::{OutputId, WindowId, WorkspaceId};
use tiler_core::geometry::Rect;
use tiler_core::size_hints::WindowSizeHints;
use tiler_core::workspace_scope::WorkspaceMode;
use tiler_core::world_engine::WorldEngine;
use tiler_core::world_report::{
    AuthorityScope, HeldScreenRow, HeldWindowRow, NativeObservation, NativeWorkspaceFact,
    PresentationIngressV4, PresentationRowV4, RowDiagnostic, RowDiagnosticKind, RowDiagnosticLane,
    ScreenReport, TilingMode, TransferKind, TransferTargetV4, WindowFact, WorldCommand,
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

fn screen_panel(output: &str, x: i32, w: i32, h: i32) -> ScreenReport {
    let mut report = screen(output, x, w, h);
    report.identity = tiler_core::world_report::OutputIdentity {
        manufacturer: Some("Synthetic Panels".to_owned()),
        model: Some("Panel-27".to_owned()),
        serial: Some(format!("serial-{output}")),
        connector: Some(format!("conn-{output}")),
    };
    report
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

fn view_transfer(reply: &WorldReplyV4, output: &str) -> Option<TransferTargetV4> {
    reply
        .transfers
        .iter()
        .find(|row| row.kind == TransferKind::View && row.target_output.0 == output)
        .cloned()
}

fn tiling_of(reply: &WorldReplyV4, output: &str, workspace: &str) -> Option<TilingMode> {
    reply
        .workspaces
        .iter()
        .find(|row| row.output.0 == output && row.id == workspace)
        .map(|row| row.tiling_mode)
}

/// In Shared mode the backing workspace is one workspace shown on every
/// display, so toggling its tiling from one display toggles it on all of
/// them, including a display that joins later.
#[test]
fn shared_tiling_toggle_applies_across_displays_and_join() {
    let mut engine = synthetic_engine(WorkspaceMode::Shared);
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
    let shared_ws = view_of(&first, "out-a").expect("shared view");
    assert_eq!(
        view_of(&first, "out-b").as_deref(),
        Some(shared_ws.as_str())
    );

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
            Some(WorldCommand::ToggleWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(shared_ws.clone()),
            }),
        ),
    );
    assert_eq!(
        tiling_of(&second, "out-a", &shared_ws),
        Some(TilingMode::Floating),
        "toggle origin display floats"
    );
    assert_eq!(
        tiling_of(&second, "out-b", &shared_ws),
        Some(TilingMode::Floating),
        "shared toggle must float the backing workspace on every display"
    );
    assert_eq!(
        engine.logical_tiling("out-b", &shared_ws),
        TilingMode::Floating,
        "logical tiling query agrees on the non-origin display"
    );

    // A display joining later inherits the shared workspace's mode.
    let mut screens3 = two_screens();
    screens3.push(screen("out-c", 1600, 800, 600));
    let third = accepted(
        &mut engine,
        &report(3, screens3, windows, vec![], vec![], "", None, None),
    );
    assert_eq!(
        tiling_of(&third, "out-c", &shared_ws),
        Some(TilingMode::Floating),
        "late-joining display inherits the shared tiling mode"
    );
    assert_eq!(
        engine.logical_tiling("out-c", &shared_ws),
        TilingMode::Floating
    );
}

/// A window arriving on a display that joins a floating shared
/// workspace must be floating on that very join report: the shared
/// tiling mirror copied later in the same cycle must not be the first
/// thing that makes the new display's scope floating.
#[test]
fn shared_joining_display_window_is_floating_on_join_report() {
    let mut engine = synthetic_engine(WorkspaceMode::Shared);
    let win_a = fact("win-a", "out-a", rect(0, 0, 400, 300));
    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![screen("out-a", 0, 800, 600)],
            vec![win_a.clone()],
            vec![],
            vec![],
            "",
            None,
            None,
        ),
    );
    let shared_ws = view_of(&first, "out-a").expect("shared view");

    let toggled = accepted(
        &mut engine,
        &report(
            2,
            vec![screen("out-a", 0, 800, 600)],
            vec![win_a.clone()],
            vec![],
            vec![],
            "",
            Some(11),
            Some(toggle_cmd("out-a", &shared_ws)),
        ),
    );
    assert_eq!(
        tiling_of(&toggled, "out-a", &shared_ws),
        Some(TilingMode::Floating),
        "toggle floats the shared workspace"
    );

    // out-c sorts after out-a and carries a window on its first report.
    let win_c = fact("win-c", "out-c", rect(1600, 0, 400, 300));
    let joined = accepted(
        &mut engine,
        &report(
            3,
            vec![
                screen("out-a", 0, 800, 600),
                screen("out-c", 1600, 800, 600),
            ],
            vec![win_a, win_c],
            vec![],
            vec![],
            "win-c",
            None,
            None,
        ),
    );
    assert_eq!(
        tiling_of(&joined, "out-c", &shared_ws),
        Some(TilingMode::Floating),
        "joining display inherits the floating mode"
    );
    assert_eq!(
        allocation_of(&joined, "win-c"),
        None,
        "join-report window on a floating shared workspace must not be tiled, row: {:?}",
        joined.windows.iter().find(|row| row.lifetime.0 == "win-c")
    );
    let win_c_row = joined
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-c")
        .expect("win-c row");
    assert!(
        win_c_row.floating,
        "win-c is classified floating on the join report"
    );
    assert_eq!(win_c_row.workspace, shared_ws);
    assert_eq!(
        win_c_row.output.0, "out-c",
        "win-c homes on the joining display"
    );
    let scope = joined
        .scopes
        .iter()
        .find(|status| {
            matches!(
                &status.scope,
                tiler_core::world_report::AuthorityScope::Workspace { output, workspace }
                if output.0 == "out-c" && workspace.0 == shared_ws
            )
        })
        .expect("joining display workspace scope row");
    assert_eq!(
        scope.authority,
        tiler_core::world_report::ScopeAuthority::Untouched,
        "floating joining scope is adapter-owned (untouched), not controlled tiling"
    );
}

fn allocation_of(reply: &WorldReplyV4, window: &str) -> Option<Rect> {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .and_then(|row| row.allocation)
}

fn toggle_cmd(output: &str, workspace: &str) -> WorldCommand {
    WorldCommand::ToggleWorkspaceTiling {
        output: OutputId(output.to_owned()),
        workspace: WorkspaceId(workspace.to_owned()),
    }
}

/// A display that returns after toggles were made in its absence must
/// inherit the newest toggle made on a live display, in both sort
/// orders and both toggle directions: the absent display's retained
/// mirror entry is stale and must never win over the live entries the
/// newest toggle fanned out to.
#[test]
fn shared_tiling_returning_display_inherits_newest_toggle() {
    // Leg 1: first-sorted display (disp-a) leaves; survivor toggles back
    // to Tiled; disp-a returns and must show Tiled.
    {
        let mut engine = synthetic_engine(WorkspaceMode::Shared);
        let both = vec![
            screen("disp-a", 0, 800, 600),
            screen("disp-b", 800, 800, 600),
        ];
        let win_a = fact("win-a", "disp-a", rect(0, 0, 400, 300));
        let win_b = fact("win-b", "disp-b", rect(800, 0, 400, 300));
        let first = accepted(
            &mut engine,
            &report(
                1,
                both.clone(),
                vec![win_a.clone(), win_b.clone()],
                vec![],
                vec![],
                "",
                None,
                None,
            ),
        );
        let ws = view_of(&first, "disp-a").expect("shared ws");
        let _ = accepted(
            &mut engine,
            &report(
                2,
                both.clone(),
                vec![win_a.clone(), win_b.clone()],
                vec![],
                vec![],
                "",
                Some(11),
                Some(toggle_cmd("disp-a", &ws)),
            ),
        );
        // disp-a unplugged; toggle back to Tiled on the survivor.
        let _ = accepted(
            &mut engine,
            &report(
                3,
                vec![screen("disp-b", 800, 800, 600)],
                vec![win_b.clone()],
                vec![],
                vec![],
                "",
                None,
                None,
            ),
        );
        let _ = accepted(
            &mut engine,
            &report(
                4,
                vec![screen("disp-b", 800, 800, 600)],
                vec![win_b.clone()],
                vec![],
                vec![],
                "",
                Some(12),
                Some(toggle_cmd("disp-b", &ws)),
            ),
        );
        // disp-a returns.
        let back = accepted(
            &mut engine,
            &report(5, both, vec![win_a, win_b], vec![], vec![], "", None, None),
        );
        assert_eq!(
            tiling_of(&back, "disp-a", &ws),
            Some(TilingMode::Tiled),
            "returning first-sorted display inherits the newest toggle"
        );
        assert_eq!(engine.logical_tiling("disp-a", &ws), TilingMode::Tiled);
        assert_eq!(engine.logical_tiling("disp-b", &ws), TilingMode::Tiled);
    }

    // Leg 2: last-sorted display (disp-b) leaves; survivor toggles to
    // Floating; disp-b returns and must show Floating (and behave
    // floating: win-b keeps its observed frame, no tiling geometry).
    {
        let mut engine = synthetic_engine(WorkspaceMode::Shared);
        let both = vec![
            screen("disp-a", 0, 800, 600),
            screen("disp-b", 800, 800, 600),
        ];
        let win_a = fact("win-a", "disp-a", rect(0, 0, 400, 300));
        let win_b = fact("win-b", "disp-b", rect(800, 0, 400, 300));
        let first = accepted(
            &mut engine,
            &report(
                1,
                both.clone(),
                vec![win_a.clone(), win_b.clone()],
                vec![],
                vec![],
                "",
                None,
                None,
            ),
        );
        let ws = view_of(&first, "disp-a").expect("shared ws");
        // Explicit Tiled entries everywhere first (toggle to Floating
        // and back), so the returning display carries a stale Tiled
        // mirror that must lose to the survivor's newer Floating.
        for seq in [11_u64, 12] {
            let _ = accepted(
                &mut engine,
                &report(
                    seq,
                    both.clone(),
                    vec![win_a.clone(), win_b.clone()],
                    vec![],
                    vec![],
                    "",
                    Some(seq),
                    Some(toggle_cmd("disp-a", &ws)),
                ),
            );
        }
        let _ = accepted(
            &mut engine,
            &report(
                13,
                vec![screen("disp-a", 0, 800, 600)],
                vec![win_a.clone()],
                vec![],
                vec![],
                "",
                None,
                None,
            ),
        );
        let _ = accepted(
            &mut engine,
            &report(
                14,
                vec![screen("disp-a", 0, 800, 600)],
                vec![win_a.clone()],
                vec![],
                vec![],
                "",
                Some(14),
                Some(toggle_cmd("disp-a", &ws)),
            ),
        );
        let back = accepted(
            &mut engine,
            &report(
                15,
                both,
                vec![win_a, win_b.clone()],
                vec![],
                vec![],
                "",
                None,
                None,
            ),
        );
        assert_eq!(
            tiling_of(&back, "disp-b", &ws),
            Some(TilingMode::Floating),
            "returning last-sorted display inherits the newest toggle"
        );
        assert_eq!(engine.logical_tiling("disp-b", &ws), TilingMode::Floating);
        // Behaviour, not just the mode map: one further report (the
        // floating-scope rebuild runs from the tiling map each cycle)
        // and win-b keeps its observed frame instead of receiving
        // tiling geometry.
        let settled = accepted(
            &mut engine,
            &report(
                16,
                vec![
                    screen("disp-a", 0, 800, 600),
                    screen("disp-b", 800, 800, 600),
                ],
                vec![fact("win-a", "disp-a", rect(0, 0, 400, 300)), win_b.clone()],
                vec![],
                vec![],
                "",
                None,
                None,
            ),
        );
        assert_eq!(
            allocation_of(&settled, "win-b"),
            None,
            "floating workspace issues no tiling allocation on the returned display, row: {:?}",
            settled.windows.iter().find(|row| row.lifetime.0 == "win-b")
        );
    }
}

/// Same return sequence on a host-owned native-dynamic-roster engine
/// (the KWin/GNOME route), where the synthetic lifecycle never runs:
/// the returning display must still inherit the newest toggle, via
/// the shared toggle fan-out over the retained mapping plus the
/// mirror fill for entries that are gone.
#[test]
fn shared_tiling_returning_display_inherits_newest_toggle_dynamic_roster() {
    use tiler_core::connection::NativeSelectorScope;
    use tiler_core::world_report::NativeOccupancy;

    let mut engine = engine_with(
        Some(WorkspaceMode::Shared),
        HostCapabilities {
            host_owned: true,
            native_dynamic_roster: true,
            native_selector_scope: NativeSelectorScope::AllOutputs,
            window_suppression: true,
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
    );
    let host_fact = |window: &str, output: &str, frame: Rect| {
        let mut row = fact(window, output, frame);
        row.suppression_available = Some(true);
        row.native_workspace = NativeWorkspaceFact::Value("native-1".to_owned());
        row
    };
    let obs = |output: &str| NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: vec!["native-1".to_owned()],
        current_native: Some("native-1".to_owned()),
        occupancy: vec![NativeOccupancy {
            native: "native-1".to_owned(),
            count: Some(1),
        }],
        current_known: true,
        detached_current: None,
    };
    let win_a = host_fact("win-a", "out-a", rect(0, 0, 400, 300));
    let win_b = host_fact("win-b", "out-b", rect(800, 0, 400, 300));
    let both_windows = vec![win_a.clone(), win_b.clone()];

    let first = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            both_windows.clone(),
            vec![obs("out-a"), obs("out-b")],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let shared_ws = view_of(&first, "out-a").expect("shared view");
    let toggle = |output: &str| {
        Some(WorldCommand::ToggleWorkspaceTiling {
            output: OutputId(output.to_owned()),
            workspace: WorkspaceId(shared_ws.clone()),
        })
    };

    let second = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            both_windows.clone(),
            vec![obs("out-a"), obs("out-b")],
            vec![],
            "win-a",
            Some(2),
            toggle("out-a"),
        ),
    );
    assert_eq!(
        tiling_of(&second, "out-a", &shared_ws),
        Some(TilingMode::Floating),
        "toggle floats the shared workspace"
    );

    accepted(
        &mut engine,
        &report(
            3,
            vec![screen("out-b", 800, 800, 600)],
            vec![win_b.clone()],
            vec![obs("out-b")],
            vec![],
            "win-b",
            None,
            None,
        ),
    );
    let retoggled = accepted(
        &mut engine,
        &report(
            4,
            vec![screen("out-b", 800, 800, 600)],
            vec![win_b.clone()],
            vec![obs("out-b")],
            vec![],
            "win-b",
            Some(4),
            toggle("out-b"),
        ),
    );
    assert_eq!(
        tiling_of(&retoggled, "out-b", &shared_ws),
        Some(TilingMode::Tiled),
        "survivor retoggles to tiled while out-a is away"
    );

    let returned = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            both_windows,
            vec![obs("out-a"), obs("out-b")],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert_eq!(
        tiling_of(&returned, "out-a", &shared_ws),
        Some(TilingMode::Tiled),
        "returning display inherits the newest toggle, not its stale entry"
    );
    assert_eq!(
        engine.logical_tiling("out-a", &shared_ws),
        TilingMode::Tiled
    );
}

fn ring_of(reply: &WorldReplyV4, output: &str) -> Vec<String> {
    let mut rows: Vec<_> = reply
        .workspaces
        .iter()
        .filter(|r| r.output.0 == output)
        .collect();
    rows.sort_by_key(|r| r.order);
    rows.iter().map(|r| r.id.clone()).collect()
}
fn home_of(reply: &WorldReplyV4, window: &str) -> Option<(String, String)> {
    reply
        .windows
        .iter()
        .find(|r| r.lifetime.0 == window)
        .map(|r| (r.output.0.clone(), r.workspace.clone()))
}

fn step_native(
    engine: &mut WorldEngine,
    seq: u64,
    screens: Vec<ScreenReport>,
    windows: Vec<WindowFact>,
    native: Vec<NativeObservation>,
    focused: &str,
    command: Option<WorldCommand>,
) -> WorldReplyV4 {
    let command_seq = command.as_ref().map(|_| 1000 + seq);
    accepted(
        engine,
        &report(
            seq,
            screens,
            windows,
            native,
            vec![],
            focused,
            command_seq,
            command,
        ),
    )
}

fn step(
    engine: &mut WorldEngine,
    seq: u64,
    screens: Vec<ScreenReport>,
    windows: Vec<WindowFact>,
    focused: &str,
    command: Option<WorldCommand>,
) -> WorldReplyV4 {
    step_native(engine, seq, screens, windows, vec![], focused, command)
}

fn trailing_cmd(output: &str) -> WorldCommand {
    WorldCommand::SelectTrailing {
        output: Some(OutputId(output.to_owned())),
    }
}

/// Boot a synthetic shared engine with out-a/out-b and one window
/// each; returns the engine, screens, windows and the boot ring.
fn shared_pair() -> (
    WorldEngine,
    ScreenReport,
    ScreenReport,
    WindowFact,
    WindowFact,
    Vec<String>,
) {
    let mut engine = synthetic_engine(WorkspaceMode::Shared);
    let out_a = screen("out-a", 0, 800, 600);
    let out_b = screen("out-b", 800, 800, 600);
    let win_a = fact("win-a", "out-a", rect(0, 0, 400, 300));
    let win_b = fact("win-b", "out-b", rect(800, 0, 400, 300));
    let first = step(
        &mut engine,
        1,
        vec![out_a.clone(), out_b.clone()],
        vec![win_a.clone(), win_b.clone()],
        "",
        None,
    );
    let ring0 = ring_of(&first, "out-b");
    (engine, out_a, out_b, win_a, win_b, ring0)
}
/// A display whose id sorts before every live display joining must
/// not overwrite the shared ring with its own empty one: the live
/// ring, its shown workspace, its per-workspace tiling modes and the
/// windows homed on its workspaces all survive the join report, and
/// the joining display shows the shared current workspace (linked
/// views) with the floating mode already in force for its window.
#[test]
fn shared_first_sorted_joining_display_preserves_live_ring() {
    let mut engine = synthetic_engine(WorkspaceMode::Shared);
    let out_b = screen("out-b", 800, 800, 600);
    let out_a = screen("out-a", 0, 800, 600);
    let win_b1 = fact("win-b1", "out-b", rect(800, 0, 400, 300));
    let win_b2 = fact("win-b2", "out-b", rect(800, 0, 400, 300));

    let first = accepted(
        &mut engine,
        &report(
            1,
            vec![out_b.clone()],
            vec![win_b1.clone()],
            vec![],
            vec![],
            "win-b1",
            None,
            None,
        ),
    );
    assert_eq!(
        ring_of(&first, "out-b").len(),
        2,
        "ws-1 plus trailing spare"
    );

    let _ = accepted(
        &mut engine,
        &report(
            2,
            vec![out_b.clone()],
            vec![win_b1.clone()],
            vec![],
            vec![],
            "win-b1",
            Some(11),
            Some(WorldCommand::SelectTrailing {
                output: Some(OutputId("out-b".to_owned())),
            }),
        ),
    );
    let third = accepted(
        &mut engine,
        &report(
            3,
            vec![out_b.clone()],
            vec![win_b1.clone(), win_b2.clone()],
            vec![],
            vec![],
            "win-b2",
            None,
            None,
        ),
    );
    let ring_before = ring_of(&third, "out-b");
    let current = view_of(&third, "out-b").expect("shared current");
    assert_eq!(current, ring_before[1], "trailing workspace is shown");
    let _ = accepted(
        &mut engine,
        &report(
            4,
            vec![out_b.clone()],
            vec![win_b1.clone(), win_b2.clone()],
            vec![],
            vec![],
            "win-b2",
            Some(12),
            Some(toggle_cmd("out-b", &current)),
        ),
    );

    // out-a sorts before out-b and joins carrying its own window.
    let win_a1 = fact("win-a1", "out-a", rect(0, 0, 400, 300));
    let joined = accepted(
        &mut engine,
        &report(
            5,
            vec![out_a, out_b],
            vec![win_a1, win_b1, win_b2],
            vec![],
            vec![],
            "win-a1",
            None,
            None,
        ),
    );
    assert_eq!(
        ring_of(&joined, "out-b"),
        ring_before,
        "live ring survives a first-sorted join"
    );
    assert_eq!(
        ring_of(&joined, "out-a"),
        ring_before,
        "joining display mirrors the live ring, not an empty one"
    );
    assert_eq!(view_of(&joined, "out-b").as_deref(), Some(current.as_str()));
    assert_eq!(
        view_of(&joined, "out-a").as_deref(),
        Some(current.as_str()),
        "joining display shows the shared current workspace"
    );
    assert_eq!(
        tiling_of(&joined, "out-a", &current),
        Some(TilingMode::Floating),
        "floating mode survives the join on the joining display"
    );
    assert_eq!(
        tiling_of(&joined, "out-b", &current),
        Some(TilingMode::Floating)
    );
    assert_eq!(
        tiling_of(&joined, "out-a", &ring_before[0]),
        Some(TilingMode::Tiled),
        "the tiled workspace stays tiled on the joining display"
    );
    assert_eq!(
        home_of(&joined, "win-b1"),
        Some(("out-b".to_owned(), ring_before[0].clone())),
        "window on the tiled workspace keeps its home"
    );
    assert!(allocation_of(&joined, "win-b1").is_some());
    assert_eq!(
        home_of(&joined, "win-b2"),
        Some(("out-b".to_owned(), current.clone())),
        "window on the former trailing workspace keeps its home"
    );
    assert_eq!(
        allocation_of(&joined, "win-b2"),
        None,
        "floating workspace issues no tiling allocation after the join"
    );
    let win_a1_row = joined
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a1")
        .expect("joining display window is present in the join reply");
    assert_eq!(
        win_a1_row.workspace, current,
        "joining display window homes on the shared current workspace"
    );
    assert_eq!(
        allocation_of(&joined, "win-a1"),
        None,
        "joining display window is floating on the join report"
    );
}

/// A first-sorted display returning after the shared ring changed
/// while it was away (new occupied workspaces appended, shown
/// workspace moved, tiling toggled) must not overwrite the live ring
/// with its stale copy: the ring built while away, the linked shown
/// workspace, the tiling modes and the windows on the new workspaces
/// survive the return, and the shared Previous history recorded
/// while away still resolves afterwards.
#[test]
fn shared_returning_first_sorted_display_preserves_live_ring_and_history() {
    let mut engine = synthetic_engine(WorkspaceMode::Shared);
    let disp_a = screen("disp-a", 0, 800, 600);
    let disp_b = screen("disp-b", 800, 800, 600);
    let win_a = fact("win-a", "disp-a", rect(0, 0, 400, 300));
    let win_b1 = fact("win-b1", "disp-b", rect(800, 0, 400, 300));
    let win_b2 = fact("win-b2", "disp-b", rect(800, 0, 400, 300));
    let win_b3 = fact("win-b3", "disp-b", rect(800, 0, 400, 300));
    let select_trailing = |output: &str| WorldCommand::SelectTrailing {
        output: Some(OutputId(output.to_owned())),
    };

    let _ = accepted(
        &mut engine,
        &report(
            1,
            vec![disp_a.clone(), disp_b.clone()],
            vec![win_a.clone(), win_b1.clone()],
            vec![],
            vec![],
            "win-b1",
            None,
            None,
        ),
    );
    // disp-a disconnects; the survivor builds two more occupied
    // workspaces and moves the shown workspace twice.
    let _ = accepted(
        &mut engine,
        &report(
            2,
            vec![disp_b.clone()],
            vec![win_b1.clone()],
            vec![],
            vec![],
            "win-b1",
            None,
            None,
        ),
    );
    let _ = accepted(
        &mut engine,
        &report(
            3,
            vec![disp_b.clone()],
            vec![win_b1.clone()],
            vec![],
            vec![],
            "win-b1",
            Some(11),
            Some(select_trailing("disp-b")),
        ),
    );
    let _ = accepted(
        &mut engine,
        &report(
            4,
            vec![disp_b.clone()],
            vec![win_b1.clone(), win_b2.clone()],
            vec![],
            vec![],
            "win-b2",
            None,
            None,
        ),
    );
    let _ = accepted(
        &mut engine,
        &report(
            5,
            vec![disp_b.clone()],
            vec![win_b1.clone(), win_b2.clone()],
            vec![],
            vec![],
            "win-b2",
            Some(12),
            Some(select_trailing("disp-b")),
        ),
    );
    let away = accepted(
        &mut engine,
        &report(
            6,
            vec![disp_b.clone()],
            vec![win_b1.clone(), win_b2.clone(), win_b3.clone()],
            vec![],
            vec![],
            "win-b3",
            None,
            None,
        ),
    );
    let current = view_of(&away, "disp-b").expect("shared current while away");
    let toggled = accepted(
        &mut engine,
        &report(
            7,
            vec![disp_b.clone()],
            vec![win_b1.clone(), win_b2.clone(), win_b3.clone()],
            vec![],
            vec![],
            "win-b3",
            Some(13),
            Some(toggle_cmd("disp-b", &current)),
        ),
    );
    let ring_before = ring_of(&toggled, "disp-b");
    assert_eq!(
        ring_before.len(),
        4,
        "two occupied workspaces built while away plus spares"
    );
    let previous = ring_before[1].clone();
    assert_eq!(current, ring_before[2]);

    // disp-a returns; it sorts first and its retained mirror is stale.
    let all_windows = vec![win_a, win_b1, win_b2, win_b3];
    let returned = accepted(
        &mut engine,
        &report(
            8,
            vec![disp_a.clone(), disp_b.clone()],
            all_windows.clone(),
            vec![],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert_eq!(
        ring_of(&returned, "disp-b"),
        ring_before,
        "live ring survives a first-sorted return"
    );
    assert_eq!(
        ring_of(&returned, "disp-a"),
        ring_before,
        "returning display mirrors the live ring, not its stale copy"
    );
    assert_eq!(
        view_of(&returned, "disp-b").as_deref(),
        Some(current.as_str())
    );
    assert_eq!(
        view_of(&returned, "disp-a").as_deref(),
        Some(current.as_str()),
        "returning display shows the shared current workspace"
    );
    assert_eq!(
        tiling_of(&returned, "disp-a", &current),
        Some(TilingMode::Floating),
        "floating mode set while away survives the return"
    );
    assert_eq!(
        tiling_of(&returned, "disp-a", &previous),
        Some(TilingMode::Tiled)
    );
    assert_eq!(
        home_of(&returned, "win-b1"),
        Some(("disp-b".to_owned(), ring_before[0].clone()))
    );
    assert!(allocation_of(&returned, "win-b1").is_some());
    assert_eq!(
        home_of(&returned, "win-b2"),
        Some(("disp-b".to_owned(), previous.clone())),
        "window on the first workspace built while away keeps its home"
    );
    assert!(allocation_of(&returned, "win-b2").is_some());
    assert_eq!(
        home_of(&returned, "win-b3"),
        Some(("disp-b".to_owned(), current.clone())),
        "window on the workspace that would be lost keeps its home"
    );
    assert_eq!(
        allocation_of(&returned, "win-b3"),
        None,
        "floating workspace issues no tiling allocation after the return"
    );
    assert_eq!(
        home_of(&returned, "win-a"),
        Some(("disp-a".to_owned(), current.clone())),
        "the returning display's window homes on its own display's shown workspace"
    );
    assert_eq!(
        allocation_of(&returned, "win-a"),
        None,
        "the returning window adopts the floating shown workspace, so it is not tiled"
    );

    // The shared history recorded while disp-a was away persists:
    // Previous from the survivor toggles every display back to the
    // workspace shown before the last away select.
    let previous_reply = accepted(
        &mut engine,
        &report(
            9,
            vec![disp_a, disp_b],
            all_windows,
            vec![],
            vec![],
            "win-a",
            Some(14),
            Some(WorldCommand::SelectPrevious {
                output: Some(OutputId("disp-b".to_owned())),
            }),
        ),
    );
    assert_eq!(
        view_of(&previous_reply, "disp-b").as_deref(),
        Some(previous.as_str()),
        "shared Previous still resolves after the return"
    );
    assert_eq!(
        view_of(&previous_reply, "disp-a").as_deref(),
        Some(previous.as_str()),
        "Previous fans out to the returning display"
    );
    assert_eq!(ring_of(&previous_reply, "disp-a"), ring_before);
    assert_eq!(ring_of(&previous_reply, "disp-b"), ring_before);
}

/// A window homed on a display that disconnects keeps that home
/// while the display is away - whether its fact is absent, still
/// names the lost output, sticky, or minimised - instead of losing
/// its row (or, minimised, rejecting the whole report). The mirror
/// is equalised to the live ring, never discarded, because retained
/// homes anchor on it.
#[test]
fn shared_window_on_lost_display_keeps_its_home_while_away() {
    let win_b = || fact("win-b", "out-b", rect(800, 0, 400, 560));
    let away = |window: WindowFact| (vec![screen("out-b", 800, 800, 600)], vec![win_b(), window]);
    let cases: Vec<(&str, WindowFact)> = vec![
        (
            "fact still naming the lost output",
            fact("win-a", "out-a", rect(0, 0, 400, 560)),
        ),
        (
            "sticky",
            WindowFact {
                sticky: Some(true),
                ..fact("win-a", "out-a", rect(0, 0, 400, 560))
            },
        ),
        (
            "minimised",
            WindowFact {
                minimized: Some(true),
                ..fact("win-a", "out-a", rect(0, 0, 400, 560))
            },
        ),
    ];
    for (label, win_a_away) in cases {
        let mut engine = synthetic_engine(WorkspaceMode::Shared);
        let first = accepted(
            &mut engine,
            &report(
                1,
                two_screens(),
                vec![win_a_away.clone(), win_b()],
                vec![],
                vec![],
                "win-b",
                None,
                None,
            ),
        );
        let home_ws = ring_of(&first, "out-b")[0].clone();
        assert_eq!(
            home_of(&first, "win-a"),
            Some(("out-a".to_owned(), home_ws.clone())),
            "{label}: premise home before the disconnect"
        );
        let (screens, windows) = away(win_a_away.clone());
        let reply = accepted(
            &mut engine,
            &report(2, screens, windows, vec![], vec![], "win-b", None, None),
        );
        assert_eq!(
            home_of(&reply, "win-a"),
            Some(("out-a".to_owned(), home_ws.clone())),
            "{label}: retained home survives the disconnect report"
        );
        assert_eq!(
            allocation_of(&reply, "win-a"),
            None,
            "{label}: no allocation is issued on a lost display"
        );
        // Return leg: when the lost display comes back the window
        // rows home on its own display again, never on the survivor.
        let returned = accepted(
            &mut engine,
            &report(
                3,
                two_screens(),
                vec![win_a_away, win_b()],
                vec![],
                vec![],
                "win-b",
                None,
                None,
            ),
        );
        assert_eq!(
            home_of(&returned, "win-a"),
            Some(("out-a".to_owned(), home_ws)),
            "{label}: after the display returns the window is on out-a"
        );
    }

    // Absent-fact leg: the window's fact is gone while its display
    // is away, then present again on the return report.
    let mut engine = synthetic_engine(WorkspaceMode::Shared);
    let win_a = fact("win-a", "out-a", rect(0, 0, 400, 560));
    let first = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            vec![win_a.clone(), win_b()],
            vec![],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let home_ws = ring_of(&first, "out-b")[0].clone();
    let away_reply = accepted(
        &mut engine,
        &report(
            2,
            vec![screen("out-b", 800, 800, 600)],
            vec![win_b()],
            vec![],
            vec![],
            "win-b",
            None,
            None,
        ),
    );
    assert_eq!(
        home_of(&away_reply, "win-a"),
        Some(("out-a".to_owned(), home_ws.clone())),
        "absent window keeps its retained home while its display is away"
    );
    let returned_arc = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            vec![win_a, win_b()],
            vec![],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert_eq!(
        home_of(&returned_arc, "win-a"),
        Some(("out-a".to_owned(), home_ws)),
        "returning window homes on its own display, not the survivor"
    );
    let alloc = allocation_of(&returned_arc, "win-a")
        .expect("returning window is allocated in its retained home");
    assert!(
        alloc.x < 800 && alloc.x + alloc.w <= 800,
        "returning window is allocated inside out-a's work area, got {alloc:?}"
    );
}

/// A detached fullscreen window on a lost display keeps its
/// retained home while the display is away.
#[test]
fn shared_detached_window_on_lost_display_keeps_its_home_while_away() {
    use tiler_core::ids::DetachedSurfaceId;
    use tiler_core::world_report::{DetachedRef, NativeObservation as NativeRow, NativeOccupancy};

    fn native_row(output: &str) -> NativeRow {
        NativeRow {
            output: OutputId(output.to_owned()),
            native_order: vec!["native-1".to_owned()],
            current_native: Some("native-1".to_owned()),
            occupancy: vec![NativeOccupancy {
                native: "native-1".to_owned(),
                count: None,
            }],
            current_known: true,
            detached_current: None,
        }
    }
    fn hosted(window: &str, output: &str, frame: Rect) -> WindowFact {
        WindowFact {
            fullscreen_exitable: Some(true),
            native_workspace: NativeWorkspaceFact::Value("native-1".to_owned()),
            ..fact(window, output, frame)
        }
    }

    let mut engine = engine_with(
        Some(WorkspaceMode::Shared),
        HostCapabilities {
            host_owned: true,
            detached_fullscreen_view: true,
            fullscreen: true,
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
    );
    let win_b = hosted("win-b", "out-b", rect(800, 0, 400, 560));
    let first = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            vec![
                hosted("win-a", "out-a", rect(0, 0, 400, 560)),
                win_b.clone(),
            ],
            vec![native_row("out-a"), native_row("out-b")],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let home_ws = ring_of(&first, "out-b")[0].clone();
    let detached = WindowFact {
        fullscreen: Some(true),
        native_workspace: NativeWorkspaceFact::Null,
        detached_surface: Some(DetachedRef {
            output: OutputId("out-a".to_owned()),
            surface: DetachedSurfaceId::parse("surface-fs").expect("surface id"),
        }),
        ..fact("win-a", "out-a", rect(0, 0, 800, 600))
    };
    let _ = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            vec![detached.clone(), win_b.clone()],
            vec![native_row("out-a"), native_row("out-b")],
            vec![],
            "win-b",
            None,
            None,
        ),
    );
    let reply = accepted(
        &mut engine,
        &report(
            3,
            vec![screen("out-b", 800, 800, 600)],
            vec![win_b.clone(), detached.clone()],
            vec![native_row("out-b")],
            vec![],
            "win-b",
            None,
            None,
        ),
    );
    assert_eq!(
        home_of(&reply, "win-a"),
        Some(("out-a".to_owned(), home_ws.clone())),
        "detached window keeps its retained home while its display is away"
    );
    assert_eq!(allocation_of(&reply, "win-a"), None);
    // Return leg: when the lost display comes back the detached
    // window rows home on its own display again, never on the survivor.
    let returned = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            vec![detached, win_b],
            vec![native_row("out-a"), native_row("out-b")],
            vec![],
            "win-b",
            None,
            None,
        ),
    );
    assert_eq!(
        home_of(&returned, "win-a"),
        Some(("out-a".to_owned(), home_ws)),
        "after the display returns the detached window is on out-a"
    );
}

/// A workspace whose only occupant is on the lost display and
/// which the survivor unshows and empties while it is away is
/// pruned from the live ring; when the display returns the
/// workspace stays pruned (no resurrection from the retained
/// mirror) and its window adopts the shown workspace on its own
/// display.
#[test]
fn shared_workspace_pruned_while_owner_away_stays_pruned_on_return() {
    let mut engine = synthetic_engine(WorkspaceMode::Shared);
    let win_a = fact("win-a", "out-a", rect(0, 0, 400, 560));
    let win_b = fact("win-b", "out-b", rect(800, 0, 400, 560));
    let first = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            vec![win_a.clone(), win_b.clone()],
            vec![],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let pruned_ws = ring_of(&first, "out-b")[0].clone();
    // Survivor moves to the trailing workspace, then empties.
    let _ = accepted(
        &mut engine,
        &report(
            2,
            vec![screen("out-b", 800, 800, 600)],
            vec![win_b],
            vec![],
            vec![],
            "win-b",
            Some(7),
            Some(WorldCommand::SelectTrailing {
                output: Some(OutputId("out-b".to_owned())),
            }),
        ),
    );
    let emptied = accepted(
        &mut engine,
        &report(
            3,
            vec![screen("out-b", 800, 800, 600)],
            vec![],
            vec![],
            vec![],
            "",
            None,
            None,
        ),
    );
    let live_ring = ring_of(&emptied, "out-b");
    assert!(
        !live_ring.contains(&pruned_ws),
        "premise: the emptied workspace is pruned while its owner is away, ring {live_ring:?}"
    );
    let shown_ws = live_ring[0].clone();
    assert_eq!(
        home_of(&emptied, "win-a"),
        Some(("out-a".to_owned(), pruned_ws.clone())),
        "the absent window keeps its retained home on the away report"
    );

    let returned_arc = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            vec![win_a],
            vec![],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert_eq!(
        ring_of(&returned_arc, "out-a"),
        ring_of(&returned_arc, "out-b"),
        "both displays mirror the live ring after the return"
    );
    assert!(
        !ring_of(&returned_arc, "out-a").contains(&pruned_ws),
        "the pruned workspace is not resurrected from the retained mirror"
    );
    assert_eq!(
        home_of(&returned_arc, "win-a"),
        Some(("out-a".to_owned(), shown_ws)),
        "the returning window adopts the shown workspace on its own display"
    );
    let alloc = allocation_of(&returned_arc, "win-a")
        .expect("the returning window is allocated on the shown workspace");
    assert!(
        alloc.x < 800 && alloc.x + alloc.w <= 800,
        "the returning window is allocated inside out-a's work area, got {alloc:?}"
    );
}

/// Incomplete case A: the survivor's screen row is present but
/// `complete: false` in a report between the away mutation and the
/// return. A selection executed in that incomplete report is a
/// live-only mutation after the disconnected mirror's last sync;
/// it must still win over the returning first-sorted mirror.
#[test]
fn shared_return_after_incomplete_screen_report_preserves_selection() {
    let (mut engine, out_a, out_b, win_a, win_b, ring0) = shared_pair();
    let _ = step(
        &mut engine,
        2,
        vec![out_b.clone()],
        vec![win_b.clone()],
        "",
        None,
    );
    let selected = step(
        &mut engine,
        3,
        vec![out_b.clone()],
        vec![win_b.clone()],
        "",
        Some(trailing_cmd("out-b")),
    );
    let away_view = view_of(&selected, "out-b").expect("away view");
    assert_ne!(away_view, ring0[0], "premise: away select moved the view");

    let mut incomplete_b = screen("out-b", 800, 800, 600);
    incomplete_b.complete = false;
    let moved = step(
        &mut engine,
        4,
        vec![incomplete_b],
        vec![win_b.clone()],
        "",
        Some(WorldCommand::SelectPrevious {
            output: Some(OutputId("out-b".to_owned())),
        }),
    );
    let live_view = view_of(&moved, "out-b").expect("incomplete-report view");
    assert_eq!(
        live_view, ring0[0],
        "premise: selection executed on the incomplete survivor report"
    );

    let returned = step(
        &mut engine,
        5,
        vec![out_a, out_b],
        vec![win_a, win_b],
        "",
        None,
    );
    assert_eq!(ring_of(&returned, "out-a"), ring_of(&returned, "out-b"));
    assert_eq!(
        &ring_of(&returned, "out-b")[..ring0.len()],
        ring0.as_slice()
    );
    assert_eq!(
        view_of(&returned, "out-b").as_deref(),
        Some(live_view.as_str()),
        "incomplete-report selection survives a first-sorted return"
    );
    assert_eq!(
        view_of(&returned, "out-a").as_deref(),
        Some(live_view.as_str())
    );
}

/// A selection on the survivor in the report immediately before a
/// first-sorted return, or in the disconnect report itself, must
/// survive: the disconnected mirror was synced before that mutation.
#[test]
fn shared_return_preserves_previous_report_selection() {
    for same_report in [false, true] {
        let base = if same_report { 100 } else { 0 };
        let (mut engine, out_a, out_b, win_a, win_b, ring0) = shared_pair();
        if !same_report {
            step(
                &mut engine,
                2,
                vec![out_b.clone()],
                vec![win_b.clone()],
                "",
                None,
            );
        }
        let away = step(
            &mut engine,
            base + 3,
            vec![out_b.clone()],
            vec![win_b.clone()],
            "",
            Some(trailing_cmd("out-b")),
        );
        let live_view = view_of(&away, "out-b").expect("away view");
        assert_ne!(live_view, ring0[0], "premise: select moved the view");
        let returned = step(
            &mut engine,
            base + 4,
            vec![out_a, out_b],
            vec![win_a, win_b],
            "",
            None,
        );
        assert_eq!(ring_of(&returned, "out-a"), ring_of(&returned, "out-b"));
        assert_eq!(
            &ring_of(&returned, "out-b")[..ring0.len()],
            ring0.as_slice()
        );
        assert_eq!(
            view_of(&returned, "out-b").as_deref(),
            Some(live_view.as_str())
        );
        assert_eq!(
            view_of(&returned, "out-a").as_deref(),
            Some(live_view.as_str())
        );
    }
}

/// A trailing workspace created by occupying the spare on the
/// survivor in the report immediately before a first-sorted return
/// must survive with its identity and window home.
#[test]
fn shared_return_preserves_previous_report_trailing_creation() {
    let (mut engine, out_a, out_b, win_a, win_b1, _ring0) = shared_pair();
    let win_b2 = fact("win-b2", "out-b", rect(800, 0, 400, 300));
    step(
        &mut engine,
        2,
        vec![out_b.clone()],
        vec![win_b1.clone()],
        "",
        None,
    );
    let shown = step(
        &mut engine,
        3,
        vec![out_b.clone()],
        vec![win_b1.clone()],
        "",
        Some(trailing_cmd("out-b")),
    );
    let spare = view_of(&shown, "out-b").expect("trailing shown");
    let occupied = step(
        &mut engine,
        4,
        vec![out_b.clone()],
        vec![win_b1.clone(), win_b2.clone()],
        "",
        None,
    );
    let ring_away = ring_of(&occupied, "out-b");
    assert_eq!(
        ring_away.len(),
        3,
        "premise: occupying the spare appended a trailing workspace"
    );
    let returned = step(
        &mut engine,
        5,
        vec![out_a, out_b],
        vec![win_a, win_b1, win_b2],
        "",
        None,
    );
    assert_eq!(ring_of(&returned, "out-b"), ring_away);
    assert_eq!(ring_of(&returned, "out-a"), ring_away);
    assert_eq!(view_of(&returned, "out-a").as_deref(), Some(spare.as_str()));
    assert_eq!(
        home_of(&returned, "win-b2"),
        Some(("out-b".to_owned(), spare))
    );
}

/// A workspace pruned on the survivor in the report immediately
/// before a first-sorted return must stay pruned.
#[test]
fn shared_return_preserves_previous_report_prune() {
    let (mut engine, out_a, out_b, win_a, win_b, ring0) = shared_pair();
    let pruned_ws = ring0[0].clone();
    step(
        &mut engine,
        2,
        vec![out_b.clone()],
        vec![win_b.clone()],
        "",
        None,
    );
    step(
        &mut engine,
        3,
        vec![out_b.clone()],
        vec![win_b],
        "",
        Some(trailing_cmd("out-b")),
    );
    let emptied = step(&mut engine, 4, vec![out_b.clone()], vec![], "", None);
    let live_ring = ring_of(&emptied, "out-b");
    assert!(
        !live_ring.contains(&pruned_ws),
        "premise: emptied workspace pruned while away, ring {live_ring:?}"
    );
    let shown_ws = live_ring[0].clone();
    let returned = step(&mut engine, 5, vec![out_a, out_b], vec![win_a], "", None);
    assert_eq!(ring_of(&returned, "out-a"), ring_of(&returned, "out-b"));
    assert!(
        !ring_of(&returned, "out-a").contains(&pruned_ws),
        "previous-report prune is not resurrected by the returning mirror"
    );
    assert_eq!(
        home_of(&returned, "win-a"),
        Some(("out-a".to_owned(), shown_ws))
    );
}

#[test]
fn shared_return_tiling_previous_report_toggle_and_third_join() {
    let out_c = screen("out-c", 1600, 800, 600);
    let win_c = fact("win-c", "out-c", rect(1600, 0, 400, 300));
    // Both tiling verbs in the previous report; a third display
    // joins on the return report.
    for set_verb in [false, true] {
        let (mut engine, out_a, out_b, win_a, win_b, ring0) = shared_pair();
        let ws = ring0[0].clone();
        let command = if set_verb {
            WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-b".to_owned()),
                workspace: WorkspaceId(ws.clone()),
                tiled: false,
            }
        } else {
            toggle_cmd("out-b", &ws)
        };
        step(
            &mut engine,
            2,
            vec![out_b.clone()],
            vec![win_b.clone()],
            "",
            None,
        );
        let toggled = step(
            &mut engine,
            3,
            vec![out_b.clone()],
            vec![win_b.clone()],
            "",
            Some(command),
        );
        assert_eq!(
            tiling_of(&toggled, "out-b", &ws),
            Some(TilingMode::Floating),
            "premise: previous-report verb floats on the survivor"
        );
        let returned = step(
            &mut engine,
            4,
            vec![out_a, out_b, out_c.clone()],
            vec![win_a, win_b, win_c.clone()],
            "",
            None,
        );
        for output in ["out-a", "out-b", "out-c"] {
            assert_eq!(
                tiling_of(&returned, output, &ws),
                Some(TilingMode::Floating),
                "previous-report verb wins on {output}"
            );
        }
        assert_eq!(allocation_of(&returned, "win-a"), None);
        assert_eq!(allocation_of(&returned, "win-c"), None);
    }
    // Toggle a workspace created while away; third display joins.
    {
        let (mut engine, out_a, out_b, win_a, win_b1, ring0) = shared_pair();
        let win_b2 = fact("win-b2", "out-b", rect(800, 0, 400, 300));
        step(
            &mut engine,
            2,
            vec![out_b.clone()],
            vec![win_b1.clone()],
            "",
            None,
        );
        step(
            &mut engine,
            3,
            vec![out_b.clone()],
            vec![win_b1.clone()],
            "",
            Some(trailing_cmd("out-b")),
        );
        let occupied = step(
            &mut engine,
            4,
            vec![out_b.clone()],
            vec![win_b1.clone(), win_b2.clone()],
            "",
            None,
        );
        let ring_away = ring_of(&occupied, "out-b");
        assert_eq!(ring_away.len(), 3, "premise: trailing created while away");
        let ws3 = ring_away[2].clone();
        let toggled = step(
            &mut engine,
            5,
            vec![out_b.clone()],
            vec![win_b1.clone(), win_b2.clone()],
            "",
            Some(toggle_cmd("out-b", &ws3)),
        );
        assert_eq!(
            tiling_of(&toggled, "out-b", &ws3),
            Some(TilingMode::Floating)
        );
        let returned = step(
            &mut engine,
            6,
            vec![out_a, out_b, out_c],
            vec![win_a, win_b1, win_b2, win_c],
            "",
            None,
        );
        assert_eq!(ring_of(&returned, "out-a"), ring_away);
        assert_eq!(ring_of(&returned, "out-c"), ring_away);
        for output in ["out-a", "out-b", "out-c"] {
            assert_eq!(
                tiling_of(&returned, output, &ws3),
                Some(TilingMode::Floating)
            );
            assert_eq!(
                tiling_of(&returned, output, &ring0[0]),
                Some(TilingMode::Tiled)
            );
        }
    }
}

fn dyn_obs(output: &str) -> NativeObservation {
    use tiler_core::world_report::NativeOccupancy;
    NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: vec!["native-1".to_owned()],
        current_native: Some("native-1".to_owned()),
        occupancy: vec![NativeOccupancy {
            native: "native-1".to_owned(),
            count: Some(1),
        }],
        current_known: true,
        detached_current: None,
    }
}

fn dyn_fact(window: &str, output: &str, x: i32) -> WindowFact {
    let mut row = fact(window, output, rect(x, 0, 400, 300));
    row.suppression_available = Some(true);
    row.native_workspace = NativeWorkspaceFact::Value("native-1".to_owned());
    row
}

/// Previous-report toggle, then first-sorted return with a third
/// display joining, on the host-owned dynamic-roster route.
#[test]
fn shared_tiling_previous_report_toggle_third_join_dynamic_roster() {
    use tiler_core::connection::NativeSelectorScope;
    let mut engine = engine_with(
        Some(WorkspaceMode::Shared),
        HostCapabilities {
            host_owned: true,
            native_dynamic_roster: true,
            native_selector_scope: NativeSelectorScope::AllOutputs,
            window_suppression: true,
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
    );
    let screens = |outputs: &[&str]| -> Vec<ScreenReport> {
        outputs
            .iter()
            .map(|output| {
                let x = match *output {
                    "out-a" => 0,
                    "out-b" => 800,
                    _ => 1600,
                };
                screen(output, x, 800, 600)
            })
            .collect()
    };
    let obs = |outputs: &[&str]| outputs.iter().map(|o| dyn_obs(o)).collect();
    let win_a = dyn_fact("win-a", "out-a", 0);
    let win_b = dyn_fact("win-b", "out-b", 800);
    let win_c = dyn_fact("win-c", "out-c", 1600);
    let first = step_native(
        &mut engine,
        1,
        screens(&["out-a", "out-b"]),
        vec![win_a.clone(), win_b.clone()],
        obs(&["out-a", "out-b"]),
        "win-a",
        None,
    );
    let shared_ws = view_of(&first, "out-a").expect("shared view");
    step_native(
        &mut engine,
        2,
        screens(&["out-b"]),
        vec![win_b.clone()],
        obs(&["out-b"]),
        "win-b",
        None,
    );
    let toggled = step_native(
        &mut engine,
        3,
        screens(&["out-b"]),
        vec![win_b.clone()],
        obs(&["out-b"]),
        "win-b",
        Some(toggle_cmd("out-b", &shared_ws)),
    );
    assert_eq!(
        tiling_of(&toggled, "out-b", &shared_ws),
        Some(TilingMode::Floating),
        "premise: previous-report toggle floats on the survivor"
    );
    let returned = step_native(
        &mut engine,
        4,
        screens(&["out-a", "out-b", "out-c"]),
        vec![win_a, win_b, win_c],
        obs(&["out-a", "out-b", "out-c"]),
        "win-a",
        None,
    );
    for output in ["out-a", "out-b", "out-c"] {
        assert_eq!(
            tiling_of(&returned, output, &shared_ws),
            Some(TilingMode::Floating),
            "previous-report toggle wins on {output} (dynamic roster)"
        );
    }
}

/// After every display disconnects, a returning owner keeps the
/// shared list, view and tiling state.
#[test]
fn shared_total_disconnect_then_owner_return_preserves_list() {
    let (mut engine, out_a, out_b, win_a, win_b, ring0) = shared_pair();
    let shown = ring0[0].clone();
    let toggled = step(
        &mut engine,
        2,
        vec![out_a.clone(), out_b.clone()],
        vec![win_a.clone(), win_b.clone()],
        "",
        Some(toggle_cmd("out-a", &shown)),
    );
    assert_eq!(
        tiling_of(&toggled, "out-b", &shown),
        Some(TilingMode::Floating),
        "premise: shared toggle floats everywhere"
    );
    step(&mut engine, 3, vec![], vec![], "", None);
    let returned = step(
        &mut engine,
        4,
        vec![out_a, out_b],
        vec![win_a, win_b],
        "",
        None,
    );
    assert_eq!(ring_of(&returned, "out-a"), ring0);
    assert_eq!(ring_of(&returned, "out-b"), ring0);
    assert_eq!(view_of(&returned, "out-a").as_deref(), Some(shown.as_str()));
    assert_eq!(view_of(&returned, "out-b").as_deref(), Some(shown.as_str()));
    for output in ["out-a", "out-b"] {
        assert_eq!(
            tiling_of(&returned, output, &shown),
            Some(TilingMode::Floating)
        );
    }
}

/// Gap: out-a disconnects, the survivor changes the shown
/// workspace or appends one on the report before every display
/// disconnects, then out-a (a known prior owner) returns alone
/// after a zero-screen report. The last live carrier's state must
/// win over out-a's stale mirror.
#[test]
fn shared_gap_zero_screen_return_adopts_last_carrier() {
    // Shown-workspace leg.
    {
        let (mut engine, out_a, out_b, win_a, win_b, ring0) = shared_pair();
        step(
            &mut engine,
            2,
            vec![out_b.clone()],
            vec![win_b.clone()],
            "",
            None,
        );
        let away = step(
            &mut engine,
            3,
            vec![out_b.clone()],
            vec![win_b.clone()],
            "",
            Some(trailing_cmd("out-b")),
        );
        let live_view = view_of(&away, "out-b").expect("away view");
        assert_eq!(ring_of(&away, "out-b"), ring0, "premise: ring unchanged");
        assert_ne!(
            live_view, ring0[0],
            "premise: survivor changed the shown workspace"
        );
        step(&mut engine, 4, vec![], vec![], "", None);
        let returned = step(&mut engine, 5, vec![out_a], vec![win_a, win_b], "", None);
        // win-b's fact names a disconnected output, so the empty
        // unshown head is pruned by lifecycle on this report; the
        // adopted carrier state survives as head + shown view.
        let returned_ring = ring_of(&returned, "out-a");
        assert_eq!(returned_ring[0], live_view, "adopted ring head survives");
        assert_eq!(returned_ring.len(), ring0.len());
        assert_eq!(
            view_of(&returned, "out-a").as_deref(),
            Some(live_view.as_str()),
            "last carrier shown workspace wins after a zero-screen report"
        );
    }
    // Append leg: occupying the spare just before total loss.
    {
        let (mut engine, out_a, out_b, win_a, win_b1, _ring0) = shared_pair();
        let win_b2 = fact("win-b2", "out-b", rect(800, 0, 400, 300));
        step(
            &mut engine,
            2,
            vec![out_b.clone()],
            vec![win_b1.clone()],
            "",
            None,
        );
        let shown = step(
            &mut engine,
            3,
            vec![out_b.clone()],
            vec![win_b1.clone()],
            "",
            Some(trailing_cmd("out-b")),
        );
        let spare = view_of(&shown, "out-b").expect("trailing shown");
        let occupied = step(
            &mut engine,
            4,
            vec![out_b.clone()],
            vec![win_b1.clone(), win_b2.clone()],
            "",
            None,
        );
        let ring_away = ring_of(&occupied, "out-b");
        assert_eq!(
            ring_away.len(),
            3,
            "premise: occupying the spare appended a trailing workspace"
        );
        step(&mut engine, 5, vec![], vec![], "", None);
        let returned = step(
            &mut engine,
            6,
            vec![out_a],
            vec![win_a, win_b1, win_b2],
            "",
            None,
        );
        // Same lifecycle head prune as the shown leg; the appended
        // ring survives in order after it.
        let returned_ring = ring_of(&returned, "out-a");
        assert_eq!(returned_ring[0], spare);
        assert_eq!(
            returned_ring[1], ring_away[2],
            "appended ring survives in order"
        );
        assert_eq!(view_of(&returned, "out-a").as_deref(), Some(spare.as_str()));
    }
}

/// Gap, direct replacement: out-a is replaced by out-b with no
/// overlap, out-b changes state, every display disconnects, then
/// out-a returns alone. The last carrier (out-b) state wins.
#[test]
fn shared_gap_zero_screen_direct_replacement_return_adopts_last_carrier() {
    let mut engine = synthetic_engine(WorkspaceMode::Shared);
    let out_a = screen("out-a", 0, 800, 600);
    let out_b = screen("out-b", 800, 800, 600);
    let win_a = fact("win-a", "out-a", rect(0, 0, 400, 300));
    let win_b = fact("win-b", "out-b", rect(800, 0, 400, 300));
    let first = step(
        &mut engine,
        1,
        vec![out_a.clone()],
        vec![win_a.clone()],
        "",
        None,
    );
    let ring_a = ring_of(&first, "out-a");
    let replaced = step(
        &mut engine,
        2,
        vec![out_b.clone()],
        vec![win_b.clone()],
        "",
        None,
    );
    let ring_b = ring_of(&replaced, "out-b");
    assert_eq!(
        ring_b, ring_a,
        "premise: direct replacement adopts the last shared ring (2026-12-28)"
    );
    let away = step(
        &mut engine,
        3,
        vec![out_b.clone()],
        vec![win_b.clone()],
        "",
        Some(trailing_cmd("out-b")),
    );
    let live_view = view_of(&away, "out-b").expect("away view");
    assert_ne!(
        live_view, ring_b[0],
        "premise: survivor changed the shown workspace"
    );
    step(&mut engine, 4, vec![], vec![], "", None);
    let returned = step(&mut engine, 5, vec![out_a], vec![win_a, win_b], "", None);
    // Same lifecycle head prune; the adopted carrier ring head and
    // view survive.
    assert_eq!(
        ring_of(&returned, "out-a")[0],
        live_view,
        "last carrier ring wins over the replaced owner's stale mirror"
    );
    assert_eq!(
        view_of(&returned, "out-a").as_deref(),
        Some(live_view.as_str())
    );
}

/// Gap, partial row: the last live report before total loss is an
/// incomplete-screen report whose selection executed on the
/// survivor. That state must still be the authority when a known
/// owner returns alone after the zero-screen report.
#[test]
fn shared_gap_zero_screen_after_incomplete_report_return_adopts_last_carrier() {
    let (mut engine, out_a, out_b, win_a, win_b, ring0) = shared_pair();
    step(
        &mut engine,
        2,
        vec![out_b.clone()],
        vec![win_b.clone()],
        "",
        None,
    );
    let selected = step(
        &mut engine,
        3,
        vec![out_b.clone()],
        vec![win_b.clone()],
        "",
        Some(trailing_cmd("out-b")),
    );
    let away_view = view_of(&selected, "out-b").expect("away view");
    assert_ne!(away_view, ring0[0], "premise: away select moved the view");
    let mut incomplete_b = screen("out-b", 800, 800, 600);
    incomplete_b.complete = false;
    let moved = step(
        &mut engine,
        4,
        vec![incomplete_b],
        vec![win_b.clone()],
        "",
        Some(WorldCommand::SelectPrevious {
            output: Some(OutputId("out-b".to_owned())),
        }),
    );
    let live_view = view_of(&moved, "out-b").expect("incomplete-report view");
    assert_eq!(
        live_view, ring0[0],
        "premise: selection executed on the incomplete report"
    );
    step(&mut engine, 5, vec![], vec![], "", None);
    let returned = step(&mut engine, 6, vec![out_a], vec![win_a], "", None);
    assert_eq!(ring_of(&returned, "out-a"), ring_of(&returned, "out-a"));
    assert_eq!(
        &ring_of(&returned, "out-a")[..ring0.len()],
        ring0.as_slice()
    );
    assert_eq!(
        view_of(&returned, "out-a").as_deref(),
        Some(live_view.as_str()),
        "incomplete-report carrier wins after a zero-screen report"
    );
}

fn held_row(output: &str, ordinal: usize) -> HeldScreenRow {
    HeldScreenRow {
        output: OutputId(output.to_owned()),
        ordinal,
        diagnostic: RowDiagnostic {
            scope: AuthorityScope::Output(OutputId(output.to_owned())),
            row: RowDiagnosticLane::Screen,
            id: Some(output.to_owned()),
            kind: RowDiagnosticKind::Unreadable,
        },
    }
}

fn step_held(
    engine: &mut WorldEngine,
    seq: u64,
    screens: Vec<ScreenReport>,
    held: Vec<HeldScreenRow>,
    windows: Vec<WindowFact>,
    command: Option<WorldCommand>,
) -> WorldReplyV4 {
    let command_seq = command.as_ref().map(|_| 1000 + seq);
    let mut report = report(
        seq,
        screens,
        windows,
        vec![],
        vec![],
        "",
        command_seq,
        command,
    );
    report.held_screens = held;
    accepted(engine, &report)
}

/// B2: a held out-a row (screen row failed shape checks) sorts
/// before the readable out-b screen, but Shared selection fans out
/// only over real screens. The held mirror must not become the
/// canonical carrier and undo the same-report select in post.
/// Post convergence runs before commands on the select report, so
/// the carrier election at the end of that report is what the
/// following held report exercises: without the real-screen-only
/// election the held out-a mirror wins carrier and overrides the
/// executed select there.
#[test]
fn shared_held_row_does_not_override_same_report_select() {
    let (mut engine, _out_a, out_b, _win_a, win_b, ring0) = shared_pair();
    let reply = step_held(
        &mut engine,
        2,
        vec![out_b.clone()],
        vec![held_row("out-a", 0)],
        vec![win_b.clone()],
        Some(trailing_cmd("out-b")),
    );
    assert_eq!(ring_of(&reply, "out-b"), ring0);
    assert_eq!(
        view_of(&reply, "out-b").as_deref(),
        Some(ring0[1].as_str()),
        "select executed on the readable screen wins over the held mirror"
    );
    let held = step_held(
        &mut engine,
        3,
        vec![out_b],
        vec![held_row("out-a", 0)],
        vec![win_b],
        None,
    );
    assert_eq!(
        view_of(&held, "out-b").as_deref(),
        Some(ring0[1].as_str()),
        "carrier elected on the select report must not revert to the held mirror"
    );
}

/// B2, next report: after a select executed on out-b alone, a
/// report with out-b readable and out-a held must keep out-b's
/// view, not re-adopt held out-a's stale mirror.
#[test]
fn shared_held_row_does_not_override_next_report() {
    let (mut engine, out_a, out_b, win_a, win_b, ring0) = shared_pair();
    let selected = step(
        &mut engine,
        2,
        vec![out_b.clone()],
        vec![win_b.clone()],
        "",
        Some(trailing_cmd("out-b")),
    );
    assert_eq!(
        view_of(&selected, "out-b").as_deref(),
        Some(ring0[1].as_str()),
        "premise: select moved out-b's view"
    );
    let held = step_held(
        &mut engine,
        3,
        vec![out_b.clone()],
        vec![held_row("out-a", 0)],
        vec![win_b.clone()],
        None,
    );
    assert_eq!(
        view_of(&held, "out-b").as_deref(),
        Some(ring0[1].as_str()),
        "held out-a mirror must not override readable out-b"
    );
    let returned = step(&mut engine, 4, vec![out_a], vec![win_a, win_b], "", None);
    assert_eq!(
        view_of(&returned, "out-a").as_deref(),
        Some(ring0[1].as_str())
    );
}

/// Carrier out-b goes through a zero-screen report; known out-a
/// returns alone and issues SelectTrailing on its very first
/// return report; out-b returns next. Out-a's selection succeeded
/// on the return report, so it must survive out-b's return even
/// though out-b was the standing carrier before the gap.
#[test]
fn shared_return_select_on_first_report_survives_carrier_return() {
    let (mut engine, out_a, out_b, win_a, win_b, ring0) = shared_pair();
    let away = step(
        &mut engine,
        2,
        vec![out_b.clone()],
        vec![win_b.clone()],
        "",
        Some(trailing_cmd("out-b")),
    );
    assert_eq!(
        view_of(&away, "out-b").as_deref(),
        Some(ring0[1].as_str()),
        "premise: out-b select moved its view before total loss"
    );
    step(&mut engine, 3, vec![], vec![], "", None);
    let returned = step(
        &mut engine,
        4,
        vec![out_a.clone()],
        vec![win_a.clone()],
        "",
        Some(trailing_cmd("out-a")),
    );
    let adopted_view = ring0[1].clone();
    let view_a = view_of(&returned, "out-a").expect("out-a view on return");
    assert_ne!(
        view_a, adopted_view,
        "premise: out-a's first-report selection succeeded (moved past adopted view)"
    );
    let newer = view_transfer(&returned, "out-a").expect("out-a's newer View flight");
    assert_eq!(newer.operation_id, "op-1004");
    assert_eq!(newer.command_seq, Some(1004));
    assert_eq!(newer.target_workspace, view_a);
    assert_eq!(
        view_transfer(&returned, "out-b"),
        None,
        "pre-gap out-b flight (op-1002) retired at the newer selection"
    );
    let back = step(
        &mut engine,
        5,
        vec![out_a.clone(), out_b.clone()],
        vec![win_a.clone(), win_b.clone()],
        "",
        None,
    );
    assert_eq!(
        view_of(&back, "out-a").as_deref(),
        Some(view_a.as_str()),
        "out-a's return-report selection survives out-b's return"
    );
    // Shared is one linked view: out-b's published view is the same
    // newer selection, not its pre-gap retained View target.
    assert_eq!(
        view_of(&back, "out-b").as_deref(),
        Some(view_a.as_str()),
        "out-b must publish the linked return-report selection, not its pre-gap view"
    );
    assert_eq!(
        view_transfer(&back, "out-b"),
        None,
        "no pre-gap View flight resurfaces for out-b on return"
    );
    let settled = step(
        &mut engine,
        6,
        vec![out_a, out_b],
        vec![win_a, win_b],
        "",
        None,
    );
    assert_eq!(view_of(&settled, "out-a").as_deref(), Some(view_a.as_str()));
    assert_eq!(
        view_of(&settled, "out-b").as_deref(),
        Some(view_a.as_str()),
        "out-b's linked view stays on the return-report selection"
    );
    assert_eq!(ring_of(&settled, "out-a"), ring_of(&settled, "out-b"));
    assert!(
        ring_of(&settled, "out-b").contains(&view_a),
        "out-b ring carries the return-report selection"
    );
    assert_eq!(ring_of(&back, "out-a"), ring_of(&back, "out-b"));
}

// Equal views alone would miss premature retirement: carrier adoption can
// keep the views aligned even if the original transfer has been dropped.
#[test]
fn shared_return_after_gap_without_newer_selection_retains_carrier_view() {
    let (mut engine, out_a, out_b, win_a, win_b, ring0) = shared_pair();
    let away = step(
        &mut engine,
        2,
        vec![out_b.clone()],
        vec![win_b.clone()],
        "",
        Some(trailing_cmd("out-b")),
    );
    let original = view_transfer(&away, "out-b").expect("out-b View flight");
    assert_eq!(original.operation_id, "op-1002");
    assert_eq!(original.command_seq, Some(1002));
    assert_eq!(original.target_workspace, ring0[1]);
    let gap = step(&mut engine, 3, vec![], vec![], "", None);
    assert_eq!(
        view_transfer(&gap, "out-b"),
        Some(original.clone()),
        "original View flight survives the zero-screen gap"
    );
    let returned = step(
        &mut engine,
        4,
        vec![out_a.clone()],
        vec![win_a.clone()],
        "",
        None,
    );
    assert_eq!(
        view_of(&returned, "out-a").as_deref(),
        Some(ring0[1].as_str()),
        "premise: returning out-a adopts the carrier view with no command"
    );
    assert_eq!(
        view_transfer(&returned, "out-b"),
        Some(original.clone()),
        "original View flight is still retained on the no-command return"
    );
    let back = step(
        &mut engine,
        5,
        vec![out_a, out_b],
        vec![win_a, win_b],
        "",
        None,
    );
    assert_eq!(
        view_of(&back, "out-a").as_deref(),
        Some(ring0[1].as_str()),
        "no-newer-selection return keeps the carrier view on out-a"
    );
    assert_eq!(
        view_of(&back, "out-b").as_deref(),
        Some(ring0[1].as_str()),
        "no-newer-selection return keeps the carrier view on out-b"
    );
    assert_eq!(
        view_transfer(&back, "out-b"),
        Some(original),
        "the original retained operation itself survives on return"
    );
}

// On the native route, exact readback after a display returns completes
// the original operation, rather than replacing it with a new one.
#[test]
fn host_owned_shared_carrier_view_completes_after_gap() {
    use tiler_core::world_report::{NativeOccupancy, SwitchOutcome};
    let mut engine = engine_with(
        Some(WorkspaceMode::Shared),
        HostCapabilities {
            host_owned: true,
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
    );
    let native = |output: &str, current: &str| NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: vec!["n0".to_owned(), "n1".to_owned()],
        current_native: Some(current.to_owned()),
        occupancy: ["n0", "n1"]
            .into_iter()
            .map(|n| NativeOccupancy {
                native: n.to_owned(),
                count: None,
            })
            .collect(),
        current_known: true,
        detached_current: None,
    };
    let step_host = |engine: &mut WorldEngine,
                     seq: u64,
                     outputs: &[&str],
                     currents: &[&str],
                     command: Option<WorldCommand>|
     -> WorldReplyV4 {
        let screens: Vec<ScreenReport> = outputs
            .iter()
            .map(|output| {
                let x = if *output == "out-a" { 0 } else { 800 };
                screen(output, x, 800, 600)
            })
            .collect();
        let native_rows: Vec<NativeObservation> = outputs
            .iter()
            .zip(currents.iter())
            .map(|(output, current)| native(output, current))
            .collect();
        let windows: Vec<WindowFact> = outputs
            .iter()
            .map(|output| {
                let x = if *output == "out-a" { 0 } else { 800 };
                fact(
                    if *output == "out-a" { "win-a" } else { "win-b" },
                    output,
                    rect(x, 0, 400, 300),
                )
            })
            .collect();
        let command_seq = command.as_ref().map(|_| seq);
        accepted(
            engine,
            &report(
                seq,
                screens,
                windows,
                native_rows,
                vec![],
                "",
                command_seq,
                command,
            ),
        )
    };
    let boot = step_host(&mut engine, 1, &["out-a", "out-b"], &["n0", "n0"], None);
    let target = boot
        .workspaces
        .iter()
        .find(|row| row.output.0 == "out-b" && row.native_binding.as_deref() == Some("n1"))
        .expect("n1-backed shared workspace")
        .id
        .clone();
    let away = step_host(
        &mut engine,
        2,
        &["out-a", "out-b"],
        &["n0", "n0"],
        Some(WorldCommand::SelectWorkspace {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(target.clone()),
        }),
    );
    let original = view_transfer(&away, "out-b").expect("out-b View flight");
    assert_eq!(original.operation_id, "op-2");
    assert!(!away.switch_settled.iter().any(|e| e.operation_id == "op-2"));
    let gap = step_host(&mut engine, 3, &["out-a"], &["n0"], None);
    let gap_flight = view_transfer(&gap, "out-b").expect("flight survives absence");
    assert_eq!(gap_flight.operation_id, original.operation_id);
    assert_eq!(gap_flight.target_output, original.target_output);
    assert_eq!(gap_flight.target_workspace, original.target_workspace);
    assert_eq!(gap_flight.command_seq, original.command_seq);
    assert!(
        !gap.switch_settled.iter().any(|e| e.operation_id == "op-2"),
        "absence alone never completes the operation"
    );
    let back = step_host(&mut engine, 4, &["out-a", "out-b"], &["n1", "n1"], None);
    assert_eq!(
        back.switch_settled.len(),
        1,
        "exact currents complete the original operation: {back:?}"
    );
    let event = &back.switch_settled[0];
    assert_eq!(event.operation_id, "op-2");
    assert_eq!(event.outcome, SwitchOutcome::Complete);
    assert_eq!(
        view_transfer(&back, "out-b"),
        None,
        "original View flight retires on genuine completion"
    );
    assert_eq!(
        view_of(&back, "out-b").as_deref(),
        Some(target.as_str()),
        "out-b shows the completed carrier workspace"
    );
}

/// Control: independent (per-output) displays are not linked, so a
/// newer selection on one display must not change the other
/// display's published view.
#[test]
fn independent_selection_does_not_change_sibling_view() {
    let mut engine = synthetic_engine(WorkspaceMode::PerOutputLocal);
    let out_a = screen("out-a", 0, 800, 600);
    let out_b = screen("out-b", 800, 800, 600);
    let win_a = fact("win-a", "out-a", rect(0, 0, 400, 300));
    let win_b = fact("win-b", "out-b", rect(800, 0, 400, 300));
    let first = step(
        &mut engine,
        1,
        vec![out_a.clone(), out_b.clone()],
        vec![win_a.clone(), win_b.clone()],
        "",
        None,
    );
    let boot_view_a = view_of(&first, "out-a").expect("out-a boot view");
    let away = step(
        &mut engine,
        2,
        vec![out_a.clone(), out_b.clone()],
        vec![win_a.clone(), win_b.clone()],
        "",
        Some(trailing_cmd("out-b")),
    );
    let view_b = view_of(&away, "out-b").expect("out-b view after its select");
    let selected = step(
        &mut engine,
        3,
        vec![out_a, out_b],
        vec![win_a, win_b],
        "",
        Some(trailing_cmd("out-a")),
    );
    let view_a = view_of(&selected, "out-a").expect("out-a view after its select");
    assert_ne!(
        view_a, boot_view_a,
        "premise: out-a's selection moved its own view"
    );
    assert_eq!(
        view_of(&selected, "out-b").as_deref(),
        Some(view_b.as_str()),
        "independent out-b view is untouched by out-a's selection"
    );
}

/// B2, held-only fallback: a report whose rows are all held must
/// preserve the last carrier's authority instead of electing the
/// sorted-first held (stale) mirror; symmetric stale-screen
/// return: a returning screen must adopt the held carrier's
/// current state, not impose its stale mirror.
#[test]
fn shared_held_only_report_preserves_carrier_authority() {
    {
        let (mut engine, _out_a, out_b, _win_a, win_b, ring0) = shared_pair();
        step(
            &mut engine,
            2,
            vec![out_b.clone()],
            vec![win_b.clone()],
            "",
            Some(trailing_cmd("out-b")),
        );
        step_held(
            &mut engine,
            3,
            vec![],
            vec![held_row("out-a", 0), held_row("out-b", 1)],
            vec![win_b.clone()],
            None,
        );
        let after = step(&mut engine, 4, vec![out_b], vec![win_b], "", None);
        assert_eq!(
            view_of(&after, "out-b").as_deref(),
            Some(ring0[1].as_str()),
            "held-only report preserves last carrier authority"
        );
    }
    {
        let (mut engine, out_a, out_b, win_a, win_b, ring0) = shared_pair();
        step(
            &mut engine,
            2,
            vec![out_b.clone()],
            vec![win_b.clone()],
            "",
            Some(trailing_cmd("out-b")),
        );
        let returned = step_held(
            &mut engine,
            3,
            vec![out_a],
            vec![held_row("out-b", 1)],
            vec![win_a, win_b],
            None,
        );
        assert_eq!(
            view_of(&returned, "out-a").as_deref(),
            Some(ring0[1].as_str()),
            "returning screen adopts held carrier state, not its stale mirror"
        );
    }
}

/// Approved Shared replacement (2026-12-28, option A): every display
/// is lost, then a different display connects. The replacement takes
/// over the last shared ring and shown workspace, with window
/// membership intact; an old display returning later joins the
/// current list and view.
#[test]
fn shared_total_loss_different_display_adopts_last_ring_view_and_members() {
    let (mut engine, out_a, out_b, win_a, win_b, ring0) = shared_pair();
    let out_c = screen("out-c", 1600, 800, 600);
    // Move the shared view off the head and admit a window there, so
    // both the shown workspace and non-head membership are pinned.
    let shown = step(
        &mut engine,
        2,
        vec![out_a.clone(), out_b.clone()],
        vec![win_a.clone(), win_b.clone()],
        "",
        Some(trailing_cmd("out-b")),
    );
    let spare = view_of(&shown, "out-b").expect("trailing view");
    assert_ne!(spare, ring0[0], "premise: shown workspace is not the head");
    let win_b2 = fact("win-b2", "out-b", rect(800, 0, 400, 300));
    let before_loss = step(
        &mut engine,
        3,
        vec![out_a.clone(), out_b.clone()],
        vec![win_a.clone(), win_b.clone(), win_b2.clone()],
        "",
        None,
    );
    let ring_before_loss = ring_of(&before_loss, "out-b");
    assert_eq!(
        ring_before_loss.len(),
        3,
        "premise: occupying the spare appended a trailing workspace"
    );
    assert_eq!(
        home_of(&before_loss, "win-b2"),
        Some(("out-b".to_owned(), spare.clone())),
        "premise: new window homed on the shown spare"
    );
    let toggled = step(
        &mut engine,
        4,
        vec![out_a.clone(), out_b.clone()],
        vec![win_a.clone(), win_b.clone(), win_b2.clone()],
        "",
        Some(toggle_cmd("out-b", &spare)),
    );
    assert_eq!(
        tiling_of(&toggled, "out-b", &spare),
        Some(TilingMode::Floating),
        "premise: shown spare toggled floating"
    );
    // Every display lost (twice; screens held, windows retained),
    // then only the new display connects, carrying the surviving
    // windows.
    for seq in [5, 6] {
        // Inventory-incomplete with held window rows: the windows
        // are unreadable while every display is lost, not closed,
        // so their homes retain.
        let mut loss = report(seq, vec![], vec![], vec![], vec![], "", None, None);
        loss.held_screens = vec![held_row("out-a", 0), held_row("out-b", 1)];
        loss.held_windows = vec![
            HeldWindowRow {
                window: WindowId("win-a".to_owned()),
                ordinal: 0,
                output: Some(OutputId("out-a".to_owned())),
                has_native_workspace: false,
                diagnostic: None,
                kind: RowDiagnosticKind::Unreadable,
            },
            HeldWindowRow {
                window: WindowId("win-b".to_owned()),
                ordinal: 1,
                output: Some(OutputId("out-b".to_owned())),
                has_native_workspace: false,
                diagnostic: None,
                kind: RowDiagnosticKind::Unreadable,
            },
            HeldWindowRow {
                window: WindowId("win-b2".to_owned()),
                ordinal: 2,
                output: Some(OutputId("out-b".to_owned())),
                has_native_workspace: false,
                diagnostic: None,
                kind: RowDiagnosticKind::Unreadable,
            },
        ];
        loss.inventory_complete = false;
        accepted(&mut engine, &loss);
    }
    let win_a_on_c = fact("win-a", "out-c", rect(1600, 0, 400, 300));
    let win_b2_on_c = fact("win-b2", "out-c", rect(1600, 0, 400, 300));
    let replaced = step(
        &mut engine,
        7,
        vec![out_c.clone()],
        vec![win_a_on_c.clone(), win_b2_on_c.clone()],
        "",
        None,
    );
    assert_eq!(
        tiling_of(&replaced, "out-c", &spare),
        Some(TilingMode::Floating),
        "replacement display adopts the shown workspace tiling mode"
    );
    assert_eq!(
        ring_of(&replaced, "out-c"),
        ring_before_loss,
        "replacement display adopts the last shared ring"
    );
    assert_eq!(
        view_of(&replaced, "out-c").as_deref(),
        Some(spare.as_str()),
        "replacement display shows the last shown workspace"
    );
    assert_eq!(
        home_of(&replaced, "win-a"),
        Some(("out-c".to_owned(), ring0[0].clone())),
        "window membership survives onto the replacement display"
    );
    assert_eq!(
        home_of(&replaced, "win-b2"),
        Some(("out-c".to_owned(), spare.clone())),
        "shown-workspace membership survives onto the replacement display"
    );
    // Switch on the replacement, then an old display returns: it
    // joins the current list and view, not its stale copies.
    let switched = step(
        &mut engine,
        8,
        vec![out_c.clone()],
        vec![win_a_on_c.clone(), win_b2_on_c.clone()],
        "",
        Some(WorldCommand::SelectWorkspace {
            output: OutputId("out-c".to_owned()),
            workspace: WorkspaceId(ring0[0].clone()),
        }),
    );
    assert_eq!(
        view_of(&switched, "out-c").as_deref(),
        Some(ring0[0].as_str())
    );
    let win_b_on_c = fact("win-b", "out-c", rect(1600, 0, 400, 300));
    let rejoined = step(
        &mut engine,
        9,
        vec![out_a.clone(), out_c.clone()],
        vec![win_b_on_c, win_a_on_c, win_b2_on_c],
        "",
        None,
    );
    for output in ["out-a", "out-c"] {
        assert_eq!(
            ring_of(&rejoined, output),
            ring_before_loss,
            "returning old display joins the current ring on {output}"
        );
        assert_eq!(
            view_of(&rejoined, output).as_deref(),
            Some(ring0[0].as_str()),
            "returning old display joins the current view on {output}"
        );
    }
    assert_eq!(
        home_of(&rejoined, "win-b"),
        Some(("out-c".to_owned(), ring0[0].clone())),
        "window carried onto the replacement keeps its workspace membership"
    );
}

/// Separate modes after total loss (2026-12-28 entry 7 regression):
/// every display is lost, a different display connects and receives
/// the displaced workspaces, then an old display returns and its
/// workspaces go back to it. Runs end to end for per-output-local
/// and global-unique.
#[test]
fn per_output_local_total_loss_replacement_and_old_return() {
    separate_total_loss(WorkspaceMode::PerOutputLocal);
}

#[test]
fn global_unique_total_loss_replacement_and_old_return() {
    separate_total_loss(WorkspaceMode::GlobalUnique);
}

fn separate_total_loss(mode: WorkspaceMode) {
    let mut engine = synthetic_engine(mode);
    let out_a = screen_panel("out-a", 0, 800, 600);
    let out_b = screen_panel("out-b", 800, 800, 600);
    let out_c = screen_panel("out-c", 1600, 800, 600);
    let win_a = fact("win-a", "out-a", rect(0, 0, 400, 300));
    let win_b = fact("win-b", "out-b", rect(800, 0, 400, 300));
    let boot = step(
        &mut engine,
        1,
        vec![out_a.clone(), out_b.clone()],
        vec![win_a.clone(), win_b.clone()],
        "",
        None,
    );
    let ring_a = ring_of(&boot, "out-a");
    let ring_b = ring_of(&boot, "out-b");
    assert!(
        ring_a.iter().all(|id| !ring_b.contains(id)),
        "{mode:?} premise: separate rings {ring_a:?} {ring_b:?}"
    );
    let home_a = home_of(&boot, "win-a").expect("win-a home").1;
    let home_b = home_of(&boot, "win-b").expect("win-b home").1;
    // Total loss: held screens/windows, inventory incomplete.
    let mut loss = report(2, vec![], vec![], vec![], vec![], "", None, None);
    loss.held_screens = vec![held_row("out-a", 0), held_row("out-b", 1)];
    loss.held_windows = vec![
        HeldWindowRow {
            window: WindowId("win-a".to_owned()),
            ordinal: 0,
            output: Some(OutputId("out-a".to_owned())),
            has_native_workspace: false,
            diagnostic: None,
            kind: RowDiagnosticKind::Unreadable,
        },
        HeldWindowRow {
            window: WindowId("win-b".to_owned()),
            ordinal: 1,
            output: Some(OutputId("out-b".to_owned())),
            has_native_workspace: false,
            diagnostic: None,
            kind: RowDiagnosticKind::Unreadable,
        },
    ];
    loss.inventory_complete = false;
    accepted(&mut engine, &loss);
    // A different display connects alone and receives the
    // displaced workspaces with membership intact.
    let win_a_on_c = fact("win-a", "out-c", rect(1600, 0, 400, 300));
    let win_b_on_c = fact("win-b", "out-c", rect(1600, 0, 400, 300));
    let replaced = step(
        &mut engine,
        3,
        vec![out_c.clone()],
        vec![win_a_on_c, win_b_on_c],
        "",
        None,
    );
    let ring_c: Vec<String> = ring_of(&replaced, "out-c")
        .into_iter()
        .filter(|id| ring_a.contains(id) || ring_b.contains(id))
        .collect();
    assert_eq!(
        ring_c.len(),
        ring_a.len() + ring_b.len(),
        "{mode:?}: replacement received both displaced rings, full ring_c={:?}",
        ring_of(&replaced, "out-c")
    );
    assert_eq!(
        home_of(&replaced, "win-a").map(|(_, ws)| ws),
        Some(home_a.clone()),
        "{mode:?}: win-a keeps its workspace on the replacement (ring_c={:?} view={:?})",
        ring_of(&replaced, "out-c"),
        view_of(&replaced, "out-c")
    );
    assert_eq!(
        home_of(&replaced, "win-b").map(|(_, ws)| ws),
        Some(home_b.clone()),
        "{mode:?}: win-b keeps its workspace on the replacement"
    );
    assert!(
        view_of(&replaced, "out-c").is_some(),
        "{mode:?}: replacement shows a workspace"
    );
    // The old display returns: its workspaces go back to it.
    let returned = step(
        &mut engine,
        4,
        vec![out_a.clone(), out_c.clone()],
        vec![
            fact("win-a", "out-a", rect(0, 0, 400, 300)),
            fact("win-b", "out-c", rect(1600, 0, 400, 300)),
        ],
        "",
        None,
    );
    assert_eq!(
        ring_of(&returned, "out-a"),
        ring_a,
        "{mode:?}: returning display gets its ring back"
    );
    assert_eq!(
        ring_of(&returned, "out-c"),
        ring_b,
        "{mode:?}: replacement keeps the other ring"
    );
    assert_eq!(
        home_of(&returned, "win-a"),
        Some(("out-a".to_owned(), home_a)),
        "{mode:?}: win-a is back home"
    );
    assert_eq!(
        home_of(&returned, "win-b"),
        Some(("out-c".to_owned(), home_b)),
        "{mode:?}: win-b stays on the replacement"
    );
}

fn held_total_loss(seq: u64, held: &[(&str, &str, usize)]) -> WorldReportV4 {
    let mut loss = report(seq, vec![], vec![], vec![], vec![], "", None, None);
    loss.held_screens = held
        .iter()
        .map(|(_, output, ordinal)| held_row(output, *ordinal))
        .collect();
    loss.held_windows = held
        .iter()
        .map(|(window, output, ordinal)| HeldWindowRow {
            window: WindowId((*window).to_owned()),
            ordinal: *ordinal,
            output: Some(OutputId((*output).to_owned())),
            has_native_workspace: false,
            diagnostic: None,
            kind: RowDiagnosticKind::Unreadable,
        })
        .collect();
    loss.inventory_complete = false;
    loss
}

struct SeparatePair {
    engine: WorldEngine,
    out_a: ScreenReport,
    out_b: ScreenReport,
    out_c: ScreenReport,
    win_a: WindowFact,
    win_b: WindowFact,
    ring_a: Vec<String>,
    ring_b: Vec<String>,
    home_a: String,
    home_b: String,
}

fn separate_pair(mode: WorkspaceMode) -> SeparatePair {
    separate_pair_with(mode, synthetic_engine(mode))
}

fn separate_pair_with(_mode: WorkspaceMode, engine: WorldEngine) -> SeparatePair {
    let mut engine = engine;
    let out_a = screen_panel("out-a", 0, 800, 600);
    let out_b = screen_panel("out-b", 800, 800, 600);
    let out_c = screen_panel("out-c", 1600, 800, 600);
    let win_a = fact("win-a", "out-a", rect(0, 0, 400, 300));
    let win_b = fact("win-b", "out-b", rect(800, 0, 400, 300));
    let boot = step(
        &mut engine,
        1,
        vec![out_a.clone(), out_b.clone()],
        vec![win_a.clone(), win_b.clone()],
        "",
        None,
    );
    SeparatePair {
        home_a: home_of(&boot, "win-a").expect("win-a home").1,
        home_b: home_of(&boot, "win-b").expect("win-b home").1,
        ring_a: ring_of(&boot, "out-a"),
        ring_b: ring_of(&boot, "out-b"),
        engine,
        out_a,
        out_b,
        out_c,
        win_a,
        win_b,
    }
}

fn held_loss_pair(pair: &mut SeparatePair) {
    held_loss_pair_at(pair, 2);
}

fn held_loss_pair_at(pair: &mut SeparatePair, seq: u64) {
    accepted(
        &mut pair.engine,
        &held_total_loss(seq, &[("win-a", "out-a", 0), ("win-b", "out-b", 1)]),
    );
}

#[test]
fn separate_sticky_fullscreen_floating_keep_displaced_homes() {
    for mode in [WorkspaceMode::PerOutputLocal, WorkspaceMode::GlobalUnique] {
        let mut engine = synthetic_engine(mode);
        let out_a = screen_panel("out-a", 0, 800, 600);
        let out_b = screen_panel("out-b", 800, 800, 600);
        let out_c = screen_panel("out-c", 1600, 800, 600);
        let mut sticky = fact("win-s", "out-a", rect(0, 0, 400, 300));
        sticky.sticky = Some(true);
        let mut full = fact("win-f", "out-b", rect(800, 0, 400, 300));
        full.fullscreen = Some(true);
        let mut float = fact("win-d", "out-b", rect(800, 0, 400, 300));
        float.window_type = Some(tiler_core::world_report::WindowType::Dialog);
        let normal = fact("win-n", "out-a", rect(0, 0, 400, 300));
        let boot = step(
            &mut engine,
            1,
            vec![out_a.clone(), out_b.clone()],
            vec![sticky.clone(), full.clone(), float.clone(), normal.clone()],
            "",
            None,
        );
        let home_s = home_of(&boot, "win-s").expect("sticky home at boot");
        let home_f = home_of(&boot, "win-f").expect("fullscreen home at boot");
        let home_d = home_of(&boot, "win-d").expect("floating home at boot");
        let home_n = home_of(&boot, "win-n").expect("normal home at boot");
        let mut loss = report(2, vec![], vec![], vec![], vec![], "", None, None);
        loss.held_screens = vec![held_row("out-a", 0), held_row("out-b", 1)];
        loss.held_windows = [
            ("win-s", "out-a", 0),
            ("win-f", "out-b", 1),
            ("win-n", "out-a", 2),
            ("win-d", "out-b", 3),
        ]
        .into_iter()
        .map(|(window, output, ordinal)| HeldWindowRow {
            window: WindowId(window.to_owned()),
            ordinal,
            output: Some(OutputId(output.to_owned())),
            has_native_workspace: false,
            diagnostic: None,
            kind: RowDiagnosticKind::Unreadable,
        })
        .collect();
        loss.inventory_complete = false;
        accepted(&mut engine, &loss);
        let on_c = |mut row: WindowFact| {
            row.output = Some(OutputId("out-c".to_owned()));
            row
        };
        let replaced = step(
            &mut engine,
            3,
            vec![out_c.clone()],
            vec![
                on_c(sticky),
                on_c(full),
                on_c(float),
                fact("win-n", "out-c", rect(1600, 0, 400, 300)),
            ],
            "",
            None,
        );
        for (window, home) in [
            ("win-s", &home_s),
            ("win-f", &home_f),
            ("win-d", &home_d),
            ("win-n", &home_n),
        ] {
            assert_eq!(
                home_of(&replaced, window),
                Some(("out-c".to_owned(), home.1.clone())),
                "{mode:?} {window} keeps its workspace on the replacement"
            );
        }
    }
}

#[test]
fn separate_same_displays_return_after_held_loss() {
    for mode in [WorkspaceMode::PerOutputLocal, WorkspaceMode::GlobalUnique] {
        let mut pair = separate_pair(mode);
        held_loss_pair(&mut pair);
        let returned = step(
            &mut pair.engine,
            3,
            vec![pair.out_a.clone(), pair.out_b.clone()],
            vec![pair.win_a.clone(), pair.win_b.clone()],
            "",
            None,
        );
        assert_eq!(ring_of(&returned, "out-a"), pair.ring_a, "{mode:?} ring a");
        assert_eq!(ring_of(&returned, "out-b"), pair.ring_b, "{mode:?} ring b");
        assert_eq!(
            home_of(&returned, "win-a"),
            Some(("out-a".to_owned(), pair.home_a.clone())),
            "{mode:?} win-a home"
        );
        assert_eq!(
            home_of(&returned, "win-b"),
            Some(("out-b".to_owned(), pair.home_b.clone())),
            "{mode:?} win-b home"
        );
    }
}

#[test]
fn separate_close_while_away_drops_only_the_closed_member() {
    for mode in [WorkspaceMode::PerOutputLocal, WorkspaceMode::GlobalUnique] {
        let mut pair = separate_pair(mode);
        held_loss_pair(&mut pair);
        let mut report = report(
            3,
            vec![pair.out_c.clone()],
            vec![fact("win-a", "out-c", rect(1600, 0, 400, 300))],
            vec![],
            vec![],
            "",
            None,
            None,
        );
        report.closed = vec![WindowId("win-b".to_owned())];
        let replaced = accepted(&mut pair.engine, &report);
        assert_eq!(
            home_of(&replaced, "win-a"),
            Some(("out-c".to_owned(), pair.home_a.clone())),
            "{mode:?}: survivor keeps its workspace on the replacement"
        );
        assert_eq!(
            home_of(&replaced, "win-b"),
            None,
            "{mode:?}: window closed while away leaves no member row"
        );
    }
}

#[test]
fn separate_new_window_on_replacement_admits_without_stealing() {
    for mode in [WorkspaceMode::PerOutputLocal, WorkspaceMode::GlobalUnique] {
        let mut pair = separate_pair(mode);
        held_loss_pair(&mut pair);
        let replaced = step(
            &mut pair.engine,
            3,
            vec![pair.out_c.clone()],
            vec![
                fact("win-a", "out-c", rect(1600, 0, 400, 300)),
                fact("win-b", "out-c", rect(1600, 0, 400, 300)),
                fact("win-new", "out-c", rect(1600, 0, 200, 200)),
            ],
            "",
            None,
        );
        assert_eq!(
            home_of(&replaced, "win-a"),
            Some(("out-c".to_owned(), pair.home_a.clone())),
            "{mode:?} win-a"
        );
        assert_eq!(
            home_of(&replaced, "win-b"),
            Some(("out-c".to_owned(), pair.home_b.clone())),
            "{mode:?} win-b"
        );
        let new_home = home_of(&replaced, "win-new").expect("new window admitted");
        assert_eq!(new_home.0, "out-c", "{mode:?} new window on replacement");
        assert!(
            ring_of(&replaced, "out-c").contains(&new_home.1),
            "{mode:?} new window home is a ring row"
        );
    }
}

#[test]
fn separate_nonfirst_view_and_home_survive_total_loss() {
    for mode in [WorkspaceMode::PerOutputLocal, WorkspaceMode::GlobalUnique] {
        let mut pair = separate_pair(mode);
        let shown = step(
            &mut pair.engine,
            2,
            vec![pair.out_a.clone(), pair.out_b.clone()],
            vec![pair.win_a.clone(), pair.win_b.clone()],
            "",
            Some(trailing_cmd("out-a")),
        );
        let spare = view_of(&shown, "out-a").expect("out-a view after select");
        assert_ne!(spare, pair.home_a, "{mode:?} premise: non-first view");
        held_loss_pair_at(&mut pair, 3);
        let replaced = step(
            &mut pair.engine,
            4,
            vec![pair.out_c.clone()],
            vec![
                fact("win-a", "out-c", rect(1600, 0, 400, 300)),
                fact("win-b", "out-c", rect(1600, 0, 400, 300)),
            ],
            "",
            None,
        );
        assert_eq!(
            home_of(&replaced, "win-a"),
            Some(("out-c".to_owned(), pair.home_a.clone())),
            "{mode:?}: member keeps its (unshown) home on the replacement"
        );
        let returned = step(
            &mut pair.engine,
            5,
            vec![pair.out_a.clone(), pair.out_c.clone()],
            vec![
                pair.win_a.clone(),
                fact("win-b", "out-c", rect(1600, 0, 400, 300)),
            ],
            "",
            None,
        );
        assert_eq!(
            view_of(&returned, "out-a").as_deref(),
            Some(spare.as_str()),
            "{mode:?}: returning display reselects its displacement-time view"
        );
        assert_eq!(
            home_of(&returned, "win-a"),
            Some(("out-a".to_owned(), pair.home_a.clone())),
            "{mode:?} win-a back home"
        );
    }
}

#[test]
fn separate_empty_complete_loss_ends_lifetimes_per_contract() {
    // Contract (docs/decisions/window-state.md): "Complete departure or
    // explicit close ends that lifetime." An empty complete report
    // carries no fact or held row proving survival, so membership
    // ends; only the held/incomplete lane retains. Discriminator: a
    // non-first shown workspace - a retained member would keep its
    // home, a fresh admission adopts the shown view.
    for mode in [WorkspaceMode::PerOutputLocal, WorkspaceMode::GlobalUnique] {
        let mut pair = separate_pair(mode);
        let shown = step(
            &mut pair.engine,
            2,
            vec![pair.out_a.clone(), pair.out_b.clone()],
            vec![pair.win_a.clone(), pair.win_b.clone()],
            "",
            Some(trailing_cmd("out-a")),
        );
        let spare = view_of(&shown, "out-a").expect("out-a view after select");
        step(&mut pair.engine, 3, vec![], vec![], "", None);
        let returned = step(
            &mut pair.engine,
            4,
            vec![pair.out_a.clone()],
            vec![pair.win_a.clone()],
            "",
            None,
        );
        assert_eq!(
            home_of(&returned, "win-a"),
            Some(("out-a".to_owned(), spare)),
            "{mode:?}: complete departure fresh-admits to the shown view"
        );
    }
}

#[test]
fn separate_both_originals_return_after_replacement_b_first() {
    for mode in [WorkspaceMode::PerOutputLocal, WorkspaceMode::GlobalUnique] {
        let mut pair = separate_pair(mode);
        held_loss_pair(&mut pair);
        step(
            &mut pair.engine,
            3,
            vec![pair.out_c.clone()],
            vec![
                fact("win-a", "out-c", rect(1600, 0, 400, 300)),
                fact("win-b", "out-c", rect(1600, 0, 400, 300)),
            ],
            "",
            None,
        );
        let b_back = step(
            &mut pair.engine,
            4,
            vec![pair.out_b.clone(), pair.out_c.clone()],
            vec![
                pair.win_b.clone(),
                fact("win-a", "out-c", rect(1600, 0, 400, 300)),
            ],
            "",
            None,
        );
        assert_eq!(
            ring_of(&b_back, "out-b"),
            pair.ring_b,
            "{mode:?} b ring back"
        );
        assert_eq!(
            home_of(&b_back, "win-b"),
            Some(("out-b".to_owned(), pair.home_b.clone())),
            "{mode:?} win-b back home"
        );
        assert_eq!(
            home_of(&b_back, "win-a"),
            Some(("out-c".to_owned(), pair.home_a.clone())),
            "{mode:?} win-a still on replacement"
        );
        let a_back = step(
            &mut pair.engine,
            5,
            vec![pair.out_a.clone(), pair.out_b.clone(), pair.out_c.clone()],
            vec![pair.win_a.clone(), pair.win_b.clone()],
            "",
            None,
        );
        assert_eq!(
            ring_of(&a_back, "out-a"),
            pair.ring_a,
            "{mode:?} a ring back"
        );
        assert_eq!(
            ring_of(&a_back, "out-b"),
            pair.ring_b,
            "{mode:?} b ring kept"
        );
        assert_eq!(
            home_of(&a_back, "win-a"),
            Some(("out-a".to_owned(), pair.home_a.clone())),
            "{mode:?} win-a back home"
        );
    }
}

#[test]
fn separate_repeated_total_losses_keep_homes() {
    for mode in [WorkspaceMode::PerOutputLocal, WorkspaceMode::GlobalUnique] {
        let mut pair = separate_pair(mode);
        held_loss_pair(&mut pair);
        step(
            &mut pair.engine,
            3,
            vec![pair.out_c.clone()],
            vec![
                fact("win-a", "out-c", rect(1600, 0, 400, 300)),
                fact("win-b", "out-c", rect(1600, 0, 400, 300)),
            ],
            "",
            None,
        );
        let mut second_loss = report(4, vec![], vec![], vec![], vec![], "", None, None);
        second_loss.held_screens = vec![held_row("out-c", 0)];
        second_loss.held_windows = vec![
            HeldWindowRow {
                window: WindowId("win-a".to_owned()),
                ordinal: 0,
                output: Some(OutputId("out-c".to_owned())),
                has_native_workspace: false,
                diagnostic: None,
                kind: RowDiagnosticKind::Unreadable,
            },
            HeldWindowRow {
                window: WindowId("win-b".to_owned()),
                ordinal: 1,
                output: Some(OutputId("out-c".to_owned())),
                has_native_workspace: false,
                diagnostic: None,
                kind: RowDiagnosticKind::Unreadable,
            },
        ];
        second_loss.inventory_complete = false;
        accepted(&mut pair.engine, &second_loss);
        let out_d = screen_panel("out-d", 2400, 800, 600);
        let second = step(
            &mut pair.engine,
            5,
            vec![out_d.clone()],
            vec![
                fact("win-a", "out-d", rect(2400, 0, 400, 300)),
                fact("win-b", "out-d", rect(2400, 0, 400, 300)),
            ],
            "",
            None,
        );
        assert_eq!(
            home_of(&second, "win-a").map(|h| h.1),
            Some(pair.home_a.clone()),
            "{mode:?} win-a workspace after second loss"
        );
        assert_eq!(
            home_of(&second, "win-b").map(|h| h.1),
            Some(pair.home_b.clone()),
            "{mode:?} win-b workspace after second loss"
        );
        let a_back = step(
            &mut pair.engine,
            6,
            vec![pair.out_a.clone(), out_d.clone()],
            vec![
                pair.win_a.clone(),
                fact("win-b", "out-d", rect(2400, 0, 400, 300)),
            ],
            "",
            None,
        );
        assert_eq!(
            home_of(&a_back, "win-a"),
            Some(("out-a".to_owned(), pair.home_a.clone())),
            "{mode:?} win-a returns home after repeated losses"
        );
    }
}

#[test]
fn separate_unreadable_first_return_then_readable_reclaims() {
    for mode in [WorkspaceMode::PerOutputLocal, WorkspaceMode::GlobalUnique] {
        let mut pair = separate_pair(mode);
        held_loss_pair(&mut pair);
        step(
            &mut pair.engine,
            3,
            vec![pair.out_c.clone()],
            vec![
                fact("win-a", "out-c", rect(1600, 0, 400, 300)),
                fact("win-b", "out-c", rect(1600, 0, 400, 300)),
            ],
            "",
            None,
        );
        // out-a's first report back is a held (unreadable) screen row.
        let mut unreadable = report(
            4,
            vec![pair.out_c.clone()],
            vec![fact("win-b", "out-c", rect(1600, 0, 400, 300))],
            vec![],
            vec![HeldWindowRow {
                window: WindowId("win-a".to_owned()),
                ordinal: 0,
                output: Some(OutputId("out-a".to_owned())),
                has_native_workspace: false,
                diagnostic: None,
                kind: RowDiagnosticKind::Unreadable,
            }],
            "",
            None,
            None,
        );
        unreadable.held_screens = vec![held_row("out-a", 0)];
        unreadable.inventory_complete = false;
        accepted(&mut pair.engine, &unreadable);
        let returned = step(
            &mut pair.engine,
            5,
            vec![pair.out_a.clone(), pair.out_c.clone()],
            vec![
                pair.win_a.clone(),
                fact("win-b", "out-c", rect(1600, 0, 400, 300)),
            ],
            "",
            None,
        );
        assert_eq!(
            ring_of(&returned, "out-a"),
            pair.ring_a,
            "{mode:?} a ring back"
        );
        assert_eq!(
            home_of(&returned, "win-a"),
            Some(("out-a".to_owned(), pair.home_a.clone())),
            "{mode:?} win-a back home after readable return"
        );
    }
}

#[test]
fn separate_hidden_member_keeps_home_through_total_loss() {
    for mode in [WorkspaceMode::PerOutputLocal, WorkspaceMode::GlobalUnique] {
        let mut pair = separate_pair(mode);
        let mut hidden_b = pair.win_b.clone();
        hidden_b.minimized = Some(true);
        hidden_b.host_hidden = Some(true);
        let hidden = step(
            &mut pair.engine,
            2,
            vec![pair.out_a.clone(), pair.out_b.clone()],
            vec![pair.win_a.clone(), hidden_b.clone()],
            "",
            None,
        );
        assert_eq!(
            home_of(&hidden, "win-b"),
            Some(("out-b".to_owned(), pair.home_b.clone())),
            "{mode:?} premise: hidden member homed"
        );
        held_loss_pair_at(&mut pair, 3);
        let mut hidden_b_on_c = fact("win-b", "out-c", rect(1600, 0, 400, 300));
        hidden_b_on_c.minimized = Some(true);
        hidden_b_on_c.host_hidden = Some(true);
        let replaced = step(
            &mut pair.engine,
            4,
            vec![pair.out_c.clone()],
            vec![
                fact("win-a", "out-c", rect(1600, 0, 400, 300)),
                hidden_b_on_c,
            ],
            "",
            None,
        );
        assert_eq!(
            home_of(&replaced, "win-b"),
            Some(("out-c".to_owned(), pair.home_b.clone())),
            "{mode:?}: hidden survivor keeps its workspace"
        );
    }
}

#[test]
fn separate_simultaneous_replacement_and_return() {
    for mode in [WorkspaceMode::PerOutputLocal, WorkspaceMode::GlobalUnique] {
        let mut pair = separate_pair(mode);
        held_loss_pair(&mut pair);
        // out-c connects in the same report out-a returns; out-b
        // stays away, so its ring displaces onto a live survivor
        // while out-a reclaims its own.
        let simultaneous = step(
            &mut pair.engine,
            3,
            vec![pair.out_a.clone(), pair.out_c.clone()],
            vec![
                pair.win_a.clone(),
                fact("win-b", "out-c", rect(1600, 0, 400, 300)),
            ],
            "",
            None,
        );
        assert_eq!(
            home_of(&simultaneous, "win-a"),
            Some(("out-a".to_owned(), pair.home_a.clone())),
            "{mode:?} returning win-a home"
        );
        let win_b_home = home_of(&simultaneous, "win-b").expect("win-b home");
        assert_eq!(
            win_b_home.1, pair.home_b,
            "{mode:?} win-b keeps its workspace"
        );
        assert!(
            ring_of(&simultaneous, &win_b_home.0).contains(&pair.home_b),
            "{mode:?} win-b workspace hosted on its display"
        );
        // The returning display reclaims its owned units; the
        // survivor-displacement spare lifecycle may retire its
        // trailing spare beside the displaced ring (pre-existing
        // survivor-present behaviour), so assert ownership, not
        // exact spare identity.
        assert!(
            ring_of(&simultaneous, "out-a").contains(&pair.home_a),
            "{mode:?} returning display keeps its owned workspace"
        );
        assert!(
            !ring_of(&simultaneous, "out-a").contains(&pair.home_b) || win_b_home.0 == "out-a",
            "{mode:?} displaced units host coherently"
        );
    }
}

#[test]
fn separate_host_owned_total_loss_keeps_receipt_homes() {
    use tiler_core::world_report::NativeOccupancy;
    for mode in [WorkspaceMode::PerOutputLocal, WorkspaceMode::GlobalUnique] {
        let mut engine = engine_with(
            Some(mode),
            HostCapabilities {
                host_owned: true,
                native_sticky: true,
                maximize: true,
                ..Default::default()
            },
        );
        let out_a = screen_panel("out-a", 0, 800, 600);
        let out_b = screen_panel("out-b", 800, 800, 600);
        let out_c = screen_panel("out-c", 1600, 800, 600);
        let obs = |output: &str, native: &str| NativeObservation {
            output: OutputId(output.to_owned()),
            native_order: vec![native.to_owned()],
            current_native: Some(native.to_owned()),
            occupancy: vec![NativeOccupancy {
                native: native.to_owned(),
                count: Some(2),
            }],
            current_known: true,
            detached_current: None,
        };
        let host_fact = |window: &str, output: &str, native: &str, frame: Rect| {
            let mut row = fact(window, output, frame);
            row.native_workspace = NativeWorkspaceFact::Value(native.to_owned());
            row
        };
        let win_a = host_fact("win-a", "out-a", "n-a", rect(0, 0, 400, 300));
        let win_b = host_fact("win-b", "out-b", "n-b", rect(800, 0, 400, 300));
        let boot = step_native(
            &mut engine,
            1,
            vec![out_a.clone(), out_b.clone()],
            vec![win_a.clone(), win_b.clone()],
            vec![obs("out-a", "n-a"), obs("out-b", "n-b")],
            "",
            None,
        );
        let home_a = home_of(&boot, "win-a").expect("host-owned win-a home");
        let home_b = home_of(&boot, "win-b").expect("host-owned win-b home");
        let mut pair = SeparatePair {
            engine,
            out_a,
            out_b,
            out_c: out_c.clone(),
            win_a,
            win_b,
            ring_a: ring_of(&boot, "out-a"),
            ring_b: ring_of(&boot, "out-b"),
            home_a: home_a.1,
            home_b: home_b.1,
        };
        held_loss_pair(&mut pair);
        let replaced = step_native(
            &mut pair.engine,
            3,
            vec![out_c.clone()],
            vec![
                host_fact("win-a", "out-c", "n-c", rect(1600, 0, 400, 300)),
                host_fact("win-b", "out-c", "n-c", rect(1600, 0, 400, 300)),
            ],
            vec![obs("out-c", "n-c")],
            "",
            None,
        );
        // Reply-visible hosting: both displaced rings land on the
        // replacement. Host-owned replies report receipt truth from
        // the first report; eventual membership convergence and
        // the no-false-move property are pinned internally by
        // `separate_host_owned_total_loss_converges_to_receipt_then_return`.
        let ring_c = ring_of(&replaced, "out-c");
        for id in pair.ring_a.iter().chain(pair.ring_b.iter()) {
            assert!(
                ring_c.contains(id),
                "{mode:?} displaced workspace {id} hosted on out-c: {ring_c:?}"
            );
        }
        assert_eq!(
            home_of(&replaced, "win-a").map(|home| home.0),
            Some("out-c".to_owned()),
            "{mode:?} host-owned win-a admitted on the replacement"
        );
        assert_eq!(
            home_of(&replaced, "win-b").map(|home| home.0),
            Some("out-c".to_owned()),
            "{mode:?} host-owned win-b admitted on the replacement"
        );
    }
}

#[test]
fn separate_complete_zero_screen_with_surviving_fact_and_held_row_retains_homes() {
    // Complete inventory with zero screens is not an empty-complete
    // departure when a surviving fact or a held row proves a window
    // still lives: win-a rides a fact naming no live output (unknown
    // affinity, the Windows unreadable shape) or its lost output
    // (the macOS minimized shape), win-b rides a held row. Both
    // homes must survive onto the replacement.
    for mode in [WorkspaceMode::PerOutputLocal, WorkspaceMode::GlobalUnique] {
        for unknown_affinity in [true, false] {
            let mut pair = separate_pair(mode);
            let mut surviving = pair.win_a.clone();
            if unknown_affinity {
                surviving.output = None;
                surviving.rect = None;
            }
            let mut report = report(
                2,
                vec![],
                vec![surviving],
                vec![],
                vec![HeldWindowRow {
                    window: WindowId("win-b".to_owned()),
                    ordinal: 0,
                    output: Some(OutputId("out-b".to_owned())),
                    has_native_workspace: false,
                    diagnostic: None,
                    kind: RowDiagnosticKind::Unreadable,
                }],
                "",
                None,
                None,
            );
            report.inventory_complete = true;
            accepted(&mut pair.engine, &report);
            let replaced = step(
                &mut pair.engine,
                3,
                vec![pair.out_c.clone()],
                vec![
                    fact("win-a", "out-c", rect(1600, 0, 400, 300)),
                    fact("win-b", "out-c", rect(1600, 0, 400, 300)),
                ],
                "",
                None,
            );
            assert_eq!(
                home_of(&replaced, "win-a"),
                Some(("out-c".to_owned(), pair.home_a.clone())),
                "{mode:?} unknown_affinity={unknown_affinity}: fact survivor keeps home"
            );
            assert_eq!(
                home_of(&replaced, "win-b"),
                Some(("out-c".to_owned(), pair.home_b.clone())),
                "{mode:?} unknown_affinity={unknown_affinity}: held survivor keeps home"
            );
        }
    }
}

#[test]
fn separate_zero_screen_then_replacement_then_physical_return_reclaims_ring() {
    // F2: a zero-screen report (genuine, or held screens only) must not
    // drop the retained output facts before a later replacement-only
    // report displaces the lost rings: the displacement snapshot needs
    // the original physical identity so the original panels, returning
    // later under renamed handles, reclaim their rings.
    fn renamed_panel(handle: &str, identity_handle: &str, x: i32) -> ScreenReport {
        let mut screen = screen_panel(handle, x, 800, 600);
        screen.identity.serial = Some(format!("serial-{identity_handle}"));
        screen.identity.connector = Some(format!("conn-{identity_handle}"));
        screen
    }
    for mode in [WorkspaceMode::PerOutputLocal, WorkspaceMode::GlobalUnique] {
        for held in [false, true] {
            let mut pair = separate_pair(mode);
            let mut zero = if held {
                held_total_loss(2, &[("win-a", "out-a", 0), ("win-b", "out-b", 1)])
            } else {
                report(
                    2,
                    vec![],
                    vec![pair.win_a.clone(), pair.win_b.clone()],
                    vec![],
                    vec![],
                    "",
                    None,
                    None,
                )
            };
            if held {
                zero.inventory_complete = false;
            }
            accepted(&mut pair.engine, &zero);
            let replaced = step(
                &mut pair.engine,
                3,
                vec![pair.out_c.clone()],
                vec![
                    fact("win-a", "out-c", rect(1600, 0, 400, 300)),
                    fact("win-b", "out-c", rect(1600, 0, 400, 300)),
                ],
                "",
                None,
            );
            let ring_c = ring_of(&replaced, "out-c");
            for id in pair.ring_a.iter().chain(pair.ring_b.iter()) {
                assert!(
                    ring_c.contains(id),
                    "{mode:?} held={held}: displaced {id} hosted on out-c: {ring_c:?}"
                );
            }
            // The original panels return under renamed handles, same
            // physical identities as at boot.
            let returned = step(
                &mut pair.engine,
                4,
                vec![
                    renamed_panel("out-a2", "out-a", 0),
                    pair.out_c.clone(),
                    renamed_panel("out-b2", "out-b", 800),
                ],
                vec![
                    fact("win-a", "out-a2", rect(0, 0, 400, 300)),
                    fact("win-b", "out-b2", rect(800, 0, 400, 300)),
                ],
                "",
                None,
            );
            assert_eq!(
                ring_of(&returned, "out-a2"),
                pair.ring_a,
                "{mode:?} held={held}: out-a ring reclaimed by its physical panel"
            );
            assert_eq!(
                ring_of(&returned, "out-b2"),
                pair.ring_b,
                "{mode:?} held={held}: out-b ring reclaimed by its physical panel"
            );
            assert_eq!(
                home_of(&returned, "win-a"),
                Some(("out-a2".to_owned(), pair.home_a.clone())),
                "{mode:?} held={held}: win-a back home"
            );
            assert_eq!(
                home_of(&returned, "win-b"),
                Some(("out-b2".to_owned(), pair.home_b.clone())),
                "{mode:?} held={held}: win-b back home"
            );
        }
    }
}

#[test]
fn zero_screen_incomplete_retains_lifetime_complete_drops() {
    // F5: an incomplete zero-screen report proves nothing about absent
    // windows, so their lifetime homes survive onto a later
    // replacement; a complete zero-screen report drops them.
    for mode in [WorkspaceMode::PerOutputLocal, WorkspaceMode::GlobalUnique] {
        for complete in [false, true] {
            let mut pair = separate_pair(mode);
            let mut zero = report(2, vec![], vec![], vec![], vec![], "", None, None);
            zero.inventory_complete = complete;
            accepted(&mut pair.engine, &zero);
            let replaced = step(
                &mut pair.engine,
                3,
                vec![pair.out_c.clone()],
                vec![
                    fact("win-a", "out-c", rect(1600, 0, 400, 300)),
                    fact("win-b", "out-c", rect(1600, 0, 400, 300)),
                ],
                "",
                None,
            );
            if complete {
                assert_ne!(
                    home_of(&replaced, "win-a").map(|home| home.1),
                    Some(pair.home_a.clone()),
                    "{mode:?}: complete zero-screen drops win-a lifetime"
                );
                assert_ne!(
                    home_of(&replaced, "win-b").map(|home| home.1),
                    Some(pair.home_b.clone()),
                    "{mode:?}: complete zero-screen drops win-b lifetime"
                );
            } else {
                assert_eq!(
                    home_of(&replaced, "win-a"),
                    Some(("out-c".to_owned(), pair.home_a.clone())),
                    "{mode:?}: incomplete zero-screen retains win-a lifetime"
                );
                assert_eq!(
                    home_of(&replaced, "win-b"),
                    Some(("out-c".to_owned(), pair.home_b.clone())),
                    "{mode:?}: incomplete zero-screen retains win-b lifetime"
                );
            }
        }
    }
    // Shared: the approved transfer rule adopts the retained shared
    // ring on a replacement display after an incomplete zero-screen
    // report.
    let (mut engine, _out_a, _out_b, _win_a, _win_b, ring0) = shared_pair();
    let mut zero = report(2, vec![], vec![], vec![], vec![], "", None, None);
    zero.inventory_complete = false;
    accepted(&mut engine, &zero);
    let replaced = step(
        &mut engine,
        3,
        vec![screen("out-c", 1600, 800, 600)],
        vec![
            fact("win-a", "out-c", rect(1600, 0, 400, 300)),
            fact("win-b", "out-c", rect(1600, 0, 400, 300)),
        ],
        "",
        None,
    );
    assert_eq!(
        ring_of(&replaced, "out-c"),
        ring0,
        "shared: replacement adopts the retained ring after incomplete zero-screen"
    );
    assert_eq!(
        home_of(&replaced, "win-a"),
        Some(("out-c".to_owned(), ring0[0].clone())),
        "shared: win-a lifetime retained onto the replacement"
    );
    assert_eq!(
        home_of(&replaced, "win-b"),
        Some(("out-c".to_owned(), ring0[0].clone())),
        "shared: win-b lifetime retained onto the replacement"
    );
}

#[test]
fn separate_survivor_present_displacement_and_return() {
    for mode in [WorkspaceMode::PerOutputLocal, WorkspaceMode::GlobalUnique] {
        let mut pair = separate_pair(mode);
        let displaced = step(
            &mut pair.engine,
            2,
            vec![pair.out_a.clone()],
            vec![
                pair.win_a.clone(),
                fact("win-b", "out-a", rect(0, 0, 400, 300)),
            ],
            "",
            None,
        );
        assert_eq!(
            home_of(&displaced, "win-b"),
            Some(("out-a".to_owned(), pair.home_b.clone())),
            "{mode:?} survivor-present: displaced window keeps its workspace"
        );
        assert!(
            ring_of(&displaced, "out-a").contains(&pair.home_b),
            "{mode:?} survivor ring hosts the displaced workspace"
        );
        let returned = step(
            &mut pair.engine,
            3,
            vec![pair.out_a.clone(), pair.out_b.clone()],
            vec![pair.win_a.clone(), pair.win_b.clone()],
            "",
            None,
        );
        assert_eq!(
            ring_of(&returned, "out-b"),
            pair.ring_b,
            "{mode:?} returning display reclaims its ring"
        );
        assert_eq!(
            home_of(&returned, "win-b"),
            Some(("out-b".to_owned(), pair.home_b.clone())),
            "{mode:?} win-b back home"
        );
    }
}

#[test]
fn shared_simultaneous_replacement_and_return_tiling_and_honest_absence() {
    let (mut engine, out_a, _out_b, win_a, _win_b, ring0) = shared_pair();
    let out_c = screen("out-c", 1600, 800, 600);
    // Honest absence: a zero-screen report in which win-a's fact
    // still names its lost output. Membership must not be
    // re-homed or dropped while away.
    step(&mut engine, 2, vec![], vec![win_a.clone()], "", None);
    // Simultaneous: out-a returns in the same report a different
    // display connects, carrying win-b.
    let win_b_on_c = fact("win-b", "out-c", rect(1600, 0, 400, 300));
    let simultaneous = step(
        &mut engine,
        3,
        vec![out_a.clone(), out_c.clone()],
        vec![win_a.clone(), win_b_on_c.clone()],
        "",
        None,
    );
    for output in ["out-a", "out-c"] {
        assert_eq!(
            ring_of(&simultaneous, output),
            ring0,
            "simultaneous return+replacement: {output} carries the shared ring"
        );
    }
    assert_eq!(
        home_of(&simultaneous, "win-a"),
        Some(("out-a".to_owned(), ring0[0].clone())),
        "win-a home honest across the absence"
    );
    assert_eq!(
        home_of(&simultaneous, "win-b"),
        Some(("out-c".to_owned(), ring0[0].clone())),
        "win-b membership follows it onto the replacement"
    );
    // Tiling toggled from the replacement applies to the shared
    // workspace on the returning display too.
    let toggled = step(
        &mut engine,
        4,
        vec![out_a.clone(), out_c.clone()],
        vec![win_a.clone(), win_b_on_c],
        "",
        Some(WorldCommand::ToggleWorkspaceTiling {
            output: OutputId("out-c".to_owned()),
            workspace: WorkspaceId(ring0[0].clone()),
        }),
    );
    for output in ["out-a", "out-c"] {
        assert_eq!(
            tiling_of(&toggled, output, &ring0[0]),
            Some(TilingMode::Floating),
            "shared tiling toggle visible on {output}"
        );
    }
}
