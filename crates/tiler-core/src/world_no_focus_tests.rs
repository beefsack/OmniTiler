//! No-focused-window directional focus (User 2026-10-26): with no focused
//! window, direction-only focus starts at the current workspace/output
//! resolved from the neutral action context and crosses to the adjacent
//! output by the shared cross-output entry-edge selection (edge-touching
//! tiled candidates in canonical projected allocation, most-recently
//! focused candidate first, else largest overlap with the source
//! usable-area span, else DFS child order), otherwise it is a no-op.
//! Never selects a current-workspace window. Companion proof that
//! host-caused focus loss on an observation-only report emits no forced
//! focus effect.

use crate::directional::{Direction, OutputId, WindowId, WorkspaceId};
use crate::geometry::Rect;
use crate::size_hints::WindowSizeHints;
use crate::world_diagnostics::{DiagnosticKind, DiagnosticLevel, VecSink};
use crate::world_engine::{WorldEngine, WorldOutcome};
use crate::world_report::{
    BatchedCommand, CommandRejectKind, FocusDirectionalSubject, PresentationIngressV4,
    PresentationRowV4, ScreenReport, WORLD_CONTRACT_VERSION, WindowFact, WorldCommand,
    WorldReportV4,
};

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

fn screen_sized(output: &str, x: i32, y: i32, w: i32, h: i32) -> ScreenReport {
    ScreenReport {
        output: OutputId(output.to_owned()),
        full_rect: Some(rect(x, y, w, h)),
        work_area: Some(rect(x, y, w, h)),
        complete: true,
        scale: 1.0,
        identity: crate::world_report::OutputIdentity::unknown(),
    }
}

fn side_by_side() -> Vec<ScreenReport> {
    vec![
        screen_sized("out-a", 0, 0, 800, 600),
        screen_sized("out-b", 800, 0, 800, 600),
    ]
}

fn stacked() -> Vec<ScreenReport> {
    vec![
        screen_sized("out-a", 0, 0, 800, 600),
        screen_sized("out-c", 0, 600, 800, 600),
    ]
}

