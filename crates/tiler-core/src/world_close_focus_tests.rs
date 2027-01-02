//! Core-owned positive-close refocus: retained request happy paths.
//!
//! The frozen pre-close MRU tiled survivor of the focused explicit-positive
//! close cohort is recorded before host-fallback ingestion, re-emitted with a
//! stable revision-derived id until target equality satisfies it, and stays
//! truthful to later observations.

use crate::boundary::CoreCommand;
use crate::directional::{OutputId, WindowId, WorkspaceId};
use crate::geometry::Rect;
use crate::size_hints::WindowSizeHints;
use crate::world_close_focus::PendingFocus;
use crate::world_engine::{WorldEngine, WorldOutcome};
use crate::world_report::{
    AfterShown, AfterShownMember, AuthorityScope, BatchDisposition, BatchedCommand,
    CommandDisposition, FocusFeedback, FocusRequestCause, HeldScreenRow, HeldWindowRow,
    OneShotEffect, PresentationIngressV4, PresentationRowV4, RowDiagnostic, RowDiagnosticKind,
    RowDiagnosticLane, ScreenReport, StateProperty, TilingMode, VisibilityReason,
    WORLD_CONTRACT_VERSION, WindowFact, WorldCommand, WorldReportV4,
};
use crate::world_run_v4::V4RunOutcome;
use crate::world_selection::{FrozenArrivalMember, RetainedSelection};
use crate::world_v4_support_tests::command_was_rejected;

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
    request_seq: u64,
    windows: Vec<WindowFact>,
    closed: Vec<&str>,
    focused: &str,
    foreground_known: bool,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
) -> WorldReportV4 {
    WorldReportV4 {
        contract_version: WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        observation_seq: request_seq,
        request_seq,
        request_id: format!("req-{request_seq}"),
        command_seq,
        command,
        screens: vec![screen("out-a", 0), screen("out-b", 800)],
        held_windows: Vec::new(),
        held_screens: Vec::new(),
        windows,
        held_native: Vec::new(),
        native: Vec::new(),
        closed: closed
            .into_iter()
            .map(|id| WindowId(id.to_owned()))
            .collect(),
        cursor: None,
        cursor_hit: None,
        focused_global: focused.to_owned(),
        foreground_known,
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

fn accepted(engine: &mut WorldEngine, report: &WorldReportV4) -> crate::world_report::WorldReplyV4 {
    match engine.handle_report(report, &[]).0 {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    }
}

fn accepted_with_sink(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
    sink: &mut dyn crate::world_diagnostics::DiagnosticSink,
) -> crate::world_report::WorldReplyV4 {
    match engine.handle_report_with_diagnostics(report, &[], sink).0 {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    }
}

fn view_of(reply: &crate::world_report::WorldReplyV4, output: &str) -> String {
    reply
        .outputs
        .iter()
        .find(|row| row.output.0 == output)
        .and_then(|row| row.logical_view.clone())
        .expect("logical view")
}

fn committed_focus(engine: &WorldEngine, output: &str, workspace: &str) -> Option<String> {
    let key = crate::session::DomainKey {
        output: OutputId(output.to_owned()),
        workspace: WorkspaceId(workspace.to_owned()),
    };
    let leaf = engine.world.layout().focus_leaf(&key)?;
    engine
        .world
        .layout()
        .window_for_leaf(&key, leaf)
        .map(|window| window.0.clone())
}

#[test]
fn close_cohort_freezes_mru_despite_host_fallback() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(
        &mut engine,
        &report(
            1,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(
            2,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            vec![],
            "win-c",
            true,
            None,
            None,
        ),
    );
    let view_a = view_of(
        &accepted(
            &mut engine,
            &report(
                3,
                vec![
                    fact("win-a", "out-a", 0),
                    fact("win-b", "out-a", 100),
                    fact("win-c", "out-a", 200),
                ],
                vec![],
                "win-b",
                true,
                None,
                None,
            ),
        ),
        "out-a",
    );
    // Host fallback already picked win-a in the close report; the frozen MRU
    // survivor excluding the closed win-b is still win-c.
    let closed = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)],
            vec!["win-b"],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.as_ref().expect("retained request");
    assert_eq!(request.id, "focus-4");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-c"
    );
    assert_eq!(request.issued_revision, 4);
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
    assert_eq!(request.output.0, "out-a");
    assert_eq!(request.workspace, view_a);
    // Truthful ingestion keeps the observed fallback committed; the frozen
    // target rides the retained lane, never the committed slot.
    assert_eq!(
        committed_focus(&engine, "out-a", &view_a).as_deref(),
        Some("win-a")
    );
}

#[test]
fn close_without_observed_focus_mints_known_request() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(
        &mut engine,
        &report(
            1,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let view_a = view_of(
        &accepted(
            &mut engine,
            &report(
                2,
                vec![
                    fact("win-a", "out-a", 0),
                    fact("win-b", "out-a", 100),
                    fact("win-c", "out-a", 200),
                ],
                vec![],
                "win-b",
                true,
                None,
                None,
            ),
        ),
        "out-a",
    );
    // Known no-client close report: the MRU survivor excluding win-b is
    // win-a, minted as the retained request.
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)],
            vec!["win-b"],
            "",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.as_ref().expect("retained request");
    assert_eq!(request.id, "focus-3");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    assert_eq!(request.issued_revision, 3);
    assert_eq!(request.workspace, view_a);
    assert_eq!(
        committed_focus(&engine, "out-a", &view_a).as_deref(),
        Some("win-a")
    );
}

#[test]
fn burst_reemits_stable_id_until_target_equality() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(
        &mut engine,
        &report(
            1,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    accepted(
        &mut engine,
        &report(
            2,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            vec![],
            "win-b",
            true,
            None,
            None,
        ),
    );
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)],
            vec!["win-b"],
            "",
            true,
            None,
            None,
        ),
    );
    let issued = closed.focus_request.clone().expect("retained request");
    assert_eq!(issued.id, "focus-3");
    assert_eq!(
        issued
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    // Unchanged known foreground across the burst: the identical row is
    // re-emitted, never reminted, with no publication dependency.
    let burst = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)],
            vec![],
            "",
            true,
            None,
            None,
        ),
    );
    assert_eq!(burst.focus_request, Some(issued));
    // Observed focus equals the target: satisfied, the lane retires.
    let satisfied = accepted(
        &mut engine,
        &report(
            5,
            vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    assert_eq!(satisfied.focus_request, None);
}

fn float_fact(window: &str, output: &str, x: i32) -> WindowFact {
    WindowFact {
        transient: Some(true),
        ..fact(window, output, x)
    }
}

struct FeedbackRow<'a> {
    id: &'a str,
    target: &'a str,
    revision: u64,
    setter: Option<crate::world_report::FrameSetter>,
    reason: VisibilityReason,
    pre: Option<&'a str>,
    post: Option<&'a str>,
    proven: bool,
}

fn feedback_row(args: FeedbackRow<'_>) -> FocusFeedback {
    FocusFeedback {
        id: args.id.to_owned(),
        target: Some(WindowId(args.target.to_owned())),
        revision: args.revision,
        disposition: match args.setter {
            Some(setter) => crate::world_report::FocusDisposition::Called {
                setter,
                reason: args.reason,
            },
            None => crate::world_report::FocusDisposition::NotCalled {
                reason: match args.reason {
                    VisibilityReason::Empty => crate::world_report::FocusNoCallReason::NoReason,
                    VisibilityReason::IdentityStale => {
                        crate::world_report::FocusNoCallReason::IdentityStale
                    }
                    VisibilityReason::ScopeHeld => {
                        crate::world_report::FocusNoCallReason::ScopeHeld
                    }
                    VisibilityReason::Unreadable => {
                        crate::world_report::FocusNoCallReason::Unreadable
                    }
                    VisibilityReason::Unsupported => {
                        crate::world_report::FocusNoCallReason::Unsupported
                    }
                    VisibilityReason::PreimageUnavailable => {
                        crate::world_report::FocusNoCallReason::PreimageUnavailable
                    }
                    VisibilityReason::ForegroundChanged => {
                        crate::world_report::FocusNoCallReason::ForegroundChanged
                    }
                    VisibilityReason::Fullscreen => {
                        crate::world_report::FocusNoCallReason::Fullscreen
                    }
                    VisibilityReason::Game => crate::world_report::FocusNoCallReason::Game,
                    VisibilityReason::ShowBlocked => {
                        crate::world_report::FocusNoCallReason::ShowBlocked
                    }
                    VisibilityReason::FocusUnproven => {
                        crate::world_report::FocusNoCallReason::ForegroundUnproven
                    }
                    VisibilityReason::Superseded => {
                        crate::world_report::FocusNoCallReason::Superseded
                    }
                    VisibilityReason::NativeRefused => {
                        crate::world_report::FocusNoCallReason::NativeRefused
                    }
                },
            },
        },
        pre: args.pre.map(|id| WindowId(id.to_owned())),
        post: args.post.map(|id| WindowId(id.to_owned())),
        foreground_proven: args.proven,
        arrival: Vec::new(),
        attempt_ms: 7,
    }
}

fn with_feedback(mut base: WorldReportV4, rows: Vec<FocusFeedback>) -> WorldReportV4 {
    base.focus_feedback = rows;
    base
}

/// Focus `order` in sequence on out-a over `windows`, then return the reply
/// that focused the last entry plus its logical view.
fn focus_sequence(
    engine: &mut WorldEngine,
    seq_start: u64,
    windows: &[WindowFact],
    order: &[&str],
) -> crate::world_report::WorldReplyV4 {
    let mut reply = None;
    for (index, focused) in order.iter().enumerate() {
        let seq = seq_start + index as u64;
        reply = Some(accepted(
            engine,
            &report(seq, windows.to_vec(), vec![], focused, true, None, None),
        ));
    }
    reply.expect("nonempty focus order")
}

#[test]
fn host_matching_frozen_winner_mints_no_request() {
    // Focus order A,C,B makes the frozen survivor win-c; the host fallback
    // already chose win-c, so the close satisfies with no request.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-c", "win-b"]);
    let closed = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)],
            vec!["win-b"],
            "win-c",
            true,
            None,
            None,
        ),
    );
    assert_eq!(closed.focus_request, None);
}

#[test]
fn close_on_second_output_ignores_first_output_local_focus() {
    // out-a sorts first and keeps its own local focus on win-a, but the
    // prior globally observed focus is win-o on out-b. The focused close
    // of win-o must mint the out-b MRU survivor win-n despite the
    // other-output fallback candidate winning local order.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-m", "out-b", 800),
        fact("win-n", "out-b", 900),
        fact("win-o", "out-b", 1000),
    ];
    focus_sequence(
        &mut engine,
        1,
        &windows,
        &["win-a", "win-m", "win-n", "win-o"],
    );
    let closed = accepted(
        &mut engine,
        &report(
            5,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-m", "out-b", 800),
                fact("win-n", "out-b", 900),
            ],
            vec!["win-o"],
            "win-m",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.as_ref().expect("retained request");
    assert_eq!(request.id, "focus-5");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-n"
    );
    assert_eq!(request.output.0, "out-b");
}

#[test]
fn later_focus_change_supersedes_without_resurrection() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-d", "out-a", 300),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]);
    let survivors = vec![fact("win-a", "out-a", 0), fact("win-d", "out-a", 300)];
    let minted = accepted(
        &mut engine,
        &report(3, survivors.clone(), vec!["win-b"], "", true, None, None),
    );
    let issued = minted.focus_request.clone().expect("retained request");
    assert_eq!(
        issued
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    // The first publication is skipped adapter-side; the identical row still
    // re-emits on the next unchanged ingress report.
    let skipped = accepted(
        &mut engine,
        &report(4, survivors.clone(), vec![], "", true, None, None),
    );
    assert_eq!(skipped.focus_request, Some(issued));
    // A later observed change to win-d supersedes before any native apply.
    let superseded = accepted(
        &mut engine,
        &report(5, survivors.clone(), vec![], "win-d", true, None, None),
    );
    assert_eq!(superseded.focus_request, None);
    // Later equality with the retired target cannot resurrect the request:
    // the prior global is win-d, and no new close cohort exists.
    let no_resurrection = accepted(
        &mut engine,
        &report(6, survivors, vec![], "win-a", true, None, None),
    );
    assert_eq!(no_resurrection.focus_request, None);
}

#[test]
fn unknown_close_mints_nothing_and_unknown_retires() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]);
    // Unknown foreground in the close report never originates a request.
    let unknown_close = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-a", "out-a", 0)],
            vec!["win-b"],
            "",
            false,
            None,
            None,
        ),
    );
    assert_eq!(unknown_close.focus_request, None);
}

#[test]
fn unknown_later_report_retires_known_request() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]);
    let survivors = vec![fact("win-a", "out-a", 0)];
    let minted = accepted(
        &mut engine,
        &report(3, survivors.clone(), vec!["win-b"], "", true, None, None),
    );
    assert!(minted.focus_request.is_some());
    let retired = accepted(
        &mut engine,
        &report(4, survivors, vec![], "", false, None, None),
    );
    assert_eq!(retired.focus_request, None);
}

#[test]
fn inline_command_supersedes_pending_request() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]);
    let survivors = vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)];
    let minted = accepted(
        &mut engine,
        &report(3, survivors.clone(), vec!["win-b"], "", true, None, None),
    );
    assert!(minted.focus_request.is_some());
    // An explicit focus command is a newer focus decision of another cause:
    // it supersedes the close row with a new explicit-command request.
    let superseded = accepted(
        &mut engine,
        &report(
            4,
            survivors,
            vec![],
            "",
            true,
            Some(4),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-c".to_owned())),
            }),
        ),
    );
    let request = superseded.focus_request.as_ref().expect("new request");
    assert_eq!(request.id, "focus-4");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-c"
    );
    assert_eq!(request.cause, FocusRequestCause::ExplicitCommand);
    assert_eq!(request.cmd_seq, Some(4));
}

#[test]
fn consumed_sequence_report_supersedes_pending_request() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    // Consume sequence 1 up front so a later repeat arrives consumed.
    accepted(
        &mut engine,
        &report(
            1,
            windows.clone(),
            vec![],
            "win-a",
            true,
            Some(1),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
            }),
        ),
    );
    focus_sequence(&mut engine, 2, &windows, &["win-a", "win-b"]);
    let survivors = vec![fact("win-a", "out-a", 0)];
    let minted = accepted(
        &mut engine,
        &report(4, survivors.clone(), vec!["win-b"], "", true, None, None),
    );
    assert!(minted.focus_request.is_some());
    // Repeating the consumed sequence reconciles only: no new focus
    // decision executes, so the retained request survives unchanged (Q1).
    // A consumed repeat publishes through the CommandConsumed outcome with
    // the same reply shape.
    let issued = minted.focus_request.clone().expect("retained request");
    let superseded = match engine
        .handle_report(
            &report(
                5,
                survivors,
                vec![],
                "",
                true,
                Some(1),
                Some(WorldCommand::Focus {
                    window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
                }),
            ),
            &[],
        )
        .0
    {
        WorldOutcome::Accepted(reply) | WorldOutcome::CommandConsumed(reply) => reply,
        other => panic!("expected accepted or consumed, got {other:?}"),
    };
    assert_eq!(superseded.focus_request, Some(issued));
}

#[test]
fn adopted_view_change_supersedes_pending_request() {
    use crate::world_report::{NativeObservation, NativeOccupancy, NativeWorkspaceFact};

    let mut engine = WorldEngine::new_test_host_owned("gen-1", "adapter-1").expect("generation");
    let native_report = |seq, windows: Vec<WindowFact>, closed, focused, current: &str| {
        let mut capture = report(seq, windows, closed, focused, true, None, None);
        capture.screens.truncate(1);
        for window in &mut capture.windows {
            window.native_workspace = NativeWorkspaceFact::Value("n0".to_owned());
            window.visibility.visible = Some(current == "n0");
        }
        capture.native = vec![NativeObservation {
            output: OutputId("out-a".to_owned()),
            native_order: vec!["n0".to_owned(), "n1".to_owned()],
            current_native: Some(current.to_owned()),
            occupancy: vec![
                NativeOccupancy {
                    native: "n0".to_owned(),
                    count: None,
                },
                NativeOccupancy {
                    native: "n1".to_owned(),
                    count: None,
                },
            ],
            current_known: true,
            detached_current: None,
        }];
        capture
    };
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    accepted(
        &mut engine,
        &native_report(1, windows.clone(), vec![], "win-a", "n0"),
    );
    accepted(
        &mut engine,
        &native_report(2, windows, vec![], "win-b", "n0"),
    );
    let survivors = vec![fact("win-a", "out-a", 0)];
    let minted = accepted(
        &mut engine,
        &native_report(3, survivors.clone(), vec!["win-b"], "", "n0"),
    );
    assert!(minted.focus_request.is_some());
    // A positively observed selector change hides the target with no
    // change in foreground. Snapshot-only hosts use the two native reads.
    let superseded = accepted(&mut engine, &native_report(4, survivors, vec![], "", "n1"));
    assert_ne!(view_of(&minted, "out-a"), view_of(&superseded, "out-a"));
    assert_eq!(superseded.focus_request, None);
}

#[test]
fn close_on_noncurrent_workspace_mints_no_request() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]);
    // The source workspace is no longer current: background reflow only.
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-elsewhere".to_owned());
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-a", "out-a", 0)],
            vec!["win-b"],
            "",
            true,
            None,
            None,
        ),
    );
    assert_eq!(closed.focus_request, None);
}

#[test]
fn minimized_target_retires_pending_request() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    let view_a = view_of(
        &focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]),
        "out-a",
    );
    let survivors = vec![fact("win-a", "out-a", 0)];
    let minted = accepted(
        &mut engine,
        &report(3, survivors, vec!["win-b"], "", true, None, None),
    );
    assert!(minted.focus_request.is_some());
    let mut minimized = fact("win-a", "out-a", 0);
    minimized.minimized = Some(true);
    minimized.rect = None;
    let retired = accepted(
        &mut engine,
        &report(4, vec![minimized], vec![], "", true, None, None),
    );
    assert_eq!(retired.focus_request, None);
    assert_eq!(view_of(&retired, "out-a"), view_a);
}

#[test]
fn hidden_target_retires_pending_request() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]);
    let survivors = vec![fact("win-a", "out-a", 0)];
    let minted = accepted(
        &mut engine,
        &report(3, survivors, vec!["win-b"], "", true, None, None),
    );
    assert!(minted.focus_request.is_some());
    let mut hidden = fact("win-a", "out-a", 0);
    hidden.host_hidden = Some(true);
    let retired = accepted(
        &mut engine,
        &report(4, vec![hidden], vec![], "", true, None, None),
    );
    assert_eq!(retired.focus_request, None);
}

#[test]
fn unreadable_source_scope_retires_pending_request() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]);
    let survivors = vec![fact("win-a", "out-a", 0)];
    let minted = accepted(
        &mut engine,
        &report(3, survivors.clone(), vec!["win-b"], "", true, None, None),
    );
    assert!(minted.focus_request.is_some());
    // An incomplete source screen holds the scope: the frozen winner is
    // fenced and the request retires without any alternate search.
    let mut held_report = report(4, survivors, vec![], "", true, None, None);
    held_report.screens = vec![
        ScreenReport {
            complete: false,
            ..screen("out-a", 0)
        },
        screen("out-b", 800),
    ];
    let retired = accepted(&mut engine, &held_report);
    assert_eq!(retired.focus_request, None);
}

#[test]
fn fullscreen_sibling_vetoes_pending_request_without_alternate() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]);
    // The frozen MRU survivor is win-c; the host fallback picks win-a.
    let mut guarded = fact("win-c", "out-a", 200);
    guarded.fullscreen = Some(true);
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-a", "out-a", 0), guarded],
            vec!["win-b"],
            "win-a",
            true,
            None,
            None,
        ),
    );
    // The unsafe fullscreen winner authorizes no request and no alternate
    // search: win-a is eligible but never substituted.
    assert_eq!(closed.focus_request, None);
}

#[test]
fn focused_fullscreen_game_change_retires_pending_request() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]);
    let survivors = vec![fact("win-a", "out-a", 0)];
    let minted = accepted(
        &mut engine,
        &report(3, survivors.clone(), vec!["win-b"], "", true, None, None),
    );
    assert!(minted.focus_request.is_some());
    // Focus moves to a fullscreen game: the later change supersedes under
    // the game pause, and the request retires.
    let mut game = fact("win-g", "out-a", 400);
    game.fullscreen = Some(true);
    game.privileged = Some(true);
    let mut gamed = survivors.clone();
    gamed.push(game);
    let retired = accepted(
        &mut engine,
        &report(4, gamed, vec![], "win-g", true, None, None),
    );
    assert_eq!(retired.focus_request, None);
}

#[test]
fn incomplete_inventory_close_mints_no_request() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]);
    let mut gapped = report(
        3,
        vec![fact("win-a", "out-a", 0)],
        vec!["win-b"],
        "",
        true,
        None,
        None,
    );
    gapped.inventory_complete = false;
    assert_eq!(accepted(&mut engine, &gapped).focus_request, None);
}

#[test]
fn bare_absence_and_unfocused_close_mint_no_request() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]);
    // Bare absence without an explicit close cohort never qualifies.
    let absent = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-a", "out-a", 0)],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    assert_eq!(absent.focus_request, None);
    // Closing an unfocused lifetime while the global focus rests elsewhere
    // never qualifies either.
    let unfocused = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("win-a", "out-a", 0)],
            vec!["win-b"],
            "win-a",
            true,
            None,
            None,
        ),
    );
    assert_eq!(unfocused.focus_request, None);
}

#[test]
fn duplicate_close_never_remints() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]);
    let survivors = vec![fact("win-a", "out-a", 0)];
    let minted = accepted(
        &mut engine,
        &report(3, survivors.clone(), vec!["win-b"], "", true, None, None),
    );
    let issued = minted.focus_request.clone().expect("retained request");
    // The duplicate close report carries no new evidence: the identical
    // row persists with no id renewal.
    let dup = accepted(
        &mut engine,
        &report(4, survivors, vec!["win-b"], "", true, None, None),
    );
    assert_eq!(dup.focus_request, Some(issued));
}

#[test]
fn focused_ordinary_float_close_selects_recency_survivor() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let tiles = vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)];
    let mut admitted = tiles.clone();
    admitted.push(float_fact("win-f", "out-a", 300));
    let before = focus_sequence(&mut engine, 1, &admitted, &["win-a", "win-f"]);
    let frame_before = |reply: &crate::world_report::WorldReplyV4, win: &str| {
        reply
            .windows
            .iter()
            .find(|row| row.lifetime.0 == win)
            .unwrap_or_else(|| panic!("missing row {win}"))
            .allocation
    };
    let closed = accepted(
        &mut engine,
        &report(3, tiles, vec!["win-f"], "", true, None, None),
    );
    // The ordinary float is not tiled-linked, yet its retained source home
    // still yields the recency survivor: win-a was focused before the
    // float, and win-c never was.
    let request = closed.focus_request.as_ref().expect("retained request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    assert_eq!(request.output.0, "out-a");
    for win in ["win-a", "win-c"] {
        assert_eq!(
            frame_before(&closed, win),
            frame_before(&before, win),
            "{win} tile frame unchanged"
        );
    }
}

