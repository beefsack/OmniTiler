//! Command-owned linked/tiled focus memory and existing ownership boundaries.
//! New choices record before native writes when session binding gates allow it;
//! fail-closed residue and non-leaf storage remain outside this change. Retained
//! choices and convergence-owned paths have characterization coverage.

use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{OutputId, WindowId, WorkspaceId};
use crate::geometry::Rect;
use crate::seed::EngineWindow;
use crate::session::DomainKey;
use crate::size_hints::WindowSizeHints;
use crate::world_commands::CommandApplied;
use crate::world_engine::{WorldEngine, WorldOutcome};
use crate::world_report::{
    CommandDisposition, CommandRejectKind, PresentationRowV4, ScreenReport, WORLD_CONTRACT_VERSION,
    WindowFact, WorldCommand, WorldReplyV4, WorldReportV4,
};
use crate::world_v4_support_tests::empty_ingress;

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

#[allow(clippy::too_many_arguments)]
fn report(
    seq: u64,
    screens: Vec<ScreenReport>,
    windows: Vec<WindowFact>,
    focused: &str,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
) -> WorldReportV4 {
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
        windows,
        closed: Vec::new(),
        native: Vec::new(),
        held_native: Vec::new(),
        cursor: None,
        cursor_hit: None,
        focused_global: focused.to_owned(),
        foreground_known: !focused.is_empty(),
        action_foreground: None,
        action_cached: None,
        action_outputs: Vec::new(),
        primary_output: None,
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
        presentation: PresentationRowV4::Valid(empty_ingress()),
        intent_records: Vec::new(),
        renderer_input: None,
        pointer_activity: None,
        warp_spent: None,
    }
}

fn accepted(engine: &mut WorldEngine, report: &WorldReportV4) -> WorldReplyV4 {
    match engine.handle_report(report, &[]).0 {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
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

fn focus_targets(reply: &WorldReplyV4) -> Vec<WindowId> {
    reply
        .focus_request
        .iter()
        .map(|r| {
            assert_eq!(r.id, format!("focus-{}", reply.state_revision));
            assert_eq!(r.issued_revision, reply.state_revision);
            match r.cause {
                crate::world_report::FocusRequestCause::ExplicitCommand => {
                    assert!(r.cmd_seq.is_some(), "explicit focus carries cmd_seq: {r:?}");
                }
                crate::world_report::FocusRequestCause::AutomaticAdmission
                | crate::world_report::FocusRequestCause::FocusFollowsCursor
                | crate::world_report::FocusRequestCause::PositiveClose => {
                    assert_eq!(r.cmd_seq, None, "automatic focus carries no cmd_seq: {r:?}");
                }
            }
            r.target.window_id().expect("window focus target").clone()
        })
        .collect()
}

/// Home domain of a linked window: the single session whose snapshot links it.
fn home_of(engine: &WorldEngine, window: &WindowId) -> Option<DomainKey> {
    engine
        .world
        .layout
        .domain_keys()
        .into_iter()
        .find(|key| engine.world.layout.is_tiled_window(key, window))
}

/// Window currently named by session memory (`remembered_leaf` -> window).
fn remembered_window(engine: &WorldEngine, key: &DomainKey) -> Option<WindowId> {
    let leaf = engine.world.layout.remembered_leaf(key)?;
    engine.world.layout.window_for_leaf(key, &leaf)
}

fn focused_window(engine: &WorldEngine, key: &DomainKey) -> Option<WindowId> {
    let leaf = engine.world.layout.focus_leaf(key)?;
    engine.world.layout.window_for_leaf(key, leaf)
}

fn bootstrap_two_tiled() -> (WorldEngine, DomainKey) {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 200)],
            "win-a",
            None,
            None,
        ),
    );
    let key = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    (engine, key)
}

/// Three tiled windows on out-a: lets a stale `last_active` name a window
/// that is neither the command subject nor the effect target.
fn bootstrap_three_tiled() -> (WorldEngine, DomainKey) {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 200),
                fact("win-c", "out-a", 400),
            ],
            "win-a",
            None,
            None,
        ),
    );
    let key = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    (engine, key)
}

/// Stale-memory driver: direct-focus `window`, so `last_active` names it.
/// The next command can then choose a target different from both this memory
/// and its reported foreground, isolating the command's own memory update.
fn stale_memory_to(engine: &mut WorldEngine, seq: u64, window: &str, focused: &str) {
    let reply = accepted(
        engine,
        &report(
            seq,
            two_screens(),
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 200),
                fact("win-c", "out-a", 400),
            ],
            focused,
            Some(10),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId(window.to_owned())),
            }),
        ),
    );
    assert_eq!(focus_targets(&reply), vec![WindowId(window.to_owned())]);
}

fn no_focus_report(
    seq: u64,
    windows: Vec<WindowFact>,
    command_seq: u64,
    direction: &str,
) -> WorldReportV4 {
    let mut out = report(
        seq,
        two_screens(),
        windows,
        "",
        Some(command_seq),
        Some(WorldCommand::FocusDirectional {
            window: crate::world_report::FocusDirectionalSubject::NoFocus,
            direction: crate::directional::Direction::parse_wire(direction).expect("direction"),
        }),
    );
    out.action_foreground = Some(OutputId("out-a".to_owned()));
    out.action_outputs = vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())];
    out
}

#[test]
fn direct_linked_focus_records_before_native_writes() {
    let (mut engine, key) = bootstrap_two_tiled();
    // Precondition: memory names win-a, win-b is linked but unremembered.
    assert_eq!(
        remembered_window(&engine, &key),
        Some(WindowId("win-a".to_owned()))
    );
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 200)],
            "win-a",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-b".to_owned())],
        "direct focus emits one effect"
    );
    assert_eq!(
        remembered_window(&engine, &key),
        Some(WindowId("win-b".to_owned())),
        "accepted linked focus records last_active before native writes"
    );
    assert_eq!(
        focused_window(&engine, &key),
        Some(WindowId("win-b".to_owned())),
        "session focus follows the recorded effect target"
    );
}

#[test]
fn view_return_select_records_linked_target_before_native_writes() {
    // Real view-return path (`retain_view`), never the direct focus lane:
    // send the remembered window away without follow, then select its
    // empty trailing workspace. The view return must name the moved
    // window (the only linked candidate there) and record it in target
    // memory before native writes, then the test leaves early.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 200)],
            "win-a",
            None,
            None,
        ),
    );
    let mut ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    ring.sort();
    assert!(ring.len() >= 2, "select needs a second workspace: {ring:?}");
    let current = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let target_ws = ring
        .iter()
        .find(|id| **id != current.workspace.0)
        .expect("other ws")
        .clone();
    // Leg 0: focus win-b through the direct lane (memory flips to it).
    let windows = || vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 200)];
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
            }),
        ),
    );
    assert_eq!(focus_targets(&reply), vec![WindowId("win-b".to_owned())]);
    // Leg 1: send the focused window away without follow. Stay names the
    // source survivor win-a and source memory must flip back to it
    // immediately, before native writes.
    let reply = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows(),
            "win-b",
            Some(12),
            Some(WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: crate::directional::WorkspaceId(target_ws.clone()),
                follow: false,
            }),
        ),
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-a".to_owned())],
        "send stay names the source survivor"
    );
    let source_key = home_of(&engine, &WindowId("win-a".to_owned())).expect("survivor linked");
    assert_eq!(
        remembered_window(&engine, &source_key),
        Some(WindowId("win-a".to_owned())),
        "send stay records the survivor before native writes"
    );
    // Leg 2: select the mover's trailing workspace. The view return must
    // name the moved window and record it in the target domain before
    // native writes. Native focus is still win-b (nothing actuated).
    let reply = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            windows(),
            "win-b",
            Some(13),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(target_ws.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-b".to_owned())],
        "view return names the moved window"
    );
    let target_key = DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(target_ws.clone()),
    };
    assert_eq!(
        remembered_window(&engine, &target_key),
        Some(WindowId("win-b".to_owned())),
        "view return records the linked target before native writes"
    );
    // Leave early: no further legs. Real duplicate check: replaying the
    // consumed sequence reconciles only, never re-executes.
    let outcome = engine
        .handle_report(
            &report(
                5,
                two_screens(),
                windows(),
                "win-b",
                Some(13),
                Some(WorldCommand::SelectWorkspace {
                    output: OutputId("out-a".to_owned()),
                    workspace: crate::directional::WorkspaceId(target_ws.clone()),
                }),
            ),
            &[],
        )
        .0;
    assert!(
        matches!(outcome, WorldOutcome::CommandConsumed(_)),
        "replayed select stays consumed: {outcome:?}"
    );
    assert_eq!(
        remembered_window(&engine, &target_key),
        Some(WindowId("win-b".to_owned())),
        "consumed replay records nothing extra"
    );
}

#[test]
fn view_return_fallback_records_effect_target_not_remembered() {
    // Direct `retain_view` fallback: session memory names win-a, but the
    // command index marks win-a unexplained fit-excluded (ineligible), so
    // the resolved effect must name win-b AND session memory must follow
    // it before native writes. RED on the old seam: effect win-b while
    // memory stays win-a. No sweep runs between the legs, so convergence
    // cannot move memory first.
    let (mut engine, key) = bootstrap_two_tiled();
    assert_eq!(
        remembered_window(&engine, &key),
        Some(WindowId("win-a".to_owned()))
    );
    let ring = engine
        .world
        .workspace
        .mapping
        .get(&key.output.0)
        .cloned()
        .expect("home ring");
    let other = ring
        .iter()
        .find(|id| **id != key.workspace.0)
        .cloned()
        .expect("second workspace");
    let probe = report(
        2,
        two_screens(),
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 200)],
        "win-a",
        None,
        None,
    );
    engine.tx(|tx| tx.stage_facts_v4(&probe));
    engine.tx(|tx| tx.build_staged_domains());
    let held = BTreeSet::new();
    // Leg 1: retain some other view so the return below actually changes
    // the view. The empty index resolves no candidate there; the logical
    // view still flips.
    let empty_by_id: BTreeMap<&WindowId, &EngineWindow> = BTreeMap::new();
    let _ = engine.tx(|tx| tx.retain_view(11, &key.output, &other, &held, &empty_by_id));
    assert_eq!(
        remembered_window(&engine, &key),
        Some(WindowId("win-a".to_owned())),
        "view detour leaves home memory unchanged"
    );
    // Leg 2: crafted index over the SAME linked session state (untouched):
    // win-a unexplained fit-excluded falls through, win-b stays eligible.
    let owned = vec![
        EngineWindow {
            window: WindowId("win-a".to_owned()),
            output: key.output.clone(),
            workspace: key.workspace.clone(),
            rect: rect(0, 0, 40, 90),
            floating: false,
            fit_excluded: true,
            fullscreen: false,
            maximized: false,
            sticky: false,
            fixed_auto: false,
            fixed_suppress: false,
            hints: WindowSizeHints::none(),
        },
        EngineWindow {
            window: WindowId("win-b".to_owned()),
            output: key.output.clone(),
            workspace: key.workspace.clone(),
            rect: rect(200, 0, 40, 90),
            floating: false,
            fit_excluded: false,
            fullscreen: false,
            maximized: false,
            sticky: false,
            fixed_auto: false,
            fixed_suppress: false,
            hints: WindowSizeHints::none(),
        },
    ];
    let mut by_id: BTreeMap<&WindowId, &EngineWindow> = BTreeMap::new();
    for window in &owned {
        by_id.insert(&window.window, window);
    }
    let applied = engine.tx(|tx| tx.retain_view(12, &key.output, &key.workspace.0, &held, &by_id));
    let target = match applied {
        CommandApplied::Effect(effect) => effect.target,
        CommandApplied::NoEffect => panic!("fallback return must stage a focus effect"),
        CommandApplied::RedundantDetached(_) => {
            panic!("fallback return must stage a focus effect, got redundant detached")
        }
        CommandApplied::Rejected { kind, message } => {
            panic!("fallback return must not refuse: {kind} {message}")
        }
    };
    assert_eq!(
        target,
        WindowId("win-b".to_owned()),
        "ineligible remembered top falls through to win-b"
    );
    assert_eq!(
        remembered_window(&engine, &key),
        Some(WindowId("win-b".to_owned())),
        "view return records the effect target before native writes"
    );
    assert_eq!(
        focused_window(&engine, &key),
        Some(WindowId("win-b".to_owned())),
        "session focus follows the recorded effect target"
    );
}

#[test]
fn rejected_unknown_focus_records_nothing() {
    let (mut engine, key) = bootstrap_two_tiled();
    let before = remembered_window(&engine, &key);
    let (outcome, settlements) = engine.handle_report(
        &report(
            2,
            two_screens(),
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 200)],
            "win-a",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-gone".to_owned())),
            }),
        ),
        &[],
    );
    match outcome {
        WorldOutcome::Accepted(reply) => assert_eq!(
            settlements.first().map(|s| s.disposition.clone()),
            Some(CommandDisposition::Refused(CommandRejectKind::FocusUnknown)),
            "unknown window rejects: {reply:?}"
        ),
        other => panic!("unknown window rejects: {other:?}"),
    }
    assert_eq!(
        remembered_window(&engine, &key),
        before,
        "rejection records no extra decision"
    );
}

#[test]
fn redundant_view_select_records_nothing_extra() {
    let (mut engine, key) = bootstrap_two_tiled();
    let view = engine.logical_view("out-a").expect("view");
    let before = remembered_window(&engine, &key);
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 200)],
            "win-a",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(view),
            }),
        ),
    );
    assert!(reply.focus_request.is_none());
    assert_eq!(
        remembered_window(&engine, &key),
        before,
        "duplicate select records no extra decision"
    );
}

#[test]
fn exception_focus_effect_leaves_memory_unchanged() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut float_fact = fact("win-f", "out-a", 0);
    float_fact.transient = Some(true);
    accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            vec![fact("win-a", "out-a", 0), float_fact.clone()],
            "win-a",
            None,
            None,
        ),
    );
    let key = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let before = remembered_window(&engine, &key);
    assert!(
        engine
            .world
            .layout
            .is_exception(&key, &WindowId("win-f".to_owned())),
        "win-f is an exception lifetime"
    );
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            vec![fact("win-a", "out-a", 0), float_fact],
            "win-a",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-f".to_owned())),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-f".to_owned())],
        "exception focus still emits (existing contract)"
    );
    assert_eq!(
        remembered_window(&engine, &key),
        before,
        "unrecordable exception target leaves memory unchanged"
    );
}

#[test]
fn held_scope_blocks_recording_but_keeps_contract() {
    let (mut engine, key) = bootstrap_two_tiled();
    let before = remembered_window(&engine, &key);
    // The seam itself must skip held domains with no new refusal: the
    // session validator alone would accept win-b, but the held gate holds.
    let mut held = BTreeSet::new();
    held.insert(key.clone());
    assert!(
        !engine.tx(|tx| tx.record_command_focus(&WindowId("win-b".to_owned()), &held)),
        "held scope reports unrecorded through the seam"
    );
    assert_eq!(
        remembered_window(&engine, &key),
        before,
        "held scope records nothing through the seam"
    );
    assert!(
        engine.tx(|tx| tx.record_command_focus(&WindowId("win-b".to_owned()), &BTreeSet::new())),
        "unheld retry records through the same seam"
    );
    assert!(
        engine.tx(|tx| tx.record_command_focus(&WindowId("win-b".to_owned()), &BTreeSet::new())),
        "unheld retry records through the same seam"
    );
    assert_eq!(
        remembered_window(&engine, &key),
        Some(WindowId("win-b".to_owned())),
        "unheld retry records through the same seam"
    );
}

fn staged_focus_of(
    engine: &WorldEngine,
    key: &DomainKey,
) -> (Option<DomainKey>, Option<crate::directional::NodeId>) {
    let leaf = engine.world.layout().focus_leaf(key).cloned();
    (leaf.as_ref().map(|_| key.clone()), leaf)
}

fn report_global_unique(
    seq: u64,
    windows: Vec<WindowFact>,
    focused: &str,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
) -> WorldReportV4 {
    report(seq, two_screens(), windows, focused, command_seq, command)
}

fn global_unique_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            // Fixtures carry native sticky and maximize facts; the lane
            // under test is the native route.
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

#[test]
fn global_swap_records_effect_target_in_moved_domain() {
    // Global-unique nonempty swap where the incoming side remembers a
    // minimized window (minimized members keep their link but view
    // return skips them: no staged row resolves): the pre-move capture
    // falls through to the eligible win-b2, the view flight cannot prove (post-commit lookup
    // misses the stale staged domain, so retain_view returns NoEffect),
    // and the fallback emits the effect plus command-owned memory in the
    // moved domain before native writes. Relocate alone would preserve
    // the ineligible win-b1 leaf, so disabling the fallback seam must
    // turn the memory assertion red while the effect still names win-b2.
    use crate::directional::{OutputId, WorkspaceId};
    let mut engine = global_unique_engine();
    let first = accepted(
        &mut engine,
        &report_global_unique(1, vec![], "", None, None),
    );
    let mut ring_a: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    ring_a.sort();
    let mut ring_b: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-b")
        .map(|row| row.id.clone())
        .collect();
    ring_b.sort();
    let (view_a, view_b) = (ring_a[0].clone(), ring_b[0].clone());
    assert_ne!(view_a, view_b, "outputs start on distinct workspaces");
    let windows = || {
        vec![
            fact("win-a1", "out-a", 0),
            fact("win-a2", "out-a", 200),
            fact("win-b1", "out-b", 810),
            fact("win-b2", "out-b", 920),
        ]
    };
    // Focus win-b1 so the incoming side remembers it, then minimize
    // it on the swap leg: still a member, but ineligible for view
    // return (minimized rows never resolve a view candidate).
    accepted(
        &mut engine,
        &report_global_unique(2, windows(), "win-b1", None, None),
    );
    let src_b = home_of(&engine, &WindowId("win-b1".to_owned())).expect("win-b1 linked");
    assert_eq!(
        remembered_window(&engine, &src_b),
        Some(WindowId("win-b1".to_owned())),
        "precondition: incoming side remembers win-b1"
    );
    let mut swap_windows = windows();
    swap_windows
        .iter_mut()
        .find(|row| row.window == WindowId("win-b1".to_owned()))
        .expect("win-b1 fact")
        .minimized = Some(true);
    swap_windows
        .iter_mut()
        .find(|row| row.window == WindowId("win-b1".to_owned()))
        .expect("win-b1 fact")
        .rect = None;
    // Swap: select out-b's workspace on out-a.
    let reply = accepted(
        &mut engine,
        &report_global_unique(
            3,
            swap_windows,
            "",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(view_b.clone()),
            }),
        ),
    );
    let targets: Vec<WindowId> = focus_targets(&reply);
    assert_eq!(
        targets,
        vec![WindowId("win-b2".to_owned())],
        "swap fallback names the eligible incoming-side window"
    );
    let home = home_of(&engine, &WindowId("win-b2".to_owned())).expect("win-b2 linked");
    assert_eq!(
        home,
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(view_b.clone()),
        },
        "effect target rides the moved domain"
    );
    assert_eq!(
        remembered_window(&engine, &home),
        Some(WindowId("win-b2".to_owned())),
        "swap fallback records the effect target before native writes"
    );
}

#[test]
fn binding_refusal_reports_unrecorded_without_mutation() {
    // No linked home (unknown window): the seam reports unrecorded with
    // no mutation anywhere, never a pretended record.
    let (mut engine, key) = bootstrap_two_tiled();
    let before_mem = remembered_window(&engine, &key);
    let before_focus = staged_focus_of(&engine, &key);
    assert!(
        !engine
            .tx(|tx| tx.record_command_focus(&WindowId("win-gone".to_owned()), &BTreeSet::new())),
        "unknown window reports unrecorded"
    );
    assert_eq!(
        remembered_window(&engine, &key),
        before_mem,
        "binding refusal records no memory"
    );
    assert_eq!(
        staged_focus_of(&engine, &key),
        before_focus,
        "binding refusal corrupts no staged focus"
    );
}