fn square_side_by_side() -> Vec<ScreenReport> {
    vec![
        screen_sized("out-a", 0, 0, 600, 600),
        screen_sized("out-b", 600, 0, 600, 600),
    ]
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

fn unreadable_fact(window: &str, output: &str) -> WindowFact {
    WindowFact {
        rect: None,
        ..fact(window, output, 0)
    }
}

fn wide_fact(window: &str, output: &str, x: i32) -> WindowFact {
    WindowFact {
        rect: Some(rect(x, 0, 200, 40)),
        ..fact(window, output, x)
    }
}

fn target_tree_shape(
    engine: &WorldEngine,
    output: &str,
) -> (crate::session::DomainKey, Option<crate::directional::Node>) {
    let view = engine.logical_view(output).expect("view");
    let key = crate::session::DomainKey {
        output: OutputId(output.to_owned()),
        workspace: WorkspaceId(view),
    };
    let tree = engine.world.layout.tree(&key).cloned();
    (key, tree)
}

fn dfs_windows_of(
    tree: &crate::directional::Node,
    engine: &WorldEngine,
    key: &crate::session::DomainKey,
) -> Vec<String> {
    fn walk(node: &crate::directional::Node, out: &mut Vec<crate::directional::NodeId>) {
        match node {
            crate::directional::Node::Leaf { id } => out.push(id.clone()),
            crate::directional::Node::Group { children, .. } => {
                for child in children {
                    walk(child, out);
                }
            }
        }
    }
    let mut leaves = Vec::new();
    walk(tree, &mut leaves);
    leaves
        .iter()
        .map(|leaf| {
            engine
                .world
                .layout
                .window_for_leaf(key, leaf)
                .expect("link")
                .0
                .clone()
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn report(
    seq: u64,
    screens: Vec<ScreenReport>,
    windows: Vec<WindowFact>,
    views: Vec<(&str, &str)>,
    focused: &str,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
    action_foreground: Option<&str>,
    cursor: Option<(i32, i32)>,
) -> WorldReportV4 {
    // v4 carries no view-echo lane; every call site here already passes an
    // empty lane, so the port asserts that.
    assert!(
        views.is_empty(),
        "v4 has no views lane: {} echo(s) cannot convert",
        views.len()
    );
    WorldReportV4 {
        contract_version: WORLD_CONTRACT_VERSION,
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
        held_windows: Vec::new(),
        closed: Vec::new(),
        native: Vec::new(),
        held_native: Vec::new(),
        cursor,
        cursor_hit: None,
        focused_global: focused.to_owned(),
        foreground_known: !focused.is_empty(),
        action_foreground: action_foreground.map(|output| OutputId(output.to_owned())),
        action_cached: None,
        action_outputs: vec![
            OutputId("out-a".to_owned()),
            OutputId("out-b".to_owned()),
            OutputId("out-c".to_owned()),
        ],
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

fn accepted(engine: &mut WorldEngine, report: &WorldReportV4) -> crate::world_report::WorldReplyV4 {
    accepted_with_settlements(engine, report).0
}

fn accepted_with_settlements(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
) -> (
    crate::world_report::WorldReplyV4,
    Vec<crate::world_report::BatchDisposition>,
) {
    match engine.handle_report(report, &[]) {
        (WorldOutcome::Accepted(reply), settlements) => (reply, settlements),
        (other, _) => panic!("expected accepted, got {other:?}"),
    }
}

fn no_focus_command(direction: &str) -> WorldCommand {
    WorldCommand::FocusDirectional {
        window: crate::world_report::FocusDirectionalSubject::NoFocus,
        direction: crate::directional::Direction::parse_wire(direction).expect("direction"),
    }
}

fn current_focus_command(direction: &str) -> WorldCommand {
    WorldCommand::FocusDirectional {
        window: crate::world_report::FocusDirectionalSubject::CurrentFocus,
        direction: crate::directional::Direction::parse_wire(direction).expect("direction"),
    }
}

/// The two subjects that share the explicit no-focus route: explicit
/// `NoFocus` keeps its unknown-foreground fixture, while `CurrentFocus`
/// must first be proven authoritatively windowless.
#[derive(Clone, Copy, Debug)]
enum FocusRoute {
    ExplicitNoFocus,
    AuthoritativeCurrentFocus,
}

const FOCUS_ROUTES: [FocusRoute; 2] = [
    FocusRoute::ExplicitNoFocus,
    FocusRoute::AuthoritativeCurrentFocus,
];

impl FocusRoute {
    fn command(self, direction: &str) -> WorldCommand {
        match self {
            Self::ExplicitNoFocus => no_focus_command(direction),
            Self::AuthoritativeCurrentFocus => current_focus_command(direction),
        }
    }

    fn prepare(self, report: WorldReportV4) -> WorldReportV4 {
        match self {
            Self::ExplicitNoFocus => report,
            Self::AuthoritativeCurrentFocus => proven_no_focus(report),
        }
    }
}

/// Mark an empty global focus read as positively known no-client
/// (`foreground_known`), the only state that authoritatively proves that no
/// window owns keyboard focus.
fn proven_no_focus(mut report: WorldReportV4) -> WorldReportV4 {
    assert!(
        report.focused_global.is_empty(),
        "proven no-focus requires an empty global focus read"
    );
    report.foreground_known = true;
    report
}

fn retained_outcome(
    settlements: &[crate::world_report::BatchDisposition],
) -> (String, Option<String>) {
    assert_eq!(
        settlements.len(),
        1,
        "expected one settlement: {settlements:?}"
    );
    match &settlements[0].disposition {
        crate::world_report::CommandDisposition::Executed(Some(
            crate::world_report::CommandResult::Directional { outcome, cause, .. },
        )) => (outcome.as_str().to_owned(), cause.clone()),
        other => panic!("expected directional result, got {other:?}"),
    }
}

/// Bootstrap two side-by-side outputs and record explicit focus history:
/// win-a2 is the current source selection, win-b2 the remembered target
/// selection. Returns the engine ready for a no-focus command.
fn seeded_history() -> WorldEngine {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let screens = side_by_side();
    let windows = || {
        vec![
            fact("win-a1", "out-a", 10),
            fact("win-a2", "out-a", 100),
            fact("win-b1", "out-b", 810),
            fact("win-b2", "out-b", 900),
        ]
    };
    accepted(
        &mut engine,
        &report(
            1,
            screens.clone(),
            windows(),
            vec![],
            "",
            None,
            None,
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(
            2,
            screens.clone(),
            windows(),
            vec![],
            "win-a2",
            None,
            None,
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(
            3,
            screens.clone(),
            windows(),
            vec![],
            "win-b2",
            None,
            None,
            None,
            None,
        ),
    );
    // Host-caused focus loss: no command, positively known no-client.
    let loss = accepted(
        &mut engine,
        &proven_no_focus(report(
            4,
            screens,
            windows(),
            vec![],
            "",
            None,
            None,
            None,
            None,
        )),
    );
    assert!(loss.focus_request.is_none());
    engine
}

/// Resolver-level table: the authoritative baseline maps literal
/// `CurrentFocus` to `NoFocus`, and flipping exactly one retained fact
/// leaves the original `CurrentFocus` unresolved, except a logical cursor
/// which resolves to its explicit window.
#[test]
fn authoritative_windowless_resolution_flips_each_guard_term() {
    #[derive(Clone, Copy, Debug)]
    enum Expected {
        NoFocus,
        CurrentFocus,
        Window(&'static str),
    }

    type Setup = fn(&mut WorldEngine);
    let cases: [(&str, Setup, Expected); 7] = [
        ("authoritative baseline", |_| {}, Expected::NoFocus),
        (
            "logical focus cursor",
            |engine| {
                engine.tx(|tx| {
                    tx.world.focus.logical_focus_cursor = Some(WindowId("win-a1".to_owned()));
                });
            },
            Expected::Window("win-a1"),
        ),
        (
            "same-batch focus issuance",
            |engine| {
                engine.tx(|tx| tx.world.staged.batch_focus_issued = true);
            },
            Expected::CurrentFocus,
        ),
        (
            "retained pending focus",
            |engine| {
                engine.tx(|tx| {
                    tx.world.focus.pending_focus = Some(crate::world_close_focus::PendingFocus {
                        id: "focus-pending".to_owned(),
                        target: crate::world_report::FocusTarget::Window(WindowId(
                            "win-b1".to_owned(),
                        )),
                        output: OutputId("out-b".to_owned()),
                        workspace: "workspace-b".to_owned(),
                        issued_revision: 1,
                        cause: crate::world_report::FocusRequestCause::ExplicitCommand,
                        cmd_seq: Some(1),
                        after_shown: None,
                        feedback: None,
                        recorded_fallback: None,
                        recorded_fallback_via_other_output: false,
                        stale_minimized_foreground: None,
                        active_destination: None,
                    });
                });
            },
            Expected::CurrentFocus,
        ),
        (
            "nonempty global focus",
            |engine| {
                engine.tx(|tx| {
                    std::sync::Arc::make_mut(&mut tx.world.staged.observation).focused_global =
                        "win-ghost".to_owned();
                });
            },
            Expected::CurrentFocus,
        ),
        (
            "unknown foreground provenance",
            |engine| {
                engine.tx(|tx| {
                    std::sync::Arc::make_mut(&mut tx.world.staged.observation).foreground_known =
                        false;
                });
            },
            Expected::CurrentFocus,
        ),
        (
            "incomplete inventory",
            |engine| {
                engine.tx(|tx| {
                    std::sync::Arc::make_mut(&mut tx.world.staged.observation).inventory_complete =
                        false;
                });
            },
            Expected::CurrentFocus,
        ),
    ];

    for (case, setup, expected) in cases {
        let mut engine = seeded_history();
        setup(&mut engine);
        let command = current_focus_command("right");
        let (focus, resolved) = engine.tx_ro(|tx| {
            let (focus, resolved) = tx.resolve_command_subject(&command);
            (focus, resolved.into_owned())
        });
        match expected {
            Expected::NoFocus => {
                assert!(focus.is_none(), "{case}: unexpected resolved window");
                assert!(
                    matches!(
                        &resolved,
                        WorldCommand::FocusDirectional {
                            window: FocusDirectionalSubject::NoFocus,
                            direction: Direction::Right,
                        }
                    ),
                    "{case}: expected literal NoFocus, got {resolved:?}"
                );
            }
            Expected::CurrentFocus => {
                assert!(focus.is_none(), "{case}: unexpected resolved window");
                assert!(
                    matches!(
                        &resolved,
                        WorldCommand::FocusDirectional {
                            window: FocusDirectionalSubject::CurrentFocus,
                            direction: Direction::Right,
                        }
                    ),
                    "{case}: expected unresolved CurrentFocus, got {resolved:?}"
                );
            }
            Expected::Window(window) => {
                assert_eq!(
                    focus.as_ref().map(|id| id.0.as_str()),
                    Some(window),
                    "{case}: cursor subject"
                );
                assert!(
                    matches!(
                        &resolved,
                        WorldCommand::FocusDirectional {
                            window: FocusDirectionalSubject::Window(id),
                            direction: Direction::Right,
                        } if id.0.as_str() == window
                    ),
                    "{case}: expected resolved Window({window}), got {resolved:?}"
                );
            }
        }
    }
}

#[test]
fn no_focus_crosses_occupied_origin_to_existing_selection() {
    for route in FOCUS_ROUTES {
        occupied_origin_route(route);
    }
}

fn occupied_origin_route(route: FocusRoute) {
    // Occupied source with two windows: tall facts admit stacked, so
    // both destination leaves touch the Right entry edge and the seeded
    // MRU leaf (win-b2) wins. Never a current-workspace window.
    let mut engine = seeded_history();
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &route.prepare(report(
            5,
            side_by_side(),
            vec![
                fact("win-a1", "out-a", 10),
                fact("win-a2", "out-a", 100),
                fact("win-b1", "out-b", 810),
                fact("win-b2", "out-b", 900),
            ],
            vec![],
            "",
            Some(11),
            Some(route.command("right")),
            Some("out-a"),
            None,
        )),
    );
    let request = reply
        .focus_request
        .as_ref()
        .expect("explicit focus request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b2"
    );
    assert_eq!(request.id, format!("focus-{}", reply.state_revision));
    assert_eq!(request.issued_revision, reply.state_revision);
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );
    assert_eq!(request.cmd_seq, Some(11));
    assert_eq!(request.after_shown, None);
    assert_eq!(settlements.len(), 1);
    assert!(
        matches!(
            settlements[0].disposition,
            crate::world_report::CommandDisposition::Executed(None)
        ),
        "success rides the effect like focused crossing: {:?}",
        settlements[0].disposition
    );
    assert!(
        engine.retained_transfers().is_empty(),
        "read-only selection retains nothing"
    );
}

#[test]
fn no_focus_crosses_empty_origin() {
    for route in FOCUS_ROUTES {
        empty_origin_route(route);
    }
}

fn empty_origin_route(route: FocusRoute) {
    // Empty source workspace: no local subject exists, yet the adjacent
    // output's selection is still reached.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let screens = side_by_side();
    accepted(
        &mut engine,
        &report(
            1,
            screens.clone(),
            vec![fact("win-b1", "out-b", 810)],
            vec![],
            "",
            None,
            None,
            None,
            None,
        ),
    );
    let reply = accepted(
        &mut engine,
        &route.prepare(report(
            2,
            screens,
            vec![fact("win-b1", "out-b", 810)],
            vec![],
            "",
            Some(11),
            Some(route.command("right")),
            Some("out-a"),
            None,
        )),
    );
    let request = reply
        .focus_request
        .as_ref()
        .expect("explicit focus request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b1"
    );
    assert_eq!(request.id, format!("focus-{}", reply.state_revision));
    assert_eq!(request.issued_revision, reply.state_revision);
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );
    assert_eq!(request.cmd_seq, Some(11));
    assert_eq!(request.after_shown, None);
}

#[test]
fn no_focus_wide_target_prefers_edge_leaf_over_mru() {
    // Wide facts admit side by side: only the left leaf touches the
    // Right entry edge, so it wins over the seeded MRU right leaf.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let screens = side_by_side();
    let windows = || {
        vec![
            wide_fact("win-a1", "out-a", 10),
            wide_fact("win-a2", "out-a", 300),
            wide_fact("win-b1", "out-b", 810),
            wide_fact("win-b2", "out-b", 1100),
        ]
    };
    accepted(
        &mut engine,
        &report(
            1,
            screens.clone(),
            windows(),
            vec![],
            "",
            None,
            None,
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(
            2,
            screens.clone(),
            windows(),
            vec![],
            "win-b1",
            None,
            None,
            None,
            None,
        ),
    );
    let (target_key, tree) = target_tree_shape(&engine, "out-b");
    let tree = tree.expect("target tree");
    match &tree {
        crate::directional::Node::Group { axis, .. } => assert_eq!(
            *axis,
            crate::directional::Axis::Horizontal,
            "wide facts admit side by side: {tree:?}"
        ),
        other => panic!("expected H group, got {other:?}"),
    }
    assert_eq!(
        dfs_windows_of(&tree, &engine, &target_key),
        vec!["win-b2", "win-b1"]
    );
    accepted(
        &mut engine,
        &report(
            3,
            screens.clone(),
            windows(),
            vec![],
            "",
            None,
            None,
            None,
            None,
        ),
    );
    let reply = accepted(
        &mut engine,
        &report(
            4,
            screens,
            windows(),
            vec![],
            "",
            Some(11),
            Some(no_focus_command("right")),
            Some("out-a"),
            None,
        ),
    );
    let request = reply
        .focus_request
        .as_ref()
        .expect("explicit focus request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b2"
    );
    assert_eq!(request.id, format!("focus-{}", reply.state_revision));
    assert_eq!(request.issued_revision, reply.state_revision);
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );
    assert_eq!(request.cmd_seq, Some(11));
    assert_eq!(request.after_shown, None);
}

#[test]
fn no_focus_seeded_target_prefers_newer_seeded_leaf() {
    // Square outputs with tall facts: V-stacked pair, never focused.
    // Fresh Engine sessions seed per-domain history (newest-first
    // [win-b1, win-b2] here), so win-b1 wins over DFS-first win-b2.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let screens = square_side_by_side();
    let windows = || {
        vec![
            fact("win-a1", "out-a", 10),
            fact("win-b1", "out-b", 610),
            fact("win-b2", "out-b", 620),
        ]
    };
    accepted(
        &mut engine,
        &report(
            1,
            screens.clone(),
            windows(),
            vec![],
            "",
            None,
            None,
            None,
            None,
        ),
    );
    let (target_key, tree) = target_tree_shape(&engine, "out-b");
    let tree = tree.expect("target tree");
    match &tree {
        crate::directional::Node::Group { axis, .. } => assert_eq!(
            *axis,
            crate::directional::Axis::Vertical,
            "tall facts admit stacked: {tree:?}"
        ),
        other => panic!("expected V group, got {other:?}"),
    }
    assert_eq!(
        dfs_windows_of(&tree, &engine, &target_key),
        vec!["win-b2", "win-b1"]
    );
    let seeded = engine
        .world
        .layout
        .cross_output_history_newest_first(&target_key);
    let target_leaves = engine
        .world
        .layout
        .leaves(&target_key)
        .expect("target leaves");
    let leaf_b1 = target_leaves
        .get(&WindowId("win-b1".to_owned()))
        .expect("win-b1 leaf")
        .clone();
    let leaf_b2 = target_leaves
        .get(&WindowId("win-b2".to_owned()))
        .expect("win-b2 leaf")
        .clone();
    assert_eq!(
        seeded,
        vec![leaf_b1, leaf_b2],
        "fresh sessions seed per-domain history"
    );
    let reply = accepted(
        &mut engine,
        &report(
            2,
            screens,
            windows(),
            vec![],
            "",
            Some(11),
            Some(no_focus_command("right")),
            Some("out-a"),
            None,
        ),
    );
    let request = reply
        .focus_request
        .as_ref()
        .expect("explicit focus request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b1"
    );
    assert_eq!(request.id, format!("focus-{}", reply.state_revision));
    assert_eq!(request.issued_revision, reply.state_revision);
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );
    assert_eq!(request.cmd_seq, Some(11));
    assert_eq!(request.after_shown, None);
}

#[test]
fn no_focus_down_prefers_mru_among_top_edge_pair() {
    // Wide facts on the lower output admit side by side: both touch the
    // Down entry (top) edge, so the seeded MRU leaf wins over DFS-first.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let screens = stacked();
    let windows = || {
        vec![
            wide_fact("win-a1", "out-a", 10),
            wide_fact("win-c1", "out-c", 10),
            wide_fact("win-c2", "out-c", 300),
        ]
    };
    accepted(
        &mut engine,
        &report(
            1,
            screens.clone(),
            windows(),
            vec![],
            "",
            None,
            None,
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(
            2,
            screens.clone(),
            windows(),
            vec![],
            "win-c2",
            None,
            None,
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(
            3,
            screens.clone(),
            windows(),
            vec![],
            "",
            None,
            None,
            None,
            None,
        ),
    );
    let reply = accepted(
        &mut engine,
        &report(
            4,
            screens,
            windows(),
            vec![],
            "",
            Some(11),
            Some(no_focus_command("down")),
            Some("out-a"),
            None,
        ),
    );
    let request = reply
        .focus_request
        .as_ref()
        .expect("explicit focus request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-c2"
    );
    assert_eq!(request.id, format!("focus-{}", reply.state_revision));
    assert_eq!(request.issued_revision, reply.state_revision);
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );
    assert_eq!(request.cmd_seq, Some(11));
    assert_eq!(request.after_shown, None);
}

#[test]
fn no_focus_resolves_source_from_cursor_when_foreground_unknown() {
    // No foreground leg: the pointer leg still resolves the current
    // output instead of inventing focus.
    let mut engine = seeded_history();
    let reply = accepted(
        &mut engine,
        &report(
            5,
            side_by_side(),
            vec![
                fact("win-a1", "out-a", 10),
                fact("win-a2", "out-a", 100),
                fact("win-b1", "out-b", 810),
                fact("win-b2", "out-b", 900),
            ],
            vec![],
            "",
            Some(11),
            Some(no_focus_command("left")),
            None,
            Some((900, 10)),
        ),
    );
    let request = reply
        .focus_request
        .as_ref()
        .expect("explicit focus request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a1"
    );
    assert_eq!(request.id, format!("focus-{}", reply.state_revision));
    assert_eq!(request.issued_revision, reply.state_revision);
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );
    assert_eq!(request.cmd_seq, Some(11));
    assert_eq!(request.after_shown, None);
}

#[test]
fn no_focus_without_adjacent_output_is_noop() {
    for route in FOCUS_ROUTES {
        without_adjacent_output_route(route);
    }
}

fn without_adjacent_output_route(route: FocusRoute) {
    // Single output: no strict neighbor, so no effect and no
    // current-workspace pick.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let screens = vec![screen_sized("out-a", 0, 0, 800, 600)];
    accepted(
        &mut engine,
        &report(
            1,
            screens.clone(),
            vec![fact("win-a1", "out-a", 10), fact("win-a2", "out-a", 100)],
            vec![],
            "",
            None,
            None,
            None,
            None,
        ),
    );
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &route.prepare(report(
            2,
            screens,
            vec![fact("win-a1", "out-a", 10), fact("win-a2", "out-a", 100)],
            vec![],
            "",
            Some(11),
            Some(route.command("right")),
            Some("out-a"),
            None,
        )),
    );
    assert!(reply.focus_request.is_none());
    assert_eq!(
        retained_outcome(&settlements),
        (
            "focus-unfocused-retained".to_owned(),
            Some("no-adjacent-output".to_owned())
        )
    );
}

#[test]
fn no_focus_no_target_diagnostic_names_action_and_outcome() {
    // Adjacent output exists but is empty: the accepted directional
    // command is a no-effect retain, and the diagnostic must name the
    // shared action plus the exact outcome/cause without window ids.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let screens = side_by_side();
    accepted(
        &mut engine,
        &report(
            1,
            screens.clone(),
            vec![fact("win-a1", "out-a", 10)],
            vec![],
            "",
            None,
            None,
            Some("out-a"),
            None,
        ),
    );
    let mut sink = VecSink::new(false);
    let reply_report = report(
        2,
        screens,
        vec![fact("win-a1", "out-a", 10)],
        vec![],
        "",
        Some(11),
        Some(no_focus_command("right")),
        Some("out-a"),
        None,
    );
    let (outcome, _) = engine.handle_report_with_diagnostics(&reply_report, &[], &mut sink);
    let reply = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    assert!(reply.focus_request.is_none());
    let lines = sink.lines(DiagnosticKind::CommandNoEffect);
    assert_eq!(lines.len(), 1, "{lines:?}");
    for needle in [
        "op=focus-directional",
        "outcome=focus-unfocused-retained",
        "cause=no-target",
        "cmdseq=11",
    ] {
        assert!(lines[0].contains(needle), "missing {needle}: {}", lines[0]);
    }
    assert!(
        !lines[0].contains("win-a1"),
        "no-effect diagnostic must not carry window ids here: {}",
        lines[0]
    );
    assert_eq!(sink.records[0].0, DiagnosticLevel::Info);
}

#[test]
fn no_effect_diagnostic_redacts_subject_focus_title_and_path() {
    // Formatter-level redaction pin with every tempting value present:
    // an explicit-window subject, a nonempty staged focused window, and
    // fixture facts carrying a title and an executable path. The exact
    // expected line proves none of them (and no subject=/focused= field)
    // can ride the accepted no-effect diagnostic.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut row = fact("win-a2", "out-a", 100);
    row.title = Some("Secret Title".to_owned());
    row.executable = Some("/home/secret/path/app".to_owned());
    let run = report(
        2,
        vec![screen_sized("out-a", 0, 0, 800, 600)],
        vec![row],
        vec![],
        "win-a2",
        Some(12),
        None,
        Some("out-a"),
        None,
    );
    let command = WorldCommand::FocusDirectional {
        window: crate::world_report::FocusDirectionalSubject::Window(WindowId("win-a2".to_owned())),
        direction: Direction::Right,
    };
    let result = Some(crate::world_report::CommandResult::Directional {
        outcome: crate::world_directional::DirectionalOutcome::FocusFloatRetained,
        target: None,
        rect: None,
        cause: Some("no-target".to_owned()),
    });
    let line = engine
        .tx(|tx| {
            std::sync::Arc::make_mut(&mut tx.world.staged.observation).focused_global =
                "win-a2".to_owned();
            tx.command_no_effect_diagnostic_v4(&run, &command, 12, &result)
        })
        .expect("retained directional outcome must format");
    assert_eq!(
        line,
        "omnitiler:command-no-effect req=req-2 reqseq=2 obsseq=2 cmdseq=12 op=focus-directional dir=right outcome=focus-float-retained cause=no-target"
    );
}

#[test]
fn effective_toggle_float_no_effect_arm_does_not_log_no_effect() {
    // ToggleFloat returns CommandApplied::NoEffect (no one-shot effect)
    // yet genuinely floats the window. The no-effect diagnostic must
    // stay silent: only result-proven directional retained outcomes log.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let screens = vec![screen_sized("out-a", 0, 0, 800, 600)];
    accepted(
        &mut engine,
        &report(
            1,
            screens.clone(),
            vec![fact("win-a", "out-a", 10)],
            vec![],
            "win-a",
            None,
            None,
            Some("out-a"),
            None,
        ),
    );
    let command = WorldCommand::Operation(crate::boundary::CoreCommand::ToggleFloat {
        window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
        float_rect: None,
    });
    let mut sink = VecSink::new(false);
    let run = report(
        2,
        screens,
        vec![fact("win-a", "out-a", 10)],
        vec![],
        "win-a",
        Some(12),
        Some(command),
        Some("out-a"),
        None,
    );
    let (outcome, dispositions) = engine.handle_report_with_diagnostics(&run, &[], &mut sink);
    let reply = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    let desire = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .expect("win-a desire");
    assert!(desire.floating, "toggle-float must take effect: {desire:?}");
    assert!(
        matches!(
            dispositions.first().map(|entry| &entry.disposition),
            Some(crate::world_report::CommandDisposition::Executed(_))
        ),
        "expected executed disposition, got {dispositions:?}"
    );
    assert!(
        sink.lines(DiagnosticKind::CommandNoEffect).is_empty(),
        "effective toggle-float must not log no-effect: {:?}",
        sink.records
    );
}

#[test]
fn effective_set_fullscreen_no_effect_arm_does_not_log_no_effect() {
    // SetFullscreen on a non-fullscreen window inserts a retained state
    // binding and returns CommandApplied::NoEffect with no result: an
    // effective command the no-effect diagnostic must not claim.
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            native_sticky: true,
            maximize: true,
            fullscreen: true,
            ..Default::default()
        },
    )
    .expect("generation");
    let screens = vec![screen_sized("out-a", 0, 0, 800, 600)];
    accepted(
        &mut engine,
        &report(
            1,
            screens.clone(),
            vec![fact("win-a", "out-a", 10)],
            vec![],
            "win-a",
            None,
            None,
            Some("out-a"),
            None,
        ),
    );
    let command = WorldCommand::SetFullscreen {
        window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
        value: true,
    };
    let mut sink = VecSink::new(false);
    let run = report(
        2,
        screens,
        vec![fact("win-a", "out-a", 10)],
        vec![],
        "win-a",
        Some(12),
        Some(command),
        Some("out-a"),
        None,
    );
    let (outcome, dispositions) = engine.handle_report_with_diagnostics(&run, &[], &mut sink);
    let reply = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    assert!(
        matches!(
            dispositions.first().map(|entry| &entry.disposition),
            Some(crate::world_report::CommandDisposition::Executed(_))
        ),
        "expected executed disposition, got {dispositions:?} records={:?}",
        sink.records
    );
    let desire = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .expect("win-a desire");
    assert!(
        desire.state.iter().any(|target| target.property
            == crate::world_report::StateProperty::Fullscreen
            && target.value),
        "set-fullscreen must take effect: {desire:?}"
    );
    assert!(
        sink.lines(DiagnosticKind::CommandNoEffect).is_empty(),
        "effective set-fullscreen must not log no-effect: {:?}",
        sink.records
    );
}

#[test]
fn no_focus_without_destination_selection_is_noop() {
    // Adjacent output exists but is empty: no remembered selection, so
    // no effect rather than an invented target.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let screens = side_by_side();
    accepted(
        &mut engine,
        &report(
            1,
            screens.clone(),
            vec![fact("win-a1", "out-a", 10)],
            vec![],
            "",
            None,
            None,
            None,
            None,
        ),
    );
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &report(
            2,
            screens,
            vec![fact("win-a1", "out-a", 10)],
            vec![],
            "",
            Some(11),
            Some(no_focus_command("right")),
            Some("out-a"),
            None,
        ),
    );
    assert!(reply.focus_request.is_none());
    assert_eq!(
        retained_outcome(&settlements),
        (
            "focus-unfocused-retained".to_owned(),
            Some("no-target".to_owned())
        )
    );
}

#[test]
fn no_focus_without_resolvable_source_is_noop() {
    // No action-context leg resolves: the command retains without
    // retargeting to registry order.
    let mut engine = seeded_history();
    let mut crossing = report(
        5,
        side_by_side(),
        vec![
            fact("win-a1", "out-a", 10),
            fact("win-a2", "out-a", 100),
            fact("win-b1", "out-b", 810),
            fact("win-b2", "out-b", 900),
        ],
        vec![],
        "",
        Some(11),
        Some(no_focus_command("right")),
        None,
        None,
    );
    crossing.action_outputs.clear();
    let (reply, settlements) = accepted_with_settlements(&mut engine, &crossing);
    assert!(reply.focus_request.is_none());
    assert_eq!(
        retained_outcome(&settlements),
        (
            "focus-unfocused-retained".to_owned(),
            Some("no-source".to_owned())
        )
    );
}

#[test]
fn no_focus_up_down_cross_stacked_outputs() {
    // With no local tree to prefer, vertical directions cross stacked
    // outputs by the same existing selection.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let screens = stacked();
    accepted(
        &mut engine,
        &report(
            1,
            screens.clone(),
            vec![fact("win-a1", "out-a", 10), fact("win-c1", "out-c", 10)],
            vec![],
            "",
            None,
            None,
            None,
            None,
        ),
    );
    let reply = accepted(
        &mut engine,
        &report(
            2,
            screens,
            vec![fact("win-a1", "out-a", 10), fact("win-c1", "out-c", 10)],
            vec![],
            "",
            Some(11),
            Some(no_focus_command("down")),
            Some("out-a"),
            None,
        ),
    );
    let request = reply
        .focus_request
        .as_ref()
        .expect("explicit focus request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-c1"
    );
    assert_eq!(request.id, format!("focus-{}", reply.state_revision));
    assert_eq!(request.issued_revision, reply.state_revision);
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );
    assert_eq!(request.cmd_seq, Some(11));
    assert_eq!(request.after_shown, None);
}