#[test]
fn same_domain_float_fallback_corrects_to_recency_survivor() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut admitted = vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)];
    admitted.push(float_fact("win-f", "out-a", 300));
    focus_sequence(&mut engine, 1, &admitted, &["win-a", "win-c"]);
    // The host fallback lands on the same-domain float. Under the
    // pure-recency close rule (User 2026-12-25) the float is an eligible
    // survivor class but not the most recently used one (win-a was
    // focused, the float never was), so the bounded correction mints
    // win-a and records the float fallback for the ownership fence.
    // (Changed from the tiled-only rule, which minted nothing here.)
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-a", "out-a", 0), float_fact("win-f", "out-a", 300)],
            vec!["win-c"],
            "win-f",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.expect("recency survivor request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
}

#[test]
fn only_float_survivors_close_focuses_mru_float() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        float_fact("win-f1", "out-a", 0),
        float_fact("win-f2", "out-a", 100),
        fact("win-b", "out-a", 200),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-f1", "win-f2", "win-b"]);
    // Only ordinary floats survive the focused tile's close: the most
    // recently used float wins (the tiled-only rule minted nothing).
    let closed = accepted(
        &mut engine,
        &report(
            4,
            vec![
                float_fact("win-f1", "out-a", 0),
                float_fact("win-f2", "out-a", 100),
            ],
            vec!["win-b"],
            "",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.expect("float survivor request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-f2"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
    assert_eq!(request.output.0, "out-a");
}

#[test]
fn mixed_close_focuses_mru_float_over_older_tile() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        float_fact("win-f", "out-a", 100),
        fact("win-c", "out-a", 200),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-f", "win-c"]);
    // Most recent survivor is the float, even though the host fallback
    // landed on the older tile win-a (the tiled-only rule kept win-a).
    let closed = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("win-a", "out-a", 0), float_fact("win-f", "out-a", 100)],
            vec!["win-c"],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.expect("mru float request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-f"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
}

#[test]
fn unfocused_float_close_changes_nothing() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        float_fact("win-f", "out-a", 200),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]);
    // The closing float was never the globally focused window: no
    // request, and the resting focus on win-b is untouched.
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            vec!["win-f"],
            "win-b",
            true,
            None,
            None,
        ),
    );
    assert_eq!(closed.focus_request, None);
}

#[test]
fn dialog_close_focuses_parent_when_parent_is_mru() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut dialog = float_fact("win-d", "out-a", 200);
    dialog.window_type = Some(crate::world_report::WindowType::Dialog);
    dialog.owner = Some(WindowId("win-p".to_owned()));
    let windows = vec![
        fact("win-x", "out-a", 0),
        fact("win-p", "out-a", 100),
        dialog,
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-x", "win-p", "win-d"]);
    // The dialog's parent was focused immediately before it, so pure
    // recency returns focus to the parent (no dialog-specific rule).
    let closed = accepted(
        &mut engine,
        &report(
            4,
            windows[..2].to_vec(),
            vec!["win-d"],
            "",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.expect("parent survivor request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-p"
    );
}

#[test]
fn close_cohort_and_sequential_closes_walk_recency() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        float_fact("win-f1", "out-a", 100),
        float_fact("win-f2", "out-a", 200),
        fact("win-b", "out-a", 300),
    ];
    focus_sequence(
        &mut engine,
        1,
        &windows,
        &["win-a", "win-f1", "win-f2", "win-b"],
    );
    // Several closes in one report: the whole cohort (focused tile plus
    // the newest float) is excluded, leaving the next most recent float.
    let survivors = vec![
        fact("win-a", "out-a", 0),
        float_fact("win-f1", "out-a", 100),
    ];
    let closed = accepted(
        &mut engine,
        &report(
            5,
            survivors.clone(),
            vec!["win-b", "win-f2"],
            "",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.expect("cohort survivor request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-f1"
    );
    // The host applies it, then that float closes in the next report:
    // recency walks on to the tile.
    accepted(
        &mut engine,
        &report(6, survivors.clone(), vec![], "win-f1", true, None, None),
    );
    let closed = accepted(
        &mut engine,
        &report(
            7,
            vec![fact("win-a", "out-a", 0)],
            vec!["win-f1"],
            "",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.expect("sequential survivor request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
}

#[test]
fn sole_float_close_keeps_empty_workspace_with_no_request() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![float_fact("win-f", "out-a", 0)];
    let before = focus_sequence(&mut engine, 1, &windows, &["win-f"]);
    let view_before = view_of(&before, "out-a");
    let closed = accepted(
        &mut engine,
        &report(2, vec![], vec!["win-f"], "", true, None, None),
    );
    assert_eq!(closed.focus_request, None);
    assert_eq!(view_of(&closed, "out-a"), view_before);
}

#[test]
fn close_survivor_skips_minimised_and_sticky() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let sticky = WindowFact {
        sticky: Some(true),
        ..fact("win-s", "out-a", 300)
    };
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-m", "out-a", 100),
        sticky.clone(),
        fact("win-b", "out-a", 400),
    ];
    focus_sequence(
        &mut engine,
        1,
        &windows,
        &["win-a", "win-m", "win-s", "win-b"],
    );
    // By close time the more-recent survivors are minimised and sticky
    // respectively: both are excluded, leaving win-a. (A fullscreen
    // survivor is likewise excluded at freeze; with a fullscreen
    // sibling present the existing sibling fence would retire the
    // request at validation regardless.)
    let mut minimized = fact("win-m", "out-a", 100);
    minimized.minimized = Some(true);
    minimized.rect = None;
    let closed = accepted(
        &mut engine,
        &report(
            5,
            vec![fact("win-a", "out-a", 0), minimized, sticky],
            vec!["win-b"],
            "",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.expect("eligible survivor request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
}

#[test]
fn close_after_restart_without_recency_uses_tiled_return_order() {
    // A fresh engine has no recency beyond the one observed focus: the
    // survivor falls back to the existing tiled view-return order.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
    ];
    accepted(
        &mut engine,
        &report(1, windows, vec![], "win-b", true, None, None),
    );
    let closed = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)],
            vec!["win-b"],
            "",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.expect("restart fallback request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-c"
    );
}

#[test]
fn unminimised_then_focused_window_wins_next_close() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-m", "out-a", 100),
        fact("win-b", "out-a", 200),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-m", "win-b"]);
    // win-m is minimised by the time win-b closes: skipped for win-a.
    let mut minimized = fact("win-m", "out-a", 100);
    minimized.minimized = Some(true);
    minimized.rect = None;
    let closed = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("win-a", "out-a", 0), minimized],
            vec!["win-b"],
            "",
            true,
            None,
            None,
        ),
    );
    assert_eq!(
        closed
            .focus_request
            .expect("survivor request")
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    // win-m returns unminimised and is focused, then win-a again; when
    // win-a closes, the unminimised win-m is the most recent survivor.
    let restored = vec![fact("win-a", "out-a", 0), fact("win-m", "out-a", 100)];
    focus_sequence(&mut engine, 5, &restored, &["win-a", "win-m", "win-a"]);
    let closed = accepted(
        &mut engine,
        &report(
            8,
            vec![fact("win-m", "out-a", 100)],
            vec!["win-a"],
            "",
            true,
            None,
            None,
        ),
    );
    assert_eq!(
        closed
            .focus_request
            .expect("survivor request")
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-m"
    );
}

#[test]
fn recency_survivor_stays_on_closing_display_after_interleaved_focus() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a1", "out-a", 0),
        fact("win-a2", "out-a", 100),
        fact("win-x", "out-b", 800),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a1", "win-x", "win-a2"]);
    // Focus on the other display in between does not disturb out-a's
    // own recency subsequence: win-a1 survives win-a2's close.
    let closed = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("win-a1", "out-a", 0), fact("win-x", "out-b", 800)],
            vec!["win-a2"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.expect("same-display survivor request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a1"
    );
    assert_eq!(request.output.0, "out-a");
}

#[test]
fn other_output_cross_display_fallback_mints_same_display_survivor() {
    // Deliberately reversed: the host fallback crossed displays, and the
    // approved behaviour corrects back to the same-display MRU survivor.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-c", "out-a", 200),
        fact("win-x", "out-b", 800),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-c"]);
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-a", "out-a", 0), fact("win-x", "out-b", 800)],
            vec!["win-c"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.expect("same-display survivor request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
    assert_eq!(request.output.0, "out-a");
}

#[test]
fn other_output_fallback_reverse_direction_mints() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-x", "out-b", 800),
        fact("win-y", "out-b", 900),
        fact("win-a", "out-a", 0),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-y", "win-x"]);
    // Focused close on out-b, host fallback crossed to out-a: the
    // correction targets the out-b MRU survivor.
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-y", "out-b", 900), fact("win-a", "out-a", 0)],
            vec!["win-x"],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.expect("same-display survivor request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-y"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
    assert_eq!(request.output.0, "out-b");
}

#[test]
fn other_output_fallback_picks_mru_of_several_survivors() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
        fact("win-x", "out-b", 800),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b", "win-c"]);
    // Layout order would pick win-a; MRU after the close is win-b.
    let closed = accepted(
        &mut engine,
        &report(
            4,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-x", "out-b", 800),
            ],
            vec!["win-c"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.expect("MRU survivor request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
}

#[test]
fn other_output_float_fallback_still_mints() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut windows = vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)];
    windows.push(float_fact("win-f", "out-b", 900));
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-c"]);
    // A float fallback on the other output is "otherwise" only for the
    // other-output branch: the same-display correction still mints.
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-a", "out-a", 0), float_fact("win-f", "out-b", 900)],
            vec!["win-c"],
            "win-f",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.expect("same-display survivor request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
}

#[test]
fn other_output_cursor_moved_onto_fallback_yields_to_user() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
        fact("win-x", "out-b", 800),
    ];
    let mut first = report(1, windows.clone(), vec![], "win-a", true, None, None);
    first.cursor = Some((850, 10));
    accepted(&mut engine, &first);
    let mut second = report(2, windows.clone(), vec![], "win-c", true, None, None);
    second.cursor = Some((850, 10));
    accepted(&mut engine, &second);
    // The cursor moved onto the other-display fallback in the close
    // report itself: a same-capture click, so the user wins.
    let mut closed = report(
        3,
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            fact("win-x", "out-b", 800),
        ],
        vec!["win-c"],
        "win-x",
        true,
        None,
        None,
    );
    closed.cursor = Some((900, 10));
    closed.cursor_hit = Some(WindowId("win-x".to_owned()));
    let reply = accepted(&mut engine, &closed);
    assert!(
        reply
            .focus_request
            .as_ref()
            .is_none_or(|req| req.cause != FocusRequestCause::PositiveClose),
        "moved cursor yields: {reply:?}"
    );
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("win-x".to_owned())),
        "the logical cursor ends on the user's window"
    );
}

#[test]
fn other_output_resting_cursor_over_fallback_still_mints() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-c", "out-a", 200),
        fact("win-x", "out-b", 800),
    ];
    let mut first = report(1, windows.clone(), vec![], "win-a", true, None, None);
    first.cursor = Some((900, 10));
    accepted(&mut engine, &first);
    let mut second = report(2, windows.clone(), vec![], "win-c", true, None, None);
    second.cursor = Some((900, 10));
    accepted(&mut engine, &second);
    // Cursor already resting over win-x before the close: no motion in
    // the close report, so the host's cross-display jump is corrected.
    let mut closed = report(
        3,
        vec![fact("win-a", "out-a", 0), fact("win-x", "out-b", 800)],
        vec!["win-c"],
        "win-x",
        true,
        None,
        None,
    );
    closed.cursor = Some((900, 10));
    closed.cursor_hit = Some(WindowId("win-x".to_owned()));
    let reply = accepted(&mut engine, &closed);
    let request = reply.focus_request.expect("same-display survivor request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
}

#[test]
fn other_output_same_window_motion_over_fallback_still_mints() {
    // The prior accepted reports already name win-x under the cursor
    // (the truthful hit every adapter now rides), and the close report
    // merely moves the pointer inside win-x. That is not an entry onto
    // the fallback, so it is no user choice: the host's cross-display
    // jump is still corrected to the same-display survivor.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-c", "out-a", 200),
        fact("win-x", "out-b", 800),
    ];
    let mut first = report(1, windows.clone(), vec![], "win-a", true, None, None);
    first.cursor = Some((900, 10));
    first.cursor_hit = Some(WindowId("win-x".to_owned()));
    accepted(&mut engine, &first);
    let mut second = report(2, windows.clone(), vec![], "win-c", true, None, None);
    second.cursor = Some((900, 10));
    second.cursor_hit = Some(WindowId("win-x".to_owned()));
    accepted(&mut engine, &second);
    let mut closed = report(
        3,
        vec![fact("win-a", "out-a", 0), fact("win-x", "out-b", 800)],
        vec!["win-c"],
        "win-x",
        true,
        None,
        None,
    );
    closed.cursor = Some((950, 10));
    closed.cursor_hit = Some(WindowId("win-x".to_owned()));
    let reply = accepted(&mut engine, &closed);
    let request = reply.focus_request.expect("same-display survivor request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
}

#[test]
fn other_output_seed_after_missing_sample_still_mints() {
    // Guarded close attribution under the seed rule: the report
    // before the close carries no cursor sample (unknown, not an
    // observed position), so the close report's first usable sample
    // only seeds the preceding pair. It is not entry evidence onto
    // the fallback, and the cross-display jump is still corrected.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-c", "out-a", 200),
        fact("win-x", "out-b", 800),
    ];
    let mut first = report(1, windows.clone(), vec![], "win-a", true, None, None);
    first.cursor = Some((900, 10));
    first.cursor_hit = Some(WindowId("win-x".to_owned()));
    accepted(&mut engine, &first);
    // No usable sample on the report that puts win-c in foreground.
    let mut second = report(2, windows.clone(), vec![], "win-c", true, None, None);
    second.cursor = None;
    second.cursor_hit = None;
    accepted(&mut engine, &second);
    let mut closed = report(
        3,
        vec![fact("win-a", "out-a", 0), fact("win-x", "out-b", 800)],
        vec!["win-c"],
        "win-x",
        true,
        None,
        None,
    );
    closed.cursor = Some((950, 10));
    closed.cursor_hit = Some(WindowId("win-x".to_owned()));
    let reply = accepted(&mut engine, &closed);
    let request = reply.focus_request.expect("same-display survivor request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
}

#[test]
fn other_output_focus_events_yield_to_user() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
        fact("win-x", "out-b", 800),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-c"]);
    // A complete interval activated win-x after a different live window
    // in this same report: the click wins, no correction mints.
    let mut closed = report(
        3,
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            fact("win-x", "out-b", 800),
        ],
        vec!["win-c"],
        "win-x",
        true,
        None,
        None,
    );
    closed.focus_changes = Some(crate::world_report::FocusChanges {
        after: Some(engine.state_revision()),
        events: Some(vec![
            crate::world_report::FocusChange::Foreground {
                win: Some(WindowId("win-a".to_owned())),
            },
            crate::world_report::FocusChange::Foreground {
                win: Some(WindowId("win-x".to_owned())),
            },
        ]),
    });
    let reply = accepted(&mut engine, &closed);
    assert!(
        reply
            .focus_request
            .as_ref()
            .is_none_or(|req| req.cause != FocusRequestCause::PositiveClose),
        "event-evidenced click yields: {reply:?}"
    );
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("win-x".to_owned())),
        "the logical cursor ends on the user's window"
    );
}

fn fullscreen_fact(window: &str, output: &str, x: i32) -> WindowFact {
    let mut row = fact(window, output, x);
    row.fullscreen = Some(true);
    row
}

/// The published row for a fullscreen fallback keeps its output and
/// carries no fullscreen-off state target: routing focus elsewhere
/// never changes the fallback's fullscreen/shown state.
fn assert_fullscreen_published_unchanged(
    reply: &crate::world_report::WorldReplyV4,
    window: &str,
    output: &str,
) {
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .unwrap_or_else(|| panic!("published row for {window}"));
    assert_eq!(row.output.0, output, "{window} stays on its own output");
    assert!(
        row.state
            .iter()
            .all(|target| { !(target.property == StateProperty::Fullscreen && !target.value) }),
        "{window} carries no fullscreen-off target: {:?}",
        row.state
    );
}

#[test]
fn other_output_fullscreen_fallback_mints_survivor_any_host() {
    // Incapable (default) host with an eligible same-display survivor:
    // the desktop's jump to a fullscreen window on another display is
    // corrected to the survivor on every host. The fallback's
    // fullscreen state is published unchanged, the request re-emits
    // while the fallback is unchanged, and a later user focus wins.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-c", "out-a", 200),
        fact("win-x", "out-b", 800),
        fact("win-y", "out-b", 900),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-c"]);
    let survivors = vec![
        fact("win-a", "out-a", 0),
        fullscreen_fact("win-x", "out-b", 800),
        fact("win-y", "out-b", 900),
    ];
    let closed = accepted(
        &mut engine,
        &report(
            3,
            survivors.clone(),
            vec!["win-c"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    let request = closed
        .focus_request
        .clone()
        .expect("same-display survivor over other-output fullscreen fallback");
    assert_eq!(
        request.target,
        crate::world_report::FocusTarget::Window(WindowId("win-a".to_owned()))
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
    assert_eq!(request.output.0, "out-a");
    assert_fullscreen_published_unchanged(&closed, "win-x", "out-b");
    // Unchanged fullscreen foreground: the identical request re-emits.
    let retained = accepted(
        &mut engine,
        &report(4, survivors.clone(), vec![], "win-x", true, None, None),
    );
    assert_eq!(
        retained.focus_request.as_ref().map(|req| req.id.clone()),
        Some(request.id.clone()),
        "survivor request retained while fullscreen fallback is unchanged"
    );
    // A later user focus change supersedes the mint.
    let clicked = accepted(
        &mut engine,
        &report(5, survivors, vec![], "win-y", true, None, None),
    );
    assert_eq!(clicked.focus_request, None, "later user choice wins");
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("win-y".to_owned()))
    );
}

#[test]
fn other_output_fullscreen_survivor_refused_feedback_retires_to_observed() {
    // Cross-display survivor request over a stable bound fullscreen
    // fallback (win-x on out-b). A correlated Called/Refused/Empty
    // row with the fullscreen foreground unchanged at pre and post
    // retires the request; the next implicit shortcut then resolves
    // to the observed fullscreen window, not the survivor.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-c", "out-a", 200),
        fact("win-x", "out-b", 800),
        fact("win-y", "out-b", 900),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-c"]);
    let survivors = vec![
        fact("win-a", "out-a", 0),
        fullscreen_fact("win-x", "out-b", 800),
        fact("win-y", "out-b", 900),
    ];
    let closed = accepted(
        &mut engine,
        &report(
            3,
            survivors.clone(),
            vec!["win-c"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    let request = closed
        .focus_request
        .clone()
        .expect("survivor over other-output fullscreen fallback");
    assert_eq!(
        request.target,
        crate::world_report::FocusTarget::Window(WindowId("win-a".to_owned()))
    );
    let refused = accepted(
        &mut engine,
        &with_feedback(
            report(4, survivors.clone(), vec![], "win-x", true, None, None),
            vec![feedback_row(FeedbackRow {
                id: &request.id,
                target: "win-a",
                revision: request.issued_revision,
                setter: Some(crate::world_report::FrameSetter::Refused),
                reason: VisibilityReason::Empty,
                pre: Some("win-x"),
                post: Some("win-x"),
                proven: true,
            })],
        ),
    );
    assert_eq!(
        refused.focus_request, None,
        "refused survivor request retires"
    );
    assert!(engine.world.focus.pending_focus.is_none());
    assert_fullscreen_published_unchanged(&refused, "win-x", "out-b");
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-x".to_owned())),
        "observed fullscreen owns the subject after retirement, not the survivor"
    );
    // Meaningful command: an implicit rightward focus shortcut
    // resolves its CurrentFocus subject to the observed fullscreen
    // win-x (asserted above) and is refused on that subject — a
    // fullscreen window is never a directional tiling subject, and
    // no cmd_seq-9 explicit decision is minted from it.
    let (after_probe, settlements) = run_batched(
        &mut engine,
        &report(5, survivors, vec![], "win-x", true, None, None),
        &[BatchedCommand::new(9, implicit_focus_dir("right"))],
    );
    assert_eq!(settlements.len(), 1);
    assert!(
        matches!(settlements[0].disposition, CommandDisposition::Refused(_)),
        "implicit shortcut resolved to observed fullscreen win-x and refused there; got {:?}",
        settlements[0].disposition
    );
    assert!(
        after_probe
            .focus_request
            .as_ref()
            .is_none_or(|req| req.cmd_seq != Some(9)),
        "no explicit decision executed from the survivor; got {:?}",
        after_probe.focus_request
    );
}

#[test]
fn other_output_fullscreen_later_interval_return_to_fallback_supersedes() {
    // Later user choice returning to the ORIGINAL fullscreen
    // fallback (win-x) via a complete focus interval — not a click
    // on a third window — supersedes the retained survivor request.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-c", "out-a", 200),
        fact("win-x", "out-b", 800),
        fact("win-y", "out-b", 900),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-c"]);
    let survivors = vec![
        fact("win-a", "out-a", 0),
        fullscreen_fact("win-x", "out-b", 800),
        fact("win-y", "out-b", 900),
    ];
    let closed = accepted(
        &mut engine,
        &report(
            3,
            survivors.clone(),
            vec!["win-c"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    assert!(
        closed.focus_request.is_some(),
        "setup: survivor minted over win-x"
    );
    let mut returned = report(4, survivors, vec![], "win-x", true, None, None);
    returned.focus_changes = Some(crate::world_report::FocusChanges {
        after: Some(engine.state_revision()),
        events: Some(vec![
            crate::world_report::FocusChange::Foreground {
                win: Some(WindowId("win-y".to_owned())),
            },
            crate::world_report::FocusChange::Foreground {
                win: Some(WindowId("win-x".to_owned())),
            },
        ]),
    });
    let reply = accepted(&mut engine, &returned);
    assert_eq!(
        reply.focus_request, None,
        "interval return to the original fullscreen fallback wins"
    );
    assert!(engine.world.focus.pending_focus.is_none());
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("win-x".to_owned()))
    );
    assert_fullscreen_published_unchanged(&reply, "win-x", "out-b");
}

#[test]
fn other_output_fullscreen_fallback_mints_survivor_on_clear_capable_host() {
    // Clear-capable host with an eligible survivor: the survivor
    // window wins, never a clear, over an other-output fullscreen
    // fallback. Published fullscreen state is unchanged.
    let mut engine = clear_capable_engine();
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-c", "out-a", 200),
        fact("win-x", "out-b", 800),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-c"]);
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![
                fact("win-a", "out-a", 0),
                fullscreen_fact("win-x", "out-b", 800),
            ],
            vec!["win-c"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    let request = closed
        .focus_request
        .clone()
        .expect("survivor over other-output fullscreen fallback");
    assert_eq!(
        request.target,
        crate::world_report::FocusTarget::Window(WindowId("win-a".to_owned()))
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
    assert_fullscreen_published_unchanged(&closed, "win-x", "out-b");
}

#[test]
fn other_output_fullscreen_cursor_evidence_yields_survivor() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-c", "out-a", 200),
        fact("win-x", "out-b", 800),
    ];
    let mut first = report(1, windows.clone(), vec![], "win-a", true, None, None);
    first.cursor = Some((850, 10));
    accepted(&mut engine, &first);
    let mut second = report(2, windows.clone(), vec![], "win-c", true, None, None);
    second.cursor = Some((850, 10));
    accepted(&mut engine, &second);
    // Cursor moved onto the fullscreen fallback in the close report:
    // same-capture user choice, so no survivor correction mints.
    let mut closed = report(
        3,
        vec![
            fact("win-a", "out-a", 0),
            fullscreen_fact("win-x", "out-b", 800),
        ],
        vec!["win-c"],
        "win-x",
        true,
        None,
        None,
    );
    closed.cursor = Some((900, 10));
    closed.cursor_hit = Some(WindowId("win-x".to_owned()));
    let reply = accepted(&mut engine, &closed);
    assert!(
        reply
            .focus_request
            .as_ref()
            .is_none_or(|req| req.cause != FocusRequestCause::PositiveClose),
        "moved cursor yields: {reply:?}"
    );
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("win-x".to_owned()))
    );
    assert_fullscreen_published_unchanged(&reply, "win-x", "out-b");
}

#[test]
fn other_output_fullscreen_interval_evidence_yields_survivor() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-c", "out-a", 200),
        fact("win-x", "out-b", 800),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-c"]);
    // A complete interval activated the fullscreen fallback after a
    // different live window in this same report: user choice wins.
    let mut closed = report(
        3,
        vec![
            fact("win-a", "out-a", 0),
            fullscreen_fact("win-x", "out-b", 800),
        ],
        vec!["win-c"],
        "win-x",
        true,
        None,
        None,
    );
    closed.focus_changes = Some(crate::world_report::FocusChanges {
        after: Some(engine.state_revision()),
        events: Some(vec![
            crate::world_report::FocusChange::Foreground {
                win: Some(WindowId("win-a".to_owned())),
            },
            crate::world_report::FocusChange::Foreground {
                win: Some(WindowId("win-x".to_owned())),
            },
        ]),
    });
    let reply = accepted(&mut engine, &closed);
    assert!(
        reply
            .focus_request
            .as_ref()
            .is_none_or(|req| req.cause != FocusRequestCause::PositiveClose),
        "interval-evidenced click yields: {reply:?}"
    );
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("win-x".to_owned()))
    );
    assert_fullscreen_published_unchanged(&reply, "win-x", "out-b");
}

