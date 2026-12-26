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
    HeldWindowRow, NativeObservation, NativeWorkspaceFact, PresentationIngressV4,
    PresentationRowV4, ScreenReport, TilingMode, WindowFact, WorldCommand, WorldReplyV4,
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