#[test]
fn no_focus_cross_preserves_remembered_target() {
    // Characterization, not failing-first: the no-focus cross target IS the
    // destination remembered selection by construction
    // (`remembered_leaf`), so memory already names it and any recording
    // would be a no-op. The test pins the effect/memory agreement.
    // Seed remembered selections on both outputs, lose host focus, then
    // cross with no subject: the effect must name the destination's
    // already-remembered selection.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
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
        &report(1, two_screens(), windows(), "win-a2", None, None),
    );
    accepted(
        &mut engine,
        &report(2, two_screens(), windows(), "win-b2", None, None),
    );
    accepted(
        &mut engine,
        &report(3, two_screens(), windows(), "", None, None),
    );
    let reply = accepted(&mut engine, &no_focus_report(4, windows(), 11, "right"));
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-b2".to_owned())],
        "no-focus crossing names the destination selection"
    );
    let target_key = home_of(&engine, &WindowId("win-b2".to_owned())).expect("win-b2 linked");
    assert_eq!(
        remembered_window(&engine, &target_key),
        Some(WindowId("win-b2".to_owned())),
        "no-focus cross preserves the remembered target"
    );
}

#[test]
fn local_move_preserves_mover_memory() {
    // Characterization, not failing-first: the move gate requires the
    // mover to be the observed focus, so the pre-command sweep convergence
    // already names the mover in session memory (Engine-off plus
    // seam-off stays green). The test pins the effect/memory agreement.
    let (mut engine, key) = bootstrap_two_tiled();
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 200)],
            "win-b",
            Some(11),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::GroupWithNeighbor,
            }),
        ),
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-b".to_owned())],
        "local move keeps focus on the mover"
    );
    assert_eq!(
        remembered_window(&engine, &key),
        Some(WindowId("win-b".to_owned())),
        "linked move records the mover before native writes"
    );
}

#[test]
fn ordinary_directional_focus_records_effect_target() {
    // Stale `last_active` and observed focus name win-c; down through its
    // vertical subtree reaches win-a and must flip memory before native
    // writes. The Engine focus commit owns this (no world seam records
    // here): disabling the commit leaves memory on win-c while the effect
    // still names win-a.
    let (mut engine, key) = bootstrap_three_tiled();
    stale_memory_to(&mut engine, 2, "win-c", "win-a");
    assert_eq!(
        remembered_window(&engine, &key),
        Some(WindowId("win-c".to_owned())),
        "precondition: last_active names win-c"
    );
    let reply = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 200),
                fact("win-c", "out-a", 400),
            ],
            "win-c",
            Some(12),
            Some(WorldCommand::FocusDirectional {
                window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                    "win-c".to_owned(),
                )),
                direction: crate::directional::Direction::Down,
            }),
        ),
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-a".to_owned())],
        "downward focus names win-a"
    );
    assert_eq!(
        remembered_window(&engine, &key),
        Some(WindowId("win-a".to_owned())),
        "directional focus flips last_active before native writes"
    );
}

#[test]
fn cross_output_move_records_mover_in_target() {
    // Pinned cross-output move through the pair path: the mover stands
    // alone on out-a (no local neighbor, so the pair plans R4 cross), and
    // stale `last_active` on out-b names win-c. The Engine move commit
    // owns target memory (no world seam records here).
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-b", 810),
            fact("win-c", "out-b", 920),
        ]
    };
    accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-c".to_owned())),
            }),
        ),
    );
    assert_eq!(focus_targets(&reply), vec![WindowId("win-c".to_owned())]);
    let source_key = home_of(&engine, &WindowId("win-b".to_owned())).expect("win-b linked");
    assert_eq!(
        remembered_window(&engine, &source_key),
        Some(WindowId("win-c".to_owned())),
        "precondition: stale last_active names win-c"
    );
    let pre_key = home_of(&engine, &WindowId("win-a".to_owned())).expect("mover linked");
    let reply = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows(),
            "win-a",
            Some(12),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::GroupWithNeighbor,
            }),
        ),
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-a".to_owned())],
        "cross move keeps focus on the mover"
    );
    let target_key = home_of(&engine, &WindowId("win-a".to_owned())).expect("mover linked");
    assert_ne!(target_key, pre_key, "mover actually crossed outputs");
    assert_eq!(
        remembered_window(&engine, &target_key),
        Some(WindowId("win-a".to_owned())),
        "cross move records the mover in the target before native writes"
    );
}

#[test]
fn swap_neighbor_move_preserves_mover_memory() {
    // Characterization, not failing-first: same convergence-owned reason
    // as the local move (observed focus must be the mover). The test pins
    // the effect/memory agreement.
    let (mut engine, key) = bootstrap_three_tiled();
    stale_memory_to(&mut engine, 2, "win-c", "win-a");
    assert_eq!(
        remembered_window(&engine, &key),
        Some(WindowId("win-c".to_owned())),
        "precondition: last_active names win-c"
    );
    let reply = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 200),
                fact("win-c", "out-a", 400),
            ],
            "win-b",
            Some(12),
            Some(WorldCommand::MoveDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
                direction: crate::directional::Direction::Right,
                same_axis: crate::directional::SameAxisMove::SwapWithNeighbor,
            }),
        ),
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-b".to_owned())],
        "swap keeps focus on the mover"
    );
    assert_eq!(
        remembered_window(&engine, &key),
        Some(WindowId("win-b".to_owned())),
        "swap records the mover before native writes"
    );
}

#[test]
fn float_lane_focus_leaves_memory_unchanged() {
    // Float-lane directional focus names an exception lifetime by
    // construction (candidates are floating/sticky only), so the command
    // emits its effect but leaves tiled memory untouched. Non-leaf memory
    // requires a separate model decision.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut float_b = fact("win-f1", "out-a", 0);
    float_b.transient = Some(true);
    let mut float_c = fact("win-f2", "out-a", 200);
    float_c.transient = Some(true);
    let windows = || {
        vec![
            fact("win-a", "out-a", 400),
            float_b.clone(),
            float_c.clone(),
        ]
    };
    accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let key = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    assert!(
        engine
            .world
            .layout
            .is_exception(&key, &WindowId("win-f2".to_owned())),
        "float candidate is an exception lifetime"
    );
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-f1",
            Some(11),
            Some(WorldCommand::FocusDirectional {
                window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                    "win-f1".to_owned(),
                )),
                direction: crate::directional::Direction::Right,
            }),
        ),
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-f2".to_owned())],
        "float lane names the float candidate"
    );
    assert_eq!(
        remembered_window(&engine, &key),
        Some(WindowId("win-a".to_owned())),
        "unrecordable float target leaves tiled memory unchanged"
    );
}

#[test]
fn send_follow_records_mover_in_target_before_native_writes() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 200)],
            "win-a",
            None,
            None,
        ),
    );
    let mut ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    ring.sort();
    assert!(ring.len() >= 2, "send needs a second workspace: {ring:?}");
    let current = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let target_ws = ring
        .iter()
        .find(|id| **id != current.workspace.0)
        .expect("other ws");
    // Stale `last_active` names win-b; the follow names the mover win-a.
    // The Engine transfer commit owns target memory (no world seam records
    // here): disabling the commit leaves memory on win-b.
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 200)],
            "win-a",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
            }),
        ),
    );
    assert_eq!(focus_targets(&reply), vec![WindowId("win-b".to_owned())]);
    let reply = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 200)],
            "win-a",
            Some(12),
            Some(WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: crate::directional::WorkspaceId(target_ws.clone()),
                follow: true,
            }),
        ),
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-a".to_owned())],
        "follow names the mover"
    );
    let target_key = home_of(&engine, &WindowId("win-a".to_owned())).expect("mover linked");
    assert_eq!(
        remembered_window(&engine, &target_key),
        Some(WindowId("win-a".to_owned())),
        "send follow records the mover in the target before native writes"
    );
}

#[test]
fn close_focused_falls_back_to_mru_survivor_without_command_effect() {
    // Close/remove successor is convergence-owned, never command-chosen:
    // no WorldCommand names a close, so no seam records here. Closing the
    // focused window with empty observed focus resolves session memory
    // (`last_active`) and focus to the MRU survivor through the convergence
    // fallback, with no explicit-focus effect. Disabling the convergence
    // `last_active` update turns the memory assertion red while the
    // effect assertion stays green.
    let (mut engine, key) = bootstrap_two_tiled();
    let windows = || vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 200)];
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
            }),
        ),
    );
    assert_eq!(focus_targets(&reply), vec![WindowId("win-b".to_owned())]);
    assert_eq!(
        remembered_window(&engine, &key),
        Some(WindowId("win-b".to_owned())),
        "precondition: memory names the soon-closed window"
    );
    // Omission plus the explicit close; the survivor is never pre-reported
    // as focused, so only the MRU fallback can name it.
    let mut close = report(
        3,
        two_screens(),
        vec![fact("win-a", "out-a", 0)],
        "",
        None,
        None,
    );
    close.closed = vec![WindowId("win-b".to_owned())];
    let reply = accepted(&mut engine, &close);
    assert!(reply.focus_request.is_none());
    assert_eq!(
        remembered_window(&engine, &key),
        Some(WindowId("win-a".to_owned())),
        "convergence MRU fallback records the survivor"
    );
    assert_eq!(
        focused_window(&engine, &key),
        Some(WindowId("win-a".to_owned())),
        "session focus follows the surviving leaf"
    );
}

#[test]
fn local_move_direct_records_mover_without_sweep() {
    // Direct command-seam characterization (no-new-choice, not
    // failing-first against `verify_move`): stale `last_active` names
    // win-c while the staged report names win-b as observed focus and
    // mover. No `handle_report` sweep runs, but the Engine pre-command
    // convergence inside `execute_command` (`Engine::handle` ->
    // `converge_for_single_domain` for `CoreCommand::Move`) still names
    // win-b first: the `FocusMismatch` gate requires mover == observed
    // focus, so same-domain convergence necessarily records the mover
    // before the plan commits, and `verify_move` then writes the same
    // choice again. Disabling either write alone stays green
    // (redundant double-write); disabling both turns the memory
    // assertion red while the effect still names win-b.
    let (mut engine, key) = bootstrap_three_tiled();
    stale_memory_to(&mut engine, 2, "win-c", "win-a");
    assert_eq!(
        remembered_window(&engine, &key),
        Some(WindowId("win-c".to_owned())),
        "precondition: last_active names win-c"
    );
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 200),
        fact("win-c", "out-a", 400),
    ];
    let command = WorldCommand::MoveDirectional {
        window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
        direction: crate::directional::Direction::Right,
        same_axis: crate::directional::SameAxisMove::GroupWithNeighbor,
    };
    let probe = report(
        3,
        two_screens(),
        windows,
        "win-b",
        Some(12),
        Some(command.clone()),
    );
    engine.tx(|tx| tx.stage_facts_v4(&probe));
    engine.tx(|tx| tx.build_staged_domains());
    let applied = engine.tx(|tx| {
        tx.execute_command(
            &test_issue(&probe),
            12,
            &command,
            &BTreeSet::new(),
            None,
            None,
        )
    });
    let target = match applied {
        CommandApplied::Effect(effect) => effect.target,
        CommandApplied::NoEffect => panic!("local move must stage a focus effect"),
        CommandApplied::RedundantDetached(_) => {
            panic!("local move must stage a focus effect, got redundant detached")
        }
        CommandApplied::Rejected { kind, message } => {
            panic!("local move must not refuse: {kind} {message}")
        }
    };
    assert_eq!(
        target,
        WindowId("win-b".to_owned()),
        "local move keeps focus on the mover"
    );
    assert_eq!(
        remembered_window(&engine, &key),
        Some(WindowId("win-b".to_owned())),
        "direct move records the mover before native writes"
    );
    assert_eq!(
        focused_window(&engine, &key),
        Some(WindowId("win-b".to_owned())),
        "session focus follows the recorded effect target"
    );
}

#[test]
fn swap_neighbor_move_direct_records_mover_without_sweep() {
    // Same direct seam as the local move, but the `SwapWithNeighbor`
    // same-axis variant. Same no-new-choice ownership: the Engine
    // pre-command convergence (`converge_for_single_domain` for
    // `CoreCommand::Move`) names win-b before the plan commits, since
    // the `FocusMismatch` gate requires mover == observed focus, and
    // `verify_move` rewrites the same choice. Disabling either write
    // alone stays green; disabling both turns memory red with the
    // effect still naming win-b.
    let (mut engine, key) = bootstrap_three_tiled();
    stale_memory_to(&mut engine, 2, "win-c", "win-a");
    assert_eq!(
        remembered_window(&engine, &key),
        Some(WindowId("win-c".to_owned())),
        "precondition: last_active names win-c"
    );
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 200),
        fact("win-c", "out-a", 400),
    ];
    let command = WorldCommand::MoveDirectional {
        window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
        direction: crate::directional::Direction::Right,
        same_axis: crate::directional::SameAxisMove::SwapWithNeighbor,
    };
    let probe = report(
        3,
        two_screens(),
        windows,
        "win-b",
        Some(12),
        Some(command.clone()),
    );
    engine.tx(|tx| tx.stage_facts_v4(&probe));
    engine.tx(|tx| tx.build_staged_domains());
    let applied = engine.tx(|tx| {
        tx.execute_command(
            &test_issue(&probe),
            12,
            &command,
            &BTreeSet::new(),
            None,
            None,
        )
    });
    let target = match applied {
        CommandApplied::Effect(effect) => effect.target,
        CommandApplied::NoEffect => panic!("swap must stage a focus effect"),
        CommandApplied::RedundantDetached(_) => {
            panic!("swap must stage a focus effect, got redundant detached")
        }
        CommandApplied::Rejected { kind, message } => {
            panic!("swap must not refuse: {kind} {message}")
        }
    };
    assert_eq!(
        target,
        WindowId("win-b".to_owned()),
        "swap keeps focus on the mover"
    );
    assert_eq!(
        remembered_window(&engine, &key),
        Some(WindowId("win-b".to_owned())),
        "direct swap records the mover before native writes"
    );
}

#[test]
fn send_directional_follow_records_mover_in_target() {
    // Direction-only cross-output send (`SendDirectional` right from
    // out-a): the distinct `execute_output_send` path (not the
    // same-output `execute_send` path), same `verify_lifecycle` memory
    // owner. Target MRU names win-d; follow lands win-a there. The
    // sweep cannot mask the target: the mover is still observed in the
    // source, so only the lifecycle commit can name win-a in the
    // target. Disabling that write leaves target memory on win-d while
    // the effect still names win-a.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 200),
            fact("win-c", "out-b", 810),
            fact("win-d", "out-b", 920),
        ]
    };
    accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-d".to_owned())),
            }),
        ),
    );
    assert_eq!(focus_targets(&reply), vec![WindowId("win-d".to_owned())]);
    let target_pre = home_of(&engine, &WindowId("win-d".to_owned())).expect("win-d linked");
    assert_eq!(
        remembered_window(&engine, &target_pre),
        Some(WindowId("win-d".to_owned())),
        "precondition: target MRU names win-d"
    );
    let reply = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows(),
            "win-a",
            Some(12),
            Some(WorldCommand::SendDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
                direction: crate::directional::Direction::Right,
                follow: true,
            }),
        ),
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-a".to_owned())],
        "directional follow names the mover"
    );
    let target_key = home_of(&engine, &WindowId("win-a".to_owned())).expect("mover linked");
    assert_ne!(
        target_key.output.0, "out-a",
        "mover actually crossed outputs"
    );
    assert_eq!(
        remembered_window(&engine, &target_key),
        Some(WindowId("win-a".to_owned())),
        "directional follow records the mover in the target before native writes"
    );
}

#[test]
fn send_directional_stay_records_survivor_in_source() {
    // Direction-only cross-output send without follow: the same
    // `execute_output_send` path with `follow: false`. Stay keeps the
    // source selected with the focused-removal MRU fallback, so the
    // source stack needs depth below the mover: focus win-b, then
    // re-focus win-a, then stay-send win-a. The survivor win-b is a new
    // choice the sweep cannot make (it converges the source to the
    // observed mover win-a), so only the lifecycle commit can record
    // it. Disabling that write leaves no resolvable source memory (the
    // old win-a leaf moved away) while the effect still names win-b.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 200),
            fact("win-c", "out-b", 810),
            fact("win-d", "out-b", 920),
        ]
    };
    accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-b",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
            }),
        ),
    );
    assert_eq!(focus_targets(&reply), vec![WindowId("win-a".to_owned())]);
    let source_pre = home_of(&engine, &WindowId("win-b".to_owned())).expect("win-b linked");
    assert_eq!(
        remembered_window(&engine, &source_pre),
        Some(WindowId("win-a".to_owned())),
        "precondition: source MRU names the mover with depth below"
    );
    let reply = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows(),
            "win-a",
            Some(12),
            Some(WorldCommand::SendDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
                direction: crate::directional::Direction::Right,
                follow: false,
            }),
        ),
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-b".to_owned())],
        "directional stay names the source survivor"
    );
    let source_key = home_of(&engine, &WindowId("win-b".to_owned())).expect("survivor linked");
    assert_eq!(
        remembered_window(&engine, &source_key),
        Some(WindowId("win-b".to_owned())),
        "directional stay records the survivor before native writes"
    );
}

#[test]
fn observed_float_away_back_returns_float() {
    // Mouse path: ordinary float observed focused alongside a tile, then
    // leave and return. Before the fix, leaf-only return named the tile
    // instead of the observed float.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut float_f = fact("win-f", "out-a", 200);
    float_f.transient = Some(true);
    let windows = || vec![fact("win-a", "out-a", 0), float_f.clone()];
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let home = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let other = ring
        .iter()
        .find(|id| **id != home.workspace.0)
        .expect("second workspace")
        .clone();
    // Mouse observation: native focus lands on the float, no command.
    let _ = accepted(
        &mut engine,
        &report(2, two_screens(), windows(), "win-f", None, None),
    );
    // Leave to the spare while the float is still natively focused.
    let _ = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows(),
            "win-f",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    // Return: approved behavior re-emits the observed float.
    let back = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            windows(),
            "",
            Some(12),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(home.workspace.0.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&back),
        vec![WindowId("win-f".to_owned())],
        "observed float survives away/back"
    );
}

#[test]
fn keyboard_float_lane_leave_before_observe_returns_float() {
    // Keyboard path (`float_lane_focus_leaves_memory_unchanged` setup):
    // float-lane effect names win-f2, leave BEFORE native observes win-f2,
    // return must still name win-f2. Before the fix, leaf-only return
    // named the tile instead.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut float_b = fact("win-f1", "out-a", 0);
    float_b.transient = Some(true);
    let mut float_c = fact("win-f2", "out-a", 200);
    float_c.transient = Some(true);
    let windows = || {
        vec![
            fact("win-a", "out-a", 400),
            float_b.clone(),
            float_c.clone(),
        ]
    };
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let home = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let other = ring
        .iter()
        .find(|id| **id != home.workspace.0)
        .expect("second workspace")
        .clone();
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-f1",
            Some(11),
            Some(WorldCommand::FocusDirectional {
                window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                    "win-f1".to_owned(),
                )),
                direction: crate::directional::Direction::Right,
            }),
        ),
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-f2".to_owned())],
        "float lane names win-f2"
    );
    // Leave before the target is ever natively observed (focus still win-f1).
    let _ = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows(),
            "win-f1",
            Some(12),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            windows(),
            "",
            Some(13),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(home.workspace.0.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&back),
        vec![WindowId("win-f2".to_owned())],
        "unlanded keyboard float survives away/back"
    );
}

#[test]
fn float_only_workspace_returns_float() {
    // Tiled-mode workspace whose only resident is a float: send the tile
    // away without follow, leave, return. Before the fix, leaf-only
    // candidates found no tiled member and emitted no focus.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut float_f = fact("win-f", "out-a", 200);
    float_f.transient = Some(true);
    let windows = || vec![fact("win-a", "out-a", 0), float_f.clone()];
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let home = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let other = ring
        .iter()
        .find(|id| **id != home.workspace.0)
        .expect("second workspace")
        .clone();
    // Move the only tile away without follow: home keeps the float.
    let _ = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: crate::directional::WorkspaceId(other.clone()),
                follow: false,
            }),
        ),
    );
    // Leave the now float-only home for the spare.
    let _ = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows(),
            "win-f",
            Some(12),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            windows(),
            "",
            Some(13),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(home.workspace.0.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&back),
        vec![WindowId("win-f".to_owned())],
        "float-only tiled workspace returns the float"
    );
}