#[test]
fn same_display_recorded_float_fallback_turning_fullscreen_retires() {
    // Discriminator for the game-pause exemption scope: the recorded
    // fallback here is a SAME-display ordinary float (recorded via
    // same-display eligibility, not an other-output jump). When that
    // exact window turns fullscreen while the survivor request is
    // retained, the exemption must not apply and the request retires.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut admitted = vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)];
    admitted.push(float_fact("win-f", "out-a", 300));
    focus_sequence(&mut engine, 1, &admitted, &["win-a", "win-c"]);
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-a", "out-a", 0), float_fact("win-f", "out-a", 300)],
            vec!["win-c"],
            "win-f",
            true,
            None,
            None,
        ),
    );
    let request = closed
        .focus_request
        .expect("recency survivor over same-display float fallback");
    assert_eq!(
        request.target,
        crate::world_report::FocusTarget::Window(WindowId("win-a".to_owned()))
    );
    assert_eq!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .and_then(|pending| pending.recorded_fallback.as_ref()),
        Some(&WindowId("win-f".to_owned())),
        "setup: the same-display float is the recorded fallback"
    );
    // The recorded float turns fullscreen in place, still focused.
    let mut turned = float_fact("win-f", "out-a", 300);
    turned.fullscreen = Some(true);
    let retired = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("win-a", "out-a", 0), turned],
            vec![],
            "win-f",
            true,
            None,
            None,
        ),
    );
    assert_eq!(
        retired.focus_request, None,
        "same-display recorded fallback turning fullscreen retires the survivor"
    );
    assert!(engine.world.focus.pending_focus.is_none());
}

#[test]
fn same_display_recorded_float_moving_cross_display_then_fullscreen_retires() {
    // Provenance discriminator: the recorded fallback originates as a
    // SAME-display ordinary float. It then moves to the other display
    // (out-b) and turns fullscreen while still focused. The
    // game-pause exemption requires a cross-output ORIGIN, so the
    // retained survivor request must retire here even though the
    // fallback now resolves cross-display; the fallback keeps focus.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut admitted = vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)];
    admitted.push(float_fact("win-f", "out-a", 300));
    focus_sequence(&mut engine, 1, &admitted, &["win-a", "win-c"]);
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-a", "out-a", 0), float_fact("win-f", "out-a", 300)],
            vec!["win-c"],
            "win-f",
            true,
            None,
            None,
        ),
    );
    let request = closed
        .focus_request
        .expect("recency survivor over same-display float fallback");
    assert_eq!(
        request.target,
        crate::world_report::FocusTarget::Window(WindowId("win-a".to_owned()))
    );
    assert_eq!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .and_then(|pending| pending.recorded_fallback.as_ref()),
        Some(&WindowId("win-f".to_owned())),
        "setup: the same-display float is the recorded fallback"
    );
    // The recorded float moves cross-display and turns fullscreen in
    // place, still the focused foreground.
    let mut moved = float_fact("win-f", "out-b", 800);
    moved.fullscreen = Some(true);
    let retired = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("win-a", "out-a", 0), moved],
            vec![],
            "win-f",
            true,
            None,
            None,
        ),
    );
    assert_eq!(
        retired.focus_request, None,
        "same-display-origin recorded fallback now fullscreen cross-display retires the survivor"
    );
    assert!(engine.world.focus.pending_focus.is_none());
    assert_eq!(
        engine.world.staged.observation.focused_global, "win-f",
        "the fallback keeps focus"
    );
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-f".to_owned())),
        "the observed fallback owns the subject after retirement"
    );
    assert_fullscreen_published_unchanged(&retired, "win-f", "out-b");
}

#[test]
fn same_output_fullscreen_fallback_keeps_veto_survivor() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-c", "out-a", 200),
        fact("win-x", "out-a", 800),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-c"]);
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![
                fact("win-a", "out-a", 0),
                fullscreen_fact("win-x", "out-a", 800),
            ],
            vec!["win-c"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    assert_eq!(
        closed.focus_request, None,
        "same-output fullscreen fallback keeps the fence"
    );
}

#[test]
fn unknown_output_fullscreen_fallback_keeps_veto_survivor() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-c"]);
    // No retained home and no fact output: the fullscreen fallback's
    // output cannot be determined, so the veto stands.
    let mut unplaced = fullscreen_fact("win-z", "out-b", 800);
    unplaced.output = None;
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-a", "out-a", 0), unplaced],
            vec!["win-c"],
            "win-z",
            true,
            None,
            None,
        ),
    );
    assert_eq!(closed.focus_request, None);
}

#[test]
fn other_output_later_click_supersedes_minted_request() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-x", "out-b", 800),
        fact("win-y", "out-b", 900),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]);
    let survivors = vec![
        fact("win-a", "out-a", 0),
        fact("win-x", "out-b", 800),
        fact("win-y", "out-b", 900),
    ];
    let minted = accepted(
        &mut engine,
        &report(
            3,
            survivors.clone(),
            vec!["win-b"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    let request = minted.focus_request.expect("same-display survivor request");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    // A real user focus change in a later report supersedes the mint.
    let clicked = accepted(
        &mut engine,
        &report(4, survivors, vec![], "win-y", true, None, None),
    );
    assert_eq!(clicked.focus_request, None);
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("win-y".to_owned()))
    );
}

#[test]
fn non_focused_close_with_other_output_fallback_changes_nothing() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-x", "out-b", 800),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-b", "win-a"]);
    // win-b was not focused when it closed: no close lane originates.
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-a", "out-a", 0), fact("win-x", "out-b", 800)],
            vec!["win-b"],
            "win-a",
            true,
            None,
            None,
        ),
    );
    assert_eq!(closed.focus_request, None);
}

#[test]
fn other_output_fallback_unknown_output_keeps_veto() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-c"]);
    // No retained home and no fact output: the fallback output cannot be
    // determined, so today's veto stands.
    let mut unplaced = fact("win-z", "out-b", 800);
    unplaced.output = None;
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-a", "out-a", 0), unplaced],
            vec!["win-c"],
            "win-z",
            true,
            None,
            None,
        ),
    );
    assert_eq!(closed.focus_request, None);
}

fn host_owned_fact(window: &str, output: &str, x: i32, native: &str) -> WindowFact {
    let mut row = fact(window, output, x);
    row.native_workspace = crate::world_report::NativeWorkspaceFact::Value(native.to_owned());
    row
}

fn host_owned_windows() -> Vec<(WindowFact, &'static str)> {
    let mut float_row = host_owned_fact("win-f", "out-b", 900, "m1");
    float_row.transient = Some(true);
    let mut sticky_row = host_owned_fact("win-s", "out-b", 1000, "m0");
    sticky_row.sticky = Some(true);
    vec![
        (host_owned_fact("win-a", "out-a", 0, "n0"), "n0"),
        (host_owned_fact("win-b", "out-a", 100, "n0"), "n0"),
        (host_owned_fact("win-c", "out-a", 200, "n0"), "n0"),
        (host_owned_fact("win-x", "out-b", 800, "m0"), "m0"),
        (float_row, "m1"),
        (sticky_row, "m0"),
    ]
}

fn host_owned_report(
    seq: u64,
    windows: Vec<(WindowFact, &'static str)>,
    closed: Vec<&str>,
    focused: &str,
    current_a: &str,
    current_b: &str,
) -> WorldReportV4 {
    use crate::world_report::{NativeObservation, NativeOccupancy};
    let rows: Vec<WindowFact> = windows
        .into_iter()
        .map(|(mut row, native)| {
            let current = if row.output.as_ref().is_some_and(|out| out.0 == "out-b") {
                current_b
            } else {
                current_a
            };
            row.visibility.visible = Some(native == current);
            row
        })
        .collect();
    let mut capture = report(seq, rows, closed, focused, true, None, None);
    let native_row = |output: &str, natives: &[&str], current: &str| NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: natives.iter().map(|n| n.to_string()).collect(),
        current_native: Some(current.to_owned()),
        occupancy: natives
            .iter()
            .map(|n| NativeOccupancy {
                native: n.to_string(),
                count: None,
            })
            .collect(),
        current_known: true,
        detached_current: None,
    };
    capture.native = vec![
        native_row("out-a", &["n0", "n1"], current_a),
        native_row("out-b", &["m0", "m1"], current_b),
    ];
    capture
}

fn host_owned_survivors() -> Vec<(WindowFact, &'static str)> {
    host_owned_windows()
        .into_iter()
        .filter(|(row, _)| row.window.0 != "win-c")
        .collect()
}

fn host_owned_cross_output_mint() -> WorldEngine {
    let mut engine = WorldEngine::new_test_host_owned("gen-1", "adapter-1").expect("generation");
    let windows = host_owned_windows();
    // Focus the float once (on its own shown workspace) so its later
    // click cannot supersede through first-focus admission.
    accepted(
        &mut engine,
        &host_owned_report(1, windows.clone(), vec![], "win-f", "n0", "m1"),
    );
    accepted(
        &mut engine,
        &host_owned_report(2, windows.clone(), vec![], "win-a", "n0", "m0"),
    );
    accepted(
        &mut engine,
        &host_owned_report(3, windows.clone(), vec![], "win-c", "n0", "m0"),
    );
    let survivors: Vec<_> = windows
        .into_iter()
        .filter(|(row, _)| row.window.0 != "win-c")
        .collect();
    let minted = accepted(
        &mut engine,
        &host_owned_report(4, survivors, vec!["win-c"], "win-x", "n0", "m0"),
    );
    let request = minted.focus_request.expect("cross-output mint");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
    engine
}

#[test]
fn cross_output_mint_retires_on_later_float_click_noncurrent_workspace() {
    let mut engine = host_owned_cross_output_mint();
    let windows = host_owned_survivors();
    // The recorded cross-output fallback is still focused: retained.
    let kept = accepted(
        &mut engine,
        &host_owned_report(5, windows.clone(), vec![], "win-x", "n0", "m0"),
    );
    assert!(kept.focus_request.is_some(), "recorded fallback retained");
    // A later click on a float over on the other display's non-current
    // workspace supersedes: the exemption covers only the recorded id.
    // Force out-b's selected view elsewhere so the retire pass cannot
    // supersede on activation grounds; only publish validation can.
    engine
        .world
        .workspace
        .views
        .insert("out-b".to_owned(), "ws-elsewhere".to_owned());
    let clicked = accepted(
        &mut engine,
        &host_owned_report(6, windows, vec![], "win-f", "n0", "m0"),
    );
    assert_eq!(clicked.focus_request, None, "later float click supersedes");
}

#[test]
fn cross_output_mint_retires_on_later_sticky_click() {
    let mut engine = host_owned_cross_output_mint();
    let clicked = accepted(
        &mut engine,
        &host_owned_report(5, host_owned_survivors(), vec![], "win-s", "n0", "m0"),
    );
    assert_eq!(clicked.focus_request, None, "later sticky click supersedes");
}

#[test]
fn cross_output_mint_retires_on_later_fullscreen_click() {
    let mut engine = host_owned_cross_output_mint();
    let mut windows = host_owned_survivors();
    let mut fullscreen = host_owned_fact("win-y", "out-b", 1100, "m0");
    fullscreen.fullscreen = Some(true);
    windows.push((fullscreen, "m0"));
    let clicked = accepted(
        &mut engine,
        &host_owned_report(5, windows, vec![], "win-y", "n0", "m0"),
    );
    assert_eq!(
        clicked.focus_request, None,
        "later fullscreen click supersedes"
    );
}

#[test]
fn same_output_mint_never_exempts_later_float_click() {
    let mut engine = WorldEngine::new_test_host_owned("gen-1", "adapter-1").expect("generation");
    let windows = host_owned_windows();
    accepted(
        &mut engine,
        &host_owned_report(1, windows.clone(), vec![], "win-a", "n0", "m0"),
    );
    accepted(
        &mut engine,
        &host_owned_report(2, windows.clone(), vec![], "win-b", "n0", "m0"),
    );
    accepted(
        &mut engine,
        &host_owned_report(3, windows.clone(), vec![], "win-c", "n0", "m0"),
    );
    // Eligible same-domain fallback win-a: the mint records no
    // cross-output fallback, so publish validation never exempts it.
    let survivors: Vec<_> = windows
        .clone()
        .into_iter()
        .filter(|(row, _)| row.window.0 != "win-c")
        .collect();
    let minted = accepted(
        &mut engine,
        &host_owned_report(4, survivors, vec!["win-c"], "win-a", "n0", "m0"),
    );
    let request = minted.focus_request.expect("same-output mint");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
    let clicked = accepted(
        &mut engine,
        &host_owned_report(5, host_owned_survivors(), vec![], "win-f", "n0", "m0"),
    );
    assert_eq!(
        clicked.focus_request, None,
        "same-output mint has no exemption for a later float click"
    );
}

#[test]
fn sole_close_keeps_empty_workspace_with_no_request() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let view_a = view_of(
        &accepted(
            &mut engine,
            &report(
                1,
                vec![fact("win-a", "out-a", 0)],
                vec![],
                "win-a",
                true,
                None,
                None,
            ),
        ),
        "out-a",
    );
    // Sole close on a single shown workspace: no member request, the shown
    // empty workspace and its focused-output intent stay put.
    let closed = accepted(
        &mut engine,
        &report(2, Vec::new(), vec!["win-a"], "", true, None, None),
    );
    assert_eq!(closed.focus_request, None);
    assert_eq!(view_of(&closed, "out-a"), view_a);
    assert!(
        closed.windows.iter().all(|row| row.output.0 != "out-a"),
        "no out-a member rows survive the sole close"
    );
    assert_eq!(committed_focus(&engine, "out-a", &view_a), None);
}

#[test]
fn multi_output_sole_close_preserves_output() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let view_a = view_of(
        &accepted(
            &mut engine,
            &report(
                1,
                vec![fact("win-a", "out-a", 0), fact("win-x", "out-b", 800)],
                vec![],
                "win-a",
                true,
                None,
                None,
            ),
        ),
        "out-a",
    );
    // Sole close on out-a while out-b keeps its window: no member request,
    // no cross-output focus, and out-a stays shown and empty. Deliberately
    // focused win-x now: core still mints nothing for a sole close; the
    // GNOME local clear arm owns unfocusing the foreign pick.
    let closed = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("win-x", "out-b", 800)],
            vec!["win-a"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    assert_eq!(closed.focus_request, None);
    assert_eq!(view_of(&closed, "out-a"), view_a);
    assert!(
        closed.windows.iter().all(|row| row.output.0 != "out-a"),
        "no out-a member rows survive the sole close"
    );
    assert_eq!(committed_focus(&engine, "out-a", &view_a), None);
}

fn clear_capable_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            clear_focus: true,
            attached_modal_dialogs: false,
            native_sticky: true,
            maximize: true,
            ..crate::connection::HostCapabilities::default()
        },
    )
    .expect("generation")
}

#[test]
fn minimise_sole_window_clears_cross_display_fallback_and_yields_to_restore() {
    for fullscreen in [false, true] {
        for capable in [false, true] {
            let mut engine = if capable {
                clear_capable_engine()
            } else {
                WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation")
            };
            let mut windows = vec![fact("win-a", "out-a", 0), fact("win-x", "out-b", 800)];
            windows[1].fullscreen = Some(fullscreen);
            let before = accepted(
                &mut engine,
                &report(1, windows.clone(), vec![], "win-a", true, None, None),
            );
            windows[0].minimized = Some(true);
            let minimized = accepted(
                &mut engine,
                &report(2, windows.clone(), vec![], "win-x", true, None, None),
            );
            assert_eq!(view_of(&minimized, "out-a"), view_of(&before, "out-a"));
            assert_eq!(
                minimized
                    .focus_request
                    .as_ref()
                    .map(|request| &request.target),
                capable.then_some(&crate::world_report::FocusTarget::Clear)
            );
            windows[0].minimized = Some(false);
            let restored = accepted(
                &mut engine,
                &report(3, windows, vec![], "win-a", true, None, None),
            );
            assert_eq!(restored.focus_request, None);
        }
    }
}

#[test]
fn minimise_stale_foreground_then_restore_retires_survivor_focus() {
    let mut engine = clear_capable_engine();
    let mut windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    accepted(
        &mut engine,
        &report(1, windows.clone(), vec![], "win-a", true, None, None),
    );
    windows[0].minimized = Some(true);
    let minimizing = accepted(
        &mut engine,
        &report(2, windows.clone(), vec![], "win-a", true, None, None),
    );
    let request = minimizing.focus_request.expect("survivor request");
    assert_eq!(
        request.target.window_id(),
        Some(&WindowId("win-b".to_owned()))
    );

    windows[0].minimized = Some(false);
    let restored = accepted(
        &mut engine,
        &report(3, windows, vec![], "win-a", true, None, None),
    );
    assert_eq!(restored.focus_request, None, "restored foreground wins");
}

#[test]
fn minimise_restore_of_ineligible_foreground_keeps_survivor_request() {
    for (row, foreground) in [(2, "win-c"), (0, "win-a")] {
        let mut engine = clear_capable_engine();
        let mut windows = vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            fact("win-c", "out-a", 200),
        ];
        windows[2].minimized = Some(true);
        windows[2].managed = Some(false);
        accepted(
            &mut engine,
            &report(1, windows.clone(), vec![], "win-a", true, None, None),
        );
        windows[0].minimized = Some(true);
        let minimizing = accepted(
            &mut engine,
            &report(2, windows.clone(), vec![], "win-a", true, None, None),
        );
        let request = minimizing.focus_request.expect("survivor request");
        assert_eq!(
            request.target.window_id(),
            Some(&WindowId("win-b".to_owned()))
        );

        windows[row].managed = Some(false);
        let intervening = accepted(
            &mut engine,
            &report(3, windows.clone(), vec![], foreground, true, None, None),
        );
        assert_eq!(intervening.focus_request.as_ref(), Some(&request));

        windows[row].minimized = Some(false);
        let restored = accepted(
            &mut engine,
            &report(4, windows, vec![], foreground, true, None, None),
        );
        assert_eq!(restored.focus_request, Some(request), "{foreground}");
    }
}

#[test]
fn minimise_restore_after_empty_focus_interval_retires_survivor_request() {
    let mut engine = clear_capable_engine();
    let mut windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    accepted(
        &mut engine,
        &report(1, windows.clone(), vec![], "win-a", true, None, None),
    );
    windows[0].minimized = Some(true);
    let minimizing = accepted(
        &mut engine,
        &report(2, windows.clone(), vec![], "win-a", true, None, None),
    );
    assert!(minimizing.focus_request.is_some());
    windows[0].minimized = Some(false);
    let mut restoring = report(3, windows, vec![], "win-a", true, None, None);
    restoring.focus_changes = Some(crate::world_report::FocusChanges {
        after: Some(2),
        events: Some(vec![]),
    });
    assert_eq!(accepted(&mut engine, &restoring).focus_request, None);
}

#[test]
fn minimise_accepts_frameless_windows_report_row() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-x", "out-b", 800),
    ];
    accepted(
        &mut engine,
        &report(1, windows.clone(), vec![], "win-a", true, None, None),
    );
    windows[0].minimized = Some(true);
    windows[0].host_hidden = None;
    windows[0].fullscreen = None;
    windows[0].maximized = None;
    windows[0].rect = None;
    windows[0].visibility.visible = None;
    let minimizing = accepted(
        &mut engine,
        &report(2, windows, vec![], "win-x", true, None, None),
    );
    let request = minimizing.focus_request.expect("same-display survivor");
    assert_eq!(
        request.target.window_id(),
        Some(&WindowId("win-b".to_owned()))
    );
}

