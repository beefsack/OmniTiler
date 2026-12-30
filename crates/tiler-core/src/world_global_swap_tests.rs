//! Global-unique nonempty swap preservation: complete logical units move
//! across outputs with Engine sessions rekeyed, retained membership for
//! tiled/float/minimized/fullscreen members, views/history and actuation
//! desires. Empty swaps keep the mapping-only path.

use crate::directional::{OutputId, WindowId};
use crate::geometry::Rect;
use crate::size_hints::WindowSizeHints;
use crate::world_engine::{WorldEngine, WorldOutcome};
use crate::world_report::{
    CommandDisposition, CommandResult, FrameSetter, MemberAttempt, PresentationIngressV4,
    PresentationRowV4, ScopeAuthority, ScreenReport, TransferKind, WORLD_CONTRACT_VERSION,
    WindowFact, WorkspaceRef, WorldCommand, WorldReportV4,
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
        identity: crate::world_report::OutputIdentity::unknown(),
    }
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
        native_workspace: crate::world_report::NativeWorkspaceFact::Omitted,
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
        window_type: Some(crate::world_report::WindowType::Normal),
        activation_policy: Some(crate::world_report::ActivationPolicy::Regular),
        layer: Some(0),
        shell_surface: Some(false),
        fullscreen_owner: None,
        fullscreen_exitable: None,
        suppression_available: None,
        visibility: crate::world_report::VisibilityFact {
            visible: Some(true),
            suppression_owned: None,
        },
        detached_surface: None,
        home_seed: None,
    }
}

fn float_fact(window: &str, output: &str, x: i32) -> WindowFact {
    WindowFact {
        transient: Some(true),
        ..fact(window, output, x)
    }
}

fn fullscreen_fact(window: &str, output: &str, x: i32) -> WindowFact {
    WindowFact {
        fullscreen: Some(true),
        ..fact(window, output, x)
    }
}

fn minimized_fact(window: &str, output: &str) -> WindowFact {
    WindowFact {
        minimized: Some(true),
        rect: None,
        ..fact(window, output, 0)
    }
}

#[allow(clippy::too_many_arguments)]
fn report(
    request_seq: u64,
    observation_seq: u64,
    screens: Vec<ScreenReport>,
    windows: Vec<WindowFact>,
    views: Vec<(&str, &str)>,
    focused: &str,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
) -> WorldReportV4 {
    // v4 carries no view-echo lane; arrival/held echoes here were inert
    // (command-driven swap + member facts carry the proof), so the v4
    // port passes an empty lane.
    assert!(
        views.is_empty(),
        "v4 has no views lane: {} echo(s) cannot convert",
        views.len()
    );
    WorldReportV4 {
        contract_version: WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        observation_seq,
        request_seq,
        request_id: format!("req-{request_seq}"),
        command_seq,
        command,
        screens,
        held_screens: Vec::new(),
        windows,
        held_windows: Vec::new(),
        closed: vec![],
        native: vec![],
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
    vec![screen("out-a", 0), screen("out-b", 800)]
}

fn test_issue(report: &WorldReportV4) -> crate::world_engine::EventIssue {
    crate::world_engine::EventIssue {
        owner: crate::ids::OwnerId::parse("adapter-1").expect("owner"),
        correlation: crate::ids::CorrelationId::parse(&report.request_id).expect("correlation"),
    }
}

fn accepted(engine: &mut WorldEngine, report: &WorldReportV4) -> crate::world_report::WorldReplyV4 {
    match engine.handle_report(report, &[]).0 {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    }
}

fn global_unique_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            // Fixtures carry native sticky and maximize facts (including
            // sticky floats); the swap lane under test is the native route.
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
        vec![(
            "mode".to_owned(),
            crate::connection::RawSettingValue::String("global-unique".to_owned()),
        )],
    )
    .expect("generation")
}

fn view_of(reply: &crate::world_report::WorldReplyV4, output: &str) -> Option<String> {
    reply
        .outputs
        .iter()
        .find(|row| row.output.0 == output)
        .and_then(|row| row.logical_view.clone())
}

fn window_row<'a>(
    reply: &'a crate::world_report::WorldReplyV4,
    window: &str,
) -> &'a crate::world_report::WindowDesire {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .unwrap_or_else(|| panic!("missing window row {window}"))
}

#[test]
fn global_unique_swap_preserves_nonempty_units() {
    let mut engine = global_unique_engine();
    let first = accepted(
        &mut engine,
        &report(1, 1, two_screens(), vec![], vec![], "", None, None),
    );
    let view_a = view_of(&first, "out-a").expect("view a");
    let view_b = view_of(&first, "out-b").expect("view b");
    assert_ne!(view_a, view_b);

    // Three tiled per side (unequal shares via nesting) plus float,
    // fullscreen, and minimized members. Remembered focus per side via
    // sequential global focus.
    let windows = vec![
        fact("win-a1", "out-a", 0),
        fact("win-a2", "out-a", 100),
        fact("win-a3", "out-a", 200),
        float_fact("win-af", "out-a", 300),
        fullscreen_fact("win-as", "out-a", 400),
        minimized_fact("win-am", "out-a"),
        fact("win-b1", "out-b", 800),
        fact("win-b2", "out-b", 900),
        fact("win-b3", "out-b", 1000),
        float_fact("win-bf", "out-b", 1100),
        fullscreen_fact("win-bs", "out-b", 1200),
        minimized_fact("win-bm", "out-b"),
    ];
    accepted(
        &mut engine,
        &report(
            2,
            2,
            two_screens(),
            windows.clone(),
            vec![],
            "win-a2",
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(
            3,
            3,
            two_screens(),
            windows.clone(),
            vec![],
            "win-b3",
            None,
            None,
        ),
    );
    let calm = accepted(
        &mut engine,
        &report(4, 4, two_screens(), windows.clone(), vec![], "", None, None),
    );
    assert_eq!(view_of(&calm, "out-a").as_deref(), Some(view_a.as_str()));
    assert_eq!(view_of(&calm, "out-b").as_deref(), Some(view_b.as_str()));

    // Pre-swap Engine snapshots for modulo-output comparison.
    let src_a = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: crate::directional::WorkspaceId(view_a.clone()),
    };
    let src_b = crate::session::DomainKey {
        output: OutputId("out-b".to_owned()),
        workspace: crate::directional::WorkspaceId(view_b.clone()),
    };
    let snap_a: Vec<String> = engine
        .world
        .layout()
        .tiled_windows(&src_a)
        .map(|window| window.0.clone())
        .collect();
    let snap_b: Vec<String> = engine
        .world
        .layout()
        .tiled_windows(&src_b)
        .map(|window| window.0.clone())
        .collect();
    assert!(snap_a.len() >= 2, "source a tiled: {snap_a:?}");
    assert!(snap_b.len() >= 2, "source b tiled: {snap_b:?}");
    let tree_a = engine.world.layout().tree(&src_a).cloned();
    let tree_b = engine.world.layout().tree(&src_b).cloned();
    let focus_a = engine.world.layout().focus_leaf(&src_a).cloned();
    let focus_b = engine.world.layout().focus_leaf(&src_b).cloned();

    // Swap: select out-b's workspace on out-a.
    let swapped = accepted(
        &mut engine,
        &report(
            5,
            5,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(view_b.clone()),
            }),
        ),
    );
    assert_eq!(view_of(&swapped, "out-a").as_deref(), Some(view_b.as_str()));
    assert_eq!(view_of(&swapped, "out-b").as_deref(), Some(view_a.as_str()));
    // Both sides retain migration flights for actuation settlement.
    let mut ops: Vec<String> = swapped
        .transfers
        .iter()
        .filter(|t| matches!(t.kind, TransferKind::Migration))
        .map(|t| t.operation_id.clone())
        .collect();
    ops.sort();
    assert_eq!(
        ops,
        vec!["op-11-swap-a".to_owned(), "op-11-swap-b".to_owned()]
    );
    // Desired members ride the moved outputs before arrival: tiled via
    // Controlled membership-only rows, floats/minimized/fullscreen via
    // session rows homed at the targets.
    for window in ["win-a1", "win-a2", "win-a3"] {
        let row = window_row(&swapped, window);
        assert_eq!(row.output.0, "out-b", "{window}: {row:?}");
        assert_eq!(row.workspace, view_a, "{window}: {row:?}");
        assert_eq!(row.membership_authority, ScopeAuthority::Controlled);
    }
    for window in ["win-b1", "win-b2", "win-b3"] {
        let row = window_row(&swapped, window);
        assert_eq!(row.output.0, "out-a", "{window}: {row:?}");
        assert_eq!(row.workspace, view_b, "{window}: {row:?}");
        assert_eq!(row.membership_authority, ScopeAuthority::Controlled);
    }
    for (window, output, workspace) in [
        ("win-af", "out-b", view_a.as_str()),
        ("win-bf", "out-a", view_b.as_str()),
    ] {
        let row = window_row(&swapped, window);
        assert_eq!(row.output.0, output, "{window}: {row:?}");
        assert_eq!(row.workspace, workspace, "{window}: {row:?}");
        assert_eq!(row.membership_authority, ScopeAuthority::Controlled);
        assert_eq!(row.frame_authority, ScopeAuthority::Untouched);
    }
    for (window, output, workspace) in [
        ("win-am", "out-b", view_a.as_str()),
        ("win-bm", "out-a", view_b.as_str()),
    ] {
        let row = window_row(&swapped, window);
        assert_eq!(row.output.0, output, "{window}: {row:?}");
        assert_eq!(row.workspace, workspace, "{window}: {row:?}");
        assert_eq!(row.membership_authority, ScopeAuthority::Controlled);
    }

    // Unchanged report: nothing disappears or flaps, flights hold.
    let held = accepted(
        &mut engine,
        &report(6, 6, two_screens(), windows.clone(), vec![], "", None, None),
    );
    assert_eq!(view_of(&held, "out-a").as_deref(), Some(view_b.as_str()));
    assert_eq!(view_of(&held, "out-b").as_deref(), Some(view_a.as_str()));
    let mut held_ops: Vec<String> = held
        .transfers
        .iter()
        .filter(|t| matches!(t.kind, TransferKind::Migration))
        .map(|t| t.operation_id.clone())
        .collect();
    held_ops.sort();
    assert_eq!(
        held_ops, ops,
        "unchanged holds without flap: {:?}",
        held.transfers
    );
    for window in ["win-a1", "win-b1", "win-am", "win-bm"] {
        let _ = window_row(&held, window);
    }
    for (window, output, workspace) in [
        ("win-af", "out-b", view_a.as_str()),
        ("win-bf", "out-a", view_b.as_str()),
    ] {
        let row = window_row(&held, window);
        assert_eq!(row.output.0, output, "{window}: {row:?}");
        assert_eq!(row.workspace, workspace, "{window}: {row:?}");
        assert_eq!(row.membership_authority, ScopeAuthority::Controlled);
        assert_eq!(row.frame_authority, ScopeAuthority::Untouched);
    }

    // Arrival: every member observed on its moved output with view echoes.
    let arrived_windows = vec![
        fact("win-a1", "out-b", 800),
        fact("win-a2", "out-b", 900),
        fact("win-a3", "out-b", 1000),
        float_fact("win-af", "out-b", 1100),
        fullscreen_fact("win-as", "out-b", 1200),
        minimized_fact("win-am", "out-b"),
        fact("win-b1", "out-a", 0),
        fact("win-b2", "out-a", 100),
        fact("win-b3", "out-a", 200),
        float_fact("win-bf", "out-a", 300),
        fullscreen_fact("win-bs", "out-a", 400),
        minimized_fact("win-bm", "out-a"),
    ];
    let arrived = accepted(
        &mut engine,
        &report(
            7,
            7,
            two_screens(),
            arrived_windows.clone(),
            vec![],
            "",
            None,
            None,
        ),
    );
    assert!(
        arrived.transfers.is_empty(),
        "arrival settles: {:?}",
        arrived.transfers
    );
    assert_eq!(view_of(&arrived, "out-a").as_deref(), Some(view_b.as_str()));
    assert_eq!(view_of(&arrived, "out-b").as_deref(), Some(view_a.as_str()));

    // Session snapshots compare modulo output homing: same window sets,
    // trees, and focus leaves ride the rekey to the swapped outputs.
    let tgt_a = crate::session::DomainKey {
        output: OutputId("out-b".to_owned()),
        workspace: crate::directional::WorkspaceId(view_a.clone()),
    };
    let tgt_b = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: crate::directional::WorkspaceId(view_b.clone()),
    };
    let mut pre_a: Vec<String> = snap_a;
    let mut post_a: Vec<String> = engine
        .world
        .layout()
        .tiled_windows(&tgt_a)
        .map(|window| window.0.clone())
        .collect();
    pre_a.sort();
    post_a.sort();
    assert_eq!(pre_a, post_a, "tiled membership preserved");
    let mut pre_b: Vec<String> = snap_b;
    let mut post_b: Vec<String> = engine
        .world
        .layout()
        .tiled_windows(&tgt_b)
        .map(|window| window.0.clone())
        .collect();
    pre_b.sort();
    post_b.sort();
    assert_eq!(pre_b, post_b, "tiled membership preserved");
    assert_eq!(
        engine.world.layout().tree(&tgt_a),
        tree_a.as_ref(),
        "tree/shares preserved"
    );
    assert_eq!(
        engine.world.layout().tree(&tgt_b),
        tree_b.as_ref(),
        "tree/shares preserved"
    );
    assert_eq!(
        engine.world.layout().focus_leaf(&tgt_a),
        focus_a.as_ref(),
        "remembered focus leaf preserved"
    );
    assert_eq!(
        engine.world.layout().focus_leaf(&tgt_b),
        focus_b.as_ref(),
        "remembered focus leaf preserved"
    );
    // Previous-toggle stays parked: swapped-out ids left their scopes.
    let parked = accepted(
        &mut engine,
        &report(
            8,
            8,
            two_screens(),
            arrived_windows,
            vec![],
            "",
            Some(12),
            Some(WorldCommand::SelectPrevious {
                output: Some(OutputId("out-a".to_owned())),
            }),
        ),
    );
    assert_eq!(view_of(&parked, "out-a").as_deref(), Some(view_b.as_str()));
}

fn sticky_float(window: &str, output: &str, x: i32) -> WindowFact {
    WindowFact {
        sticky: Some(true),
        transient: Some(true),
        ..fact(window, output, x)
    }
}

#[test]
fn global_unique_swap_keeps_sticky_on_physical_source() {
    let mut engine = global_unique_engine();
    let first = accepted(
        &mut engine,
        &report(1, 1, two_screens(), vec![], vec![], "", None, None),
    );
    let view_a = view_of(&first, "out-a").expect("view a");
    let view_b = view_of(&first, "out-b").expect("view b");
    assert_ne!(view_a, view_b);
    // Tiled pairs plus one sticky float per output.
    let windows = vec![
        fact("win-a1", "out-a", 0),
        fact("win-a2", "out-a", 100),
        sticky_float("win-as", "out-a", 300),
        fact("win-b1", "out-b", 800),
        fact("win-b2", "out-b", 900),
        sticky_float("win-bs", "out-b", 1100),
    ];
    accepted(
        &mut engine,
        &report(2, 2, two_screens(), windows.clone(), vec![], "", None, None),
    );
    accepted(
        &mut engine,
        &report(3, 3, two_screens(), windows.clone(), vec![], "", None, None),
    );
    let swapped = accepted(
        &mut engine,
        &report(
            4,
            4,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(view_b.clone()),
            }),
        ),
    );
    assert_eq!(view_of(&swapped, "out-a").as_deref(), Some(view_b.as_str()));
    assert_eq!(view_of(&swapped, "out-b").as_deref(), Some(view_a.as_str()));
    // Nonempty swap retains both migration flights.
    let mut ops: Vec<String> = swapped
        .transfers
        .iter()
        .filter(|t| matches!(t.kind, TransferKind::Migration))
        .map(|t| t.operation_id.clone())
        .collect();
    ops.sort();
    assert_eq!(
        ops,
        vec!["op-11-swap-a".to_owned(), "op-11-swap-b".to_owned()]
    );
    // Core members skip sticky: tiled ride Controlled at the targets.
    for (window, output, workspace) in [
        ("win-a1", "out-b", view_a.as_str()),
        ("win-a2", "out-b", view_a.as_str()),
        ("win-b1", "out-a", view_b.as_str()),
        ("win-b2", "out-a", view_b.as_str()),
    ] {
        let row = window_row(&swapped, window);
        assert_eq!(row.output.0, output, "{window}: {row:?}");
        assert_eq!(row.workspace, workspace, "{window}: {row:?}");
        assert_eq!(row.membership_authority, ScopeAuthority::Controlled);
    }
    // Session sticky stays on the physical source: exactly one row per
    // sticky on its original output, homed via the source effective view,
    // with no frame writes.
    for (window, output) in [("win-as", "out-a"), ("win-bs", "out-b")] {
        let rows: Vec<_> = swapped
            .windows
            .iter()
            .filter(|row| row.lifetime.0 == window)
            .collect();
        assert_eq!(rows.len(), 1, "{window} single row: {rows:?}");
        assert_eq!(rows[0].output.0, output, "{window}: {rows:?}");
        assert!(
            matches!(rows[0].frame_authority, ScopeAuthority::Untouched),
            "{window} no frame write: {rows:?}"
        );
    }
    // Unchanged report: no flap, flights hold, sticky rows unchanged.
    let held = accepted(
        &mut engine,
        &report(5, 5, two_screens(), windows.clone(), vec![], "", None, None),
    );
    for (window, output) in [("win-as", "out-a"), ("win-bs", "out-b")] {
        let rows: Vec<_> = held
            .windows
            .iter()
            .filter(|row| row.lifetime.0 == window)
            .collect();
        assert_eq!(rows.len(), 1, "unchanged {window}: {rows:?}");
        assert_eq!(rows[0].output.0, output);
        assert!(matches!(rows[0].frame_authority, ScopeAuthority::Untouched));
    }
    assert_eq!(
        held.transfers
            .iter()
            .filter(|t| matches!(t.kind, TransferKind::Migration))
            .count(),
        2,
        "unchanged holds: {:?}",
        held.transfers
    );
    // Arrival settles with sticky still at the physical sources.
    let arrived_windows = vec![
        fact("win-a1", "out-b", 800),
        fact("win-a2", "out-b", 900),
        sticky_float("win-as", "out-a", 0),
        fact("win-b1", "out-a", 0),
        fact("win-b2", "out-a", 100),
        sticky_float("win-bs", "out-b", 800),
    ];
    let arrived = accepted(
        &mut engine,
        &report(6, 6, two_screens(), arrived_windows, vec![], "", None, None),
    );
    assert!(
        arrived.transfers.is_empty(),
        "arrival settles: {:?}",
        arrived.transfers
    );
    for (window, output) in [("win-as", "out-a"), ("win-bs", "out-b")] {
        let rows: Vec<_> = arrived
            .windows
            .iter()
            .filter(|row| row.lifetime.0 == window)
            .collect();
        assert_eq!(rows.len(), 1, "arrived {window}: {rows:?}");
        assert_eq!(rows[0].output.0, output);
    }
}

fn sticky_rows<'a>(
    reply: &'a crate::world_report::WorldReplyV4,
    window: &str,
) -> Vec<&'a crate::world_report::WindowDesire> {
    reply
        .windows
        .iter()
        .filter(|row| row.lifetime.0 == window)
        .collect()
}

#[test]
fn global_unique_swap_sticky_only_side_keeps_both_rows() {
    // A carries tiled plus a sticky float; B carries only a sticky float
    // (rootless empty domain after stripping). Neither side may refuse,
    // and both physical outputs retain exactly one sticky row.
    let mut engine = global_unique_engine();
    let first = accepted(
        &mut engine,
        &report(1, 1, two_screens(), vec![], vec![], "", None, None),
    );
    let _view_a = view_of(&first, "out-a").expect("view a");
    let view_b = view_of(&first, "out-b").expect("view b");
    let windows = vec![
        fact("win-a1", "out-a", 0),
        sticky_float("win-as", "out-a", 300),
        sticky_float("win-bs", "out-b", 800),
    ];
    accepted(
        &mut engine,
        &report(2, 2, two_screens(), windows.clone(), vec![], "", None, None),
    );
    accepted(
        &mut engine,
        &report(3, 3, two_screens(), windows.clone(), vec![], "", None, None),
    );
    let swapped = accepted(
        &mut engine,
        &report(
            4,
            4,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(view_b.clone()),
            }),
        ),
    );
    for (window, output) in [("win-as", "out-a"), ("win-bs", "out-b")] {
        let rows = sticky_rows(&swapped, window);
        assert_eq!(rows.len(), 1, "swapped {window}: {rows:?}");
        assert_eq!(rows[0].output.0, output, "{window}: {rows:?}");
        assert!(matches!(rows[0].frame_authority, ScopeAuthority::Untouched));
    }
    let held = accepted(
        &mut engine,
        &report(5, 5, two_screens(), windows.clone(), vec![], "", None, None),
    );
    for (window, output) in [("win-as", "out-a"), ("win-bs", "out-b")] {
        let rows = sticky_rows(&held, window);
        assert_eq!(rows.len(), 1, "unchanged {window}: {rows:?}");
        assert_eq!(rows[0].output.0, output);
    }
    let arrived_windows = vec![
        fact("win-a1", "out-b", 800),
        sticky_float("win-as", "out-a", 0),
        sticky_float("win-bs", "out-b", 800),
    ];
    let arrived = accepted(
        &mut engine,
        &report(6, 6, two_screens(), arrived_windows, vec![], "", None, None),
    );
    assert!(
        arrived.transfers.is_empty(),
        "arrival settles: {:?}",
        arrived.transfers
    );
    for (window, output) in [("win-as", "out-a"), ("win-bs", "out-b")] {
        let rows = sticky_rows(&arrived, window);
        assert_eq!(rows.len(), 1, "arrived {window}: {rows:?}");
        assert_eq!(rows[0].output.0, output);
    }
}