#[test]
fn no_focus_contradictory_focus_present_is_noop() {
    // The adapter claimed no subject while the report carries a focused
    // window: fail closed instead of crossing.
    let mut engine = seeded_history();
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &report(
            5,
            side_by_side(),
            vec![
                fact("win-a1", "out-a", 10),
                fact("win-a2", "out-a", 100),
                fact("win-b1", "out-b", 810),
                fact("win-b2", "out-b", 900),
            ],
            vec![],
            "win-a1",
            Some(11),
            Some(no_focus_command("right")),
            Some("out-a"),
            None,
        ),
    );
    assert!(reply.focus_request.is_none());
    assert_eq!(
        retained_outcome(&settlements),
        (
            "focus-unfocused-retained".to_owned(),
            Some("focus-present".to_owned())
        )
    );
}

#[test]
fn no_focus_unknown_window_stays_stale() {
    // A named but unknown window is a stale subject, not a no-focus
    // start: existing refusal vocabulary is unchanged.
    let mut engine = seeded_history();
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &report(
            5,
            side_by_side(),
            vec![
                fact("win-a1", "out-a", 10),
                fact("win-a2", "out-a", 100),
                fact("win-b1", "out-b", 810),
                fact("win-b2", "out-b", 900),
            ],
            vec![],
            "",
            Some(11),
            Some(WorldCommand::FocusDirectional {
                window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                    "win-gone".to_owned(),
                )),
                direction: crate::directional::Direction::Right,
            }),
            Some("out-a"),
            None,
        ),
    );
    assert!(reply.focus_request.is_none());
    assert_eq!(settlements.len(), 1);
    match &settlements[0].disposition {
        crate::world_report::CommandDisposition::Executed(Some(
            crate::world_report::CommandResult::Directional { outcome, cause, .. },
        )) => {
            assert_eq!(outcome.as_str(), "focus-float-refused-stale");
            assert_eq!(cause.as_deref(), Some("unknown-window"));
        }
        other => panic!("expected stale refusal, got {other:?}"),
    }
}