#[test]
fn minimise_does_not_correct_same_display_fullscreen_fallback() {
    let mut engine = clear_capable_engine();
    let mut windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-fs", "out-a", 200),
    ];
    windows[2].fullscreen = Some(true);
    accepted(
        &mut engine,
        &report(1, windows.clone(), vec![], "win-a", true, None, None),
    );
    windows[0].minimized = Some(true);
    let minimizing = accepted(
        &mut engine,
        &report(2, windows, vec![], "win-fs", true, None, None),
    );
    assert_eq!(minimizing.focus_request, None);
}

#[test]
fn minimise_with_visible_source_sticky_window_withholds_clear() {
    let mut engine = clear_capable_engine();
    let mut windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-sticky", "out-a", 100),
        fact("win-x", "out-b", 800),
    ];
    windows[1].sticky = Some(true);
    accepted(
        &mut engine,
        &report(1, windows.clone(), vec![], "win-a", true, None, None),
    );
    windows[0].minimized = Some(true);
    let minimizing = accepted(
        &mut engine,
        &report(2, windows, vec![], "win-x", true, None, None),
    );
    assert_eq!(minimizing.focus_request, None);
}

#[test]
fn minimise_multi_window_cohort_uses_tiled_and_float_recency() {
    for (older, newer) in [("win-a", "win-f"), ("win-f", "win-a")] {
        let mut engine = clear_capable_engine();
        let mut windows = vec![
            fact("win-a", "out-a", 0),
            float_fact("win-f", "out-a", 100),
            fact("win-b", "out-a", 200),
            fact("win-c", "out-a", 300),
        ];
        focus_sequence(&mut engine, 1, &windows, &[older, newer, "win-b", "win-c"]);
        windows[2].minimized = Some(true);
        windows[3].minimized = Some(true);
        let minimized = accepted(
            &mut engine,
            &report(5, windows, vec![], older, true, None, None),
        );
        let request = minimized.focus_request.expect("minimise survivor");
        assert_eq!(
            request.target.window_id(),
            Some(&WindowId(newer.to_owned()))
        );
    }
}

#[test]
fn minimise_focused_dialog_returns_to_parent_if_mru() {
    let mut engine = clear_capable_engine();
    let mut dialog = float_fact("dialog", "out-a", 200);
    dialog.window_type = Some(crate::world_report::WindowType::Dialog);
    dialog.owner = Some(WindowId("parent".to_owned()));
    dialog.modal = Some(true);
    let mut windows = vec![
        fact("older", "out-a", 0),
        fact("parent", "out-a", 100),
        dialog,
        fact("other-output", "out-b", 800),
    ];
    focus_sequence(&mut engine, 1, &windows, &["older", "parent", "dialog"]);
    windows[2].minimized = Some(true);
    let minimized = accepted(
        &mut engine,
        &report(4, windows, vec![], "other-output", true, None, None),
    );
    let request = minimized.focus_request.expect("MRU parent");
    assert_eq!(
        request.target.window_id(),
        Some(&WindowId("parent".to_owned()))
    );
}

#[test]
fn minimise_same_report_user_choice_wins() {
    let mut engine = clear_capable_engine();
    let mut windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b", "win-c"]);
    windows[2].minimized = Some(true);
    let mut minimizing = report(4, windows, vec![], "win-a", true, None, None);
    minimizing.focus_changes = Some(crate::world_report::FocusChanges {
        after: Some(3),
        events: Some(vec![
            crate::world_report::FocusChange::Foreground {
                win: Some(WindowId("win-b".to_owned())),
            },
            crate::world_report::FocusChange::Foreground {
                win: Some(WindowId("win-a".to_owned())),
            },
        ]),
    });
    assert_eq!(accepted(&mut engine, &minimizing).focus_request, None);
}

#[test]
fn minimise_ignores_unfocused_hidden_suppressed_and_incomplete_reports() {
    for case in [
        "unfocused",
        "host-hidden",
        "workspace-hidden",
        "suppressed",
        "incomplete",
    ] {
        let mut engine = clear_capable_engine();
        let mut windows = vec![fact("win-a", "out-a", 0), fact("win-x", "out-b", 800)];
        if case == "workspace-hidden" {
            windows[0].visibility.visible = Some(false);
        }
        accepted(
            &mut engine,
            &report(1, windows.clone(), vec![], "win-a", true, None, None),
        );
        let (minimized, focus) = if case == "unfocused" {
            (1, "win-a")
        } else {
            (0, "win-x")
        };
        windows[minimized].minimized = Some(true);
        if case == "host-hidden" {
            windows[minimized].host_hidden = Some(true);
        }
        if case == "suppressed" {
            windows[minimized].visibility.suppression_owned = Some(true);
        }
        let mut minimizing = report(2, windows, vec![], focus, true, None, None);
        minimizing.inventory_complete = case != "incomplete";
        assert_eq!(
            accepted(&mut engine, &minimizing).focus_request,
            None,
            "{case}"
        );
    }
}

#[test]
fn minimise_does_not_correct_native_workspace_switch() {
    for current in ["n0", "n1"] {
        let mut engine =
            WorldEngine::new_test_host_owned("gen-1", "adapter-1").expect("generation");
        let mut windows = host_owned_windows();
        accepted(
            &mut engine,
            &host_owned_report(1, windows.clone(), vec![], "win-c", "n0", "m0"),
        );
        windows[2].0.minimized = Some(true);
        let minimized = accepted(
            &mut engine,
            &host_owned_report(2, windows, vec![], "win-x", current, "m0"),
        );
        assert_eq!(minimized.focus_request.is_some(), current == "n0");
    }
}

#[test]
fn minimise_then_close_does_not_issue_a_second_correction() {
    let mut engine = clear_capable_engine();
    let mut windows = vec![fact("win-a", "out-a", 0), fact("win-x", "out-b", 800)];
    accepted(
        &mut engine,
        &report(1, windows.clone(), vec![], "win-a", true, None, None),
    );
    windows[0].minimized = Some(true);
    let minimized = accepted(
        &mut engine,
        &report(2, windows.clone(), vec![], "win-a", true, None, None),
    );
    let clear = minimized
        .focus_request
        .expect("clear even with stale foreground");
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![windows.remove(1)],
            vec!["win-a"],
            "win-a",
            true,
            None,
            None,
        ),
    );
    assert_eq!(closed.focus_request.expect("retained clear").id, clear.id);
}

fn clear_feedback(id: &str, revision: u64, refused: bool, pre: &str) -> FocusFeedback {
    FocusFeedback {
        id: id.to_owned(),
        target: None,
        revision,
        disposition: crate::world_report::FocusDisposition::Called {
            setter: if refused {
                crate::world_report::FrameSetter::Refused
            } else {
                crate::world_report::FrameSetter::Accepted
            },
            reason: VisibilityReason::Empty,
        },
        pre: Some(WindowId(pre.to_owned())),
        post: if refused {
            Some(WindowId(pre.to_owned()))
        } else {
            None
        },
        foreground_proven: true,
        arrival: Vec::new(),
        attempt_ms: 7,
    }
}

#[test]
fn sole_close_capable_mints_clear_then_windowless_settles() {
    let mut engine = clear_capable_engine();
    let view_a = view_of(
        &accepted(
            &mut engine,
            &report(
                1,
                vec![fact("win-a", "out-a", 0)],
                vec![],
                "win-a",
                true,
                None,
                None,
            ),
        ),
        "out-a",
    );
    let closed = accepted(
        &mut engine,
        &report(2, Vec::new(), vec!["win-a"], "", true, None, None),
    );
    let request = closed.focus_request.clone().expect("sole close clear");
    assert_eq!(request.target, crate::world_report::FocusTarget::Clear);
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
    assert_eq!(request.cmd_seq, None);
    assert_eq!(request.after_shown, None);
    assert_eq!(request.output.0, "out-a");
    assert_eq!(request.workspace, view_a);
    // Known windowless next report settles it without any feedback.
    let settled = accepted(
        &mut engine,
        &report(3, Vec::new(), vec![], "", true, None, None),
    );
    assert_eq!(settled.focus_request, None);
    assert!(engine.world.focus.pending_focus.is_none());
}