#[test]
fn sticky_shown_away_from_home_returns_sticky() {
    // Sticky homed on the bootstrap workspace but command-focused while
    // the spare is shown (effective domain != home via `effective_domain`).
    // Return to the spare must name the sticky; before the fix, return
    // filtered sticky rows and stayed quiet (spare has no tile). Avoid
    // `observed_workspace` on the sticky fact so ingestion never rehomes
    // the sticky native home; shown-vs-home split comes only from the
    // retained logical view.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut sticky_s = fact("win-s", "out-a", 200);
    sticky_s.sticky = Some(true);
    let windows = || vec![fact("win-a", "out-a", 0), sticky_s.clone()];
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let home = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let other = ring
        .iter()
        .find(|id| **id != home.workspace.0)
        .expect("second workspace")
        .clone();
    // Show the spare (no tile there yet).
    let _ = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    // Command-focus the sticky while the spare is shown: effective domain
    // is the spare, actual home stays the bootstrap workspace.
    let focused = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows(),
            "win-a",
            Some(12),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-s".to_owned())),
            }),
        ),
    );
    let request = focused
        .focus_request
        .as_ref()
        .expect("explicit sticky focus request");
    assert_eq!(
        request.target,
        crate::world_report::FocusTarget::Window(WindowId("win-s".to_owned()))
    );
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );
    assert_eq!(request.cmd_seq, Some(12));
    // Detour to home, then return to the spare: sticky must come back.
    let _ = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            windows(),
            "win-s",
            Some(13),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(home.workspace.0.clone()),
            }),
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            windows(),
            "",
            Some(14),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&back),
        vec![WindowId("win-s".to_owned())],
        "sticky shown away from home survives away/back"
    );
}

#[test]
fn later_tile_outranks_stale_home_sticky_on_return() {
    // A sticky with a truthful native receipt stays linked at home while
    // shown away, so focusing it away records home[spare]=win-s. A tile
    // admitted and focused on the spare afterwards must win the later
    // return: live owner memory shadows the older foreign sticky
    // identity instead of letting it outrank the latest target tile.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut sticky_s = fact("win-s", "out-a", 200);
    sticky_s.sticky = Some(true);
    let first = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            vec![fact("win-a", "out-a", 0), sticky_s.clone()],
            "win-a",
            None,
            None,
        ),
    );
    let home = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let other = ring
        .iter()
        .find(|id| **id != home.workspace.0)
        .expect("second workspace")
        .clone();
    // Pin the sticky home: without a receipt vocabulary the link
    // follows the shown view, so the sticky links at the spare while
    // shown there. Focus still records through the effective domain.
    let sticky_home = sticky_s.clone();
    let windows = || vec![fact("win-a", "out-a", 0), sticky_home.clone()];
    // Show the spare (no tile there yet).
    let _ = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    // Focus the sticky while the spare is shown: the home session records
    // the effective spare domain without moving the link.
    let focused = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows(),
            "win-a",
            Some(12),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-s".to_owned())),
            }),
        ),
    );
    let request = focused
        .focus_request
        .as_ref()
        .expect("explicit sticky focus request");
    assert_eq!(
        request.target,
        crate::world_report::FocusTarget::Window(WindowId("win-s".to_owned()))
    );
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );
    assert_eq!(request.cmd_seq, Some(12));
    assert_eq!(
        home_of(&engine, &WindowId("win-s".to_owned())),
        Some(DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(other.clone()),
        }),
        "sticky follows the shown spare without a receipt vocabulary"
    );
    // Detour home, then return: the foreign home memory answers while the
    // spare owns nothing.
    let _ = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            windows(),
            "win-s",
            Some(13),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(home.workspace.0.clone()),
            }),
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            windows(),
            "",
            Some(14),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&back),
        vec![WindowId("win-s".to_owned())],
        "foreign home sticky answers a tile-less spare"
    );
    // Admit a tile on the spare and focus it there.
    let tiled = || {
        let mut rows = windows();
        rows.push(fact("win-t", "out-a", 400));
        rows
    };
    let _ = accepted(
        &mut engine,
        &report(6, two_screens(), tiled(), "win-a", None, None),
    );
    let tile_focused = accepted(
        &mut engine,
        &report(
            7,
            two_screens(),
            tiled(),
            "win-a",
            Some(15),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-t".to_owned())),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&tile_focused),
        vec![WindowId("win-t".to_owned())],
        "tile focuses on the spare"
    );
    // Detour home, then return: the latest target-session tile outranks
    // the stale home sticky identity.
    let _ = accepted(
        &mut engine,
        &report(
            8,
            two_screens(),
            tiled(),
            "win-t",
            Some(16),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(home.workspace.0.clone()),
            }),
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            9,
            two_screens(),
            tiled(),
            "",
            Some(17),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&back),
        vec![WindowId("win-t".to_owned())],
        "later tile outranks stale home sticky on return"
    );
}

// Pinned last-active ordering coverage (all GREEN): per-workspace last
// active wins regardless of kind (tile / ordinary float / sticky). The
// S1 gap (tiled operation focus, send survivors, admission newcomers
// never recorded) is covered by the `last_active_*_supersedes_stale_*`
// tests below: the shared publish-time recorder backfills every accepted
// Focus effect onto the one canonical slot, latest wins.
// Each probe isolates one last-active ordering question against the
// no-preference contract.

#[test]
fn last_active_sticky_after_tile_same_home_returns_sticky() {
    // Tile focused, then sticky focused, both while home is shown.
    // Contract: last active (sticky) wins the away/back return.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut sticky_s = fact("win-s", "out-a", 200);
    sticky_s.sticky = Some(true);
    let windows = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            sticky_s.clone(),
        ]
    };
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let home = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let other = ring
        .iter()
        .find(|id| **id != home.workspace.0)
        .expect("second workspace")
        .clone();
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
            }),
        ),
    );
    assert_eq!(focus_targets(&reply), vec![WindowId("win-b".to_owned())]);
    let reply = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows(),
            "win-b",
            Some(12),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-s".to_owned())),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-s".to_owned())],
        "sticky focus emits while home is shown"
    );
    let _ = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            windows(),
            "win-s",
            Some(13),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            windows(),
            "",
            Some(14),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(home.workspace.0.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&back),
        vec![WindowId("win-s".to_owned())],
        "sticky focused after tile at home survives away/back"
    );
}

#[test]
fn last_active_sticky_after_tile_on_spare_returns_sticky() {
    // Tile admitted+focused on the spare, then the home-pinned sticky is
    // focused while the spare is shown. Contract: the later sticky wins.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut sticky_s = fact("win-s", "out-a", 200);
    sticky_s.sticky = Some(true);
    let first = accepted(
        &mut engine,
        &report(
            1,
            two_screens(),
            vec![fact("win-a", "out-a", 0), sticky_s.clone()],
            "win-a",
            None,
            None,
        ),
    );
    let home = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let other = ring
        .iter()
        .find(|id| **id != home.workspace.0)
        .expect("second workspace")
        .clone();
    // No receipt vocabulary: the sticky links at the shown view.
    let sticky_home = sticky_s.clone();
    let windows = || vec![fact("win-a", "out-a", 0), sticky_home.clone()];
    let _ = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    let tiled = || {
        let mut rows = windows();
        rows.push(fact("win-t", "out-a", 400));
        rows
    };
    let _ = accepted(
        &mut engine,
        &report(3, two_screens(), tiled(), "win-a", None, None),
    );
    let tile_focused = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            tiled(),
            "win-a",
            Some(12),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-t".to_owned())),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&tile_focused),
        vec![WindowId("win-t".to_owned())],
        "tile focuses on the spare"
    );
    let sticky_focused = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            tiled(),
            "win-t",
            Some(13),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-s".to_owned())),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&sticky_focused),
        vec![WindowId("win-s".to_owned())],
        "sticky focuses from the shown spare"
    );
    let _ = accepted(
        &mut engine,
        &report(
            6,
            two_screens(),
            tiled(),
            "win-s",
            Some(14),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(home.workspace.0.clone()),
            }),
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            7,
            two_screens(),
            tiled(),
            "",
            Some(15),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&back),
        vec![WindowId("win-s".to_owned())],
        "later sticky outranks earlier spare tile on return"
    );
}

#[test]
fn last_active_later_tile_after_float_returns_tile() {
    // Float recorded first, tile focused after, both at home.
    // Contract: last active (tile) wins. Control: must pass.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut float_f = fact("win-f", "out-a", 200);
    float_f.transient = Some(true);
    let windows = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            float_f.clone(),
        ]
    };
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let home = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let other = ring
        .iter()
        .find(|id| **id != home.workspace.0)
        .expect("second workspace")
        .clone();
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-f".to_owned())),
            }),
        ),
    );
    assert_eq!(focus_targets(&reply), vec![WindowId("win-f".to_owned())]);
    let reply = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows(),
            "win-f",
            Some(12),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
            }),
        ),
    );
    assert_eq!(focus_targets(&reply), vec![WindowId("win-b".to_owned())]);
    let _ = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            windows(),
            "win-b",
            Some(13),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            windows(),
            "",
            Some(14),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(home.workspace.0.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&back),
        vec![WindowId("win-b".to_owned())],
        "later tile outranks earlier float on return"
    );
}

#[test]
fn last_active_unchanged_tile_observation_preserves_float_command() {
    // Float command records win-f while native still reports the old tile
    // focus (command before native actuation, native unchanged). Contract:
    // an unchanged tile re-report carries no new information and must not
    // clobber the recorded float.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut float_f = fact("win-f", "out-a", 200);
    float_f.transient = Some(true);
    let windows = || vec![fact("win-a", "out-a", 0), float_f.clone()];
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let home = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let other = ring
        .iter()
        .find(|id| **id != home.workspace.0)
        .expect("second workspace")
        .clone();
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-f".to_owned())),
            }),
        ),
    );
    assert_eq!(focus_targets(&reply), vec![WindowId("win-f".to_owned())]);
    // Native never actuated: same tile focus re-reported, no command.
    let _ = accepted(
        &mut engine,
        &report(3, two_screens(), windows(), "win-a", None, None),
    );
    assert_eq!(
        engine.tx(|tx| tx.canonical_memory(&home)),
        Some(WindowId("win-f".to_owned())),
        "unchanged tile re-report preserves the recorded float"
    );
    let _ = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            windows(),
            "win-a",
            Some(12),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            windows(),
            "",
            Some(13),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(home.workspace.0.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&back),
        vec![WindowId("win-f".to_owned())],
        "unlanded float command survives away/back"
    );
}

#[test]
fn last_active_closed_float_prunes_memory_no_ghost() {
    // Closing the recorded float prunes its identity; the return names the
    // surviving tile with no ghost focus. Control: must pass.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut float_f = fact("win-f", "out-a", 200);
    float_f.transient = Some(true);
    let windows = || vec![fact("win-a", "out-a", 0), float_f.clone()];
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let home = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let other = ring
        .iter()
        .find(|id| **id != home.workspace.0)
        .expect("second workspace")
        .clone();
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-f".to_owned())),
            }),
        ),
    );
    assert_eq!(focus_targets(&reply), vec![WindowId("win-f".to_owned())]);
    let mut close = report(
        3,
        two_screens(),
        vec![fact("win-a", "out-a", 0)],
        "",
        None,
        None,
    );
    close.closed = vec![WindowId("win-f".to_owned())];
    let _ = accepted(&mut engine, &close);
    assert!(
        engine
            .tx(|tx| tx.canonical_memory(&home))
            .is_none_or(|w| w != WindowId("win-f".to_owned())),
        "closed float identity is pruned"
    );
    let _ = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            vec![fact("win-a", "out-a", 0)],
            "win-a",
            Some(12),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            vec![fact("win-a", "out-a", 0)],
            "",
            Some(13),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(home.workspace.0.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&back),
        vec![WindowId("win-a".to_owned())],
        "closed float leaves the surviving tile"
    );
}

#[test]
fn last_active_no_focus_report_preserves_float_memory() {
    // An empty-focus report (unknown/lost foreground) records nothing and
    // preserves the recorded float. Control: must pass.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut float_f = fact("win-f", "out-a", 200);
    float_f.transient = Some(true);
    let windows = || vec![fact("win-a", "out-a", 0), float_f.clone()];
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let home = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let other = ring
        .iter()
        .find(|id| **id != home.workspace.0)
        .expect("second workspace")
        .clone();
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-f".to_owned())),
            }),
        ),
    );
    assert_eq!(focus_targets(&reply), vec![WindowId("win-f".to_owned())]);
    let _ = accepted(
        &mut engine,
        &report(3, two_screens(), windows(), "", None, None),
    );
    assert_eq!(
        engine.tx(|tx| tx.canonical_memory(&home)),
        Some(WindowId("win-f".to_owned())),
        "empty focus preserves the recorded float"
    );
    let _ = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            windows(),
            "",
            Some(12),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            windows(),
            "",
            Some(13),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(home.workspace.0.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&back),
        vec![WindowId("win-f".to_owned())],
        "float survives an empty-focus report across away/back"
    );
}

#[test]
fn last_active_no_focus_empty_target_with_visible_sticky_stays_quiet() {
    // Sticky recorded at home, then a no-focus switch to an empty spare
    // where only the sticky is visible: the spare names no canonical
    // target and has no tiled fallback, so the switch stays NoEffect and
    // records nothing; home memory survives for the return.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut sticky_s = fact("win-s", "out-a", 200);
    sticky_s.sticky = Some(true);
    let windows = || vec![fact("win-a", "out-a", 0), sticky_s.clone()];
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let home = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let other = ring
        .iter()
        .find(|id| **id != home.workspace.0)
        .expect("second workspace")
        .clone();
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-s".to_owned())),
            }),
        ),
    );
    assert_eq!(focus_targets(&reply), vec![WindowId("win-s".to_owned())]);
    let away = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows(),
            "",
            Some(12),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    assert!(away.focus_request.is_none());
    assert_eq!(
        engine.tx(|tx| tx.canonical_memory(&home)),
        Some(WindowId("win-s".to_owned())),
        "away switch preserves home sticky memory"
    );
    let spare = DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(other.clone()),
    };
    assert_eq!(
        engine.tx(|tx| tx.canonical_memory(&spare)),
        None,
        "sticky records only where it was selected, never the spare it shows on"
    );
    let back = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            windows(),
            "",
            Some(13),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(home.workspace.0.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&back),
        vec![WindowId("win-s".to_owned())],
        "return restores the sticky recorded at home"
    );
}

#[test]
fn last_active_tiled_operation_focus_supersedes_stale_sticky() {
    // S1: sticky recorded first, then a tiled Operation Focus (local,
    // cross_output_transfer=false) names a tile before native observation
    // moves. The accepted tile must overwrite the sticky slot so
    // leave/return yields the tile.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut sticky_s = fact("win-s", "out-a", 200);
    sticky_s.sticky = Some(true);
    let windows = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            sticky_s.clone(),
        ]
    };
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let home = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let other = ring
        .iter()
        .find(|id| **id != home.workspace.0)
        .expect("second workspace")
        .clone();
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-s".to_owned())),
            }),
        ),
    );
    assert_eq!(focus_targets(&reply), vec![WindowId("win-s".to_owned())]);
    assert_eq!(
        engine.tx(|tx| tx.canonical_memory(&home)),
        Some(WindowId("win-s".to_owned())),
        "precondition: sticky recorded at home"
    );
    let reply = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows(),
            "win-s",
            Some(12),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
            }),
        ),
    );
    let targets = focus_targets(&reply);
    assert_eq!(targets.len(), 1, "tiled operation focus emits once");
    let tile = targets.into_iter().next().expect("tile target");
    assert!(
        tile != WindowId("win-s".to_owned()),
        "operation focus names a tile, got {tile:?}"
    );
    assert_eq!(
        engine.tx(|tx| tx.canonical_memory(&home)),
        Some(tile.clone()),
        "tiled operation focus overwrites the stale sticky"
    );
    let _ = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            windows(),
            tile.0.as_str(),
            Some(13),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            windows(),
            "",
            Some(14),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(home.workspace.0.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&back).last(),
        Some(&tile),
        "leave/return yields the newer tile, not the stale sticky"
    );
}

#[test]
fn last_active_send_stay_survivor_supersedes_stale_sticky() {
    // Stale float recorded at home, then a same-output send with stay=false
    // names the tiled source survivor. That tile must overwrite the
    // float slot so leave/return yields the tile.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut float_f = fact("win-f", "out-a", 200);
    float_f.transient = Some(true);
    let windows = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            float_f.clone(),
        ]
    };
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let home = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let other = ring
        .iter()
        .find(|id| **id != home.workspace.0)
        .expect("second workspace")
        .clone();
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-f".to_owned())),
            }),
        ),
    );
    assert_eq!(focus_targets(&reply), vec![WindowId("win-f".to_owned())]);
    let reply = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows(),
            "win-a",
            Some(12),
            Some(WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: crate::directional::WorkspaceId(other.clone()),
                follow: false,
            }),
        ),
    );
    let targets = focus_targets(&reply);
    assert_eq!(targets.len(), 1, "send-stay names the source survivor");
    let survivor = targets.into_iter().next().expect("survivor");
    assert!(
        survivor != WindowId("win-f".to_owned()),
        "send-stay names a tile, got {survivor:?}"
    );
    assert_eq!(
        engine.tx(|tx| tx.canonical_memory(&home)),
        Some(survivor.clone()),
        "send-stay survivor overwrites the stale sticky at home"
    );
    let _ = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            windows(),
            survivor.0.as_str(),
            Some(13),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            windows(),
            "",
            Some(14),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(home.workspace.0.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&back),
        vec![survivor],
        "leave/return yields the send-stay tile, not the stale sticky"
    );
}

#[test]
fn last_active_admission_newcomer_supersedes_stale_sticky() {
    // Sticky recorded at home, then a fresh tiled newcomer is admitted
    // with automatic focus. The admission tile must overwrite the sticky
    // slot so leave/return yields the newcomer.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut sticky_s = fact("win-s", "out-a", 200);
    sticky_s.sticky = Some(true);
    let windows = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            sticky_s.clone(),
        ]
    };
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let home = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let other = ring
        .iter()
        .find(|id| **id != home.workspace.0)
        .expect("second workspace")
        .clone();
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-s".to_owned())),
            }),
        ),
    );
    assert_eq!(focus_targets(&reply), vec![WindowId("win-s".to_owned())]);
    let mut arrived = windows();
    arrived.push(fact("win-n", "out-a", 300));
    // Native foreground still names the tiled win-a: the explicit sticky
    // choice is unapplied, so the sticky memory stays stale while the
    // foreground imposes no float/sticky guard on the newcomer.
    let reply = accepted(
        &mut engine,
        &report(3, two_screens(), arrived.clone(), "win-a", None, None),
    );
    let targets = focus_targets(&reply);
    assert_eq!(
        targets,
        vec![WindowId("win-n".to_owned())],
        "admission names the newcomer"
    );
    assert_eq!(
        engine.tx(|tx| tx.canonical_memory(&home)),
        Some(WindowId("win-n".to_owned())),
        "admitted newcomer overwrites the stale sticky"
    );
    let _ = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            arrived.clone(),
            "win-n",
            Some(12),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            arrived,
            "",
            Some(13),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(home.workspace.0.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&back).last(),
        Some(&WindowId("win-n".to_owned())),
        "leave/return yields the admitted newcomer, not the stale sticky"
    );
}