#[test]
fn no_focus_invalid_direction_rejects() {
    // The direction vocabulary gate runs before any no-focus resolution.
    let mut engine = seeded_history();
    let report = report(
        5,
        side_by_side(),
        vec![
            fact("win-a1", "out-a", 10),
            fact("win-a2", "out-a", 100),
            fact("win-b1", "out-b", 810),
            fact("win-b2", "out-b", 900),
        ],
        vec![],
        "",
        Some(11),
        Some(WorldCommand::FocusDirectional {
            window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                "!!!".to_owned(),
            )),
            direction: crate::directional::Direction::Right,
        }),
        Some("out-a"),
        None,
    );
    match engine.handle_report(&report, &[]).0 {
        WorldOutcome::Rejected { message, .. } => assert_eq!(message, "command-invalid"),
        other => panic!("expected validation refusal, got {other:?}"),
    }
}

#[test]
fn host_focus_loss_observation_emits_no_focus() {
    // Desktop/taskbar click or minimize drops the global focus with no
    // command: the tiler never forces focus back. Empty and occupied
    // origins both stay quiet.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let screens = side_by_side();
    accepted(
        &mut engine,
        &report(
            1,
            screens.clone(),
            vec![fact("win-a1", "out-a", 10), fact("win-b1", "out-b", 810)],
            vec![],
            "win-a1",
            None,
            None,
            None,
            None,
        ),
    );
    for (seq, windows) in [
        (
            2u64,
            vec![fact("win-a1", "out-a", 10), fact("win-b1", "out-b", 810)],
        ),
        (3u64, vec![fact("win-b1", "out-b", 810)]),
    ] {
        let (reply, settlements) = accepted_with_settlements(
            &mut engine,
            &report(
                seq,
                screens.clone(),
                windows,
                vec![],
                "",
                None,
                None,
                None,
                None,
            ),
        );
        assert!(reply.focus_request.is_none());
        assert!(
            settlements.is_empty(),
            "loss mints no settlement (seq {seq}): {settlements:?}",
        );
    }
}