#[test]
fn sole_close_capable_refusal_releases_clear() {
    let mut engine = clear_capable_engine();
    accepted(
        &mut engine,
        &report(
            1,
            vec![fact("win-a", "out-a", 0)],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    // Host still names the closed window in the close report (stale
    // read), so the clear is owed against that unchanged foreground.
    let closed = accepted(
        &mut engine,
        &report(2, Vec::new(), vec!["win-a"], "win-a", true, None, None),
    );
    let request = closed.focus_request.clone().expect("sole close clear");
    assert_eq!(request.target, crate::world_report::FocusTarget::Clear);
    assert!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .is_some_and(|pending| pending.is_clear()),
        "setup: clear pending"
    );
    let refused = accepted(
        &mut engine,
        &with_feedback(
            report(3, Vec::new(), vec![], "win-a", true, None, None),
            vec![clear_feedback(
                &request.id,
                request.issued_revision,
                true,
                "win-a",
            )],
        ),
    );
    assert_eq!(refused.focus_request, None, "refused clear retires");
    assert!(
        engine.world.focus.pending_focus.is_none(),
        "refusal releases suppression"
    );
}

#[test]
fn sole_close_capable_unproven_clear_feedback_retains() {
    // An explicitly unproven foreground row is unproven silence,
    // not a terminal disposition: the clear is retained and
    // re-emitted on the next report, like a delayed (absent) row.
    let mut engine = clear_capable_engine();
    accepted(
        &mut engine,
        &report(
            1,
            vec![fact("win-a", "out-a", 0)],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let closed = accepted(
        &mut engine,
        &report(2, Vec::new(), vec!["win-a"], "win-a", true, None, None),
    );
    let request = closed.focus_request.clone().expect("sole close clear");
    assert_eq!(request.target, crate::world_report::FocusTarget::Clear);
    let unproven = FocusFeedback {
        id: request.id.clone(),
        target: None,
        revision: request.issued_revision,
        disposition: crate::world_report::FocusDisposition::NotCalled {
            reason: crate::world_report::FocusNoCallReason::ForegroundUnproven,
        },
        pre: None,
        post: None,
        foreground_proven: false,
        arrival: Vec::new(),
        attempt_ms: 7,
    };
    let retained = accepted(
        &mut engine,
        &with_feedback(
            report(3, Vec::new(), vec![], "win-a", true, None, None),
            vec![unproven],
        ),
    );
    assert_eq!(
        retained.focus_request.as_ref().map(|req| req.id.clone()),
        Some(request.id.clone()),
        "unproven clear feedback retains the request"
    );
    assert!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .is_some_and(|pending| pending.is_clear())
    );
    // Note: no later-row retirement is pinned here - core
    // correlates only the first exact row, so a refused row after
    // an unproven one is inert. GNOME therefore defers with no
    // row at all, keeping the first real (refused) row decisive.
}

#[test]
fn sole_close_capable_mismatched_feedback_is_inert() {
    let mut engine = clear_capable_engine();
    accepted(
        &mut engine,
        &report(
            1,
            vec![fact("win-a", "out-a", 0)],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let closed = accepted(
        &mut engine,
        &report(2, Vec::new(), vec!["win-a"], "win-a", true, None, None),
    );
    let request = closed.focus_request.clone().expect("sole close clear");
    let mut wrong_window = clear_feedback(&request.id, request.issued_revision, true, "win-a");
    wrong_window.target = Some(WindowId("win-a".to_owned()));
    let reply = accepted(
        &mut engine,
        &with_feedback(
            report(3, Vec::new(), vec![], "win-a", true, None, None),
            vec![wrong_window],
        ),
    );
    assert_eq!(
        reply.focus_request.as_ref().map(|req| req.id.clone()),
        Some(request.id.clone()),
        "a window-target row can never settle a clear"
    );
    assert!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .is_some_and(|pending| pending.is_clear())
    );
}

#[test]
fn sole_close_capable_clears_ordinary_other_output_fallback() {
    // Ordinary automatic host fallback (the host jumps displays on
    // close) carries no intent evidence: the approved sole-close clear
    // applies over it, and the fallback supplies no implicit subject
    // while the clear is owed.
    let mut engine = clear_capable_engine();
    accepted(
        &mut engine,
        &report(
            1,
            vec![fact("win-a", "out-a", 0), fact("win-x", "out-b", 800)],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let closed = accepted(
        &mut engine,
        &report(
            2,
            vec![fact("win-x", "out-b", 800)],
            vec!["win-a"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    let request = closed
        .focus_request
        .clone()
        .expect("clear over ordinary host fallback");
    assert_eq!(request.target, crate::world_report::FocusTarget::Clear);
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
    // Later report, fallback unchanged: still no implicit subject.
    let later = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-x", "out-b", 800)],
            vec![],
            "win-x",
            true,
            None,
            None,
        ),
    );
    assert_eq!(
        later.focus_request.as_ref().map(|req| req.id.clone()),
        Some(request.id.clone()),
        "clear retained while the fallback is unchanged"
    );
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        None,
        "ordinary fallback must not supply an implicit shortcut while clear owns the subject"
    );
}

#[test]
fn sole_close_capable_cursor_evidence_protects_fallback() {
    let mut engine = clear_capable_engine();
    let windows = vec![fact("win-a", "out-a", 0), fact("win-x", "out-b", 800)];
    let mut first = report(1, windows.clone(), vec![], "win-a", true, None, None);
    first.cursor = Some((850, 10));
    accepted(&mut engine, &first);
    // The cursor moved onto the fallback in the close report itself:
    // same-capture user choice, so no clear.
    let mut closed = report(
        2,
        vec![fact("win-x", "out-b", 800)],
        vec!["win-a"],
        "win-x",
        true,
        None,
        None,
    );
    closed.cursor = Some((900, 10));
    closed.cursor_hit = Some(WindowId("win-x".to_owned()));
    let reply = accepted(&mut engine, &closed);
    assert_eq!(
        reply.focus_request, None,
        "cursor-evidenced fallback is genuine user intent: no request at all"
    );
    assert!(
        !engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .is_some_and(|pending| pending.is_clear())
    );
}

#[test]
fn sole_close_capable_interval_evidence_protects_fallback() {
    let mut engine = clear_capable_engine();
    accepted(
        &mut engine,
        &report(
            1,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-y", "out-b", 800),
                fact("win-x", "out-b", 900),
            ],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    // A complete interval activated win-x after another live window in
    // this same report: genuine user choice, so no clear.
    let mut closed = report(
        2,
        vec![fact("win-y", "out-b", 800), fact("win-x", "out-b", 900)],
        vec!["win-a"],
        "win-x",
        true,
        None,
        None,
    );
    closed.focus_changes = Some(crate::world_report::FocusChanges {
        after: Some(engine.state_revision()),
        events: Some(vec![
            crate::world_report::FocusChange::Foreground {
                win: Some(WindowId("win-y".to_owned())),
            },
            crate::world_report::FocusChange::Foreground {
                win: Some(WindowId("win-x".to_owned())),
            },
        ]),
    });
    let reply = accepted(&mut engine, &closed);
    assert_eq!(
        reply.focus_request, None,
        "interval-evidenced fallback is genuine user intent: no request at all"
    );
}

#[test]
fn sole_close_capable_fullscreen_other_output_fallback_clears() {
    // Sole close on a clear-capable host: the desktop's jump to a
    // fullscreen window on another display is cleared over, the
    // fallback's published fullscreen state is unchanged, the clear
    // re-emits while the fallback is unchanged, and a later user
    // focus choice supersedes it.
    let mut engine = clear_capable_engine();
    accepted(
        &mut engine,
        &report(
            1,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-x", "out-b", 800),
                fact("win-y", "out-b", 900),
            ],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let survivors = vec![
        fullscreen_fact("win-x", "out-b", 800),
        fact("win-y", "out-b", 900),
    ];
    let closed = accepted(
        &mut engine,
        &report(
            2,
            survivors.clone(),
            vec!["win-a"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    let request = closed
        .focus_request
        .clone()
        .expect("clear over other-output fullscreen fallback");
    assert_eq!(request.target, crate::world_report::FocusTarget::Clear);
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
    assert_eq!(request.output.0, "out-a");
    assert_fullscreen_published_unchanged(&closed, "win-x", "out-b");
    let retained = accepted(
        &mut engine,
        &report(3, survivors.clone(), vec![], "win-x", true, None, None),
    );
    assert_eq!(
        retained.focus_request.as_ref().map(|req| req.id.clone()),
        Some(request.id.clone()),
        "clear retained while fullscreen fallback is unchanged"
    );
    let clicked = accepted(
        &mut engine,
        &report(4, survivors, vec![], "win-y", true, None, None),
    );
    assert_eq!(clicked.focus_request, None, "later user choice wins");
    assert!(engine.world.focus.pending_focus.is_none());
}

#[test]
fn sole_close_capable_fullscreen_cursor_evidence_protects_fallback() {
    let mut engine = clear_capable_engine();
    let windows = vec![fact("win-a", "out-a", 0), fact("win-x", "out-b", 800)];
    let mut first = report(1, windows.clone(), vec![], "win-a", true, None, None);
    first.cursor = Some((850, 10));
    accepted(&mut engine, &first);
    // The cursor moved onto the fullscreen fallback in the close
    // report itself: same-capture user choice, so no clear.
    let mut closed = report(
        2,
        vec![fullscreen_fact("win-x", "out-b", 800)],
        vec!["win-a"],
        "win-x",
        true,
        None,
        None,
    );
    closed.cursor = Some((900, 10));
    closed.cursor_hit = Some(WindowId("win-x".to_owned()));
    let reply = accepted(&mut engine, &closed);
    assert_eq!(
        reply.focus_request, None,
        "cursor-evidenced fullscreen fallback is user intent: no request at all"
    );
    assert!(
        !engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .is_some_and(|pending| pending.is_clear())
    );
    assert_fullscreen_published_unchanged(&reply, "win-x", "out-b");
}

#[test]
fn sole_close_capable_fullscreen_interval_evidence_protects_fallback() {
    let mut engine = clear_capable_engine();
    accepted(
        &mut engine,
        &report(
            1,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-y", "out-b", 800),
                fact("win-x", "out-b", 900),
            ],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    // A complete interval activated the fullscreen fallback after
    // another live window in this same report: user choice, no clear.
    let mut closed = report(
        2,
        vec![
            fact("win-y", "out-b", 800),
            fullscreen_fact("win-x", "out-b", 900),
        ],
        vec!["win-a"],
        "win-x",
        true,
        None,
        None,
    );
    closed.focus_changes = Some(crate::world_report::FocusChanges {
        after: Some(engine.state_revision()),
        events: Some(vec![
            crate::world_report::FocusChange::Foreground {
                win: Some(WindowId("win-y".to_owned())),
            },
            crate::world_report::FocusChange::Foreground {
                win: Some(WindowId("win-x".to_owned())),
            },
        ]),
    });
    let reply = accepted(&mut engine, &closed);
    assert_eq!(
        reply.focus_request, None,
        "interval-evidenced fullscreen fallback is user intent: no request at all"
    );
    assert!(
        !engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .is_some_and(|pending| pending.is_clear())
    );
    assert_fullscreen_published_unchanged(&reply, "win-x", "out-b");
}

#[test]
fn sole_close_capable_same_output_fullscreen_fallback_protected() {
    let mut engine = clear_capable_engine();
    accepted(
        &mut engine,
        &report(
            1,
            vec![fact("win-a", "out-a", 0), fact("win-x", "out-a", 800)],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let closed = accepted(
        &mut engine,
        &report(
            2,
            vec![fullscreen_fact("win-x", "out-a", 800)],
            vec!["win-a"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    assert_eq!(
        closed.focus_request, None,
        "same-output fullscreen fallback keeps the fence; no clear"
    );
}

#[test]
fn sole_close_capable_unknown_output_fullscreen_fallback_protected() {
    let mut engine = clear_capable_engine();
    accepted(
        &mut engine,
        &report(
            1,
            vec![fact("win-a", "out-a", 0)],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    // Undeterminable output: no retained home and no fact output.
    let mut unplaced = fullscreen_fact("win-z", "out-b", 800);
    unplaced.output = None;
    let closed = accepted(
        &mut engine,
        &report(2, vec![unplaced], vec!["win-a"], "win-z", true, None, None),
    );
    assert_eq!(closed.focus_request, None, "unknown output keeps the veto");
}

#[test]
fn sole_close_incapable_fullscreen_other_output_mints_nothing() {
    // Incapable host + sole close: no clear is promised over an
    // other-output fullscreen fallback (the eligible-survivor case
    // mints on every host; see the survivor tests above).
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(
        &mut engine,
        &report(
            1,
            vec![fact("win-a", "out-a", 0), fact("win-x", "out-b", 800)],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let closed = accepted(
        &mut engine,
        &report(
            2,
            vec![fullscreen_fact("win-x", "out-b", 800)],
            vec!["win-a"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    assert_eq!(closed.focus_request, None);
    assert_fullscreen_published_unchanged(&closed, "win-x", "out-b");
}

#[test]
fn sole_close_capable_unknown_foreground_mints_no_clear() {
    let mut engine = clear_capable_engine();
    accepted(
        &mut engine,
        &report(
            1,
            vec![fact("win-a", "out-a", 0)],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let closed = accepted(
        &mut engine,
        &report(2, Vec::new(), vec!["win-a"], "", false, None, None),
    );
    assert_eq!(closed.focus_request, None);
    assert!(engine.world.focus.pending_focus.is_none());
}

#[test]
fn sole_close_capable_minimized_only_mints_clear() {
    let mut engine = clear_capable_engine();
    let mut minimized = fact("win-m", "out-a", 100);
    minimized.minimized = Some(true);
    minimized.rect = None;
    accepted(
        &mut engine,
        &report(
            1,
            vec![fact("win-a", "out-a", 0), minimized.clone()],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let closed = accepted(
        &mut engine,
        &report(2, vec![minimized], vec!["win-a"], "", true, None, None),
    );
    let request = closed
        .focus_request
        .expect("minimized-only sole close clear");
    assert_eq!(request.target, crate::world_report::FocusTarget::Clear);
}

#[test]
fn sole_close_capable_sticky_only_mints_no_clear() {
    let mut engine = clear_capable_engine();
    let mut sticky = fact("win-s", "out-a", 100);
    sticky.sticky = Some(true);
    accepted(
        &mut engine,
        &report(
            1,
            vec![fact("win-a", "out-a", 0), sticky.clone()],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let closed = accepted(
        &mut engine,
        &report(2, vec![sticky], vec!["win-a"], "", true, None, None),
    );
    assert_eq!(
        closed.focus_request, None,
        "sticky-only scope keeps existing eligibility: no clear"
    );
}

#[test]
fn mismatched_feedback_tuples_are_ignored() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]);
    let survivors = vec![fact("win-a", "out-a", 0)];
    let minted = accepted(
        &mut engine,
        &report(3, survivors.clone(), vec!["win-b"], "", true, None, None),
    );
    let issued = minted.focus_request.clone().expect("retained request");
    let refused_shape = |id: &str, target: &str, revision: u64| {
        feedback_row(FeedbackRow {
            id,
            target,
            revision,
            setter: Some(crate::world_report::FrameSetter::Refused),
            reason: VisibilityReason::NativeRefused,
            pre: Some("win-x"),
            post: Some("win-x"),
            proven: false,
        })
    };
    // Wrong id, wrong target, and wrong revision rows all miss the exact
    // opaque tuple and change nothing.
    for (seq, id, target, revision) in [
        (4u64, "focus-999", "win-a", 3),
        (5u64, issued.id.as_str(), "win-b", 3),
        (6u64, issued.id.as_str(), "win-a", 2),
    ] {
        let kept = accepted(
            &mut engine,
            &with_feedback(
                report(seq, survivors.clone(), vec![], "", true, None, None),
                vec![refused_shape(id, target, revision)],
            ),
        );
        assert_eq!(
            kept.focus_request,
            Some(issued.clone()),
            "{id}/{target}/{revision}"
        );
    }
}

#[test]
fn correlated_refusal_retires_pending_request() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]);
    let survivors = vec![fact("win-a", "out-a", 0)];
    let minted = accepted(
        &mut engine,
        &report(3, survivors.clone(), vec!["win-b"], "", true, None, None),
    );
    let issued = minted.focus_request.clone().expect("retained request");
    // Setter refused with the same unchanged non-target pre/post and no
    // proof: terminal refusal under the ordinary-focus rule.
    let retired = accepted(
        &mut engine,
        &with_feedback(
            report(4, survivors, vec![], "", true, None, None),
            vec![feedback_row(FeedbackRow {
                id: &issued.id,
                target: "win-a",
                revision: issued.issued_revision,
                setter: Some(crate::world_report::FrameSetter::Refused),
                reason: VisibilityReason::NativeRefused,
                pre: Some("win-x"),
                post: Some("win-x"),
                proven: false,
            })],
        ),
    );
    assert_eq!(retired.focus_request, None);
}

#[test]
fn unproven_first_row_latches_against_later_refusal() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]);
    let survivors = vec![fact("win-a", "out-a", 0)];
    let minted = accepted(
        &mut engine,
        &report(3, survivors.clone(), vec!["win-b"], "", true, None, None),
    );
    let issued = minted.focus_request.clone().expect("retained request");
    // Accepted without equality is unproven: the row latches and the
    // request retains with its original stamp.
    let unproven = feedback_row(FeedbackRow {
        id: &issued.id,
        target: "win-a",
        revision: issued.issued_revision,
        setter: Some(crate::world_report::FrameSetter::Accepted),
        reason: VisibilityReason::Empty,
        pre: Some("win-x"),
        post: Some("win-x"),
        proven: false,
    });
    let mut unproven_late = unproven.clone();
    unproven_late.attempt_ms = 99;
    let kept = accepted(
        &mut engine,
        &with_feedback(
            report(4, survivors.clone(), vec![], "", true, None, None),
            vec![unproven],
        ),
    );
    assert_eq!(kept.focus_request, Some(issued.clone()));
    // A later refusal for the same tuple cannot replace the latched first
    // row, so the request still retains.
    let refused = feedback_row(FeedbackRow {
        id: &issued.id,
        target: "win-a",
        revision: issued.issued_revision,
        setter: Some(crate::world_report::FrameSetter::Refused),
        reason: VisibilityReason::NativeRefused,
        pre: Some("win-x"),
        post: Some("win-x"),
        proven: false,
    });
    let still_kept = accepted(
        &mut engine,
        &with_feedback(
            report(5, survivors, vec![], "", true, None, None),
            vec![refused, unproven_late],
        ),
    );
    assert_eq!(still_kept.focus_request, Some(issued));
}

#[test]
fn safety_no_call_retires_pending_request() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]);
    let survivors = vec![fact("win-a", "out-a", 0)];
    let minted = accepted(
        &mut engine,
        &report(3, survivors.clone(), vec!["win-b"], "", true, None, None),
    );
    let issued = minted.focus_request.clone().expect("retained request");
    // A terminal safety no-call (native fullscreen veto, spent id) retires;
    // it never becomes a retry.
    let retired = accepted(
        &mut engine,
        &with_feedback(
            report(4, survivors, vec![], "", true, None, None),
            vec![feedback_row(FeedbackRow {
                id: &issued.id,
                target: "win-a",
                revision: issued.issued_revision,
                setter: None,
                reason: VisibilityReason::Fullscreen,
                pre: None,
                post: None,
                proven: false,
            })],
        ),
    );
    assert_eq!(retired.focus_request, None);
}

#[test]
fn same_report_admission_beats_close() {
    // Q2: a positive close choosing tiled MRU win-c and a fresh ordinary
    // newcomer win-n in the same report retain one winner only: N wins
    // under explicit-command > automatic-admission > positive-close >
    // focus-follows-cursor. Both producers are genuine: the close cohort
    // proves the MRU survivor while the newcomer diff proves admission.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-c", "win-b"]);
    let reply = accepted(
        &mut engine,
        &report(
            4,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-c", "out-a", 200),
                fact("win-n", "out-a", 300),
            ],
            vec!["win-b"],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let request = reply.focus_request.as_ref().expect("admission winner");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-n",
        "newcomer beats close: {reply:?}"
    );
    assert_eq!(request.cause, FocusRequestCause::AutomaticAdmission);
    assert_eq!(request.id, "focus-4");
}

#[test]
fn same_report_explicit_beats_admission_and_close() {
    // Q2: an explicit command focus for win-a shares its report with a
    // positive close (survivor win-c) and a fresh newcomer win-n. The
    // explicit winner supersedes both automatic candidates with one
    // retained row.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-c", "win-b"]);
    let reply = accepted(
        &mut engine,
        &report(
            4,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-c", "out-a", 200),
                fact("win-n", "out-a", 300),
            ],
            vec!["win-b"],
            "win-a",
            true,
            Some(4),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
            }),
        ),
    );
    let request = reply.focus_request.as_ref().expect("explicit winner");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a",
        "explicit beats all: {reply:?}"
    );
    assert_eq!(request.cause, FocusRequestCause::ExplicitCommand);
    assert_eq!(request.cmd_seq, Some(4));
}

fn hover_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
        vec![(
            "focusFollowsCursor".to_owned(),
            crate::connection::RawSettingValue::Bool(true),
        )],
    )
    .expect("valid generation")
}

fn hover_report(
    seq: u64,
    windows: Vec<WindowFact>,
    focused: &str,
    cursor: Option<(i32, i32)>,
    cursor_hit: Option<&str>,
) -> WorldReportV4 {
    let mut base = report(seq, windows, vec![], focused, true, None, None);
    base.cursor = cursor;
    base.cursor_hit = cursor_hit.map(|hit| WindowId(hit.to_owned()));
    base
}

#[test]
fn refused_hover_record_clears_logical_cursor() {
    // B4: a hover whose target would not record canonically clears
    // the logical cursor instead of leaving it naming the previous
    // window for later implicit commands; when the cursor already
    // names the refused target it is kept. Report-level staging
    // cannot reach the refusal (hover eligibility gates every
    // canonical check except layout validation, and admission
    // commits before the hover pass), so stage a transfer hover
    // directly: win-b's layout leaf stays in the held source domain
    // while its staged homing and carrier sit on out-b, making the
    // hover eligible but canonically unrecordable.
    let mut engine = hover_engine();
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
    ];
    let booted = accepted(
        &mut engine,
        &hover_report(1, windows.clone(), "win-a", Some((10, 10)), None),
    );
    let source = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(view_of(&booted, "out-a")),
    };
    let target = crate::session::DomainKey {
        output: OutputId("out-b".to_owned()),
        workspace: WorkspaceId(view_of(&booted, "out-b")),
    };
    let win_b = WindowId("win-b".to_owned());
    engine.world.focus.logical_focus_cursor = Some(WindowId("win-c".to_owned()));
    engine
        .world
        .staged
        .homing
        .insert(win_b.clone(), target.clone());
    let carrier = engine
        .world
        .staged
        .domains
        .iter()
        .find(|domain| domain.key == source)
        .and_then(|domain| domain.windows.iter().find(|w| w.window == win_b).cloned())
        .expect("win-b carrier on source domain");
    engine
        .world
        .staged
        .domains
        .iter_mut()
        .find(|domain| domain.key == target)
        .expect("target staged domain")
        .windows
        .push(carrier);
    let observation = std::sync::Arc::make_mut(&mut engine.world.staged.observation);
    observation.cursor_hit = Some(win_b.clone());
    observation.cursor = Some((810, 10));
    let held = std::collections::BTreeSet::from([source.clone()]);
    let mut effects = Vec::new();
    {
        let mut tx = crate::world_transaction::WorldTransaction::new(
            &engine.connection,
            &[],
            &mut engine.world,
        );
        crate::world_cursor::maybe_push_focus_follows(&mut tx, &held, &mut effects);
    }
    assert_eq!(effects.len(), 1, "hover mints against the staged carrier");
    assert_eq!(effects[0].target, win_b);
    assert_eq!(
        engine.world.focus.logical_focus_cursor, None,
        "refused record clears a cursor naming another window"
    );
    // Same refusal with the cursor already naming the target: kept.
    engine.world.focus.logical_focus_cursor = Some(win_b.clone());
    std::sync::Arc::make_mut(&mut engine.world.staged.observation).cursor = Some((820, 10));
    effects.clear();
    {
        let mut tx = crate::world_transaction::WorldTransaction::new(
            &engine.connection,
            &[],
            &mut engine.world,
        );
        crate::world_cursor::maybe_push_focus_follows(&mut tx, &held, &mut effects);
    }
    assert_eq!(effects.len(), 1, "hover mints again on a fresh entry");
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(win_b),
        "refused record keeps a cursor already naming the target"
    );
}

#[test]
fn hover_movement_over_pending_keeps_id() {
    // Q3: pointer movement over the already-pending hover target keeps the
    // id and never retries. Genuine hover producer: cursor moves but the
    // hit stays win-b.
    let mut engine = hover_engine();
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    accepted(
        &mut engine,
        &hover_report(1, windows.clone(), "win-a", Some((10, 10)), None),
    );
    let first = accepted(
        &mut engine,
        &hover_report(2, windows.clone(), "win-a", Some((110, 10)), Some("win-b")),
    );
    let issued = first.focus_request.clone().expect("hover request");
    assert_eq!(
        issued
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_eq!(issued.cause, FocusRequestCause::FocusFollowsCursor);
    // Cursor moves again but stays over pending win-b: no new id, no retry.
    let second = accepted(
        &mut engine,
        &hover_report(3, windows.clone(), "win-a", Some((120, 12)), Some("win-b")),
    );
    assert_eq!(
        second.focus_request,
        Some(issued.clone()),
        "movement over pending keeps the identical row"
    );
    // An unchanged report keeps the id as well: identical cursor state on
    // a fresh sequence re-emits the identical row.
    let fourth = accepted(
        &mut engine,
        &hover_report(4, windows, "win-a", Some((120, 12)), Some("win-b")),
    );
    assert_eq!(
        fourth.focus_request,
        Some(issued),
        "unchanged hover keeps the identical row"
    );
}

#[test]
fn hover_leave_and_return_mints_new_id() {
    // Q3: each fresh qualifying hover entry after leaving the live target
    // and returning mints a new id. The stale tuple for the first entry
    // can never settle the fresh grant.
    let mut engine = hover_engine();
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
    ];
    accepted(
        &mut engine,
        &hover_report(1, windows.clone(), "win-a", Some((10, 10)), None),
    );
    let first = accepted(
        &mut engine,
        &hover_report(2, windows.clone(), "win-a", Some((110, 10)), Some("win-b")),
    );
    let old = first.focus_request.clone().expect("hover win-b");
    assert_eq!(
        old.target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    let middle = accepted(
        &mut engine,
        &hover_report(3, windows.clone(), "win-a", Some((210, 10)), Some("win-c")),
    );
    let between = middle.focus_request.clone().expect("hover win-c");
    assert_eq!(
        between
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-c"
    );
    assert_ne!(between.id, old.id, "leave mints a new id");
    let back = accepted(
        &mut engine,
        &hover_report(4, windows.clone(), "win-a", Some((110, 10)), Some("win-b")),
    );
    let fresh = back.focus_request.clone().expect("hover win-b again");
    assert_eq!(
        fresh
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_ne!(fresh.id, old.id, "reentry mints a new id");
    assert_ne!(fresh.id, between.id);
    // Stale exact-tuple feedback for the first entry cannot latch the
    // fresh grant: the opaque id differs.
    let stale = FocusFeedback {
        id: old.id.clone(),
        target: Some(WindowId("win-b".to_owned())),
        revision: old.issued_revision,
        disposition: crate::world_report::FocusDisposition::Called {
            setter: crate::world_report::FrameSetter::Accepted,
            reason: VisibilityReason::Empty,
        },
        pre: Some(WindowId("win-a".to_owned())),
        post: Some(WindowId("win-b".to_owned())),
        foreground_proven: true,
        arrival: Vec::new(),
        attempt_ms: 9,
    };
    let settled = accepted(
        &mut engine,
        &with_feedback(
            hover_report(5, windows, "win-a", Some((110, 10)), Some("win-b")),
            vec![stale],
        ),
    );
    assert_eq!(
        settled.focus_request,
        Some(fresh),
        "stale tuple never settles the fresh hover"
    );
}

#[test]
fn hover_leave_to_empty_and_return_mints_new_id() {
    // Q3 correction: leaving pending win-b onto an empty/ineligible pointer
    // position and returning is a fresh qualifying entry even though no
    // intervening request minted while away. Motion within pending win-b
    // (covered above) keeps the id; departure clears it.
    let mut engine = hover_engine();
    let windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    accepted(
        &mut engine,
        &hover_report(1, windows.clone(), "win-a", Some((10, 10)), None),
    );
    let first = accepted(
        &mut engine,
        &hover_report(2, windows.clone(), "win-a", Some((110, 10)), Some("win-b")),
    );
    let old = first.focus_request.clone().expect("hover win-b");
    assert_eq!(
        old.target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    // Pointer leaves to empty: no candidate, no new request, pending
    // survives unchanged.
    let away = accepted(
        &mut engine,
        &hover_report(3, windows.clone(), "win-a", Some((400, 400)), None),
    );
    assert_eq!(
        away.focus_request,
        Some(old.clone()),
        "pending survives the empty departure"
    );
    // Return to win-b with genuine movement: fresh entry, new id.
    let back = accepted(
        &mut engine,
        &hover_report(4, windows.clone(), "win-a", Some((110, 10)), Some("win-b")),
    );
    let fresh = back.focus_request.clone().expect("hover win-b again");
    assert_eq!(
        fresh
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_eq!(fresh.cause, FocusRequestCause::FocusFollowsCursor);
    assert_ne!(fresh.id, old.id, "empty departure plus return remints");
    assert_ne!(fresh.issued_revision, old.issued_revision);
}

#[test]
fn hover_fullscreen_hit_mints_nothing() {
    // Normative automatic restrictions: hover never targets a fullscreen
    // victim. Genuine producer with a fullscreen hit mints no request.
    let mut engine = hover_engine();
    let windows = vec![
        fact("win-a", "out-a", 0),
        WindowFact {
            fullscreen: Some(true),
            ..fact("win-b", "out-a", 100)
        },
    ];
    accepted(
        &mut engine,
        &hover_report(1, windows.clone(), "win-a", Some((10, 10)), None),
    );
    let reply = accepted(
        &mut engine,
        &hover_report(2, windows, "win-a", Some((110, 10)), Some("win-b")),
    );
    assert_eq!(
        reply.focus_request, None,
        "fullscreen hover mints nothing: {reply:?}"
    );
}

#[test]
fn same_report_close_beats_hover_cursor_follows_winner() {
    // Close/hover execution-cursor discriminator: closing focused win-b
    // selects tiled MRU survivor win-c while the pointer genuinely enters
    // hover target win-d in the same report. Q2 keeps the close winner C
    // over hover D. The issuing reply is skipped adapter-side; a trailing
    // implicit non-focus command must resolve its subject from the
    // published winner C, never the hover loser D.
    let mut engine = hover_engine();
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
        fact("win-d", "out-a", 300),
    ];
    focus_sequence(
        &mut engine,
        1,
        &windows,
        &["win-a", "win-d", "win-c", "win-b"],
    );
    let survivors = vec![
        fact("win-a", "out-a", 0),
        fact("win-c", "out-a", 200),
        fact("win-d", "out-a", 300),
    ];
    let mut close = report(
        5,
        survivors.clone(),
        vec!["win-b"],
        "win-a",
        true,
        None,
        None,
    );
    close.cursor = Some((310, 10));
    close.cursor_hit = Some(WindowId("win-d".to_owned()));
    let closed = accepted(&mut engine, &close);
    let request = closed.focus_request.clone().expect("close winner retained");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-c",
        "close survivor wins: {closed:?}"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
    assert_eq!(request.id, "focus-5");
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-c".to_owned())),
        "cursor follows published winner C, not hover D"
    );
    // The issuing reply is skipped adapter-side: the next unchanged-baseline
    // report carries no feedback. A trailing implicit non-focus command
    // resolves its subject from the cursor (C), never the hover loser.
    let mut follow = report(6, survivors, vec![], "win-a", true, None, None);
    follow.cursor = Some((310, 10));
    follow.cursor_hit = Some(WindowId("win-d".to_owned()));
    let toggle = WorldCommand::Operation(CoreCommand::ToggleFloat {
        window: crate::directional::WindowSubject::CurrentFocus,
        float_rect: None,
    });
    let (reply, settlements) =
        match engine.handle_report(&follow, &[BatchedCommand::new(5, toggle)]) {
            (V4RunOutcome::Accepted(reply), settlements) => (reply, settlements),
            (other, _) => panic!("expected accepted batch, got {other:?}"),
        };
    assert_eq!(settlements.len(), 1);
    assert!(
        !command_was_rejected(&settlements[0].disposition),
        "implicit non-focus must not reject; got {:?}",
        settlements[0].disposition
    );
    let still = reply.focus_request.clone().expect("pending C survives");
    assert_eq!(
        still
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-c"
    );
    assert_eq!(still.id, request.id, "re-emission never changes the id");
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-c".to_owned())),
        "implicit subject stays on winner C, not hover D"
    );
    assert!(
        reply
            .intent_desired
            .iter()
            .any(|write| write.win.0 == "win-c"),
        "implicit non-focus resolves to winner C: {:?}",
        reply.intent_desired
    );
    assert!(
        reply
            .intent_desired
            .iter()
            .all(|write| write.win.0 != "win-d"),
        "hover loser D takes no implicit subject: {:?}",
        reply.intent_desired
    );
}

#[test]
fn ineligible_same_domain_sticky_fallback_mints_no_request() {
    // Sticky lifetimes carry no members-map homing, so a same-report
    // fallback onto one is never an eligible tiled survivor: the freeze
    // mints nothing, and the shared retained validator never sees a
    // close winner over a sticky foreground.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let admitted = vec![
        fact("win-a", "out-a", 0),
        WindowFact {
            sticky: Some(true),
            ..fact("win-s", "out-a", 100)
        },
        fact("win-c", "out-a", 200),
    ];
    focus_sequence(&mut engine, 1, &admitted, &["win-a", "win-c"]);
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![
                fact("win-a", "out-a", 0),
                WindowFact {
                    sticky: Some(true),
                    ..fact("win-s", "out-a", 100)
                },
            ],
            vec!["win-c"],
            "win-s",
            true,
            None,
            None,
        ),
    );
    assert_eq!(closed.focus_request, None);
}

fn run_batched(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
    queued: &[BatchedCommand],
) -> (crate::world_report::WorldReplyV4, Vec<BatchDisposition>) {
    match engine.handle_report(report, queued) {
        (V4RunOutcome::Accepted(reply), settlements) => (reply, settlements),
        (other, _) => panic!("expected accepted batch, got {other:?}"),
    }
}

fn four_windows() -> Vec<WindowFact> {
    vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
        fact("win-d", "out-a", 300),
    ]
}

fn implicit_focus_dir(direction: &str) -> WorldCommand {
    WorldCommand::FocusDirectional {
        window: crate::world_report::FocusDirectionalSubject::CurrentFocus,
        direction: crate::directional::Direction::parse_wire(direction).expect("direction"),
    }
}

fn implicit_move_dir(direction: &str) -> WorldCommand {
    WorldCommand::MoveDirectional {
        window: crate::directional::WindowSubject::CurrentFocus,
        direction: crate::directional::Direction::parse_wire(direction).expect("direction"),
        same_axis: crate::directional::SameAxisMove::GroupWithNeighbor,
    }
}

fn mint_close_a(engine: &mut WorldEngine) -> crate::world_report::FocusRequest {
    let windows = four_windows();
    focus_sequence(engine, 1, &windows, &["win-a", "win-b"]);
    // Survivors in C/A/D order with out-b adjacent right; the observed
    // leftward probe from A reaches D.
    let survivors = vec![
        fact("win-c", "out-a", 0),
        fact("win-a", "out-a", 100),
        fact("win-d", "out-a", 200),
    ];
    let mut capture = report(3, survivors, vec!["win-b"], "win-c", true, None, None);
    capture.focus_changes = Some(crate::world_report::FocusChanges {
        after: Some(engine.state_revision()),
        events: Some(vec![crate::world_report::FocusChange::Foreground {
            win: Some(WindowId("win-c".to_owned())),
        }]),
    });
    let closed = accepted(engine, &capture);
    closed.focus_request.clone().expect("close retains A")
}

/// Positive close with a live known non-target fallback: pre-close MRU A,
/// closing focus B, host fallback C. The freeze keeps A over the live C
/// baseline; stable C (silent, then accepted-unchanged feedback) retains
/// the identical row; a directional focus probe then acts from the
/// preserved cursor A and supersedes to D, while a move probe on a fresh
/// engine keeps the subject on A.
#[test]
fn close_live_non_target_baseline_freezes_a_and_probes_act_from_a() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let issued = mint_close_a(&mut engine);
    assert_eq!(
        issued
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    assert_eq!(issued.cause, FocusRequestCause::PositiveClose);
    assert_eq!(issued.id, "focus-3");
    assert_eq!(
        engine.world.prior_context.prev_focused_global, "win-c",
        "the accepted observation retains the truthful native fallback C"
    );
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-a".to_owned())),
        "preserved cursor owns the subject over live C"
    );
    let survivors = vec![
        fact("win-c", "out-a", 0),
        fact("win-a", "out-a", 100),
        fact("win-d", "out-a", 200),
    ];
    let kept = accepted(
        &mut engine,
        &report(4, survivors.clone(), vec![], "win-c", true, None, None),
    );
    assert_eq!(kept.focus_request, Some(issued.clone()));
    let inert = FocusFeedback {
        id: issued.id.clone(),
        target: Some(WindowId("win-a".to_owned())),
        revision: issued.issued_revision,
        disposition: crate::world_report::FocusDisposition::Called {
            setter: crate::world_report::FrameSetter::Accepted,
            reason: VisibilityReason::Empty,
        },
        pre: Some(WindowId("win-c".to_owned())),
        post: Some(WindowId("win-c".to_owned())),
        foreground_proven: false,
        arrival: Vec::new(),
        attempt_ms: 7,
    };
    let mut with_inert = report(5, survivors.clone(), vec![], "win-c", true, None, None);
    with_inert.focus_feedback = vec![inert];
    let kept2 = accepted(&mut engine, &with_inert);
    assert_eq!(
        kept2.focus_request,
        Some(issued.clone()),
        "accepted-unchanged over live C is inert"
    );
    let before: Vec<_> = kept2
        .windows
        .iter()
        .map(|row| (row.lifetime.0.clone(), row.allocation))
        .collect();
    // Focus probe first on the pristine layout: the observed leftward
    // probe from A reaches D.
    let (after_focus, focus_settlements) = run_batched(
        &mut engine,
        &report(6, survivors.clone(), vec![], "win-c", true, None, None),
        &[BatchedCommand::new(9, implicit_focus_dir("left"))],
    );
    assert_eq!(focus_settlements.len(), 1);
    assert!(
        !matches!(
            focus_settlements[0].disposition,
            CommandDisposition::Refused(_)
        ),
        "focus probe must not reject; got {:?}",
        focus_settlements[0].disposition
    );
    let next = after_focus.focus_request.clone().expect("new decision");
    assert_eq!(
        next.target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-d",
        "left of A among C/A/D is D"
    );
    assert_eq!(next.cause, FocusRequestCause::ExplicitCommand);
    assert_eq!(next.cmd_seq, Some(9));
    assert_eq!(next.id, "focus-6");
    // Move probe on a fresh engine so the focus supersession above cannot
    // disturb the layout: a leftward move from A changes the tiling and
    // keeps the subject on the mover A.
    let mut moved_engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let moved_issued = mint_close_a(&mut moved_engine);
    assert_eq!(
        moved_issued
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    let (after_move, move_settlements) = run_batched(
        &mut moved_engine,
        &report(4, survivors.clone(), vec![], "win-c", true, None, None),
        &[BatchedCommand::new(9, implicit_move_dir("left"))],
    );
    assert_eq!(move_settlements.len(), 1);
    assert!(
        matches!(
            move_settlements[0].disposition,
            CommandDisposition::Executed(None)
        ),
        "tiled move success carries no result; got {:?}",
        move_settlements[0].disposition
    );
    let after: Vec<_> = after_move
        .windows
        .iter()
        .map(|row| (row.lifetime.0.clone(), row.allocation))
        .collect();
    assert_ne!(before, after, "move must change the tiling allocation");
    assert_eq!(
        after_move.focus_request.as_ref().map(|row| row
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone()),
        Some("win-a".to_owned()),
        "move keeps the subject on A; got {:?}",
        after_move.focus_request
    );
}

/// Close retirement branches: target equality, changed user focus, and
/// target loss. Refusal and view-drift retirement reuse existing
/// coverage (`correlated_refusal_retires_pending_request`,
/// `adopted_view_change_supersedes_pending_request`).
#[test]
fn close_retirement_equality_changed_focus_target_loss() {
    let mut equality = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    mint_close_a(&mut equality);
    let survivors = vec![
        fact("win-c", "out-a", 0),
        fact("win-a", "out-a", 100),
        fact("win-d", "out-a", 200),
    ];
    let satisfied = accepted(
        &mut equality,
        &report(4, survivors.clone(), vec![], "win-a", true, None, None),
    );
    assert_eq!(satisfied.focus_request, None);
    let mut changed = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    mint_close_a(&mut changed);
    let superseded = accepted(
        &mut changed,
        &report(4, survivors.clone(), vec![], "win-d", true, None, None),
    );
    assert_eq!(superseded.focus_request, None);
    assert_eq!(
        changed.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-d".to_owned())),
        "changed user focus owns the subject after retirement"
    );
    let mut lost = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    mint_close_a(&mut lost);
    let retired = accepted(
        &mut lost,
        &report(
            4,
            vec![fact("win-c", "out-a", 0), fact("win-d", "out-a", 200)],
            vec!["win-a"],
            "win-c",
            true,
            None,
            None,
        ),
    );
    assert_eq!(retired.focus_request, None);
}

#[test]
fn trace_emits_pre_mint_close_equality_without_fabricating_request() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-c", "win-b"]);
    let mut sink = crate::world_diagnostics::VecSink::new(true);
    // Close win-b when host fallback already chose the MRU survivor win-c:
    // no retained request is minted, and trace logs id=- / issuingRev=- / request=not-created.
    let closed = accepted_with_sink(
        &mut engine,
        &report(
            4,
            vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)],
            vec!["win-b"],
            "win-c",
            true,
            None,
            None,
        ),
        &mut sink,
    );
    assert_eq!(closed.focus_request, None);
    let lines = sink.lines(crate::world_diagnostics::DiagnosticKind::FocusTrace);
    assert_eq!(
        lines.len(),
        1,
        "expected one pre-mint close equality trace: {lines:?}"
    );
    assert_eq!(
        lines[0],
        "omnitiler:core:trace ev=focus-eval gen=gen-1 req=req-4 obs=4 rev=4 id=- target=win-c issuingRev=- cause=positive-close cmdSeq=- decision=equality reason=already-target request=not-created"
    );
}

#[test]
fn trace_emits_retained_equality_and_terminal_retirements_for_admission_and_close() {
    // 1. AutomaticAdmission retained equality retirement
    let mut admission_engine =
        WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(
        &mut admission_engine,
        &report(
            1,
            vec![fact("win-a", "out-a", 0)],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let admitted = accepted(
        &mut admission_engine,
        &report(
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let req = admitted.focus_request.expect("admission focus request");
    assert_eq!(req.cause, FocusRequestCause::AutomaticAdmission);
    assert_eq!(
        req.target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );

    let mut sink = crate::world_diagnostics::VecSink::new(true);
    let satisfied = accepted_with_sink(
        &mut admission_engine,
        &report(
            3,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            vec![],
            "win-b",
            true,
            None,
            None,
        ),
        &mut sink,
    );
    assert_eq!(satisfied.focus_request, None);
    let admission_lines = sink.lines(crate::world_diagnostics::DiagnosticKind::FocusTrace);
    assert_eq!(
        admission_lines.len(),
        1,
        "admission equality: {admission_lines:?}"
    );
    assert_eq!(
        admission_lines[0],
        format!(
            "omnitiler:core:trace ev=focus-eval gen=gen-1 req=req-3 obs=3 rev=3 id={} target=win-b issuingRev={} cause=automatic-admission cmdSeq=- decision=equality reason=already-target",
            req.id, req.issued_revision
        )
    );

    let survivors = vec![
        fact("win-c", "out-a", 0),
        fact("win-a", "out-a", 100),
        fact("win-d", "out-a", 200),
    ];

    // 2. PositiveClose retained equality retirement
    let mut close_eq_engine =
        WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let close_eq_req = mint_close_a(&mut close_eq_engine);
    let mut sink = crate::world_diagnostics::VecSink::new(true);
    let satisfied = accepted_with_sink(
        &mut close_eq_engine,
        &report(4, survivors.clone(), vec![], "win-a", true, None, None),
        &mut sink,
    );
    assert_eq!(satisfied.focus_request, None);
    let close_eq_lines = sink.lines(crate::world_diagnostics::DiagnosticKind::FocusTrace);
    assert_eq!(close_eq_lines.len(), 1);
    assert_eq!(
        close_eq_lines[0],
        format!(
            "omnitiler:core:trace ev=focus-eval gen=gen-1 req=req-4 obs=4 rev=4 id={} target=win-a issuingRev={} cause=positive-close cmdSeq=- decision=equality reason=already-target",
            close_eq_req.id, close_eq_req.issued_revision
        )
    );

    // 3. NotCalled feedback retirement -> decision=no-call
    let mut not_called_engine =
        WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let close_req = mint_close_a(&mut not_called_engine);
    let mut sink = crate::world_diagnostics::VecSink::new(true);
    let mut with_feedback = report(4, survivors.clone(), vec![], "win-c", true, None, None);
    with_feedback.focus_feedback.push(FocusFeedback {
        id: close_req.id.clone(),
        target: close_req.target.feedback_target(),
        revision: close_req.issued_revision,
        disposition: crate::world_report::FocusDisposition::NotCalled {
            reason: crate::world_report::FocusNoCallReason::IdentityStale,
        },
        pre: Some(WindowId("win-c".to_owned())),
        post: Some(WindowId("win-c".to_owned())),
        foreground_proven: false,
        arrival: Vec::new(),
        attempt_ms: 0,
    });
    let retired = accepted_with_sink(&mut not_called_engine, &with_feedback, &mut sink);
    assert_eq!(retired.focus_request, None);
    let close_lines = sink.lines(crate::world_diagnostics::DiagnosticKind::FocusTrace);
    assert_eq!(
        close_lines.len(),
        1,
        "close feedback retirement: {close_lines:?}"
    );
    assert_eq!(
        close_lines[0],
        format!(
            "omnitiler:core:trace ev=focus-eval gen=gen-1 req=req-4 obs=4 rev=4 id={} target=win-a issuingRev={} cause=positive-close cmdSeq=- decision=no-call reason=focus-identity-stale",
            close_req.id, close_req.issued_revision
        )
    );

    // 4. Refused feedback retirement -> decision=called reason=native-refused
    let mut refused_engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let refused_req = mint_close_a(&mut refused_engine);
    let mut sink = crate::world_diagnostics::VecSink::new(true);
    let mut with_feedback = report(4, survivors.clone(), vec![], "win-c", true, None, None);
    with_feedback.focus_feedback.push(FocusFeedback {
        id: refused_req.id.clone(),
        target: refused_req.target.feedback_target(),
        revision: refused_req.issued_revision,
        disposition: crate::world_report::FocusDisposition::Called {
            setter: crate::world_report::FrameSetter::Refused,
            reason: VisibilityReason::NativeRefused,
        },
        pre: Some(WindowId("win-c".to_owned())),
        post: Some(WindowId("win-c".to_owned())),
        foreground_proven: true,
        arrival: Vec::new(),
        attempt_ms: 0,
    });
    let retired = accepted_with_sink(&mut refused_engine, &with_feedback, &mut sink);
    assert_eq!(retired.focus_request, None);
    let refused_lines = sink.lines(crate::world_diagnostics::DiagnosticKind::FocusTrace);
    assert_eq!(refused_lines.len(), 1);
    assert_eq!(
        refused_lines[0],
        format!(
            "omnitiler:core:trace ev=focus-eval gen=gen-1 req=req-4 obs=4 rev=4 id={} target=win-a issuingRev={} cause=positive-close cmdSeq=- decision=called reason=native-refused",
            refused_req.id, refused_req.issued_revision
        )
    );

    // 5. Threw feedback retirement -> decision=called reason=unsupported
    let mut threw_engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let threw_req = mint_close_a(&mut threw_engine);
    let mut sink = crate::world_diagnostics::VecSink::new(true);
    let mut with_feedback = report(4, survivors.clone(), vec![], "win-c", true, None, None);
    with_feedback.focus_feedback.push(FocusFeedback {
        id: threw_req.id.clone(),
        target: threw_req.target.feedback_target(),
        revision: threw_req.issued_revision,
        disposition: crate::world_report::FocusDisposition::Called {
            setter: crate::world_report::FrameSetter::Threw,
            reason: VisibilityReason::Unsupported,
        },
        pre: Some(WindowId("win-c".to_owned())),
        post: Some(WindowId("win-c".to_owned())),
        foreground_proven: false,
        arrival: Vec::new(),
        attempt_ms: 0,
    });
    let retired = accepted_with_sink(&mut threw_engine, &with_feedback, &mut sink);
    assert_eq!(retired.focus_request, None);
    let threw_lines = sink.lines(crate::world_diagnostics::DiagnosticKind::FocusTrace);
    assert_eq!(threw_lines.len(), 1);
    assert_eq!(
        threw_lines[0],
        format!(
            "omnitiler:core:trace ev=focus-eval gen=gen-1 req=req-4 obs=4 rev=4 id={} target=win-a issuingRev={} cause=positive-close cmdSeq=- decision=called reason=unsupported",
            threw_req.id, threw_req.issued_revision
        )
    );

    // 6. target-closed retirement: the pending survivor itself closed.
    // It never held focus, so nothing re-freezes from its frozen domain
    // and no equality row follows the retirement.
    let mut closed_engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let closed_req = mint_close_a(&mut closed_engine);
    let mut sink = crate::world_diagnostics::VecSink::new(true);
    let retired = accepted_with_sink(
        &mut closed_engine,
        &report(
            4,
            vec![fact("win-c", "out-a", 0), fact("win-d", "out-a", 200)],
            vec!["win-a"],
            "win-c",
            true,
            None,
            None,
        ),
        &mut sink,
    );
    assert_eq!(retired.focus_request, None);
    let closed_lines = sink.lines(crate::world_diagnostics::DiagnosticKind::FocusTrace);
    assert_eq!(
        closed_lines.len(),
        1,
        "target-closed trace only, no re-freeze: {closed_lines:?}"
    );
    assert_eq!(
        closed_lines[0],
        format!(
            "omnitiler:core:trace ev=focus-eval gen=gen-1 req=req-4 obs=4 rev=4 id={} target=win-a issuingRev={} cause=positive-close cmdSeq=- decision=no-call reason=target-closed",
            closed_req.id, closed_req.issued_revision
        )
    );

    // 7. focus-unproven retirement (PositiveClose with empty + unknown foreground)
    let mut unproven_engine =
        WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let unproven_req = mint_close_a(&mut unproven_engine);
    let mut sink = crate::world_diagnostics::VecSink::new(true);
    let retired = accepted_with_sink(
        &mut unproven_engine,
        &report(4, survivors.clone(), vec![], "", false, None, None),
        &mut sink,
    );
    assert_eq!(retired.focus_request, None);
    let unproven_lines = sink.lines(crate::world_diagnostics::DiagnosticKind::FocusTrace);
    assert_eq!(unproven_lines.len(), 1);
    assert_eq!(
        unproven_lines[0],
        format!(
            "omnitiler:core:trace ev=focus-eval gen=gen-1 req=req-4 obs=4 rev=4 id={} target=win-a issuingRev={} cause=positive-close cmdSeq=- decision=no-call reason=focus-unproven",
            unproven_req.id, unproven_req.issued_revision
        )
    );

    // 8. Snapshot-only eligible foreground intent retires.
    let mut baseline_engine =
        WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let baseline_req = mint_close_a(&mut baseline_engine);
    let mut sink = crate::world_diagnostics::VecSink::new(true);
    let retired = accepted_with_sink(
        &mut baseline_engine,
        &report(4, survivors.clone(), vec![], "win-d", true, None, None),
        &mut sink,
    );
    assert_eq!(retired.focus_request, None);
    let baseline_lines = sink.lines(crate::world_diagnostics::DiagnosticKind::FocusTrace);
    let baseline_evals: Vec<_> = baseline_lines
        .iter()
        .filter(|line| line.contains(" ev=focus-eval "))
        .collect();
    assert_eq!(baseline_evals.len(), 1);
    assert_eq!(
        baseline_evals[0],
        &format!(
            "omnitiler:core:trace ev=focus-eval gen=gen-1 req=req-4 obs=4 rev=4 id={} target=win-a issuingRev={} cause=positive-close cmdSeq=- decision=no-call reason=foreground-intent",
            baseline_req.id, baseline_req.issued_revision
        )
    );

    // 9. A coverage gap retires without inventing a new request.
    let mut gap_engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let gap_req = mint_close_a(&mut gap_engine);
    let mut capture = report(4, survivors.clone(), vec![], "win-c", true, None, None);
    capture.focus_changes = Some(crate::world_report::FocusChanges {
        after: Some(gap_engine.state_revision()),
        events: None,
    });
    let mut sink = crate::world_diagnostics::VecSink::new(true);
    assert!(
        accepted_with_sink(&mut gap_engine, &capture, &mut sink)
            .focus_request
            .is_none()
    );
    let gap_lines = sink.lines(crate::world_diagnostics::DiagnosticKind::FocusTrace);
    assert_eq!(
        gap_lines,
        vec![format!(
            "omnitiler:core:trace ev=focus-eval gen=gen-1 req=req-4 obs=4 rev=4 id={} target=win-a issuingRev={} cause=positive-close cmdSeq=- decision=no-call reason=focus-evidence-gap",
            gap_req.id, gap_req.issued_revision
        )]
    );

    // 10. Deterministic trace-off check (independent of external OMNITILER_TRACE env).
    let mut disabled_engine =
        WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    mint_close_a(&mut disabled_engine);
    let mut sink = crate::world_diagnostics::VecSink::new(false);
    assert!(!crate::world_diagnostics::trace_enabled(Some(&mut sink)));
    let satisfied = accepted_with_sink(
        &mut disabled_engine,
        &report(4, survivors.clone(), vec![], "win-a", true, None, None),
        &mut sink,
    );
    assert_eq!(satisfied.focus_request, None);
    let captured_while_disabled = sink.lines(crate::world_diagnostics::DiagnosticKind::FocusTrace);
    assert!(
        captured_while_disabled.is_empty(),
        "disabled trace must emit zero lines: {captured_while_disabled:?}"
    );
}

#[test]
fn after_shown_equality_holds_at_source_until_destination_arrival() {
    // Foreground equality alone must not retire a selection-backed request
    // while the frozen mover is still readably at its source home: KWin
    // retains activation authority until the destination observation.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let target = WindowId("win-a".to_owned());
    let output = OutputId("out-a".to_owned());
    let source = crate::session::DomainKey {
        output: output.clone(),
        workspace: WorkspaceId("ws-1".to_owned()),
    };
    let destination = crate::session::DomainKey {
        output: output.clone(),
        workspace: WorkspaceId("ws-2".to_owned()),
    };
    let frame = rect(8, 8, 784, 584);
    let effect = OneShotEffect::explicit_focus(3, target.clone(), 3);
    engine.world.settlement.retained_selection.insert(
        output.clone(),
        RetainedSelection {
            effect: Some(effect.clone()),
            parent_op: "op-3".to_owned(),
            home: destination.clone(),
            rev: 1,
            obs: 1,
            members: vec![FrozenArrivalMember {
                window: target.clone(),
                home: destination.clone(),
            }],
            switch_members: Vec::new(),
            switch_evidence: std::collections::BTreeMap::new(),
            feedback: None,
            arrival_ready: false,
            observed_focus: false,
            scoped_pick: false,
            view_targets: std::collections::BTreeMap::new(),
            view_raw: std::collections::BTreeMap::new(),
            selected: vec![destination.clone()],
            affected: vec![output.clone()],
        },
    );
    engine.world.focus.pending_focus = Some(PendingFocus {
        id: effect.id,
        target: crate::world_report::FocusTarget::Window(target.clone()),
        output: output.clone(),
        workspace: "ws-2".to_owned(),
        issued_revision: 3,
        cause: FocusRequestCause::ExplicitCommand,
        cmd_seq: Some(3),
        after_shown: Some(AfterShown {
            op: "op-3".to_owned(),
            obs: 1,
            members: vec![AfterShownMember {
                win: target.clone(),
                out: output.clone(),
                ws: "ws-2".to_owned(),
            }],
            views: Vec::new(),
            selected: Vec::new(),
            departing: Vec::new(),
        }),
        feedback: None,
        recorded_fallback: None,
        recorded_fallback_via_other_output: false,
        stale_minimized_foreground: None,
        active_destination: None,
    });
    let mut row = fact("win-a", "out-a", 8);
    row.rect = Some(frame);
    engine
        .world
        .staged
        .facts
        .insert(target.clone(), row.clone());
    engine
        .world
        .staged
        .homing
        .insert(target.clone(), source.clone());
    let source_report = report(4, vec![row.clone()], vec![], "win-a", true, None, None);
    engine.world.staged.screens = source_report.screens.clone();
    let staged_observation = std::sync::Arc::make_mut(&mut engine.world.staged.observation);
    staged_observation.inventory_complete = source_report.inventory_complete;
    staged_observation.observation_seq = source_report.observation_seq;
    engine.tx(|tx| {
        tx.freeze_departure_focus(&source_report, 4, None, None);
        tx.settle_selection_switch(Some(&source_report), None);
    });
    assert!(
        engine.world.focus.pending_focus.is_some(),
        "source-home equality holds the request"
    );
    // The next observation joins the mover at its frozen destination; the
    // same equality now retires without minting another setter.
    engine
        .world
        .staged
        .homing
        .insert(target.clone(), destination);
    let arrival_report = report(5, vec![row], vec![], "win-a", true, None, None);
    std::sync::Arc::make_mut(&mut engine.world.staged.observation).observation_seq =
        arrival_report.observation_seq;
    engine.tx(|tx| {
        tx.freeze_departure_focus(&arrival_report, 5, None, None);
        tx.settle_selection_switch(Some(&arrival_report), None);
    });
    assert!(
        engine.world.focus.pending_focus.is_none(),
        "destination arrival retires equality"
    );
}

#[test]
fn close_with_workspace_tiling_off_focuses_mru_survivor() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
    ];
    let booted = accepted(
        &mut engine,
        &report(1, windows.clone(), vec![], "win-a", true, None, None),
    );
    let ws = view_of(&booted, "out-a");
    let off = accepted(
        &mut engine,
        &report(
            2,
            windows.clone(),
            vec![],
            "win-a",
            true,
            Some(41),
            Some(WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(ws.clone()),
                tiled: false,
            }),
        ),
    );
    let row = off
        .workspaces
        .iter()
        .find(|row| row.output.0 == "out-a" && row.id == ws)
        .expect("workspace row");
    assert_eq!(row.tiling_mode, TilingMode::Floating);
    // Focus order is recorded with tiling already off.
    focus_sequence(&mut engine, 3, &windows, &["win-a", "win-c", "win-b"]);
    // win-b holds focus and closes with tiling off: the most recently
    // used survivor (win-c, focused before win-b) takes focus.
    let closed = accepted(
        &mut engine,
        &report(
            6,
            vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)],
            vec!["win-b"],
            "",
            true,
            None,
            None,
        ),
    );
    let request = closed
        .focus_request
        .expect("close focus minted with tiling off");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-c"
    );
    assert_eq!(request.output.0, "out-a");
    assert_eq!(request.workspace, ws);
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
}
#[test]
fn workspace_return_after_tiling_off_focus_is_unchanged() {
    // A focus recorded while tiling is off updates only the close-focus
    // recency order: the canonical slot (and cursor) keep their tiled-era
    // values, so after tiling is switched back on, leaving and returning
    // to the workspace remembers the same window as if the tiling-off
    // focus had never recorded canonically.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
    ];
    let booted = accepted(
        &mut engine,
        &report(1, windows.clone(), vec![], "win-a", true, None, None),
    );
    let ws = view_of(&booted, "out-a");
    let other = booted
        .workspaces
        .iter()
        .find(|row| row.output.0 == "out-a" && row.id != ws)
        .map(|row| row.id.clone())
        .expect("second workspace on out-a");
    // win-b is the tiled-era canonical slot for ws.
    let _ = accepted(
        &mut engine,
        &report(2, windows.clone(), vec![], "win-b", true, None, None),
    );
    let _ = accepted(
        &mut engine,
        &report(
            3,
            windows.clone(),
            vec![],
            "win-b",
            true,
            Some(41),
            Some(WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(ws.clone()),
                tiled: false,
            }),
        ),
    );
    // Direct focus on win-c with tiling off (host has not applied it yet).
    let focused_off = accepted(
        &mut engine,
        &report(
            4,
            windows.clone(),
            vec![],
            "",
            true,
            Some(42),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-c".to_owned())),
            }),
        ),
    );
    assert_eq!(
        focused_off.focus_request.as_ref().map(|request| request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-c"),
        "tiling-off focus still publishes its own request"
    );
    // The host applied the tiling-off focus by the retile report: the
    // pending request retires on foreground equality there, so nothing
    // re-records win-c canonically once tiling is back on.
    let _ = accepted(
        &mut engine,
        &report(
            5,
            windows.clone(),
            vec![],
            "win-c",
            true,
            Some(43),
            Some(WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(ws.clone()),
                tiled: true,
            }),
        ),
    );
    let _ = accepted(
        &mut engine,
        &report(
            6,
            windows.clone(),
            vec![],
            "",
            true,
            Some(44),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(other.clone()),
            }),
        ),
    );
    let back = accepted(
        &mut engine,
        &report(
            7,
            windows.clone(),
            vec![],
            "",
            true,
            Some(45),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(ws.clone()),
            }),
        ),
    );
    let request = back
        .focus_request
        .expect("workspace return remembers a window");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b",
        "return remembers the tiled-era slot, not the tiling-off focus"
    );
    assert_eq!(request.workspace, ws);
}