#[test]
fn last_active_close_after_tile_supersession_falls_back_to_tiled() {
    // Sticky recorded, then a tiled Operation focus overwrites the slot.
    // Closing that tile prunes the slot; the effect-free close/return
    // must use the eligible tiled fallback (win-a), never the stale
    // sticky exception.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut sticky_s = fact("win-s", "out-a", 200);
    sticky_s.sticky = Some(true);
    let windows = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            sticky_s.clone(),
        ]
    };
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let home = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let other = ring
        .iter()
        .find(|id| **id != home.workspace.0)
        .expect("second workspace")
        .clone();
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-s".to_owned())),
            }),
        ),
    );
    assert_eq!(focus_targets(&reply), vec![WindowId("win-s".to_owned())]);
    let reply = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows(),
            "win-s",
            Some(12),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
            }),
        ),
    );
    let tile = focus_targets(&reply)
        .into_iter()
        .next()
        .expect("tile target");
    assert!(
        tile != WindowId("win-s".to_owned()),
        "operation focus names a tile, got {tile:?}"
    );
    assert_eq!(
        engine.tx(|tx| tx.canonical_memory(&home)),
        Some(tile.clone()),
        "tiled operation focus overwrites the stale sticky"
    );
    let mut close = report(
        4,
        two_screens(),
        vec![fact("win-a", "out-a", 0), sticky_s.clone()],
        "win-a",
        None,
        None,
    );
    close.closed = vec![tile];
    let reply = accepted(&mut engine, &close);
    assert!(reply.focus_request.is_none());
    assert_eq!(
        engine.tx(|tx| tx.canonical_memory(&home)),
        Some(WindowId("win-a".to_owned())),
        "closed tile pruned; observed tile survivor recorded, stale sticky never restored"
    );
    let _ = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            vec![fact("win-a", "out-a", 0), sticky_s.clone()],
            "win-a",
            Some(13),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            6,
            two_screens(),
            vec![fact("win-a", "out-a", 0), sticky_s.clone()],
            "",
            Some(14),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(home.workspace.0.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&back).last(),
        Some(&WindowId("win-a".to_owned())),
        "return after close uses the tiled fallback, not the stale exception"
    );
}

#[test]
fn sticky_visibility_switch_mints_no_admission_and_no_spare_memory() {
    // An already-known sticky follows the current view (no members-map
    // homing), so switching to a never-focused empty spare stages it
    // there. That move is not a birth: with unchanged native focus and
    // no command, the observation must mint no admission focus and
    // record no canonical memory in the spare. A detour observation
    // stays quiet, and the return names the remembered tile.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut sticky_s = fact("win-s", "out-a", 200);
    sticky_s.sticky = Some(true);
    let windows = || vec![fact("win-a", "out-a", 0), sticky_s.clone()];
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "", None, None),
    );
    let home = home_of(&engine, &WindowId("win-a".to_owned())).expect("win-a linked");
    let ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let other = ring
        .iter()
        .find(|id| **id != home.workspace.0)
        .expect("second workspace")
        .clone();
    let spare = DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(other.clone()),
    };
    // Settle tile focus once; the sticky is visible throughout but never
    // intentionally focused.
    let _ = accepted(
        &mut engine,
        &report(2, two_screens(), windows(), "win-a", None, None),
    );
    assert_eq!(
        engine.tx(|tx| tx.canonical_memory(&home)),
        Some(WindowId("win-a".to_owned())),
        "precondition: tile recorded at home"
    );
    // Switch to the never-focused empty spare.
    let _ = accepted(
        &mut engine,
        &report(
            3,
            two_screens(),
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
            }),
        ),
    );
    // Next observation: unchanged native focus, no command. The sticky
    // is merely visible on the spare now.
    let obs = accepted(
        &mut engine,
        &report(4, two_screens(), windows(), "win-a", None, None),
    );
    assert!(obs.focus_request.is_none());
    assert_eq!(
        engine.tx(|tx| tx.canonical_memory(&spare)),
        None,
        "spare keeps no memory for a never-focused sticky"
    );
    // Detour observation stays quiet as well.
    let obs2 = accepted(
        &mut engine,
        &report(5, two_screens(), windows(), "win-a", None, None),
    );
    assert!(obs2.focus_request.is_none());
    assert_eq!(
        engine.tx(|tx| tx.canonical_memory(&spare)),
        None,
        "detour keeps the spare slot absent"
    );
    // Return home: the remembered tile answers, never the sticky.
    let back = accepted(
        &mut engine,
        &report(
            6,
            two_screens(),
            windows(),
            "",
            Some(12),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(home.workspace.0.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&back),
        vec![WindowId("win-a".to_owned())],
        "return names the remembered tile, never the visible sticky"
    );
    assert_eq!(
        engine.tx(|tx| tx.canonical_memory(&spare)),
        None,
        "return leaves the spare slot absent"
    );
}

fn click_windows() -> Vec<WindowFact> {
    vec![
        fact("win-a", "out-a", 0),
        fact("win-b1", "out-b", 800),
        fact("win-b2", "out-b", 900),
    ]
}

fn click_view(reply: &WorldReplyV4, output: &str) -> Option<String> {
    reply
        .outputs
        .iter()
        .find(|row| row.output.0 == output)
        .and_then(|row| row.logical_view.clone())
}

fn host_click_windows() -> Vec<WindowFact> {
    vec![
        host_fact_for("win-a", "out-a", "native-a1", 0),
        host_fact_for("win-b1", "out-b", "native-b1", 800),
        host_fact_for("win-b2", "out-b", "native-b1", 900),
    ]
}

fn host_fact_for(window: &str, output: &str, native: &str, x: i32) -> WindowFact {
    let mut row = fact(window, output, x);
    row.suppression_available = Some(true);
    row.native_workspace = crate::world_report::NativeWorkspaceFact::Value(native.to_owned());
    row
}

fn host_native_obs(
    output: &str,
    order: &[&str],
    current: &str,
) -> crate::world_report::NativeObservation {
    crate::world_report::NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: order.iter().map(|id| (*id).to_owned()).collect(),
        current_native: Some(current.to_owned()),
        occupancy: order
            .iter()
            .map(|native| crate::world_report::NativeOccupancy {
                native: (*native).to_owned(),
                count: Some(0),
            })
            .collect(),
        current_known: true,
        detached_current: None,
    }
}

fn host_report(
    seq: u64,
    focused: &str,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
) -> WorldReportV4 {
    let mut report = report(
        seq,
        two_screens(),
        host_click_windows(),
        focused,
        command_seq,
        command,
    );
    report.native = vec![
        host_native_obs("out-a", &["native-a1", "native-a2"], "native-a1"),
        host_native_obs("out-b", &["native-b1", "native-b2"], "native-b1"),
    ];
    report
}

/// Host-owned twin of [`click_boot`]: same two-display boot over the
/// host-owned engine, so the staged native flight lane is live.
fn click_boot_host_owned() -> (WorldEngine, String, String, Vec<String>) {
    let mut engine = WorldEngine::new_test_host_owned("gen-1", "adapter-1").expect("generation");
    let first = accepted(&mut engine, &host_report(1, "win-a", None, None));
    let current_a = click_view(&first, "out-a").expect("view a");
    let current_b = click_view(&first, "out-b").expect("view b");
    let ring_b: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-b")
        .map(|row| row.id.clone())
        .collect();
    assert!(
        ring_b.len() >= 2,
        "click tests need a spare on out-b: {ring_b:?}"
    );
    accepted(&mut engine, &host_report(2, "win-b2", None, None));
    accepted(&mut engine, &host_report(3, "win-a", None, None));
    (engine, current_a, current_b, ring_b)
}

/// Boots out-a (win-a) and out-b (win-b1, win-b2), settles remembered
/// focus on win-b2 for out-b's current workspace and genuine focus back
/// on win-a, and returns both current views plus out-b's ring.
fn click_boot() -> (WorldEngine, String, String, Vec<String>) {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), click_windows(), "win-a", None, None),
    );
    let current_a = click_view(&first, "out-a").expect("view a");
    let current_b = click_view(&first, "out-b").expect("view b");
    let ring_b: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-b")
        .map(|row| row.id.clone())
        .collect();
    assert!(
        ring_b.len() >= 2,
        "click tests need a spare on out-b: {ring_b:?}"
    );
    accepted(
        &mut engine,
        &report(2, two_screens(), click_windows(), "win-b2", None, None),
    );
    accepted(
        &mut engine,
        &report(3, two_screens(), click_windows(), "win-a", None, None),
    );
    (engine, current_a, current_b, ring_b)
}

#[test]
fn workspace_click_other_display_focuses_remembered_window() {
    let (mut engine, _current_a, current_b, _ring_b) = click_boot();
    let reply = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            click_windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(current_b.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-b2".to_owned())],
        "clicking the workspace shown on out-b focuses its remembered window"
    );
    assert_eq!(
        click_view(&reply, "out-b").as_deref(),
        Some(current_b.as_str())
    );
}

#[test]
fn workspace_click_empty_other_display_latches_without_focus() {
    let (mut engine, current_a, current_b, ring_b) = click_boot();
    let empty_b = ring_b
        .iter()
        .find(|id| **id != current_b)
        .expect("empty spare on out-b")
        .clone();
    let reply = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            click_windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(empty_b.clone()),
            }),
        ),
    );
    assert!(
        reply.focus_request.is_none(),
        "empty click invents no focus"
    );
    assert_eq!(
        engine.world.focus.fresh_focus.last_output,
        Some(OutputId("out-b".to_owned())),
        "clicked empty display latches active"
    );
    assert_eq!(
        click_view(&reply, "out-b").as_deref(),
        Some(empty_b.as_str())
    );
    assert_eq!(
        click_view(&reply, "out-a").as_deref(),
        Some(current_a.as_str())
    );

    // With nothing focused (host cleared it), an implicit window send
    // has no subject and refuses instead of moving out-a's window.
    let send = report(
        5,
        two_screens(),
        click_windows(),
        "",
        Some(12),
        Some(WorldCommand::Send {
            window: crate::directional::WindowSubject::CurrentFocus,
            target_output: OutputId("out-b".to_owned()),
            target_workspace: crate::directional::WorkspaceId(current_b.clone()),
            follow: false,
        }),
    );
    let (_, settlements) = engine.handle_report(&send, &[]);
    assert!(
        settlements.iter().any(|entry| entry.seq == 12
            && entry.disposition == CommandDisposition::Refused(CommandRejectKind::FocusUnknown)),
        "subjectless send refuses: {settlements:?}"
    );

    // A later implicit shortcut starts from the clicked display.
    let index = (ring_b
        .iter()
        .position(|id| *id == current_b)
        .expect("current in ring")
        + 1) as u8;
    let reply = accepted(
        &mut engine,
        &report(
            6,
            two_screens(),
            click_windows(),
            "",
            Some(13),
            Some(WorldCommand::SelectNumbered {
                output: None,
                index,
            }),
        ),
    );
    assert_eq!(
        click_view(&reply, "out-b").as_deref(),
        Some(current_b.as_str()),
        "implicit shortcut resolves on the clicked display"
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-b2".to_owned())],
        "shortcut return focuses the clicked display's remembered window"
    );
    assert_eq!(
        click_view(&reply, "out-a").as_deref(),
        Some(current_a.as_str())
    );
}

#[test]
fn workspace_click_same_display_current_is_noop() {
    let (mut engine, current_a, _current_b, _ring_b) = click_boot();
    let reply = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            click_windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(current_a.clone()),
            }),
        ),
    );
    assert!(
        reply.focus_request.is_none(),
        "same-display click is a no-op"
    );
    assert!(
        !reply
            .transfers
            .iter()
            .any(|row| row.target_output.0 == "out-a"
                && row.kind == crate::world_report::TransferKind::View),
        "same-display click mints no view flight: {:?}",
        reply.transfers
    );
}

#[test]
fn workspace_click_other_display_focuses_remembered_despite_unmanaged_focus() {
    // Genuine managed focus once lived on out-b (the retained latch),
    // then an unmanaged window with no staged fact and no retained
    // homing took focus. Clicking out-b's already-shown workspace must
    // still focus its remembered window: the stale latch alone never
    // proves out-b is the active display while another window outside
    // core homing holds focus.
    let (mut engine, _current_a, current_b, _ring_b) = click_boot();
    accepted(
        &mut engine,
        &report(4, two_screens(), click_windows(), "win-b2", None, None),
    );
    accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            click_windows(),
            "win-unmanaged",
            None,
            None,
        ),
    );
    assert_eq!(
        engine.world.focus.fresh_focus.last_output,
        Some(OutputId("out-b".to_owned())),
        "unmanaged focus never overwrites the retained latch"
    );
    let reply = accepted(
        &mut engine,
        &report(
            6,
            two_screens(),
            click_windows(),
            "win-unmanaged",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(current_b.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-b2".to_owned())],
        "clicking the shown workspace on out-b focuses its remembered window despite unmanaged focus"
    );
}

#[test]
fn workspace_click_latched_display_with_nothing_focused_focuses_remembered() {
    // Nothing is focused anywhere and out-b is the latched active
    // display, but its remembered window is not focused: clicking its
    // already-shown workspace gives that window focus instead of
    // treating the latched display as a no-op.
    let (mut engine, _current_a, current_b, _ring_b) = click_boot();
    accepted(
        &mut engine,
        &report(4, two_screens(), click_windows(), "win-b2", None, None),
    );
    accepted(
        &mut engine,
        &report(5, two_screens(), click_windows(), "", None, None),
    );
    let reply = accepted(
        &mut engine,
        &report(
            6,
            two_screens(),
            click_windows(),
            "",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(current_b.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-b2".to_owned())],
        "clicking the latched unfocused display focuses its remembered window"
    );
}

#[test]
fn workspace_click_other_display_focuses_remembered_despite_unmanaged_fact_focus() {
    // Genuine managed focus once lived on out-b (the retained latch),
    // then a brand-new lifetime on out-a (a staged fact, no retained
    // homing yet) took focus natively. Proven focus on the other
    // output does not veto focusing out-b's remembered window, and
    // the stale latch alone never proves out-b active here. The fact
    // is minimised so fresh placement, which follows the retained
    // latch, cannot make it out-b's remembered window.
    let (mut engine, _current_a, current_b, _ring_b) = click_boot();
    accepted(
        &mut engine,
        &report(4, two_screens(), click_windows(), "win-b2", None, None),
    );
    assert_eq!(
        engine.world.focus.fresh_focus.last_output,
        Some(OutputId("out-b".to_owned())),
        "genuine managed focus on out-b latched it active"
    );
    let mut windows = click_windows();
    let mut unmanaged = fact("win-unmanaged-a", "out-a", 100);
    unmanaged.minimized = Some(true);
    windows.push(unmanaged);
    let reply = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            windows,
            "win-unmanaged-a",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(current_b.clone()),
            }),
        ),
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-b2".to_owned())],
        "proven unmanaged focus on out-a does not veto the out-b click"
    );
}

#[test]
fn workspace_click_current_display_unmanaged_fact_focus_mints_no_explicit_focus() {
    // Brand-new lifetime on out-b itself: a staged fact, no retained
    // homing yet, natively focused. Genuinely proven focus on the
    // clicked display makes the click a no-op: no explicit focus is
    // minted and the remembered window is not stolen to.
    let (mut engine, _current_a, current_b, _ring_b) = click_boot();
    let mut windows = click_windows();
    windows.push(fact("win-unmanaged-b", "out-b", 1000));
    let reply = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            windows,
            "win-unmanaged-b",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(current_b.clone()),
            }),
        ),
    );
    assert!(
        reply.focus_request.as_ref().is_none_or(
            |request| request.cause != crate::world_report::FocusRequestCause::ExplicitCommand
        ),
        "click on the genuinely focused display mints no explicit focus: {:?}",
        reply.focus_request
    );
    assert!(
        !focus_targets(&reply).contains(&WindowId("win-b2".to_owned())),
        "remembered window is not focused over the proven foreground: {:?}",
        reply.focus_request
    );
    assert_eq!(
        engine.world.focus.fresh_focus.last_output,
        Some(OutputId("out-a".to_owned())),
        "no-op click leaves the active display untouched"
    );
}

fn click_select(output: &str, workspace: &str) -> WorldCommand {
    WorldCommand::SelectWorkspace {
        output: OutputId(output.to_owned()),
        workspace: crate::directional::WorkspaceId(workspace.to_owned()),
    }
}

fn run_click_batched(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
    queued: &[crate::world_report::BatchedCommand],
) -> (WorldReplyV4, Vec<crate::world_report::BatchDisposition>) {
    match engine.handle_report_v4_batched(report, &test_issue(report), queued) {
        (crate::world_run_v4::V4RunOutcome::Accepted(reply), settlements) => (reply, settlements),
        (other, _) => panic!("expected accepted batch, got {other:?}"),
    }
}

#[test]
fn workspace_click_repeat_select_keeps_live_pending_request() {
    // A select returns out-b to its workspace and mints an explicit
    // request for win-b2; the host has not reported win-b2 focused yet
    // when the same shown workspace is selected again. The repeat must
    // republish the retained request unchanged, never mint a second one.
    let (mut engine, _current_a, current_b, ring_b) = click_boot();
    let empty_b = ring_b
        .iter()
        .find(|id| **id != current_b)
        .expect("empty spare on out-b")
        .clone();
    accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            click_windows(),
            "win-a",
            Some(11),
            Some(click_select("out-b", &empty_b)),
        ),
    );
    let issued = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            click_windows(),
            "win-a",
            Some(12),
            Some(click_select("out-b", &current_b)),
        ),
    )
    .focus_request
    .expect("return mints the remembered-focus request");
    assert_eq!(
        issued
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b2"
    );
    assert_eq!(issued.cmd_seq, Some(12));
    let repeat = accepted(
        &mut engine,
        &report(
            6,
            two_screens(),
            click_windows(),
            "win-a",
            Some(13),
            Some(click_select("out-b", &current_b)),
        ),
    );
    assert_eq!(
        repeat.focus_request,
        Some(issued),
        "redundant select republishes the retained request, never a new one"
    );
}

#[test]
fn workspace_click_repeat_in_same_batch_keeps_first_request() {
    // The first select in the batch makes the focus decision (win-b2);
    // the second select of the same shown workspace in the same batch
    // must not mint a second request over it.
    let (mut engine, _current_a, current_b, _ring_b) = click_boot();
    let (reply, settlements) = run_click_batched(
        &mut engine,
        &report(
            4,
            two_screens(),
            click_windows(),
            "win-a",
            Some(20),
            Some(click_select("out-b", &current_b)),
        ),
        &[crate::world_report::BatchedCommand::new(
            21,
            click_select("out-b", &current_b),
        )],
    );
    assert!(
        settlements
            .iter()
            .all(|entry| !matches!(entry.disposition, CommandDisposition::Refused(_))),
        "both selects settle: {settlements:?}"
    );
    let request = reply.focus_request.expect("first select request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b2"
    );
    assert_eq!(
        request.cmd_seq,
        Some(20),
        "the repeat select mints no second request"
    );
}

#[test]
fn workspace_click_pending_for_other_display_does_not_block() {
    // A live pending request for win-a (out-a) must not make a select
    // of out-b's shown workspace a no-op, even though the observed
    // foreground still names out-b's window.
    let (mut engine, _current_a, current_b, _ring_b) = click_boot();
    let pending_a = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            click_windows(),
            "win-b2",
            Some(11),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
            }),
        ),
    )
    .focus_request
    .expect("focus win-a mints a pending request");
    assert_eq!(
        pending_a
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    let reply = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            click_windows(),
            "win-b2",
            Some(12),
            Some(click_select("out-b", &current_b)),
        ),
    );
    let request = reply
        .focus_request
        .expect("out-b select mints its own request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b2"
    );
    assert_eq!(request.cmd_seq, Some(12));
    assert_ne!(request.id, pending_a.id);
}

#[test]
fn batched_focus_to_other_display_then_click_this_display_takes_effect() {
    // An earlier command in the same batch moves core focus to out-a;
    // the later select of out-b's shown workspace must still take
    // effect instead of trusting the batch's stale observed foreground.
    let (mut engine, _current_a, current_b, _ring_b) = click_boot();
    let (reply, settlements) = run_click_batched(
        &mut engine,
        &report(
            4,
            two_screens(),
            click_windows(),
            "win-b2",
            Some(20),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
            }),
        ),
        &[crate::world_report::BatchedCommand::new(
            21,
            click_select("out-b", &current_b),
        )],
    );
    assert!(
        settlements
            .iter()
            .all(|entry| !matches!(entry.disposition, CommandDisposition::Refused(_))),
        "both commands settle: {settlements:?}"
    );
    let request = reply.focus_request.expect("later select request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b2"
    );
    assert_eq!(request.cmd_seq, Some(21));
}