#[test]
fn no_focus_floating_source_stops_navigation() {
    for route in FOCUS_ROUTES {
        floating_source_route(route);
    }
}

fn floating_source_route(route: FocusRoute) {
    // A floating current workspace stops directional navigation like the
    // subject path: same refusal vocabulary, no crossing.
    let mut engine = seeded_history();
    let view_a = engine.logical_view("out-a").expect("view");
    accepted(
        &mut engine,
        &report(
            5,
            side_by_side(),
            vec![
                fact("win-a1", "out-a", 10),
                fact("win-a2", "out-a", 100),
                fact("win-b1", "out-b", 810),
                fact("win-b2", "out-b", 900),
            ],
            vec![],
            "",
            Some(11),
            Some(WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(view_a),
                tiled: false,
            }),
            Some("out-a"),
            None,
        ),
    );
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &route.prepare(report(
            6,
            side_by_side(),
            vec![
                fact("win-a1", "out-a", 10),
                fact("win-a2", "out-a", 100),
                fact("win-b1", "out-b", 810),
                fact("win-b2", "out-b", 900),
            ],
            vec![],
            "",
            Some(12),
            Some(route.command("right")),
            Some("out-a"),
            None,
        )),
    );
    assert!(reply.focus_request.is_none());
    assert_eq!(settlements.len(), 1);
    match &settlements[0].disposition {
        crate::world_report::CommandDisposition::Executed(Some(
            crate::world_report::CommandResult::Directional { outcome, cause, .. },
        )) => {
            assert_eq!(outcome.as_str(), "focus-refused-workspace-floating");
            assert!(cause.is_none());
        }
        other => panic!("expected workspace-floating refusal, got {other:?}"),
    }
}