#[test]
fn global_unique_swap_empty_side_keeps_sticky_row() {
    // B is genuinely empty (no session at all); A carries tiled plus a
    // sticky float. The command stays accepted and the sticky rides a
    // stay derived from its own actual source session.
    let mut engine = global_unique_engine();
    let first = accepted(
        &mut engine,
        &report(1, 1, two_screens(), vec![], vec![], "", None, None),
    );
    let _view_a = view_of(&first, "out-a").expect("view a");
    let view_b = view_of(&first, "out-b").expect("view b");
    let windows = vec![
        fact("win-a1", "out-a", 0),
        sticky_float("win-as", "out-a", 300),
    ];
    accepted(
        &mut engine,
        &report(2, 2, two_screens(), windows.clone(), vec![], "", None, None),
    );
    accepted(
        &mut engine,
        &report(3, 3, two_screens(), windows.clone(), vec![], "", None, None),
    );
    let swapped = accepted(
        &mut engine,
        &report(
            4,
            4,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(view_b.clone()),
            }),
        ),
    );
    let tiled: Vec<_> = swapped
        .windows
        .iter()
        .filter(|row| row.lifetime.0 == "win-a1")
        .collect();
    assert_eq!(tiled.len(), 1, "tiled row: {tiled:?}");
    assert_eq!(tiled[0].output.0, "out-b");
    let rows = sticky_rows(&swapped, "win-as");
    assert_eq!(rows.len(), 1, "swapped sticky: {rows:?}");
    assert_eq!(rows[0].output.0, "out-a", "sticky: {rows:?}");
    assert!(matches!(rows[0].frame_authority, ScopeAuthority::Untouched));
    let held = accepted(
        &mut engine,
        &report(5, 5, two_screens(), windows.clone(), vec![], "", None, None),
    );
    let rows = sticky_rows(&held, "win-as");
    assert_eq!(rows.len(), 1, "unchanged sticky: {rows:?}");
    assert_eq!(rows[0].output.0, "out-a");
    let arrived_windows = vec![
        fact("win-a1", "out-b", 800),
        sticky_float("win-as", "out-a", 0),
    ];
    let arrived = accepted(
        &mut engine,
        &report(6, 6, two_screens(), arrived_windows, vec![], "", None, None),
    );
    assert!(
        arrived.transfers.is_empty(),
        "arrival settles: {:?}",
        arrived.transfers
    );
    let rows = sticky_rows(&arrived, "win-as");
    assert_eq!(rows.len(), 1, "arrived sticky: {rows:?}");
    assert_eq!(rows[0].output.0, "out-a");
}

#[test]
fn global_unique_swap_carries_floating_side_mode_and_flights() {
    // Swapping with a floating side carries the floating mode to the new
    // output on the commit reply itself: the moved floating scope
    // publishes Untouched (never a tiled scope), the tiled side stays
    // Controlled, and both sides retain their migration flights for
    // actuation settlement. This locks the seam precondition for F2:
    // floating-target migration members must actuate rather than stall.
    let mut engine = global_unique_engine();
    let first = accepted(
        &mut engine,
        &report(1, 1, two_screens(), vec![], vec![], "", None, None),
    );
    let view_a = view_of(&first, "out-a").expect("view a");
    let view_b = view_of(&first, "out-b").expect("view b");
    assert_ne!(view_a, view_b);
    let windows = vec![fact("win-a1", "out-a", 0), fact("win-b1", "out-b", 800)];
    accepted(
        &mut engine,
        &report(2, 2, two_screens(), windows.clone(), vec![], "", None, None),
    );
    accepted(
        &mut engine,
        &report(3, 3, two_screens(), windows.clone(), vec![], "", None, None),
    );
    // Float the out-a side, then swap by selecting out-b's workspace.
    accepted(
        &mut engine,
        &report(
            4,
            4,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(11),
            Some(WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(view_a.clone()),
                tiled: false,
            }),
        ),
    );
    let swapped = accepted(
        &mut engine,
        &report(
            5,
            5,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(12),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(view_b.clone()),
            }),
        ),
    );
    assert_eq!(view_of(&swapped, "out-a").as_deref(), Some(view_b.as_str()));
    assert_eq!(view_of(&swapped, "out-b").as_deref(), Some(view_a.as_str()));
    // The floating mode followed its id across the swap.
    let moved = swapped
        .workspaces
        .iter()
        .find(|row| row.id == view_a)
        .expect("moved floating row");
    assert_eq!(moved.output.0, "out-b");
    assert_eq!(
        moved.tiling_mode,
        crate::world_report::TilingMode::Floating,
        "floating mode follows the id: {moved:?}"
    );
    let scope_status = |output: &str, workspace: &str| {
        swapped
            .scopes
            .iter()
            .find(|status| {
                status
                    .scope
                    .covers_workspace(&OutputId(output.to_owned()), workspace)
            })
            .unwrap_or_else(|| panic!("missing scope {output}/{workspace}"))
            .authority
    };
    assert_eq!(scope_status("out-b", &view_a), ScopeAuthority::Untouched);
    assert_eq!(scope_status("out-a", &view_b), ScopeAuthority::Controlled);
    // Both sides retain migration flights for actuation settlement.
    let mut ops: Vec<String> = swapped
        .transfers
        .iter()
        .filter(|t| matches!(t.kind, TransferKind::Migration))
        .map(|t| t.operation_id.clone())
        .collect();
    ops.sort();
    assert_eq!(
        ops,
        vec!["op-12-swap-a".to_owned(), "op-12-swap-b".to_owned()]
    );
    for (window, output, workspace) in [
        ("win-a1", "out-b", view_a.as_str()),
        ("win-b1", "out-a", view_b.as_str()),
    ] {
        let row = window_row(&swapped, window);
        assert_eq!(row.output.0, output, "{window}: {row:?}");
        assert_eq!(row.workspace, workspace, "{window}: {row:?}");
        assert_eq!(row.membership_authority, ScopeAuthority::Controlled);
    }
}

#[test]
fn global_unique_swap_secondary_unknown_sticky_both_ways() {
    // A null sticky fact reported on the proved secondary (out-b under
    // proved primary out-a, non-host-owned native sticky) does not
    // refuse the swap, whichever side requests it.
    for request_on_b in [false, true] {
        let mut engine = global_unique_engine();
        let first = accepted(
            &mut engine,
            &report(1, 1, two_screens(), vec![], vec![], "", None, None),
        );
        let view_a = view_of(&first, "out-a").expect("view a");
        let view_b = view_of(&first, "out-b").expect("view b");
        let windows = vec![fact("win-a1", "out-a", 0), fact("win-b1", "out-b", 800)];
        accepted(
            &mut engine,
            &report(2, 2, two_screens(), windows.clone(), vec![], "", None, None),
        );
        // Stage the secondary unknown-sticky fact under a proved primary.
        let mut unknown_b = fact("win-b1", "out-b", 800);
        unknown_b.sticky = None;
        let mut stage = report(
            3,
            3,
            two_screens(),
            vec![fact("win-a1", "out-a", 0), unknown_b],
            vec![],
            "",
            None,
            None,
        );
        stage.primary_output = Some(OutputId("out-a".to_owned()));
        accepted(&mut engine, &stage);
        let (output, workspace) = if request_on_b {
            (OutputId("out-b".to_owned()), view_a.clone())
        } else {
            (OutputId("out-a".to_owned()), view_b.clone())
        };
        let mut swap_report = report(
            4,
            4,
            two_screens(),
            vec![fact("win-a1", "out-a", 0), {
                let mut row = fact("win-b1", "out-b", 800);
                row.sticky = None;
                row
            }],
            vec![],
            "",
            Some(12),
            Some(WorldCommand::SelectWorkspace {
                output,
                workspace: crate::directional::WorkspaceId(workspace),
            }),
        );
        swap_report.primary_output = Some(OutputId("out-a".to_owned()));
        let swapped = accepted(&mut engine, &swap_report);
        assert_eq!(
            view_of(&swapped, "out-a").as_deref(),
            Some(view_b.as_str()),
            "request_on_b={request_on_b}: out-a takes view_b"
        );
        assert_eq!(
            view_of(&swapped, "out-b").as_deref(),
            Some(view_a.as_str()),
            "request_on_b={request_on_b}: out-b takes view_a"
        );
        let row_b = window_row(&swapped, "win-b1");
        assert_eq!(
            row_b.output.0, "out-a",
            "request_on_b={request_on_b}: {row_b:?}"
        );
        assert_eq!(
            row_b.workspace, view_b,
            "request_on_b={request_on_b}: {row_b:?}"
        );
        assert!(
            swapped
                .transfers
                .iter()
                .any(|transfer| transfer.kind == TransferKind::Migration),
            "request_on_b={request_on_b}: swap flights retained: {:?}",
            swapped.transfers
        );
    }
}
#[test]
fn global_unique_swap_failed_stay_keeps_world_unchanged() {
    use std::collections::BTreeSet;

    use crate::world_commands::CommandApplied;
    use crate::world_engine::{KIND_MIGRATION, MSG_MIGRATION};

    // A carries tiled plus a sticky float; B is genuinely empty (no
    // domain), so the B-side sticky stay derives from the A source.
    let mut engine = global_unique_engine();
    let first = accepted(
        &mut engine,
        &report(1, 1, two_screens(), vec![], vec![], "", None, None),
    );
    let view_a = view_of(&first, "out-a").expect("view a");
    let view_b = view_of(&first, "out-b").expect("view b");
    let windows = vec![
        fact("win-a1", "out-a", 0),
        sticky_float("win-as", "out-a", 300),
    ];
    accepted(
        &mut engine,
        &report(2, 2, two_screens(), windows.clone(), vec![], "", None, None),
    );
    // Stage an unknown-sticky fact on win-a1 so the swap refuses atomically
    // before any world/layout commit.
    let mut unknown_sticky = fact("win-a1", "out-a", 0);
    unknown_sticky.sticky = None;
    accepted(
        &mut engine,
        &report(
            3,
            3,
            two_screens(),
            vec![unknown_sticky, sticky_float("win-as", "out-a", 300)],
            vec![],
            "",
            None,
            None,
        ),
    );
    let src_a = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: crate::directional::WorkspaceId(view_a.clone()),
    };
    let src_b = crate::session::DomainKey {
        output: OutputId("out-b".to_owned()),
        workspace: crate::directional::WorkspaceId(view_b.clone()),
    };
    let tgt_a = crate::session::DomainKey {
        output: OutputId("out-b".to_owned()),
        workspace: crate::directional::WorkspaceId(view_a.clone()),
    };
    let tgt_b = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: crate::directional::WorkspaceId(view_b.clone()),
    };
    assert!(!engine.world.layout().contains_domain(&src_b));
    let before_tiled: Vec<_> = engine
        .world
        .layout()
        .tiled_windows(&src_a)
        .cloned()
        .collect();
    let before_exceptions: Vec<_> = engine
        .world
        .layout()
        .exception_windows_with_flags(&src_a)
        .collect();
    let before_tree = engine.world.layout().tree(&src_a).cloned();
    let before_focus = engine.world.layout().focus_leaf(&src_a).cloned();
    let before_rev = engine.world.layout().accepted_revision(&src_a);

    // Snapshot world state before the refused swap.
    let mapping = engine.world.workspace.mapping.clone();
    let views = engine.world.workspace.views.clone();
    let history = engine.world.workspace.history.clone();
    let members = engine.world.workspace.members.clone();
    let tiling = engine.world.workspace.tiling.clone();
    let floating = engine.world.floating_scopes.clone();
    let retained = engine.world.settlement.retained.clone();

    let swap_report = report(
        4,
        4,
        two_screens(),
        windows.clone(),
        vec![],
        "",
        Some(12),
        Some(WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(view_b.clone()),
        }),
    );
    let held = BTreeSet::new();
    match engine.tx(|tx| {
        tx.execute_command(
            &test_issue(&swap_report),
            12,
            swap_report.command.as_ref().expect("command"),
            &held,
            None,
            None,
        )
    }) {
        CommandApplied::Rejected { kind, message } => {
            assert_eq!(kind, KIND_MIGRATION);
            assert_eq!(message, MSG_MIGRATION);
        }
        CommandApplied::Effect(_) | CommandApplied::NoEffect => {
            panic!("refused swap must reject");
        }
        CommandApplied::RedundantDetached(_) => {
            panic!("refused swap must reject, not redundant-detach");
        }
    }
    // The refusal leaves mapping/views/history, layout domains, members, and
    // retained flights exactly as before: no partial commit.
    assert_eq!(engine.world.workspace.mapping, mapping);
    assert_eq!(engine.world.workspace.views, views);
    assert_eq!(engine.world.workspace.history, history);
    assert_eq!(engine.world.workspace.members, members);
    assert_eq!(engine.world.workspace.tiling, tiling);
    assert_eq!(engine.world.floating_scopes, floating);
    assert_eq!(engine.world.settlement.retained, retained);
    assert!(!engine.world.layout().contains_domain(&tgt_a));
    assert!(!engine.world.layout().contains_domain(&tgt_b));
    assert!(!engine.world.layout().contains_domain(&src_b));
    assert_eq!(
        engine
            .world
            .layout()
            .tiled_windows(&src_a)
            .cloned()
            .collect::<Vec<_>>(),
        before_tiled
    );
    assert_eq!(
        engine
            .world
            .layout()
            .exception_windows_with_flags(&src_a)
            .collect::<Vec<_>>(),
        before_exceptions
    );
    assert_eq!(engine.world.layout().tree(&src_a).cloned(), before_tree);
    assert_eq!(
        engine.world.layout().focus_leaf(&src_a).cloned(),
        before_focus
    );
    assert_eq!(engine.world.layout().accepted_revision(&src_a), before_rev);

    // Restore proven sticky=false on win-a1: the successful sessionless-B
    // stay path works through the public boundary.
    accepted(
        &mut engine,
        &report(4, 4, two_screens(), windows.clone(), vec![], "", None, None),
    );
    let swapped = accepted(
        &mut engine,
        &report(
            5,
            5,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(12),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(view_b.clone()),
            }),
        ),
    );
    assert_eq!(view_of(&swapped, "out-a").as_deref(), Some(view_b.as_str()));
    assert_eq!(view_of(&swapped, "out-b").as_deref(), Some(view_a.as_str()));
    let tiled: Vec<_> = swapped
        .windows
        .iter()
        .filter(|row| row.lifetime.0 == "win-a1")
        .collect();
    assert_eq!(tiled.len(), 1, "tiled row: {tiled:?}");
    assert_eq!(tiled[0].output.0, "out-b");
    assert_eq!(tiled[0].workspace, view_a);
    assert_eq!(tiled[0].membership_authority, ScopeAuthority::Controlled);
    let sticky = sticky_rows(&swapped, "win-as");
    assert_eq!(sticky.len(), 1, "swapped sticky: {sticky:?}");
    assert_eq!(sticky[0].output.0, "out-a");
    assert!(matches!(
        sticky[0].frame_authority,
        ScopeAuthority::Untouched
    ));
    let arrived = accepted(
        &mut engine,
        &report(
            6,
            6,
            two_screens(),
            vec![
                fact("win-a1", "out-b", 800),
                sticky_float("win-as", "out-a", 0),
            ],
            vec![],
            "",
            None,
            None,
        ),
    );
    assert!(
        arrived.transfers.is_empty(),
        "arrival settles: {:?}",
        arrived.transfers
    );
    let sticky = sticky_rows(&arrived, "win-as");
    assert_eq!(sticky.len(), 1, "arrived sticky: {sticky:?}");
    assert_eq!(sticky[0].output.0, "out-a");
}

#[test]
fn global_unique_swap_occupied_current_emits_destination_remembered_focus() {
    // R-WS-09 over the global-unique swap path (occupied <-> occupied):
    // stale pre-command report, absent view echoes. The requested output
    // lands on the occupied target, so the reply carries one explicit
    // focus effect to that destination's remembered leaf.
    let mut engine = global_unique_engine();
    let first = accepted(
        &mut engine,
        &report(1, 1, two_screens(), vec![], vec![], "", None, None),
    );
    let view_a = view_of(&first, "out-a").expect("view a");
    let view_b = view_of(&first, "out-b").expect("view b");
    assert_ne!(view_a, view_b);
    let windows = vec![
        fact("win-a1", "out-a", 0),
        fact("win-a2", "out-a", 100),
        fact("win-b1", "out-b", 800),
        fact("win-b2", "out-b", 900),
    ];
    accepted(
        &mut engine,
        &report(2, 2, two_screens(), windows.clone(), vec![], "", None, None),
    );
    accepted(
        &mut engine,
        &report(
            3,
            3,
            two_screens(),
            windows.clone(),
            vec![],
            "win-a2",
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(
            4,
            4,
            two_screens(),
            windows.clone(),
            vec![],
            "win-b1",
            None,
            None,
        ),
    );
    let swapped = accepted(
        &mut engine,
        &report(
            5,
            5,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(view_b.clone()),
            }),
        ),
    );
    assert_eq!(view_of(&swapped, "out-a").as_deref(), Some(view_b.as_str()));
    assert_eq!(view_of(&swapped, "out-b").as_deref(), Some(view_a.as_str()));
    let request = swapped
        .focus_request
        .as_ref()
        .expect("retained focus request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b1"
    );
    assert_eq!(request.id, format!("focus-{}", swapped.state_revision));
    assert_eq!(request.issued_revision, swapped.state_revision);
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );
    assert_eq!(request.cmd_seq, Some(11));
}

#[test]
fn global_unique_swap_empty_current_emits_destination_remembered_focus() {
    // Empty current (out-a) swaps with the occupied other side: same stale
    // pre-command shape, absent echoes. The requested output lands on the
    // occupied target, so its remembered leaf focuses.
    let mut engine = global_unique_engine();
    let first = accepted(
        &mut engine,
        &report(1, 1, two_screens(), vec![], vec![], "", None, None),
    );
    let view_a = view_of(&first, "out-a").expect("view a");
    let view_b = view_of(&first, "out-b").expect("view b");
    assert_ne!(view_a, view_b);
    let windows = vec![fact("win-b1", "out-b", 800), fact("win-b2", "out-b", 900)];
    accepted(
        &mut engine,
        &report(2, 2, two_screens(), windows.clone(), vec![], "", None, None),
    );
    accepted(
        &mut engine,
        &report(
            3,
            3,
            two_screens(),
            windows.clone(),
            vec![],
            "win-b1",
            None,
            None,
        ),
    );
    let swapped = accepted(
        &mut engine,
        &report(
            4,
            4,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(view_b.clone()),
            }),
        ),
    );
    assert_eq!(view_of(&swapped, "out-a").as_deref(), Some(view_b.as_str()));
    assert_eq!(view_of(&swapped, "out-b").as_deref(), Some(view_a.as_str()));
    let request = swapped
        .focus_request
        .as_ref()
        .expect("retained focus request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b1"
    );
    assert_eq!(request.id, format!("focus-{}", swapped.state_revision));
    assert_eq!(request.issued_revision, swapped.state_revision);
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );
    assert_eq!(request.cmd_seq, Some(11));
}

#[test]
fn global_unique_swap_to_empty_stays_quiet() {
    // No-memory control: the requested output lands on the empty side, so
    // no remembered window exists and the swap stays quiet.
    let mut engine = global_unique_engine();
    let first = accepted(
        &mut engine,
        &report(1, 1, two_screens(), vec![], vec![], "", None, None),
    );
    let view_a = view_of(&first, "out-a").expect("view a");
    let view_b = view_of(&first, "out-b").expect("view b");
    assert_ne!(view_a, view_b);
    let windows = vec![fact("win-a1", "out-a", 0)];
    accepted(
        &mut engine,
        &report(2, 2, two_screens(), windows.clone(), vec![], "", None, None),
    );
    accepted(
        &mut engine,
        &report(
            3,
            3,
            two_screens(),
            windows.clone(),
            vec![],
            "win-a1",
            None,
            None,
        ),
    );
    let swapped = accepted(
        &mut engine,
        &report(
            4,
            4,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(view_b.clone()),
            }),
        ),
    );
    assert_eq!(view_of(&swapped, "out-a").as_deref(), Some(view_b.as_str()));
    assert_eq!(view_of(&swapped, "out-b").as_deref(), Some(view_a.as_str()));
}

#[test]
fn global_unique_swap_minimized_incoming_and_outgoing_rows_stay_unique() {
    // Incoming minimized on out-b (b1 minimized, b2 focused tiled) swapped
    // onto out-a (a1, a2 tiled): B2 keeps controlled focus at A/ws-2, B1
    // stays genuinely Minimized at A/ws-2, and A1/A2 move to controlled B/ws-1
    // with allocations, with exactly one row per window.
    let mut engine = global_unique_engine();
    let base = accepted(
        &mut engine,
        &report(1, 1, two_screens(), vec![], vec![], "", None, None),
    );
    let view_a = view_of(&base, "out-a").expect("out-a view");
    let view_b = view_of(&base, "out-b").expect("out-b view");
    assert_ne!(view_a, view_b);

    let windows = vec![
        fact("win-a1", "out-a", 0),
        fact("win-a2", "out-a", 400),
        minimized_fact("win-b1", "out-b"),
        fact("win-b2", "out-b", 800),
    ];
    accepted(
        &mut engine,
        &report(
            2,
            2,
            two_screens(),
            windows.clone(),
            vec![],
            "win-b2",
            None,
            None,
        ),
    );

    let swapped = accepted(
        &mut engine,
        &report(
            3,
            3,
            two_screens(),
            windows,
            vec![],
            "win-b2",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(view_b.clone()),
            }),
        ),
    );
    assert_eq!(view_of(&swapped, "out-a").as_deref(), Some(view_b.as_str()));
    assert_eq!(view_of(&swapped, "out-b").as_deref(), Some(view_a.as_str()));
    assert_eq!(
        swapped.windows.len(),
        4,
        "exactly one row per window: {:?}",
        swapped.windows
    );
    for name in ["win-a1", "win-a2"] {
        let row = window_row(&swapped, name);
        assert_eq!(
            row.membership_authority,
            ScopeAuthority::Controlled,
            "{name}: {row:?}"
        );
        assert_eq!(row.output.0, "out-b", "{name}: {row:?}");
        assert_eq!(row.workspace, view_a, "{name}: {row:?}");
        assert!(
            row.allocation.is_some(),
            "{name} must have allocation: {row:?}"
        );
    }
    let b1 = window_row(&swapped, "win-b1");
    assert_eq!(
        b1.membership_authority,
        ScopeAuthority::Controlled,
        "win-b1: {b1:?}"
    );
    assert_eq!(
        b1.frame_authority,
        ScopeAuthority::Hold(crate::world_report::HoldReason::Minimized),
        "win-b1: {b1:?}"
    );
    assert_eq!(b1.output.0, "out-a", "win-b1: {b1:?}");
    assert_eq!(b1.workspace, view_b, "win-b1: {b1:?}");
    assert!(
        b1.allocation.is_none(),
        "win-b1 minimized has no allocation: {b1:?}"
    );
    let b2 = window_row(&swapped, "win-b2");
    assert_eq!(
        b2.membership_authority,
        ScopeAuthority::Controlled,
        "win-b2: {b2:?}"
    );
    assert_eq!(
        b2.frame_authority,
        ScopeAuthority::Controlled,
        "win-b2: {b2:?}"
    );
    assert_eq!(b2.output.0, "out-a", "win-b2: {b2:?}");
    assert_eq!(b2.workspace, view_b, "win-b2: {b2:?}");
    assert!(
        b2.allocation.is_some(),
        "win-b2 must have allocation: {b2:?}"
    );
    assert_eq!(
        swapped.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-b2"),
        "B2 keeps controlled focus at A/ws-2: {:?}",
        swapped.focus_request
    );

    // Outgoing minimized on out-a (a1 minimized, a2 tiled) swapped onto
    // out-b (b1, b2 tiled): A1 stays genuinely Minimized at B/ws-1, A2
    // stays Controlled at B/ws-1 with allocation, B1/B2 move to A/ws-2.
    let mut out_engine = global_unique_engine();
    let out_base = accepted(
        &mut out_engine,
        &report(1, 1, two_screens(), vec![], vec![], "", None, None),
    );
    let ov_a = view_of(&out_base, "out-a").expect("out-a view");
    let ov_b = view_of(&out_base, "out-b").expect("out-b view");
    let out_windows = vec![
        minimized_fact("win-a1", "out-a"),
        fact("win-a2", "out-a", 0),
        fact("win-b1", "out-b", 800),
        fact("win-b2", "out-b", 1200),
    ];
    accepted(
        &mut out_engine,
        &report(
            2,
            2,
            two_screens(),
            out_windows.clone(),
            vec![],
            "win-a2",
            None,
            None,
        ),
    );
    let out_swapped = accepted(
        &mut out_engine,
        &report(
            3,
            3,
            two_screens(),
            out_windows,
            vec![],
            "win-a2",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(ov_b.clone()),
            }),
        ),
    );
    assert_eq!(
        out_swapped.windows.len(),
        4,
        "exactly one row per window: {:?}",
        out_swapped.windows
    );
    let oa1 = window_row(&out_swapped, "win-a1");
    assert_eq!(
        oa1.membership_authority,
        ScopeAuthority::Controlled,
        "oa1: {oa1:?}"
    );
    assert_eq!(
        oa1.frame_authority,
        ScopeAuthority::Hold(crate::world_report::HoldReason::Minimized),
        "oa1: {oa1:?}"
    );
    assert_eq!(oa1.output.0, "out-b", "oa1: {oa1:?}");
    assert_eq!(oa1.workspace, ov_a, "oa1: {oa1:?}");
    assert!(oa1.allocation.is_none(), "oa1: {oa1:?}");
    let oa2 = window_row(&out_swapped, "win-a2");
    assert_eq!(
        oa2.membership_authority,
        ScopeAuthority::Controlled,
        "oa2: {oa2:?}"
    );
    assert_eq!(
        oa2.frame_authority,
        ScopeAuthority::Controlled,
        "oa2: {oa2:?}"
    );
    assert_eq!(oa2.output.0, "out-b", "oa2: {oa2:?}");
    assert_eq!(oa2.workspace, ov_a, "oa2: {oa2:?}");
    assert!(oa2.allocation.is_some(), "oa2: {oa2:?}");
    for name in ["win-b1", "win-b2"] {
        let row = window_row(&out_swapped, name);
        assert_eq!(
            row.membership_authority,
            ScopeAuthority::Controlled,
            "{name}: {row:?}"
        );
        assert_eq!(row.output.0, "out-a", "{name}: {row:?}");
        assert_eq!(row.workspace, ov_b, "{name}: {row:?}");
        assert!(row.allocation.is_some(), "{name}: {row:?}");
    }
}