#[test]
fn workspace_click_after_refused_pending_mints_new_request() {
    // A terminally refused pending request is gone: a later select of
    // the same shown workspace mints a fresh request for the same
    // remembered window instead of treating the refusal as live focus.
    let (mut engine, _current_a, current_b, _ring_b) = click_boot();
    let issued = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            click_windows(),
            "win-a",
            Some(11),
            Some(click_select("out-b", &current_b)),
        ),
    )
    .focus_request
    .expect("first select request");
    assert_eq!(
        issued
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b2"
    );
    let mut refused = report(
        5,
        two_screens(),
        click_windows(),
        "win-a",
        Some(12),
        Some(click_select("out-b", &current_b)),
    );
    refused.focus_feedback = vec![crate::world_report::FocusFeedback {
        id: issued.id.clone(),
        target: issued.target.feedback_target(),
        revision: issued.issued_revision,
        disposition: crate::world_report::FocusDisposition::NotCalled {
            reason: crate::world_report::FocusNoCallReason::ScopeHeld,
        },
        pre: None,
        post: None,
        foreground_proven: false,
        arrival: Vec::new(),
        attempt_ms: 0,
    }];
    let reply = accepted(&mut engine, &refused);
    let request = reply
        .focus_request
        .expect("select after refusal mints anew");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b2"
    );
    assert_eq!(request.cmd_seq, Some(12));
    assert_ne!(request.id, issued.id);
}

#[test]
fn workspace_click_after_pending_target_minimised_focuses_fallback() {
    // The pending target is minimised by the next report, which also
    // carries the click. The dead request must not swallow that
    // first click: the click itself focuses the eligible fallback
    // remembered candidate (win-b1).
    let (mut engine, _current_a, current_b, _ring_b) = click_boot();
    let issued = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            click_windows(),
            "win-a",
            Some(11),
            Some(click_select("out-b", &current_b)),
        ),
    )
    .focus_request
    .expect("first select request");
    assert_eq!(
        issued
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b2"
    );
    let mut windows = click_windows();
    for row in &mut windows {
        if row.window.0 == "win-b2" {
            row.minimized = Some(true);
        }
    }
    let reply = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            windows.clone(),
            "win-a",
            Some(12),
            Some(click_select("out-b", &current_b)),
        ),
    );
    let request = reply
        .focus_request
        .expect("first click after minimising mints the fallback");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b1"
    );
    assert_eq!(request.cmd_seq, Some(12));
    assert_ne!(request.id, issued.id);
}

fn native_moved_windows(win_a: &str, win_a2: &str, win_b1: &str, win_b2: &str) -> Vec<WindowFact> {
    vec![
        fact("win-a", win_a, 0),
        fact("win-a2", win_a2, 100),
        fact("win-b1", win_b1, 800),
        fact("win-b2", win_b2, 900),
    ]
}

#[test]
fn workspace_click_after_native_move_away_from_clicked_display_takes_effect() {
    // Report 5 natively moves the focused win-a to out-b and carries
    // a click on out-a's shown workspace. Membership still holds the
    // previous report's out-a home (reconcile runs at finish), but
    // the fact/homing already place win-a on out-b, so the click must
    // take effect on win-a2, the window left on out-a.
    let (mut engine, current_a, _current_b, _spare_a, _spare_b) = click_boot_with_spares();
    let reply = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            native_moved_windows("out-b", "out-a", "out-b", "out-b"),
            "win-a",
            Some(20),
            Some(click_select("out-a", &current_a)),
        ),
    );
    let request = reply.focus_request.expect("click takes effect");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a2"
    );
    assert_eq!(request.cmd_seq, Some(20));
}

#[test]
fn workspace_click_after_native_move_onto_clicked_display_is_noop() {
    // Same native move, but the click is on out-b, the display the
    // focused win-a now sits on: a no-op that mints nothing and
    // leaves the active display (out-a) untouched.
    let (mut engine, _current_a, current_b, _spare_a, _spare_b) = click_boot_with_spares();
    let reply = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            native_moved_windows("out-b", "out-a", "out-b", "out-b"),
            "win-a",
            Some(20),
            Some(click_select("out-b", &current_b)),
        ),
    );
    assert!(
        reply.focus_request.as_ref().is_none_or(|request| {
            request
                .target
                .window_id()
                .expect("window focus target")
                .0
                .clone()
                != "win-b2"
                && request.cause != crate::world_report::FocusRequestCause::ExplicitCommand
        }),
        "click mints no explicit focus to the remembered window: {:?}",
        reply.focus_request
    );
    assert_eq!(
        engine.world.focus.fresh_focus.last_output,
        Some(OutputId("out-a".to_owned()))
    );
}

#[test]
fn workspace_click_remembered_window_natively_moved_onto_target_is_eligible() {
    // win-a2 natively moved onto out-b's shown workspace (now its
    // sole window there) in this report while both remembered
    // windows natively moved to out-a. Retained layout leaves still
    // name the departed windows and membership still holds win-a2's
    // old out-a home (reconcile runs at finish); the lookup must
    // still surface win-a2 for the target from this report's staged
    // placement instead of dropping it or naming a departed window.
    // An explicit Focus(win-a) first in the batch pins the subject
    // on out-a so the click reaches the remembered lookup.
    let (mut engine, _current_a, current_b, _spare_a, _spare_b) = click_boot_with_spares();
    let (reply, settlements) = run_click_batched(
        &mut engine,
        &report(
            5,
            two_screens(),
            native_moved_windows("out-a", "out-b", "out-a", "out-a"),
            "win-a",
            Some(20),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
            }),
        ),
        &[crate::world_report::BatchedCommand::new(
            21,
            click_select("out-b", &current_b),
        )],
    );
    assert!(
        settlements
            .iter()
            .all(|entry| !matches!(entry.disposition, CommandDisposition::Refused(_))),
        "both commands settle: {settlements:?}"
    );
    let request = reply.focus_request.expect("moved-in window is eligible");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a2"
    );
    assert_eq!(request.cmd_seq, Some(21));
}

#[test]
fn click_on_sticky_only_display_does_not_focus_the_sticky() {
    // Workspace active-window memory: remembered target first, then
    // the tiled fallback. A sticky window with no remembered slot and
    // no tiled fallback must not be named by a click on its display;
    // the click only makes out-b the active display.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut sticky = fact("win-s", "out-b", 800);
    sticky.sticky = Some(true);
    let windows = || vec![fact("win-a", "out-a", 0), sticky.clone()];
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let current_b = click_view(&first, "out-b").expect("view b");
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(20),
            Some(click_select("out-b", &current_b)),
        ),
    );
    assert_eq!(
        reply.focus_request, None,
        "click must not focus an unremembered sticky"
    );
    assert_eq!(
        engine.world.focus.fresh_focus.last_output,
        Some(OutputId("out-b".to_owned())),
        "out-b becomes the active display"
    );
}

#[test]
fn click_on_unremembered_floating_only_display_does_not_focus_it() {
    // Same rule for an unremembered float: the tiled fallback skips
    // floating rows, so a click on a display whose shown workspace
    // holds only an unremembered float focuses nothing. The float is
    // produced by a production report here: fixed-size hints admit it
    // as an automatic float with no remembered tile slot.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut fixed = fact("win-f", "out-b", 800);
    fixed.hints = Some(WindowSizeHints {
        min_w: Some(640),
        min_h: Some(480),
        max_w: Some(640),
        max_h: Some(480),
    });
    let windows = || vec![fact("win-a", "out-a", 0), fixed.clone()];
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), windows(), "win-a", None, None),
    );
    let current_b = click_view(&first, "out-b").expect("view b");
    assert!(
        engine
            .world
            .settlement
            .retained_floats
            .iter()
            .all(|row| row.window.0 != "win-f"),
        "setup: the fixed-size float arrives without a retained float write"
    );
    let reply = accepted(
        &mut engine,
        &report(
            2,
            two_screens(),
            windows(),
            "win-a",
            Some(20),
            Some(click_select("out-b", &current_b)),
        ),
    );
    assert_eq!(
        reply.focus_request, None,
        "click must not focus an unremembered float"
    );
    assert_eq!(
        engine.world.focus.fresh_focus.last_output,
        Some(OutputId("out-b".to_owned())),
        "out-b becomes the active display"
    );
}

#[test]
fn pending_target_native_move_same_display_retires_and_click_takes_effect() {
    // Report 4 clicks out-b and freezes an explicit pending for
    // win-b2 on (out-b, current_b). Report 5 natively moves win-b2
    // to out-b's other workspace and clicks (out-b, current_b)
    // again, where win-b1 remains: the dead request must retire on
    // this report (staged homing proves the target left its frozen
    // scope) and the click must focus win-b1 at once instead of
    // being swallowed by the stale request.
    let (mut engine, _current_a, current_b, _ring_b) = click_boot_host_owned();
    let _ = accepted(
        &mut engine,
        &host_report(
            4,
            "win-a",
            Some(20),
            Some(click_select("out-b", &current_b)),
        ),
    );
    let pending = engine
        .world
        .focus
        .pending_focus
        .clone()
        .expect("click mints the win-b2 pending");
    assert_eq!(pending.window_id().expect("window target").0, "win-b2");
    assert_eq!(pending.output.0, "out-b");
    assert_eq!(pending.workspace, current_b);

    let mut moved = host_report(
        5,
        "win-a",
        Some(21),
        Some(click_select("out-b", &current_b)),
    );
    moved.windows = vec![
        host_fact_for("win-a", "out-a", "native-a1", 0),
        host_fact_for("win-b1", "out-b", "native-b1", 800),
        host_fact_for("win-b2", "out-b", "native-b2", 900),
    ];
    let reply = accepted(&mut engine, &moved);
    let request = reply
        .focus_request
        .expect("click takes effect on the same report");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b1"
    );
    assert_eq!(request.cmd_seq, Some(21));
}

#[test]
fn in_flight_migration_member_held_at_source_keeps_pending() {
    // The pending target is a member of an in-flight migration whose
    // target is the pending scope: logical homing deliberately holds
    // the unarrived member at the flight source, so staged homing
    // disagrees with the frozen scope while membership (committed at
    // the migration) names it. That request is live and must survive.
    // The freeze is minted by a production Focus while the member
    // fact is absent (an incomplete-inventory report): homing is
    // unobserved then, so the freeze scopes at the committed target
    // home.
    let (mut engine, _current_a, current_b, _ring_b) = click_boot_host_owned();
    // Migrate out-b's workspace to out-a: win-b2 rides the in-flight
    // migration (membership commits to out-a at acceptance) while
    // logical homing holds it at the flight source (out-b) until the
    // host proves arrival.
    let _ = accepted(
        &mut engine,
        &host_report(
            4,
            "win-a",
            Some(20),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-b".to_owned()),
                target_output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(current_b.clone()),
            }),
        ),
    );
    let mut absent = host_report(5, "win-a", Some(21), Some(focus_window_cmd("win-b2")));
    absent.inventory_complete = false;
    absent.windows = vec![
        host_fact_for("win-a", "out-a", "native-a1", 0),
        host_fact_for("win-b1", "out-b", "native-b1", 800),
    ];
    let frozen = accepted(&mut engine, &absent);
    let pending = engine
        .world
        .focus
        .pending_focus
        .clone()
        .expect("focus freezes at the committed migration target");
    assert_eq!(pending.window_id().expect("window target").0, "win-b2");
    assert_eq!(pending.output.0, "out-a");
    assert_eq!(pending.workspace, current_b);
    assert_eq!(
        frozen.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-b2")
    );
    // Calm report: win-b2's fact still sits on out-b, so logical
    // homing holds it at the flight source while membership names
    // the flight target (the pending scope).
    let reply = accepted(&mut engine, &host_report(6, "win-a", None, None));
    assert_eq!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .map(|pending| pending.window_id().expect("window target").0.as_str()),
        Some("win-b2"),
        "in-flight migration member held at source keeps its pending request"
    );
    assert_eq!(
        reply.focus_request.as_ref().map(|request| request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-b2"),
        "the live request is re-emitted"
    );
}

fn focus_window_cmd(win: &str) -> WorldCommand {
    WorldCommand::Focus {
        window: crate::directional::WindowSubject::Window(WindowId(win.to_owned())),
    }
}

fn host3_report(
    seq: u64,
    focused: &str,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
) -> WorldReportV4 {
    let mut r = report(
        seq,
        two_screens(),
        vec![
            host_fact_for("win-a", "out-a", "native-a1", 0),
            host_fact_for("win-b1", "out-b", "native-b1", 800),
            host_fact_for("win-b2", "out-b", "native-b1", 900),
        ],
        focused,
        command_seq,
        command,
    );
    r.native = vec![
        host_native_obs(
            "out-a",
            &["native-a1", "native-a2", "native-a3"],
            "native-a1",
        ),
        host_native_obs(
            "out-b",
            &["native-b1", "native-b2", "native-b3"],
            "native-b1",
        ),
    ];
    r
}

fn third_place_windows() -> Vec<WindowFact> {
    vec![
        host_fact_for("win-a", "out-a", "native-a1", 0),
        host_fact_for("win-b1", "out-b", "native-b1", 800),
        host_fact_for("win-b2", "out-b", "native-b2", 900),
    ]
}

fn assert_pending_retired(engine: &WorldEngine, reply: &WorldReplyV4, message: &str) {
    assert_eq!(engine.world.focus.pending_focus, None, "{message}");
    assert_eq!(reply.focus_request, None, "no dead focus is published");
}

fn native_attempt(
    op: &str,
    window: &str,
    target_output: &str,
    target_workspace: &str,
    disposition: crate::world_report::FrameSetter,
) -> crate::world_report::MemberAttempt {
    crate::world_report::MemberAttempt {
        operation_id: op.to_owned(),
        window: WindowId(window.to_owned()),
        target_output: OutputId(target_output.to_owned()),
        target_workspace: target_workspace.to_owned(),
        disposition: disposition.into(),
        pre: Some(crate::world_report::WorkspaceRef::Native {
            output: OutputId("out-b".to_owned()),
            workspace: crate::ids::NativeWorkspaceId::parse("native-b1").expect("native id"),
        }),
        post: Some(crate::world_report::WorkspaceRef::Native {
            output: OutputId("out-b".to_owned()),
            workspace: crate::ids::NativeWorkspaceId::parse("native-b1").expect("native id"),
        }),
        attempt_ms: 3,
    }
}

// Shared migration prelude: migrate out-b's current workspace to
// out-a, freeze an explicit Focus for win-b2 while its fact is
// absent on an incomplete report (scopes at the committed target),
// then prove the calm keep at the flight source. Returns the engine
// ready for the third-place leg at seq 7.
fn migration_flight_prelude() -> (WorldEngine, String) {
    let (mut engine, _current_a, current_b, _ring_b) = click_boot_host_owned();
    let _ = accepted(
        &mut engine,
        &host_report(
            4,
            "win-a",
            Some(20),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-b".to_owned()),
                target_output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(current_b.clone()),
            }),
        ),
    );
    let mut absent = host_report(5, "win-a", Some(21), Some(focus_window_cmd("win-b2")));
    absent.inventory_complete = false;
    absent.windows = vec![
        host_fact_for("win-a", "out-a", "native-a1", 0),
        host_fact_for("win-b1", "out-b", "native-b1", 800),
    ];
    let frozen = accepted(&mut engine, &absent);
    let pending = engine
        .world
        .focus
        .pending_focus
        .clone()
        .expect("focus freezes at the committed migration target");
    assert_eq!(pending.window_id().expect("window target").0, "win-b2");
    assert_eq!(pending.output.0, "out-a");
    assert_eq!(pending.workspace, current_b);
    assert_eq!(
        frozen.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-b2"),
        "setup: the freeze publishes the live request"
    );
    let calm = accepted(&mut engine, &host_report(6, "win-a", None, None));
    assert_eq!(
        calm.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-b2"),
        "setup: the live in-flight request is kept at the source"
    );
    (engine, current_b)
}

// Shared send-follow prelude: boot the three-native host, send
// win-b2 follow to its spare workspace, then prove the calm keep.
// Returns the engine and the destination workspace.
fn send_follow_prelude() -> (WorldEngine, String) {
    let mut engine = WorldEngine::new_test_host_owned("gen-1", "adapter-1").expect("generation");
    let first = accepted(&mut engine, &host3_report(1, "win-a", None, None));
    let current_b = click_view(&first, "out-b").expect("view b");
    let ring_b: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-b")
        .map(|row| row.id.clone())
        .collect();
    let dest_b = ring_b
        .iter()
        .find(|w| **w != current_b)
        .expect("dest")
        .clone();
    accepted(&mut engine, &host3_report(2, "win-b2", None, None));
    accepted(&mut engine, &host3_report(3, "win-a", None, None));
    let sent = accepted(
        &mut engine,
        &host3_report(
            4,
            "win-b2",
            Some(30),
            Some(WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId("win-b2".to_owned())),
                target_output: OutputId("out-b".to_owned()),
                target_workspace: crate::directional::WorkspaceId(dest_b.clone()),
                follow: true,
            }),
        ),
    );
    let pending = engine
        .world
        .focus
        .pending_focus
        .clone()
        .expect("send-follow freezes the mover pending");
    assert_eq!(pending.window_id().expect("window target").0, "win-b2");
    assert_eq!(pending.output.0, "out-b");
    assert_eq!(pending.workspace, dest_b);
    assert_eq!(
        sent.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-b2"),
        "setup: send-follow freezes the mover pending"
    );
    let calm = accepted(&mut engine, &host3_report(5, "win-b2", None, None));
    assert_eq!(
        calm.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-b2"),
        "setup: the live in-flight request is kept at the source"
    );
    (engine, dest_b)
}

// A migration member that natively sits at a third place while the
// unheld migration flight is still retained: the frozen request is
// dead and must retire without publishing again.
#[test]
fn migration_member_native_third_place_retires_pending() {
    let (mut engine, _current_b) = migration_flight_prelude();
    let mut third = host_report(7, "win-a", None, None);
    third.windows = third_place_windows();
    let reply = accepted(&mut engine, &third);
    assert!(
        engine.world.settlement.retained.iter().any(|flight| {
            matches!(
                &flight.target.kind,
                crate::world_report::TransferKind::Migration
            ) && flight.members.iter().any(|member| member.0 == "win-b2")
        }),
        "setup: the unheld migration flight is still retained at the third place"
    );
    assert_pending_retired(
        &engine,
        &reply,
        "third-place native move retires the frozen request",
    );
}

// A same-output send-follow mover that natively sits at a third
// workspace while its window flight is still retained: the frozen
// request is dead and must retire without publishing again.
#[test]
fn send_follow_mover_native_third_workspace_retires_pending() {
    let (mut engine, _dest_b) = send_follow_prelude();
    let mut third = host3_report(6, "win-b2", None, None);
    third.windows = third_place_windows();
    let reply = accepted(&mut engine, &third);
    assert!(
        engine.world.settlement.retained.iter().any(|flight| {
            matches!(
                &flight.target.kind,
                crate::world_report::TransferKind::Window(subject)
                    if subject.0 == "win-b2"
            )
        }),
        "setup: the same-output window flight is still retained at the third place"
    );
    assert_pending_retired(
        &engine,
        &reply,
        "third-place native move retires the send-follow pending",
    );
}