#[test]
fn modal_dialog_is_recency_survivor() {
    // The approved close rule is plain MRU over ordinary windows: a modal
    // dialog is an ordinary survivor when it is the most recently focused.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut modal = fact("win-m", "out-a", 300);
    modal.modal = Some(true);
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        modal.clone(),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-m", "win-b"]);
    let closed = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("win-a", "out-a", 0), modal],
            vec!["win-b"],
            "",
            true,
            None,
            None,
        ),
    );
    let request = closed
        .focus_request
        .expect("close focus minted for modal survivor");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-m"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
}

#[test]
fn held_window_recency_survives_complete_inventory_prune() {
    // A complete inventory that carries a window only as a held row (no
    // fact) must not prune its close-focus recency: when it returns, it
    // is still the most recently used survivor.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-h", "out-a", 200),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-h", "win-b"]);
    let mut held_report = report(
        4,
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
        vec![],
        "win-b",
        true,
        None,
        None,
    );
    held_report.held_windows = vec![HeldWindowRow {
        window: WindowId("win-h".to_owned()),
        ordinal: 2,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::ConflictingFact,
    }];
    let _ = accepted(&mut engine, &held_report);
    let _ = accepted(
        &mut engine,
        &report(5, windows.clone(), vec![], "win-b", true, None, None),
    );
    let closed = accepted(
        &mut engine,
        &report(
            6,
            vec![fact("win-a", "out-a", 0), fact("win-h", "out-a", 200)],
            vec!["win-b"],
            "",
            true,
            None,
            None,
        ),
    );
    let request = closed
        .focus_request
        .expect("close focus minted after held episode");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-h",
        "held window kept its recency through the complete-inventory prune"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
}