#[test]
fn no_focus_floating_destination_is_noop() {
    // A floating destination holds no retained session, so there is no
    // existing tiled selection: a quiet no-op, never a floating pick.
    let mut engine = seeded_history();
    let view_b = engine.logical_view("out-b").expect("view");
    accepted(
        &mut engine,
        &report(
            5,
            side_by_side(),
            vec![
                fact("win-a1", "out-a", 10),
                fact("win-a2", "out-a", 100),
                fact("win-b1", "out-b", 810),
                fact("win-b2", "out-b", 900),
            ],
            vec![],
            "",
            Some(11),
            Some(WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(view_b),
                tiled: false,
            }),
            Some("out-a"),
            None,
        ),
    );
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &report(
            6,
            side_by_side(),
            vec![
                fact("win-a1", "out-a", 10),
                fact("win-a2", "out-a", 100),
                fact("win-b1", "out-b", 810),
                fact("win-b2", "out-b", 900),
            ],
            vec![],
            "",
            Some(12),
            Some(no_focus_command("right")),
            Some("out-a"),
            None,
        ),
    );
    assert!(reply.focus_request.is_none());
    assert_eq!(
        retained_outcome(&settlements),
        (
            "focus-unfocused-retained".to_owned(),
            Some("no-target".to_owned())
        )
    );
}