fn composed_sticky_fact(window: &str, output: &str, x: i32) -> WindowFact {
    // Composed-sticky hosts carry no native sticky fact: the raw row stays
    // null and only core's retained intent proves the lifetime.
    let mut row = fact(window, output, x);
    row.sticky = None;
    row
}

fn composed_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            native_sticky: false,
            maximize: true,
            fullscreen: true,
            ..Default::default()
        },
    )
    .expect("generation")
}

fn composed_global_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            native_sticky: false,
            maximize: true,
            fullscreen: true,
            ..Default::default()
        },
        vec![(
            "mode".to_owned(),
            crate::connection::RawSettingValue::String("global-unique".to_owned()),
        )],
    )
    .expect("generation")
}

#[test]
fn composed_sticky_global_unique_swap_keeps_only_intent_sticky_windows() {
    let mut engine = composed_global_engine();
    let first = accepted(
        &mut engine,
        &report(1, 1, two_screens(), vec![], vec![], "", None, None),
    );
    let view_a = view_of(&first, "out-a").expect("view a");
    let view_b = view_of(&first, "out-b").expect("view b");
    assert_ne!(view_a, view_b);

    let sticky = WindowId("win-sticky".to_owned());
    let plain = WindowId("win-plain".to_owned());
    let windows = vec![
        composed_sticky_fact("win-sticky", "out-b", 800),
        composed_sticky_fact("win-plain", "out-b", 900),
    ];
    // Retained intent before staging proves the composed sticky lifetime;
    // the raw rows stay null, so a raw-fact filter would mark every window
    // sticky here.
    engine
        .world
        .intent
        .restored_sticky
        .insert(sticky.clone(), false);
    accepted(
        &mut engine,
        &report(2, 2, two_screens(), windows.clone(), vec![], "", None, None),
    );
    assert_eq!(
        engine
            .world
            .staged
            .facts
            .get(&sticky)
            .and_then(|fact| fact.sticky),
        None,
        "composed route carries no native sticky fact",
    );
    assert!(engine.tx_ro(|tx| tx.derived_for(&sticky).sticky));
    assert!(!engine.tx_ro(|tx| tx.derived_for(&plain).sticky));

    // Swap the two views by selecting B on out-a. The composed sticky
    // window stays physical on out-b under the workspace arriving there;
    // the plain window moves to out-a. A raw-fact sticky set would treat
    // the plain window as sticky too and keep it on out-b.
    let swapped = accepted(
        &mut engine,
        &report(
            3,
            3,
            two_screens(),
            windows,
            vec![],
            "",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(view_b.clone()),
            }),
        ),
    );
    assert_eq!(view_of(&swapped, "out-a").as_deref(), Some(view_b.as_str()));
    assert_eq!(view_of(&swapped, "out-b").as_deref(), Some(view_a.as_str()));
    let plain_row = window_row(&swapped, "win-plain");
    assert_eq!(
        (plain_row.output.0.as_str(), plain_row.workspace.as_str()),
        ("out-a", view_b.as_str()),
        "composed non-sticky member swaps: {plain_row:?}",
    );
    let sticky_row = window_row(&swapped, "win-sticky");
    assert_eq!(
        (sticky_row.output.0.as_str(), sticky_row.workspace.as_str()),
        ("out-b", view_a.as_str()),
        "composed sticky window stays physical: {sticky_row:?}",
    );
    // Presentation is not enough: the single-owner membership home must
    // honour the same split. The composed sticky lifetime keeps its
    // all-desktop anchor while the plain lifetime rekeys with the swap.
    assert_eq!(
        engine.tx_ro(|tx| tx.core_homing(&sticky)),
        Some(crate::session::DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: crate::directional::WorkspaceId(view_b.clone()),
        }),
        "composed sticky home never follows the swap",
    );
    assert_eq!(
        engine.tx_ro(|tx| tx.core_homing(&plain)),
        Some(crate::session::DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(view_b.clone()),
        }),
        "composed non-sticky home rekeys with the swap",
    );
}

#[test]
fn composed_sticky_hidden_lane_migration_excludes_sticky_and_carries_plain() {
    let mut engine = composed_engine();
    let sticky = WindowId("win-sticky".to_owned());
    let plain = WindowId("win-plain".to_owned());
    engine
        .world
        .intent
        .restored_sticky
        .insert(sticky.clone(), false);
    let mut tiled = fact("win-tiled", "out-a", 0);
    tiled.sticky = None;
    let mut sticky_hidden = minimized_fact("win-sticky", "out-a");
    sticky_hidden.sticky = None;
    let mut plain_hidden = minimized_fact("win-plain", "out-a");
    plain_hidden.sticky = None;
    let windows = vec![tiled, sticky_hidden, plain_hidden];
    let first = accepted(
        &mut engine,
        &report(1, 1, two_screens(), windows.clone(), vec![], "", None, None),
    );
    let view_a = view_of(&first, "out-a").expect("view a");
    assert!(engine.tx_ro(|tx| tx.derived_for(&sticky).sticky));
    assert!(!engine.tx_ro(|tx| tx.derived_for(&plain).sticky));
    assert!(engine.tx_ro(|tx| tx.derived_for(&sticky).hidden));
    assert!(engine.tx_ro(|tx| tx.derived_for(&plain).hidden));

    let migration = report(
        2,
        2,
        two_screens(),
        windows,
        vec![],
        "",
        Some(11),
        Some(WorldCommand::MigrateWorkspace {
            source_output: OutputId("out-a".to_owned()),
            target_output: OutputId("out-b".to_owned()),
            workspace: crate::directional::WorkspaceId(view_a.clone()),
        }),
    );
    let (reply, settlements) = match engine.handle_report(&migration, &[]) {
        (WorldOutcome::Accepted(reply), settlements) => (reply, settlements),
        (other, _) => panic!("expected accepted migration, got {other:?}"),
    };
    let Some(CommandDisposition::Executed(Some(CommandResult::Migration { members, .. }))) =
        settlements
            .first()
            .map(|settlement| settlement.disposition.clone())
    else {
        panic!("expected migration provenance, got {settlements:?}");
    };
    assert!(
        members.contains(&WindowId("win-tiled".to_owned())),
        "tiled member carried: {members:?}",
    );
    assert!(
        members.contains(&plain),
        "composed non-sticky hidden-lane lifetime is carried: {members:?}",
    );
    assert!(
        !members.contains(&sticky),
        "composed sticky hidden-lane lifetime stays physical: {members:?}",
    );

    // Single-owner membership homes: the composed sticky lifetime keeps
    // its all-desktop anchor while the ordinary hidden-lane and tiled
    // lifetimes rekey onto the destination under the same logical id.
    assert_eq!(
        engine.tx_ro(|tx| tx.core_homing(&sticky)),
        Some(crate::session::DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(view_a.clone()),
        }),
        "composed sticky home never follows the migration",
    );
    assert_eq!(
        engine.tx_ro(|tx| tx.core_homing(&plain)),
        Some(crate::session::DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: crate::directional::WorkspaceId(view_a.clone()),
        }),
        "composed non-sticky hidden-lane home rekeys onto the destination",
    );
    assert_eq!(
        engine.tx_ro(|tx| tx.core_homing(&WindowId("win-tiled".to_owned()))),
        Some(crate::session::DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: crate::directional::WorkspaceId(view_a.clone()),
        }),
        "tiled home rekeys onto the destination",
    );

    // Published rows agree with the membership homes: the sticky lifetime
    // still publishes on its anchor output, the plain hidden-lane lifetime
    // publishes at the migration destination.
    let sticky_row = window_row(&reply, "win-sticky");
    assert_eq!(
        (sticky_row.output.0.as_str(), sticky_row.workspace.as_str()),
        ("out-a", view_a.as_str()),
        "composed sticky row keeps its anchor output: {sticky_row:?}",
    );
    let plain_row = window_row(&reply, "win-plain");
    assert_eq!(
        (plain_row.output.0.as_str(), plain_row.workspace.as_str()),
        ("out-b", view_a.as_str()),
        "hidden-lane plain row follows the migration: {plain_row:?}",
    );
}

fn ring_ids_of(reply: &crate::world_report::WorldReplyV4, output: &str) -> Vec<String> {
    let mut rows: Vec<_> = reply
        .workspaces
        .iter()
        .filter(|row| row.output.0 == output)
        .collect();
    rows.sort_by_key(|row| row.order);
    rows.iter().map(|row| row.id.clone()).collect()
}

/// Two GlobalUnique outputs, one tiled window each on its current
/// workspace, with paired observed/logical history primed one switch
/// deep through production selects: current `ring[0]`, previous
/// (observed and logical) `ring[1]` on each output.
fn swap_history_scene() -> (WorldEngine, Vec<String>, Vec<String>, Vec<WindowFact>) {
    let mut engine = global_unique_engine();
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)];
    let first = accepted(
        &mut engine,
        &report(1, 1, two_screens(), vec![], vec![], "", None, None),
    );
    let settled = accepted(
        &mut engine,
        &report(
            2,
            2,
            two_screens(),
            windows.clone(),
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let home_a = view_of(&settled, "out-a").expect("view a");
    let home_b = view_of(&settled, "out-b").expect("view b");
    assert_eq!(view_of(&first, "out-a").as_deref(), Some(home_a.as_str()));
    // Prime out-b: select its trailing spare, switch back, calm report.
    let trailed = accepted(
        &mut engine,
        &report(
            3,
            3,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(10),
            Some(WorldCommand::SelectTrailing {
                output: Some(OutputId("out-b".to_owned())),
            }),
        ),
    );
    let ring_b = ring_ids_of(&trailed, "out-b");
    assert!(ring_b.len() >= 2, "out-b ring carries a spare: {ring_b:?}");
    let spare_b = ring_b[1].clone();
    assert_ne!(spare_b, home_b);
    accepted(
        &mut engine,
        &report(
            4,
            4,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(11),
            Some(swap_command("out-b", &home_b)),
        ),
    );
    accepted(
        &mut engine,
        &report(5, 5, two_screens(), windows.clone(), vec![], "", None, None),
    );
    // Prime out-a the same way against its spare.
    let ring_a = ring_ids_of(&settled, "out-a");
    assert!(ring_a.len() >= 2, "out-a ring carries a spare: {ring_a:?}");
    let spare_a = ring_a[1].clone();
    accepted(
        &mut engine,
        &report(
            6,
            6,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(12),
            Some(swap_command("out-a", &spare_a)),
        ),
    );
    accepted(
        &mut engine,
        &report(
            7,
            7,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(13),
            Some(swap_command("out-a", &home_a)),
        ),
    );
    let calm = accepted(
        &mut engine,
        &report(8, 8, two_screens(), windows.clone(), vec![], "", None, None),
    );
    assert_eq!(view_of(&calm, "out-a").as_deref(), Some(home_a.as_str()));
    assert_eq!(view_of(&calm, "out-b").as_deref(), Some(home_b.as_str()));
    for (output, spare, home) in [("out-a", &spare_a, &home_a), ("out-b", &spare_b, &home_b)] {
        assert_eq!(
            engine.world.workspace.history.previous(output),
            Some(spare.clone()),
            "{output} observed previous primed"
        );
        assert_eq!(
            engine.world.workspace.history.baseline(output),
            Some(home.clone()),
            "{output} observed baseline primed"
        );
        assert_eq!(
            engine.world.workspace.history.logical_previous(output),
            Some(spare.clone()),
            "{output} logical previous primed"
        );
    }
    (engine, ring_a, ring_b, windows)
}

fn swap_command(output: &str, workspace: &str) -> WorldCommand {
    WorldCommand::SelectWorkspace {
        output: OutputId(output.to_owned()),
        workspace: crate::directional::WorkspaceId(workspace.to_owned()),
    }
}

/// Late completion: a report landing before the swap members arrive
/// must not advance observed history. The observed pair changes only
/// on native proof (arrival), so baseline/previous survive the
/// unproved swapped view exactly as the swap execution left them.
#[test]
fn global_unique_swap_observed_history_waits_for_arrival_proof() {
    let (mut engine, ring_a, ring_b, windows) = swap_history_scene();
    let swapped = accepted(
        &mut engine,
        &report(
            9,
            9,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(20),
            Some(swap_command("out-a", &ring_b[0])),
        ),
    );
    assert_eq!(
        view_of(&swapped, "out-a").as_deref(),
        Some(ring_b[0].as_str())
    );
    assert_eq!(
        view_of(&swapped, "out-b").as_deref(),
        Some(ring_a[0].as_str())
    );
    assert_eq!(
        engine.world.workspace.history.baseline("out-a"),
        Some(ring_a[0].clone()),
        "execution leaves observed history untouched"
    );

    // Late report: members still observed on their source outputs.
    let late = accepted(
        &mut engine,
        &report(
            10,
            10,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            None,
            None,
        ),
    );
    assert_eq!(view_of(&late, "out-a").as_deref(), Some(ring_b[0].as_str()));
    assert_eq!(
        engine.world.workspace.history.baseline("out-a"),
        Some(ring_a[0].clone()),
        "unproved swap must not advance observed baseline on out-a"
    );
    assert_eq!(
        engine.world.workspace.history.previous("out-a"),
        Some(ring_a[1].clone()),
        "unproved swap must not wipe observed previous on out-a"
    );
    assert_eq!(
        engine.world.workspace.history.baseline("out-b"),
        Some(ring_b[0].clone()),
        "unproved swap must not advance observed baseline on out-b"
    );
    assert_eq!(
        engine.world.workspace.history.previous("out-b"),
        Some(ring_b[1].clone()),
        "unproved swap must not wipe observed previous on out-b"
    );

    // Arrival proof settles the flights and records the observed pair.
    let arrived_windows = vec![fact("win-a", "out-b", 800), fact("win-b", "out-a", 0)];
    let arrived = accepted(
        &mut engine,
        &report(
            11,
            11,
            two_screens(),
            arrived_windows,
            vec![],
            "",
            None,
            None,
        ),
    );
    assert!(
        arrived.transfers.is_empty(),
        "arrival settles: {:?}",
        arrived.transfers
    );
    assert_eq!(
        engine.world.workspace.history.baseline("out-a"),
        Some(ring_b[0].clone()),
        "arrival proof records the observed baseline"
    );
    assert_eq!(
        engine.world.workspace.history.baseline("out-b"),
        Some(ring_a[0].clone()),
        "arrival proof records the observed baseline"
    );
}

fn member_refused_swap(
    op: &str,
    window: &str,
    source_output: &str,
    target_output: &str,
    workspace: &str,
) -> MemberAttempt {
    let source = WorkspaceRef::Logical {
        output: OutputId(source_output.to_owned()),
        workspace: crate::directional::WorkspaceId(workspace.to_owned()),
    };
    MemberAttempt {
        operation_id: op.to_owned(),
        window: WindowId(window.to_owned()),
        target_output: OutputId(target_output.to_owned()),
        target_workspace: workspace.to_owned(),
        disposition: FrameSetter::Refused.into(),
        pre: Some(source.clone()),
        post: Some(source),
        attempt_ms: 5,
    }
}

/// Partial swap failure: one flight refuses and rolls back while the
/// other half arrives. The arrived unit (`ring_b[0]`, homed on out-a
/// by the arrived flight) must stay shown on out-a: no display may
/// end up showing a workspace outside its own ring, and the refused
/// half's rollback reconcile must never leave an output whose logical
/// Previous equals the workspace it is already showing (that toggle
/// is no toggle at all).
#[test]
fn global_unique_swap_partial_failure_never_previous_equals_current() {
    let (mut engine, ring_a, ring_b, _windows) = swap_history_scene();
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)];
    accepted(
        &mut engine,
        &report(
            9,
            9,
            two_screens(),
            windows,
            vec![],
            "",
            Some(20),
            Some(swap_command("out-a", &ring_b[0])),
        ),
    );
    // swap-a refused (win-a stays out-a); swap-b arrives (win-b on out-a).
    let mut failed = report(
        10,
        10,
        two_screens(),
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 0)],
        vec![],
        "",
        None,
        None,
    );
    failed.member_attempts = vec![member_refused_swap(
        "op-20-swap-a",
        "win-a",
        "out-a",
        "out-b",
        &ring_a[0],
    )];
    let reply = accepted(&mut engine, &failed);
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(ring_b[0].as_str()),
        "arrived half stays visible on out-a after the refused half rolls back"
    );
    assert_eq!(
        view_of(&reply, "out-b").as_deref(),
        Some(ring_b[1].as_str()),
        "out-b falls back to its ring head"
    );
    assert!(
        reply.transfers.is_empty(),
        "settled swap legs publish nothing: {:?}",
        reply.transfers
    );
    for output in ["out-a", "out-b"] {
        let ring = ring_ids_of(&reply, output);
        let view = view_of(&reply, output).expect("view present");
        assert!(
            ring.iter().any(|id| id == &view),
            "{output} shows {view} outside its ring {ring:?}"
        );
    }
    for output in ["out-a", "out-b"] {
        assert_ne!(
            engine
                .world
                .workspace
                .history
                .logical_previous(output)
                .as_deref(),
            engine.world.workspace.views.get(output).map(String::as_str),
            "{output}: logical Previous must never equal the shown workspace"
        );
    }
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-b"),
        None,
        "the display whose reconciled previous equalled its shown \
         workspace has no toggle instead"
    );
}