// A refusal-held migration member that natively sits at a third
// place: the terminal refusal lane keeps the flight held with the
// member outstanding, so the frozen request is dead and must retire
// without publishing again.
#[test]
fn held_migration_member_native_third_place_retires_pending() {
    let (mut engine, current_b) = migration_flight_prelude();
    // A called refusal with an unchanged readable source preimage for
    // every member latches the terminal refusal outcome. The same
    // report then proves win-b2 at a third place: the terminal lane
    // holds the flight with the member outstanding (gap) instead of
    // rolling back.
    let mut third = host_report(7, "win-a", None, None);
    third.member_attempts = vec![
        native_attempt(
            "op-20",
            "win-b1",
            "out-a",
            &current_b,
            crate::world_report::FrameSetter::Refused,
        ),
        native_attempt(
            "op-20",
            "win-b2",
            "out-a",
            &current_b,
            crate::world_report::FrameSetter::Refused,
        ),
    ];
    third.windows = third_place_windows();
    let reply = accepted(&mut engine, &third);
    assert!(
        engine.world.settlement.retained.iter().any(|flight| {
            flight.target.held
                && matches!(
                    &flight.target.kind,
                    crate::world_report::TransferKind::Migration
                )
                && flight.members.iter().any(|member| member.0 == "win-b2")
        }),
        "setup: the refusal holds the migration flight with the member at the third place: retained {:?}",
        engine
            .world
            .settlement
            .retained
            .iter()
            .map(|flight| (flight.target.operation_id.clone(), flight.target.held))
            .collect::<Vec<_>>()
    );
    assert_pending_retired(
        &engine,
        &reply,
        "third-place native move retires the held-flight pending",
    );
}

// A held same-output send-follow mover that natively sits at a
// third workspace: an ambiguous member receipt latches the window
// flight held, and the frozen request is dead and must retire
// without publishing again.
#[test]
fn held_send_follow_mover_native_third_workspace_retires_pending() {
    let (mut engine, dest_b) = send_follow_prelude();
    // An ambiguous (throwing) membership receipt with no arrival
    // proof latches the flight held without re-actuation. The same
    // report then proves the mover at a third workspace: the held
    // flight keeps its correlation (only the predecessor-overflowed
    // lane keeps it into a later report) instead of adopting the
    // external home.
    let mut third = host3_report(6, "win-b2", None, None);
    third.member_attempts = vec![native_attempt(
        "op-30",
        "win-b2",
        "out-b",
        &dest_b,
        crate::world_report::FrameSetter::Threw,
    )];
    third.windows = third_place_windows();
    let reply = accepted(&mut engine, &third);
    assert!(
        engine.world.settlement.retained.iter().any(|flight| {
            flight.target.held
                && matches!(
                    &flight.target.kind,
                    crate::world_report::TransferKind::Window(subject)
                        if subject.0 == "win-b2"
                )
        }),
        "setup: the thrown receipt holds the window flight with the mover at the third place: retained {:?}",
        engine
            .world
            .settlement
            .retained
            .iter()
            .map(|flight| (flight.target.operation_id.clone(), flight.target.held))
            .collect::<Vec<_>>()
    );
    assert_pending_retired(
        &engine,
        &reply,
        "third-place native move retires the held-flight pending",
    );
}

// Held-source displacement does not rescue a third place: the
// source output is held (present in `held_screens`, absent from
// `screens`) while the member is readable at a third workspace on
// the live target output. Settlement still holds the flight (the
// held source fails `screen_complete`), but the shield's
// displacement exemption requires the source absent from both
// lanes, so the dead request retires.
#[test]
fn held_source_third_place_on_target_output_retires_pending() {
    let (mut engine, _current_b) = migration_flight_prelude();
    let mut third = host_report(7, "win-a", None, None);
    third.screens = vec![screen("out-a", 0)];
    third.native = vec![host_native_obs(
        "out-a",
        &["native-a1", "native-a2"],
        "native-a1",
    )];
    third.held_screens = vec![crate::world_report::HeldScreenRow {
        output: OutputId("out-b".to_owned()),
        ordinal: 1,
        diagnostic: crate::world_report::RowDiagnostic {
            scope: crate::world_report::AuthorityScope::Output(OutputId("out-b".to_owned())),
            row: crate::world_report::RowDiagnosticLane::Screen,
            id: Some("out-b".to_owned()),
            kind: crate::world_report::RowDiagnosticKind::Unreadable,
        },
    }];
    third.windows = vec![
        host_fact_for("win-a", "out-a", "native-a1", 0),
        host_fact_for("win-b1", "out-a", "native-a1", 800),
        host_fact_for("win-b2", "out-a", "native-a1", 900),
    ];
    let reply = accepted(&mut engine, &third);
    assert!(
        engine
            .world
            .staged
            .held_screens
            .iter()
            .any(|held| held.output.0 == "out-b"),
        "setup: the source output is held, not absent"
    );
    assert!(
        engine.world.settlement.retained.iter().any(|flight| {
            matches!(
                &flight.target.kind,
                crate::world_report::TransferKind::Migration
            ) && flight.members.iter().any(|member| member.0 == "win-b2")
        }),
        "setup: the held source keeps the migration flight through the third place"
    );
    assert_pending_retired(
        &engine,
        &reply,
        "readable third place retires even while the flight source is held",
    );
}

// Legacy inverse: even without the level-triggered visibility
// capability, the disconnected-source shield does not cover a
// held flight whose member is readable at a third place: the
// refused flight can never complete to the frozen scope, so the
// pick retires.
#[test]
fn legacy_disconnected_source_held_member_third_place_retires_pending() {
    let (mut engine, current_b) = migration_flight_prelude();
    let mut third = host_report(7, "win-a", None, None);
    third.member_attempts = vec![
        native_attempt(
            "op-20",
            "win-b1",
            "out-a",
            &current_b,
            crate::world_report::FrameSetter::Refused,
        ),
        native_attempt(
            "op-20",
            "win-b2",
            "out-a",
            &current_b,
            crate::world_report::FrameSetter::Refused,
        ),
    ];
    third.screens = vec![screen("out-a", 0)];
    third.native = vec![host_native_obs(
        "out-a",
        &["native-a1", "native-a2"],
        "native-a1",
    )];
    third.windows = vec![
        host_fact_for("win-a", "out-a", "native-a1", 0),
        host_fact_for("win-b1", "out-a", "native-a1", 800),
        host_fact_for("win-b2", "out-a", "native-a1", 900),
    ];
    let reply = accepted(&mut engine, &third);
    assert!(
        !engine
            .world
            .staged
            .screens
            .iter()
            .any(|s| s.output.0 == "out-b")
            && !engine
                .world
                .staged
                .held_screens
                .iter()
                .any(|held| held.output.0 == "out-b"),
        "setup: the source output is disconnected, absent from both lanes"
    );
    assert!(
        engine
            .world
            .staged
            .homing
            .get(&WindowId("win-b2".to_owned()))
            .is_some_and(|home| home.output.0 == "out-a" && home.workspace.0 != current_b),
        "setup: the member's effective home is a third place on the target output: {:?}",
        engine
            .world
            .staged
            .homing
            .get(&WindowId("win-b2".to_owned()))
    );
    assert!(
        engine.world.settlement.retained.iter().any(|flight| {
            flight.target.held
                && matches!(
                    &flight.target.kind,
                    crate::world_report::TransferKind::Migration
                )
                && flight.members.iter().any(|member| member.0 == "win-b2")
        }),
        "setup: the refusal holds the migration flight: retained {:?}",
        engine
            .world
            .settlement
            .retained
            .iter()
            .map(|flight| (flight.target.operation_id.clone(), flight.target.held))
            .collect::<Vec<_>>()
    );
    assert_pending_retired(
        &engine,
        &reply,
        "legacy host: readable third place retires the held-flight pending",
    );
}

// Unheld control for the disconnected-source shield: same readable
// third place and disconnected source, but no refusal receipts, so
// the migration flight stays unheld and the shield still keeps the
// displaced pick (the member may yet arrive at the frozen scope).
#[test]
fn legacy_disconnected_source_unheld_member_third_place_keeps_pending() {
    let (mut engine, current_b) = migration_flight_prelude();
    let mut third = host_report(7, "win-a", None, None);
    third.screens = vec![screen("out-a", 0)];
    third.native = vec![host_native_obs(
        "out-a",
        &["native-a1", "native-a2"],
        "native-a1",
    )];
    third.windows = vec![
        host_fact_for("win-a", "out-a", "native-a1", 0),
        host_fact_for("win-b1", "out-a", "native-a1", 800),
        host_fact_for("win-b2", "out-a", "native-a1", 900),
    ];
    let reply = accepted(&mut engine, &third);
    assert!(
        !engine
            .world
            .staged
            .screens
            .iter()
            .any(|s| s.output.0 == "out-b")
            && !engine
                .world
                .staged
                .held_screens
                .iter()
                .any(|held| held.output.0 == "out-b"),
        "setup: the source output is disconnected, absent from both lanes"
    );
    assert!(
        engine
            .world
            .staged
            .homing
            .get(&WindowId("win-b2".to_owned()))
            .is_some_and(|home| home.output.0 == "out-a" && home.workspace.0 != current_b),
        "setup: the member's effective home is a third place on the target output: {:?}",
        engine
            .world
            .staged
            .homing
            .get(&WindowId("win-b2".to_owned()))
    );
    assert!(
        engine.world.settlement.retained.iter().any(|flight| {
            !flight.target.held
                && matches!(
                    &flight.target.kind,
                    crate::world_report::TransferKind::Migration
                )
                && flight.members.iter().any(|member| member.0 == "win-b2")
        }),
        "setup: no refusal receipt, so the migration flight stays unheld: retained {:?}",
        engine
            .world
            .settlement
            .retained
            .iter()
            .map(|flight| (flight.target.operation_id.clone(), flight.target.held))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .and_then(|p| p.window_id())
            .map(|window| window.0.as_str()),
        Some("win-b2"),
        "legacy host: the displacement shield keeps the unheld-flight request"
    );
    assert_eq!(
        reply.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-b2"),
        "legacy host: the kept request is published"
    );
}

// Legacy-host send-with-follow inverse: the mover is observed
// natively focused, then sent follow to another output's current
// view, freezing the pending at that scope. The source output
// is then unplugged (absent from shown and held screens) and the
// transfer is refused, while the mover is readable at a third
// place - neither the flight source nor the frozen target - and
// still natively focused. Even without level-triggered visibility
// the held window flight gets no displacement shelter there: the
// pending retires unpublished, the logical cursor stays on the
// mover, and a later observed focus change pulls nothing back.
#[test]
fn legacy_disconnected_source_held_send_follow_third_place_retires_pending() {
    let mut engine = WorldEngine::new_test_host_owned("gen-1", "adapter-1").expect("generation");
    assert!(
        !engine.connection.level_triggered_visibility(),
        "setup: legacy host without level-triggered visibility"
    );
    let first = accepted(&mut engine, &host3_report(1, "win-a", None, None));
    let current_a = click_view(&first, "out-a").expect("view a");
    let current_b = click_view(&first, "out-b").expect("view b");
    let dest_a = current_a.clone();
    // The mover is observed natively focused before the send.
    accepted(&mut engine, &host3_report(2, "win-b2", None, None));
    accepted(&mut engine, &host3_report(3, "win-a", None, None));
    let sent = accepted(
        &mut engine,
        &host3_report(
            4,
            "win-b2",
            Some(30),
            Some(WorldCommand::SendDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-b2".to_owned())),
                direction: crate::directional::Direction::Left,
                follow: true,
            }),
        ),
    );
    let pending = engine
        .world
        .focus
        .pending_focus
        .clone()
        .expect("cross-output send-follow freezes the mover pending");
    assert_eq!(pending.window_id().expect("window target").0, "win-b2");
    assert_eq!(pending.output.0, "out-a");
    assert_eq!(pending.workspace, dest_a);
    assert_eq!(
        sent.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-b2"),
        "setup: send-follow publishes the mover request"
    );
    let calm = accepted(&mut engine, &host3_report(5, "win-b2", None, None));
    assert_eq!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .and_then(|p| p.window_id())
            .map(|window| window.0.as_str()),
        Some("win-b2"),
        "setup: the live in-flight request is kept at the source"
    );
    assert_eq!(
        calm.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-b2"),
        "setup: the live in-flight request is kept at the source"
    );

    // Unplug the source, refuse the transfer with an unchanged
    // source preimage, and read the mover at a third place (a hidden
    // workspace on out-a) while it remains natively focused.
    let mut third = host3_report(6, "win-b2", None, None);
    third.screens = vec![screen("out-a", 0)];
    third.native = vec![host_native_obs(
        "out-a",
        &["native-a1", "native-a2", "native-a3"],
        "native-a1",
    )];
    third.member_attempts = vec![native_attempt(
        "op-30",
        "win-b2",
        "out-a",
        &dest_a,
        crate::world_report::FrameSetter::Refused,
    )];
    third.windows = vec![
        host_fact_for("win-a", "out-a", "native-a1", 0),
        host_fact_for("win-b1", "out-a", "native-a1", 800),
        host_fact_for("win-b2", "out-a", "native-a2", 900),
    ];
    let reply = accepted(&mut engine, &third);
    assert!(
        !engine
            .world
            .staged
            .screens
            .iter()
            .any(|s| s.output.0 == "out-b")
            && !engine
                .world
                .staged
                .held_screens
                .iter()
                .any(|held| held.output.0 == "out-b"),
        "setup: the source output is disconnected, absent from both lanes"
    );
    assert!(
        engine.world.settlement.retained.iter().any(|flight| {
            flight.target.held
                && matches!(
                    &flight.target.kind,
                    crate::world_report::TransferKind::Window(subject)
                        if subject.0 == "win-b2"
                )
        }),
        "setup: the refusal holds the window flight: retained {:?}",
        engine
            .world
            .settlement
            .retained
            .iter()
            .map(|flight| (flight.target.operation_id.clone(), flight.target.held))
            .collect::<Vec<_>>()
    );
    assert!(
        engine
            .world
            .staged
            .homing
            .get(&WindowId("win-b2".to_owned()))
            .is_some_and(|home| {
                home.output.0 == "out-a"
                    && home.workspace.0 != dest_a
                    && !(home.output.0 == "out-b" && home.workspace.0 == current_b)
            }),
        "setup: the mover's home is a third place, neither source nor frozen target: {:?}",
        engine
            .world
            .staged
            .homing
            .get(&WindowId("win-b2".to_owned()))
    );
    assert_pending_retired(
        &engine,
        &reply,
        "legacy host: held send-follow mover at a third place retires the pending",
    );
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("win-b2".to_owned())),
        "legacy host: the logical cursor names the still-focused mover"
    );

    // The next calm report at the same third place publishes no
    // other focus request and keeps the cursor on the mover.
    let mut calm_third = host3_report(7, "win-b2", None, None);
    calm_third.screens = vec![screen("out-a", 0)];
    calm_third.native = vec![host_native_obs(
        "out-a",
        &["native-a1", "native-a2", "native-a3"],
        "native-a1",
    )];
    calm_third.windows = third.windows.clone();
    let calm_reply = accepted(&mut engine, &calm_third);
    assert_eq!(
        calm_reply.focus_request, None,
        "no pull-back on the calm report"
    );
    assert_eq!(engine.world.focus.pending_focus, None);
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("win-b2".to_owned())),
        "legacy host: the logical cursor still names the mover"
    );

    // Observed focus moving to another window is accepted as-is:
    // nothing pulls focus back to the mover.
    let mut moved = host3_report(8, "win-a", None, None);
    moved.screens = vec![screen("out-a", 0)];
    moved.native = vec![host_native_obs(
        "out-a",
        &["native-a1", "native-a2", "native-a3"],
        "native-a1",
    )];
    moved.windows = third.windows.clone();
    let moved_reply = accepted(&mut engine, &moved);
    assert_eq!(moved_reply.focus_request, None, "no pull-back to the mover");
    assert_eq!(engine.world.focus.pending_focus, None);
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("win-a".to_owned())),
        "legacy host: the logical cursor follows the new observed focus"
    );
}

// Sticky mid-flight discriminator: a send-follow mover becomes
// sticky while its window flight is retained and its fact reports
// a third workspace. Sticky is output-local visibility (D7:
// sticky windows belong to the output, never a workspace member),
// but mid-flight there is no sticky homing lane: `logical_homing`
// homes the receipt, so the shield sees a genuine third place and
// retires the request exactly as for a non-sticky mover. A sticky
// mover can never mint a flight (send refuses sticky movers,
// migration excludes them), so this state is reached only by a
// sticky transition inside the flight window.
#[test]
fn sticky_mover_third_workspace_retires_send_follow_pending() {
    let (mut engine, _dest_b) = send_follow_prelude();
    let mut third = host3_report(6, "win-b2", None, None);
    let mut w2 = host_fact_for("win-b2", "out-b", "native-b2", 900);
    w2.sticky = Some(true);
    third.windows = vec![
        host_fact_for("win-a", "out-a", "native-a1", 0),
        host_fact_for("win-b1", "out-b", "native-b1", 800),
        w2,
    ];
    let reply = accepted(&mut engine, &third);
    assert!(
        engine.world.settlement.retained.iter().any(|flight| {
            matches!(
                &flight.target.kind,
                crate::world_report::TransferKind::Window(subject)
                    if subject.0 == "win-b2"
            )
        }),
        "setup: the window flight is still retained with the sticky mover at the third place"
    );
    assert_pending_retired(
        &engine,
        &reply,
        "sticky mover at a third workspace retires the send-follow pending",
    );
}

#[test]
fn workspace_click_after_pending_superseded_mints_new_request() {
    // Observed user focus on win-b1 supersedes the pending win-b2
    // request; that recorded focus also becomes the remembered window,
    // so a later select (focus back on out-a) mints a fresh request
    // for it rather than resurrecting or obeying the superseded row.
    let (mut engine, _current_a, current_b, _ring_b) = click_boot();
    let issued = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            click_windows(),
            "win-a",
            Some(11),
            Some(click_select("out-b", &current_b)),
        ),
    )
    .focus_request
    .expect("first select request");
    assert_eq!(
        issued
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b2"
    );
    let superseded = accepted(
        &mut engine,
        &report(5, two_screens(), click_windows(), "win-b1", None, None),
    );
    assert_eq!(
        superseded.focus_request, None,
        "observed focus supersedes the pending request"
    );
    let reply = accepted(
        &mut engine,
        &report(
            6,
            two_screens(),
            click_windows(),
            "win-a",
            Some(12),
            Some(click_select("out-b", &current_b)),
        ),
    );
    let request = reply.focus_request.expect("later select mints anew");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b1"
    );
    assert_eq!(request.cmd_seq, Some(12));
    assert_ne!(request.id, issued.id);
}

/// Boot where `a` is homed on out-b's spare workspace (introduced
/// while the spare was shown) and out-b again shows its populated
/// workspace, whose remembered window is `win-b2`. Both windows sit
/// on out-b, so a focus decision for `a` is a decision for the
/// clicked display that names a different window than the remembered
/// one - the state a window-level comparison gets wrong.
fn click_boot_with_spare_window(a: &WindowFact) -> (WorldEngine, String) {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), click_windows(), "win-a", None, None),
    );
    let current_b = click_view(&first, "out-b").expect("view b");
    let empty_b = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-b")
        .map(|row| row.id.clone())
        .find(|id| *id != current_b)
        .expect("empty spare on out-b");
    accepted(
        &mut engine,
        &report(2, two_screens(), click_windows(), "win-b2", None, None),
    );
    accepted(
        &mut engine,
        &report(3, two_screens(), click_windows(), "win-a", None, None),
    );
    accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            click_windows(),
            "win-a",
            Some(11),
            Some(click_select("out-b", &empty_b)),
        ),
    );
    let mut with_a = click_windows();
    with_a.push(a.clone());
    accepted(
        &mut engine,
        &report(5, two_screens(), with_a.clone(), &a.window.0, None, None),
    );
    accepted(
        &mut engine,
        &report(
            6,
            two_screens(),
            with_a,
            "win-a",
            Some(12),
            Some(click_select("out-b", &current_b)),
        ),
    );
    (engine, current_b)
}

fn spare_fact(window: &str) -> WindowFact {
    fact(window, "out-b", 1000)
}