#[test]
fn no_focus_unreadable_source_refuses() {
    for route in FOCUS_ROUTES {
        unreadable_source_route(route);
    }
}

fn unreadable_source_route(route: FocusRoute) {
    // An unreadable current workspace never authorizes a crossing: refuse
    // with the operation vocabulary and no mutation.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let screens = side_by_side();
    accepted(
        &mut engine,
        &report(
            1,
            screens.clone(),
            vec![
                unreadable_fact("win-a1", "out-a"),
                fact("win-b1", "out-b", 810),
            ],
            vec![],
            "",
            None,
            None,
            None,
            None,
        ),
    );
    let revision_before = engine.state_revision();
    let probe = route.prepare(report(
        2,
        screens,
        vec![
            unreadable_fact("win-a1", "out-a"),
            fact("win-b1", "out-b", 810),
        ],
        vec![],
        "",
        Some(11),
        Some(route.command("right")),
        Some("out-a"),
        None,
    ));
    match engine.handle_report(&probe, &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    CommandRejectKind::OperationRefused
                ),
                "expected operation refusal"
            );
        }
        (other, _) => panic!("expected operation refusal, got {other:?}"),
    }
    assert_eq!(
        engine.state_revision(),
        revision_before + 1,
        "refusal issues"
    );
    assert!(engine.retained_transfers().is_empty());
}