#[test]
fn rejected_host_fallback_is_not_recorded_as_used() {
    // Recency X,A,B,C: C closes and the host falls back to X, but the
    // correction mints B. X was rejected by that correction, so it must
    // not enter recency: when B then really closes (host again to X),
    // the survivor is A, not X.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-x", "out-a", 0),
        fact("win-a", "out-a", 100),
        fact("win-b", "out-a", 200),
        fact("win-c", "out-a", 300),
    ];
    focus_sequence(
        &mut engine,
        1,
        &windows,
        &["win-x", "win-a", "win-b", "win-c"],
    );
    let survivors = vec![
        fact("win-x", "out-a", 0),
        fact("win-a", "out-a", 100),
        fact("win-b", "out-a", 200),
    ];
    let first = accepted(
        &mut engine,
        &report(
            5,
            survivors.clone(),
            vec!["win-c"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    let first_req = first.focus_request.expect("correction mints B");
    assert_eq!(
        first_req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_eq!(first_req.cause, FocusRequestCause::PositiveClose);
    // The minted B is really focused (host applies it), then B closes
    // with the host again landing on X.
    accepted(
        &mut engine,
        &report(6, survivors.clone(), vec![], "win-b", true, None, None),
    );
    let second = accepted(
        &mut engine,
        &report(
            7,
            vec![fact("win-x", "out-a", 0), fact("win-a", "out-a", 100)],
            vec!["win-b"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    let second_req = second.focus_request.expect("next survivor minted");
    assert_eq!(
        second_req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a",
        "rejected fallback X never became second-newest recency"
    );
    assert_eq!(second_req.cause, FocusRequestCause::PositiveClose);
}

#[test]
fn tiling_off_close_without_recency_falls_back_to_identity_member() {
    // Fresh engine: only win-b is ever focused (one recency entry, the
    // closing window itself). With tiling off there is no layout order,
    // so the survivor falls back to live members in identity order.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
    ];
    let booted = accepted(
        &mut engine,
        &report(1, windows.clone(), vec![], "", true, None, None),
    );
    let ws = view_of(&booted, "out-a");
    accepted(
        &mut engine,
        &report(
            2,
            windows.clone(),
            vec![],
            "",
            true,
            Some(41),
            Some(WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(ws),
                tiled: false,
            }),
        ),
    );
    accepted(
        &mut engine,
        &report(3, windows.clone(), vec![], "win-b", true, None, None),
    );
    let closed = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)],
            vec!["win-b"],
            "",
            true,
            None,
            None,
        ),
    );
    let request = closed
        .focus_request
        .expect("identity fallback mints a survivor");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
}

#[test]
fn pending_survivor_closing_does_not_refreeze() {
    // Fast repeated close: recency A,B,C on out-a, D resting on out-b.
    // C closes (host lands on D) and mints B; before focus reaches B,
    // B itself closes in the next report. B never held focus, so it
    // cannot originate a second correction: no alternate mints and
    // the host fallback D stands (quick-successive-closes backlog gap).
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
        fact("win-d", "out-b", 800),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b", "win-c"]);
    let first = accepted(
        &mut engine,
        &report(
            4,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-d", "out-b", 800),
            ],
            vec!["win-c"],
            "win-d",
            true,
            None,
            None,
        ),
    );
    let first_req = first.focus_request.expect("first close mints B");
    assert_eq!(
        first_req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    let second = accepted(
        &mut engine,
        &report(
            5,
            vec![fact("win-a", "out-a", 0), fact("win-d", "out-b", 800)],
            vec!["win-b"],
            "win-d",
            true,
            None,
            None,
        ),
    );
    assert_eq!(
        second.focus_request, None,
        "a pending survivor closing before holding focus re-freezes nothing"
    );
}

#[test]
fn pending_survivor_close_after_user_click_mints_nothing() {
    // The user moved on in the same report the pending survivor
    // closed: clicking E must never be overridden by a correction
    // re-frozen from the dead request's frozen domain.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
        fact("win-x", "out-a", 300),
        fact("win-e", "out-b", 800),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b", "win-c"]);
    let first = accepted(
        &mut engine,
        &report(
            4,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-x", "out-a", 300),
                fact("win-e", "out-b", 800),
            ],
            vec!["win-c"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    let first_req = first.focus_request.expect("first close mints B");
    assert_eq!(
        first_req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    // B closes and the user is on E in the same report: no mint.
    let second = accepted(
        &mut engine,
        &report(
            5,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-x", "out-a", 300),
                fact("win-e", "out-b", 800),
            ],
            vec!["win-b"],
            "win-e",
            true,
            None,
            None,
        ),
    );
    assert_eq!(
        second.focus_request, None,
        "the user's same-report click is never overridden"
    );
}

#[test]
fn inert_pending_survivor_closing_later_mints_nothing() {
    // The host ignores the correction and focus rests on D through a
    // quiet report (the request stays retained, inert). When B then
    // closes in the background, nothing may steal focus from D.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
        fact("win-d", "out-b", 800),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b", "win-c"]);
    let with_b = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-d", "out-b", 800),
    ];
    let first = accepted(
        &mut engine,
        &report(4, with_b.clone(), vec!["win-c"], "win-d", true, None, None),
    );
    let first_req = first.focus_request.expect("first close mints B");
    assert_eq!(
        first_req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    let quiet = accepted(
        &mut engine,
        &report(5, with_b, vec![], "win-d", true, None, None),
    );
    let retained = quiet
        .focus_request
        .expect("inert request stays retained and stable");
    assert_eq!(retained.id, first_req.id);
    let second = accepted(
        &mut engine,
        &report(
            6,
            vec![fact("win-a", "out-a", 0), fact("win-d", "out-b", 800)],
            vec!["win-b"],
            "win-d",
            true,
            None,
            None,
        ),
    );
    assert_eq!(
        second.focus_request, None,
        "a stale inert request never fires minutes later"
    );
}

#[test]
fn focused_close_on_other_display_keeps_its_own_origin() {
    // An in-flight PositiveClose(B) on out-a exists while D on out-b
    // is the observed focus. D and B close in one report: the origin
    // is D's own close on out-b, so the survivor comes from out-b,
    // never from B's frozen out-a domain.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
        fact("win-e", "out-b", 800),
        fact("win-f", "out-b", 900),
        fact("win-d", "out-b", 1000),
    ];
    focus_sequence(
        &mut engine,
        1,
        &windows,
        &["win-a", "win-b", "win-c", "win-e", "win-f", "win-d"],
    );
    // Re-focus C so its close originates from out-a (prev = C), the
    // host falls back cross-display to D, and B mints on out-a.
    accepted(
        &mut engine,
        &report(7, windows.clone(), vec![], "win-c", true, None, None),
    );
    let first = accepted(
        &mut engine,
        &report(
            8,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-e", "out-b", 800),
                fact("win-f", "out-b", 900),
                fact("win-d", "out-b", 1000),
            ],
            vec!["win-c"],
            "win-d",
            true,
            None,
            None,
        ),
    );
    let first_req = first.focus_request.expect("first close mints B");
    assert_eq!(
        first_req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    let second = accepted(
        &mut engine,
        &report(
            9,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-e", "out-b", 800),
                fact("win-f", "out-b", 900),
            ],
            vec!["win-d", "win-b"],
            "win-e",
            true,
            None,
            None,
        ),
    );
    let second_req = second
        .focus_request
        .expect("D's own close mints its out-b survivor");
    assert_eq!(
        second_req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-f",
        "survivor comes from the focused close's display, not the pending frozen one"
    );
    assert_eq!(second_req.cause, FocusRequestCause::PositiveClose);
}