/// A refused swap leg rolls back during settlement, before commands
/// run, rekeying its members home. That settlement move is not a
/// command-made home: when a rolled-back member natively moved to
/// the other display in the same report, a workspace click in that
/// report must judge the window by this report's placement (staged
/// homing), not by the rollback's rekeyed home.
#[test]
fn refused_swap_rollback_home_does_not_override_native_move_for_click() {
    let (mut engine, ring_a, ring_b, _windows) = swap_history_scene();
    accepted(
        &mut engine,
        &report(
            31,
            31,
            two_screens(),
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
            vec![],
            "",
            Some(40),
            Some(swap_command("out-a", &ring_b[0])),
        ),
    );
    // Admit win-a2 on out-b while the swap is in flight: membership
    // homes it in the workspace out-b now shows, but the retained
    // swap flight (frozen at commit) does not carry it.
    let mut admitted_a2 = fact("win-a2", "out-b", 800);
    admitted_a2.rect = Some(rect(0, 0, 40, 90));
    let _ = accepted(
        &mut engine,
        &report(
            32,
            32,
            two_screens(),
            vec![
                fact("win-a", "out-a", 0),
                admitted_a2.clone(),
                fact("win-b", "out-b", 800),
            ],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    // swap-a refuses and rolls back: win-a proves at the source, so
    // the rollback rekeys every ws_a member back to out-a - including
    // win-a2, which the host reports natively on out-b (focused) in
    // this same report. The arrived peer win-b sits on out-a, which
    // keeps showing ring_b[0].
    let mut failed = report(
        33,
        33,
        two_screens(),
        vec![
            fact("win-a", "out-a", 0),
            admitted_a2,
            fact("win-b", "out-a", 0),
        ],
        vec![],
        "win-a2",
        Some(41),
        Some(WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(ring_b[0].clone()),
        }),
    );
    failed.member_attempts = vec![member_refused_swap(
        "op-40-swap-a",
        "win-a",
        "out-a",
        "out-b",
        &ring_a[0],
    )];
    let reply = accepted(&mut engine, &failed);
    let request = reply
        .focus_request
        .expect("click takes effect: focus is natively on out-b");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_eq!(request.cmd_seq, Some(41));
}

/// A user select issued after the swap owns its output: when the swap
/// then refuses, rollback restores ring membership but must not
/// discard the newer select's view or logical toggle. Intake refuses
/// a fresh command while the swap flights are in flight, so the
/// newer select rides the same batch as the swap (executed after it)
/// and has already settled (its binding retired) before the refusal
/// report: preservation cannot lean on the select's in-flight
/// record, the still-valid selected view itself is what rollback
/// must keep. (A select riding the refusal report itself would run
/// after settlement and never exercise the rollback guard.)
#[test]
fn global_unique_swap_refusal_preserves_newer_select_toggle() {
    let (mut engine, ring_a, ring_b, windows) = swap_history_scene();
    // One batch: the swap, then a newer select on out-b to its spare,
    // away from the swap-committed view (`ring_a[0]`).
    let swap_batch = report(
        9,
        9,
        two_screens(),
        windows.clone(),
        vec![],
        "",
        Some(20),
        Some(swap_command("out-a", &ring_b[0])),
    );
    let (outcome, _settlements) = engine.handle_report(
        &swap_batch,
        &[crate::world_report::BatchedCommand::new(
            21,
            swap_command("out-b", &ring_b[1]),
        )],
    );
    let selected = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    assert_eq!(
        view_of(&selected, "out-b").as_deref(),
        Some(ring_b[1].as_str()),
        "newer select moves out-b to its spare"
    );
    assert_eq!(
        view_of(&selected, "out-a").as_deref(),
        Some(ring_b[0].as_str()),
        "swap still commits out-a's view in the same batch"
    );
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-b"),
        Some(ring_a[0].clone()),
        "newer select records its departing (swap-committed) toggle"
    );
    // Calm report: the newer selection settles - its binding retires
    // while the swap is still pending, leaving only the selected view.
    accepted(
        &mut engine,
        &report(
            10,
            10,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            None,
            None,
        ),
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != "op-21"),
        "newer select binding must have settled before refusal: {:?}",
        engine.world.settlement.retained_selection
    );
    assert_eq!(
        engine
            .world
            .workspace
            .views
            .get("out-b")
            .map(String::as_str),
        Some(ring_b[1].as_str()),
        "settled newer selection still shows the spare"
    );
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-b"),
        Some(ring_a[0].clone()),
        "settled select's toggle remains recorded after settlement"
    );
    // Refusal report: both swap legs refuse.
    let mut failed = report(
        12,
        12,
        two_screens(),
        windows.clone(),
        vec![],
        "",
        None,
        None,
    );
    failed.member_attempts = vec![
        member_refused_swap("op-20-swap-a", "win-a", "out-a", "out-b", &ring_a[0]),
        member_refused_swap("op-20-swap-b", "win-b", "out-b", "out-a", &ring_b[0]),
    ];
    let reply = accepted(&mut engine, &failed);
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(ring_a[0].as_str()),
        "out-a (no newer select) rolls back to its pre-swap view"
    );
    assert_eq!(
        view_of(&reply, "out-b").as_deref(),
        Some(ring_b[1].as_str()),
        "out-b keeps the settled newer select's view across the rollback"
    );
    // The settled select's toggle target (the departed swap workspace)
    // left out-b's ring with the rollback, and out-a's spare was
    // pruned from its ring during the lag: neither toggle names a
    // ring member any more, so both clear rather than dangle.
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-b"),
        None,
        "rollback neither resurrects nor replaces the settled select's toggle"
    );
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-a"),
        None,
        "out-a toggle clears with its pruned spare"
    );
    assert!(
        reply
            .transfers
            .iter()
            .all(|transfer| transfer.operation_id != "op-20" && transfer.operation_id != "op-21"),
        "rollback must not republish the swap or newer-select flights: {:?}",
        reply.transfers
    );
}

/// Partial swap failure, mirror orientation: `-swap-b` refuses and
/// rolls back while `-swap-a` arrives. The arrived unit stays shown
/// on out-b and no view names a workspace outside its own ring.
#[test]
fn global_unique_swap_partial_failure_mirror_leg_stays_visible() {
    let (mut engine, ring_a, ring_b, _windows) = swap_history_scene();
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)];
    accepted(
        &mut engine,
        &report(
            9,
            9,
            two_screens(),
            windows,
            vec![],
            "",
            Some(20),
            Some(swap_command("out-a", &ring_b[0])),
        ),
    );
    // swap-b refused (win-b stays out-b); swap-a arrives (win-a on out-b).
    let mut failed = report(
        10,
        10,
        two_screens(),
        vec![fact("win-a", "out-b", 800), fact("win-b", "out-b", 800)],
        vec![],
        "",
        None,
        None,
    );
    failed.member_attempts = vec![member_refused_swap(
        "op-20-swap-b",
        "win-b",
        "out-b",
        "out-a",
        &ring_b[0],
    )];
    let reply = accepted(&mut engine, &failed);
    assert_eq!(
        view_of(&reply, "out-b").as_deref(),
        Some(ring_a[0].as_str()),
        "arrived half stays visible on out-b after the refused half rolls back"
    );
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(ring_a[1].as_str()),
        "out-a falls back to its ring head"
    );
    assert!(
        reply.transfers.is_empty(),
        "settled swap legs publish nothing: {:?}",
        reply.transfers
    );
    for output in ["out-a", "out-b"] {
        let ring = ring_ids_of(&reply, output);
        let view = view_of(&reply, output).expect("view present");
        assert!(
            ring.iter().any(|id| id == &view),
            "{output} shows {view} outside its ring {ring:?}"
        );
        assert_ne!(
            engine
                .world
                .workspace
                .history
                .logical_previous(output)
                .as_deref(),
            Some(view.as_str()),
            "{output}: logical Previous must never equal the shown workspace"
        );
    }
}

/// Partial swap failure with asynchronous legs: the arrived leg
/// settles in a preceding report, the other leg refuses only in a
/// later report. The confirmed arrival must remain visible and no
/// view may name a workspace outside its own ring, in either
/// orientation.
#[test]
fn global_unique_swap_partial_failure_async_arrival_stays_visible() {
    for refuse_a in [true, false] {
        let (mut engine, ring_a, ring_b, _windows) = swap_history_scene();
        let home_windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)];
        accepted(
            &mut engine,
            &report(
                9,
                9,
                two_screens(),
                home_windows,
                vec![],
                "",
                Some(20),
                Some(swap_command("out-a", &ring_b[0])),
            ),
        );
        // Arrived leg's member homed at its target; refused leg's
        // member still at its source. No attempts yet.
        let mid_windows = if refuse_a {
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 0)]
        } else {
            vec![fact("win-a", "out-b", 800), fact("win-b", "out-b", 800)]
        };
        accepted(
            &mut engine,
            &report(
                10,
                10,
                two_screens(),
                mid_windows.clone(),
                vec![],
                "",
                None,
                None,
            ),
        );
        let (arrived_op, refused_op) = if refuse_a {
            ("op-20-swap-b", "op-20-swap-a")
        } else {
            ("op-20-swap-a", "op-20-swap-b")
        };
        let retained_ops: Vec<&str> = engine
            .world
            .settlement
            .retained
            .iter()
            .map(|retained| retained.target.operation_id.as_str())
            .collect();
        assert!(
            !retained_ops.contains(&arrived_op),
            "refuse_a={refuse_a}: arrived leg must settle in the preceding report: {retained_ops:?}"
        );
        assert!(
            retained_ops.contains(&refused_op),
            "refuse_a={refuse_a}: refused leg must still be pending: {retained_ops:?}"
        );
        let mut failed = report(11, 11, two_screens(), mid_windows, vec![], "", None, None);
        failed.member_attempts = vec![if refuse_a {
            member_refused_swap("op-20-swap-a", "win-a", "out-a", "out-b", &ring_a[0])
        } else {
            member_refused_swap("op-20-swap-b", "win-b", "out-b", "out-a", &ring_b[0])
        }];
        let reply = accepted(&mut engine, &failed);
        let (source, peer, target) = if refuse_a {
            ("out-a", ring_b[0].as_str(), "out-b")
        } else {
            ("out-b", ring_a[0].as_str(), "out-a")
        };
        assert_eq!(
            view_of(&reply, source).as_deref(),
            Some(peer),
            "refuse_a={refuse_a}: confirmed arrival stays visible on {source}"
        );
        let target_ring = ring_ids_of(&reply, target);
        let target_head = target_ring
            .first()
            .expect("target ring non-empty after rollback");
        assert_eq!(
            view_of(&reply, target).as_deref(),
            Some(target_head.as_str()),
            "refuse_a={refuse_a}: {target} falls back to its ring head"
        );
        assert!(
            reply.transfers.is_empty(),
            "refuse_a={refuse_a}: settled legs publish nothing: {:?}",
            reply.transfers
        );
        for output in ["out-a", "out-b"] {
            let ring = ring_ids_of(&reply, output);
            let view = view_of(&reply, output).expect("view present");
            assert!(
                ring.iter().any(|id| id == &view),
                "refuse_a={refuse_a}: {output} shows {view} outside its ring {ring:?}"
            );
            assert_ne!(
                engine
                    .world
                    .workspace
                    .history
                    .logical_previous(output)
                    .as_deref(),
                Some(view.as_str()),
                "refuse_a={refuse_a}: {output} logical Previous equals shown workspace"
            );
        }
    }
}

/// Half-empty swap refusal: one side's current workspace is empty, so
/// only the occupied side mints a migration flight. Observed history
/// must wait on both outputs while the flight is unproved, and a
/// refusal must restore both Previous toggles. Both orientations:
/// the empty side as the swap command output, and as its target.
#[test]
fn global_unique_half_empty_swap_refusal_restores_both_previous_toggles() {
    for empty_a in [true, false] {
        let (mut engine, ring_a, ring_b, windows) = swap_history_scene();
        // Occupy both Previous spares through production admission
        // (select the spare, admit its window while shown, select
        // home back), so the trailing lifecycle keeps their ring
        // rows occupied through the swap lag instead of pruning
        // interior empties.
        let windows = occupy_history_spares(&mut engine, &ring_a, &ring_b, &windows, 9);
        let closed_window = if empty_a { "win-a" } else { "win-b" };
        let remaining: Vec<WindowFact> = windows
            .iter()
            .filter(|fact| fact.window.0 != closed_window)
            .cloned()
            .collect();
        let mut close_report = report(
            15,
            15,
            two_screens(),
            remaining.clone(),
            vec![],
            "",
            None,
            None,
        );
        close_report.closed = vec![WindowId(closed_window.to_owned())];
        accepted(&mut engine, &close_report);
        for (output, home, spare) in [
            ("out-a", &ring_a[0], &ring_a[1]),
            ("out-b", &ring_b[0], &ring_b[1]),
        ] {
            assert_eq!(
                engine.world.workspace.history.logical_previous(output),
                Some(spare.clone()),
                "empty_a={empty_a}: {output} logical previous primed after close"
            );
            assert_eq!(
                engine.world.workspace.history.baseline(output),
                Some(home.clone()),
                "empty_a={empty_a}: {output} baseline primed after close"
            );
        }
        let swapped = accepted(
            &mut engine,
            &report(
                16,
                16,
                two_screens(),
                remaining.clone(),
                vec![],
                "",
                Some(20),
                Some(swap_command("out-a", &ring_b[0])),
            ),
        );
        let expected_op = if empty_a {
            "op-20-swap-b"
        } else {
            "op-20-swap-a"
        };
        let migration_ops: Vec<String> = swapped
            .transfers
            .iter()
            .filter(|transfer| matches!(transfer.kind, TransferKind::Migration))
            .map(|transfer| transfer.operation_id.clone())
            .collect();
        assert_eq!(
            migration_ops,
            vec![expected_op.to_owned()],
            "empty_a={empty_a}: only the occupied side mints a flight"
        );
        // Unproved report: observed history waits on both outputs.
        accepted(
            &mut engine,
            &report(
                17,
                17,
                two_screens(),
                remaining.clone(),
                vec![],
                "",
                None,
                None,
            ),
        );
        for (output, home, spare) in [
            ("out-a", &ring_a[0], &ring_a[1]),
            ("out-b", &ring_b[0], &ring_b[1]),
        ] {
            assert_eq!(
                engine.world.workspace.history.baseline(output),
                Some(home.clone()),
                "empty_a={empty_a}: unproved half-empty swap advances {output} baseline"
            );
            assert_eq!(
                engine.world.workspace.history.previous(output),
                Some(spare.clone()),
                "empty_a={empty_a}: unproved half-empty swap wipes {output} observed previous"
            );
        }
        // Refusal of the single occupied flight.
        let mut failed = report(
            18,
            18,
            two_screens(),
            remaining.clone(),
            vec![],
            "",
            None,
            None,
        );
        failed.member_attempts = vec![if empty_a {
            member_refused_swap("op-20-swap-b", "win-b", "out-b", "out-a", &ring_b[0])
        } else {
            member_refused_swap("op-20-swap-a", "win-a", "out-a", "out-b", &ring_a[0])
        }];
        let rolled = accepted(&mut engine, &failed);
        assert!(
            rolled.transfers.is_empty(),
            "empty_a={empty_a}: refusal report republishes flights: {:?}",
            rolled.transfers
        );
        assert_eq!(
            view_of(&rolled, "out-a").as_deref(),
            Some(ring_a[0].as_str()),
            "empty_a={empty_a}: out-a restored"
        );
        assert_eq!(
            view_of(&rolled, "out-b").as_deref(),
            Some(ring_b[0].as_str()),
            "empty_a={empty_a}: out-b restored"
        );
        // Both spares are occupied, so the trailing lifecycle keeps
        // their ring rows through the lag: refusal restores each
        // output's Previous toggle, and Previous exercises both ways.
        for (output, _home, spare) in [
            ("out-a", &ring_a[0], &ring_a[1]),
            ("out-b", &ring_b[0], &ring_b[1]),
        ] {
            assert!(
                ring_ids_of(&rolled, output).iter().any(|id| id == spare),
                "empty_a={empty_a}: {output} occupied spare pruned from ring: {:?}",
                ring_ids_of(&rolled, output)
            );
            assert_eq!(
                engine.world.workspace.history.logical_previous(output),
                Some(spare.clone()),
                "empty_a={empty_a}: {output} Previous toggle restored after refusal"
            );
        }
        // Exercise Previous on both outputs: each resolves its
        // restored toggle to the occupied spare that survived the lag.
        for (seq, (output, spare)) in (19..).zip([("out-a", &ring_a[1]), ("out-b", &ring_b[1])]) {
            let toggled = accepted(
                &mut engine,
                &report(
                    seq,
                    seq,
                    two_screens(),
                    remaining.clone(),
                    vec![],
                    "",
                    Some(20 + seq - 18),
                    Some(WorldCommand::SelectPrevious {
                        output: Some(OutputId(output.to_owned())),
                    }),
                ),
            );
            assert_eq!(
                view_of(&toggled, output).as_deref(),
                Some(spare.as_str()),
                "empty_a={empty_a}: {output} Previous toggles to restored spare {spare}"
            );
        }
    }
}

/// The swap-only observed-history hold must not freeze an ordinary
/// (non-swap) migration: while its member is still held at the source,
/// observed history keeps the converge lane and advances to the
/// desired views on both outputs.
#[test]
fn global_unique_ordinary_migration_observed_history_not_frozen_while_held() {
    let (mut engine, ring_a, ring_b, windows) = swap_history_scene();
    accepted(
        &mut engine,
        &report(
            9,
            9,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(20),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-a".to_owned()),
                target_output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(ring_a[0].clone()),
            }),
        ),
    );
    // Held: member still on source screen, no attempts, flight pending.
    accepted(
        &mut engine,
        &report(
            10,
            10,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            None,
            None,
        ),
    );
    assert_eq!(
        engine.world.workspace.history.baseline("out-b"),
        Some(ring_a[0].clone()),
        "held ordinary migration: target observed baseline advances \
         to the desired view (not frozen at {})",
        ring_b[0]
    );
    assert_eq!(
        engine.world.workspace.history.baseline("out-a"),
        Some(ring_a[1].clone()),
        "held ordinary migration: source observed baseline advances \
         to the refill view"
    );
}

// Production host-owned occupied swap fixtures (B1): no seeded
// grants. The engine mints whatever the real swap command mints;
// the refusal/arrival reports carry only attempt rows and facts.

fn host_owned_swap_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            host_owned: true,
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
        vec![(
            "mode".to_owned(),
            crate::connection::RawSettingValue::String("global-unique".to_owned()),
        )],
    )
    .expect("generation")
}

fn host_owned_native_row(
    output: &str,
    natives: &[&str],
    current: &str,
) -> crate::world_report::NativeObservation {
    crate::world_report::NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: natives.iter().map(|native| native.to_string()).collect(),
        current_native: Some(current.to_owned()),
        occupancy: natives
            .iter()
            .map(|native| crate::world_report::NativeOccupancy {
                native: native.to_string(),
                count: None,
            })
            .collect(),
        current_known: true,
        detached_current: None,
    }
}

fn host_owned_window(window: &str, output: &str, native: &str, x: i32) -> WindowFact {
    let mut window_fact = fact(window, output, x);
    window_fact.native_workspace =
        crate::world_report::NativeWorkspaceFact::Value(native.to_owned());
    window_fact
}

/// Boots the host-owned occupied scene: win-a homed on out-a's
/// current native workspace, win-b on out-b's. Returns home views.
fn host_owned_swap_scene() -> (WorldEngine, String, String) {
    let mut engine = host_owned_swap_engine();
    let mut first = report(1, 1, two_screens(), vec![], vec![], "", None, None);
    first.native = vec![
        host_owned_native_row("out-a", &["native-a-0", "native-a-1"], "native-a-0"),
        host_owned_native_row("out-b", &["native-b-0", "native-b-1"], "native-b-0"),
    ];
    let reply = accepted(&mut engine, &first);
    let view_a = view_of(&reply, "out-a").expect("view a");
    let view_b = view_of(&reply, "out-b").expect("view b");
    let mut second = report(
        2,
        2,
        two_screens(),
        vec![
            host_owned_window("win-a", "out-a", "native-a-0", 0),
            host_owned_window("win-b", "out-b", "native-b-0", 800),
        ],
        vec![],
        "",
        None,
        None,
    );
    second.native = first.native.clone();
    accepted(&mut engine, &second);
    (engine, view_a, view_b)
}

fn native_ref(output: &str, native: &str) -> WorkspaceRef {
    WorkspaceRef::Native {
        output: OutputId(output.to_owned()),
        workspace: crate::ids::NativeWorkspaceId::parse(native).expect("native id"),
    }
}

#[test]
fn global_unique_host_owned_swap_refusal_restores_views_and_retires_parent() {
    let (mut engine, view_a, view_b) = host_owned_swap_scene();
    let mut setup = report(
        3,
        3,
        two_screens(),
        vec![
            host_owned_window("win-a", "out-a", "native-a-0", 0),
            host_owned_window("win-b", "out-b", "native-b-0", 800),
        ],
        vec![],
        "",
        Some(20),
        Some(swap_command("out-a", &view_b)),
    );
    setup.native = vec![
        host_owned_native_row("out-a", &["native-a-0", "native-a-1"], "native-a-0"),
        host_owned_native_row("out-b", &["native-b-0", "native-b-1"], "native-b-0"),
    ];
    let swapped = accepted(&mut engine, &setup);
    assert_eq!(view_of(&swapped, "out-a").as_deref(), Some(view_b.as_str()));
    assert_eq!(view_of(&swapped, "out-b").as_deref(), Some(view_a.as_str()));
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .any(|retained| retained.target.operation_id == "op-20-swap-a"),
        "production swap mints leg a: {:?}",
        engine.world.settlement.retained
    );
    let mut refused = report(
        4,
        4,
        two_screens(),
        vec![
            host_owned_window("win-a", "out-a", "native-a-0", 0),
            host_owned_window("win-b", "out-b", "native-b-0", 800),
        ],
        vec![],
        "",
        None,
        None,
    );
    refused.native = setup.native.clone();
    refused.member_attempts = vec![
        MemberAttempt {
            operation_id: "op-20-swap-a".to_owned(),
            window: WindowId("win-a".to_owned()),
            target_output: OutputId("out-b".to_owned()),
            target_workspace: view_a.clone(),
            disposition: FrameSetter::Refused.into(),
            pre: Some(native_ref("out-a", "native-a-0")),
            post: Some(native_ref("out-a", "native-a-0")),
            attempt_ms: 5,
        },
        MemberAttempt {
            operation_id: "op-20-swap-b".to_owned(),
            window: WindowId("win-b".to_owned()),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: view_b.clone(),
            disposition: FrameSetter::Refused.into(),
            pre: Some(native_ref("out-b", "native-b-0")),
            post: Some(native_ref("out-b", "native-b-0")),
            attempt_ms: 5,
        },
    ];
    let reply = accepted(&mut engine, &refused);
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(view_a.as_str()),
        "refused host-owned swap leaves out-a crossed"
    );
    assert_eq!(
        view_of(&reply, "out-b").as_deref(),
        Some(view_b.as_str()),
        "refused host-owned swap leaves out-b crossed"
    );
    assert!(
        !reply
            .transfers
            .iter()
            .any(|transfer| transfer.operation_id == "op-20"),
        "refusal report republishes the swap parent View: {:?}",
        reply.transfers
    );
    assert_ne!(
        reply
            .focus_request
            .as_ref()
            .and_then(|request| request.cmd_seq),
        Some(20),
        "rolled-back swap focus published: {:?}",
        reply.focus_request
    );
    assert!(
        !engine
            .world
            .settlement
            .retained
            .iter()
            .any(|retained| retained.target.operation_id == "op-20"),
        "swap parent View retained after rollback: {:?}",
        engine.world.settlement.retained
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != "op-20"),
        "swap selection binding survives rollback: {:?}",
        engine.world.settlement.retained_selection
    );
}