#[test]
fn no_focus_unreadable_destination_refuses() {
    // An unreadable destination view has no resolvable shown workspace:
    // the directional command refuses rather than resolving past it to
    // a hidden readable workspace or selecting through the unreadable
    // scope (mirrors the unreadable-source refusal).
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let screens = side_by_side();
    accepted(
        &mut engine,
        &report(
            1,
            screens.clone(),
            vec![
                fact("win-a1", "out-a", 10),
                unreadable_fact("win-b1", "out-b"),
            ],
            vec![],
            "",
            None,
            None,
            None,
            None,
        ),
    );
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &report(
            2,
            screens,
            vec![
                fact("win-a1", "out-a", 10),
                unreadable_fact("win-b1", "out-b"),
            ],
            vec![],
            "",
            Some(11),
            Some(no_focus_command("right")),
            Some("out-a"),
            None,
        ),
    );
    assert!(reply.focus_request.is_none());
    assert!(
        matches!(
            settlements.first().map(|s| &s.disposition),
            Some(crate::world_report::CommandDisposition::Refused(_))
        ),
        "unreadable destination must refuse, got {settlements:?}"
    );
    assert!(engine.retained_transfers().is_empty());
}

#[test]
fn no_focus_held_source_refuses_without_mutation() {
    // A held current scope refuses before any resolution: unit over the
    // branch with a staged engine and an explicit held set.
    use std::collections::{BTreeMap, BTreeSet};
    let mut engine = seeded_history();
    let view_a = engine.logical_view("out-a").expect("view");
    let source_key = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(view_a),
    };
    let owned: Vec<crate::seed::EngineWindow> = engine
        .world
        .staged
        .domains
        .iter()
        .flat_map(|domain| domain.windows.iter().cloned())
        .collect();
    let by_id: BTreeMap<&WindowId, &crate::seed::EngineWindow> = owned
        .iter()
        .map(|window| (&window.window, window))
        .collect();
    let mut held = BTreeSet::new();
    held.insert(source_key);
    let probe = report(
        5,
        side_by_side(),
        vec![
            fact("win-a1", "out-a", 10),
            fact("win-a2", "out-a", 100),
            fact("win-b1", "out-b", 810),
            fact("win-b2", "out-b", 900),
        ],
        vec![],
        "",
        Some(11),
        Some(no_focus_command("right")),
        Some("out-a"),
        None,
    );
    engine.tx(|tx| tx.stage_facts_v4(&probe));
    engine.tx(|tx| tx.build_staged_domains());
    let revision_before = engine.state_revision();
    match engine.tx(|tx| tx.focus_directional_no_focus(11, Direction::Right, &held, &by_id)) {
        crate::world_commands::CommandApplied::Rejected { kind, .. } => {
            assert_eq!(kind, "scope-held")
        }
        _ => panic!("expected scope-held rejection"),
    }
    assert_eq!(engine.state_revision(), revision_before, "no mutation");
}

fn run_batched(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
    queued: &[BatchedCommand],
) -> (
    crate::world_report::WorldReplyV4,
    Vec<crate::world_report::BatchDisposition>,
) {
    match engine.handle_report(report, queued) {
        (WorldOutcome::Accepted(reply), settlements) => (reply, settlements),
        (other, _) => panic!("expected accepted batch, got {other:?}"),
    }
}

#[test]
fn same_batch_windowless_crossing_feeds_the_next_directional_press() {
    // REQ-FOC-05 with ordered same-batch commands: the windowless press
    // crosses to the adjacent output and chooses win-b1; the trailing press
    // must act from that command-chosen target, not refuse focus-unknown
    // because the shared native capture still carries the empty foreground.
    // Every other focus lane records its target command-time, so the
    // windowless crossing must do the same before its effect.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let screens = vec![
        screen_sized("out-a", 0, 0, 800, 600),
        screen_sized("out-b", 800, 0, 800, 600),
        screen_sized("out-c", 1600, 0, 800, 600),
    ];
    let windows = || vec![fact("win-b1", "out-b", 810), fact("win-c1", "out-c", 1610)];
    accepted(
        &mut engine,
        &proven_no_focus(report(
            1,
            screens.clone(),
            windows(),
            vec![],
            "",
            None,
            None,
            Some("out-a"),
            None,
        )),
    );
    let (reply, settlements) = run_batched(
        &mut engine,
        &proven_no_focus(report(
            2,
            screens,
            windows(),
            vec![],
            "",
            Some(1),
            Some(current_focus_command("right")),
            Some("out-a"),
            None,
        )),
        &[BatchedCommand::new(2, current_focus_command("right"))],
    );
    assert_eq!(settlements.len(), 2, "both presses settle: {settlements:?}");
    assert!(
        !matches!(
            settlements[1].disposition,
            crate::world_report::CommandDisposition::Refused(_)
        ),
        "the trailing press acts from the command-chosen target, not focus-unknown: {:?}",
        settlements[1].disposition
    );
    let request = reply
        .focus_request
        .as_ref()
        .expect("crossing focus request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-c1",
        "the second press crosses from win-b1 to win-c1"
    );
}