#[test]
fn workspace_click_pending_on_same_display_other_window_keeps_request() {
    // win-b3 is pending on out-b (its spare home) while out-b's shown
    // workspace remembers win-b2. The display already has focus (the
    // pending decision), so clicking the shown workspace does nothing
    // and the retained request republishes unchanged.
    let a = spare_fact("win-b3");
    let (mut engine, current_b) = click_boot_with_spare_window(&a);
    let mut windows = click_windows();
    windows.push(a.clone());
    let issued = accepted(
        &mut engine,
        &report(
            7,
            two_screens(),
            windows.clone(),
            "win-a",
            Some(20),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-b3".to_owned())),
            }),
        ),
    )
    .focus_request
    .expect("focus win-b3 mints its pending request");
    assert_eq!(
        issued
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b3"
    );
    assert_eq!(issued.cmd_seq, Some(20));
    let reply = accepted(
        &mut engine,
        &report(
            8,
            two_screens(),
            windows,
            "win-a",
            Some(21),
            Some(click_select("out-b", &current_b)),
        ),
    );
    assert_eq!(
        reply.focus_request,
        Some(issued),
        "same-display pending focus makes the click a no-op"
    );
}

#[test]
fn batched_focus_on_same_display_other_window_then_click_keeps_it() {
    // Same state made earlier in the batch: Focus(win-b3) on out-b
    // precedes the click of out-b's shown workspace in one batch.
    // The click must not move focus to the remembered win-b2.
    let a = spare_fact("win-b3");
    let (mut engine, current_b) = click_boot_with_spare_window(&a);
    let mut windows = click_windows();
    windows.push(a);
    let (reply, settlements) = run_click_batched(
        &mut engine,
        &report(
            7,
            two_screens(),
            windows,
            "win-a",
            Some(20),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-b3".to_owned())),
            }),
        ),
        &[crate::world_report::BatchedCommand::new(
            21,
            click_select("out-b", &current_b),
        )],
    );
    assert!(
        settlements
            .iter()
            .all(|entry| !matches!(entry.disposition, CommandDisposition::Refused(_))),
        "both commands settle: {settlements:?}"
    );
    let request = reply.focus_request.expect("batched focus request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b3"
    );
    assert_eq!(request.cmd_seq, Some(20));
}

#[test]
fn workspace_click_pending_float_on_same_display_keeps_request() {
    // Floating variant of the pending case: win-f3 is an ordinary
    // float homed on out-b's spare, pending while the shown workspace
    // remembers win-b2. Display-level, the click is a no-op.
    let mut a = spare_fact("win-f3");
    a.transient = Some(true);
    let (mut engine, current_b) = click_boot_with_spare_window(&a);
    let mut windows = click_windows();
    windows.push(a);
    let issued = accepted(
        &mut engine,
        &report(
            7,
            two_screens(),
            windows.clone(),
            "win-a",
            Some(20),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-f3".to_owned())),
            }),
        ),
    )
    .focus_request
    .expect("focus float mints its pending request");
    assert_eq!(
        issued
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-f3"
    );
    assert_eq!(issued.cmd_seq, Some(20));
    let reply = accepted(
        &mut engine,
        &report(
            8,
            two_screens(),
            windows,
            "win-a",
            Some(21),
            Some(click_select("out-b", &current_b)),
        ),
    );
    assert_eq!(
        reply.focus_request,
        Some(issued),
        "same-display pending float focus makes the click a no-op"
    );
}

fn click_send_windows() -> Vec<WindowFact> {
    vec![
        fact("win-a", "out-a", 0),
        fact("win-a2", "out-a", 100),
        fact("win-b1", "out-b", 800),
        fact("win-b2", "out-b", 900),
    ]
}

/// Boot with two windows per display: out-a remembers win-a2 then
/// genuine focus returns to win-a; out-b remembers win-b2.
fn click_boot_send() -> (WorldEngine, String, String) {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), click_send_windows(), "win-a", None, None),
    );
    let current_a = click_view(&first, "out-a").expect("view a");
    let current_b = click_view(&first, "out-b").expect("view b");
    accepted(
        &mut engine,
        &report(2, two_screens(), click_send_windows(), "win-b2", None, None),
    );
    accepted(
        &mut engine,
        &report(3, two_screens(), click_send_windows(), "win-a2", None, None),
    );
    accepted(
        &mut engine,
        &report(4, two_screens(), click_send_windows(), "win-a", None, None),
    );
    (engine, current_a, current_b)
}

fn click_send_right(window: &str, follow: bool) -> WorldCommand {
    // Production cross-output lane: direction-only send resolves the
    // strict topology neighbour (out-b, to the right) and its current
    // view; plain Send is the same-output lane.
    WorldCommand::SendDirectional {
        window: crate::directional::WindowSubject::Window(WindowId(window.to_owned())),
        direction: crate::directional::Direction::Right,
        follow,
    }
}

#[test]
fn batched_send_follow_then_click_source_display_takes_effect() {
    // The batch sends the focused win-a to out-b with follow, so the
    // display that has focus is out-b (its committed home), not the
    // out-a its pre-batch fact reported. Clicking out-a's shown
    // workspace therefore takes effect instead of keeping the send's
    // win-a request: focus goes to win-a2, the window left on out-a,
    // because the remembered lookup no longer names win-a for the
    // domain its committed home has left.
    let (mut engine, current_a, _current_b) = click_boot_send();
    let (reply, settlements) = run_click_batched(
        &mut engine,
        &report(
            5,
            two_screens(),
            click_send_windows(),
            "win-a",
            Some(20),
            Some(click_send_right("win-a", true)),
        ),
        &[crate::world_report::BatchedCommand::new(
            21,
            click_select("out-a", &current_a),
        )],
    );
    assert!(
        settlements
            .iter()
            .all(|entry| !matches!(entry.disposition, CommandDisposition::Refused(_))),
        "both commands settle: {settlements:?}"
    );
    let request = reply.focus_request.expect("click mints after follow-send");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a2"
    );
    assert_eq!(request.cmd_seq, Some(21));
}

#[test]
fn batched_send_follow_then_click_target_display_keeps_focus() {
    // Same follow-send, then clicking out-b's shown workspace: the
    // focused display is the target the send committed, so the click
    // is a no-op keeping the send's win-a request and sequence.
    let (mut engine, current_a, current_b) = click_boot_send();
    assert_ne!(current_a, current_b);
    let (reply, settlements) = run_click_batched(
        &mut engine,
        &report(
            5,
            two_screens(),
            click_send_windows(),
            "win-a",
            Some(20),
            Some(click_send_right("win-a", true)),
        ),
        &[crate::world_report::BatchedCommand::new(
            21,
            click_select("out-b", &current_b),
        )],
    );
    assert!(
        settlements
            .iter()
            .all(|entry| !matches!(entry.disposition, CommandDisposition::Refused(_))),
        "both commands settle: {settlements:?}"
    );
    let request = reply.focus_request.expect("follow-send request kept");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    assert_eq!(request.cmd_seq, Some(20));
}

#[test]
fn batched_send_stay_then_click_source_display_keeps_survivor() {
    // Without follow, sending the focused win-a away promotes the
    // source survivor win-a2 as the batch subject on out-a, so
    // clicking out-a's shown workspace is a no-op keeping the
    // survivor request the send minted.
    let (mut engine, current_a, _current_b) = click_boot_send();
    let (reply, settlements) = run_click_batched(
        &mut engine,
        &report(
            5,
            two_screens(),
            click_send_windows(),
            "win-a",
            Some(20),
            Some(click_send_right("win-a", false)),
        ),
        &[crate::world_report::BatchedCommand::new(
            21,
            click_select("out-a", &current_a),
        )],
    );
    assert!(
        settlements
            .iter()
            .all(|entry| !matches!(entry.disposition, CommandDisposition::Refused(_))),
        "both commands settle: {settlements:?}"
    );
    let request = reply.focus_request.expect("survivor request kept");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a2"
    );
    assert_eq!(request.cmd_seq, Some(20));
}

#[test]
fn batched_send_stay_then_click_target_display_mints_remembered() {
    // Without follow the subject is the out-a survivor, so clicking
    // out-b's shown workspace takes effect and focuses out-b's
    // remembered win-b2.
    let (mut engine, current_a, current_b) = click_boot_send();
    assert_ne!(current_a, current_b);
    let (reply, settlements) = run_click_batched(
        &mut engine,
        &report(
            5,
            two_screens(),
            click_send_windows(),
            "win-a",
            Some(20),
            Some(click_send_right("win-a", false)),
        ),
        &[crate::world_report::BatchedCommand::new(
            21,
            click_select("out-b", &current_b),
        )],
    );
    assert!(
        settlements
            .iter()
            .all(|entry| !matches!(entry.disposition, CommandDisposition::Refused(_))),
        "both commands settle: {settlements:?}"
    );
    let request = reply.focus_request.expect("click mints win-b2");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b2"
    );
    assert_eq!(request.cmd_seq, Some(21));
}

fn click_boot_with_spares() -> (WorldEngine, String, String, String, String) {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(1, two_screens(), click_send_windows(), "win-a", None, None),
    );
    let current_a = click_view(&first, "out-a").expect("view a");
    let current_b = click_view(&first, "out-b").expect("view b");
    let spare = |output: &str, current: &str| {
        first
            .workspaces
            .iter()
            .filter(|row| row.output.0 == output)
            .map(|row| row.id.clone())
            .find(|id| id != current)
            .expect("spare")
    };
    let spare_a = spare("out-a", &current_a);
    let spare_b = spare("out-b", &current_b);
    accepted(
        &mut engine,
        &report(2, two_screens(), click_send_windows(), "win-b2", None, None),
    );
    accepted(
        &mut engine,
        &report(3, two_screens(), click_send_windows(), "win-a2", None, None),
    );
    accepted(
        &mut engine,
        &report(4, two_screens(), click_send_windows(), "win-a", None, None),
    );
    (engine, current_a, current_b, spare_a, spare_b)
}

#[test]
fn batched_same_display_send_out_then_select_source_focuses_leftover() {
    // Workspace-switch caller of the remembered lookup: the moved
    // remembered window (win-a, slot of the source workspace) is sent
    // to another workspace on the same display, then the source
    // workspace is selected (changed). Focus must land on win-a2, the
    // window left in the source, not on win-a over in the spare.
    let (mut engine, current_a, _current_b, spare_a, _spare_b) = click_boot_with_spares();
    let send = WorldCommand::Send {
        window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: crate::directional::WorkspaceId(spare_a.clone()),
        follow: true,
    };
    let (reply, settlements) = run_click_batched(
        &mut engine,
        &report(
            5,
            two_screens(),
            click_send_windows(),
            "win-a",
            Some(20),
            Some(send),
        ),
        &[crate::world_report::BatchedCommand::new(
            21,
            click_select("out-a", &current_a),
        )],
    );
    assert!(
        settlements
            .iter()
            .all(|entry| !matches!(entry.disposition, CommandDisposition::Refused(_))),
        "settle: {settlements:?}"
    );
    let request = reply.focus_request.expect("switch focuses leftover");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a2"
    );
    assert_eq!(request.cmd_seq, Some(21));
    assert_eq!(request.output.0, "out-a");
}

#[test]
fn batched_stay_send_out_then_global_unique_swap_focuses_survivor() {
    // A stay-send leaves the source workspace shown, so selecting it
    // from the other display still takes the occupied swap route.
    // The swap must focus the remaining window, not the one sent away.
    let mut engine = global_unique_engine();
    let first = accepted(
        &mut engine,
        &report_global_unique(1, click_send_windows(), "win-a", None, None),
    );
    let current_a = click_view(&first, "out-a").expect("view a");
    let current_b = click_view(&first, "out-b").expect("view b");
    assert_ne!(current_a, current_b);
    let spare_b = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-b")
        .map(|row| row.id.clone())
        .find(|id| *id != current_b)
        .expect("spare on out-b");
    accepted(
        &mut engine,
        &report_global_unique(
            2,
            click_send_windows(),
            "win-b2",
            Some(10),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-b2".to_owned())),
            }),
        ),
    );
    accepted(
        &mut engine,
        &report_global_unique(3, click_send_windows(), "win-a2", None, None),
    );
    accepted(
        &mut engine,
        &report_global_unique(4, click_send_windows(), "win-a", None, None),
    );
    let src_b = DomainKey {
        output: OutputId("out-b".to_owned()),
        workspace: WorkspaceId(current_b.clone()),
    };
    assert_eq!(
        engine.world.focus.last_active_window.get(&src_b),
        Some(&WindowId("win-b2".to_owned())),
        "precondition: out-b's shown workspace slot remembers win-b2"
    );
    assert_eq!(
        remembered_window(&engine, &src_b),
        Some(WindowId("win-b2".to_owned())),
        "precondition: out-b's shown workspace remembers win-b2"
    );
    let send = WorldCommand::Send {
        window: crate::directional::WindowSubject::Window(WindowId("win-b2".to_owned())),
        target_output: OutputId("out-b".to_owned()),
        target_workspace: crate::directional::WorkspaceId(spare_b.clone()),
        follow: false,
    };
    let (reply, settlements) = run_click_batched(
        &mut engine,
        &report_global_unique(5, click_send_windows(), "win-b2", Some(20), Some(send)),
        &[crate::world_report::BatchedCommand::new(
            21,
            click_select("out-a", &current_b),
        )],
    );
    let seqs: Vec<u64> = settlements.iter().map(|entry| entry.seq).collect();
    assert_eq!(seqs, vec![20, 21], "both batch commands settle");
    assert!(
        settlements
            .iter()
            .all(|entry| !matches!(entry.disposition, CommandDisposition::Refused(_))),
        "both batch commands execute: {settlements:?}"
    );
    assert_eq!(
        engine
            .world
            .workspace
            .members
            .get(&WindowId("win-b2".to_owned()))
            .map(|member| member.home.clone()),
        Some(DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(spare_b.clone()),
        }),
        "stay-send committed win-b2 out of the swapped-in workspace"
    );
    assert_eq!(
        click_view(&reply, "out-a").as_deref(),
        Some(current_b.as_str()),
        "swap brings the sent-from workspace to out-a"
    );
    assert_eq!(
        click_view(&reply, "out-b").as_deref(),
        Some(current_a.as_str()),
        "swap sends out-a's workspace to out-b"
    );
    let request = reply.focus_request.expect("swap focuses survivor");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b1"
    );
    assert_eq!(request.cmd_seq, Some(21));
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );
}

#[test]
fn batched_send_in_then_reselect_target_focuses_slot() {
    // Reverse direction (guard): win-a2 is focused, then sent (stay)
    // into out-b's shown workspace earlier in the batch. Selecting
    // out-b's spare and back is a changed switch back to the shown
    // workspace; the remembered lookup still names the slot win-b2
    // (the sent-in window does not steal the slot in the same batch,
    // and no wrong window is named).
    let (mut engine, _current_a, current_b, _spare_a, spare_b) = click_boot_with_spares();
    let (reply, settlements) = run_click_batched(
        &mut engine,
        &report(
            5,
            two_screens(),
            click_send_windows(),
            "win-a",
            Some(20),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-a2".to_owned())),
            }),
        ),
        &[
            crate::world_report::BatchedCommand::new(21, click_send_right("win-a2", false)),
            crate::world_report::BatchedCommand::new(22, click_select("out-b", &spare_b)),
            crate::world_report::BatchedCommand::new(23, click_select("out-b", &current_b)),
        ],
    );
    assert!(
        settlements
            .iter()
            .all(|entry| !matches!(entry.disposition, CommandDisposition::Refused(_))),
        "settle: {settlements:?}"
    );
    let request = reply.focus_request.expect("reselect focuses slot");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b2"
    );
    assert_eq!(request.cmd_seq, Some(23));
}

#[test]
fn batched_migrate_workspace_then_click_source_latches_without_focus() {
    // Migration carried win-a/win-a2 to out-b, so the display with
    // focus is out-b. Clicking out-a's now-shown spare takes effect:
    // it has no remembered window, so out-a becomes the active
    // display with nothing focused (latch, no focus request).
    let (mut engine, current_a, _current_b, spare_a, _spare_b) = click_boot_with_spares();
    let migrate = WorldCommand::MigrateWorkspace {
        source_output: OutputId("out-a".to_owned()),
        target_output: OutputId("out-b".to_owned()),
        workspace: crate::directional::WorkspaceId(current_a.clone()),
    };
    let (reply, settlements) = run_click_batched(
        &mut engine,
        &report(
            5,
            two_screens(),
            click_send_windows(),
            "win-a",
            Some(20),
            Some(migrate),
        ),
        &[crate::world_report::BatchedCommand::new(
            21,
            click_select("out-a", &spare_a),
        )],
    );
    assert!(
        settlements
            .iter()
            .all(|entry| !matches!(entry.disposition, CommandDisposition::Refused(_))),
        "settle: {settlements:?}"
    );
    assert_eq!(reply.focus_request, None, "source click mints no focus");
    assert_eq!(
        engine.world.focus.fresh_focus.last_output,
        Some(OutputId("out-a".to_owned())),
        "out-a is the active display with nothing focused"
    );
}

#[test]
fn workspace_click_unknown_workspace_refused() {
    let (mut engine, _current_a, _current_b, _ring_b) = click_boot();
    let stale = report(
        4,
        two_screens(),
        click_windows(),
        "win-a",
        Some(11),
        Some(WorldCommand::SelectWorkspace {
            output: OutputId("out-b".to_owned()),
            workspace: crate::directional::WorkspaceId("ws-gone".to_owned()),
        }),
    );
    let (_, settlements) = engine.handle_report(&stale, &[]);
    assert!(
        settlements.iter().any(|entry| entry.seq == 11
            && entry.disposition
                == CommandDisposition::Refused(CommandRejectKind::ViewTargetUnknown)),
        "stale click refused: {settlements:?}"
    );
    assert_eq!(
        engine.world.focus.fresh_focus.last_output,
        Some(OutputId("out-a".to_owned())),
        "refused click leaves the active display untouched"
    );
}

#[test]
fn keyboard_numbered_other_display_current_focuses_remembered_window() {
    // Host-owned: selecting by number the workspace already shown on the
    // other display acts like clicking it - that display's remembered
    // window is focused and the click's staged view flight is minted
    // under the same command correlation.
    let (mut engine, _current_a, current_b, ring_b) = click_boot_host_owned();
    let index_b = (ring_b
        .iter()
        .position(|id| *id == current_b)
        .expect("current in ring")
        + 1) as u8;
    let reply = accepted(
        &mut engine,
        &host_report(
            4,
            "win-a",
            Some(11),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-b".to_owned())),
                index: index_b,
            }),
        ),
    );
    assert_eq!(
        focus_targets(&reply),
        vec![WindowId("win-b2".to_owned())],
        "numbered select of the shown workspace on out-b focuses its remembered window"
    );
    assert!(
        reply
            .transfers
            .iter()
            .any(|row| row.kind == crate::world_report::TransferKind::View
                && row.operation_id == "op-11"
                && row.command_seq == Some(11)
                && row.parent.is_none()
                && row.target_output.0 == "out-b"
                && row.target_workspace == current_b),
        "unchanged cross-display numbered select stages the click's view flight: {:?}",
        reply.transfers
    );
    assert_eq!(
        click_view(&reply, "out-b").as_deref(),
        Some(current_b.as_str())
    );
}

#[test]
fn keyboard_numbered_other_display_current_empty_latches_without_focus() {
    // Host-owned: numbering the other display's shown workspace when it
    // is empty activates that display with nothing focused (the latch),
    // exactly like clicking it, and mints no view flight.
    let (mut engine, _current_a, _current_b, ring_b) = click_boot_host_owned();
    // Switch out-b to its empty spare first, then focus back on out-a.
    let empty_b = {
        let first = accepted(&mut engine, &host_report(4, "win-a", None, None));
        let current_b = click_view(&first, "out-b").expect("view b");
        ring_b
            .iter()
            .find(|id| **id != current_b)
            .expect("empty spare on out-b")
            .clone()
    };
    let switched = accepted(
        &mut engine,
        &host_report(
            5,
            "win-a",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(empty_b.clone()),
            }),
        ),
    );
    assert!(switched.focus_request.is_none(), "empty switch stays quiet");
    let index_b = (ring_b
        .iter()
        .position(|id| *id == empty_b)
        .expect("empty in ring")
        + 1) as u8;
    let reply = accepted(
        &mut engine,
        &host_report(
            6,
            "win-a",
            Some(12),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-b".to_owned())),
                index: index_b,
            }),
        ),
    );
    assert!(
        reply.focus_request.is_none(),
        "empty shown workspace on out-b focuses nothing"
    );
    assert_eq!(
        engine.world.focus.fresh_focus.last_output,
        Some(OutputId("out-b".to_owned())),
        "numbered select of the shown empty workspace latches out-b active"
    );
    assert_eq!(
        click_view(&reply, "out-b").as_deref(),
        Some(empty_b.as_str())
    );
}