#[test]
fn global_unique_host_owned_swap_arrival_keeps_crossed_views() {
    let (mut engine, view_a, view_b) = host_owned_swap_scene();
    let mut setup = report(
        3,
        3,
        two_screens(),
        vec![
            host_owned_window("win-a", "out-a", "native-a-0", 0),
            host_owned_window("win-b", "out-b", "native-b-0", 800),
        ],
        vec![],
        "",
        Some(20),
        Some(swap_command("out-a", &view_b)),
    );
    setup.native = vec![
        host_owned_native_row("out-a", &["native-a-0", "native-a-1"], "native-a-0"),
        host_owned_native_row("out-b", &["native-b-0", "native-b-1"], "native-b-0"),
    ];
    accepted(&mut engine, &setup);
    // Crossed logical homes keep each output's physical natives.
    let arrived_a = "native-b-0".to_owned();
    let arrived_b = "native-a-0".to_owned();
    let mut arrived = report(
        4,
        4,
        two_screens(),
        vec![
            host_owned_window("win-a", "out-b", &arrived_a, 0),
            host_owned_window("win-b", "out-a", &arrived_b, 800),
        ],
        vec![],
        "",
        None,
        None,
    );
    arrived.native = setup.native.clone();
    arrived.member_attempts = vec![
        MemberAttempt {
            operation_id: "op-20-swap-a".to_owned(),
            window: WindowId("win-a".to_owned()),
            target_output: OutputId("out-b".to_owned()),
            target_workspace: view_a.clone(),
            disposition: FrameSetter::Accepted.into(),
            pre: Some(native_ref("out-a", "native-a-0")),
            post: Some(native_ref("out-b", &arrived_a)),
            attempt_ms: 5,
        },
        MemberAttempt {
            operation_id: "op-20-swap-b".to_owned(),
            window: WindowId("win-b".to_owned()),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: view_b.clone(),
            disposition: FrameSetter::Accepted.into(),
            pre: Some(native_ref("out-b", "native-b-0")),
            post: Some(native_ref("out-a", &arrived_b)),
            attempt_ms: 5,
        },
    ];
    let reply = accepted(&mut engine, &arrived);
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(view_b.as_str()),
        "arrived host-owned swap must keep out-a crossed"
    );
    assert_eq!(
        view_of(&reply, "out-b").as_deref(),
        Some(view_a.as_str()),
        "arrived host-owned swap must keep out-b crossed"
    );
    // A calm follow-up carrying the same facts/currents settles the
    // legs through the view-proof lane.
    let mut calm = report(
        5,
        5,
        two_screens(),
        vec![
            host_owned_window("win-a", "out-b", &arrived_a, 0),
            host_owned_window("win-b", "out-a", &arrived_b, 800),
        ],
        vec![],
        "",
        None,
        None,
    );
    calm.native = arrived.native.clone();
    let reply = accepted(&mut engine, &calm);
    assert_eq!(view_of(&reply, "out-a").as_deref(), Some(view_b.as_str()));
    assert_eq!(view_of(&reply, "out-b").as_deref(), Some(view_a.as_str()));
    // Legs settle through the view-proof lane once adapter echoes
    // prove the crossed bindings; arrival alone never rolls back.
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .filter(|retained| retained.target.operation_id.starts_with("op-20-swap"))
            .all(|retained| retained.target.held),
        "arrived swap legs rolled back: {:?}",
        engine.world.settlement.retained
    );
}

/// B3 overlap, three outputs: swap A<->B executes, then swap B<->C
/// executes while the first is pending, then the first swap's legs
/// refuse. Swap2 selected B and C only: B/C keep swap2's selection
/// and home_a's moved-to-C ownership; A (never selected by swap2)
/// restores/falls back within its own ring and leg-b's refused
/// homing returns home_b to out-b.
#[test]
fn global_unique_swap_overlap_three_way_then_first_refusal() {
    fn three_screens() -> Vec<ScreenReport> {
        vec![
            screen("out-a", 0),
            screen("out-b", 800),
            screen("out-c", 1600),
        ]
    }
    let mut engine = global_unique_engine();
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-b", 800),
        fact("win-c", "out-c", 1600),
    ];
    accepted(
        &mut engine,
        &report(1, 1, three_screens(), vec![], vec![], "", None, None),
    );
    let settled = accepted(
        &mut engine,
        &report(
            2,
            2,
            three_screens(),
            windows.clone(),
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let home_a = view_of(&settled, "out-a").expect("home a");
    let home_b = view_of(&settled, "out-b").expect("home b");
    let home_c = view_of(&settled, "out-c").expect("home c");
    let swapped1 = accepted(
        &mut engine,
        &report(
            3,
            3,
            three_screens(),
            windows.clone(),
            vec![],
            "",
            Some(20),
            Some(swap_command("out-a", &home_b)),
        ),
    );
    assert_eq!(
        view_of(&swapped1, "out-a").as_deref(),
        Some(home_b.as_str())
    );
    assert_eq!(
        view_of(&swapped1, "out-b").as_deref(),
        Some(home_a.as_str())
    );
    assert_eq!(
        view_of(&swapped1, "out-c").as_deref(),
        Some(home_c.as_str())
    );
    let swapped2 = accepted(
        &mut engine,
        &report(
            4,
            4,
            three_screens(),
            windows.clone(),
            vec![],
            "",
            Some(21),
            Some(swap_command("out-c", &home_a)),
        ),
    );
    assert_eq!(
        view_of(&swapped2, "out-a").as_deref(),
        Some(home_b.as_str())
    );
    assert_eq!(
        view_of(&swapped2, "out-b").as_deref(),
        Some(home_c.as_str())
    );
    assert_eq!(
        view_of(&swapped2, "out-c").as_deref(),
        Some(home_a.as_str())
    );
    // Facts at refusal: swap2 already migrated win-a to out-c and
    // win-c to out-b; win-b stayed on out-b (leg-b refused).
    let mut failed = report(
        5,
        5,
        three_screens(),
        vec![
            fact("win-a", "out-c", 1600),
            fact("win-b", "out-b", 800),
            fact("win-c", "out-b", 800),
        ],
        vec![],
        "",
        None,
        None,
    );
    failed.member_attempts = vec![
        member_refused_swap("op-20-swap-a", "win-a", "out-a", "out-b", &home_a),
        member_refused_swap("op-20-swap-b", "win-b", "out-b", "out-a", &home_b),
    ];
    let reply = accepted(&mut engine, &failed);
    // Out-a was never selected by swap2, so the refused leg-a
    // restores/falls back within out-a's own ring (never a view
    // outside its list); out-b/out-c keep swap2's selection and
    // the ownership swap2 moved home_a to out-c.
    let view_a = view_of(&reply, "out-a").expect("out-a view after overlap refusal");
    assert!(
        ring_ids_of(&reply, "out-a").contains(&view_a),
        "out-a view {view_a} outside its own ring after overlap refusal"
    );
    assert_eq!(
        view_of(&reply, "out-b").as_deref(),
        Some(home_c.as_str()),
        "first-swap rollback overwrote out-b (swap2 selection home_c)"
    );
    assert_eq!(
        view_of(&reply, "out-c").as_deref(),
        Some(home_a.as_str()),
        "first-swap rollback overwrote out-c (swap2 selection home_a)"
    );
    assert!(
        ring_ids_of(&reply, "out-b").contains(&home_b),
        "refused leg-b homing lost: home_b not ringed on out-b"
    );
    for (window, output, home) in [
        ("win-a", "out-c", &home_a),
        ("win-b", "out-b", &home_b),
        ("win-c", "out-b", &home_c),
    ] {
        let member = engine
            .world
            .workspace
            .members
            .get(&WindowId(window.to_owned()))
            .unwrap_or_else(|| panic!("{window} member missing"));
        assert_eq!(
            (
                member.home.output.0.as_str(),
                member.home.workspace.0.as_str()
            ),
            (output, home.as_str()),
            "{window} home wrong after three-way overlap refusal"
        );
    }
    for home in [&home_a, &home_b, &home_c] {
        let occurrences = ["out-a", "out-b", "out-c"]
            .iter()
            .map(|candidate| ring_ids_of(&reply, candidate))
            .filter(|ring| ring.iter().any(|id| id == home))
            .count();
        assert_eq!(
            occurrences, 1,
            "{home} ringed {occurrences}x after overlap refusal"
        );
    }
}

/// B3 disjoint overlap: swap A<->B pending, newer swap C<->D
/// executes on disjoint outputs, then the A/B swap refuses. The
/// A/B rollback must restore A/B views, rings and member homes in
/// full (the newer swap never selected A or B); C/D keep the
/// second swap's crossed views.
#[test]
fn global_unique_swap_overlap_disjoint_four_way_first_refusal_restores() {
    fn four_screens() -> Vec<ScreenReport> {
        vec![
            screen("out-a", 0),
            screen("out-b", 800),
            screen("out-c", 1600),
            screen("out-d", 2400),
        ]
    }
    let mut engine = global_unique_engine();
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-b", 800),
        fact("win-c", "out-c", 1600),
        fact("win-d", "out-d", 2400),
    ];
    accepted(
        &mut engine,
        &report(1, 1, four_screens(), vec![], vec![], "", None, None),
    );
    let settled = accepted(
        &mut engine,
        &report(
            2,
            2,
            four_screens(),
            windows.clone(),
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    let home_a = view_of(&settled, "out-a").expect("home a");
    let home_b = view_of(&settled, "out-b").expect("home b");
    let home_c = view_of(&settled, "out-c").expect("home c");
    let home_d = view_of(&settled, "out-d").expect("home d");
    let swapped1 = accepted(
        &mut engine,
        &report(
            3,
            3,
            four_screens(),
            windows.clone(),
            vec![],
            "",
            Some(20),
            Some(swap_command("out-a", &home_b)),
        ),
    );
    assert_eq!(
        view_of(&swapped1, "out-a").as_deref(),
        Some(home_b.as_str())
    );
    assert_eq!(
        view_of(&swapped1, "out-b").as_deref(),
        Some(home_a.as_str())
    );
    let swapped2 = accepted(
        &mut engine,
        &report(
            4,
            4,
            four_screens(),
            windows.clone(),
            vec![],
            "",
            Some(21),
            Some(swap_command("out-c", &home_d)),
        ),
    );
    assert_eq!(
        view_of(&swapped2, "out-c").as_deref(),
        Some(home_d.as_str())
    );
    assert_eq!(
        view_of(&swapped2, "out-d").as_deref(),
        Some(home_c.as_str())
    );
    let mut failed = report(
        5,
        5,
        four_screens(),
        windows.clone(),
        vec![],
        "",
        None,
        None,
    );
    failed.member_attempts = vec![
        member_refused_swap("op-20-swap-a", "win-a", "out-a", "out-b", &home_a),
        member_refused_swap("op-20-swap-b", "win-b", "out-b", "out-a", &home_b),
    ];
    let reply = accepted(&mut engine, &failed);
    // Disjoint newer swap: A/B restore in full.
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(home_a.as_str()),
        "disjoint newer swap vetoed the A/B rollback on out-a"
    );
    assert_eq!(
        view_of(&reply, "out-b").as_deref(),
        Some(home_b.as_str()),
        "disjoint newer swap vetoed the A/B rollback on out-b"
    );
    // C/D keep the second swap's crossed views.
    assert_eq!(view_of(&reply, "out-c").as_deref(), Some(home_d.as_str()));
    assert_eq!(view_of(&reply, "out-d").as_deref(), Some(home_c.as_str()));
    for (window, output, home) in [
        ("win-a", "out-a", &home_a),
        ("win-b", "out-b", &home_b),
        ("win-c", "out-d", &home_c),
        ("win-d", "out-c", &home_d),
    ] {
        let member = engine
            .world
            .workspace
            .members
            .get(&WindowId(window.to_owned()))
            .unwrap_or_else(|| panic!("{window} member missing"));
        assert_eq!(
            (
                member.home.output.0.as_str(),
                member.home.workspace.0.as_str()
            ),
            (output, home.as_str()),
            "{window} home not restored after disjoint overlap refusal"
        );
    }
    for home in [&home_a, &home_b, &home_c, &home_d] {
        let occurrences = ["out-a", "out-b", "out-c", "out-d"]
            .iter()
            .map(|candidate| ring_ids_of(&reply, candidate))
            .filter(|ring| ring.iter().any(|id| id == home))
            .count();
        assert_eq!(
            occurrences, 1,
            "{home} ringed {occurrences}x after disjoint refusal"
        );
    }
}

/// Occupy both history spares through production admission: select
/// the spare, admit its window while the spare is shown (so the
/// window homes there), then select home back. Returns every window
/// fact including the spare windows. Report seqs start at
/// `first_seq`; command seqs stay below the swap command (20) the
/// callers issue next.
fn occupy_history_spares(
    engine: &mut WorldEngine,
    ring_a: &[String],
    ring_b: &[String],
    windows: &[WindowFact],
    first_seq: u64,
) -> Vec<WindowFact> {
    let mut windows = windows.to_vec();
    let mut seq = first_seq;
    for (window, output, x, spare, home) in [
        ("win-sa", "out-a", 100, &ring_a[1], &ring_a[0]),
        ("win-sb", "out-b", 900, &ring_b[1], &ring_b[0]),
    ] {
        let cmd = |seq: u64| 13 + (seq - first_seq) + 1;
        accepted(
            engine,
            &report(
                seq,
                seq,
                two_screens(),
                windows.clone(),
                vec![],
                "",
                Some(cmd(seq)),
                Some(swap_command(output, spare)),
            ),
        );
        seq += 1;
        windows.push(fact(window, output, x));
        accepted(
            engine,
            &report(
                seq,
                seq,
                two_screens(),
                windows.clone(),
                vec![],
                "",
                None,
                None,
            ),
        );
        let member = engine
            .world
            .workspace
            .members
            .get(&WindowId(window.to_owned()))
            .unwrap_or_else(|| panic!("{window} member missing after admission"));
        assert_eq!(
            (
                member.home.output.0.as_str(),
                member.home.workspace.0.as_str()
            ),
            (output, spare.as_str()),
            "{window} must home on the still-shown spare {spare}"
        );
        seq += 1;
        accepted(
            engine,
            &report(
                seq,
                seq,
                two_screens(),
                windows.clone(),
                vec![],
                "",
                Some(cmd(seq)),
                Some(swap_command(output, home)),
            ),
        );
        seq += 1;
    }
    windows
}

fn host_owned_two_natives(
    current_a: &str,
    current_b: &str,
) -> Vec<crate::world_report::NativeObservation> {
    vec![
        host_owned_native_row("out-a", &["native-a-0", "native-a-1"], current_a),
        host_owned_native_row("out-b", &["native-b-0", "native-b-1"], current_b),
    ]
}

#[allow(clippy::too_many_arguments)]
fn host_owned_member_attempt(
    op: &str,
    window: &str,
    target_output: &str,
    target_workspace: &str,
    refused: bool,
    pre_output: &str,
    pre_native: &str,
    post_output: &str,
    post_native: &str,
) -> MemberAttempt {
    MemberAttempt {
        operation_id: op.to_owned(),
        window: WindowId(window.to_owned()),
        target_output: OutputId(target_output.to_owned()),
        target_workspace: target_workspace.to_owned(),
        disposition: if refused {
            FrameSetter::Refused.into()
        } else {
            FrameSetter::Accepted.into()
        },
        pre: Some(native_ref(pre_output, pre_native)),
        post: Some(native_ref(post_output, post_native)),
        attempt_ms: 5,
    }
}

/// Native switch on the swap command output after the swap commits:
/// the user pager-switches out-a to its own spare desktop while the
/// swap is in flight. Settlement adopts that proved external view
/// and retires the parent View; when a swap leg then refuses, the
/// rollback must not overwrite the user's native switch back to
/// the pre-swap view.
#[test]
fn global_unique_host_owned_swap_refusal_preserves_native_switch_on_out_a() {
    let (mut engine, view_a, view_b) = host_owned_swap_scene();
    let spare_a = engine.world.workspace.mapping["out-a"][1].clone();
    let natives0 = host_owned_two_natives("native-a-0", "native-b-0");
    let home_windows = vec![
        host_owned_window("win-a", "out-a", "native-a-0", 0),
        host_owned_window("win-b", "out-b", "native-b-0", 800),
    ];
    let mut swap = report(
        3,
        3,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        Some(20),
        Some(swap_command("out-a", &view_b)),
    );
    swap.native = natives0.clone();
    let swapped = accepted(&mut engine, &swap);
    assert_eq!(view_of(&swapped, "out-a").as_deref(), Some(view_b.as_str()));
    // User natively switches out-a to its spare desktop.
    let natives1 = host_owned_two_natives("native-a-1", "native-b-0");
    let mut switched = report(
        4,
        4,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        None,
        None,
    );
    switched.native = natives1.clone();
    let reply = accepted(&mut engine, &switched);
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(spare_a.as_str()),
        "premise: native switch on out-a adopted"
    );
    assert!(
        !engine
            .world
            .settlement
            .retained
            .iter()
            .any(|r| r.target.operation_id == "op-20"),
        "premise: external adoption retires the swap parent View"
    );
    // Swap-a refuses with its member still on out-a.
    let mut failed = report(
        5,
        5,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        None,
        None,
    );
    failed.native = natives1.clone();
    failed.member_attempts = vec![host_owned_member_attempt(
        "op-20-swap-a",
        "win-a",
        "out-b",
        &view_a,
        true,
        "out-a",
        "native-a-0",
        "out-a",
        "native-a-0",
    )];
    let reply = accepted(&mut engine, &failed);
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(spare_a.as_str()),
        "rollback must not clobber the user's native switch on out-a"
    );
    assert!(
        engine.world.workspace.mapping["out-a"].contains(&view_a),
        "refused unit still restores to out-a ring: {:?}",
        engine.world.workspace.mapping["out-a"]
    );
    let mut calm = report(6, 6, two_screens(), home_windows, vec![], "", None, None);
    calm.native = natives1;
    let reply = accepted(&mut engine, &calm);
    assert_eq!(view_of(&reply, "out-a").as_deref(), Some(spare_a.as_str()));
}

/// Half-empty swap, idle native switch on the peer output: the sole
/// leg targets the command output, so no flight owns the peer and
/// idle adoption takes the user's pager switch on out-b while the
/// swap is in flight. When the sole leg then refuses, its rollback
/// restores ring membership but must not overwrite that switch.
#[test]
fn global_unique_host_owned_half_empty_swap_refusal_preserves_native_switch_on_out_b() {
    let mut engine = host_owned_swap_engine();
    let natives0 = host_owned_two_natives("native-a-0", "native-b-0");
    let mut first = report(1, 1, two_screens(), vec![], vec![], "", None, None);
    first.native = natives0.clone();
    let reply = accepted(&mut engine, &first);
    let view_a = view_of(&reply, "out-a").expect("view a");
    let view_b = view_of(&reply, "out-b").expect("view b");
    let mut second = report(
        2,
        2,
        two_screens(),
        vec![host_owned_window("win-b", "out-b", "native-b-0", 800)],
        vec![],
        "win-b",
        None,
        None,
    );
    second.native = natives0.clone();
    accepted(&mut engine, &second);
    let spare_b = engine.world.workspace.mapping["out-b"][1].clone();
    let windows = vec![host_owned_window("win-b", "out-b", "native-b-0", 800)];
    let mut swap = report(
        3,
        3,
        two_screens(),
        windows.clone(),
        vec![],
        "",
        Some(20),
        Some(swap_command("out-a", &view_b)),
    );
    swap.native = natives0.clone();
    let swapped = accepted(&mut engine, &swap);
    assert_eq!(
        swapped
            .transfers
            .iter()
            .filter(|t| matches!(t.kind, TransferKind::Migration))
            .map(|t| t.operation_id.as_str())
            .collect::<Vec<_>>(),
        vec!["op-20-swap-b"],
        "premise: only the occupied peer mints a flight"
    );
    // User natively switches out-b to its spare desktop.
    let natives1 = host_owned_two_natives("native-a-0", "native-b-1");
    let mut switched = report(4, 4, two_screens(), windows.clone(), vec![], "", None, None);
    switched.native = natives1.clone();
    let reply = accepted(&mut engine, &switched);
    assert_eq!(
        view_of(&reply, "out-b").as_deref(),
        Some(spare_b.as_str()),
        "premise: idle native switch on out-b adopted"
    );
    // The sole leg refuses.
    let mut failed = report(5, 5, two_screens(), windows, vec![], "", None, None);
    failed.native = natives1;
    failed.member_attempts = vec![host_owned_member_attempt(
        "op-20-swap-b",
        "win-b",
        "out-a",
        &view_b,
        true,
        "out-b",
        "native-b-0",
        "out-b",
        "native-b-0",
    )];
    let reply = accepted(&mut engine, &failed);
    assert_eq!(
        view_of(&reply, "out-b").as_deref(),
        Some(spare_b.as_str()),
        "rollback must not clobber the user's native switch on out-b"
    );
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(view_a.as_str()),
        "sole-leg rollback restores the peer workspace to out-a"
    );
    assert!(
        !engine
            .world
            .settlement
            .retained
            .iter()
            .any(|r| r.target.operation_id == "op-20"),
        "sole-leg rollback reverted the parent target: parent View must retire"
    );
}

fn host_owned_focused_swap_scene() -> (WorldEngine, String, String) {
    let mut engine = host_owned_swap_engine();
    let natives0 = host_owned_two_natives("native-a-0", "native-b-0");
    let mut first = report(1, 1, two_screens(), vec![], vec![], "", None, None);
    first.native = natives0.clone();
    let reply = accepted(&mut engine, &first);
    let view_a = view_of(&reply, "out-a").expect("view a");
    let view_b = view_of(&reply, "out-b").expect("view b");
    let windows = vec![
        host_owned_window("win-a", "out-a", "native-a-0", 0),
        host_owned_window("win-b", "out-b", "native-b-0", 800),
    ];
    let mut second = report(
        2,
        2,
        two_screens(),
        windows.clone(),
        vec![],
        "win-a",
        None,
        None,
    );
    second.native = natives0.clone();
    accepted(&mut engine, &second);
    let mut third = report(
        3,
        3,
        two_screens(),
        windows.clone(),
        vec![],
        "win-b",
        None,
        None,
    );
    third.native = natives0.clone();
    accepted(&mut engine, &third);
    (engine, view_a, view_b)
}