#[test]
fn user_return_to_rejected_fallback_records_it() {
    // Recency X,A,S,C: C closes, host falls back to X, correction
    // mints S and X is skipped. The user then really focuses S and
    // clicks straight back to X in the next report: that real focus
    // must record X newest despite prev == observed, or X stays
    // oldest and loses the next close contest it should win.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-x", "out-a", 0),
        fact("win-a", "out-a", 100),
        fact("win-s", "out-a", 200),
        fact("win-c", "out-a", 300),
    ];
    focus_sequence(
        &mut engine,
        1,
        &windows,
        &["win-x", "win-a", "win-s", "win-c"],
    );
    let survivors = vec![
        fact("win-x", "out-a", 0),
        fact("win-a", "out-a", 100),
        fact("win-s", "out-a", 200),
    ];
    let first = accepted(
        &mut engine,
        &report(
            5,
            survivors.clone(),
            vec!["win-c"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    let first_req = first.focus_request.expect("correction mints S");
    assert_eq!(
        first_req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-s"
    );
    // S really focused, then the user clicked back to X: the interval
    // proves real intent for X, and the pending request settles.
    let mut back = report(6, survivors.clone(), vec![], "win-x", true, None, None);
    back.focus_changes = Some(crate::world_report::FocusChanges {
        after: Some(engine.state_revision()),
        events: Some(vec![
            crate::world_report::FocusChange::Foreground {
                win: Some(WindowId("win-s".to_owned())),
            },
            crate::world_report::FocusChange::Foreground {
                win: Some(WindowId("win-x".to_owned())),
            },
        ]),
    });
    accepted(&mut engine, &back);
    // Focus S plainly and close it: with X recorded, the survivor is
    // X; without the recording it would be A.
    accepted(
        &mut engine,
        &report(7, survivors.clone(), vec![], "win-s", true, None, None),
    );
    let second = accepted(
        &mut engine,
        &report(
            8,
            vec![fact("win-x", "out-a", 0), fact("win-a", "out-a", 100)],
            vec!["win-s"],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let second_req = second.focus_request.expect("next survivor minted");
    assert_eq!(
        second_req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-x",
        "the user's real return to X entered recency"
    );
    assert_eq!(second_req.cause, FocusRequestCause::PositiveClose);
}

#[test]
fn vetoed_close_correction_fallback_records_once_retired() {
    // Recency X,A,S,C: C closes, host falls back to X, correction
    // mints S and X is skipped. The adapter vetoes the correction
    // (terminal foreground-changed) and X simply stays focused:
    // once retired unapplied, X records - it is the real foreground
    // history the next close must contest. While the correction was
    // still pending (the veto report before it lands), X must not
    // record ahead of S.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-x", "out-a", 0),
        fact("win-a", "out-a", 100),
        fact("win-s", "out-a", 200),
        fact("win-c", "out-a", 300),
    ];
    focus_sequence(
        &mut engine,
        1,
        &windows,
        &["win-x", "win-a", "win-s", "win-c"],
    );
    let survivors = vec![
        fact("win-x", "out-a", 0),
        fact("win-a", "out-a", 100),
        fact("win-s", "out-a", 200),
    ];
    let first = accepted(
        &mut engine,
        &report(
            5,
            survivors.clone(),
            vec!["win-c"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    let first_req = first.focus_request.expect("correction mints S");
    assert_eq!(
        first_req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-s"
    );
    // Still pending, still on X: no recording yet (slow-adapter guard).
    let pending_reply = accepted(
        &mut engine,
        &report(6, survivors.clone(), vec![], "win-x", true, None, None),
    );
    assert_eq!(
        pending_reply
            .focus_request
            .as_ref()
            .map(|req| req.id.as_str()),
        Some(first_req.id.as_str()),
        "correction still pending on the quiet report"
    );
    // The veto lands: terminal not-called feedback retires the
    // correction while X stays focused, so X records now.
    accepted(
        &mut engine,
        &with_feedback(
            report(7, survivors.clone(), vec![], "win-x", true, None, None),
            vec![feedback_row(FeedbackRow {
                id: &first_req.id,
                target: "win-s",
                revision: first_req.issued_revision,
                setter: None,
                reason: VisibilityReason::ForegroundChanged,
                pre: Some("win-x"),
                post: Some("win-x"),
                proven: true,
            })],
        ),
    );
    // Focus S plainly and close it: survivor X (recorded at the veto)
    // over A.
    accepted(
        &mut engine,
        &report(8, survivors.clone(), vec![], "win-s", true, None, None),
    );
    let second = accepted(
        &mut engine,
        &report(
            9,
            vec![fact("win-x", "out-a", 0), fact("win-a", "out-a", 100)],
            vec!["win-s"],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let second_req = second.focus_request.expect("next survivor minted");
    assert_eq!(
        second_req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-x",
        "the vetoed correction's fallback entered recency once retired"
    );
    assert_eq!(second_req.cause, FocusRequestCause::PositiveClose);
}

#[test]
fn publish_vetoed_close_correction_records_fallback() {
    // Recency X,A,S,C with a fullscreen sibling FS: C closes, the
    // host falls back to X, the correction mints S but publish
    // validation vetoes it (fullscreen sibling), so no correction is
    // ever issued. X still stood focused, so it must record at
    // publish: when the user then switches X -> S and S later
    // closes, the survivor is X, not A.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut fullscreen = fact("win-fs", "out-a", 400);
    fullscreen.fullscreen = Some(true);
    let windows = vec![
        fact("win-x", "out-a", 0),
        fact("win-a", "out-a", 100),
        fact("win-s", "out-a", 200),
        fact("win-c", "out-a", 300),
        fullscreen.clone(),
    ];
    focus_sequence(
        &mut engine,
        1,
        &windows,
        &["win-x", "win-a", "win-s", "win-c"],
    );
    let first = accepted(
        &mut engine,
        &report(
            5,
            vec![
                fact("win-x", "out-a", 0),
                fact("win-a", "out-a", 100),
                fact("win-s", "out-a", 200),
                fullscreen,
            ],
            vec!["win-c"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    assert_eq!(
        first.focus_request, None,
        "fullscreen sibling vetoes the correction at publish"
    );
    assert_eq!(
        engine.world.focus.skipped_close_fallback, None,
        "the vetoed correction's fallback records at publish, not on a later quiet report"
    );
    // The user switches straight from X to S (no quiet X report), then
    // S genuinely closes with the host landing on A.
    let survivors = vec![
        fact("win-x", "out-a", 0),
        fact("win-a", "out-a", 100),
        fact("win-s", "out-a", 200),
    ];
    accepted(
        &mut engine,
        &report(6, survivors.clone(), vec![], "win-s", true, None, None),
    );
    let second = accepted(
        &mut engine,
        &report(
            7,
            vec![fact("win-x", "out-a", 0), fact("win-a", "out-a", 100)],
            vec!["win-s"],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let second_req = second.focus_request.expect("next survivor minted");
    assert_eq!(
        second_req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-x",
        "X stood focused when the correction was vetoed, so it beats A"
    );
    assert_eq!(second_req.cause, FocusRequestCause::PositiveClose);
}

#[test]
fn closed_skipped_fallback_is_pruned() {
    // Recency X,A,S,C: C closes, host falls back to X, correction
    // mints S and X is skipped. X then closes while a stale
    // focused_global still names it and S stays pending: the skipped
    // fallback must not survive X's death in lifetime pruning.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-x", "out-a", 0),
        fact("win-a", "out-a", 100),
        fact("win-s", "out-a", 200),
        fact("win-c", "out-a", 300),
    ];
    focus_sequence(
        &mut engine,
        1,
        &windows,
        &["win-x", "win-a", "win-s", "win-c"],
    );
    let survivors = vec![
        fact("win-x", "out-a", 0),
        fact("win-a", "out-a", 100),
        fact("win-s", "out-a", 200),
    ];
    let first = accepted(
        &mut engine,
        &report(
            5,
            survivors.clone(),
            vec!["win-c"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    let first_req = first.focus_request.expect("correction mints S");
    assert_eq!(
        first_req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-s"
    );
    assert_eq!(
        engine.world.focus.skipped_close_fallback,
        Some(WindowId("win-x".to_owned())),
        "fallback skipped while the correction is pending"
    );
    accepted(
        &mut engine,
        &report(
            6,
            vec![fact("win-a", "out-a", 100), fact("win-s", "out-a", 200)],
            vec!["win-x"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    assert_eq!(
        engine.world.focus.skipped_close_fallback, None,
        "a closed skipped fallback is pruned with its lifetime"
    );
}

#[test]
fn evidence_gap_retirement_does_not_record_skipped_fallback() {
    // Recency X,A,S,C: C closes, host falls back to X, correction
    // mints S and X is skipped. The next report carries no focus
    // evidence (events gap), so the correction retires unproven -
    // not proven unapplied - and X must not record: when S lands
    // late and then really closes, A is the survivor, not the
    // never-chosen fallback X.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-x", "out-a", 0),
        fact("win-a", "out-a", 100),
        fact("win-s", "out-a", 200),
        fact("win-c", "out-a", 300),
    ];
    focus_sequence(
        &mut engine,
        1,
        &windows,
        &["win-x", "win-a", "win-s", "win-c"],
    );
    let survivors = vec![
        fact("win-x", "out-a", 0),
        fact("win-a", "out-a", 100),
        fact("win-s", "out-a", 200),
    ];
    let first = accepted(
        &mut engine,
        &report(
            5,
            survivors.clone(),
            vec!["win-c"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    let first_req = first.focus_request.expect("correction mints S");
    assert_eq!(
        first_req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-s"
    );
    let mut gapped = report(6, survivors.clone(), vec![], "win-x", true, None, None);
    gapped.focus_changes = Some(crate::world_report::FocusChanges {
        after: Some(engine.state_revision()),
        events: None,
    });
    accepted(&mut engine, &gapped);
    assert_eq!(
        engine.world.focus.skipped_close_fallback, None,
        "an evidence-gap retirement drops the fallback unrecorded"
    );
    // The correction lands late, then S really closes (host to A):
    // A already holds focus as the survivor, so nothing mints.
    accepted(
        &mut engine,
        &report(7, survivors.clone(), vec![], "win-s", true, None, None),
    );
    let second = accepted(
        &mut engine,
        &report(
            8,
            vec![fact("win-x", "out-a", 0), fact("win-a", "out-a", 100)],
            vec!["win-s"],
            "win-a",
            true,
            None,
            None,
        ),
    );
    assert_eq!(
        second.focus_request, None,
        "the never-chosen fallback X never recorded ahead of A"
    );
}

#[test]
fn maximised_float_is_eligible_close_survivor() {
    // Approved rule excludes only minimised/fullscreen/sticky: a
    // maximised ordinary float is an eligible survivor and wins as MRU.
    let mut maximized_float = float_fact("win-m", "out-a", 100);
    maximized_float.maximized = Some(true);
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        maximized_float.clone(),
        fact("win-b", "out-a", 200),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-m", "win-b"]);
    let closed = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("win-a", "out-a", 0), maximized_float],
            vec!["win-b"],
            "",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.expect("maximised float survivor");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-m"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
}

#[test]
fn maximised_sibling_does_not_cancel_close_correction() {
    // A maximised non-fullscreen sibling that was never focused must
    // not retire the positive-close correction at validation; a
    // fullscreen sibling still would (covered by existing fences).
    let mut maximized_float = float_fact("win-m", "out-a", 200);
    maximized_float.maximized = Some(true);
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        maximized_float.clone(),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-b"]);
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-a", "out-a", 0), maximized_float],
            vec!["win-b"],
            "",
            true,
            None,
            None,
        ),
    );
    let request = closed
        .focus_request
        .expect("correction survives maximised sibling");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
}

#[test]
fn mru_dialog_is_close_survivor() {
    // Approved rule: a dialog that was most recently used gets close
    // focus like any window. Tiled win-a, then dialog win-d, then the
    // focused win-x closes: the survivor is win-d.
    let mut dialog = fact("win-d", "out-a", 100);
    dialog.window_type = Some(crate::world_report::WindowType::Dialog);
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        dialog.clone(),
        fact("win-x", "out-a", 200),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-d", "win-x"]);
    let closed = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("win-a", "out-a", 0), dialog],
            vec!["win-x"],
            "",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.expect("dialog survivor minted");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-d"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
}

#[test]
fn host_blocking_dialog_fallback_is_left_alone() {
    // The host itself falls back to a blocking (modal) dialog on the
    // same display when the focused window closes: core leaves focus
    // there and mints no correction over it, even though the MRU
    // survivor is the tiled win-a.
    let mut dialog = fact("win-d", "out-a", 100);
    dialog.window_type = Some(crate::world_report::WindowType::Dialog);
    dialog.modal = Some(true);
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        dialog.clone(),
        fact("win-a", "out-a", 0),
        fact("win-x", "out-a", 200),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-d", "win-a", "win-x"]);
    let closed = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("win-a", "out-a", 0), dialog],
            vec!["win-x"],
            "win-d",
            true,
            None,
            None,
        ),
    );
    assert_eq!(
        closed.focus_request, None,
        "no correction over a host blocking-dialog fallback"
    );
}

#[test]
fn hover_loser_is_not_recorded_as_used() {
    // Same report: win-c closes while the cursor rests on never-focused
    // win-b. Positive-close beats the hover follow and mints win-d;
    // the losing hover target must not enter recency, so when win-d
    // later really closes the survivor is win-a, not win-b.
    let mut engine = hover_engine();
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
        fact("win-d", "out-a", 300),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-d", "win-c"]);
    let survivors = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-d", "out-a", 300),
    ];
    let mut close_report = hover_report(4, survivors.clone(), "", Some((110, 10)), Some("win-b"));
    close_report.closed = vec![WindowId("win-c".to_owned())];
    let closed = accepted(&mut engine, &close_report);
    let close_req = closed.focus_request.expect("close beats hover");
    assert_eq!(
        close_req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-d"
    );
    assert_eq!(close_req.cause, FocusRequestCause::PositiveClose);
    // The minted win-d is really focused, then win-d closes.
    accepted(
        &mut engine,
        &report(5, survivors.clone(), vec![], "win-d", true, None, None),
    );
    let next = accepted(
        &mut engine,
        &report(
            6,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            vec!["win-d"],
            "",
            true,
            None,
            None,
        ),
    );
    let request = next.focus_request.expect("close survivor minted");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a",
        "losing hover target never entered recency"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
}

#[test]
fn retained_sole_close_clear_retires_when_focused_fullscreen_game_unplugs_onto_source() {
    // A: R1 sole close on out-a legitimately mints Clear over the
    // focused fullscreen fallback provably on out-b. R2 out-b unplugs
    // before the clear settles and the game is displaced onto out-a
    // (current fact output), still focused. The retained Clear must
    // retire instead of publishing over the game.
    let mut engine = clear_capable_engine();
    let setup = vec![
        fact("win-a", "out-a", 0),
        fullscreen_fact("win-g", "out-b", 800),
    ];
    accepted(
        &mut engine,
        &report(1, setup, vec![], "win-a", true, None, None),
    );
    let closed = accepted(
        &mut engine,
        &report(
            2,
            vec![fullscreen_fact("win-g", "out-b", 800)],
            vec!["win-a"],
            "win-g",
            true,
            None,
            None,
        ),
    );
    let request = closed
        .focus_request
        .clone()
        .expect("setup: clear over other-output fullscreen fallback");
    assert_eq!(request.target, crate::world_report::FocusTarget::Clear);
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);

    let mut unplugged = report(
        3,
        vec![fullscreen_fact("win-g", "out-a", 0)],
        vec![],
        "win-g",
        true,
        None,
        None,
    );
    unplugged.screens = vec![screen("out-a", 0)];
    let reply = accepted(&mut engine, &unplugged);
    assert_eq!(
        reply.focus_request, None,
        "retained clear must not publish over the focused fullscreen game now on out-a"
    );
    assert!(engine.world.focus.pending_focus.is_none());
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("win-g".to_owned()))
    );
}

#[test]
fn same_report_unplug_sole_close_mints_no_clear_over_displaced_fullscreen_game() {
    // B: unplug and sole close land in one report. The current report
    // fact places the focused fullscreen fallback on out-a, while
    // pre-convergence core homing still names out-b. Fact output must
    // win: no Clear over the game.
    same_report_game_fallback_mints_nothing(false, "out-a");
}

#[test]
fn same_report_unplug_survivor_mints_no_window_focus_over_displaced_fullscreen_game() {
    // B (window lane): same-report unplug with an eligible survivor on
    // out-a. The fallback's current fact output is out-a, so the
    // other-output correction must not mint its survivor either.
    same_report_game_fallback_mints_nothing(true, "out-a");
}

#[test]
fn sole_close_clear_preserved_over_fullscreen_game_still_on_other_output() {
    // Control: focused fullscreen fallback provably on out-b (live
    // screen, fact and homing all out-b) keeps the approved Clear,
    // both at mint and on a retained re-report.
    let mut engine = clear_capable_engine();
    let setup = vec![
        fact("win-a", "out-a", 0),
        fullscreen_fact("win-g", "out-b", 800),
    ];
    accepted(
        &mut engine,
        &report(1, setup, vec![], "win-a", true, None, None),
    );
    let closed = accepted(
        &mut engine,
        &report(
            2,
            vec![fullscreen_fact("win-g", "out-b", 800)],
            vec!["win-a"],
            "win-g",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.expect("clear over other-output game");
    assert_eq!(request.target, crate::world_report::FocusTarget::Clear);
    let retained = accepted(
        &mut engine,
        &report(
            3,
            vec![fullscreen_fact("win-g", "out-b", 800)],
            vec![],
            "win-g",
            true,
            None,
            None,
        ),
    );
    assert_eq!(
        retained.focus_request.as_ref().map(|req| req.id.clone()),
        Some(request.id.clone()),
        "clear retained while game stays on out-b"
    );
}

#[test]
fn sole_close_clear_preserved_when_fullscreen_game_not_focused() {
    // Control: a fullscreen window exists on out-b but the focused
    // fallback is an ordinary window there, so there is no game
    // pause and the Clear neither fences nor retires on account of
    // the unfocused fullscreen window.
    let mut engine = clear_capable_engine();
    let setup = vec![
        fact("win-a", "out-a", 0),
        fact("win-x", "out-b", 800),
        fullscreen_fact("win-g", "out-b", 900),
    ];
    accepted(
        &mut engine,
        &report(1, setup.clone(), vec![], "win-a", true, None, None),
    );
    let closed = accepted(
        &mut engine,
        &report(
            2,
            vec![
                fact("win-x", "out-b", 800),
                fullscreen_fact("win-g", "out-b", 900),
            ],
            vec!["win-a"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    let request = closed
        .focus_request
        .expect("clear over ordinary fallback beside unfocused fullscreen window");
    assert_eq!(request.target, crate::world_report::FocusTarget::Clear);
    let retained = accepted(
        &mut engine,
        &report(
            3,
            vec![
                fact("win-x", "out-b", 800),
                fullscreen_fact("win-g", "out-b", 900),
            ],
            vec![],
            "win-x",
            true,
            None,
            None,
        ),
    );
    assert_eq!(
        retained.focus_request.as_ref().map(|req| req.id.clone()),
        Some(request.id.clone()),
        "unfocused fullscreen window does not retire the clear"
    );
}

#[test]
fn retained_sole_close_clear_retires_when_focused_game_current_output_unknown() {
    // Retained-clear fence, unknown-output arm: the clear minted over
    // the game while its fact output was out-b. Next report the
    // focused game's current fact output is unknown (None) even
    // though retained membership/homing still names out-b and out-b
    // is still listed. Stale home is not proof of another display:
    // the clear must retire.
    let mut engine = clear_capable_engine();
    let setup = vec![
        fact("win-a", "out-a", 0),
        fullscreen_fact("win-g", "out-b", 800),
    ];
    accepted(
        &mut engine,
        &report(1, setup, vec![], "win-a", true, None, None),
    );
    let closed = accepted(
        &mut engine,
        &report(
            2,
            vec![fullscreen_fact("win-g", "out-b", 800)],
            vec!["win-a"],
            "win-g",
            true,
            None,
            None,
        ),
    );
    let request = closed.focus_request.expect("setup clear");
    assert_eq!(request.target, crate::world_report::FocusTarget::Clear);

    let mut unknown = fullscreen_fact("win-g", "out-b", 800);
    unknown.output = None;
    let reply = accepted(
        &mut engine,
        &report(3, vec![unknown], vec![], "win-g", true, None, None),
    );
    assert_eq!(
        reply.focus_request, None,
        "unknown current output is not proof the game is elsewhere"
    );
    assert!(engine.world.focus.pending_focus.is_none());
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("win-g".to_owned()))
    );
}

fn held_game_row(ordinal: usize) -> HeldWindowRow {
    HeldWindowRow {
        window: WindowId("win-g".to_owned()),
        ordinal,
        output: Some(OutputId("out-b".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::ConflictingFact,
    }
}

#[test]
fn retained_sole_close_clear_retires_when_focused_game_held_without_fact() {
    // Retained-clear fence, held-game arm: the clear minted over the
    // game while its fact output was out-b. Next report the focused
    // game rides only a held row (no staged fact), so the game pause
    // reads no fullscreen fact and no explicit current output proves
    // another display. Fail closed, exactly as at freeze.
    let mut engine = clear_capable_engine();
    accepted(
        &mut engine,
        &report(
            1,
            vec![
                fact("win-a", "out-a", 0),
                fullscreen_fact("win-g", "out-b", 800),
            ],
            vec![],
            "win-a",
            true,
            None,
            None,
        ),
    );
    let closed = accepted(
        &mut engine,
        &report(
            2,
            vec![fullscreen_fact("win-g", "out-b", 800)],
            vec!["win-a"],
            "win-g",
            true,
            None,
            None,
        ),
    );
    assert_eq!(
        closed.focus_request.expect("setup clear").target,
        crate::world_report::FocusTarget::Clear
    );
    let mut held = report(3, vec![], vec![], "win-g", true, None, None);
    held.held_windows = vec![held_game_row(0)];
    let reply = accepted(&mut engine, &held);
    assert_eq!(
        reply.focus_request, None,
        "held focused game without a staged fact is not proof of another display"
    );
    assert!(engine.world.focus.pending_focus.is_none());
    // A held window has no observable focus subject this report.
    assert_eq!(engine.world.focus.logical_focus_cursor, None);
}

#[test]
fn retained_survivor_retires_when_focused_game_held_without_fact() {
    // Retained-survivor fence, held-game arm: same sequence on the
    // Window lane. The survivor minted over the game on out-b; the
    // next report holds the focused game with no staged fact, so the
    // recorded other-output exemption no longer resolves.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    mint_survivor_over_other_output_game(&mut engine);
    let mut held = report(
        4,
        vec![fact("win-a", "out-a", 0)],
        vec![],
        "win-g",
        true,
        None,
        None,
    );
    held.held_windows = vec![held_game_row(1)];
    let reply = accepted(&mut engine, &held);
    assert_eq!(
        reply.focus_request, None,
        "held focused game without a staged fact retires the retained survivor"
    );
    assert!(engine.world.focus.pending_focus.is_none());
    // A held window has no observable focus subject this report.
    assert_eq!(engine.world.focus.logical_focus_cursor, None);
}

/// Shared scaffolding for the four same-report dead/displaced-output
/// freeze fences: the focused fullscreen fallback's current fact
/// output is `game_output` while only `out-a` is shown, so neither
/// the sole-close Clear nor the survivor Window correction mints.
fn same_report_game_fallback_mints_nothing(survivor_lane: bool, game_output: &str) {
    let game = fullscreen_fact(
        "win-g",
        game_output,
        if game_output == "out-a" { 0 } else { 800 },
    );
    let mut engine = if survivor_lane {
        WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation")
    } else {
        clear_capable_engine()
    };
    let (mut same_report, message) = if survivor_lane {
        focus_sequence(
            &mut engine,
            1,
            &[
                fact("win-a", "out-a", 0),
                fact("win-c", "out-a", 200),
                fullscreen_fact("win-g", "out-b", 800),
            ],
            &["win-a", "win-c"],
        );
        (
            report(
                3,
                vec![fact("win-a", "out-a", 0), game],
                vec!["win-c"],
                "win-g",
                true,
                None,
                None,
            ),
            "same-report game fact output fences the survivor correction",
        )
    } else {
        accepted(
            &mut engine,
            &report(
                1,
                vec![
                    fact("win-a", "out-a", 0),
                    fullscreen_fact("win-g", "out-b", 800),
                ],
                vec![],
                "win-a",
                true,
                None,
                None,
            ),
        );
        (
            report(2, vec![game], vec!["win-a"], "win-g", true, None, None),
            "same-report game fact output fences the sole-close clear",
        )
    };
    same_report.screens = vec![screen("out-a", 0)];
    let reply = accepted(&mut engine, &same_report);
    assert_eq!(reply.focus_request, None, "{message}");
    assert!(engine.world.focus.pending_focus.is_none());
}

#[test]
fn same_report_sole_close_mints_no_clear_over_fullscreen_fallback_on_dead_output() {
    // Freeze fence, proven-dead-output arm: the focused fullscreen
    // fallback's current fact still names out-b, but out-b is absent
    // from this complete report's screens and held screens (unplugged
    // in the same report the sole window closes). A dead output is
    // not a live other display, so no clear mints over the game.
    same_report_game_fallback_mints_nothing(false, "out-b");
}

#[test]
fn same_report_sole_close_mints_no_clear_over_fullscreen_fallback_with_unknown_output() {
    // Freeze fence, unknown-current-output arm: the focused
    // fullscreen fallback carries no current output, only stale
    // retained homing on out-b. That is not proof of another live
    // display, so no clear mints over the game.
    let mut engine = clear_capable_engine();
    let setup = vec![
        fact("win-a", "out-a", 0),
        fullscreen_fact("win-g", "out-b", 800),
    ];
    accepted(
        &mut engine,
        &report(1, setup, vec![], "win-a", true, None, None),
    );
    let mut unknown = fullscreen_fact("win-g", "out-b", 800);
    unknown.output = None;
    let reply = accepted(
        &mut engine,
        &report(2, vec![unknown], vec!["win-a"], "win-g", true, None, None),
    );
    assert_eq!(
        reply.focus_request, None,
        "unknown current output fences the clear over a fullscreen fallback"
    );
    assert!(engine.world.focus.pending_focus.is_none());
}

#[test]
fn same_report_survivor_mints_no_focus_over_fullscreen_fallback_on_dead_output() {
    // Freeze fence, survivor lane: the focused fullscreen fallback's
    // current fact names out-b, but out-b is absent from this
    // complete report (unplugged same report). Its stale other-output
    // home must not mint the survivor correction over the game.
    same_report_game_fallback_mints_nothing(true, "out-b");
}

fn held_screen_row(output: &str) -> HeldScreenRow {
    HeldScreenRow {
        output: OutputId(output.to_owned()),
        ordinal: 1,
        diagnostic: RowDiagnostic {
            scope: AuthorityScope::Output(OutputId(output.to_owned())),
            row: RowDiagnosticLane::Screen,
            id: Some(output.to_owned()),
            kind: RowDiagnosticKind::Unreadable,
        },
    }
}

/// Mint a retained PositiveClose Window survivor (`win-a`) over the
/// focused fullscreen fallback `win-g` on out-b, returning its id.
fn mint_survivor_over_other_output_game(engine: &mut WorldEngine) -> String {
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-c", "out-a", 200),
        fullscreen_fact("win-g", "out-b", 800),
    ];
    focus_sequence(engine, 1, &windows, &["win-a", "win-c"]);
    let closed = accepted(
        engine,
        &report(
            3,
            vec![
                fact("win-a", "out-a", 0),
                fullscreen_fact("win-g", "out-b", 800),
            ],
            vec!["win-c"],
            "win-g",
            true,
            None,
            None,
        ),
    );
    let request = closed
        .focus_request
        .expect("setup: survivor minted over other-output game");
    assert_eq!(
        request.target.window_id().expect("window target").0,
        "win-a"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
    request.id
}

#[test]
fn retained_survivor_retires_when_focused_game_current_output_unknown() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    mint_survivor_over_other_output_game(&mut engine);
    let mut unknown = fullscreen_fact("win-g", "out-b", 800);
    unknown.output = None;
    let reply = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("win-a", "out-a", 0), unknown],
            vec![],
            "win-g",
            true,
            None,
            None,
        ),
    );
    assert_eq!(
        reply.focus_request, None,
        "retained survivor must retire when the focused game's current output is unknown"
    );
    assert!(engine.world.focus.pending_focus.is_none());
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("win-g".to_owned()))
    );
}

#[test]
fn retained_survivor_retires_when_focused_game_output_dead() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    mint_survivor_over_other_output_game(&mut engine);
    let mut unplugged = report(
        4,
        vec![
            fact("win-a", "out-a", 0),
            fullscreen_fact("win-g", "out-b", 800),
        ],
        vec![],
        "win-g",
        true,
        None,
        None,
    );
    unplugged.screens = vec![screen("out-a", 0)];
    let reply = accepted(&mut engine, &unplugged);
    assert_eq!(
        reply.focus_request, None,
        "retained survivor must retire when the focused game's output is proven dead"
    );
    assert!(engine.world.focus.pending_focus.is_none());
}

#[test]
fn retained_survivor_retires_on_incomplete_report_omitting_game_output() {
    // Incomplete inventory omitting out-b fails closed, exactly as
    // the retained Clear lane does: omission is not proof of a live
    // other display.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    mint_survivor_over_other_output_game(&mut engine);
    let mut incomplete = report(
        4,
        vec![
            fact("win-a", "out-a", 0),
            fullscreen_fact("win-g", "out-b", 800),
        ],
        vec![],
        "win-g",
        true,
        None,
        None,
    );
    incomplete.screens = vec![screen("out-a", 0)];
    incomplete.inventory_complete = false;
    let reply = accepted(&mut engine, &incomplete);
    assert_eq!(
        reply.focus_request, None,
        "incomplete report omitting the game output must fail closed"
    );
    assert!(engine.world.focus.pending_focus.is_none());
}

#[test]
fn retained_survivor_preserved_when_focused_game_output_held() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let minted_id = mint_survivor_over_other_output_game(&mut engine);
    let mut held = report(
        4,
        vec![
            fact("win-a", "out-a", 0),
            fullscreen_fact("win-g", "out-b", 800),
        ],
        vec![],
        "win-g",
        true,
        None,
        None,
    );
    held.screens = vec![screen("out-a", 0)];
    held.held_screens = vec![held_screen_row("out-b")];
    let reply = accepted(&mut engine, &held);
    assert_eq!(
        reply.focus_request.as_ref().map(|req| req.id.clone()),
        Some(minted_id),
        "held other output keeps the retained survivor"
    );
}

#[test]
fn same_report_survivor_mints_over_fullscreen_fallback_on_held_output() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-c", "out-a", 200),
        fullscreen_fact("win-g", "out-b", 800),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-c"]);
    let mut held = report(
        3,
        vec![
            fact("win-a", "out-a", 0),
            fullscreen_fact("win-g", "out-b", 800),
        ],
        vec!["win-c"],
        "win-g",
        true,
        None,
        None,
    );
    held.screens = vec![screen("out-a", 0)];
    held.held_screens = vec![held_screen_row("out-b")];
    let reply = accepted(&mut engine, &held);
    let request = reply
        .focus_request
        .expect("held other output mints survivor");
    assert_eq!(
        request.target.window_id().expect("window target").0,
        "win-a"
    );
}

#[test]
fn nonfullscreen_modal_fallback_with_lagging_other_output_fact_keeps_veto() {
    // Finding 4A: a same-display modal dialog homed on (out-a, ws-1)
    // whose fact transiently reads out-b. f7695bab precedence
    // (core_homing first) keeps it same-display, so no correction
    // mints over the dialog.
    let mut dialog = fact("win-d", "out-a", 100);
    dialog.window_type = Some(crate::world_report::WindowType::Dialog);
    dialog.modal = Some(true);
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        dialog.clone(),
        fact("win-a", "out-a", 0),
        fact("win-x", "out-a", 200),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-d", "win-a", "win-x"]);
    let mut lagging = dialog.clone();
    lagging.output = Some(OutputId("out-b".to_owned()));
    lagging.rect = Some(rect(800, 0, 40, 90));
    let closed = accepted(
        &mut engine,
        &report(
            4,
            vec![fact("win-a", "out-a", 0), lagging],
            vec!["win-x"],
            "win-d",
            true,
            None,
            None,
        ),
    );
    assert_eq!(
        closed.focus_request, None,
        "core_homing out-a fences the correction over the same-display modal"
    );
}

#[test]
fn nonfullscreen_cross_homed_fallback_with_lagging_source_fact_mints_survivor() {
    // Finding 4B: an ordinary fallback homed on out-b whose fact
    // lags on out-a. f7695bab precedence (core_homing first) keeps
    // it other-output, so the same-display survivor correction mints.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-c", "out-a", 200),
        fact("win-x", "out-b", 800),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-c"]);
    let mut lagging = fact("win-x", "out-b", 800);
    lagging.output = Some(OutputId("out-a".to_owned()));
    lagging.rect = Some(rect(0, 0, 40, 90));
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![fact("win-a", "out-a", 0), lagging],
            vec!["win-c"],
            "win-x",
            true,
            None,
            None,
        ),
    );
    let request = closed
        .focus_request
        .expect("cross-homed fallback yields to same-display survivor");
    assert_eq!(
        request.target.window_id().expect("window target").0,
        "win-a"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
}

#[test]
fn fullscreen_fallback_homed_at_source_but_physically_other_output_mints_survivor() {
    // Fullscreen branch: the game's core home is still the source
    // output, but its current fact puts it on a live other output.
    // The proven physical other output governs; the ordinary
    // core-homing resolution must not veto the correction.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let windows = vec![
        fact("win-a", "out-a", 0),
        fact("win-c", "out-a", 200),
        fullscreen_fact("win-g", "out-a", 0),
    ];
    focus_sequence(&mut engine, 1, &windows, &["win-a", "win-c"]);
    let closed = accepted(
        &mut engine,
        &report(
            3,
            vec![
                fact("win-a", "out-a", 0),
                fullscreen_fact("win-g", "out-b", 800),
            ],
            vec!["win-c"],
            "win-g",
            true,
            None,
            None,
        ),
    );
    let request = closed
        .focus_request
        .expect("physically other-output fullscreen fallback yields to survivor");
    assert_eq!(
        request.target.window_id().expect("window target").0,
        "win-a"
    );
    assert_eq!(request.cause, FocusRequestCause::PositiveClose);
}