#[test]
fn keyboard_numbered_other_display_current_implicit_latches_without_focus() {
    // Native-free twin: an implicit numbered select resolving onto the
    // other display's shown empty workspace latches it active, exactly
    // like the click route (the remembered window is already win-a, so
    // the implicit resolution lands on out-a; force the latch by
    // clicking out-b's empty spare first and numbering back to it).
    let (mut engine, _current_a, _current_b, ring_b) = click_boot();
    let first = accepted(
        &mut engine,
        &report(4, two_screens(), click_windows(), "win-a", None, None),
    );
    let current_b = click_view(&first, "out-b").expect("view b");
    let empty_b = ring_b
        .iter()
        .find(|id| **id != current_b)
        .expect("empty spare on out-b")
        .clone();
    let clicked = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            click_windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(empty_b.clone()),
            }),
        ),
    );
    assert!(clicked.focus_request.is_none(), "clicked empty stays quiet");
    let index_b = (ring_b
        .iter()
        .position(|id| *id == empty_b)
        .expect("empty in ring")
        + 1) as u8;
    // Focus is still win-a (the click left nothing focused on out-b, so
    // the host report still names win-a) - move genuine focus to out-b's
    // populated workspace first so the numbered lookup resolves there is
    // NOT the path; the explicit-output numbered select against the
    // shown empty workspace is the fault shape.
    let reply = accepted(
        &mut engine,
        &report(
            6,
            two_screens(),
            click_windows(),
            "win-a",
            Some(12),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-b".to_owned())),
                index: index_b,
            }),
        ),
    );
    assert!(reply.focus_request.is_none());
    assert_eq!(
        engine.world.focus.fresh_focus.last_output,
        Some(OutputId("out-b".to_owned())),
        "numbered select of the shown empty workspace latches out-b active"
    );
}

#[test]
fn keyboard_numbered_other_display_empty_switch_latches_active() {
    // A numbered select that *changes* the other display to an empty
    // workspace makes that display active (the latch), exactly like
    // clicking the empty workspace through the pager.
    let (mut engine, _current_a, current_b, ring_b) = click_boot();
    let empty_b = ring_b
        .iter()
        .find(|id| **id != current_b)
        .expect("empty spare on out-b")
        .clone();
    let index_b = (ring_b
        .iter()
        .position(|id| *id == empty_b)
        .expect("empty in ring")
        + 1) as u8;
    let reply = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            click_windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-b".to_owned())),
                index: index_b,
            }),
        ),
    );
    assert!(
        reply.focus_request.is_none(),
        "empty switch invents no focus"
    );
    assert_eq!(
        click_view(&reply, "out-b").as_deref(),
        Some(empty_b.as_str()),
        "numbered select switches out-b to its empty workspace"
    );
    assert_eq!(
        engine.world.focus.fresh_focus.last_output,
        Some(OutputId("out-b".to_owned())),
        "keyboard switch to an empty workspace latches that display active"
    );
}

#[test]
fn keyboard_relative_other_display_empty_switch_latches_active() {
    // Relative +1 (wrapping) from out-b's populated workspace lands on
    // an empty spare: that display becomes active with no focus, like
    // the numbered form.
    let (mut engine, _current_a, current_b, ring_b) = click_boot();
    let cur_pos = ring_b
        .iter()
        .position(|id| *id == current_b)
        .expect("current in ring");
    let empty_b = ring_b[(cur_pos + 1) % ring_b.len()].clone();
    assert_ne!(empty_b, current_b, "relative step changes the workspace");
    let reply = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            click_windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::SelectRelative {
                output: Some(OutputId("out-b".to_owned())),
                delta: 1,
            }),
        ),
    );
    assert!(
        reply.focus_request.is_none(),
        "empty switch invents no focus"
    );
    assert_eq!(
        click_view(&reply, "out-b").as_deref(),
        Some(empty_b.as_str()),
        "relative select switches out-b to its empty workspace"
    );
    assert_eq!(
        engine.world.focus.fresh_focus.last_output,
        Some(OutputId("out-b".to_owned())),
        "relative switch to an empty workspace latches that display active"
    );
}

#[test]
fn keyboard_previous_other_display_empty_switch_latches_active() {
    // Previous naming an empty workspace on out-b: switching there
    // makes that display active with no focus, like numbered/relative.
    let (mut engine, _current_a, current_b, ring_b) = click_boot();
    let empty_b = ring_b
        .iter()
        .find(|id| **id != current_b)
        .expect("empty spare on out-b")
        .clone();
    engine
        .world
        .workspace
        .history
        .record_logical_change("out-b", &empty_b, &current_b, &ring_b);
    let reply = accepted(
        &mut engine,
        &report(
            4,
            two_screens(),
            click_windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::SelectPrevious {
                output: Some(OutputId("out-b".to_owned())),
            }),
        ),
    );
    assert!(
        reply.focus_request.is_none(),
        "empty switch invents no focus"
    );
    assert_eq!(
        click_view(&reply, "out-b").as_deref(),
        Some(empty_b.as_str()),
        "previous select switches out-b to its empty workspace"
    );
    assert_eq!(
        engine.world.focus.fresh_focus.last_output,
        Some(OutputId("out-b".to_owned())),
        "previous switch to an empty workspace latches that display active"
    );
}

/// Normalized reply publication for parity comparisons: every retained
/// transfer's correlation and the focus request's frozen scope. Reply
/// ids/revisions are excluded so identical boots compare equal; the
/// command sequence is held constant across forms by the driver below.
fn publication_shape(reply: &WorldReplyV4) -> String {
    let mut shape = String::new();
    for transfer in &reply.transfers {
        shape.push_str(&format!(
            "{:?}|{}|cmd={:?}|parent={:?}|{}->{}|follow={}|held={}|detached={}\n",
            transfer.kind,
            transfer.operation_id,
            transfer.command_seq,
            transfer.parent,
            transfer.target_output.0,
            transfer.target_workspace,
            transfer.follow,
            transfer.held,
            transfer.detached_destination.is_some()
        ));
    }
    match &reply.focus_request {
        None => shape.push_str("focus:none\n"),
        Some(focus) => shape.push_str(&format!(
            "focus:{}|{}->{}|cmd={:?}|cause={:?}|after_op={:?}|after_views={:?}\n",
            focus
                .target
                .window_id()
                .expect("window focus target")
                .0
                .clone(),
            focus.output.0,
            focus.workspace,
            focus.cmd_seq,
            focus.cause,
            focus.after_shown.as_ref().map(|after| after.op.clone()),
            focus.after_shown.as_ref().map(|after| after
                .views
                .iter()
                .map(|view| format!("{}->{}", view.out.0, view.ws))
                .collect::<Vec<_>>())
        )),
    }
    shape
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CrossDisplayForm {
    Click,
    Numbered,
    Previous,
    Trailing,
}

/// Boot the host-owned two-display world, optionally switch out-b to
/// its empty trailing workspace, then run one unchanged cross-display
/// select of the workspace out-b already shows under command seq 42.
/// Focus stays on win-a (out-a is the active display) throughout.
fn cross_display_select_publication(
    form: CrossDisplayForm,
    populated: bool,
) -> (WorldEngine, String, WorldReplyV4) {
    let (mut engine, _current_a, current_b, ring_b) = click_boot_host_owned();
    let other_b = ring_b
        .iter()
        .find(|id| **id != current_b)
        .expect("spare on out-b")
        .clone();
    let mut seq = 4;
    let target_b = if populated {
        current_b.clone()
    } else {
        let empty_b = if form == CrossDisplayForm::Trailing {
            ring_b.last().expect("trailing on out-b").clone()
        } else {
            other_b.clone()
        };
        assert_ne!(empty_b, current_b, "trailing form needs an empty target");
        accepted(&mut engine, &host_report(seq, "win-a", None, None));
        seq += 1;
        accepted(
            &mut engine,
            &host_report(
                seq,
                "win-a",
                Some(11),
                Some(WorldCommand::SelectWorkspace {
                    output: OutputId("out-b".to_owned()),
                    workspace: crate::directional::WorkspaceId(empty_b.clone()),
                }),
            ),
        );
        seq += 1;
        empty_b
    };
    if form == CrossDisplayForm::Previous {
        // Seed the logical previous to name the shown workspace itself:
        // the AlreadyThere shape.
        let away = ring_b
            .iter()
            .find(|id| **id != target_b)
            .expect("away workspace on out-b")
            .clone();
        engine
            .world
            .workspace
            .history
            .record_logical_change("out-b", &target_b, &away, &ring_b);
    }
    let command = match form {
        CrossDisplayForm::Click => WorldCommand::SelectWorkspace {
            output: OutputId("out-b".to_owned()),
            workspace: crate::directional::WorkspaceId(target_b.clone()),
        },
        CrossDisplayForm::Numbered => WorldCommand::SelectNumbered {
            output: Some(OutputId("out-b".to_owned())),
            index: (ring_b
                .iter()
                .position(|id| *id == target_b)
                .expect("target in ring")
                + 1) as u8,
        },
        CrossDisplayForm::Previous => WorldCommand::SelectPrevious {
            output: Some(OutputId("out-b".to_owned())),
        },
        CrossDisplayForm::Trailing => {
            assert_eq!(
                ring_b.last().map(String::as_str),
                Some(target_b.as_str()),
                "trailing form targets the trailing workspace"
            );
            WorldCommand::SelectTrailing {
                output: Some(OutputId("out-b".to_owned())),
            }
        }
    };
    let reply = accepted(
        &mut engine,
        &host_report(seq, "win-a", Some(42), Some(command)),
    );
    (engine, publication_shape(&reply), reply)
}

#[test]
fn cross_display_unchanged_select_publishes_like_click_populated() {
    let (_, click_shape, click_reply) =
        cross_display_select_publication(CrossDisplayForm::Click, true);
    assert!(
        click_shape.contains("focus:win-b2|"),
        "populated click focuses the remembered window: {click_shape}"
    );
    assert!(
        click_shape.contains("|op-42|cmd=Some(42)|parent=None|out-b->"),
        "populated click stages its view flight: {click_shape}"
    );
    let affecting = click_reply
        .transfers
        .iter()
        .filter(|row| row.command_seq == Some(42))
        .count();
    assert_eq!(affecting, 1, "one command-42 transfer: {click_shape}");
    for form in [CrossDisplayForm::Numbered, CrossDisplayForm::Previous] {
        let (_, shape, _) = cross_display_select_publication(form, true);
        assert_eq!(
            shape, click_shape,
            "{form:?} populated cross-display publication differs from click"
        );
    }
}

#[test]
fn cross_display_unchanged_select_publishes_like_click_empty() {
    let (_, click_shape, click_reply) =
        cross_display_select_publication(CrossDisplayForm::Click, false);
    assert!(
        click_shape.contains("focus:none\n"),
        "empty click invents no focus: {click_shape}"
    );
    assert!(
        click_shape.contains("|op-42|cmd=Some(42)|parent=None|out-b->"),
        "empty click stages the focusless view flight the host fence consumes: {click_shape}"
    );
    assert_eq!(
        click_reply
            .transfers
            .iter()
            .filter(|row| row.command_seq == Some(42))
            .count(),
        1,
        "one command-42 transfer: {click_shape}"
    );
    for form in [
        CrossDisplayForm::Numbered,
        CrossDisplayForm::Previous,
        CrossDisplayForm::Trailing,
    ] {
        let (engine, shape, _) = cross_display_select_publication(form, false);
        assert_eq!(
            shape, click_shape,
            "{form:?} empty cross-display publication differs from click"
        );
        assert_eq!(
            engine.world.focus.fresh_focus.last_output,
            Some(OutputId("out-b".to_owned())),
            "{form:?} empty cross-display select latches out-b active"
        );
    }
}

#[test]
fn same_display_unchanged_numbered_and_previous_stay_noop() {
    // Numbered naming the active display's shown workspace: quiet, no
    // focus invented, active latch untouched.
    {
        let (mut engine, current_a, _current_b, _ring_b) = click_boot_host_owned();
        let first = accepted(&mut engine, &host_report(4, "win-a", None, None));
        let ring_a: Vec<String> = first
            .workspaces
            .iter()
            .filter(|row| row.output.0 == "out-a")
            .map(|row| row.id.clone())
            .collect();
        let latch_before = engine.world.focus.fresh_focus.last_output.clone();
        let reply = accepted(
            &mut engine,
            &host_report(
                5,
                "win-a",
                Some(42),
                Some(WorldCommand::SelectNumbered {
                    output: Some(OutputId("out-a".to_owned())),
                    index: (ring_a
                        .iter()
                        .position(|id| *id == current_a)
                        .expect("current in ring")
                        + 1) as u8,
                }),
            ),
        );
        assert!(
            reply.focus_request.is_none(),
            "same-display numbered stays quiet"
        );
        assert_eq!(
            engine.world.focus.fresh_focus.last_output, latch_before,
            "same-display numbered leaves the active latch untouched"
        );
    }
    // Previous already naming the active display's shown workspace:
    // quiet, no focus invented, active latch untouched.
    {
        let (mut engine, current_a, _current_b, _ring_b) = click_boot_host_owned();
        let first = accepted(&mut engine, &host_report(4, "win-a", None, None));
        let ring_a: Vec<String> = first
            .workspaces
            .iter()
            .filter(|row| row.output.0 == "out-a")
            .map(|row| row.id.clone())
            .collect();
        let away = ring_a
            .iter()
            .find(|id| **id != current_a)
            .expect("away workspace on out-a")
            .clone();
        engine
            .world
            .workspace
            .history
            .record_logical_change("out-a", &current_a, &away, &ring_a);
        let latch_before = engine.world.focus.fresh_focus.last_output.clone();
        let reply = accepted(
            &mut engine,
            &host_report(
                5,
                "win-a",
                Some(42),
                Some(WorldCommand::SelectPrevious {
                    output: Some(OutputId("out-a".to_owned())),
                }),
            ),
        );
        assert!(
            reply.focus_request.is_none(),
            "same-display previous stays quiet"
        );
        assert_eq!(
            engine.world.focus.fresh_focus.last_output, latch_before,
            "same-display previous leaves the active latch untouched"
        );
    }
}

#[test]
fn keyboard_numbered_current_stays_noop_and_empty_switch_focusless() {
    let (mut engine, current_a, _current_b, _ring_b) = click_boot();
    let first = accepted(
        &mut engine,
        &report(4, two_screens(), click_windows(), "win-a", None, None),
    );
    let ring_a: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let cur_a = click_view(&first, "out-a").expect("view a");
    assert_eq!(cur_a, current_a);
    // Keyboard selection of the already-current workspace invents no
    // focus (unchanged from the click route).
    let current_index = (ring_a
        .iter()
        .position(|id| *id == cur_a)
        .expect("current in ring")
        + 1) as u8;
    let reply = accepted(
        &mut engine,
        &report(
            5,
            two_screens(),
            click_windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::SelectNumbered {
                output: Some(OutputId("out-a".to_owned())),
                index: current_index,
            }),
        ),
    );
    assert!(
        reply.focus_request.is_none(),
        "keyboard current selection stays quiet"
    );

    // Switching the focused display to an empty workspace mints no
    // focus request: nothing is focused on arrival.
    let empty_a = ring_a
        .iter()
        .find(|id| **id != cur_a)
        .expect("empty spare on out-a")
        .clone();
    let reply = accepted(
        &mut engine,
        &report(
            6,
            two_screens(),
            click_windows(),
            "win-a",
            Some(12),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(empty_a.clone()),
            }),
        ),
    );
    assert!(
        reply.focus_request.is_none(),
        "empty switch carries no focus target"
    );
    assert_eq!(
        click_view(&reply, "out-a").as_deref(),
        Some(empty_a.as_str())
    );
}
fn batch_empty_exact_return_selection_keeps_focus_unknown_impl(click: bool) {
    // A changed selection (relative keyboard, or click via
    // `SelectWorkspace` for the returning leg) back to the empty
    // workspace the host already echoes is the redundant exact
    // return: no post and no binding is frozen for it (asserted
    // below: no retained selection for `op-21`), but the logical
    // view still lands on the empty workspace, so same-batch focus
    // decisions made earlier in the batch must not survive it and a
    // trailing implicit command refuses focus-unknown (asserted
    // below), leaving no focus subject.
    let (mut engine, current_a, _current_b, _ring_b) = click_boot_host_owned();
    let probe = accepted(&mut engine, &host_report(4, "win-a", None, None));
    let ring_a: Vec<String> = probe
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let empty_a = ring_a
        .iter()
        .find(|id| **id != current_a)
        .expect("empty spare on out-a")
        .clone();
    let pos = |workspace: &str| {
        ring_a
            .iter()
            .position(|id| id == workspace)
            .expect("ring member")
    };
    let step = |from: &str, to: &str| ((pos(to) + ring_a.len() - pos(from)) % ring_a.len()) as i32;
    // Adopt the empty workspace as out-a's shown view by observation
    // alone (no flight is published for it), so the batch below starts
    // converged on it with no live predecessor.
    let mut adopt = host_report(5, "win-a", None, None);
    adopt.native[0].current_native = Some("native-a2".to_owned());
    let prior = accepted(&mut engine, &adopt);
    assert_eq!(
        click_view(&prior, "out-a").as_deref(),
        Some(empty_a.as_str())
    );
    let mut report = host_report(
        6,
        "win-a",
        Some(20),
        Some(WorldCommand::SelectRelative {
            output: Some(OutputId("out-a".to_owned())),
            delta: step(&empty_a, &current_a),
        }),
    );
    // The host already echoes the empty workspace: returning to it
    // needs no post.
    report.native[0].current_native = Some("native-a2".to_owned());
    let queued = vec![
        crate::world_report::BatchedCommand::new(
            21,
            if click {
                click_select("out-a", &empty_a)
            } else {
                WorldCommand::SelectRelative {
                    output: Some(OutputId("out-a".to_owned())),
                    delta: step(&current_a, &empty_a),
                }
            },
        ),
        crate::world_report::BatchedCommand::new(
            22,
            WorldCommand::ToggleMaximize {
                window: crate::directional::WindowSubject::CurrentFocus,
            },
        ),
    ];
    let (reply, settlements) = run_click_batched(&mut engine, &report, &queued);
    assert!(
        matches!(
            settlements[0].disposition,
            crate::world_report::CommandDisposition::Executed(_)
        ),
        "first relative select settles: {:?}",
        settlements[0]
    );
    assert!(
        matches!(
            settlements[1].disposition,
            crate::world_report::CommandDisposition::Executed(_)
        ),
        "exact return settles executed without a post: {:?}",
        settlements[1]
    );
    assert_eq!(
        settlements[2].disposition,
        crate::world_report::CommandDisposition::Refused(
            crate::world_report::CommandRejectKind::FocusUnknown
        ),
        "exact return to the empty workspace leaves no focus subject"
    );
    assert!(reply.focus_request.is_none());
    // The exact return freezes no selection binding for op-21 (its
    // retained flight row may still publish and settles with no post).
    assert_eq!(
        click_view(&reply, "out-a").as_deref(),
        Some(empty_a.as_str())
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != "op-21")
    );
}

#[test]
fn batch_empty_exact_return_keyboard_selection_keeps_focus_unknown() {
    batch_empty_exact_return_selection_keeps_focus_unknown_impl(false);
}

#[test]
fn batch_empty_exact_return_click_selection_keeps_focus_unknown() {
    batch_empty_exact_return_selection_keeps_focus_unknown_impl(true);
}