/// Partial swap refusal, host-owned: the parent View flight and the
/// swap pending focus retire only when the rollback actually
/// reverts the parent target output away from the parent target
/// workspace. When the refused leg's peer has arrived and stays
/// shown on the command output (both settling orders), the parent
/// View stays to switch that output and focus still follows.
/// When the mirror leg refuses, the parent target workspace leaves
/// the command output, so both retire.
#[test]
fn global_unique_host_owned_partial_swap_refusal_keeps_parent_only_when_peer_stays_shown() {
    for refuse_a in [true, false] {
        for order in [0u8, 1, 2] {
            let label = format!("refuse_a={refuse_a} order={order}");
            let (mut engine, view_a, view_b) = host_owned_focused_swap_scene();
            let natives0 = host_owned_two_natives("native-a-0", "native-b-0");
            let spare_a = engine.world.workspace.mapping["out-a"][1].clone();
            let spare_b = engine.world.workspace.mapping["out-b"][1].clone();
            let home_windows = vec![
                host_owned_window("win-a", "out-a", "native-a-0", 0),
                host_owned_window("win-b", "out-b", "native-b-0", 800),
            ];
            let mut swap = report(
                4,
                4,
                two_screens(),
                home_windows.clone(),
                vec![],
                "",
                Some(20),
                Some(swap_command("out-a", &view_b)),
            );
            swap.native = natives0.clone();
            accepted(&mut engine, &swap);
            let pending = engine.world.focus.pending_focus.clone();
            assert_eq!(
                pending.as_ref().and_then(|p| p.cmd_seq),
                Some(20),
                "{label}: premise swap pending focus"
            );
            let (arrived_windows, refused_attempt, arrived_attempt) = if refuse_a {
                (
                    vec![
                        host_owned_window("win-a", "out-a", "native-a-0", 0),
                        host_owned_window("win-b", "out-a", "native-a-0", 800),
                    ],
                    host_owned_member_attempt(
                        "op-20-swap-a",
                        "win-a",
                        "out-b",
                        &view_a,
                        true,
                        "out-a",
                        "native-a-0",
                        "out-a",
                        "native-a-0",
                    ),
                    host_owned_member_attempt(
                        "op-20-swap-b",
                        "win-b",
                        "out-a",
                        &view_b,
                        false,
                        "out-b",
                        "native-b-0",
                        "out-a",
                        "native-a-0",
                    ),
                )
            } else {
                (
                    vec![
                        host_owned_window("win-a", "out-b", "native-b-0", 0),
                        host_owned_window("win-b", "out-b", "native-b-0", 800),
                    ],
                    host_owned_member_attempt(
                        "op-20-swap-b",
                        "win-b",
                        "out-a",
                        &view_b,
                        true,
                        "out-b",
                        "native-b-0",
                        "out-b",
                        "native-b-0",
                    ),
                    host_owned_member_attempt(
                        "op-20-swap-a",
                        "win-a",
                        "out-b",
                        &view_a,
                        false,
                        "out-a",
                        "native-a-0",
                        "out-b",
                        "native-b-0",
                    ),
                )
            };
            let mut seq = 5u64;
            let mut refusal_focus_kept = false;
            if order == 1 {
                let mut arrived = report(
                    seq,
                    seq,
                    two_screens(),
                    arrived_windows.clone(),
                    vec![],
                    "",
                    None,
                    None,
                );
                arrived.native = natives0.clone();
                arrived.member_attempts = vec![arrived_attempt.clone()];
                accepted(&mut engine, &arrived);
                seq += 1;
            } else if order == 2 {
                // Refusal first: the peer has not arrived yet, so the
                // ordinary arrival-equality lane cannot retire the
                // pending focus. It must survive this report (and
                // republish) exactly when the parent target stays
                // shown on the command output.
                let mut refused = report(
                    seq,
                    seq,
                    two_screens(),
                    home_windows.clone(),
                    vec![],
                    "",
                    None,
                    None,
                );
                refused.native = natives0.clone();
                refused.member_attempts = vec![refused_attempt.clone()];
                let reply = accepted(&mut engine, &refused);
                refusal_focus_kept = engine.world.focus.pending_focus.as_ref().is_some_and(|p| {
                    p.cmd_seq == Some(20) && p.window_id().is_some_and(|target| target.0 == "win-b")
                }) && reply.focus_request.as_ref().and_then(|f| f.cmd_seq)
                    == Some(20);
                if !refuse_a {
                    assert!(
                        engine.world.focus.pending_focus.is_none(),
                        "{label}: refusal-first mirror refusal clears pending focus"
                    );
                }
                seq += 1;
            }
            let mut failed = report(
                seq,
                seq,
                two_screens(),
                arrived_windows.clone(),
                vec![],
                "",
                None,
                None,
            );
            failed.native = natives0.clone();
            let mut attempts = vec![refused_attempt];
            if order == 0 {
                attempts.push(arrived_attempt);
            }
            failed.member_attempts = attempts;
            let reply = accepted(&mut engine, &failed);
            let parent_retained = engine
                .world
                .settlement
                .retained
                .iter()
                .any(|r| r.target.operation_id == "op-20");
            let parent_published = reply.transfers.iter().any(|t| t.operation_id == "op-20");
            if refuse_a {
                assert_eq!(
                    view_of(&reply, "out-a").as_deref(),
                    Some(view_b.as_str()),
                    "{label}: arrived peer stays shown on out-a"
                );
                assert_eq!(
                    view_of(&reply, "out-b").as_deref(),
                    Some(spare_b.as_str()),
                    "{label}: refused side falls back to its ring head"
                );
                assert!(
                    parent_retained,
                    "{label}: parent View must stay while its target stays shown"
                );
                assert!(
                    parent_published,
                    "{label}: refusal reply must still publish the parent View switch: {:?}",
                    reply.transfers
                );
                // In same-report and arrival-first orders the pending
                // focus retires through the ordinary arrival-equality
                // lane once the peer arrives (the request already
                // published with the swap); the refusal-first order
                // above is where rollback clearing is observable.
                if order == 2 {
                    assert!(
                        refusal_focus_kept,
                        "{label}: swap focus must survive the refusal while its peer has not arrived"
                    );
                }
            } else {
                assert_eq!(
                    view_of(&reply, "out-b").as_deref(),
                    Some(view_a.as_str()),
                    "{label}: arrived peer stays shown on out-b"
                );
                assert_eq!(
                    view_of(&reply, "out-a").as_deref(),
                    Some(spare_a.as_str()),
                    "{label}: parent target reverts to the out-a ring head"
                );
                assert!(
                    !parent_retained,
                    "{label}: parent View must retire when its target leaves out-a"
                );
                assert!(
                    !parent_published,
                    "{label}: refusal reply must not republish the retired parent"
                );
                assert!(
                    engine.world.focus.pending_focus.is_none(),
                    "{label}: focus must not follow a workspace that is no longer shown"
                );
            }
            seq += 1;
            let mut calm = report(
                seq,
                seq,
                two_screens(),
                arrived_windows,
                vec![],
                "",
                None,
                None,
            );
            calm.native = natives0;
            let reply = accepted(&mut engine, &calm);
            if refuse_a {
                assert_eq!(
                    view_of(&reply, "out-a").as_deref(),
                    Some(view_b.as_str()),
                    "{label}: arrived peer still shown after calm report"
                );
                assert!(
                    engine
                        .world
                        .settlement
                        .retained
                        .iter()
                        .any(|r| r.target.operation_id == "op-20"),
                    "{label}: parent View still retained after calm report"
                );
            } else {
                assert_eq!(
                    view_of(&reply, "out-b").as_deref(),
                    Some(view_a.as_str()),
                    "{label}: arrived peer still shown after calm report"
                );
            }
        }
    }
}

/// Native-free partial refusal focus: when the arrived peer stays
/// shown on the command output, the swap pending focus publishes
/// in the refusal reply; when the mirror leg refuses and the
/// parent target leaves that output, it does not.
#[test]
fn global_unique_swap_partial_refusal_focus_follows_only_when_peer_stays_shown() {
    for refuse_a in [true, false] {
        let mut engine = global_unique_engine();
        let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)];
        let first = accepted(
            &mut engine,
            &report(1, 1, two_screens(), vec![], vec![], "", None, None),
        );
        let home_a = view_of(&first, "out-a").expect("home a");
        let home_b = view_of(&first, "out-b").expect("home b");
        accepted(
            &mut engine,
            &report(
                2,
                2,
                two_screens(),
                windows.clone(),
                vec![],
                "win-a",
                None,
                None,
            ),
        );
        accepted(
            &mut engine,
            &report(
                3,
                3,
                two_screens(),
                windows.clone(),
                vec![],
                "win-b",
                None,
                None,
            ),
        );
        accepted(
            &mut engine,
            &report(4, 4, two_screens(), windows.clone(), vec![], "", None, None),
        );
        accepted(
            &mut engine,
            &report(
                5,
                5,
                two_screens(),
                windows.clone(),
                vec![],
                "",
                Some(20),
                Some(swap_command("out-a", &home_b)),
            ),
        );
        assert_eq!(
            engine
                .world
                .focus
                .pending_focus
                .as_ref()
                .and_then(|p| p.cmd_seq),
            Some(20),
            "refuse_a={refuse_a}: premise swap pending focus"
        );
        let (arrived_windows, refused_attempt) = if refuse_a {
            (
                vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 0)],
                member_refused_swap("op-20-swap-a", "win-a", "out-a", "out-b", &home_a),
            )
        } else {
            (
                vec![fact("win-a", "out-b", 800), fact("win-b", "out-b", 800)],
                member_refused_swap("op-20-swap-b", "win-b", "out-b", "out-a", &home_b),
            )
        };
        let mut failed = report(6, 6, two_screens(), arrived_windows, vec![], "", None, None);
        failed.member_attempts = vec![refused_attempt];
        let reply = accepted(&mut engine, &failed);
        if refuse_a {
            assert_eq!(view_of(&reply, "out-a").as_deref(), Some(home_b.as_str()));
            // Same-report native-free: the arrived peer proves the
            // parent target in this pass and the pending focus
            // retires through the arrival-equality lane; the
            // rollback-clearing discriminator is the refusal-first
            // block below, where neither lane can fire yet.
        } else {
            assert_eq!(view_of(&reply, "out-b").as_deref(), Some(home_a.as_str()));
            assert_ne!(view_of(&reply, "out-a").as_deref(), Some(home_b.as_str()));
            assert_ne!(
                reply.focus_request.as_ref().and_then(|f| f.cmd_seq),
                Some(20),
                "focus must not follow a parent target that left the command output"
            );
            assert!(engine.world.focus.pending_focus.is_none());
        }
    }
    // Refusal first (native-free): leg-a refuses while win-b is
    // still on out-b. The parent target workspace stays shown on
    // out-a, so the pending focus must survive the refusal report
    // and republish; the arrival-equality lane cannot fire yet.
    let mut engine = global_unique_engine();
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)];
    let first = accepted(
        &mut engine,
        &report(1, 1, two_screens(), vec![], vec![], "", None, None),
    );
    let home_a = view_of(&first, "out-a").expect("home a");
    let home_b = view_of(&first, "out-b").expect("home b");
    accepted(
        &mut engine,
        &report(
            2,
            2,
            two_screens(),
            windows.clone(),
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(
            3,
            3,
            two_screens(),
            windows.clone(),
            vec![],
            "win-b",
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(4, 4, two_screens(), windows.clone(), vec![], "", None, None),
    );
    accepted(
        &mut engine,
        &report(
            5,
            5,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(20),
            Some(swap_command("out-a", &home_b)),
        ),
    );
    let mut refused = report(6, 6, two_screens(), windows.clone(), vec![], "", None, None);
    refused.member_attempts = vec![member_refused_swap(
        "op-20-swap-a",
        "win-a",
        "out-a",
        "out-b",
        &home_a,
    )];
    let reply = accepted(&mut engine, &refused);
    assert_eq!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .and_then(|p| p.cmd_seq),
        Some(20),
        "pending focus survives a refusal whose peer stays shown"
    );
    assert_eq!(
        reply.focus_request.as_ref().and_then(|f| f.cmd_seq),
        Some(20),
        "focus republishes in the refusal reply"
    );
    // The native-free parent View settles from the logical view in
    // this same pass, so retention is not observable here (the
    // host-owned test above asserts retention and publication);
    // the pending focus above is the native-free discriminator.
    let arrived = report(
        7,
        7,
        two_screens(),
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 0)],
        vec![],
        "",
        None,
        None,
    );
    let reply = accepted(&mut engine, &arrived);
    assert_eq!(view_of(&reply, "out-a").as_deref(), Some(home_b.as_str()));
}

/// Both occupied legs refuse: views and Previous toggles restore
/// on both outputs, and SelectPrevious resolves each restored
/// toggle to its occupied spare. (Restored coverage for the
/// pre-rollback both-refuse toggle path.)
#[test]
fn global_unique_swap_both_occupied_refusal_restores_previous_toggles() {
    let (mut engine, ring_a, ring_b, windows) = swap_history_scene();
    let windows = occupy_history_spares(&mut engine, &ring_a, &ring_b, &windows, 9);
    accepted(
        &mut engine,
        &report(
            15,
            15,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(20),
            Some(swap_command("out-a", &ring_b[0])),
        ),
    );
    let mut failed = report(
        16,
        16,
        two_screens(),
        windows.clone(),
        vec![],
        "",
        None,
        None,
    );
    failed.member_attempts = vec![
        member_refused_swap("op-20-swap-a", "win-a", "out-a", "out-b", &ring_a[0]),
        member_refused_swap("op-20-swap-b", "win-b", "out-b", "out-a", &ring_b[0]),
    ];
    let rolled = accepted(&mut engine, &failed);
    assert_eq!(
        view_of(&rolled, "out-a").as_deref(),
        Some(ring_a[0].as_str())
    );
    assert_eq!(
        view_of(&rolled, "out-b").as_deref(),
        Some(ring_b[0].as_str())
    );
    assert!(
        !engine
            .world
            .settlement
            .retained
            .iter()
            .any(|r| r.target.operation_id == "op-20"),
        "both-refuse rollback must retire the parent View"
    );
    for (output, spare) in [("out-a", &ring_a[1]), ("out-b", &ring_b[1])] {
        assert_eq!(
            engine.world.workspace.history.logical_previous(output),
            Some(spare.clone()),
            "{output} Previous toggle restored after both-refuse rollback"
        );
        let seq = if output == "out-a" { 17 } else { 19 };
        let toggled = accepted(
            &mut engine,
            &report(
                seq,
                seq,
                two_screens(),
                windows.clone(),
                vec![],
                "",
                Some(20 + seq - 16),
                Some(WorldCommand::SelectPrevious {
                    output: Some(OutputId(output.to_owned())),
                }),
            ),
        );
        assert_eq!(
            view_of(&toggled, output).as_deref(),
            Some(spare.as_str()),
            "{output} SelectPrevious toggles to the restored spare"
        );
        accepted(
            &mut engine,
            &report(
                seq + 1,
                seq + 1,
                two_screens(),
                windows.clone(),
                vec![],
                "",
                None,
                None,
            ),
        );
    }
}

fn host_view_ref(output: &str, native: &str) -> crate::world_report::ViewRef {
    crate::world_report::ViewRef::Native {
        output: OutputId(output.to_owned()),
        workspace: crate::ids::NativeWorkspaceId::parse(native).expect("native id"),
    }
}

#[allow(clippy::too_many_arguments)]
fn host_view_attempt(
    op: &str,
    output: &str,
    target_workspace: &str,
    refused: bool,
    pre_native: &str,
    post_native: &str,
    baseline_native: &str,
) -> crate::world_report::ViewAttempt {
    crate::world_report::ViewAttempt {
        operation_id: op.to_owned(),
        target_output: OutputId(output.to_owned()),
        target_workspace: target_workspace.to_owned(),
        disposition: if refused {
            FrameSetter::Refused
        } else {
            FrameSetter::Accepted
        },
        pre: Some(host_view_ref(output, pre_native)),
        post: Some(host_view_ref(output, post_native)),
        baseline: Some(host_view_ref(output, baseline_native)),
        attempt_ms: 5,
        post_member: None,
    }
}

/// Native desk id belonging to a logical workspace in the
/// host-owned focused scene: ids are minted per logical at boot
/// (ws-1..ws-4) and travel with the workspace across outputs.
fn desk_of(logical: &str) -> &'static str {
    match logical {
        "ws-1" => "native-a-0",
        "ws-2" => "native-a-1",
        "ws-3" => "native-b-0",
        "ws-4" => "native-b-1",
        other => panic!("unknown logical {other}"),
    }
}

fn bound_desk(engine: &WorldEngine, output: &str, logical: &str) -> Option<String> {
    engine
        .world
        .settlement
        .native_map
        .iter()
        .find(|((out, _), bound)| out == output && *bound == logical)
        .map(|((_, desk), _)| desk.clone())
}

fn desk_for(engine: &WorldEngine, output: &str, logical: &str) -> String {
    if let Some(desk) = bound_desk(engine, output, logical) {
        return desk;
    }
    match (output, logical) {
        ("out-a", "ws-3") => "native-a-9".to_owned(),
        ("out-b", "ws-1") => "native-b-9".to_owned(),
        _ => desk_of(logical).to_owned(),
    }
}

/// Desk order for one output: ring desks in ring order, then the
/// output's remaining boot desk trailing. The trailing desk keeps
/// its boot binding alive in convergence (an unlisted desk's
/// binding prunes, and windows still on it could no longer prove
/// homing); it maps to a logical ringed on the peer output, so
/// ring reorder ignores it.
fn desk_order(engine: &WorldEngine, output: &str) -> Vec<String> {
    let mut order: Vec<String> = engine.world.workspace.mapping[output]
        .iter()
        .map(|logical| desk_for(engine, output, logical))
        .collect();
    let trailing = if output == "out-a" {
        "native-a-0"
    } else {
        "native-b-0"
    };
    if !order.iter().any(|desk| desk == trailing) {
        order.push(trailing.to_owned());
    }
    order
}

/// Coherent native rows for the retained rings with the given
/// logicals current: each output's desk order follows its ring;
/// migrated logicals use the desk bound by `bind_created_desks`.
fn natives_at(
    engine: &WorldEngine,
    logical_a: &str,
    logical_b: &str,
) -> Vec<crate::world_report::NativeObservation> {
    let row = |output: &str, current: &str| {
        let order = desk_order(engine, output);
        let order_refs: Vec<&str> = order.iter().map(String::as_str).collect();
        host_owned_native_row(output, &order_refs, &desk_for(engine, output, current))
    };
    vec![row("out-a", logical_a), row("out-b", logical_b)]
}

/// Bind a fresh desk for each swapped logical on its new output
/// through the ordinary creation-attempt lane: the swap publish
/// retains one creation desire per migrated logical, and the
/// adapter answers with a correlated accepted creation naming the
/// new desk. Caller picks the binding report's current logicals:
/// an echo naming a pending select's target confirms that flight
/// here, so scenes keep currents off the target under test.
fn bind_created_desks(
    engine: &mut WorldEngine,
    seq: u64,
    windows: Vec<WindowFact>,
    view_a: &str,
    view_b: &str,
    current_a: &str,
    current_b: &str,
) {
    let mut attempts = Vec::new();
    let mut orders: Vec<(String, Vec<String>)> = Vec::new();
    for (logical, output, created) in [
        (view_b, "out-a", "native-a-9"),
        (view_a, "out-b", "native-b-9"),
    ] {
        let (operation_id, order_before) = engine
            .world
            .settlement
            .retained_creations
            .iter()
            .find(|retained| {
                retained.logical_workspace == logical && retained.target_output.0 == output
            })
            .map(|retained| (retained.operation_id.clone(), retained.order_before.clone()))
            .unwrap_or_else(|| panic!("no retained creation for {logical} on {output}"));
        let mut order_after: Vec<String> = engine.world.workspace.mapping[output]
            .iter()
            .map(|member| {
                if member == logical {
                    created.to_owned()
                } else {
                    desk_for(engine, output, member)
                }
            })
            .collect();
        let trailing = if output == "out-a" {
            "native-a-0"
        } else {
            "native-b-0"
        };
        if !order_after.iter().any(|desk| desk == trailing) {
            order_after.push(trailing.to_owned());
        }
        orders.push((output.to_owned(), order_after.clone()));
        attempts.push(crate::world_report::NativeCreationAttempt {
            operation_id,
            logical_workspace: logical.to_owned(),
            target_output: OutputId(output.to_owned()),
            setter: FrameSetter::Accepted,
            order_before,
            order_after,
            created_native: Some(created.to_owned()),
            attempt_ms: 5,
        });
    }
    let row = |output: &str, current: &str| {
        let order = &orders
            .iter()
            .find(|(name, _)| name == output)
            .expect("order kept")
            .1;
        let order_refs: Vec<&str> = order.iter().map(String::as_str).collect();
        host_owned_native_row(output, &order_refs, &desk_for(engine, output, current))
    };
    let mut binding = report(
        seq,
        seq,
        two_screens(),
        windows,
        vec![],
        "win-a",
        None,
        None,
    );
    binding.native = vec![row("out-a", current_a), row("out-b", current_b)];
    binding.creation_attempts = attempts;
    accepted(engine, &binding);
    assert_eq!(
        bound_desk(engine, "out-a", view_b).as_deref(),
        Some("native-a-9"),
        "creation binds the swapped desk on out-a"
    );
    assert_eq!(
        bound_desk(engine, "out-b", view_a).as_deref(),
        Some("native-b-9"),
        "creation binds the swapped desk on out-b"
    );
}

fn accepted_batched(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
    batched: &[crate::world_report::BatchedCommand],
) -> crate::world_report::WorldReplyV4 {
    match engine.handle_report(report, batched).0 {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    }
}

/// Refused post-swap core select (claim 1): a select issued after
/// the swap commits and is then refused by the host settles the
/// view back to the swap-committed view. That refusal is not a
/// newer standing selection, so when the swap leg then refuses,
/// rollback must restore membership and views normally. Covered
/// with the refusal in its own report and in the same report as
/// the swap refusal, on the command output (out-a) and mirrored
/// (out-b).
#[test]
fn global_unique_host_owned_refused_post_swap_select_then_swap_refusal_restores() {
    for same_report in [false, true] {
        for refuse_a in [false, true] {
            let label = format!("same_report={same_report} refuse_a={refuse_a}");
            let (mut engine, view_a, view_b) = host_owned_focused_swap_scene();
            let natives0 = host_owned_two_natives("native-a-0", "native-b-0");
            let spare_a = engine.world.workspace.mapping["out-a"][1].clone();
            let spare_b = engine.world.workspace.mapping["out-b"][1].clone();
            let home_windows = vec![
                host_owned_window("win-a", "out-a", "native-a-0", 0),
                host_owned_window("win-b", "out-b", "native-b-0", 800),
            ];
            let select_cmd = if refuse_a {
                swap_command("out-b", &spare_b)
            } else {
                swap_command("out-a", &spare_a)
            };
            // Both legs refuse: each leg restores only its own
            // workspace, so the full pre-swap state needs both.
            let swap_attempts = vec![
                host_owned_member_attempt(
                    "op-20-swap-a",
                    "win-a",
                    "out-b",
                    &view_a,
                    true,
                    "out-a",
                    "native-a-0",
                    "out-a",
                    "native-a-0",
                ),
                host_owned_member_attempt(
                    "op-20-swap-b",
                    "win-b",
                    "out-a",
                    &view_b,
                    true,
                    "out-b",
                    "native-b-0",
                    "out-b",
                    "native-b-0",
                ),
            ];
            let mut swap = report(
                4,
                4,
                two_screens(),
                home_windows.clone(),
                vec![],
                "",
                Some(20),
                Some(swap_command("out-a", &view_b)),
            );
            swap.native = natives0.clone();
            accepted(&mut engine, &swap);
            let (select_output, spare, swap_view, other_home) = if refuse_a {
                ("out-b", &spare_b, &view_a, &view_b)
            } else {
                ("out-a", &spare_a, &view_b, &view_a)
            };
            // Bind the crossed desks before the newer select: a
            // bind echo after it would retire op-21 before its
            // refusal arrives.
            bind_created_desks(
                &mut engine,
                5,
                home_windows.clone(),
                &view_a,
                &view_b,
                &view_b,
                &view_a,
            );
            let mut select = report(
                6,
                6,
                two_screens(),
                home_windows.clone(),
                vec![],
                "",
                Some(21),
                Some(select_cmd.clone()),
            );
            select.native = natives_at(&engine, &view_b, &view_a);
            let swapped = accepted(&mut engine, &select);
            assert_eq!(
                view_of(&swapped, select_output).as_deref(),
                Some(spare.as_str()),
                "{label}: premise newer select executed"
            );
            assert!(
                engine
                    .world
                    .settlement
                    .retained
                    .iter()
                    .any(|r| r.target.operation_id == "op-21"),
                "{label}: premise op-21 still armed before refusal: retained={:?}",
                engine
                    .world
                    .settlement
                    .retained
                    .iter()
                    .map(|r| r.target.operation_id.clone())
                    .collect::<Vec<_>>(),
            );
            let settled_desk = desk_for(&engine, select_output, swap_view);
            let select_attempt = host_view_attempt(
                "op-21",
                select_output,
                spare,
                true,
                &settled_desk,
                &settled_desk,
                &settled_desk,
            );
            let refused_natives = natives_at(&engine, &view_b, &view_a);
            let mut refused = report(
                7,
                7,
                two_screens(),
                home_windows.clone(),
                vec![],
                "",
                None,
                None,
            );
            refused.native = refused_natives.clone();
            refused.view_attempts = vec![select_attempt];
            if same_report {
                refused.member_attempts = swap_attempts.clone();
            }
            let reply = accepted(&mut engine, &refused);
            if same_report {
                assert_eq!(
                    view_of(&reply, select_output).as_deref(),
                    Some(other_home.as_str()),
                    "{label}: same-report rollback restores the pre-swap view"
                );
            } else {
                assert_eq!(
                    view_of(&reply, select_output).as_deref(),
                    Some(swap_view.as_str()),
                    "{label}: refused select settles back to the swap view"
                );
                let mut failed = report(
                    8,
                    8,
                    two_screens(),
                    home_windows.clone(),
                    vec![],
                    "",
                    None,
                    None,
                );
                failed.native = refused_natives.clone();
                failed.member_attempts = swap_attempts.clone();
                let reply = accepted(&mut engine, &failed);
                assert_eq!(
                    view_of(&reply, select_output).as_deref(),
                    Some(other_home.as_str()),
                    "{label}: rollback after refused select restores the pre-swap view"
                );
                let other_output = if refuse_a { "out-a" } else { "out-b" };
                assert_eq!(
                    view_of(&reply, other_output).as_deref(),
                    Some(swap_view.as_str()),
                    "{label}: peer output also restores its pre-swap view"
                );
            }
            assert!(
                engine.world.workspace.mapping[select_output].contains(other_home),
                "{label}: refused unit restores to {select_output} ring: {:?}",
                engine.world.workspace.mapping[select_output]
            );
        }
    }
}

/// Two selects after the swap: when both are refused (one report
/// carrying both attempts), the swap view stands and rollback
/// proceeds. When only the second is refused, the first select
/// still stands and rollback preserves its view.
#[test]
fn global_unique_host_owned_two_post_swap_selects_refusals_decide_by_final_view() {
    // Both refused, sequential reports.
    let (mut engine, view_a, view_b) = host_owned_focused_swap_scene();
    let natives0 = host_owned_two_natives("native-a-0", "native-b-0");
    let spare_a = engine.world.workspace.mapping["out-a"][1].clone();
    let home_windows = vec![
        host_owned_window("win-a", "out-a", "native-a-0", 0),
        host_owned_window("win-b", "out-b", "native-b-0", 800),
    ];
    let mut swap = report(
        4,
        4,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        Some(20),
        Some(swap_command("out-a", &view_b)),
    );
    swap.native = natives0.clone();
    accepted(&mut engine, &swap);
    // Bind before the post-swap selects: a bind echo after them
    // would retire op-22 before its refusal arrives. Within the
    // select batch op-22 supersedes op-21, so only op-22's refusal
    // below is genuine; op-21's attempt is inert by supersession.
    bind_created_desks(
        &mut engine,
        5,
        home_windows.clone(),
        &view_a,
        &view_b,
        &view_b,
        &view_a,
    );
    let mut selects = report(
        6,
        6,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        Some(21),
        Some(swap_command("out-a", &spare_a)),
    );
    selects.native = natives_at(&engine, &view_b, &view_a);
    accepted_batched(
        &mut engine,
        &selects,
        &[crate::world_report::BatchedCommand::new(
            22,
            swap_command("out-a", &view_b),
        )],
    );
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .any(|r| r.target.operation_id == "op-22")
            && !engine
                .world
                .settlement
                .retained
                .iter()
                .any(|r| r.target.operation_id == "op-21"),
        "premise: op-22 armed, op-21 superseded: retained={:?}",
        engine
            .world
            .settlement
            .retained
            .iter()
            .map(|r| r.target.operation_id.clone())
            .collect::<Vec<_>>(),
    );
    let mut both_refused = report(
        7,
        7,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        None,
        None,
    );
    let desk_swap = desk_for(&engine, "out-a", &view_b);
    both_refused.native = natives_at(&engine, &view_b, &view_a);
    both_refused.view_attempts = vec![
        host_view_attempt(
            "op-21", "out-a", &spare_a, true, &desk_swap, &desk_swap, &desk_swap,
        ),
        host_view_attempt(
            "op-22", "out-a", &view_b, true, &desk_swap, &desk_swap, &desk_swap,
        ),
    ];
    let reply = accepted(&mut engine, &both_refused);
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(view_b.as_str()),
        "both selects refused: the swap view stands"
    );
    let mut failed = report(
        8,
        8,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        None,
        None,
    );
    failed.native = natives_at(&engine, &view_b, &view_a);
    failed.member_attempts = vec![
        host_owned_member_attempt(
            "op-20-swap-a",
            "win-a",
            "out-b",
            &view_a,
            true,
            "out-a",
            "native-a-0",
            "out-a",
            "native-a-0",
        ),
        host_owned_member_attempt(
            "op-20-swap-b",
            "win-b",
            "out-a",
            &view_b,
            true,
            "out-b",
            "native-b-0",
            "out-b",
            "native-b-0",
        ),
    ];
    let reply = accepted(&mut engine, &failed);
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(view_a.as_str()),
        "both selects refused: swap rollback restores the pre-swap view"
    );
    assert!(
        engine.world.workspace.mapping["out-b"].contains(&view_b),
        "win-b unit restores to out-b ring: {:?}",
        engine.world.workspace.mapping["out-b"]
    );

    // Second refused only: the first select still stands.
    let (mut engine, view_a, view_b) = host_owned_focused_swap_scene();
    let natives0 = host_owned_two_natives("native-a-0", "native-b-0");
    let spare_a = engine.world.workspace.mapping["out-a"][1].clone();
    let home_windows = vec![
        host_owned_window("win-a", "out-a", "native-a-0", 0),
        host_owned_window("win-b", "out-b", "native-b-0", 800),
    ];
    let mut swap = report(
        4,
        4,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        Some(20),
        Some(swap_command("out-a", &view_b)),
    );
    swap.native = natives0.clone();
    accepted(&mut engine, &swap);
    bind_created_desks(
        &mut engine,
        5,
        home_windows.clone(),
        &view_a,
        &view_b,
        &spare_a,
        &view_a,
    );
    let mut selects = report(
        6,
        6,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        Some(21),
        Some(swap_command("out-a", &spare_a)),
    );
    selects.native = natives_at(&engine, &spare_a, &view_a);
    accepted_batched(
        &mut engine,
        &selects,
        &[crate::world_report::BatchedCommand::new(
            22,
            swap_command("out-a", &view_b),
        )],
    );
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .any(|r| r.target.operation_id == "op-22"),
        "premise: op-22 armed before its refusal: retained={:?}",
        engine
            .world
            .settlement
            .retained
            .iter()
            .map(|r| r.target.operation_id.clone())
            .collect::<Vec<_>>(),
    );
    let mut second_refused = report(
        7,
        7,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        None,
        None,
    );
    let desk_spare = desk_for(&engine, "out-a", &spare_a);
    second_refused.native = natives_at(&engine, &spare_a, &view_a);
    second_refused.view_attempts = vec![host_view_attempt(
        "op-22",
        "out-a",
        &view_b,
        true,
        &desk_spare,
        &desk_spare,
        &desk_spare,
    )];
    let reply = accepted(&mut engine, &second_refused);
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(spare_a.as_str()),
        "second refused select settles back to the first select view"
    );
    let mut failed = report(
        8,
        8,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        None,
        None,
    );
    failed.native = natives_at(&engine, &spare_a, &view_a);
    failed.member_attempts = vec![
        host_owned_member_attempt(
            "op-20-swap-a",
            "win-a",
            "out-b",
            &view_a,
            true,
            "out-a",
            "native-a-0",
            "out-a",
            "native-a-0",
        ),
        host_owned_member_attempt(
            "op-20-swap-b",
            "win-b",
            "out-a",
            &view_b,
            true,
            "out-b",
            "native-b-0",
            "out-b",
            "native-b-0",
        ),
    ];
    let reply = accepted(&mut engine, &failed);
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(spare_a.as_str()),
        "first select still stands: rollback preserves its view"
    );
    assert!(
        !engine.world.workspace.mapping["out-a"].contains(&view_b),
        "membership still restores: {:?}",
        engine.world.workspace.mapping["out-a"]
    );
    assert_ne!(
        engine
            .world
            .workspace
            .history
            .logical_previous("out-a")
            .as_deref(),
        Some(spare_a.as_str()),
        "logical Previous must not equal the shown workspace"
    );
    let _ = view_a;
}

/// Outside switch after a refused select: the host refuses the
/// select, then the user pager-switches the output natively
/// before the refusal drains; the switch echo lands in the same
/// report as the refused attempt and stands. When the swap leg
/// then refuses, rollback preserves the switch.
#[test]
fn global_unique_host_owned_outside_switch_after_refused_select_preserved() {
    let (mut engine, view_a, view_b) = host_owned_focused_swap_scene();
    let natives0 = host_owned_two_natives("native-a-0", "native-b-0");
    let spare_a = engine.world.workspace.mapping["out-a"][1].clone();
    let home_windows = vec![
        host_owned_window("win-a", "out-a", "native-a-0", 0),
        host_owned_window("win-b", "out-b", "native-b-0", 800),
    ];
    let mut swap = report(
        4,
        4,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        Some(20),
        Some(swap_command("out-a", &view_b)),
    );
    swap.native = natives0.clone();
    accepted_batched(
        &mut engine,
        &swap,
        &[crate::world_report::BatchedCommand::new(
            21,
            swap_command("out-a", &spare_a),
        )],
    );
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .any(|r| r.target.operation_id == "op-21"),
        "op-21 retained before refusal report: retained={:?} views={:?}",
        engine
            .world
            .settlement
            .retained
            .iter()
            .map(|r| r.target.operation_id.clone())
            .collect::<Vec<_>>(),
        engine.world.workspace.views,
    );
    let mut refused = report(
        6,
        6,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        None,
        None,
    );
    let desk_swap = desk_for(&engine, "out-a", &view_b);
    let natives1 = natives_at(&engine, &spare_a, &view_a);
    refused.native = natives1.clone();
    refused.view_attempts = vec![host_view_attempt(
        "op-21", "out-a", &spare_a, true, &desk_swap, &desk_swap, &desk_swap,
    )];
    let reply = accepted(&mut engine, &refused);
    assert!(
        !engine
            .world
            .settlement
            .retained
            .iter()
            .any(|r| r.target.operation_id == "op-21"),
        "op-21 retired by the refusal report, not before it"
    );
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(spare_a.as_str()),
        "premise: outside switch stands with the refused select"
    );
    let mut failed = report(
        7,
        7,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        None,
        None,
    );
    failed.native = natives1.clone();
    failed.member_attempts = vec![
        host_owned_member_attempt(
            "op-20-swap-a",
            "win-a",
            "out-b",
            &view_a,
            true,
            "out-a",
            "native-a-0",
            "out-a",
            "native-a-0",
        ),
        host_owned_member_attempt(
            "op-20-swap-b",
            "win-b",
            "out-a",
            &view_b,
            true,
            "out-b",
            "native-b-0",
            "out-b",
            "native-b-0",
        ),
    ];
    let reply = accepted(&mut engine, &failed);
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(spare_a.as_str()),
        "outside switch still stands: rollback preserves it"
    );
    assert!(
        engine.world.workspace.mapping["out-b"].contains(&view_b),
        "membership still restores: {:?}",
        engine.world.workspace.mapping["out-b"]
    );
    let _ = view_a;
}

/// Chained swaps: a second swap after the first settles, then its
/// leg refuses. Rollback of the second swap restores the first
/// swap's crossed state.
#[test]
fn global_unique_host_owned_chained_swap_refusal_restores_first_swap() {
    let (mut engine, view_a, view_b) = host_owned_focused_swap_scene();
    let natives0 = host_owned_two_natives("native-a-0", "native-b-0");
    let home_windows = vec![
        host_owned_window("win-a", "out-a", "native-a-0", 0),
        host_owned_window("win-b", "out-b", "native-b-0", 800),
    ];
    let mut swap1 = report(
        4,
        4,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        Some(20),
        Some(swap_command("out-a", &view_b)),
    );
    swap1.native = natives0.clone();
    accepted(&mut engine, &swap1);
    // Bind a fresh desk for each crossed logical on its new output
    // before arrivals: window descriptors must name the desk bound
    // to the logical they occupy, or staged homing receipts name
    // the boot logical of that desk instead and never prove source
    // or target keys for the second swap.
    bind_created_desks(
        &mut engine,
        5,
        home_windows.clone(),
        &view_a,
        &view_b,
        &view_b,
        &view_a,
    );
    let crossed_windows = vec![
        host_owned_window("win-a", "out-b", "native-b-9", 0),
        host_owned_window("win-b", "out-a", "native-a-9", 800),
    ];
    let mut arrived = report(
        6,
        6,
        two_screens(),
        crossed_windows.clone(),
        vec![],
        "",
        None,
        None,
    );
    arrived.native = natives_at(&engine, &view_b, &view_a);
    arrived.member_attempts = vec![
        host_owned_member_attempt(
            "op-20-swap-a",
            "win-a",
            "out-b",
            &view_a,
            false,
            "out-a",
            "native-a-0",
            "out-b",
            "native-b-9",
        ),
        host_owned_member_attempt(
            "op-20-swap-b",
            "win-b",
            "out-a",
            &view_b,
            false,
            "out-b",
            "native-b-0",
            "out-a",
            "native-a-9",
        ),
    ];
    let reply = accepted(&mut engine, &arrived);
    assert_eq!(view_of(&reply, "out-a").as_deref(), Some(view_b.as_str()));
    assert_eq!(view_of(&reply, "out-b").as_deref(), Some(view_a.as_str()));
    // Second swap back, then its win-b leg refuses.
    let mut swap2 = report(
        7,
        7,
        two_screens(),
        crossed_windows.clone(),
        vec![],
        "",
        Some(30),
        Some(swap_command("out-a", &view_a)),
    );
    swap2.native = natives_at(&engine, &view_b, &view_a);
    let swapped2 = accepted(&mut engine, &swap2);
    assert_eq!(
        view_of(&swapped2, "out-a").as_deref(),
        Some(view_a.as_str())
    );
    let mut failed = report(
        8,
        8,
        two_screens(),
        crossed_windows.clone(),
        vec![],
        "",
        None,
        None,
    );
    // Rows aligned to the current rings by position (staging zips
    // order against ring), with the created desks kept present so
    // the refusal attempts' pre desks still resolve to the source
    // logicals. Currents are the swap-back views' desks.
    let aligned_row = |output: &str, current: &str, extra: &str| {
        // Two ring logicals share the boot desk binding in this
        // fixture (the spare was bound to it at spawn); a snapshot
        // order may not repeat a native, so the later duplicate
        // position carries a fresh spare desk id instead.
        let mut order: Vec<String> = Vec::new();
        for (index, logical) in engine.world.workspace.mapping[output].iter().enumerate() {
            let desk = desk_for(&engine, output, logical);
            if order.contains(&desk) {
                let suffix = if output == "out-a" { "a" } else { "b" };
                order.push(format!("native-{suffix}-{}", 10 + index));
            } else {
                order.push(desk);
            }
        }
        if !order.iter().any(|desk| desk == extra) {
            order.push(extra.to_owned());
        }
        let order_refs: Vec<&str> = order.iter().map(String::as_str).collect();
        let current_position = engine.world.workspace.mapping[output]
            .iter()
            .position(|logical| logical == current)
            .expect("current logical ringed");
        host_owned_native_row(output, &order_refs, order[current_position].as_str())
    };
    failed.native = vec![
        aligned_row("out-a", &view_a, "native-a-9"),
        aligned_row("out-b", &view_b, "native-b-9"),
    ];
    // Both legs latched refused: leg-a carries win-b back to out-b,
    // leg-b carries win-a back to out-a (op suffix by leg, member
    // by the leg's own member list).
    failed.member_attempts = vec![
        host_owned_member_attempt(
            "op-30-swap-a",
            "win-b",
            "out-b",
            &view_b,
            true,
            "out-a",
            "native-a-9",
            "out-a",
            "native-a-9",
        ),
        host_owned_member_attempt(
            "op-30-swap-b",
            "win-a",
            "out-a",
            &view_a,
            true,
            "out-b",
            "native-b-9",
            "out-b",
            "native-b-9",
        ),
    ];
    let reply = accepted(&mut engine, &failed);
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(view_b.as_str()),
        "second swap rollback restores the first swap view on out-a"
    );
    assert!(
        engine.world.workspace.mapping["out-a"].contains(&view_b),
        "win-b unit stays ringed on out-a: {:?}",
        engine.world.workspace.mapping["out-a"]
    );
}

/// Third-location adoption (claim 2): during the swap parent View
/// attempt the host reports an accepted post at a third workspace
/// (the user switched again mid-attempt), and a swap leg refuses
/// in the same report. The adopted outside view must be recorded
/// so the same-report rollback preserves it instead of
/// overwriting it with the pre-swap view.
#[test]
fn global_unique_host_owned_third_location_adoption_survives_same_report_refusal() {
    let (mut engine, view_a, view_b) = host_owned_focused_swap_scene();
    let natives0 = host_owned_two_natives("native-a-0", "native-b-0");
    let spare_a = engine.world.workspace.mapping["out-a"][1].clone();
    let home_windows = vec![
        host_owned_window("win-a", "out-a", "native-a-0", 0),
        host_owned_window("win-b", "out-b", "native-b-0", 800),
    ];
    let mut swap = report(
        4,
        4,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        Some(20),
        Some(swap_command("out-a", &view_b)),
    );
    swap.native = natives0.clone();
    accepted(&mut engine, &swap);
    let natives1 = host_owned_two_natives("native-a-1", "native-b-0");
    let mut report5 = report(
        5,
        5,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        None,
        None,
    );
    report5.native = natives1.clone();
    report5.view_attempts = vec![host_view_attempt(
        "op-20",
        "out-a",
        &view_b,
        false,
        "native-a-0",
        "native-a-1",
        "native-a-0",
    )];
    report5.member_attempts = vec![host_owned_member_attempt(
        "op-20-swap-b",
        "win-b",
        "out-a",
        &view_b,
        true,
        "out-b",
        "native-b-0",
        "out-b",
        "native-b-0",
    )];
    let reply = accepted(&mut engine, &report5);
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(spare_a.as_str()),
        "third-location switch survives the same-report rollback"
    );
    assert!(
        engine.world.workspace.mapping["out-b"].contains(&view_b),
        "membership still restores: {:?}",
        engine.world.workspace.mapping["out-b"]
    );
    assert!(
        engine.world.workspace.mapping["out-a"].contains(&spare_a),
        "adopted workspace stays ringed on out-a: {:?}",
        engine.world.workspace.mapping["out-a"]
    );
    let mut calm = report(6, 6, two_screens(), home_windows, vec![], "", None, None);
    calm.native = natives1;
    let reply = accepted(&mut engine, &calm);
    assert_eq!(view_of(&reply, "out-a").as_deref(), Some(spare_a.as_str()));
    // Previous reconciles from observed history (workspaces.md
    // history decision): the attempt preimage is the pre-swap view
    // desk, so the swap view was never observed on out-a and the
    // observed previous is the pre-swap view - which the rollback
    // leaves out of out-a scope, clearing the toggle. There is no
    // observed transition through the swap view to record.
    assert_eq!(
        engine
            .world
            .workspace
            .history
            .logical_previous("out-a")
            .as_deref(),
        None,
        "observed previous left scope at rollback: toggle clears"
    );
    let _ = view_a;
}

/// Same-view reselection after the swap: the user selects away
/// to the spare and back to the swap-committed view, both
/// accepted, then the swap leg refuses. The view-comparison
/// guard sees only the committed view standing, so rollback
/// undoes the swap in full and restores both displays and their
/// workspace lists: an explicit return to the committed view
/// does not preserve the swap, because the refused leg's
/// windows never moved and the committed view alone is not a
/// newer selection owning the output.
#[test]
fn global_unique_host_owned_reselect_committed_view_then_swap_refusal_rolls_back() {
    let (mut engine, view_a, view_b) = host_owned_focused_swap_scene();
    let natives0 = host_owned_two_natives("native-a-0", "native-b-0");
    let spare_a = engine.world.workspace.mapping["out-a"][1].clone();
    let home_windows = vec![
        host_owned_window("win-a", "out-a", "native-a-0", 0),
        host_owned_window("win-b", "out-b", "native-b-0", 800),
    ];
    let mut swap = report(
        4,
        4,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        Some(20),
        Some(swap_command("out-a", &view_b)),
    );
    swap.native = natives0.clone();
    accepted_batched(
        &mut engine,
        &swap,
        &[crate::world_report::BatchedCommand::new(
            21,
            swap_command("out-a", &spare_a),
        )],
    );
    bind_created_desks(
        &mut engine,
        5,
        home_windows.clone(),
        &view_a,
        &view_b,
        &spare_a,
        &view_a,
    );
    // The away select is confirmed by echo naming its target in
    // the bind report: spare stands on out-a.
    let desk_spare = desk_for(&engine, "out-a", &spare_a);
    let desk_swap = desk_for(&engine, "out-a", &view_b);
    assert_eq!(
        engine
            .world
            .workspace
            .views
            .get("out-a")
            .map(String::as_str),
        Some(spare_a.as_str()),
        "premise: away select shown after bind report"
    );
    // Back select to the committed view, accepted.
    let mut back = report(
        6,
        6,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        Some(22),
        Some(swap_command("out-a", &view_b)),
    );
    back.native = natives_at(&engine, &spare_a, &view_a);
    let reply = accepted(&mut engine, &back);
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(view_b.as_str()),
        "premise: return select executed"
    );
    let mut back_accepted = report(
        7,
        7,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        None,
        None,
    );
    back_accepted.native = natives_at(&engine, &view_b, &view_a);
    back_accepted.view_attempts = vec![host_view_attempt(
        "op-22",
        "out-a",
        &view_b,
        false,
        &desk_spare,
        &desk_swap,
        &desk_spare,
    )];
    let reply = accepted(&mut engine, &back_accepted);
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(view_b.as_str()),
        "premise: return select accepted and shown"
    );
    // Both swap legs refuse: full rollback to the pre-swap state,
    // even though the return select was explicitly accepted last.
    let mut failed = report(
        8,
        8,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        None,
        None,
    );
    failed.native = natives_at(&engine, &view_b, &view_a);
    failed.member_attempts = vec![
        host_owned_member_attempt(
            "op-20-swap-a",
            "win-a",
            "out-b",
            &view_a,
            true,
            "out-a",
            "native-a-0",
            "out-a",
            "native-a-0",
        ),
        host_owned_member_attempt(
            "op-20-swap-b",
            "win-b",
            "out-a",
            &view_b,
            true,
            "out-b",
            "native-b-0",
            "out-b",
            "native-b-0",
        ),
    ];
    let reply = accepted(&mut engine, &failed);
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(view_a.as_str()),
        "pinned current rule: committed view has no newer standing selection"
    );
    assert_eq!(
        view_of(&reply, "out-b").as_deref(),
        Some(view_b.as_str()),
        "pinned current rule: peer output restores pre-swap view"
    );
    assert!(
        engine.world.workspace.mapping["out-a"].contains(&view_a),
        "membership restores to out-a ring: {:?}",
        engine.world.workspace.mapping["out-a"]
    );
}

/// Refusal-first partial swap (host-owned): leg-a
/// refuses while leg-b is still in flight (win-b still on out-b).
/// The peer workspace stays shown on out-a, so the parent View and
/// pending focus must survive this report.
#[test]
fn global_unique_swap_leg_refuses_first_peer_stays_shown_host_owned() {
    let (mut engine, view_a, view_b) = host_owned_focused_swap_scene();
    let natives0 = host_owned_two_natives("native-a-0", "native-b-0");
    let home_windows = vec![
        host_owned_window("win-a", "out-a", "native-a-0", 0),
        host_owned_window("win-b", "out-b", "native-b-0", 800),
    ];
    let mut swap = report(
        4,
        4,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        Some(20),
        Some(swap_command("out-a", &view_b)),
    );
    swap.native = natives0.clone();
    accepted(&mut engine, &swap);
    let mut refused = report(
        5,
        5,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        None,
        None,
    );
    refused.native = natives0.clone();
    refused.member_attempts = vec![host_owned_member_attempt(
        "op-20-swap-a",
        "win-a",
        "out-b",
        &view_a,
        true,
        "out-a",
        "native-a-0",
        "out-a",
        "native-a-0",
    )];
    let reply = accepted(&mut engine, &refused);
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(view_b.as_str()),
        "peer workspace stays shown on out-a after refusal-first; views={:?} rings={:?} staged={:?}",
        engine.world.workspace.views,
        engine.world.workspace.mapping,
        engine.world.staged.homing,
    );
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .any(|r| r.target.operation_id == "op-20"),
        "parent View op-20 retained; retained={:?}",
        engine
            .world
            .settlement
            .retained
            .iter()
            .map(|r| r.target.operation_id.clone())
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .and_then(|p| p.cmd_seq),
        Some(20),
        "pending focus survives refusal-first",
    );
    assert_eq!(
        reply.focus_request.as_ref().and_then(|f| f.cmd_seq),
        Some(20),
        "focus republishes in refusal reply",
    );
}

/// Refusal-first partial swap (native-free).
#[test]
fn global_unique_swap_leg_refuses_first_peer_stays_shown() {
    let mut engine = global_unique_engine();
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)];
    let first = accepted(
        &mut engine,
        &report(1, 1, two_screens(), vec![], vec![], "", None, None),
    );
    let home_a = view_of(&first, "out-a").expect("home a");
    let home_b = view_of(&first, "out-b").expect("home b");
    accepted(
        &mut engine,
        &report(
            2,
            2,
            two_screens(),
            windows.clone(),
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(
            3,
            3,
            two_screens(),
            windows.clone(),
            vec![],
            "win-b",
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(4, 4, two_screens(), windows.clone(), vec![], "", None, None),
    );
    accepted(
        &mut engine,
        &report(
            5,
            5,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(20),
            Some(swap_command("out-a", &home_b)),
        ),
    );
    let mut refused = report(6, 6, two_screens(), windows.clone(), vec![], "", None, None);
    refused.member_attempts = vec![member_refused_swap(
        "op-20-swap-a",
        "win-a",
        "out-a",
        "out-b",
        &home_a,
    )];
    let reply = accepted(&mut engine, &refused);
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(home_b.as_str()),
        "peer stays shown on out-a; views={:?} staged={:?}",
        engine.world.workspace.views,
        engine.world.staged.homing,
    );
    assert_eq!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .and_then(|p| p.cmd_seq),
        Some(20),
        "pending focus survives refusal-first",
    );
    assert_eq!(
        reply.focus_request.as_ref().and_then(|f| f.cmd_seq),
        Some(20),
        "focus republishes in refusal reply",
    );
}

/// Newcomer on the swapped-in desktop (native-free): win-c opens on
/// out-a (then showing the swapped-in ws) while the swap is
/// pending; both legs then refuse. Rollback must restore rings
/// and member homes regardless of the newcomer.
#[test]
fn global_unique_swap_newcomer_on_swapped_in_desktop_then_both_legs_refuse() {
    let mut engine = global_unique_engine();
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)];
    let first = accepted(
        &mut engine,
        &report(1, 1, two_screens(), vec![], vec![], "", None, None),
    );
    let home_a = view_of(&first, "out-a").expect("home a");
    let home_b = view_of(&first, "out-b").expect("home b");
    accepted(
        &mut engine,
        &report(
            2,
            2,
            two_screens(),
            windows.clone(),
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(
            3,
            3,
            two_screens(),
            windows.clone(),
            vec![],
            "win-b",
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(4, 4, two_screens(), windows.clone(), vec![], "", None, None),
    );
    accepted(
        &mut engine,
        &report(
            5,
            5,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(20),
            Some(swap_command("out-a", &home_b)),
        ),
    );
    // Newcomer win-c appears on out-a while the swap is pending,
    // in the same report where both legs refuse.
    let mut with_new = windows.clone();
    with_new.push(fact("win-c", "out-a", 100));
    let mut failed = report(6, 6, two_screens(), with_new, vec![], "", None, None);
    failed.member_attempts = vec![
        member_refused_swap("op-20-swap-a", "win-a", "out-a", "out-b", &home_a),
        member_refused_swap("op-20-swap-b", "win-b", "out-b", "out-a", &home_b),
    ];
    let reply = accepted(&mut engine, &failed);
    let home_of = |engine: &WorldEngine, w: &str| {
        engine
            .world
            .workspace
            .members
            .get(&WindowId(w.to_owned()))
            .map(|m| (m.home.output.0.clone(), m.home.workspace.0.clone()))
    };
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(home_a.as_str()),
        "out-a view restored; views={:?} rings={:?} staged={:?} homes a={:?} b={:?} c={:?}",
        engine.world.workspace.views,
        engine.world.workspace.mapping,
        engine.world.staged.homing,
        home_of(&engine, "win-a"),
        home_of(&engine, "win-b"),
        home_of(&engine, "win-c"),
    );
    assert_eq!(
        view_of(&reply, "out-b").as_deref(),
        Some(home_b.as_str()),
        "out-b view restored; rings={:?}",
        engine.world.workspace.mapping,
    );
    assert!(
        engine.world.workspace.mapping["out-b"].contains(&home_b),
        "ws-b restored to out-b ring: {:?}",
        engine.world.workspace.mapping["out-b"],
    );
    assert!(
        !engine.world.workspace.mapping["out-a"].contains(&home_b),
        "ws-b not left in out-a ring: {:?}",
        engine.world.workspace.mapping["out-a"],
    );
    assert!(
        engine.world.workspace.mapping["out-a"].contains(&home_a),
        "F2: ws-a restored to out-a ring: {:?}",
        engine.world.workspace.mapping["out-a"],
    );
    assert_eq!(
        home_of(&engine, "win-b"),
        Some(("out-b".to_owned(), home_b.clone())),
        "win-b home restored to out-b; staged={:?}",
        engine.world.staged.homing,
    );
    assert_eq!(
        home_of(&engine, "win-a"),
        Some(("out-a".to_owned(), home_a.clone())),
        "win-a home restored to out-a",
    );
}

/// Newcomer on the swapped-in desktop (host-owned): a newcomer opens on
/// the swapped-in workspace's fresh desk on out-a while the swap
/// is pending; both legs then refuse. Rollback must restore views,
/// rings and both moved windows' homes regardless of the newcomer.
#[test]
fn swap_refusal_newcomer_on_bound_target_desk_host_owned_restores() {
    let (mut engine, view_a, view_b) = host_owned_focused_swap_scene();
    let natives0 = host_owned_two_natives("native-a-0", "native-b-0");
    let home_windows = vec![
        host_owned_window("win-a", "out-a", "native-a-0", 0),
        host_owned_window("win-b", "out-b", "native-b-0", 800),
    ];
    let mut swap = report(
        4,
        4,
        two_screens(),
        home_windows.clone(),
        vec![],
        "",
        Some(20),
        Some(swap_command("out-a", &view_b)),
    );
    swap.native = natives0.clone();
    accepted(&mut engine, &swap);
    bind_created_desks(
        &mut engine,
        5,
        home_windows.clone(),
        &view_a,
        &view_b,
        &view_b,
        &view_a,
    );
    let mut with_new = home_windows.clone();
    with_new.push(host_owned_window("win-c", "out-a", "native-a-9", 100));
    let mut failed = report(6, 6, two_screens(), with_new, vec![], "", None, None);
    failed.native = natives_at(&engine, &view_b, &view_a);
    failed.member_attempts = vec![
        host_owned_member_attempt(
            "op-20-swap-a",
            "win-a",
            "out-b",
            &view_a,
            true,
            "out-a",
            "native-a-0",
            "out-a",
            "native-a-0",
        ),
        host_owned_member_attempt(
            "op-20-swap-b",
            "win-b",
            "out-a",
            &view_b,
            true,
            "out-b",
            "native-b-0",
            "out-b",
            "native-b-0",
        ),
    ];
    let reply = accepted(&mut engine, &failed);
    let home_of = |engine: &WorldEngine, w: &str| {
        engine
            .world
            .workspace
            .members
            .get(&WindowId(w.to_owned()))
            .map(|m| (m.home.output.0.clone(), m.home.workspace.0.clone()))
    };
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(view_a.as_str()),
        "HO newcomer: out-a view restored; views={:?} rings={:?} staged={:?}",
        engine.world.workspace.views,
        engine.world.workspace.mapping,
        engine.world.staged.homing,
    );
    assert_eq!(
        view_of(&reply, "out-b").as_deref(),
        Some(view_b.as_str()),
        "HO newcomer: out-b view restored; rings={:?}",
        engine.world.workspace.mapping,
    );
    assert!(
        engine.world.workspace.mapping["out-b"].contains(&view_b),
        "HO newcomer: view_b restored to out-b ring: {:?}",
        engine.world.workspace.mapping["out-b"],
    );
    assert!(
        reply
            .transfers
            .iter()
            .all(|transfer| !format!("{transfer:?}").contains("win-c")),
        "HO newcomer: no unsolicited newcomer transfer published: {:?}",
        reply.transfers,
    );
    assert!(
        !engine.world.workspace.mapping["out-a"].contains(&view_b),
        "HO newcomer: view_b not left in out-a ring: {:?}",
        engine.world.workspace.mapping["out-a"],
    );
    assert_eq!(
        home_of(&engine, "win-b"),
        Some(("out-b".to_owned(), view_b.clone())),
        "HO newcomer: win-b home restored; staged={:?}",
        engine.world.staged.homing,
    );
    assert_eq!(
        home_of(&engine, "win-a"),
        Some(("out-a".to_owned(), view_a.clone())),
        "HO newcomer: win-a home restored",
    );
    // The newcomer never becomes a homed member: after the
    // refusal report it has no member home and stages at view_b's
    // restored output; after a calm report it is unhomed entirely
    // (its desk unbound at rollback) with no transfer published.
    assert_eq!(
        home_of(&engine, "win-c"),
        None,
        "HO newcomer: no member home after refusal report",
    );
    assert_eq!(
        engine
            .world
            .staged
            .homing
            .get(&WindowId("win-c".to_owned()))
            .map(|key| (key.output.0.clone(), key.workspace.0.clone())),
        Some(("out-b".to_owned(), view_b.clone())),
        "HO newcomer: staged at restored target output after refusal; staged={:?}",
        engine.world.staged.homing,
    );
    let mut calm_windows = home_windows.clone();
    calm_windows.push(host_owned_window("win-c", "out-a", "native-a-9", 100));
    let mut calm = report(7, 7, two_screens(), calm_windows, vec![], "", None, None);
    calm.native = natives_at(&engine, &view_a, &view_b);
    let calm_reply = accepted(&mut engine, &calm);
    assert!(
        calm_reply
            .transfers
            .iter()
            .all(|transfer| !format!("{transfer:?}").contains("win-c")),
        "HO newcomer: calm report publishes no newcomer transfer: {:?}",
        calm_reply.transfers,
    );
    assert_eq!(
        home_of(&engine, "win-c"),
        None,
        "HO newcomer: still no member home after calm report; staged={:?}",
        engine.world.staged.homing,
    );
    assert!(
        !engine
            .world
            .staged
            .homing
            .contains_key(&WindowId("win-c".to_owned())),
        "HO newcomer: unhomed after calm report, not stranded on out-a: {:?}",
        engine.world.staged.homing,
    );
}

/// Regression: out-b disconnects while a swap is pending, then
/// returns with both legs refused. The flight holds across the
/// gap and rollback restores both displays on return.
#[test]
fn swap_refusal_after_disconnect_return_restores() {
    let mut engine = global_unique_engine();
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)];
    let first = accepted(
        &mut engine,
        &report(1, 1, two_screens(), vec![], vec![], "", None, None),
    );
    let home_a = view_of(&first, "out-a").expect("home a");
    let home_b = view_of(&first, "out-b").expect("home b");
    accepted(
        &mut engine,
        &report(
            2,
            2,
            two_screens(),
            windows.clone(),
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(
            3,
            3,
            two_screens(),
            windows.clone(),
            vec![],
            "win-b",
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(4, 4, two_screens(), windows.clone(), vec![], "", None, None),
    );
    accepted(
        &mut engine,
        &report(
            5,
            5,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(20),
            Some(swap_command("out-a", &home_b)),
        ),
    );
    // out-b disconnects while the swap is pending; both legs
    // refuse in the disconnect report and hold across the gap.
    let mut unplugged = report(
        6,
        6,
        vec![screen("out-a", 0)],
        vec![fact("win-a", "out-a", 0)],
        vec![],
        "",
        None,
        None,
    );
    unplugged.member_attempts = vec![
        member_refused_swap("op-20-swap-a", "win-a", "out-a", "out-b", &home_a),
        member_refused_swap("op-20-swap-b", "win-b", "out-b", "out-a", &home_b),
    ];
    accepted(&mut engine, &unplugged);
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .any(|r| r.target.operation_id == "op-20-swap-a"),
        "premise: swap leg held across the disconnect; retained={:?}",
        engine
            .world
            .settlement
            .retained
            .iter()
            .map(|r| r.target.operation_id.clone())
            .collect::<Vec<_>>(),
    );
    // out-b returns; the held refusals settle on return.
    let reply = accepted(
        &mut engine,
        &report(7, 7, two_screens(), windows.clone(), vec![], "", None, None),
    );
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(home_a.as_str()),
        "disconnect/return: out-a view restored; views={:?} rings={:?}",
        engine.world.workspace.views,
        engine.world.workspace.mapping,
    );
    // The returned output reseeds its shown view on return, so
    // out-b's view is whatever in-ring workspace seeding chose;
    // the held rollback still restores rings and member homes.
    let view_b_now = view_of(&reply, "out-b").expect("out-b view after return");
    assert!(
        engine.world.workspace.mapping["out-b"].contains(&view_b_now),
        "disconnect/return: out-b view in its ring; rings={:?}",
        engine.world.workspace.mapping,
    );
    assert!(
        engine.world.workspace.mapping["out-a"].contains(&home_a)
            && engine.world.workspace.mapping["out-b"].contains(&home_b)
            && !engine.world.workspace.mapping["out-a"].contains(&home_b),
        "disconnect/return: rings restored: {:?}",
        engine.world.workspace.mapping,
    );
    let home_of = |engine: &WorldEngine, w: &str| {
        engine
            .world
            .workspace
            .members
            .get(&WindowId(w.to_owned()))
            .map(|m| (m.home.output.0.clone(), m.home.workspace.0.clone()))
    };
    assert_eq!(
        home_of(&engine, "win-a"),
        Some(("out-a".to_owned(), home_a.clone())),
        "disconnect/return: win-a home restored",
    );
    assert_eq!(
        home_of(&engine, "win-b"),
        Some(("out-b".to_owned(), home_b.clone())),
        "disconnect/return: win-b home restored",
    );
}

/// Separate-report swap refusals: the first leg's rollback publishes
/// a fallback view on its target while the peer leg is still in
/// flight. The peer's later refusal must not read that internal
/// fallback as a newer selection; both outputs restore. `first_a`
/// picks which leg refuses first. Returns the final reply views.
fn separate_refusals_restore(first_a: bool) -> (Option<String>, Option<String>) {
    let (mut engine, ring_a, ring_b, windows) = swap_history_scene();
    let (home_a, home_b) = (ring_a[0].clone(), ring_b[0].clone());
    accepted(
        &mut engine,
        &report(
            9,
            9,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(20),
            Some(swap_command("out-a", &home_b)),
        ),
    );
    let refuse = |engine: &mut WorldEngine, seq: u64, a: bool| {
        let mut refused = report(
            seq,
            seq,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            None,
            None,
        );
        refused.member_attempts = vec![if a {
            member_refused_swap("op-20-swap-a", "win-a", "out-a", "out-b", &home_a)
        } else {
            member_refused_swap("op-20-swap-b", "win-b", "out-b", "out-a", &home_b)
        }];
        accepted(engine, &refused)
    };
    let first = refuse(&mut engine, 10, first_a);
    // Premise: peer stays shown; first target shows its ring spare.
    let (first_target, spare) = if first_a {
        ("out-b", &ring_b[1])
    } else {
        ("out-a", &ring_a[1])
    };
    assert_eq!(
        view_of(&first, first_target).as_deref(),
        Some(spare.as_str()),
        "premise: fallback on first target"
    );
    let reply = refuse(&mut engine, 11, !first_a);
    let views = (view_of(&reply, "out-a"), view_of(&reply, "out-b"));
    assert_eq!(
        views.0.as_deref(),
        Some(home_a.as_str()),
        "out-a restored: views={:?} rings={:?}",
        engine.world.workspace.views,
        engine.world.workspace.mapping
    );
    assert_eq!(
        views.1.as_deref(),
        Some(home_b.as_str()),
        "out-b restored: views={:?} rings={:?}",
        engine.world.workspace.views,
        engine.world.workspace.mapping
    );
    views
}

#[test]
fn global_unique_swap_separate_refusals_a_first_restores() {
    separate_refusals_restore(true);
}

#[test]
fn global_unique_swap_separate_refusals_b_first_restores() {
    separate_refusals_restore(false);
}

/// A genuine newer selection between the two refusal reports must
/// survive the second rollback.
#[test]
fn global_unique_swap_separate_refusals_genuine_newer_selection_survives() {
    let mut engine = global_unique_engine();
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)];
    let first = accepted(
        &mut engine,
        &report(1, 1, two_screens(), vec![], vec![], "", None, None),
    );
    let (home_a, home_b) = (
        view_of(&first, "out-a").unwrap(),
        view_of(&first, "out-b").unwrap(),
    );
    accepted(
        &mut engine,
        &report(
            2,
            2,
            two_screens(),
            windows.clone(),
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(
            3,
            3,
            two_screens(),
            windows.clone(),
            vec![],
            "win-b",
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(4, 4, two_screens(), windows.clone(), vec![], "", None, None),
    );
    accepted(
        &mut engine,
        &report(
            5,
            5,
            two_screens(),
            windows.clone(),
            vec![],
            "",
            Some(20),
            Some(swap_command("out-a", &home_b)),
        ),
    );
    let mut refused = report(6, 6, two_screens(), windows.clone(), vec![], "", None, None);
    refused.member_attempts = vec![member_refused_swap(
        "op-20-swap-a",
        "win-a",
        "out-a",
        "out-b",
        &home_a,
    )];
    let first = accepted(&mut engine, &refused);
    let fallback = view_of(&first, "out-b").expect("fallback on out-b");
    // Newcomer on out-b mints a distinct trailing workspace; the
    // user then selects it: a genuine newer selection.
    let mut with_new = windows.clone();
    with_new.push(fact("win-c", "out-b", 900));
    accepted(
        &mut engine,
        &report(
            7,
            7,
            two_screens(),
            with_new.clone(),
            vec![],
            "",
            None,
            None,
        ),
    );
    let genuine = engine.world.workspace.mapping["out-b"]
        .iter()
        .find(|id| **id != fallback && **id != home_b)
        .cloned()
        .expect("distinct out-b workspace");
    let selected = accepted(
        &mut engine,
        &report(
            8,
            8,
            two_screens(),
            with_new.clone(),
            vec![],
            "",
            Some(21),
            Some(swap_command("out-b", &genuine)),
        ),
    );
    assert_eq!(
        view_of(&selected, "out-b").as_deref(),
        Some(genuine.as_str()),
        "premise: genuine selection executed"
    );
    let mut refused = report(9, 9, two_screens(), with_new, vec![], "", None, None);
    refused.member_attempts = vec![member_refused_swap(
        "op-20-swap-b",
        "win-b",
        "out-b",
        "out-a",
        &home_b,
    )];
    let reply = accepted(&mut engine, &refused);
    assert_eq!(
        view_of(&reply, "out-b").as_deref(),
        Some(genuine.as_str()),
        "genuine selection survives; views={:?}",
        engine.world.workspace.views
    );
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(home_a.as_str()),
        "peer output restores"
    );
}
