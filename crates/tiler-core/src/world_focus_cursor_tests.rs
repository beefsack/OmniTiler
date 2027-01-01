//! Execution-time logical focus cursor (retained-focus Q1): the cursor is
//! separate from native observed foreground and per-workspace history.
//! Accepted focus choices advance it immediately in FIFO order; a live
//! retained request owns the cursor until adjudicated; without one, the
//! eligible observed foreground owns it. Non-focus and refused commands never
//! erase it. Implicit subjects resolve from the cursor before a newer
//! focus decision retires the older authority.

use crate::connection::{HostCapabilities, RawSettingValue};
use crate::directional::{OutputId, SameAxisMove, WindowId};
use crate::ids::{CorrelationId, OwnerId};
use crate::world_engine::{EventIssue, KIND_GENERATION, WorldEngine};
use crate::world_report::{
    BatchDisposition, BatchedCommand, CommandDisposition, CommandRejectKind, CommandResult,
    FocusFeedback, FocusRequestCause, HeldWindowRow, PresentationIngressV4, PresentationRowV4,
    RowDiagnosticKind, ScopeAuthority, SendSource, StateProperty, StateTarget, VisibilityReason,
    WORLD_CONTRACT_VERSION, WindowFact, WorldCommand, WorldReplyV4, WorldReportV4,
};
use crate::world_run_v4::V4RunOutcome;
use crate::world_v4_support_tests::{command_was_rejected, fact, screen};

fn engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            maximize: true,
            fullscreen: true,
            native_sticky: true,
            above: true,
            window_suppression: true,
            attached_modal_dialogs: true,
            ..HostCapabilities::default()
        },
        Vec::<(String, RawSettingValue)>::new(),
    )
    .expect("valid generation")
}

fn ingress(fg: &str) -> PresentationIngressV4 {
    PresentationIngressV4 {
        foreground: fg.to_owned(),
        foreground_minimized: Some(false),
        foreground_maximized: Some(false),
        foreground_fullscreen: Some(false),
        foreground_host_hidden: Some(false),
        foreground_hidden_workspace: Some(false),
        foreground_frame: None,
        chord_held: false,
        move_window: String::new(),
        pager_order: Vec::new(),
        pager_frames: Vec::new(),
        witness: None,
        foreground_out: if fg.is_empty() {
            None
        } else {
            Some(crate::directional::OutputId("out-a".to_owned()))
        },
    }
}

fn report(
    seq: u64,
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
        screens: vec![screen("out-a", 0)],
        held_screens: Vec::new(),
        windows,
        held_windows: Vec::new(),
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
        presentation: PresentationRowV4::Valid(ingress(focused)),
        intent_records: Vec::new(),
        renderer_input: None,
        pointer_activity: None,
        warp_spent: None,
    }
}

fn observe(seq: u64, windows: Vec<WindowFact>, focused: &str) -> WorldReportV4 {
    report(seq, windows, focused, None, None)
}

fn issue_for(report: &WorldReportV4) -> EventIssue {
    EventIssue {
        owner: OwnerId::parse("adapter-1").expect("owner"),
        correlation: CorrelationId::parse(&report.request_id).expect("correlation"),
    }
}

fn run_batched(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
    queued: &[BatchedCommand],
) -> (WorldReplyV4, Vec<BatchDisposition>) {
    match engine.handle_report_v4_batched(report, &issue_for(report), queued) {
        (V4RunOutcome::Accepted(reply), settlements) => (reply, settlements),
        (other, _) => panic!("expected accepted batch, got {other:?}"),
    }
}

fn run_batched_with_sink(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
    queued: &[BatchedCommand],
    sink: &mut dyn crate::world_diagnostics::DiagnosticSink,
) -> (WorldReplyV4, Vec<BatchDisposition>) {
    match engine.handle_report_v4_batched_with_diagnostics(report, &issue_for(report), queued, sink)
    {
        (V4RunOutcome::Accepted(reply), settlements) => (reply, settlements),
        (other, _) => panic!("expected accepted batch, got {other:?}"),
    }
}

fn focus_cmd(window: &str) -> WorldCommand {
    WorldCommand::Focus {
        window: crate::directional::WindowSubject::Window(WindowId(window.to_owned())),
    }
}

fn implicit_focus_dir(direction: &str) -> WorldCommand {
    WorldCommand::FocusDirectional {
        window: crate::world_report::FocusDirectionalSubject::CurrentFocus,
        direction: crate::directional::Direction::parse_wire(direction).expect("direction"),
    }
}

fn assert_not_rejected(disposition: &CommandDisposition, what: &str) {
    assert!(
        !command_was_rejected(disposition),
        "{what} must not reject; got {disposition:?}"
    );
}

/// Target proof for an implicit native maximize: the settlement carries
/// the maximized window identity, not merely a non-rejection.
fn assert_maximize_on(disposition: &CommandDisposition, expected: &str, what: &str) {
    match disposition {
        CommandDisposition::Executed(Some(CommandResult::Maximize { window, .. })) => {
            assert_eq!(window.0, expected, "{what} must act on {expected}",)
        }
        other => panic!("{what} must settle maximize; got {other:?}"),
    }
}

fn windows() -> Vec<WindowFact> {
    vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)]
}

fn interval(after: Option<u64>, windows: &[&str]) -> crate::world_report::FocusChanges {
    use crate::world_report::{FocusChange, FocusChanges};

    FocusChanges {
        after,
        events: Some(
            windows
                .iter()
                .map(|win| FocusChange::Foreground {
                    win: Some(WindowId((*win).to_owned())),
                })
                .collect(),
        ),
    }
}

fn toggle_current_float() -> WorldCommand {
    WorldCommand::Operation(crate::boundary::CoreCommand::ToggleFloat {
        window: crate::directional::WindowSubject::CurrentFocus,
        float_rect: None,
    })
}

#[test]
fn foreground_round_trip_supersedes_even_when_snapshot_matches_previous() {
    let mut engine = engine();
    let roster = || {
        let mut roster = windows();
        roster.push(fact("win-d", "out-a", 200));
        roster
    };
    let (boot, _) = run_batched(&mut engine, &observe(1, roster(), "win-a"), &[]);
    let (issued, _) = run_batched(
        &mut engine,
        &report(2, roster(), "win-a", Some(1), Some(focus_cmd("win-b"))),
        &[],
    );
    assert!(issued.focus_request.is_some());
    let mut capture = observe(3, roster(), "win-a");
    capture.focus_changes = Some(interval(Some(issued.state_revision), &["win-d", "win-a"]));
    let (reply, _) = run_batched(&mut engine, &capture, &[]);
    assert!(reply.focus_request.is_none());
    assert_ne!(boot.state_revision, issued.state_revision);
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-a".to_owned()))
    );
}

#[test]
fn exact_incorporation_revision_anchors_even_when_observation_does_not_advance() {
    let mut engine = engine();
    let mut init = observe(1, windows(), "win-a");
    init.observation_seq = 42;
    init.focus_changes = Some(interval(None, &[]));
    let (boot, _) = run_batched(&mut engine, &init, &[]);
    let mut command = report(2, windows(), "win-a", Some(1), Some(focus_cmd("win-b")));
    command.observation_seq = 42;
    command.focus_changes = Some(interval(Some(boot.state_revision), &[]));
    let (issued, _) = run_batched(&mut engine, &command, &[]);
    let mut capture = observe(3, windows(), "win-a");
    capture.observation_seq = 42;
    capture.focus_changes = Some(interval(Some(issued.state_revision), &[]));
    let (held, _) = run_batched(&mut engine, &capture, &[]);
    assert!(held.focus_request.is_some());
    assert_eq!(issued.focus_request, held.focus_request);

    // A previously valid anchor is now stale despite identical obs.
    let mut stale = observe(4, windows(), "win-a");
    stale.observation_seq = 42;
    stale.focus_changes = capture.focus_changes;
    let (retired, _) = run_batched(&mut engine, &stale, &[]);
    assert!(retired.focus_request.is_none());
}

#[test]
fn earlier_destination_intent_then_own_target_uses_observed_target_for_toggle_float() {
    let mut engine = engine();
    let roster = || {
        let mut roster = windows();
        roster.push(fact("win-d", "out-a", 200));
        roster
    };
    run_batched(&mut engine, &observe(1, roster(), "win-a"), &[]);
    let (issued, _) = run_batched(
        &mut engine,
        &report(2, roster(), "win-a", Some(1), Some(focus_cmd("win-b"))),
        &[],
    );
    let request = issued.focus_request.as_ref().expect("retained focus");
    assert_eq!(
        request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    let mut capture = observe(3, roster(), "win-b");
    capture.focus_changes = Some(interval(Some(issued.state_revision), &["win-d"]));
    capture.focus_feedback.push(FocusFeedback {
        id: request.id.clone(),
        target: request.target.feedback_target(),
        revision: request.issued_revision,
        disposition: crate::world_report::FocusDisposition::Called {
            setter: crate::world_report::FrameSetter::Accepted,
            reason: VisibilityReason::Empty,
        },
        pre: Some(WindowId("win-a".to_owned())),
        post: Some(
            request
                .target
                .window_id()
                .expect("window focus target")
                .clone(),
        ),
        foreground_proven: true,
        attempt_ms: 0,
        arrival: Vec::new(),
    });
    let mut sink = crate::world_diagnostics::VecSink::new(true);
    let (reply, settled) = run_batched_with_sink(
        &mut engine,
        &capture,
        &[BatchedCommand::new(2, toggle_current_float())],
        &mut sink,
    );
    assert_not_rejected(&settled[0].disposition, "implicit float");
    assert!(reply.focus_request.is_none());
    assert!(
        reply
            .windows
            .iter()
            .any(|row| row.lifetime.0 == "win-b" && row.floating)
    );
    assert!(
        reply
            .windows
            .iter()
            .any(|row| row.lifetime.0 == "win-d" && !row.floating)
    );
    let trace = sink.lines(crate::world_diagnostics::DiagnosticKind::FocusTrace);
    let evals: Vec<_> = trace
        .iter()
        .filter(|line| line.contains(" ev=focus-eval "))
        .collect();
    assert_eq!(evals.len(), 1);
    assert!(evals[0].ends_with("decision=no-call reason=foreground-intent"));
}

#[test]
fn first_decisive_foreground_event_classifies_retirement() {
    for (events, reason, foreground_index) in [
        (
            ["win-b", "win-a"],
            "decision=equality reason=already-target",
            None,
        ),
        (
            ["win-a", "win-b"],
            "decision=no-call reason=foreground-intent",
            Some(0),
        ),
    ] {
        let mut engine = engine();
        run_batched(&mut engine, &observe(1, windows(), "win-a"), &[]);
        let (issued, _) = run_batched(
            &mut engine,
            &report(2, windows(), "win-a", Some(1), Some(focus_cmd("win-b"))),
            &[],
        );
        assert!(issued.focus_request.is_some());
        let mut capture = observe(3, windows(), events[1]);
        capture.focus_changes = Some(interval(Some(issued.state_revision), &events));
        let mut sink = crate::world_diagnostics::VecSink::new(true);
        let (settled, _) = run_batched_with_sink(&mut engine, &capture, &[], &mut sink);
        assert!(settled.focus_request.is_none());
        assert_eq!(
            engine.tx(|tx| tx.execution_subject()),
            Some(WindowId(events[1].to_owned()))
        );
        let trace = sink.lines(crate::world_diagnostics::DiagnosticKind::FocusTrace);
        let evals: Vec<_> = trace
            .iter()
            .filter(|line| line.contains(" ev=focus-eval "))
            .collect();
        assert_eq!(evals.len(), 1);
        assert!(evals[0].ends_with(reason));
        let foreground: Vec<_> = trace
            .iter()
            .filter(|line| line.contains(" ev=focus-foreground-intent "))
            .collect();
        if let Some(index) = foreground_index {
            assert_eq!(foreground.len(), 1);
            assert!(foreground[0].ends_with(&format!(" eventIndex={index} win={}", events[index])));
        } else {
            assert!(foreground.is_empty());
        }
    }
}

#[test]
fn directional_then_toggle_float_uses_new_fifo_target_without_native_activation() {
    let mut engine = engine();
    // The startup layout puts B to the left of A.
    let (boot, _) = run_batched(&mut engine, &observe(1, windows(), "win-a"), &[]);
    let mut capture = observe(2, windows(), "win-a");
    capture.focus_changes = Some(interval(Some(boot.state_revision), &[]));
    let (reply, settled) = run_batched(
        &mut engine,
        &capture,
        &[
            BatchedCommand::new(1, implicit_focus_dir("left")),
            BatchedCommand::new(2, toggle_current_float()),
        ],
    );
    assert_not_rejected(&settled[0].disposition, "directional focus");
    assert_not_rejected(&settled[1].disposition, "implicit float");
    assert_eq!(
        reply
            .focus_request
            .as_ref()
            .unwrap()
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert!(
        reply
            .windows
            .iter()
            .any(|row| row.lifetime.0 == "win-b" && row.floating)
    );
    assert!(
        reply
            .windows
            .iter()
            .any(|row| row.lifetime.0 == "win-a" && !row.floating)
    );
}

#[test]
fn focus_interval_is_structurally_bounded_and_part_of_exact_replay() {
    use crate::world_report::{FocusChange, FocusChanges, MAX_FOCUS_CHANGES};
    use crate::world_report_v4_checks::{report_digest_v4, validate_report_v4_reason};

    let mut engine = engine();
    let mut capture = observe(1, windows(), "win-a");
    let unknown = FocusChange::Foreground { win: None };
    let known_none = FocusChange::Foreground {
        win: Some(WindowId(String::new())),
    };
    capture.focus_changes = Some(FocusChanges {
        after: None,
        events: Some(vec![unknown.clone(), known_none.clone()]),
    });
    let first = run_batched(&mut engine, &capture, &[]).0;
    let replay = |engine: &mut WorldEngine, capture: &WorldReportV4| {
        engine
            .handle_report_v4_batched(capture, &issue_for(capture), &[])
            .0
    };
    assert!(matches!(
        replay(&mut engine, &capture),
        V4RunOutcome::Duplicate(reply) if reply == first
    ));

    let mut changed = capture.clone();
    let evidence = changed.focus_changes.as_mut().unwrap();
    evidence.events.as_mut().unwrap().reverse();
    assert_ne!(report_digest_v4(&capture), report_digest_v4(&changed));
    assert!(matches!(
        replay(&mut engine, &changed),
        V4RunOutcome::Rejected {
            kind: crate::world_engine::KIND_REUSED,
            ..
        }
    ));

    let variants = [
        None,
        Some(FocusChanges {
            after: None,
            events: None,
        }),
        Some(interval(None, &[])),
        Some(interval(Some(0), &[])),
        Some(FocusChanges {
            after: None,
            events: Some(vec![unknown.clone()]),
        }),
        Some(FocusChanges {
            after: None,
            events: Some(vec![known_none]),
        }),
    ];
    let digests: std::collections::BTreeSet<_> = variants
        .into_iter()
        .map(|proof| {
            changed.focus_changes = proof;
            report_digest_v4(&changed)
        })
        .collect();
    assert_eq!(digests.len(), 6);

    changed.focus_changes = Some(FocusChanges {
        after: None,
        events: Some(vec![unknown; MAX_FOCUS_CHANGES + 1]),
    });
    assert_eq!(
        validate_report_v4_reason(&changed),
        Some("section-over-cap")
    );
    for event in [
        FocusChange::Foreground {
            win: Some(WindowId("x".repeat(crate::bounds::MAX_OPAQUE_ID_LEN + 1))),
        },
        FocusChange::View {
            out: OutputId(String::new()),
            native: crate::world_report::ViewRef::Native {
                output: OutputId(String::new()),
                workspace: crate::ids::NativeWorkspaceId::parse("n1").expect("native id"),
            },
        },
        FocusChange::View {
            out: OutputId("out-a".to_owned()),
            native: crate::world_report::ViewRef::Native {
                output: OutputId(String::new()),
                workspace: crate::ids::NativeWorkspaceId::parse("n1").expect("native id"),
            },
        },
    ] {
        changed.focus_changes.as_mut().unwrap().events = Some(vec![event]);
        assert_eq!(
            validate_report_v4_reason(&changed),
            Some("focus-change-id-invalid")
        );
    }
}

#[test]
fn complete_focus_interval_does_not_mask_positive_target_loss() {
    let mut engine = engine();
    run_batched(&mut engine, &observe(1, windows(), "win-a"), &[]);
    let (issued, _) = run_batched(
        &mut engine,
        &report(2, windows(), "win-a", Some(1), Some(focus_cmd("win-b"))),
        &[],
    );
    assert!(issued.focus_request.is_some());
    let mut capture = observe(3, vec![fact("win-a", "out-a", 0)], "win-a");
    capture.closed.push(WindowId("win-b".to_owned()));
    capture.focus_changes = Some(interval(Some(issued.state_revision), &[]));
    let (reply, _) = run_batched(&mut engine, &capture, &[]);
    assert!(reply.focus_request.is_none());
}

/// Focus B, then a non-focus command in the same batch, then a later
/// unchanged-baseline capture: the pending request survives both, and a
/// trailing implicit command acts on the cursor (B), not stale native A.
#[test]
fn cursor_focus_then_nonfocus_survives_and_implicit_acts_on_cursor() {
    let mut engine = engine();
    engine
        .handle_report_v4_for_test(&observe(1, windows(), "win-a"))
        .expect("admission observes");
    // Same batch: accepted focus B followed by an accepted non-focus
    // command. The non-focus command must not cancel pending B.
    let (setup, settlements) = run_batched(
        &mut engine,
        &report(2, windows(), "win-a", Some(1), Some(focus_cmd("win-b"))),
        &[BatchedCommand::new(
            2,
            WorldCommand::SelectPrevious { output: None },
        )],
    );
    assert_eq!(settlements.len(), 2);
    let trailing = settlements
        .iter()
        .find(|settlement| settlement.seq == 2)
        .expect("trailing non-focus settles");
    assert_not_rejected(&trailing.disposition, "trailing non-focus");
    // Focus never publishes as one-shot effects on the v4 wire: the
    // retained request is the authority.
    let pending = setup.focus_request.clone().expect("focus B retained");
    assert_eq!(
        pending
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_eq!(pending.cause, FocusRequestCause::ExplicitCommand);
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-b".to_owned())),
        "accepted focus advances the cursor immediately"
    );
    // Later capture on an unchanged baseline (native still A): the live
    // retained target survives with the identical id.
    let (held, _) = run_batched(&mut engine, &observe(3, windows(), "win-a"), &[]);
    let again = held.focus_request.clone().expect("pending B survives");
    assert_eq!(
        again
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_eq!(again.id, pending.id, "re-emission never changes the id");
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-b".to_owned())),
        "stale observed A must not overwrite pending B"
    );
    // The next implicit subject resolves from the cursor (B): moving
    // right from B reaches A, which stale-A resolution could never do.
    // The new decision supersedes pending B with a new id.
    let (moved, moved_settlements) = run_batched(
        &mut engine,
        &observe(4, windows(), "win-a"),
        &[BatchedCommand::new(3, implicit_focus_dir("right"))],
    );
    assert_eq!(moved_settlements.len(), 1);
    assert_not_rejected(&moved_settlements[0].disposition, "implicit directional");
    let superseded = moved.focus_request.clone().expect("new decision retained");
    assert_eq!(
        superseded
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a",
        "implicit subject must be cursor B, not stale native A"
    );
    assert_ne!(superseded.id, pending.id);
}

/// Focus B, then a refused non-focus command: the refusal settles only
/// its own sequence while pending B survives with its cursor intact.
#[test]
fn cursor_refused_nonfocus_never_cancels_pending() {
    let mut engine = engine();
    engine
        .handle_report_v4_for_test(&observe(1, windows(), "win-a"))
        .expect("admission observes");
    let refused_send = WorldCommand::Send {
        window: crate::directional::WindowSubject::Window(WindowId("win-zzz".to_owned())),
        target_output: crate::directional::OutputId("out-a".to_owned()),
        target_workspace: crate::directional::WorkspaceId("ws-1".to_owned()),
        follow: false,
    };
    let (reply, settlements) = run_batched(
        &mut engine,
        &report(2, windows(), "win-a", Some(1), Some(focus_cmd("win-b"))),
        &[BatchedCommand::new(2, refused_send)],
    );
    assert_eq!(settlements.len(), 2);
    let trailing = settlements
        .iter()
        .find(|settlement| settlement.seq == 2)
        .expect("trailing send settles");
    assert!(
        matches!(trailing.disposition, CommandDisposition::Refused(_)),
        "trailing send must refuse; got {:?}",
        trailing.disposition
    );
    let pending = reply
        .focus_request
        .clone()
        .expect("pending B survives refusal");
    assert_eq!(
        pending
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-b".to_owned())),
        "refused non-focus must not erase the cursor"
    );
    // The CoreCommand operation seam stays non-focus vocabulary: an
    // operation refusal is equally powerless over pending focus.
    let refused_op = WorldCommand::MoveDirectional {
        window: crate::directional::WindowSubject::Window(crate::directional::WindowId(
            "win-zzz".to_owned(),
        )),
        direction: crate::directional::Direction::Left,
        same_axis: crate::directional::SameAxisMove::GroupWithNeighbor,
    };
    let (later, _) = run_batched(
        &mut engine,
        &observe(3, windows(), "win-a"),
        &[BatchedCommand::new(3, refused_op)],
    );
    let still = later
        .focus_request
        .clone()
        .expect("pending B survives op refusal");
    assert_eq!(
        still
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_eq!(still.id, pending.id);
}

/// Boot with A on the shown workspace, select the empty spare, admit
/// B alone there, then select back to A's workspace: the shown
/// destination for a later stay-send of B.
fn sole_mover_setup() -> (WorldEngine, String, String) {
    fn select(workspace: &str) -> WorldCommand {
        WorldCommand::SelectWorkspace {
            output: crate::directional::OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
        }
    }
    let mut engine = engine();
    let boot = engine
        .handle_report_v4_for_test(&observe(1, vec![fact("win-a", "out-a", 0)], "win-a"))
        .expect("admission observes");
    let ring: Vec<String> = boot
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    assert!(ring.len() >= 2, "same-output send needs a ring: {ring:?}");
    let shown = boot
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("logical view");
    let other = ring
        .iter()
        .find(|id| *id != &shown)
        .expect("second workspace")
        .clone();
    let (_, settlements) = run_batched(
        &mut engine,
        &report(
            2,
            vec![fact("win-a", "out-a", 0)],
            "",
            Some(10),
            Some(select(&other)),
        ),
        &[],
    );
    assert_not_rejected(&settlements[0].disposition, "setup select spare");
    run_batched(&mut engine, &observe(3, windows(), "win-b"), &[]);
    let (_, settlements) = run_batched(
        &mut engine,
        &report(4, windows(), "win-a", Some(12), Some(select(&shown))),
        &[],
    );
    assert_not_rejected(&settlements[0].disposition, "setup select back");
    (engine, shown, other)
}

fn suppressed_b_fact() -> WindowFact {
    let mut fact = fact("win-b", "out-a", 100);
    fact.visibility.visible = Some(false);
    fact.visibility.suppression_owned = Some(true);
    fact.suppression_available = Some(true);
    fact
}

fn windows_suppressed_b() -> Vec<WindowFact> {
    vec![fact("win-a", "out-a", 0), suppressed_b_fact()]
}

fn send_b(target: &str, follow: bool) -> WorldCommand {
    WorldCommand::Send {
        window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
        target_output: crate::directional::OutputId("out-a".to_owned()),
        target_workspace: crate::directional::WorkspaceId(target.to_owned()),
        follow,
    }
}

/// User 2026-12-25: one batched report focuses B (sole member of its
/// workspace) and sends it without follow to the already-shown source
/// workspace. The cancelled pending focus must not publish, the
/// retained slot must be gone, and the cursor must stop naming B.
#[test]
fn batched_focus_then_send_stay_cancels_pending_focus() {
    let (mut engine, shown, _other) = sole_mover_setup();
    let (reply, settlements) = run_batched(
        &mut engine,
        &report(5, windows(), "win-a", Some(20), Some(focus_cmd("win-b"))),
        &[BatchedCommand::new(21, send_b(&shown, false))],
    );
    let send = settlements
        .iter()
        .find(|settlement| settlement.seq == 21)
        .expect("send settles");
    assert_not_rejected(&send.disposition, "stay-send B");
    assert_eq!(
        reply.focus_request, None,
        "stay-send cancels the batched focus on the moved window"
    );
    assert!(
        engine.tx(|tx| tx.world.focus.pending_focus.is_none()),
        "retained pending focus is cancelled, not merely withheld"
    );
    assert_ne!(
        engine.tx(|tx| tx.world.focus.logical_focus_cursor.clone()),
        Some(WindowId("win-b".to_owned())),
        "logical cursor stops naming the sent-away window"
    );
}

/// A refused stay-send of the same window cancels nothing: the batched
/// focus on B still retains and owns the cursor.
#[test]
fn batched_focus_then_refused_send_stay_keeps_pending_focus() {
    let (mut engine, _shown, other) = sole_mover_setup();
    let (reply, settlements) = run_batched(
        &mut engine,
        &report(5, windows(), "win-a", Some(20), Some(focus_cmd("win-b"))),
        &[BatchedCommand::new(21, send_b(&other, false))],
    );
    let send = settlements
        .iter()
        .find(|settlement| settlement.seq == 21)
        .expect("send settles");
    assert!(
        matches!(send.disposition, CommandDisposition::Refused(_)),
        "send to B's own workspace must refuse; got {:?}",
        send.disposition
    );
    let pending = reply
        .focus_request
        .clone()
        .expect("refused send cancels nothing");
    assert_eq!(
        pending
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-b".to_owned())),
        "refused send leaves the cursor on B"
    );
}

/// Send with follow is unchanged: the batched focus+send-follow of B
/// still retains a pending focus naming B.
#[test]
fn batched_focus_then_send_follow_keeps_pending_focus() {
    let (mut engine, shown, _other) = sole_mover_setup();
    let (reply, settlements) = run_batched(
        &mut engine,
        &report(5, windows(), "win-a", Some(20), Some(focus_cmd("win-b"))),
        &[BatchedCommand::new(21, send_b(&shown, true))],
    );
    let send = settlements
        .iter()
        .find(|settlement| settlement.seq == 21)
        .expect("send settles");
    assert_not_rejected(&send.disposition, "follow-send B");
    let pending = reply
        .focus_request
        .clone()
        .expect("send with follow keeps pending focus on B");
    assert_eq!(
        pending
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
}

fn toggle_max_current() -> WorldCommand {
    WorldCommand::ToggleMaximize {
        window: crate::directional::WindowSubject::CurrentFocus,
    }
}

fn disposition_of(settlements: &[BatchDisposition], seq: u64) -> &CommandDisposition {
    &settlements
        .iter()
        .find(|settlement| settlement.seq == seq)
        .expect("settlement present")
        .disposition
}

/// Patch 5E item 1 (sole mover, observed focus): a stay-send of the
/// focused sole window in the same batch must not let a later implicit
/// command act on the window that left; it refuses as focus unknown.
#[test]
fn stay_send_of_focused_sole_window_then_implicit_refuses() {
    let (mut engine, shown, _other) = sole_mover_setup();
    run_batched(
        &mut engine,
        &report(5, windows(), "win-b", Some(20), Some(focus_cmd("win-b"))),
        &[],
    );
    let (_, settlements) = run_batched(
        &mut engine,
        &report(6, windows(), "win-b", Some(30), Some(send_b(&shown, false))),
        &[BatchedCommand::new(31, toggle_max_current())],
    );
    assert_not_rejected(disposition_of(&settlements, 30), "stay-send B");
    assert!(
        matches!(
            disposition_of(&settlements, 31),
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "implicit after stay-send of the focused sole window must refuse focus-unknown; got {:?}",
        disposition_of(&settlements, 31)
    );
}

/// Patch 5E item 1 (suppression view switch): Focus(B) switches the
/// view to B's sole workspace, the stay-send empties it, and a later
/// implicit command in the same batch refuses instead of falling back
/// to the observed foreground on the departed workspace.
#[test]
fn batched_focus_send_stay_then_implicit_refuses() {
    let (mut engine, shown, _other) = sole_mover_setup();
    let (_, settlements) = run_batched(
        &mut engine,
        &report(5, windows(), "win-a", Some(20), Some(focus_cmd("win-b"))),
        &[
            BatchedCommand::new(21, send_b(&shown, false)),
            BatchedCommand::new(22, toggle_max_current()),
        ],
    );
    assert_not_rejected(disposition_of(&settlements, 21), "stay-send B");
    assert!(
        matches!(
            disposition_of(&settlements, 22),
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "implicit after batched focus+stay-send must refuse focus-unknown; got {:?}",
        disposition_of(&settlements, 22)
    );
}

/// Blocking Finding 4 sequence A (sole): a retained pending focus on
/// an unavailable window leaves the cursor empty on a newer
/// incomplete report, so the observed foreground owns the subject.
/// A stay-send of that sole observed window must invalidate the
/// batch cursor: the trailing implicit command refuses
/// focus-unknown instead of acting on the departed window.
#[test]
fn stay_send_unavailable_pending_sole_then_implicit_refuses() {
    let (mut engine, shown, _other) = sole_mover_setup();
    let trio = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-x", "out-a", 50),
            fact("win-b", "out-a", 100),
        ]
    };
    run_batched(&mut engine, &observe(5, trio(), "win-a"), &[]);
    let (minted, _) = run_batched(
        &mut engine,
        &report(6, trio(), "win-a", Some(20), Some(focus_cmd("win-x"))),
        &[],
    );
    assert_eq!(
        minted.focus_request.as_ref().map(|req| req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-x"),
        "setup: explicit focus on win-x retains a pending request: {:?}",
        minted.focus_request
    );
    // Newer incomplete report omits win-x: the pending request is
    // retained but unavailable, the cursor seeds empty, and the
    // observed foreground (win-b) owns the execution subject.
    let mut batch = report(7, windows(), "win-b", Some(30), Some(send_b(&shown, false)));
    batch.inventory_complete = false;
    assert_eq!(
        engine.tx(|tx| tx.world.focus.logical_focus_cursor.clone()),
        Some(WindowId("win-x".to_owned())),
        "setup: cursor names the pending target before the batch report"
    );
    let (_, settlements) = run_batched(
        &mut engine,
        &batch,
        &[BatchedCommand::new(31, toggle_max_current())],
    );
    assert_not_rejected(disposition_of(&settlements, 30), "stay-send B");
    assert!(
        matches!(
            disposition_of(&settlements, 31),
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "implicit after sole stay-send under unavailable pending must refuse focus-unknown; got {:?}",
        disposition_of(&settlements, 31)
    );
}

/// Blocking Finding 4 sequence A (survivor): same unavailable-pending
/// shape, but the stay-send of the observed sole-named window has a
/// survivor on its source workspace. The trailing implicit command
/// must act on the survivor, matching separate reports.
#[test]
fn stay_send_unavailable_pending_survivor_then_implicit_acts_on_survivor() {
    fn select(workspace: &str) -> WorldCommand {
        WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
        }
    }
    let mut engine = engine();
    let roster = |with_mover: bool| {
        let mut rows = vec![fact("win-a", "out-a", 0), fact("win-x", "out-a", 50)];
        if with_mover {
            rows.push(fact("win-b", "out-a", 100));
            rows.push(fact("win-c", "out-a", 200));
        }
        rows
    };
    let boot = engine
        .handle_report_v4_for_test(&observe(1, roster(false), "win-a"))
        .expect("admission observes");
    let ring: Vec<String> = boot
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let shown = boot
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("logical view");
    let other = ring
        .iter()
        .find(|id| *id != &shown)
        .expect("second workspace")
        .clone();
    let (_, settlements) = run_batched(
        &mut engine,
        &report(2, roster(false), "", Some(10), Some(select(&other))),
        &[],
    );
    assert_not_rejected(&settlements[0].disposition, "setup select spare");
    run_batched(&mut engine, &observe(3, roster(true), "win-b"), &[]);
    let (_, settlements) = run_batched(
        &mut engine,
        &report(4, roster(true), "win-a", Some(12), Some(select(&shown))),
        &[],
    );
    assert_not_rejected(&settlements[0].disposition, "setup select back");
    let (minted, _) = run_batched(
        &mut engine,
        &report(5, roster(true), "win-a", Some(20), Some(focus_cmd("win-x"))),
        &[],
    );
    assert_eq!(
        minted.focus_request.as_ref().map(|req| req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-x"),
        "setup: pending on win-x retained: {:?}",
        minted.focus_request
    );
    let mut batch = report(
        6,
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            fact("win-c", "out-a", 200),
        ],
        "win-b",
        Some(30),
        Some(send_b(&shown, false)),
    );
    batch.inventory_complete = false;
    let (_, settlements) = run_batched(
        &mut engine,
        &batch,
        &[BatchedCommand::new(31, toggle_max_current())],
    );
    assert_not_rejected(disposition_of(&settlements, 30), "stay-send B");
    assert_maximize_on(
        disposition_of(&settlements, 31),
        "win-c",
        "implicit after stay-send under unavailable pending must act on the source survivor",
    );
}

/// Blocking Finding 4 sequence B: a same-batch Focus on a floating
/// workspace fails canonical recording, leaving the cursor empty.
/// The stay-send drops that only same-batch focus effect; the
/// trailing implicit command must then refuse focus-unknown
/// instead of falling back to the observed foreground on the
/// departed workspace.
#[test]
fn batched_suppression_focus_send_stay_then_implicit_refuses_when_cursor_empty() {
    let (mut engine, shown, other) = sole_mover_setup();
    let (_, settlements) = run_batched(
        &mut engine,
        &report(
            5,
            windows(),
            "win-a",
            Some(15),
            Some(WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(other.clone()),
                tiled: false,
            }),
        ),
        &[],
    );
    assert_not_rejected(&settlements[0].disposition, "setup float B workspace");
    let (_, settlements) = run_batched(
        &mut engine,
        &report(6, windows(), "win-a", Some(20), Some(focus_cmd("win-b"))),
        &[
            BatchedCommand::new(21, send_b(&shown, false)),
            BatchedCommand::new(22, toggle_max_current()),
        ],
    );
    assert_not_rejected(disposition_of(&settlements, 20), "floating focus B");
    assert_not_rejected(disposition_of(&settlements, 21), "stay-send B");
    assert!(
        matches!(
            disposition_of(&settlements, 22),
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "implicit after suppression focus+stay-send with empty cursor must refuse focus-unknown; got {:?}",
        disposition_of(&settlements, 22)
    );
}

/// Patch 5E item 1 (survivor): when the stay-send of the focused
/// window picks a replacement focus on the source workspace, a later
/// implicit command in the same batch acts on that replacement.
#[test]
fn stay_send_of_focused_window_then_implicit_acts_on_survivor() {
    let mut engine = engine();
    let (boot, _) = run_batched(&mut engine, &observe(1, windows(), "win-b"), &[]);
    let ring: Vec<String> = boot
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let shown = boot
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("logical view");
    let other = ring
        .iter()
        .find(|id| *id != &shown)
        .expect("second workspace")
        .clone();
    let send_b_away = WorldCommand::Send {
        window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: crate::directional::WorkspaceId(other),
        follow: false,
    };
    let (_, settlements) = run_batched(
        &mut engine,
        &report(2, windows(), "win-b", Some(10), Some(send_b_away)),
        &[BatchedCommand::new(11, toggle_max_current())],
    );
    assert_not_rejected(disposition_of(&settlements, 10), "stay-send B");
    assert_maximize_on(
        disposition_of(&settlements, 11),
        "win-a",
        "implicit after stay-send must act on the source survivor",
    );
}

/// Patch 5E item 2: [Focus(B), Send(B, stay)] in one batch must not
/// resurrect the pending focus on C that Focus(B) superseded; the
/// result matches the same commands in separate reports (none).
#[test]
fn batched_focus_send_stay_does_not_resurrect_prior_pending() {
    fn abc() -> Vec<WindowFact> {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            fact("win-c", "out-a", 200),
        ]
    }
    fn select(workspace: &str) -> WorldCommand {
        WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
        }
    }
    let mut engine = engine();
    let boot = engine
        .handle_report_v4_for_test(&observe(
            1,
            vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)],
            "win-a",
        ))
        .expect("admission observes");
    let ring: Vec<String> = boot
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let shown = boot
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("logical view");
    let other = ring
        .iter()
        .find(|id| *id != &shown)
        .expect("second workspace")
        .clone();
    let (_, settlements) = run_batched(
        &mut engine,
        &report(
            2,
            vec![fact("win-a", "out-a", 0), fact("win-c", "out-a", 200)],
            "",
            Some(10),
            Some(select(&other)),
        ),
        &[],
    );
    assert_not_rejected(&settlements[0].disposition, "setup select spare");
    run_batched(&mut engine, &observe(3, abc(), "win-b"), &[]);
    let (_, settlements) = run_batched(
        &mut engine,
        &report(4, abc(), "win-a", Some(12), Some(select(&shown))),
        &[],
    );
    assert_not_rejected(&settlements[0].disposition, "setup select back");
    // Prior pending focus on C, never actuated. The reported
    // foreground stays win-a across this report and the batch below,
    // so no observed foreground change retires it in between.
    run_batched(
        &mut engine,
        &report(5, abc(), "win-a", Some(20), Some(focus_cmd("win-c"))),
        &[],
    );
    let prior = engine
        .tx(|tx| tx.world.focus.pending_focus.clone())
        .expect("prior pending on C");
    assert_eq!(prior.window_id().expect("window target").0, "win-c");
    let (reply, settlements) = run_batched(
        &mut engine,
        &report(6, abc(), "win-a", Some(30), Some(focus_cmd("win-b"))),
        &[BatchedCommand::new(31, send_b(&shown, false))],
    );
    assert_not_rejected(disposition_of(&settlements, 31), "stay-send B");
    assert_eq!(
        reply.focus_request, None,
        "same-batch Focus(B)+stay-send must not resurrect superseded pending C"
    );
    assert!(
        engine.tx(|tx| tx.world.focus.pending_focus.is_none()),
        "retained pending focus is gone, matching separate reports"
    );
}

/// Patch 5E item 3A: cancelling the pending focus at stay-send
/// acceptance settles any retained-selection binding naming it
/// focusless, instead of stranding it waiting for feedback that
/// will never arrive.
#[test]
fn stay_send_cancelling_pending_clears_retained_selection_effect() {
    let (mut engine, shown, _other) = sole_mover_setup();
    run_batched(
        &mut engine,
        &report(
            5,
            windows_suppressed_b(),
            "win-a",
            Some(20),
            Some(focus_cmd("win-b")),
        ),
        &[],
    );
    let out_a = OutputId("out-a".to_owned());
    let bound = engine.tx(|tx| {
        tx.world
            .settlement
            .retained_selection
            .get(&out_a)
            .and_then(|binding| binding.effect.as_ref().map(|e| e.target.0.clone()))
    });
    assert_eq!(
        bound,
        Some("win-b".to_owned()),
        "setup: suppression focus freezes a retained binding naming B"
    );
    // The adapter never actuated the selection focus (no feedback),
    // but the host by now reports B as foreground on its workspace,
    // so the stay-send of B itself executes.
    let (_, settlements) = run_batched(
        &mut engine,
        &report(6, windows(), "win-b", Some(30), Some(send_b(&shown, false))),
        &[],
    );
    assert_not_rejected(disposition_of(&settlements, 30), "stay-send B");
    let after = engine.tx(|tx| {
        tx.world
            .settlement
            .retained_selection
            .get(&out_a)
            .and_then(|binding| binding.effect.as_ref().map(|e| e.target.0.clone()))
    });
    assert_eq!(
        after, None,
        "cancelled binding effect settles focusless instead of stranding"
    );
}

/// Patch 5E item 3B: a same-batch suppression Focus(B) followed by a
/// stay-send freezes the selection scopes for the view switch already
/// committed to `views`, focusless.
#[test]
fn batched_suppression_focus_send_stay_freezes_selection_scopes() {
    let (mut engine, shown, other) = sole_mover_setup();
    let out_a = OutputId("out-a".to_owned());
    let _ = engine.tx(|tx| tx.world.settlement.selection_scopes.remove(&out_a));
    let (_, settlements) = run_batched(
        &mut engine,
        &report(
            5,
            windows_suppressed_b(),
            "win-a",
            Some(20),
            Some(focus_cmd("win-b")),
        ),
        &[BatchedCommand::new(21, send_b(&shown, false))],
    );
    assert_not_rejected(disposition_of(&settlements, 21), "stay-send B");
    assert!(
        engine.tx(|tx| tx.world.settlement.selection_scopes.contains_key(&out_a)),
        "committed view switch freezes selection scopes focusless"
    );
    assert_eq!(
        engine.tx(|tx| tx.world.workspace.views.get("out-a").cloned()),
        Some(other),
        "the view switch itself stands"
    );
}

/// Patch 5E item 2 (hover): whether a trailing refused command is
/// present must not decide whether hover focus mints. With the
/// cancel filter running before the hover pass, both batches mint
/// the hover focus at the stay-send, exactly as separate reports do.
#[test]
fn batched_focus_send_stay_hover_not_trailing_dependent() {
    fn setup() -> (WorldEngine, String) {
        let mut engine = engine_with_hover();
        let facts = || vec![fact("win-b", "out-a", 0), fact("win-h", "out-b", 800)];
        let mut boot_report = observe(1, facts(), "win-b");
        boot_report.screens = vec![screen("out-a", 0), screen("out-b", 800)];
        // Present preceding sample: the batch hover below is a genuine
        // entry from the boot point, not a first sample after a gap.
        boot_report.cursor = Some((10, 10));
        boot_report.cursor_hit = Some(WindowId("win-b".to_owned()));
        let (boot, _) = run_batched(&mut engine, &boot_report, &[]);
        let ring: Vec<String> = boot
            .workspaces
            .iter()
            .filter(|row| row.output.0 == "out-a")
            .map(|row| row.id.clone())
            .collect();
        let shown = boot
            .outputs
            .iter()
            .find(|row| row.output.0 == "out-a")
            .and_then(|row| row.logical_view.clone())
            .expect("logical view");
        let other = ring
            .iter()
            .find(|id| *id != &shown)
            .expect("second workspace")
            .clone();
        (engine, other)
    }
    fn batch(with_trailing_refused: bool) -> Option<String> {
        let (mut engine, other) = setup();
        let mut batch_report = report(
            2,
            vec![fact("win-b", "out-a", 0), fact("win-h", "out-b", 800)],
            "win-b",
            Some(20),
            Some(focus_cmd("win-b")),
        );
        batch_report.screens = vec![screen("out-a", 0), screen("out-b", 800)];
        batch_report.cursor_hit = Some(WindowId("win-h".to_owned()));
        batch_report.cursor = Some((810, 10));
        let send_stay = WorldCommand::Send {
            window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: crate::directional::WorkspaceId(other),
            follow: false,
        };
        let mut queued = vec![BatchedCommand::new(21, send_stay)];
        if with_trailing_refused {
            queued.push(BatchedCommand::new(
                22,
                WorldCommand::MoveDirectional {
                    window: crate::directional::WindowSubject::Window(WindowId(
                        "win-zzz".to_owned(),
                    )),
                    direction: crate::directional::Direction::Left,
                    same_axis: crate::directional::SameAxisMove::GroupWithNeighbor,
                },
            ));
        }
        let (reply, settlements) = run_batched(&mut engine, &batch_report, &queued);
        assert_not_rejected(disposition_of(&settlements, 21), "stay-send B");
        reply.focus_request.map(|req| {
            req.target
                .window_id()
                .expect("window focus target")
                .0
                .clone()
        })
    }
    let without_trailing = batch(false);
    let with_trailing = batch(true);
    assert_eq!(
        without_trailing,
        Some("win-h".to_owned()),
        "hover mints at the stay-send once its cancelled focus is dropped"
    );
    assert_eq!(
        with_trailing, without_trailing,
        "a trailing refused command must not decide hover minting"
    );
}

/// Pending B refused by correlated feedback: the cursor resets to the
/// eligible observed focus (A), never the abandoned target, while
/// per-workspace history keeps B. The next implicit subject is A.
#[test]
fn cursor_refused_pending_resets_to_observed_not_abandoned() {
    let mut engine = engine();
    engine
        .handle_report_v4_for_test(&observe(1, windows(), "win-a"))
        .expect("admission observes");
    let (setup, _) = run_batched(
        &mut engine,
        &report(2, windows(), "win-a", Some(1), Some(focus_cmd("win-b"))),
        &[],
    );
    let pending = setup.focus_request.clone().expect("focus B retained");
    assert_eq!(
        pending
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    // Correlated refusal for the exact pending tuple retires it.
    let mut refused = observe(3, windows(), "win-a");
    refused.focus_feedback = vec![FocusFeedback {
        id: pending.id.clone(),
        target: Some(WindowId("win-b".to_owned())),
        revision: pending.issued_revision,
        disposition: crate::world_report::FocusDisposition::Called {
            setter: crate::world_report::FrameSetter::Refused,
            reason: VisibilityReason::NativeRefused,
        },
        pre: Some(WindowId("win-a".to_owned())),
        post: Some(WindowId("win-a".to_owned())),
        foreground_proven: false,
        arrival: Vec::new(),
        attempt_ms: 0,
    }];
    let (settled, _) = run_batched(&mut engine, &refused, &[]);
    assert!(
        settled.focus_request.is_none(),
        "correlated refusal must retire pending B; got {:?}",
        settled.focus_request
    );
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-a".to_owned())),
        "retired cursor resets to eligible observed A, not abandoned B"
    );
    assert!(
        engine
            .world
            .focus
            .last_active_window
            .values()
            .any(|w| w.0 == "win-b"),
        "per-workspace history stays on B while the cursor resets to A"
    );
    // The next implicit subject is observed A: moving left from A
    // reaches B, which abandoned-B resolution could never produce.
    let (moved, moved_settlements) = run_batched(
        &mut engine,
        &observe(4, windows(), "win-a"),
        &[BatchedCommand::new(2, implicit_focus_dir("left"))],
    );
    assert_eq!(moved_settlements.len(), 1);
    assert_not_rejected(&moved_settlements[0].disposition, "implicit directional");
    let next = moved.focus_request.clone().expect("new decision retained");
    assert_eq!(
        next.target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b",
        "implicit subject after refusal must be observed A, not abandoned B"
    );
}

/// A restart-shaped first capture (no home for A) establishes no execution
/// subject. Commandless recovery adopts the restored sticky foreground A
/// without minting a request, and implicit sticky-off then acts on A
/// without changing canonical memory or session state.
#[test]
fn implicit_acts_on_restored_sticky_foreground() {
    let mut engine = engine();
    // No home for A yet: the host reports it focused, but nothing is
    // recordable, so no subject is established.
    engine
        .handle_report_v4_for_test(&observe(1, vec![fact("win-b", "out-a", 0)], "win-a"))
        .expect("admission observes");
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        None,
        "homeless first capture leaves no execution subject"
    );
    let windows = vec![
        WindowFact {
            sticky: Some(true),
            ..fact("win-a", "out-a", 0)
        },
        fact("win-b", "out-a", 100),
    ];
    // Commandless recovery adopts A with identity unchanged. The sticky
    // lane mints nothing; the recovered observation now owns the cursor.
    let (recovered, _) = run_batched(&mut engine, &observe(2, windows.clone(), "win-a"), &[]);
    assert!(
        recovered.focus_request.is_none(),
        "recovery mints no automatic request; got {:?}",
        recovered.focus_request
    );
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("win-a".to_owned())),
        "recovery seeds the cursor from live A, not a new focus decision"
    );
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-a".to_owned())),
        "live A is the implicit subject"
    );
    let before = engine.world.focus.last_active_window.clone();
    let toggle = WorldCommand::ToggleSticky {
        window: crate::directional::WindowSubject::CurrentFocus,
    };
    let (reply, settlements) = run_batched(
        &mut engine,
        &observe(3, windows, "win-a"),
        &[BatchedCommand::new(1, toggle)],
    );
    assert_eq!(settlements.len(), 1);
    assert_not_rejected(
        &settlements[0].disposition,
        "implicit sticky-off acts on live A",
    );
    assert!(
        engine
            .world
            .settlement
            .retained_states
            .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
            .is_some_and(|binding| !binding.target.value),
        "implicit sticky-off lands on win-a; got {:?}",
        engine
            .world
            .settlement
            .retained_states
            .keys()
            .collect::<Vec<_>>(),
    );
    assert!(
        reply.focus_request.is_none(),
        "fallback mints no focus request; got {:?}",
        reply.focus_request
    );
    assert_eq!(
        engine.world.focus.last_active_window, before,
        "fallback writes no canonical memory"
    );
}

/// Discriminator 2: windows the automatic lane withholds still serve as
/// the implicit subject once the host focuses them: a newcomer sticky, a
/// float owning the foreground over a withheld tiled newcomer, and a
/// maximized ordinary float.
#[test]
fn empty_cursor_implicit_acts_despite_withheld_automatic_guards() {
    // Newcomer sticky: the automatic target restriction withholds it.
    let mut sticky_engine = engine();
    sticky_engine
        .handle_report_v4_for_test(&observe(1, vec![fact("win-b", "out-a", 0)], "win-s"))
        .expect("admission observes");
    assert_eq!(sticky_engine.tx(|tx| tx.execution_subject()), None);
    let sticky_windows = vec![
        WindowFact {
            sticky: Some(true),
            ..fact("win-s", "out-a", 0)
        },
        fact("win-b", "out-a", 100),
    ];
    let toggle = WorldCommand::ToggleMaximize {
        window: crate::directional::WindowSubject::CurrentFocus,
    };
    let (reply, settlements) = run_batched(
        &mut sticky_engine,
        &observe(2, sticky_windows, "win-s"),
        &[BatchedCommand::new(1, toggle)],
    );
    assert_eq!(settlements.len(), 1);
    assert_not_rejected(&settlements[0].disposition, "newcomer sticky");
    assert_maximize_on(
        &settlements[0].disposition,
        "win-s",
        "newcomer sticky maximize",
    );
    assert!(
        reply.focus_request.is_none(),
        "newcomer sticky: no focus request minted; got {:?}",
        reply.focus_request
    );
    // Floating over the foreground: the tiled newcomer's activation is
    // withheld under the focused float, so no subject is established, and
    // the implicit command then acts on the float itself. This Act 1 is
    // the distinct empty-cursor-F case: the withheld newcomer T is present
    // but unfocused, so the fallback can only see F.
    let mut float_engine = engine();
    float_engine
        .handle_report_v4_for_test(&observe(1, vec![fact("win-a", "out-a", 0)], "win-f"))
        .expect("admission observes");
    assert_eq!(float_engine.tx(|tx| tx.execution_subject()), None);
    let float_windows = vec![
        fact("win-a", "out-a", 0),
        WindowFact {
            transient: Some(true),
            ..fact("win-f", "out-a", 100)
        },
        fact("win-t", "out-a", 200),
    ];
    let toggle = WorldCommand::ToggleMaximize {
        window: crate::directional::WindowSubject::CurrentFocus,
    };
    let (reply, settlements) = run_batched(
        &mut float_engine,
        &observe(2, float_windows.clone(), "win-f"),
        &[BatchedCommand::new(1, toggle)],
    );
    assert_eq!(settlements.len(), 1);
    assert_not_rejected(&settlements[0].disposition, "floating over foreground");
    assert_maximize_on(
        &settlements[0].disposition,
        "win-f",
        "empty-cursor fallback",
    );
    assert!(
        reply.focus_request.is_none(),
        "floating over foreground: no focus request minted; got {:?}",
        reply.focus_request
    );
    // Act 2 (withheld-newcomer-later-focused): the host now focuses the
    // previously withheld tiled newcomer T. The implicit command acts on
    // T, with no rearmed automatic focus. No canonical-memory assertion
    // here: the genuine native focus change F -> T records through the
    // pre-existing native path.
    let toggle = WorldCommand::ToggleMaximize {
        window: crate::directional::WindowSubject::CurrentFocus,
    };
    let (reply, settlements) = run_batched(
        &mut float_engine,
        &observe(3, float_windows, "win-t"),
        &[BatchedCommand::new(2, toggle)],
    );
    assert_eq!(settlements.len(), 1);
    assert_not_rejected(
        &settlements[0].disposition,
        "later-focused withheld newcomer",
    );
    assert_maximize_on(
        &settlements[0].disposition,
        "win-t",
        "later-focused withheld newcomer",
    );
    assert!(
        reply.focus_request.is_none(),
        "withheld newcomer focus mints no automatic request; got {:?}",
        reply.focus_request
    );
    // Maximized ordinary float: the automatic float-overlay veto withholds
    // it, but the implicit command still acts on it once host-focused.
    let mut max_engine = engine();
    max_engine
        .handle_report_v4_for_test(&observe(1, vec![fact("win-a", "out-a", 0)], "win-m"))
        .expect("admission observes");
    assert_eq!(max_engine.tx(|tx| tx.execution_subject()), None);
    let max_windows = vec![
        fact("win-a", "out-a", 0),
        WindowFact {
            transient: Some(true),
            maximized: Some(true),
            ..fact("win-m", "out-a", 100)
        },
    ];
    let toggle = WorldCommand::ToggleMaximize {
        window: crate::directional::WindowSubject::CurrentFocus,
    };
    let (reply, settlements) = run_batched(
        &mut max_engine,
        &observe(2, max_windows, "win-m"),
        &[BatchedCommand::new(1, toggle)],
    );
    assert_eq!(settlements.len(), 1);
    assert_not_rejected(&settlements[0].disposition, "maximized ordinary float");
    assert_maximize_on(
        &settlements[0].disposition,
        "win-m",
        "maximized ordinary float",
    );
    assert!(
        reply.focus_request.is_none(),
        "maximized ordinary float: no focus request minted; got {:?}",
        reply.focus_request
    );
}

/// Discriminator 3: with an empty cursor, an unknown, unbound, or stale
/// (closed) foreground is still refused as focus-unknown.
#[test]
fn empty_cursor_unknown_unbound_stale_still_refused() {
    let toggle = || WorldCommand::ToggleMaximize {
        window: crate::directional::WindowSubject::CurrentFocus,
    };
    // Unknown: names no live fact.
    let mut unknown_engine = engine();
    unknown_engine
        .handle_report_v4_for_test(&observe(1, windows(), ""))
        .expect("admission observes");
    assert_eq!(unknown_engine.tx(|tx| tx.execution_subject()), None);
    let (_, settlements) = run_batched(
        &mut unknown_engine,
        &observe(2, windows(), "win-ghost"),
        &[BatchedCommand::new(1, toggle())],
    );
    assert_eq!(settlements.len(), 1);
    assert!(
        matches!(
            &settlements[0].disposition,
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "unknown foreground must refuse focus-unknown; got {:?}",
        settlements[0].disposition
    );
    // Unbound: a fact with no logical homing.
    let mut unbound_engine = engine();
    unbound_engine
        .handle_report_v4_for_test(&observe(1, windows(), ""))
        .expect("admission observes");
    let mut unbound = observe(
        2,
        vec![
            fact("win-a", "out-a", 0),
            WindowFact {
                output: None,
                ..fact("win-u", "out-a", 200)
            },
        ],
        "win-u",
    );
    unbound.foreground_known = true;
    let (_, settlements) = run_batched(
        &mut unbound_engine,
        &unbound,
        &[BatchedCommand::new(1, toggle())],
    );
    assert_eq!(settlements.len(), 1);
    assert!(
        matches!(
            &settlements[0].disposition,
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "unbound foreground must refuse focus-unknown; got {:?}",
        settlements[0].disposition
    );
    // Stale: explicitly closed this report.
    let mut stale_engine = engine();
    stale_engine
        .handle_report_v4_for_test(&observe(1, windows(), ""))
        .expect("admission observes");
    let mut stale = observe(2, vec![fact("win-a", "out-a", 0)], "win-b");
    stale.closed = vec![WindowId("win-b".to_owned())];
    let (_, settlements) = run_batched(
        &mut stale_engine,
        &stale,
        &[BatchedCommand::new(1, toggle())],
    );
    assert_eq!(settlements.len(), 1);
    assert!(
        matches!(
            &settlements[0].disposition,
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "stale foreground must refuse focus-unknown; got {:?}",
        settlements[0].disposition
    );
}

/// Discriminator 3b (USER DECISION 2026-11-12, stale-generation
/// ingress): a wrong-generation report with a queued implicit is refused
/// at the generation gate before any run or mutation -- empty
/// settlements, no subject adopted, no state effects -- and a following
/// current-bound unknown-foreground report then refuses focus-unknown at
/// command scope. The gate refusal must not be conflated with the
/// command FocusUnknown that follows it.
#[test]
fn empty_cursor_stale_generation_ingress_refuses_before_run() {
    let toggle = || WorldCommand::ToggleMaximize {
        window: crate::directional::WindowSubject::CurrentFocus,
    };
    let mut gen_engine = engine();
    gen_engine
        .handle_report_v4_for_test(&observe(1, windows(), ""))
        .expect("admission observes");
    assert_eq!(gen_engine.tx(|tx| tx.execution_subject()), None);
    let revision = gen_engine.state_revision();
    let mut bad = observe(2, windows(), "win-a");
    bad.core_generation = "gen-999".to_owned();
    let (outcome, settlements) = gen_engine.handle_report_v4_batched(
        &bad,
        &issue_for(&bad),
        &[BatchedCommand::new(1, toggle())],
    );
    match outcome {
        V4RunOutcome::Rejected { kind, .. } => assert_eq!(
            kind, KIND_GENERATION,
            "wrong generation must refuse at the generation gate",
        ),
        other => panic!("wrong generation must gate-reject; got {other:?}"),
    }
    assert!(
        settlements.is_empty(),
        "gate refusal settles nothing; got {settlements:?}",
    );
    assert_eq!(
        gen_engine.tx(|tx| tx.execution_subject()),
        None,
        "gate refusal adopts no subject",
    );
    assert_eq!(
        gen_engine.world.focus.logical_focus_cursor, None,
        "gate refusal sets no cursor slot",
    );
    assert!(
        gen_engine.tx(|tx| tx.pending_focus_request()).is_none(),
        "gate refusal mints no request; got {:?}",
        gen_engine.tx(|tx| tx.pending_focus_request()),
    );
    assert_eq!(
        gen_engine.state_revision(),
        revision,
        "gate refusal mutates no state",
    );
    // The next current-bound report is unaffected by the gate refusal:
    // its unknown foreground refuses focus-unknown at command scope.
    let (_, settlements) = run_batched(
        &mut gen_engine,
        &observe(3, windows(), "win-ghost"),
        &[BatchedCommand::new(2, toggle())],
    );
    assert_eq!(settlements.len(), 1);
    assert!(
        matches!(
            &settlements[0].disposition,
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "unknown foreground after gate refusal must refuse focus-unknown; got {:?}",
        settlements[0].disposition
    );
}

/// Pending-live guard: an explicit focus on a newcomer mints a retained
/// request through the production run, while its narrowly held home
/// scope fail-closes the canonical record so the cursor slot stays
/// empty. The live request then owns the subject -- the empty cursor
/// never falls back to observed foreground -- so a queued implicit
/// refuses focus-unknown while the request stays live.
#[test]
fn pending_live_empty_cursor_guards_implicit_subject() {
    let mut pending_engine = engine();
    pending_engine
        .handle_report_v4_for_test(&observe(
            1,
            vec![fact("win-b", "out-a", 0), fact("win-h", "out-a", 100)],
            "win-a",
        ))
        .expect("admission observes");
    assert_eq!(pending_engine.tx(|tx| tx.execution_subject()), None);
    // win-h rides a narrowly held row (live rows stay unheld) so its
    // retained scope -- also win-n's home -- fences the canonical
    // record without refusing the explicit effect.
    let mut held_focus = report(
        2,
        vec![fact("win-b", "out-a", 0), fact("win-n", "out-a", 100)],
        "win-a",
        Some(1),
        Some(focus_cmd("win-n")),
    );
    held_focus.held_windows = vec![HeldWindowRow {
        window: WindowId("win-h".to_owned()),
        ordinal: 0,
        output: None,
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    }];
    let (reply, _) = run_batched(&mut pending_engine, &held_focus, &[]);
    let pending = reply
        .focus_request
        .clone()
        .expect("held-scope explicit focus is retained");
    assert_eq!(
        pending
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-n"
    );
    assert_eq!(
        pending_engine.world.focus.logical_focus_cursor, None,
        "fail-closed canonical record leaves the cursor slot empty",
    );
    assert_eq!(
        pending_engine.tx(|tx| tx.execution_subject()),
        None,
        "a live retained request owns the subject; empty cursor never falls back",
    );
    // The next report drops win-n from the staged set on the unchanged
    // baseline: the preserve-slot logic cannot rehome it, so the cursor
    // stays empty while the retained request stays live, and the queued
    // implicit refuses focus-unknown under the guard.
    let toggle = WorldCommand::ToggleMaximize {
        window: crate::directional::WindowSubject::CurrentFocus,
    };
    let (_, settlements) = run_batched(
        &mut pending_engine,
        &observe(3, vec![fact("win-b", "out-a", 0)], "win-a"),
        &[BatchedCommand::new(2, toggle)],
    );
    assert_eq!(settlements.len(), 1);
    assert!(
        matches!(
            &settlements[0].disposition,
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "implicit under live pending with empty cursor must refuse focus-unknown; got {:?}",
        settlements[0].disposition
    );
    let still = pending_engine
        .tx(|tx| tx.pending_focus_request())
        .expect("retained request stays live across the refusal");
    assert_eq!(
        still
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-n"
    );
    assert_eq!(still.id, pending.id);
}

/// Discriminator 4: a live logical cursor still wins over a divergent
/// observed foreground; the empty-cursor fallback never overrides it.
#[test]
fn logical_cursor_wins_over_divergent_observed() {
    let mut engine = engine();
    engine
        .handle_report_v4_for_test(&observe(1, windows(), "win-a"))
        .expect("admission observes");
    let (setup, _) = run_batched(
        &mut engine,
        &report(2, windows(), "win-a", Some(1), Some(focus_cmd("win-b"))),
        &[],
    );
    let pending = setup.focus_request.clone().expect("focus B retained");
    assert_eq!(
        pending
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    let (held, _) = run_batched(&mut engine, &observe(3, windows(), "win-a"), &[]);
    assert!(held.focus_request.is_some(), "pending B survives");
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-b".to_owned())),
        "divergent observed A must not override cursor B"
    );
    // The next implicit subject resolves from the cursor (B): the new
    // rightward decision supersedes pending B with a fresh id.
    let (moved, moved_settlements) = run_batched(
        &mut engine,
        &observe(4, windows(), "win-a"),
        &[BatchedCommand::new(3, implicit_focus_dir("right"))],
    );
    assert_eq!(moved_settlements.len(), 1);
    assert_not_rejected(&moved_settlements[0].disposition, "implicit directional");
    let next = moved.focus_request.clone().expect("new decision retained");
    assert_eq!(
        next.target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    assert_ne!(next.id, pending.id, "cursor path supersedes with a new id");
}

fn gap_windows() -> Vec<WindowFact> {
    vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
    ]
}

fn implicit_move_dir(direction: &str) -> WorldCommand {
    WorldCommand::MoveDirectional {
        window: crate::directional::WindowSubject::CurrentFocus,
        direction: crate::directional::Direction::parse_wire(direction).expect("direction"),
        same_axis: crate::directional::SameAxisMove::GroupWithNeighbor,
    }
}

fn scope_hold_any(reply: &WorldReplyV4) -> bool {
    reply
        .scopes
        .iter()
        .any(|status| matches!(status.authority, ScopeAuthority::Hold(_)))
}

fn gap_prefix(engine: &mut WorldEngine) -> WorldReplyV4 {
    engine
        .handle_report_v4_for_test(&observe(1, gap_windows(), "win-a"))
        .expect("admission observes");
    let (_, _) = run_batched(engine, &observe(2, gap_windows(), "win-a"), &[]);
    let mut gapped = observe(
        3,
        vec![fact("win-b", "out-a", 100), fact("win-c", "out-a", 200)],
        "win-b",
    );
    gapped.screens[0].complete = false;
    gapped.inventory_complete = false;
    gapped.held_windows = vec![HeldWindowRow {
        window: WindowId("win-a".to_owned()),
        ordinal: 0,
        output: None,
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    }];
    let (reply, _) = run_batched(engine, &gapped, &[]);
    assert!(
        scope_hold_any(&reply),
        "gap report holds the source domain; got {:?}",
        reply.scopes
    );
    assert!(
        reply.focus_request.is_none(),
        "gap mints no request; got {:?}",
        reply.focus_request
    );
    let (recovered, _) = run_batched(engine, &observe(4, gap_windows(), "win-b"), &[]);
    assert!(
        !scope_hold_any(&recovered),
        "recovery clears the hold; got {:?}",
        recovered.scopes
    );
    assert!(
        recovered.focus_request.is_none(),
        "recovery mints no request; got {:?}",
        recovered.focus_request
    );
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("win-b".to_owned())),
        "without a pending focus decision, the recovered observation owns the cursor"
    );
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-b".to_owned())),
        "recovery subject is observed B"
    );
    recovered
}

/// Gap then focus: incomplete inventory plus a held source domain on a
/// genuine A -> B native change, then complete unchanged B. The observed
/// rightward probe from B enters V[C,A] and selects A (most recently
/// focused descendant).
#[test]
fn gap_held_incomplete_then_focus_acts_on_recovered_foreground() {
    let mut engine = engine();
    gap_prefix(&mut engine);
    let (moved, settlements) = run_batched(
        &mut engine,
        &observe(5, gap_windows(), "win-b"),
        &[BatchedCommand::new(7, implicit_focus_dir("right"))],
    );
    assert_eq!(settlements.len(), 1);
    assert_not_rejected(&settlements[0].disposition, "gap focus probe");
    let next = moved.focus_request.clone().expect("new decision retained");
    assert_eq!(
        next.target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a",
        "observed rightward probe from B"
    );
    assert_eq!(next.cause, FocusRequestCause::ExplicitCommand);
    assert_eq!(next.cmd_seq, Some(7));
    assert_eq!(next.id, "focus-5");
}

/// Gap then move: same prefix on a fresh engine. The observed rightward
/// windowed move from B changes the tiling and keeps focus on mover B.
#[test]
fn gap_held_incomplete_then_move_acts_on_recovered_foreground() {
    let mut engine = engine();
    let recovered = gap_prefix(&mut engine);
    let before: Vec<_> = recovered
        .windows
        .iter()
        .map(|row| (row.lifetime.0.clone(), row.allocation))
        .collect();
    let (reply, settlements) = run_batched(
        &mut engine,
        &observe(5, gap_windows(), "win-b"),
        &[BatchedCommand::new(7, implicit_move_dir("right"))],
    );
    assert_eq!(settlements.len(), 1);
    assert!(
        matches!(
            settlements[0].disposition,
            CommandDisposition::Executed(None)
        ),
        "tiled move success carries no result; got {:?}",
        settlements[0].disposition
    );
    assert!(
        reply.focus_request.as_ref().is_some_and(|row| {
            row.target
                .window_id()
                .expect("window focus target")
                .0
                .clone()
                == "win-b"
                && row.cause == FocusRequestCause::ExplicitCommand
                && row.cmd_seq == Some(7)
                && row.id == "focus-5"
        }),
        "move keeps focus on mover B; got {:?}",
        reply.focus_request
    );
    let after: Vec<_> = reply
        .windows
        .iter()
        .map(|row| (row.lifetime.0.clone(), row.allocation))
        .collect();
    assert_ne!(before, after, "move must change the tiling allocation");
    let moved_b = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-b")
        .expect("win-b row");
    assert!(
        before
            .iter()
            .any(|(win, alloc)| win == "win-b" && *alloc != moved_b.allocation),
        "B allocation must change; before {before:?} after {after:?}"
    );
}

/// Send-with-follow settles by target equality on the next unchanged
/// observation (zero-report retention): the follow row lives for the
/// issuing publication only. A later genuine user focus change then runs
/// on the new baseline with no row involved.
#[test]
fn send_follow_satisfies_at_next_observation_and_changed_focus_runs_new_baseline() {
    let mut engine = engine();
    let facts = vec![
        fact("win-a", "out-a", 0),
        fact("win-s", "out-a", 100),
        fact("win-b", "out-a", 200),
    ];
    let first = engine
        .handle_report_v4_for_test(&observe(1, facts.clone(), "win-a"))
        .expect("admission observes");
    let ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    assert!(ring.len() >= 2, "same-output send needs a ring: {ring:?}");
    let view_a = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("logical view");
    let other = ring
        .iter()
        .find(|id| *id != &view_a)
        .expect("second workspace");
    let send = WorldCommand::Send {
        window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
        target_output: crate::directional::OutputId("out-a".to_owned()),
        target_workspace: crate::directional::WorkspaceId(other.clone()),
        follow: true,
    };
    let (sent, _) = run_batched(
        &mut engine,
        &report(2, facts.clone(), "win-a", Some(11), Some(send)),
        &[],
    );
    let pending = sent.focus_request.clone().expect("send-follow retains");
    assert_eq!(
        pending
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    assert_eq!(pending.cause, FocusRequestCause::ExplicitCommand);
    assert_eq!(pending.cmd_seq, Some(11));
    assert_eq!(pending.id, "focus-2");
    assert_eq!(pending.issued_revision, 2);
    assert_eq!(pending.after_shown, None);
    let satisfied = run_batched(&mut engine, &observe(3, facts.clone(), "win-a"), &[]).0;
    assert_eq!(
        satisfied.focus_request, None,
        "follow satisfies on next unchanged observation; got {:?}",
        satisfied.focus_request
    );
    // Genuine user focus change to win-s, then the observed implicit
    // right from S reaches B.
    let (moved, settlements) = run_batched(
        &mut engine,
        &observe(4, facts.clone(), "win-s"),
        &[BatchedCommand::new(12, implicit_focus_dir("right"))],
    );
    assert_eq!(settlements.len(), 1);
    assert_not_rejected(&settlements[0].disposition, "implicit after change");
    let next = moved.focus_request.clone().expect("new decision retained");
    assert_eq!(
        next.target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b",
        "observed rightward probe from S"
    );
}

/// Held domain with a live bound baseline: B/C live, native moves B -> C
/// while the source screen is held, then an explicit focus on newcomer N
/// in the held domain mints a live row. Repeated held reports keep N
/// with a restored cursor; a held move refuses with the row retained;
/// clearing the hold lets a focus probe supersede to C and a windowed
/// probe act on C.
#[test]
fn held_live_baseline_newcomer_restores_cursor_and_probes_act_from_it() {
    let mut engine = engine();
    engine
        .handle_report_v4_for_test(&observe(
            1,
            vec![fact("win-b", "out-a", 0), fact("win-c", "out-a", 100)],
            "win-b",
        ))
        .expect("admission observes");
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-b".to_owned()))
    );
    let live = vec![
        fact("win-n", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
    ];
    // Genuine native change B -> C with the source screen held.
    let mut held_change = observe(
        2,
        vec![fact("win-b", "out-a", 100), fact("win-c", "out-a", 200)],
        "win-c",
    );
    held_change.screens[0].complete = false;
    let (changed, _) = run_batched(&mut engine, &held_change, &[]);
    assert!(
        scope_hold_any(&changed),
        "native change under incomplete screen holds; got {:?}",
        changed.scopes
    );
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("win-c".to_owned())),
        "held scope does not invent focus or mask the live bound observation"
    );
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-c".to_owned())),
        "live C is the subject; individual commands still apply their own hold guards"
    );
    // Explicit focus on the live held-domain newcomer N mints a row.
    let mut held_mint = report(3, live.clone(), "win-c", Some(1), Some(focus_cmd("win-n")));
    held_mint.screens[0].complete = false;
    let (minted, _) = run_batched(&mut engine, &held_mint, &[]);
    let pending = minted.focus_request.clone().expect("held explicit retains");
    assert_eq!(
        pending
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-n"
    );
    assert_eq!(pending.cause, FocusRequestCause::ExplicitCommand);
    // The same held baseline with no command keeps N and restores the
    // cursor to N even while held: the preserve slot has no hold gate.
    let mut held_same = observe(4, live.clone(), "win-c");
    held_same.screens[0].complete = false;
    let (kept, _) = run_batched(&mut engine, &held_same, &[]);
    assert_eq!(
        kept.focus_request.clone().map(|row| (row.target, row.id)),
        Some((
            crate::world_report::FocusTarget::Window(WindowId("win-n".to_owned())),
            pending.id.clone(),
        )),
        "held repeat keeps the identical row; got {:?}",
        kept.focus_request
    );
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-n".to_owned())),
        "live N restores the cursor even while held"
    );
    // Held move from N refuses (held source domain fences mutation) and
    // the live row survives the refusal unchanged.
    let mut held_move = observe(5, live.clone(), "win-c");
    held_move.screens[0].complete = false;
    let (after_move, move_settlements) = run_batched(
        &mut engine,
        &held_move,
        &[BatchedCommand::new(2, implicit_move_dir("right"))],
    );
    assert_eq!(move_settlements.len(), 1);
    assert!(
        matches!(
            move_settlements[0].disposition,
            CommandDisposition::Refused(CommandRejectKind::OperationRefused)
        ),
        "held move must refuse operation-refused; got {:?}",
        move_settlements[0].disposition
    );
    assert_eq!(
        after_move
            .focus_request
            .clone()
            .map(|row| (row.target, row.id)),
        Some((
            crate::world_report::FocusTarget::Window(WindowId("win-n".to_owned())),
            pending.id.clone(),
        )),
        "held refusal retains the identical row; got {:?}",
        after_move.focus_request
    );
    // Repeated Focus(N) on the still-held domain when the cursor is
    // already Some(N) must preserve the matching cursor so a same-batch
    // implicit probe resolves subject N (refusing OperationRefused on the
    // held scope, never FocusUnknown). The new explicit decision supersedes
    // the earlier request even though its target is unchanged.
    let mut held_repeat_focus = report(6, live.clone(), "win-c", Some(3), Some(focus_cmd("win-n")));
    held_repeat_focus.screens[0].complete = false;
    let (after_repeat, repeat_settlements) = run_batched(
        &mut engine,
        &held_repeat_focus,
        &[BatchedCommand::new(4, implicit_move_dir("right"))],
    );
    assert_eq!(repeat_settlements.len(), 2);
    assert!(
        matches!(
            repeat_settlements[1].disposition,
            CommandDisposition::Refused(CommandRejectKind::OperationRefused)
        ),
        "repeated same-target held focus must preserve cursor N so trailing probe refuses operation-refused (not focus-unknown); got {:?}",
        repeat_settlements[1].disposition
    );
    assert_eq!(
        engine.world.focus.logical_focus_cursor,
        Some(WindowId("win-n".to_owned())),
        "repeated same-target held focus must keep matching cursor N"
    );
    let repeated = after_repeat.focus_request.expect("new explicit decision");
    assert_eq!(
        repeated
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-n"
    );
    assert_eq!(repeated.cause, FocusRequestCause::ExplicitCommand);
    assert_eq!(repeated.cmd_seq, Some(3));
    assert_eq!(repeated.issued_revision, 6);
    assert_ne!(repeated.id, pending.id);
    // Clear the hold: the observed leftward focus from N reaches C and
    // supersedes with a fresh id, then a windowed probe acts on C.
    let (after_focus, focus_settlements) = run_batched(
        &mut engine,
        &observe(7, live.clone(), "win-c"),
        &[BatchedCommand::new(5, implicit_focus_dir("left"))],
    );
    assert_eq!(focus_settlements.len(), 1);
    assert_not_rejected(&focus_settlements[0].disposition, "cleared focus probe");
    let next = after_focus.focus_request.clone().expect("new decision");
    assert_eq!(
        next.target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-c",
        "observed leftward probe from N"
    );
    assert_eq!(next.cause, FocusRequestCause::ExplicitCommand);
    assert_ne!(next.id, pending.id, "focus probe supersedes with a new id");
    let toggle = WorldCommand::ToggleMaximize {
        window: crate::directional::WindowSubject::CurrentFocus,
    };
    let (_, toggle_settlements) = run_batched(
        &mut engine,
        &observe(8, live.clone(), "win-c"),
        &[BatchedCommand::new(6, toggle)],
    );
    assert_eq!(toggle_settlements.len(), 1);
    assert_maximize_on(
        &toggle_settlements[0].disposition,
        "win-c",
        "cleared windowed probe",
    );
}

/// Held target absent from live windows: explicit N mints while live,
/// then N survives only as a held row while B/C stay live under a known
/// C baseline. Unlike the live-N case above (where the preserve slot
/// restores the cursor because staged homing holds N), here staged
/// homing lacks N, so repeated held reports keep the identical row with
/// an empty cursor and no subject; recovery with N live restores N.
#[test]
fn held_absent_target_retains_row_with_empty_cursor_until_live_recovery() {
    let mut engine = engine();
    engine
        .handle_report_v4_for_test(&observe(
            1,
            vec![fact("win-b", "out-a", 0), fact("win-c", "out-a", 100)],
            "win-b",
        ))
        .expect("admission observes");
    let live = vec![
        fact("win-n", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
    ];
    let mut held_change = observe(
        2,
        vec![fact("win-b", "out-a", 100), fact("win-c", "out-a", 200)],
        "win-c",
    );
    held_change.screens[0].complete = false;
    let (changed, _) = run_batched(&mut engine, &held_change, &[]);
    assert!(
        scope_hold_any(&changed),
        "native change under incomplete screen holds; got {:?}",
        changed.scopes
    );
    // Explicit focus on newcomer N mints while N is still live.
    let mut held_mint = report(3, live.clone(), "win-c", Some(1), Some(focus_cmd("win-n")));
    held_mint.screens[0].complete = false;
    let (minted, _) = run_batched(&mut engine, &held_mint, &[]);
    let pending = minted.focus_request.clone().expect("held explicit retains");
    assert_eq!(
        pending
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-n"
    );
    let held_n = || HeldWindowRow {
        window: WindowId("win-n".to_owned()),
        ordinal: 0,
        output: None,
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    };
    let absent = |seq: u64| {
        let mut report = observe(
            4 + seq,
            vec![fact("win-b", "out-a", 100), fact("win-c", "out-a", 200)],
            "win-c",
        );
        report.screens[0].complete = false;
        report.held_windows = vec![held_n()];
        report
    };
    // Same held baseline with no command: the identical row survives,
    // and with staged homing lacking N the preserve slot cannot restore,
    // so the cursor stays empty while this newer report observes live
    // bound C as the execution subject (option 2).
    let (kept, _) = run_batched(&mut engine, &absent(0), &[]);
    assert_eq!(
        kept.focus_request,
        Some(pending.clone()),
        "held repeat keeps the identical row; got {:?}",
        kept.focus_request
    );
    assert_eq!(
        engine.world.focus.logical_focus_cursor, None,
        "absent target cannot restore the cursor slot"
    );
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-c".to_owned())),
        "newer report with unavailable pending target acts on live bound observed C"
    );
    // Queued implicit focus under the same held baseline resolves subject C
    // and hits the held scope gate (refusing operation-refused, not
    // focus-unknown) while retaining the identical pending row.
    let (still, focus_settlements) = run_batched(
        &mut engine,
        &absent(1),
        &[BatchedCommand::new(2, implicit_focus_dir("left"))],
    );
    assert_eq!(focus_settlements.len(), 1);
    assert!(
        matches!(
            focus_settlements[0].disposition,
            CommandDisposition::Refused(CommandRejectKind::ScopeHeld)
        ),
        "held absent-target focus acts on observed C and hits scope hold; got {:?}",
        focus_settlements[0].disposition
    );
    assert_eq!(
        still.focus_request,
        Some(pending.clone()),
        "focus refusal retains the identical row; got {:?}",
        still.focus_request
    );
    assert_eq!(engine.world.focus.logical_focus_cursor, None);
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-c".to_owned()))
    );
    // Queued implicit move likewise resolves subject C and hits the held
    // scope gate with the row retained.
    let (again, move_settlements) = run_batched(
        &mut engine,
        &absent(2),
        &[BatchedCommand::new(3, implicit_move_dir("left"))],
    );
    assert_eq!(move_settlements.len(), 1);
    assert!(
        matches!(
            move_settlements[0].disposition,
            CommandDisposition::Refused(CommandRejectKind::ScopeHeld)
        ),
        "held absent-target move acts on observed C and hits scope hold; got {:?}",
        move_settlements[0].disposition
    );
    assert_eq!(
        again.focus_request,
        Some(pending.clone()),
        "move refusal retains the identical row; got {:?}",
        again.focus_request
    );
    assert_eq!(engine.world.focus.logical_focus_cursor, None);
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-c".to_owned()))
    );
    // Recovery with N live on the unchanged C baseline: the returning
    // newcomer re-admits, superseding the explicit row with a fresh
    // admission row for the same target, and the subject restores to N.
    let (recovered, _) = run_batched(&mut engine, &observe(7, live.clone(), "win-c"), &[]);
    let readmitted = recovered.focus_request.clone().expect("recovery retains N");
    assert_eq!(
        readmitted
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-n"
    );
    assert_eq!(readmitted.cause, FocusRequestCause::AutomaticAdmission);
    assert_eq!(readmitted.id, "focus-7");
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-n".to_owned())),
        "live N restores the subject on recovery"
    );
    // The observed leftward probe from N reaches C and supersedes.
    let (acted, act_settlements) = run_batched(
        &mut engine,
        &observe(8, live.clone(), "win-c"),
        &[BatchedCommand::new(4, implicit_focus_dir("left"))],
    );
    assert_eq!(act_settlements.len(), 1);
    assert_not_rejected(&act_settlements[0].disposition, "recovery probe");
    let next = acted.focus_request.clone().expect("new decision");
    assert_eq!(
        next.target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-c",
        "observed leftward probe from N"
    );
    // Target equality retires the superseding row.
    let retired = run_batched(&mut engine, &observe(9, live.clone(), "win-c"), &[]).0;
    assert_eq!(
        retired.focus_request, None,
        "target equality retires; got {:?}",
        retired.focus_request
    );
    // Re-mint N, then closing N retires via target loss.
    let (reminted, _) = run_batched(
        &mut engine,
        &report(10, live.clone(), "win-c", Some(5), Some(focus_cmd("win-n"))),
        &[],
    );
    let pending2 = reminted.focus_request.clone().expect("re-mint retains N");
    assert_eq!(
        pending2
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-n"
    );
    let mut close_n = report(
        11,
        vec![fact("win-b", "out-a", 100), fact("win-c", "out-a", 200)],
        "win-c",
        None,
        None,
    );
    close_n.closed = vec![WindowId("win-n".to_owned())];
    let closed = run_batched(&mut engine, &close_n, &[]).0;
    assert_eq!(
        closed.focus_request, None,
        "closing the pending target retires; got {:?}",
        closed.focus_request
    );
    // Re-mint N once more, then a genuine user focus change to live B
    // retires via baseline change and B owns the subject.
    let (reminted2, _) = run_batched(
        &mut engine,
        &report(12, live.clone(), "win-c", Some(6), Some(focus_cmd("win-n"))),
        &[],
    );
    assert_eq!(
        reminted2
            .focus_request
            .clone()
            .expect("re-mint")
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-n"
    );
    let changed_user = run_batched(&mut engine, &observe(13, live.clone(), "win-b"), &[]).0;
    assert_eq!(
        changed_user.focus_request, None,
        "changed user focus retires; got {:?}",
        changed_user.focus_request
    );
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-b".to_owned())),
        "observed B owns the subject after retirement"
    );
}

/// Option 2 across genuine reports and commands:
/// (a) same-batch implicit command after a held-scope focus mint refuses
///     focus-unknown (no newer report yet);
/// (b) newer report with unavailable N and live bound C acts on C with
///     an actual maximize effect while retaining the exact original N
///     focus request tuple;
/// (c) when N later returns live, the subject follows N and an implicit
///     command acts on N;
/// (e) when native focus reaches N, target equality satisfies and retires
///     the pending request and N owns the subject.
#[test]
fn unavailable_pending_same_batch_refuses_then_newer_report_acts_on_observed_and_recovers() {
    let mut engine = engine();
    let two_screens = || vec![screen("out-a", 0), screen("out-b", 800)];
    let live = vec![
        fact("win-b", "out-a", 0),
        fact("win-c", "out-a", 100),
        fact("win-n", "out-b", 800),
        fact("win-h", "out-b", 900),
    ];
    let mut r1 = observe(1, live.clone(), "win-c");
    r1.screens = two_screens();
    engine
        .handle_report_v4_for_test(&r1)
        .expect("admission observes");

    // (a) Report 2: out-b is held via win-h; explicit Focus(win-n) mints
    // pending_focus for win-n with cursor staying empty (held scope).
    // A same-batch implicit command has no newer report yet, so it refuses
    // focus-unknown.
    let held_h = HeldWindowRow {
        window: WindowId("win-h".to_owned()),
        ordinal: 0,
        output: None,
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    };
    let mut r2 = report(
        2,
        vec![
            fact("win-b", "out-a", 0),
            fact("win-c", "out-a", 100),
            fact("win-n", "out-b", 800),
        ],
        "win-c",
        Some(1),
        Some(focus_cmd("win-n")),
    );
    r2.screens = vec![
        screen("out-a", 0),
        crate::world_report::ScreenReport {
            complete: false,
            ..screen("out-b", 800)
        },
    ];
    r2.held_windows = vec![held_h.clone()];
    let toggle = || WorldCommand::ToggleMaximize {
        window: crate::directional::WindowSubject::CurrentFocus,
    };
    let (minted, same_batch_settlements) =
        run_batched(&mut engine, &r2, &[BatchedCommand::new(2, toggle())]);
    assert_eq!(same_batch_settlements.len(), 2);
    let trailing = same_batch_settlements
        .iter()
        .find(|settlement| settlement.seq == 2)
        .expect("trailing implicit settles");
    assert!(
        matches!(
            trailing.disposition,
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "same-batch implicit command after held focus mint must refuse focus-unknown; got {:?}",
        trailing.disposition
    );
    let pending = minted
        .focus_request
        .clone()
        .expect("held explicit focus retains");
    assert_eq!(
        pending
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-n"
    );
    assert_eq!(pending.issued_revision, 2);
    assert_eq!(pending.cause, FocusRequestCause::ExplicitCommand);
    assert_eq!(pending.cmd_seq, Some(1));
    assert_eq!(engine.world.focus.logical_focus_cursor, None);
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        None,
        "immediately after minting report with no newer report yet, subject remains None"
    );

    // (b) Report 3 (newer than request revision 2): win-n is now held-only
    // and unavailable on out-b, while live bound win-c is focused on
    // complete unheld out-a. Implicit ToggleMaximize acts on win-c AND
    // retains the exact original pending tuple for win-n.
    let held_n = HeldWindowRow {
        window: WindowId("win-n".to_owned()),
        ordinal: 0,
        output: None,
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    };
    let held_h2 = HeldWindowRow {
        ordinal: 1,
        ..held_h.clone()
    };
    let mut r3 = observe(
        3,
        vec![fact("win-b", "out-a", 0), fact("win-c", "out-a", 100)],
        "win-c",
    );
    r3.screens = vec![
        screen("out-a", 0),
        crate::world_report::ScreenReport {
            complete: false,
            ..screen("out-b", 800)
        },
    ];
    r3.held_windows = vec![held_n, held_h2];
    let expected_c_maximized = StateTarget {
        property: StateProperty::Maximized,
        value: true,
        authority: ScopeAuthority::Controlled,
        command_seq: Some(3),
        automatic_clear: false,
    };
    let (acted_c, c_settlements) =
        run_batched(&mut engine, &r3, &[BatchedCommand::new(3, toggle())]);
    assert_eq!(c_settlements.len(), 1);
    assert_maximize_on(
        &c_settlements[0].disposition,
        "win-c",
        "newer report with unavailable pending N must maximize observed live bound C",
    );
    assert_eq!(
        acted_c.focus_request,
        Some(pending.clone()),
        "non-focus command on observed C must keep exact original pending tuple; got {:?}",
        acted_c.focus_request
    );
    assert!(
        acted_c
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-c")
            .is_some_and(|row| row.state.contains(&expected_c_maximized)),
        "acted_c must publish win-c Maximized controlled state with command_seq Some(3); got {:?}",
        acted_c.windows
    );
    assert_eq!(engine.world.focus.logical_focus_cursor, None);
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-c".to_owned()))
    );

    // (c) Report 4: N recovers live on out-b (still with native focus on
    // C). The subject follows N and an implicit maximize acts on N.
    let mut r4 = observe(4, live.clone(), "win-c");
    r4.screens = two_screens();
    let (recovered_n, n_settlements) =
        run_batched(&mut engine, &r4, &[BatchedCommand::new(4, toggle())]);
    assert_eq!(n_settlements.len(), 1);
    assert_maximize_on(
        &n_settlements[0].disposition,
        "win-n",
        "when pending N returns live, implicit command must act on N",
    );
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-n".to_owned()))
    );
    assert_eq!(
        recovered_n.focus_request,
        Some(pending.clone()),
        "pending N remains active until focus arrives; got {:?}",
        recovered_n.focus_request
    );
    assert!(
        recovered_n
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-c")
            .is_some_and(|row| row.state.contains(&expected_c_maximized)),
        "recovered_n must preserve win-c Maximized controlled state with command_seq Some(3); got {:?}",
        recovered_n.windows
    );

    // (e) Report 5: native focus arrives on N -> target equality
    // satisfies and retires pending_focus, and N owns the subject.
    let mut r5 = observe(5, live, "win-n");
    r5.screens = two_screens();
    r5.presentation = PresentationRowV4::Valid(PresentationIngressV4 {
        foreground_out: Some(crate::directional::OutputId("out-b".to_owned())),
        ..ingress("win-n")
    });
    let (completed, final_settlements) =
        run_batched(&mut engine, &r5, &[BatchedCommand::new(5, toggle())]);
    assert_eq!(completed.focus_request, None, "target equality retires");
    assert_eq!(
        engine.tx(|tx| tx.execution_subject()),
        Some(WindowId("win-n".to_owned()))
    );
    assert_eq!(final_settlements.len(), 1);
    assert_maximize_on(
        &final_settlements[0].disposition,
        "win-n",
        "after normal completion on N, commands continue acting on N",
    );
    assert!(
        completed
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-c")
            .is_some_and(|row| row.state.contains(&expected_c_maximized)),
        "completed must preserve win-c Maximized controlled state with command_seq Some(3); got {:?}",
        completed.windows
    );
}

/// Newer accepted report with equal `observation_seq` and strictly higher
/// `request_seq` still counts as strictly newer than the minting report
/// (freshness follows accepted report/state revision order, not
/// `observation_seq` alone).
#[test]
fn unavailable_pending_newer_accepted_report_with_equal_observation_seq_acts_on_observed() {
    let mut engine = engine();
    let two_screens = || vec![screen("out-a", 0), screen("out-b", 800)];
    let live = vec![
        fact("win-b", "out-a", 0),
        fact("win-c", "out-a", 100),
        fact("win-n", "out-b", 800),
        fact("win-h", "out-b", 900),
    ];
    let mut r1 = observe(1, live, "win-c");
    r1.screens = two_screens();
    engine
        .handle_report_v4_for_test(&r1)
        .expect("admission observes");

    let held_row = |id: &str, ordinal: usize| HeldWindowRow {
        window: WindowId(id.to_owned()),
        ordinal,
        output: None,
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    };
    let mut r2 = report(
        2,
        vec![
            fact("win-b", "out-a", 0),
            fact("win-c", "out-a", 100),
            fact("win-n", "out-b", 800),
        ],
        "win-c",
        Some(1),
        Some(focus_cmd("win-n")),
    );
    r2.screens = vec![
        screen("out-a", 0),
        crate::world_report::ScreenReport {
            complete: false,
            ..screen("out-b", 800)
        },
    ];
    r2.held_windows = vec![held_row("win-h", 0)];
    let (minted, _) = run_batched(&mut engine, &r2, &[]);
    let pending = minted.focus_request.clone().expect("pending N retained");
    assert_eq!(pending.issued_revision, 2);

    // Report 3 keeps observation_seq == 2 (same as r2) while advancing
    // request_seq to 3 -> accepted at revision 3 > pending.issued_revision (2).
    let mut r3 = observe(
        3,
        vec![fact("win-b", "out-a", 0), fact("win-c", "out-a", 100)],
        "win-c",
    );
    r3.observation_seq = 2;
    r3.screens = vec![
        screen("out-a", 0),
        crate::world_report::ScreenReport {
            complete: false,
            ..screen("out-b", 800)
        },
    ];
    r3.held_windows = vec![held_row("win-n", 0), held_row("win-h", 1)];
    let toggle = WorldCommand::ToggleMaximize {
        window: crate::directional::WindowSubject::CurrentFocus,
    };
    let (acted_c, c_settlements) = run_batched(&mut engine, &r3, &[BatchedCommand::new(2, toggle)]);
    assert_eq!(c_settlements.len(), 1);
    assert_maximize_on(
        &c_settlements[0].disposition,
        "win-c",
        "equal observation_seq with higher request_seq is newer report and must act on C",
    );
    assert_eq!(acted_c.focus_request, Some(pending));
    assert!(
        acted_c
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-c")
            .is_some_and(|row| row.state.contains(&StateTarget {
                property: StateProperty::Maximized,
                value: true,
                authority: ScopeAuthority::Controlled,
                command_seq: Some(2),
                automatic_clear: false,
            })),
        "acted_c must publish win-c Maximized controlled state with command_seq Some(2); got {:?}",
        acted_c.windows
    );
}

/// (a) Same-batch refusal also holds when an older unavailable pending
/// request exists from a prior report and a fresh Focus command in the
/// current batch leaves the cursor empty: the same-batch implicit command
/// must refuse focus-unknown rather than falling back via the older row.
#[test]
fn same_batch_focus_decision_blocks_fallback_even_with_older_unavailable_pending() {
    let mut engine = engine();
    let two_screens = || vec![screen("out-a", 0), screen("out-b", 800)];
    let mut r1 = observe(
        1,
        vec![
            fact("win-b", "out-a", 0),
            fact("win-c", "out-a", 100),
            fact("win-x", "out-b", 800),
            fact("win-n", "out-b", 900),
            fact("win-h", "out-b", 950),
        ],
        "win-c",
    );
    r1.screens = two_screens();
    engine
        .handle_report_v4_for_test(&r1)
        .expect("admission observes");

    let held_row = |id: &str, ordinal: usize| HeldWindowRow {
        window: WindowId(id.to_owned()),
        ordinal,
        output: None,
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    };
    // Report 2: mint pending_focus on win-x while out-b is held.
    let mut r2 = report(
        2,
        vec![
            fact("win-b", "out-a", 0),
            fact("win-c", "out-a", 100),
            fact("win-x", "out-b", 800),
            fact("win-n", "out-b", 900),
        ],
        "win-c",
        Some(1),
        Some(focus_cmd("win-x")),
    );
    r2.screens = vec![
        screen("out-a", 0),
        crate::world_report::ScreenReport {
            complete: false,
            ..screen("out-b", 800)
        },
    ];
    r2.held_windows = vec![held_row("win-h", 0)];
    let (minted_x, _) = run_batched(&mut engine, &r2, &[]);
    assert_eq!(
        minted_x.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-x")
    );

    // Report 3 (newer than win-x): win-x is unavailable, out-b is still
    // held, and Command 1 explicitly focuses live win-n (leaving cursor
    // empty because out-b is held). Command 2 (same batch) is Implicit:
    // must refuse FocusUnknown, never fall back to observed win-c.
    let mut r3 = report(
        3,
        vec![
            fact("win-b", "out-a", 0),
            fact("win-c", "out-a", 100),
            fact("win-n", "out-b", 900),
        ],
        "win-c",
        Some(2),
        Some(focus_cmd("win-n")),
    );
    r3.screens = vec![
        screen("out-a", 0),
        crate::world_report::ScreenReport {
            complete: false,
            ..screen("out-b", 800)
        },
    ];
    r3.held_windows = vec![held_row("win-x", 0), held_row("win-h", 1)];
    let toggle = WorldCommand::ToggleMaximize {
        window: crate::directional::WindowSubject::CurrentFocus,
    };
    let (minted_n, settlements) = run_batched(&mut engine, &r3, &[BatchedCommand::new(3, toggle)]);
    assert_eq!(settlements.len(), 2);
    let trailing = settlements
        .iter()
        .find(|settlement| settlement.seq == 3)
        .expect("trailing implicit settles");
    assert!(
        matches!(
            trailing.disposition,
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "same-batch implicit after Focus(win-n) must refuse focus-unknown; got {:?}",
        trailing.disposition
    );
    assert_eq!(
        minted_n.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-n")
    );
    assert_eq!(engine.world.focus.logical_focus_cursor, None);
    assert_eq!(engine.tx(|tx| tx.execution_subject()), None);
}

/// (d) Newer report with unavailable pending target and unknown or
/// unbound/foreign foreground must refuse focus-unknown while keeping
/// the pending request retained.
#[test]
fn unavailable_pending_newer_unknown_or_unbound_foreground_refuses() {
    let held_row = |id: &str, ordinal: usize| HeldWindowRow {
        window: WindowId(id.to_owned()),
        ordinal,
        output: None,
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    };
    let toggle = || WorldCommand::ToggleMaximize {
        window: crate::directional::WindowSubject::CurrentFocus,
    };

    // Case 1: unknown empty foreground (foreground_known = false).
    let mut engine_unknown = engine();
    let mut u1 = observe(
        1,
        vec![
            fact("win-b", "out-a", 0),
            fact("win-n", "out-b", 800),
            fact("win-h", "out-b", 900),
        ],
        "win-b",
    );
    u1.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    engine_unknown
        .handle_report_v4_for_test(&u1)
        .expect("admission observes");
    let mut u2 = report(
        2,
        vec![fact("win-b", "out-a", 0), fact("win-n", "out-b", 800)],
        "",
        Some(1),
        Some(focus_cmd("win-n")),
    );
    u2.foreground_known = false;
    u2.screens = vec![
        screen("out-a", 0),
        crate::world_report::ScreenReport {
            complete: false,
            ..screen("out-b", 800)
        },
    ];
    u2.held_windows = vec![held_row("win-h", 0)];
    let (u_minted, _) = run_batched(&mut engine_unknown, &u2, &[]);
    let u_pending = u_minted.focus_request.clone().expect("pending N retained");
    let mut u3 = observe(3, vec![fact("win-b", "out-a", 0)], "");
    u3.foreground_known = false;
    u3.screens = vec![
        screen("out-a", 0),
        crate::world_report::ScreenReport {
            complete: false,
            ..screen("out-b", 800)
        },
    ];
    u3.held_windows = vec![held_row("win-n", 0), held_row("win-h", 1)];
    let (u_after, u_settlements) = run_batched(
        &mut engine_unknown,
        &u3,
        &[BatchedCommand::new(2, toggle())],
    );
    assert_eq!(u_settlements.len(), 1);
    assert!(
        matches!(
            u_settlements[0].disposition,
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "unknown foreground must refuse focus-unknown; got {:?}",
        u_settlements[0].disposition
    );
    assert_eq!(u_after.focus_request, Some(u_pending));
    assert_eq!(engine_unknown.tx(|tx| tx.execution_subject()), None);

    // Case 2: unbound/foreign foreground (not present in windows).
    let mut engine_foreign = engine();
    let mut f1 = observe(
        1,
        vec![
            fact("win-b", "out-a", 0),
            fact("win-n", "out-b", 800),
            fact("win-h", "out-b", 900),
        ],
        "win-foreign",
    );
    f1.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    engine_foreign
        .handle_report_v4_for_test(&f1)
        .expect("admission observes");
    let mut f2 = report(
        2,
        vec![fact("win-b", "out-a", 0), fact("win-n", "out-b", 800)],
        "win-foreign",
        Some(1),
        Some(focus_cmd("win-n")),
    );
    f2.screens = vec![
        screen("out-a", 0),
        crate::world_report::ScreenReport {
            complete: false,
            ..screen("out-b", 800)
        },
    ];
    f2.held_windows = vec![held_row("win-h", 0)];
    let (f_minted, _) = run_batched(&mut engine_foreign, &f2, &[]);
    let f_pending = f_minted.focus_request.clone().expect("pending N retained");
    let mut f3 = observe(3, vec![fact("win-b", "out-a", 0)], "win-foreign");
    f3.screens = vec![
        screen("out-a", 0),
        crate::world_report::ScreenReport {
            complete: false,
            ..screen("out-b", 800)
        },
    ];
    f3.held_windows = vec![held_row("win-n", 0), held_row("win-h", 1)];
    let (f_after, f_settlements) = run_batched(
        &mut engine_foreign,
        &f3,
        &[BatchedCommand::new(2, toggle())],
    );
    assert_eq!(f_settlements.len(), 1);
    assert!(
        matches!(
            f_settlements[0].disposition,
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "unbound/foreign foreground must refuse focus-unknown; got {:?}",
        f_settlements[0].disposition
    );
    assert_eq!(f_after.focus_request, Some(f_pending));
    assert_eq!(engine_foreign.tx(|tx| tx.execution_subject()), None);
}

/// Non-`record_command_focus` focus-effect carriers (`settle_send` follow/stay
/// and `move_directional`) must not wipe a valid prior `logical_focus_cursor`
/// when returning an `Effect(Focus)` with a different target.
#[test]
fn send_follow_effect_preserves_command_focus_cursor() {
    let toggle = || WorldCommand::ToggleMaximize {
        window: crate::directional::WindowSubject::CurrentFocus,
    };
    let mut engine_follow = engine();
    let mut r1 = observe(
        1,
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
        "win-a",
    );
    r1.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    engine_follow
        .handle_report_v4_for_test(&r1)
        .expect("admission observes");
    let mut r2 = report(
        2,
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
        "win-a",
        Some(1),
        Some(focus_cmd("win-b")),
    );
    r2.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let send_follow = WorldCommand::SendRelative {
        window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
        source: SendSource::Explicit(OutputId("out-a".to_owned())),
        delta: 1,
        follow: true,
    };
    let (reply_follow, follow_settlements) = run_batched(
        &mut engine_follow,
        &r2,
        &[
            BatchedCommand::new(2, send_follow),
            BatchedCommand::new(3, toggle()),
        ],
    );
    assert_eq!(follow_settlements.len(), 3);
    assert_not_rejected(
        &follow_settlements[1].disposition,
        "SendRelative(follow=true)",
    );
    assert_maximize_on(
        &follow_settlements[2].disposition,
        "win-b",
        "SendRelative(follow=true) effect must not clear prior Focus(win-b) cursor",
    );
    assert!(
        reply_follow
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-b")
            .is_some_and(|row| row.state.contains(&StateTarget {
                property: StateProperty::Maximized,
                value: true,
                authority: ScopeAuthority::Controlled,
                command_seq: Some(3),
                automatic_clear: false,
            })),
        "trailing implicit maximize must publish win-b Maximized; got {:?}",
        reply_follow.windows
    );
    assert_eq!(
        reply_follow.focus_request.as_ref().map(|req| req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-a"),
        "post-batch drain_focus_candidates retains SendRelative's explicit focus winner"
    );
    assert_eq!(
        engine_follow.world.focus.logical_focus_cursor,
        Some(WindowId("win-a".to_owned()))
    );
}

#[test]
fn send_stay_effect_preserves_command_focus_cursor() {
    let toggle = || WorldCommand::ToggleMaximize {
        window: crate::directional::WindowSubject::CurrentFocus,
    };
    let mut engine_stay = engine();
    let mut r1_stay = observe(
        1,
        vec![
            fact("win-a", "out-a", 0),
            fact("win-c", "out-a", 100),
            fact("win-b", "out-b", 800),
        ],
        "win-a",
    );
    r1_stay.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    engine_stay
        .handle_report_v4_for_test(&r1_stay)
        .expect("admission observes");
    let mut r2_stay = report(
        2,
        vec![
            fact("win-a", "out-a", 0),
            fact("win-c", "out-a", 100),
            fact("win-b", "out-b", 800),
        ],
        "win-a",
        Some(1),
        Some(focus_cmd("win-b")),
    );
    r2_stay.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let send_stay = WorldCommand::SendRelative {
        window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
        source: SendSource::Explicit(OutputId("out-a".to_owned())),
        delta: 1,
        follow: false,
    };
    let (reply_stay, stay_settlements) = run_batched(
        &mut engine_stay,
        &r2_stay,
        &[
            BatchedCommand::new(2, send_stay),
            BatchedCommand::new(3, toggle()),
        ],
    );
    assert_eq!(stay_settlements.len(), 3);
    assert_not_rejected(
        &stay_settlements[1].disposition,
        "SendRelative(follow=false)",
    );
    assert_maximize_on(
        &stay_settlements[2].disposition,
        "win-b",
        "SendRelative(follow=false) effect must not clear prior Focus(win-b) cursor",
    );
    assert!(
        reply_stay
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-b")
            .is_some_and(|row| row.state.contains(&StateTarget {
                property: StateProperty::Maximized,
                value: true,
                authority: ScopeAuthority::Controlled,
                command_seq: Some(3),
                automatic_clear: false,
            })),
        "trailing implicit maximize must publish win-b Maximized; got {:?}",
        reply_stay.windows
    );
    assert_eq!(
        reply_stay.focus_request.as_ref().map(|req| req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-c"),
        "post-batch drain_focus_candidates retains SendRelative's source-survivor winner"
    );
    assert_eq!(
        engine_stay.world.focus.logical_focus_cursor,
        Some(WindowId("win-c".to_owned()))
    );
}

#[test]
fn move_directional_effect_preserves_command_focus_cursor() {
    let toggle = || WorldCommand::ToggleMaximize {
        window: crate::directional::WindowSubject::CurrentFocus,
    };
    let mut engine_move = engine();
    let mut m1 = observe(
        1,
        vec![
            fact("win-a", "out-a", 0),
            fact("win-c", "out-a", 100),
            fact("win-b", "out-b", 800),
        ],
        "win-a",
    );
    m1.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    engine_move
        .handle_report_v4_for_test(&m1)
        .expect("admission observes");
    let mut m2 = report(
        2,
        vec![
            fact("win-a", "out-a", 0),
            fact("win-c", "out-a", 100),
            fact("win-b", "out-b", 800),
        ],
        "win-a",
        Some(1),
        Some(focus_cmd("win-b")),
    );
    m2.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let move_cmd = WorldCommand::MoveDirectional {
        window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
        direction: crate::directional::Direction::Right,
        same_axis: SameAxisMove::SwapWithNeighbor,
    };
    let (reply_move, move_settlements) = run_batched(
        &mut engine_move,
        &m2,
        &[
            BatchedCommand::new(2, move_cmd),
            BatchedCommand::new(3, toggle()),
        ],
    );
    assert_eq!(move_settlements.len(), 3);
    assert_not_rejected(&move_settlements[1].disposition, "MoveDirectional");
    assert_maximize_on(
        &move_settlements[2].disposition,
        "win-b",
        "MoveDirectional effect must not clear prior Focus(win-b) cursor",
    );
    assert!(
        reply_move
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-b")
            .is_some_and(|row| row.state.contains(&StateTarget {
                property: StateProperty::Maximized,
                value: true,
                authority: ScopeAuthority::Controlled,
                command_seq: Some(3),
                automatic_clear: false,
            })),
        "trailing implicit maximize must publish win-b Maximized; got {:?}",
        reply_move.windows
    );
    assert_eq!(
        reply_move.focus_request.as_ref().map(|req| req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-a"),
        "post-batch drain_focus_candidates retains MoveDirectional's mover focus winner"
    );
    assert_eq!(
        engine_move.world.focus.logical_focus_cursor,
        Some(WindowId("win-a".to_owned()))
    );
}

/// Failed canonical command focus (`record_command_focus` returning false
/// because the target scope is held) still clears a valid prior
/// `logical_focus_cursor`, so a trailing same-batch implicit command refuses
/// `FocusUnknown` instead of acting on the stale cursor.
#[test]
fn failed_record_command_focus_clears_prior_cursor() {
    let mut engine = engine();
    let mut r1 = observe(
        1,
        vec![
            fact("win-b", "out-a", 0),
            fact("win-n", "out-b", 800),
            fact("win-h", "out-b", 900),
        ],
        "win-b",
    );
    r1.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    engine
        .handle_report_v4_for_test(&r1)
        .expect("admission observes");

    let mut r2 = report(
        2,
        vec![fact("win-b", "out-a", 0), fact("win-n", "out-b", 800)],
        "win-b",
        Some(1),
        Some(focus_cmd("win-b")),
    );
    r2.screens = vec![
        screen("out-a", 0),
        crate::world_report::ScreenReport {
            complete: false,
            ..screen("out-b", 800)
        },
    ];
    r2.held_windows = vec![HeldWindowRow {
        window: WindowId("win-h".to_owned()),
        ordinal: 0,
        output: None,
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    }];
    let toggle = WorldCommand::ToggleMaximize {
        window: crate::directional::WindowSubject::CurrentFocus,
    };
    let (reply, settlements) = run_batched(
        &mut engine,
        &r2,
        &[
            BatchedCommand::new(2, focus_cmd("win-n")),
            BatchedCommand::new(3, toggle),
        ],
    );
    assert_eq!(settlements.len(), 3);
    assert!(
        matches!(
            settlements[2].disposition,
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "failed record_command_focus must clear prior cursor so trailing implicit refuses; got {:?}",
        settlements[2].disposition
    );
    assert_eq!(
        reply.focus_request.as_ref().map(|req| req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-n")
    );
    assert_eq!(engine.world.focus.logical_focus_cursor, None);
    assert_eq!(engine.tx(|tx| tx.execution_subject()), None);
}

fn engine_with_hover() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            maximize: true,
            fullscreen: true,
            native_sticky: true,
            above: true,
            window_suppression: true,
            ..HostCapabilities::default()
        },
        vec![("focusFollowsCursor".to_owned(), RawSettingValue::Bool(true))],
    )
    .expect("valid generation")
}

/// Admit `win-a`, `win-c`, then focus `win-a` and admit `win-b` on 800x560
/// so the tiled tree is `H[V[win-a, win-b], win-c]`.
fn admit_h_vab_c(engine: &mut WorldEngine) -> u64 {
    let wa = fact("win-a", "out-a", 0);
    let wb = fact("win-b", "out-a", 100);
    let wc = fact("win-c", "out-a", 200);
    engine
        .handle_report_v4_for_test(&observe(1, vec![wa.clone()], "win-a"))
        .expect("admit A");
    engine
        .handle_report_v4_for_test(&observe(2, vec![wa.clone(), wc.clone()], "win-a"))
        .expect("admit C");
    engine
        .handle_report_v4_for_test(&observe(3, vec![wa, wb, wc], "win-a"))
        .expect("admit B under A");
    let key = engine.world.layout.domain_keys()[0].clone();
    let tree = engine.world.layout.tree(&key).expect("tree");
    match tree {
        crate::directional::Node::Group { axis, children, .. } => {
            assert_eq!(*axis, crate::directional::Axis::Horizontal);
            assert_eq!(children.len(), 2);
            match (&children[0], &children[1]) {
                (
                    crate::directional::Node::Group {
                        axis: inner_axis,
                        children: inner_children,
                        ..
                    },
                    crate::directional::Node::Leaf { id: c_id },
                ) => {
                    assert_eq!(*inner_axis, crate::directional::Axis::Vertical);
                    assert_eq!(inner_children.len(), 2);
                    let leaf_c = engine
                        .world
                        .layout
                        .leaves(&key)
                        .and_then(|leaves| leaves.get(&WindowId("win-c".to_owned())))
                        .expect("win-c leaf");
                    assert_eq!(c_id, leaf_c);
                }
                other => panic!("expected H[V[A,B],C], got {other:?}"),
            }
        }
        other => panic!("expected root group, got {other:?}"),
    }
    3
}

#[test]
fn perpendicular_descent_both_histories_abc_vs_bac() {
    let all = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            fact("win-c", "out-a", 200),
        ]
    };
    // History A, B, C -> Left from C picks B.
    let mut eng_abc = engine();
    let mut seq = admit_h_vab_c(&mut eng_abc);
    for fg in ["win-a", "win-b", "win-c"] {
        seq += 1;
        let _ = run_batched(&mut eng_abc, &observe(seq, all(), fg), &[]);
    }
    seq += 1;
    let (reply_abc, settlements) = run_batched(
        &mut eng_abc,
        &observe(seq, all(), "win-c"),
        &[BatchedCommand::new(
            1,
            WorldCommand::FocusDirectional {
                window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                    "win-c".to_owned(),
                )),
                direction: crate::directional::Direction::Left,
            },
        )],
    );
    assert_not_rejected(&settlements[0].disposition, "focus left abc");
    assert_eq!(
        reply_abc.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-b"),
        "H[V[A,B],C*] with A,B,C history must descend left to B"
    );

    // Fresh history B, A, C -> Left from C picks A.
    let mut eng_bac = engine();
    let mut seq = admit_h_vab_c(&mut eng_bac);
    for fg in ["win-b", "win-a", "win-c"] {
        seq += 1;
        let _ = run_batched(&mut eng_bac, &observe(seq, all(), fg), &[]);
    }
    seq += 1;
    let (reply_bac, settlements) = run_batched(
        &mut eng_bac,
        &observe(seq, all(), "win-c"),
        &[BatchedCommand::new(
            1,
            WorldCommand::FocusDirectional {
                window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                    "win-c".to_owned(),
                )),
                direction: crate::directional::Direction::Left,
            },
        )],
    );
    assert_not_rejected(&settlements[0].disposition, "focus left bac");
    assert_eq!(
        reply_bac.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-a"),
        "H[V[A,B],C*] with B,A,C history must descend left to A"
    );
}

#[test]
fn perpendicular_descent_no_history_fallback_and_nested() {
    use crate::directional::{Axis, Direction, FocusPlan, Node, NodeId};

    // No-history fallback in pure plan_focus:
    // H[V[A, B], C*] with no history -> Left from C falls back to stable first child A.
    let tree = Node::Group {
        id: NodeId::from("root"),
        axis: Axis::Horizontal,
        shares: vec![1, 1],
        children: vec![
            Node::Group {
                id: NodeId::from("inner"),
                axis: Axis::Vertical,
                shares: vec![1, 1],
                children: vec![
                    Node::Leaf {
                        id: NodeId::from("leaf-a"),
                    },
                    Node::Leaf {
                        id: NodeId::from("leaf-b"),
                    },
                ],
            },
            Node::Leaf {
                id: NodeId::from("leaf-c"),
            },
        ],
    };
    assert_eq!(
        crate::directional::plan_focus(&tree, &NodeId::from("leaf-c"), Direction::Left),
        Some(FocusPlan::Focused {
            leaf: NodeId::from("leaf-a"),
            route: vec![NodeId::from("inner"), NodeId::from("leaf-a")],
        })
    );

    // Nested WorldEngine scenario: H[V[H2[win-a, win-d], win-b], win-c]
    // (win-a is 400x280, so admitting win-d under win-a splits horizontally).
    let mut eng = engine();
    let mut seq = admit_h_vab_c(&mut eng);
    let all_4 = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            fact("win-c", "out-a", 200),
            fact("win-d", "out-a", 300),
        ]
    };
    seq += 1;
    let _ = run_batched(&mut eng, &observe(seq, all_4(), "win-a"), &[]);
    // History: win-b, win-a, win-c -> Left from win-c enters V (perpendicular,
    // picks H2[win-a, win-d] because win-a is more recent than win-b), then
    // H2 is parallel Left so it stays on bordering edge win-d!
    for fg in ["win-b", "win-a", "win-c"] {
        seq += 1;
        let _ = run_batched(&mut eng, &observe(seq, all_4(), fg), &[]);
    }
    seq += 1;
    let (reply, settlements) = run_batched(
        &mut eng,
        &observe(seq, all_4(), "win-c"),
        &[BatchedCommand::new(
            1,
            WorldCommand::FocusDirectional {
                window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                    "win-c".to_owned(),
                )),
                direction: crate::directional::Direction::Left,
            },
        )],
    );
    assert_not_rejected(&settlements[0].disposition, "nested focus left");
    assert_eq!(
        reply.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-d"),
        "perpendicular V picks H2 (MRU win-a), parallel H2 Left stays on bordering edge win-d"
    );

    // Flip MRU inside V to win-b -> Left from win-c now descends to win-b.
    for fg in ["win-a", "win-b", "win-c"] {
        seq += 1;
        let _ = run_batched(&mut eng, &observe(seq, all_4(), fg), &[]);
    }
    seq += 1;
    let (reply_b, settlements_b) = run_batched(
        &mut eng,
        &observe(seq, all_4(), "win-c"),
        &[BatchedCommand::new(
            2,
            WorldCommand::FocusDirectional {
                window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                    "win-c".to_owned(),
                )),
                direction: crate::directional::Direction::Left,
            },
        )],
    );
    assert_not_rejected(&settlements_b[0].disposition, "nested focus left flip");
    assert_eq!(
        reply_b.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-b"),
        "flipping MRU in V to win-b must descend left to win-b"
    );

    // Perpendicular-into-perpendicular in WorldEngine:
    // Admitting win-e under win-b (400x280) splits horizontally to H3[win-b, win-e].
    // Down from win-d (in H2) enters V's next child H3[win-b, win-e] (perpendicular
    // to Down) and selects MRU between win-b and win-e.
    let all_5 = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            fact("win-c", "out-a", 200),
            fact("win-d", "out-a", 300),
            fact("win-e", "out-a", 400),
        ]
    };
    seq += 1;
    let _ = run_batched(&mut eng, &observe(seq, all_5(), "win-b"), &[]);
    // History: win-b then win-e then win-d -> Down from win-d enters H3[win-b, win-e]
    // (perpendicular to Down) and must pick MRU win-e (not first child win-b).
    for fg in ["win-b", "win-e", "win-d"] {
        seq += 1;
        let _ = run_batched(&mut eng, &observe(seq, all_5(), fg), &[]);
    }
    seq += 1;
    let (reply_perp, settlements_perp) = run_batched(
        &mut eng,
        &observe(seq, all_5(), "win-d"),
        &[BatchedCommand::new(
            3,
            WorldCommand::FocusDirectional {
                window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                    "win-d".to_owned(),
                )),
                direction: crate::directional::Direction::Down,
            },
        )],
    );
    assert_not_rejected(
        &settlements_perp[0].disposition,
        "nested perp-into-perp down",
    );
    assert_eq!(
        reply_perp.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-e"),
        "perpendicular-into-perpendicular Down from win-d into H3[win-b, win-e] must pick MRU win-e"
    );
}

#[test]
fn perpendicular_descent_explicit_focus_command_and_rejected_observation() {
    let all = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            fact("win-c", "out-a", 200),
        ]
    };
    let mut eng = engine();
    let mut seq = admit_h_vab_c(&mut eng);
    for fg in ["win-a", "win-b", "win-c"] {
        seq += 1;
        let _ = run_batched(&mut eng, &observe(seq, all(), fg), &[]);
    }

    // Rejected raw observation claiming win-a focused must NOT update history.
    let mut bad = observe(seq + 1, all(), "win-a");
    bad.core_generation = "stale-gen".to_owned();
    assert!(
        eng.handle_report_v4_for_test(&bad).is_err(),
        "stale generation raw observation must reject"
    );

    // Explicit Focus(win-a) followed by Focus(win-c) updates history so Left
    // from win-c now picks win-a.
    seq += 1;
    let (reply, settlements) = run_batched(
        &mut eng,
        &observe(seq, all(), "win-c"),
        &[
            BatchedCommand::new(1, focus_cmd("win-a")),
            BatchedCommand::new(2, focus_cmd("win-c")),
            BatchedCommand::new(
                3,
                WorldCommand::FocusDirectional {
                    window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                        "win-c".to_owned(),
                    )),
                    direction: crate::directional::Direction::Left,
                },
            ),
        ],
    );
    assert_eq!(settlements.len(), 3);
    assert_not_rejected(
        &settlements[2].disposition,
        "focus left after explicit Focus",
    );
    assert_eq!(
        reply.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-a"),
        "explicit Focus(win-a) must update perpendicular descent history"
    );
}

#[test]
fn perpendicular_descent_accepted_hover_focus_updates_history() {
    let all = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            fact("win-c", "out-a", 200),
        ]
    };
    let mut eng = engine_with_hover();
    let mut seq = admit_h_vab_c(&mut eng);
    for fg in ["win-a", "win-b", "win-c"] {
        seq += 1;
        // Present samples over the focused window: the hover report
        // below enters from an observed predecessor, not a gap.
        let mut seeded = observe(seq, all(), fg);
        let x = match fg {
            "win-a" => 10,
            "win-b" => 110,
            _ => 210,
        };
        seeded.cursor = Some((x, 10));
        seeded.cursor_hit = Some(WindowId(fg.to_owned()));
        let _ = run_batched(&mut eng, &seeded, &[]);
    }

    // Hover over win-a while win-c is still focused -> mints FocusFollowsCursor.
    seq += 1;
    let mut hover_report = observe(seq, all(), "win-c");
    hover_report.cursor = Some((10, 10));
    hover_report.cursor_hit = Some(WindowId("win-a".to_owned()));
    let (hover_reply, _) = run_batched(&mut eng, &hover_report, &[]);
    let hover_req = hover_reply.focus_request.expect("hover focus request");
    assert_eq!(
        hover_req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );
    assert_eq!(hover_req.cause, FocusRequestCause::FocusFollowsCursor);
    assert_eq!(
        eng.world.focus.logical_focus_cursor,
        Some(WindowId("win-a".to_owned())),
        "accepted logical hover must advance logical_focus_cursor before host actuation"
    );

    // BEFORE host confirms hover (focused_global is STILL "win-c"), refocus
    // win-c and descend Left -> must already select win-a (not win-b)!
    seq += 1;
    let (pre_confirm_reply, pre_confirm_settlements) = run_batched(
        &mut eng,
        &observe(seq, all(), "win-c"),
        &[
            BatchedCommand::new(1, focus_cmd("win-c")),
            BatchedCommand::new(
                2,
                WorldCommand::FocusDirectional {
                    window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                        "win-c".to_owned(),
                    )),
                    direction: crate::directional::Direction::Left,
                },
            ),
        ],
    );
    assert_eq!(pre_confirm_settlements.len(), 2);
    assert_not_rejected(
        &pre_confirm_settlements[1].disposition,
        "focus left after accepted hover before host confirmation",
    );
    assert_eq!(
        pre_confirm_reply.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-a"),
        "accepted hover focus must update perpendicular descent history BEFORE host confirms hover"
    );
}

#[test]
fn perpendicular_descent_accepted_hover_not_overwritten_by_lagging_foreground() {
    let all_4 = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            fact("win-c", "out-a", 200),
            fact("win-d", "out-a", 300),
        ]
    };
    let mut eng = engine_with_hover();
    let mut seq = admit_h_vab_c(&mut eng);
    // Admit win-d under win-c -> H[V[win-a, win-b], V2[win-c, win-d]].
    seq += 1;
    let _ = run_batched(&mut eng, &observe(seq, all_4(), "win-c"), &[]);
    // History: win-a, win-b, win-d, win-c (win-c is newest in V2, native fg = win-c).
    for fg in ["win-a", "win-b", "win-d", "win-c"] {
        seq += 1;
        // Present samples over the focused window (see above).
        let mut seeded = observe(seq, all_4(), fg);
        let x = match fg {
            "win-a" => 10,
            "win-b" => 110,
            "win-d" => 310,
            _ => 210,
        };
        seeded.cursor = Some((x, 10));
        seeded.cursor_hit = Some(WindowId(fg.to_owned()));
        let _ = run_batched(&mut eng, &seeded, &[]);
    }

    // Hover over win-d while native foreground is still win-c -> mints FocusFollowsCursor.
    seq += 1;
    let mut hover_report = observe(seq, all_4(), "win-c");
    hover_report.cursor = Some((310, 10));
    hover_report.cursor_hit = Some(WindowId("win-d".to_owned()));
    let (hover_reply, _) = run_batched(&mut eng, &hover_report, &[]);
    let hover_req = hover_reply.focus_request.expect("hover focus request");
    assert_eq!(
        hover_req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-d"
    );
    assert_eq!(hover_req.cause, FocusRequestCause::FocusFollowsCursor);

    // Next report STILL carries lagging native focused_global = "win-c" (hover
    // not yet confirmed by host): Focus(win-a) + FocusDirectional(win-a, right)
    // enters V2[win-c, win-d] and must select win-d (not stale lagging win-c).
    seq += 1;
    let (reply, settlements) = run_batched(
        &mut eng,
        &observe(seq, all_4(), "win-c"),
        &[
            BatchedCommand::new(1, focus_cmd("win-a")),
            BatchedCommand::new(
                2,
                WorldCommand::FocusDirectional {
                    window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                        "win-a".to_owned(),
                    )),
                    direction: crate::directional::Direction::Right,
                },
            ),
        ],
    );
    assert_eq!(settlements.len(), 2);
    assert_not_rejected(
        &settlements[1].disposition,
        "focus right after unconfirmed hover",
    );
    assert_eq!(
        reply.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-d"),
        "lagging native foreground must not overwrite accepted hover in perpendicular descent history"
    );
}

#[test]
fn perpendicular_descent_closed_mru_falls_through_to_next_candidate() {
    use crate::directional::{Direction, WorkspaceId};
    use crate::geometry::Rect;
    use crate::seed::EngineWindow;
    use crate::session::{ObservedWindow, OutputDomain};
    use crate::world_layout::WorldLayout;

    // H[V[A, H2[B, D]], C*]: focus A, B, D, C, then close D -> tree collapses
    // to H[V[A, B], C*], MRU in V is B (not first child A).
    let domain = OutputDomain {
        id: OutputId("out-a".to_owned()),
        workspace: WorkspaceId("ws-1".to_owned()),
        bounds: Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 560,
        },
        gap: 0,
        adjacent: std::collections::BTreeMap::new(),
    };
    let key = domain.key();
    let mut layout = WorldLayout::new();
    let make_engine_obs = |wins: &[&str]| -> Vec<EngineWindow> {
        wins.iter()
            .enumerate()
            .map(|(i, id)| EngineWindow {
                window: WindowId((*id).to_owned()),
                output: key.output.clone(),
                workspace: key.workspace.clone(),
                rect: Rect {
                    x: (i as i32) * 100,
                    y: 0,
                    w: 100,
                    h: 560,
                },
                floating: false,
                fit_excluded: false,
                fullscreen: false,
                maximized: false,
                sticky: false,
                fixed_auto: false,
                fixed_suppress: false,
                hints: crate::size_hints::WindowSizeHints::none(),
            })
            .collect()
    };
    let make_obs = |wins: &[&str]| -> Vec<ObservedWindow> {
        wins.iter()
            .map(|id| ObservedWindow {
                window: WindowId((*id).to_owned()),
                output: key.output.clone(),
                workspace: key.workspace.clone(),
                floating: false,
                fullscreen: false,
                maximized: false,
                sticky: false,
                fixed_auto: false,
                fixed_suppress: false,
                hints: crate::size_hints::WindowSizeHints::none(),
            })
            .collect()
    };
    layout
        .reconcile_fresh(
            &domain,
            0,
            &WindowId("win-a".to_owned()),
            &make_engine_obs(&["win-a", "win-c"]),
        )
        .unwrap();
    layout
        .converge_domain(
            &key,
            &make_obs(&["win-a", "win-b", "win-c"]),
            Some(&WindowId("win-b".to_owned())),
            &std::collections::BTreeSet::new(),
        )
        .unwrap();
    layout
        .converge_domain(
            &key,
            &make_obs(&["win-a", "win-b", "win-c", "win-d"]),
            Some(&WindowId("win-d".to_owned())),
            &std::collections::BTreeSet::new(),
        )
        .unwrap();
    for w in ["win-a", "win-b", "win-d", "win-c"] {
        assert!(layout.remember_focus(&key, &WindowId(w.to_owned())));
    }
    let obs_after_close = make_obs(&["win-a", "win-b", "win-c"]);
    layout
        .converge_domain(
            &key,
            &obs_after_close,
            Some(&WindowId("win-c".to_owned())),
            &std::collections::BTreeSet::new(),
        )
        .unwrap();
    let outcome = layout
        .local_focus(
            &key,
            &WindowId("win-c".to_owned()),
            Direction::Left,
            &WindowId("win-c".to_owned()),
            &obs_after_close,
        )
        .expect("local_focus");
    let b_leaf = layout
        .bindings(&key)
        .find(|(w, _)| w.0 == "win-b")
        .unwrap()
        .1
        .clone();
    assert_eq!(
        outcome.to_leaf, b_leaf,
        "closed MRU D must fall through to next MRU candidate B, not first child A"
    );

    // WorldEngine closed/floated/moved MRU pruning at selection:
    // H[V[win-a, H2[win-b, win-d]], win-c]
    let all_4 = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            fact("win-c", "out-a", 200),
            fact("win-d", "out-a", 300),
        ]
    };
    let mut eng = engine();
    let mut seq = admit_h_vab_c(&mut eng);
    // Focus win-b before admitting win-d so H2[win-b, win-d] is under V's 2nd child.
    seq += 1;
    let _ = run_batched(
        &mut eng,
        &observe(
            seq,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "win-b",
        ),
        &[],
    );
    seq += 1;
    let _ = run_batched(&mut eng, &observe(seq, all_4(), "win-d"), &[]);
    // Float win-d -> pruned from tiled history, Left from win-c falls through to win-b (not win-a).
    for fg in ["win-a", "win-b", "win-d", "win-c"] {
        seq += 1;
        let _ = run_batched(&mut eng, &observe(seq, all_4(), fg), &[]);
    }
    seq += 1;
    let (float_reply, float_settlements) = run_batched(
        &mut eng,
        &observe(seq, all_4(), "win-c"),
        &[
            BatchedCommand::new(
                1,
                WorldCommand::Operation(crate::boundary::CoreCommand::ToggleFloat {
                    window: crate::directional::WindowSubject::Window(
                        crate::directional::WindowId("win-d".to_owned()),
                    ),
                    float_rect: None,
                }),
            ),
            BatchedCommand::new(
                2,
                WorldCommand::FocusDirectional {
                    window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                        "win-c".to_owned(),
                    )),
                    direction: crate::directional::Direction::Left,
                },
            ),
        ],
    );
    assert_not_rejected(
        &float_settlements[1].disposition,
        "focus left after float MRU",
    );
    assert_eq!(
        float_reply.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-b"),
        "floated MRU win-d must be pruned so Left falls through to next MRU win-b"
    );

    // Send win-b to out-b (left of out-a) -> moved MRU win-b is pruned and Left
    // from win-c falls through to win-a.
    seq += 1;
    let mut two_out = observe(
        seq,
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            fact("win-c", "out-a", 200),
            fact("win-d", "out-a", 300),
            fact("win-e", "out-b", -800),
        ],
        "win-c",
    );
    two_out.screens = vec![screen("out-a", 0), screen("out-b", -800)];
    two_out.cursor = Some((-700, 200));
    let _ = run_batched(&mut eng, &two_out, &[]);
    seq += 1;
    let mut send_rep = observe(
        seq,
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            fact("win-c", "out-a", 200),
            fact("win-d", "out-a", 300),
            fact("win-e", "out-b", -800),
        ],
        "win-b",
    );
    send_rep.screens = vec![screen("out-a", 0), screen("out-b", -800)];
    let (_, send_settlements) = run_batched(
        &mut eng,
        &send_rep,
        &[BatchedCommand::new(
            3,
            WorldCommand::SendDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
                direction: crate::directional::Direction::Left,
                follow: false,
            },
        )],
    );
    assert_not_rejected(&send_settlements[0].disposition, "send win-b to out-b");
    seq += 1;
    let mut after_send = observe(
        seq,
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-b", -700),
            fact("win-c", "out-a", 200),
            fact("win-d", "out-a", 300),
            fact("win-e", "out-b", -800),
        ],
        "win-c",
    );
    after_send.screens = vec![screen("out-a", 0), screen("out-b", -800)];
    let (move_reply, move_settlements) = run_batched(
        &mut eng,
        &after_send,
        &[BatchedCommand::new(
            4,
            WorldCommand::FocusDirectional {
                window: crate::world_report::FocusDirectionalSubject::Window(WindowId(
                    "win-c".to_owned(),
                )),
                direction: crate::directional::Direction::Left,
            },
        )],
    );
    assert_not_rejected(
        &move_settlements[0].disposition,
        "focus left after moved MRU",
    );
    assert_eq!(
        move_reply.focus_request.as_ref().map(|r| r
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-a"),
        "moved MRU win-b must be pruned so Left falls through to remaining MRU win-a"
    );
}

#[test]
fn perpendicular_descent_leaves_move_and_send_unchanged() {
    let all = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            fact("win-c", "out-a", 200),
        ]
    };
    let run_move = |order: [&str; 3]| {
        let mut eng = engine();
        let mut seq = admit_h_vab_c(&mut eng);
        for fg in order {
            seq += 1;
            let _ = run_batched(&mut eng, &observe(seq, all(), fg), &[]);
        }
        seq += 1;
        let (reply, settlements) = run_batched(
            &mut eng,
            &observe(seq, all(), "win-c"),
            &[BatchedCommand::new(
                1,
                WorldCommand::MoveDirectional {
                    window: crate::directional::WindowSubject::Window(WindowId("win-c".to_owned())),
                    direction: crate::directional::Direction::Left,
                    same_axis: SameAxisMove::GroupWithNeighbor,
                },
            )],
        );
        assert_not_rejected(&settlements[0].disposition, "move left");
        reply
            .windows
            .iter()
            .map(|w| (w.lifetime.0.clone(), w.allocation))
            .collect::<Vec<_>>()
    };

    assert_eq!(
        run_move(["win-a", "win-b", "win-c"]),
        run_move(["win-b", "win-a", "win-c"]),
        "MoveDirectional(GroupWithNeighbor) must be completely unaffected by perpendicular focus history"
    );

    let run_move_swap = |order: [&str; 3]| {
        let mut eng = engine();
        let mut seq = admit_h_vab_c(&mut eng);
        for fg in order {
            seq += 1;
            let _ = run_batched(&mut eng, &observe(seq, all(), fg), &[]);
        }
        seq += 1;
        let (reply, settlements) = run_batched(
            &mut eng,
            &observe(seq, all(), "win-c"),
            &[BatchedCommand::new(
                1,
                WorldCommand::MoveDirectional {
                    window: crate::directional::WindowSubject::Window(WindowId("win-c".to_owned())),
                    direction: crate::directional::Direction::Left,
                    same_axis: SameAxisMove::SwapWithNeighbor,
                },
            )],
        );
        assert_not_rejected(&settlements[0].disposition, "move swap left");
        (
            reply
                .windows
                .iter()
                .map(|w| (w.lifetime.0.clone(), w.allocation))
                .collect::<Vec<_>>(),
            reply.focus_request.map(|r| r.target),
        )
    };
    assert_eq!(
        run_move_swap(["win-a", "win-b", "win-c"]),
        run_move_swap(["win-b", "win-a", "win-c"]),
        "MoveDirectional(SwapWithNeighbor) must be completely unaffected by perpendicular focus history"
    );

    let run_send = |order: [&str; 3]| {
        let mut eng = engine();
        let mut seq = admit_h_vab_c(&mut eng);
        let mut four = all();
        four.push(fact("win-d", "out-b", 800));
        let mut rep = observe(seq + 1, four.clone(), "win-c");
        rep.screens = vec![screen("out-a", 0), screen("out-b", 800)];
        rep.cursor = Some((900, 200));
        let _ = run_batched(&mut eng, &rep, &[]);
        seq += 1;
        for fg in order {
            seq += 1;
            let mut r = observe(seq, four.clone(), fg);
            r.screens = vec![screen("out-a", 0), screen("out-b", 800)];
            let _ = run_batched(&mut eng, &r, &[]);
        }
        seq += 1;
        let mut send_rep = observe(seq, four, "win-d");
        send_rep.screens = vec![screen("out-a", 0), screen("out-b", 800)];
        let (reply, settlements) = run_batched(
            &mut eng,
            &send_rep,
            &[BatchedCommand::new(
                1,
                WorldCommand::SendDirectional {
                    window: crate::directional::WindowSubject::Window(WindowId("win-d".to_owned())),
                    direction: crate::directional::Direction::Left,
                    follow: false,
                },
            )],
        );
        assert_not_rejected(&settlements[0].disposition, "send left");
        reply
            .windows
            .iter()
            .map(|w| (w.lifetime.0.clone(), w.allocation))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        run_send(["win-a", "win-b", "win-c"]),
        run_send(["win-b", "win-a", "win-c"]),
        "SendRelative anchoring must be completely unaffected by perpendicular focus history"
    );
}

#[test]
fn detached_cursor_guard_is_output_scoped_and_uses_fresh_foreground() {
    use crate::world_report::{NativeObservation, NativeOccupancy, NativeWorkspaceFact, ViewRef};

    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            native_sticky: true,
            maximize: true,
            fullscreen: true,
            above: true,
            window_suppression: true,
            detached_fullscreen_view: true,
            ..HostCapabilities::default()
        },
        Vec::new(),
    )
    .expect("valid host capability");
    let a = OutputId("out-a".into());
    let b = OutputId("out-b".into());
    for (output, id) in [(&a, "desktop-a"), (&b, "desktop-b")] {
        engine
            .world
            .workspace
            .mapping
            .insert(output.0.clone(), vec![id.to_owned()]);
        engine
            .world
            .workspace
            .views
            .insert(output.0.clone(), id.to_owned());
        engine
            .world
            .settlement
            .native_map
            .insert((output.0.clone(), id.to_owned()), id.to_owned());
    }
    for (window, output, id) in [("win-a", &a, "desktop-a"), ("win-b", &b, "desktop-b")] {
        engine.world.workspace.members.insert(
            WindowId(window.to_owned()),
            crate::world_members::MemberState {
                home: crate::session::DomainKey {
                    output: output.clone(),
                    workspace: crate::directional::WorkspaceId(id.to_owned()),
                },
                floating: false,
                minimized: false,
                geometry: None,
            },
        );
    }
    let native = |output: &OutputId, id: &str| NativeObservation {
        output: output.clone(),
        native_order: vec![id.into()],
        current_native: Some(id.into()),
        occupancy: vec![NativeOccupancy {
            native: id.into(),
            count: None,
        }],
        current_known: true,
        detached_current: None,
    };
    let mut a_fact = WindowFact {
        native_workspace: NativeWorkspaceFact::Value("desktop-a".into()),
        ..fact("win-a", "out-a", 0)
    };
    a_fact.visibility.visible = Some(true);
    let mut b_fact = WindowFact {
        native_workspace: NativeWorkspaceFact::Value("desktop-b".into()),
        ..fact("win-b", "out-b", 800)
    };
    b_fact.visibility.visible = Some(true);
    let capture = |seq, focused: &str| {
        let mut report = observe(seq, vec![a_fact.clone(), b_fact.clone()], focused);
        report.screens.push(screen("out-b", 800));
        report.native = vec![native(&a, "desktop-a"), native(&b, "desktop-b")];
        report
    };
    let accepted = crate::world_v4_support_tests::accepted;
    accepted(&mut engine, &capture(1, "win-a"));
    accepted(&mut engine, &capture(2, "win-a"));
    engine.tx(|tx| {
        assert_eq!(tx.execution_subject(), Some(a_fact.window.clone()));
        tx.replace_detached_cursor_guards(std::slice::from_ref(&a), true);
        tx.refresh_detached_cursor_guards(true);
        assert_eq!(
            tx.execution_subject(),
            None,
            "grant capture cannot seed the cursor"
        );
    });

    accepted(&mut engine, &capture(3, "win-b"));
    engine.tx(|tx| {
        assert_eq!(tx.execution_subject(), Some(b_fact.window.clone()));
        assert!(tx.world.focus.detached_cursor_guards.contains_key(&a));
        tx.replace_detached_cursor_guards(std::slice::from_ref(&b), true);
        tx.note_detached_cursor_refusal(
            &b,
            &ViewRef::Native {
                output: b.clone(),
                workspace: crate::ids::NativeWorkspaceId::parse("desktop-b").unwrap(),
            },
        );
    });
    let mut gap = capture(4, "");
    gap.foreground_known = true;
    gap.native[1].current_known = false;
    gap.native[1].current_native = None;
    accepted(&mut engine, &gap);
    engine.tx(|tx| {
        assert!(tx.world.focus.detached_cursor_guards.contains_key(&a));
        assert!(tx.world.focus.detached_cursor_guards.contains_key(&b));
        assert_eq!(tx.execution_subject(), None);
    });

    let mut empty = capture(5, "");
    empty.foreground_known = true;
    accepted(&mut engine, &empty);
    engine.tx(|tx| {
        assert!(tx.world.focus.detached_cursor_guards.contains_key(&a));
        assert!(!tx.world.focus.detached_cursor_guards.contains_key(&b));
        assert_eq!(tx.execution_subject(), None);
    });
    accepted(&mut engine, &capture(6, "win-a"));
    engine.tx(|tx| {
        assert!(!tx.world.focus.detached_cursor_guards.contains_key(&a));
        assert_eq!(tx.execution_subject(), Some(a_fact.window));
    });
}

fn f3_abc() -> Vec<WindowFact> {
    vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
    ]
}

fn f3_float_fact(window: &str, x: i32) -> WindowFact {
    let mut fact = fact(window, "out-a", x);
    fact.visibility.visible = Some(false);
    fact.visibility.suppression_owned = Some(true);
    fact.suppression_available = Some(true);
    fact
}

fn f3_all(_focused: &str) -> Vec<WindowFact> {
    let mut windows = f3_abc();
    windows.push(f3_float_fact("win-f", 300));
    windows.push(f3_float_fact("win-f2", 400));
    windows
}

/// Three workspaces on out-a: shown `a_ws` holds win-a (tiled),
/// `f_ws` floats holding win-f/win-f2, `b_ws` is tiled holding
/// win-b/win-c with focus order a, c, b (win-c survives win-b).
fn f3_setup() -> (WorldEngine, String, String) {
    fn select(workspace: &str) -> WorldCommand {
        WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
        }
    }
    let ring_of = |reply: &WorldReplyV4| -> Vec<String> {
        reply
            .workspaces
            .iter()
            .filter(|row| row.output.0 == "out-a")
            .map(|row| row.id.clone())
            .collect()
    };
    let mut engine = engine();
    let boot = engine
        .handle_report_v4_for_test(&observe(1, vec![fact("win-a", "out-a", 0)], "win-a"))
        .expect("admission observes");
    let ring = ring_of(&boot);
    let a_ws = boot
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("logical view");
    let f_ws = ring
        .iter()
        .find(|id| *id != &a_ws)
        .expect("second workspace")
        .clone();
    let (reply, settlements) = run_batched(
        &mut engine,
        &report(
            2,
            vec![fact("win-a", "out-a", 0)],
            "win-a",
            Some(10),
            Some(select(&f_ws)),
        ),
        &[],
    );
    assert_not_rejected(&settlements[0].disposition, "setup select floating-to-be");
    let _ = &reply;
    let (reply3, _) = run_batched(
        &mut engine,
        &observe(
            3,
            vec![
                fact("win-a", "out-a", 0),
                f3_float_fact("win-f", 300),
                f3_float_fact("win-f2", 400),
            ],
            "win-f",
        ),
        &[],
    );
    let ring2 = ring_of(&reply3);
    let b_ws = ring2
        .iter()
        .find(|id| *id != &a_ws && *id != &f_ws)
        .expect("third workspace minted as trailing spare")
        .clone();
    let (_, settlements) = run_batched(
        &mut engine,
        &report(
            4,
            vec![
                fact("win-a", "out-a", 0),
                f3_float_fact("win-f", 300),
                f3_float_fact("win-f2", 400),
            ],
            "win-a",
            Some(11),
            Some(select(&b_ws)),
        ),
        &[],
    );
    assert_not_rejected(&settlements[0].disposition, "setup select b workspace");
    run_batched(&mut engine, &observe(5, f3_all("win-b"), "win-b"), &[]);
    let (_, settlements) = run_batched(
        &mut engine,
        &report(6, f3_all("win-a"), "win-a", Some(12), Some(select(&a_ws))),
        &[],
    );
    assert_not_rejected(&settlements[0].disposition, "setup select back");
    let (_, settlements) = run_batched(
        &mut engine,
        &report(
            7,
            f3_all("win-a"),
            "win-a",
            Some(13),
            Some(WorldCommand::SetWorkspaceTiling {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(f_ws.clone()),
                tiled: false,
            }),
        ),
        &[],
    );
    assert_not_rejected(disposition_of(&settlements, 13), "setup float f workspace");
    run_batched(&mut engine, &observe(8, f3_all("win-a"), "win-a"), &[]);
    run_batched(&mut engine, &observe(9, f3_all("win-c"), "win-c"), &[]);
    run_batched(&mut engine, &observe(10, f3_all("win-b"), "win-b"), &[]);
    (engine, a_ws, b_ws)
}

/// Finding 3: a batch that already issued a focus for a floating
/// window (cursor empty) followed by a stay-send of the observed
/// focused tiled window must promote the picked survivor to the
/// cursor, so a later implicit command in the same batch acts on it
/// instead of refusing focus-unknown.
#[test]
fn batched_focus_stay_send_promotes_survivor_when_cursor_empty() {
    let (mut engine, a_ws, _b_ws) = f3_setup();
    let send_b_away = WorldCommand::Send {
        window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: crate::directional::WorkspaceId(a_ws),
        follow: false,
    };
    let (_, settlements) = run_batched(
        &mut engine,
        &report(
            11,
            f3_all("win-b"),
            "win-b",
            Some(20),
            Some(focus_cmd("win-f")),
        ),
        &[
            BatchedCommand::new(21, send_b_away),
            BatchedCommand::new(22, toggle_max_current()),
        ],
    );
    assert_not_rejected(disposition_of(&settlements, 20), "batch focus floating F");
    assert_not_rejected(disposition_of(&settlements, 21), "stay-send B");
    match disposition_of(&settlements, 22) {
        CommandDisposition::Executed(Some(CommandResult::Maximize { window, .. }))
            if window.0 == "win-a" || window.0 == "win-c" => {}
        other => {
            panic!(
                "implicit after batch-focus stay-send must act on a source survivor; got {other:?}"
            )
        }
    }
}

/// Finding 3 guard: a background stay-send of an unfocused floating
/// window (no survivor focus picked) must not move the cursor; the
/// implicit command still refuses focus-unknown while empty.
#[test]
fn batched_background_stay_send_does_not_promote_cursor_when_empty() {
    let (mut engine, a_ws, _b_ws) = f3_setup();
    let send_f2 = WorldCommand::Send {
        window: crate::directional::WindowSubject::Window(WindowId("win-f2".to_owned())),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: crate::directional::WorkspaceId(a_ws),
        follow: false,
    };
    let (_, settlements) = run_batched(
        &mut engine,
        &report(
            11,
            f3_all("win-b"),
            "win-b",
            Some(20),
            Some(focus_cmd("win-f")),
        ),
        &[
            BatchedCommand::new(21, send_f2),
            BatchedCommand::new(22, toggle_max_current()),
        ],
    );
    assert_not_rejected(disposition_of(&settlements, 20), "batch focus floating F");
    assert_not_rejected(disposition_of(&settlements, 21), "background stay-send F2");
    assert!(
        matches!(
            disposition_of(&settlements, 22),
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "implicit with empty cursor after background send must refuse focus-unknown; got {:?}",
        disposition_of(&settlements, 22)
    );
    assert!(
        engine.world.focus.logical_focus_cursor.is_none(),
        "background send must not move the cursor"
    );
}

/// Finding 3 guard: with no known focus at all, an implicit command
/// still refuses focus-unknown.
#[test]
fn implicit_command_refuses_when_focus_genuinely_unknown() {
    let mut engine = engine();
    let (_, settlements) = run_batched(
        &mut engine,
        &report(1, windows(), "", Some(10), Some(toggle_max_current())),
        &[],
    );
    assert!(
        matches!(
            disposition_of(&settlements, 10),
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "implicit with unknown focus must refuse focus-unknown; got {:?}",
        disposition_of(&settlements, 10)
    );
}

fn batch_empty_engine(focus_follows: bool, warp: bool, clear_focus: bool) -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            maximize: true,
            fullscreen: true,
            native_sticky: true,
            above: true,
            window_suppression: true,
            warp,
            clear_focus,
            ..HostCapabilities::default()
        },
        vec![
            (
                "focusFollowsCursor".to_owned(),
                RawSettingValue::Bool(focus_follows),
            ),
            ("cursorWarp".to_owned(), RawSettingValue::Bool(warp)),
        ],
    )
    .expect("valid generation")
}

fn batch_empty_windows() -> Vec<WindowFact> {
    vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)]
}

fn two_screen_report(
    seq: u64,
    focused: &str,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
) -> WorldReportV4 {
    let mut report = report(seq, batch_empty_windows(), focused, command_seq, command);
    report.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    report
}

/// Boot win-a on out-a and win-b on out-b with the cursor resting on
/// win-a, returning the engine plus out-a's ring and shown workspace.
fn batch_empty_boot(
    focus_follows: bool,
    warp: bool,
    clear_focus: bool,
) -> (WorldEngine, Vec<String>, String) {
    let mut engine = batch_empty_engine(focus_follows, warp, clear_focus);
    let mut boot = two_screen_report(1, "win-a", None, None);
    boot.cursor = Some((10, 10));
    boot.cursor_hit = Some(WindowId("win-a".to_owned()));
    let (reply, _) = run_batched(&mut engine, &boot, &[]);
    let ring_a: Vec<String> = reply
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let shown_a = reply
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("out-a logical view");
    assert!(ring_a.len() >= 2, "ring_a needs a spare: {ring_a:?}");
    (engine, ring_a, shown_a)
}

fn numbered_select(output: &str, ring: &[String], workspace: &str) -> WorldCommand {
    WorldCommand::SelectNumbered {
        output: Some(OutputId(output.to_owned())),
        index: (ring
            .iter()
            .position(|id| id == workspace)
            .expect("workspace in ring")
            + 1) as u8,
    }
}

fn relative_select(output: &str, ring: &[String], from: &str, to: &str) -> WorldCommand {
    let pos = |workspace: &str| {
        ring.iter()
            .position(|id| id == workspace)
            .expect("workspace in ring")
    };
    WorldCommand::SelectRelative {
        output: Some(OutputId(output.to_owned())),
        delta: ((pos(to) + ring.len() - pos(from)) % ring.len()) as i32,
    }
}

fn refused_send_unknown() -> WorldCommand {
    WorldCommand::Send {
        window: crate::directional::WindowSubject::Window(WindowId("win-zzz".to_owned())),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: crate::directional::WorkspaceId("ws-1".to_owned()),
        follow: false,
    }
}

/// B: a keyboard switch or click to an empty workspace supersedes the
/// retained pending focus and its warp from an earlier report. The reply
/// carries neither a focus request nor a warp (no clear-focus instruction
/// is invented), and a trailing implicit window command refuses
/// focus-unknown instead of acting on the superseded target.
fn batch_empty_selection_supersedes_pending_warp_impl(click: bool) {
    let (mut engine, ring_a, shown_a) = batch_empty_boot(false, true, false);
    let empty_a = ring_a
        .iter()
        .find(|id| **id != shown_a)
        .expect("empty spare on out-a")
        .clone();
    // Earlier report: explicit cross-output focus on win-b mints the
    // retained pending request and its warp.
    let mut focus_report = two_screen_report(2, "win-a", Some(11), Some(focus_cmd("win-b")));
    focus_report.cursor = Some((10, 10));
    focus_report.cursor_hit = Some(WindowId("win-a".to_owned()));
    focus_report.pointer_activity = Some(4);
    let (minted, _) = run_batched(&mut engine, &focus_report, &[]);
    assert_eq!(
        minted.focus_request.as_ref().map(|req| req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-b"),
        "setup: pending focus on win-b"
    );
    assert!(
        minted.warp_request.is_some(),
        "setup: warp retained for win-b: {minted:?}"
    );
    assert!(
        engine.world.focus.pending_focus.is_some(),
        "setup: pending slot"
    );
    assert!(
        engine.world.focus.pending_warp.is_some(),
        "setup: warp slot"
    );
    // Same batch: relative switch of out-a to its empty spare, then an
    // implicit window command. Native foreground still names win-a and
    // the pointer baseline is unchanged, so absent the empty-selection
    // decision the old pending/warp would republish and the implicit
    // command would act on win-b.
    let mut batch = two_screen_report(
        3,
        "win-a",
        Some(20),
        Some(if click {
            click_select("out-a", &empty_a)
        } else {
            relative_select("out-a", &ring_a, &shown_a, &empty_a)
        }),
    );
    batch.cursor = Some((10, 10));
    batch.cursor_hit = Some(WindowId("win-a".to_owned()));
    batch.pointer_activity = Some(4);
    let (reply, settlements) = run_batched(
        &mut engine,
        &batch,
        &[BatchedCommand::new(21, toggle_max_current())],
    );
    assert_not_rejected(disposition_of(&settlements, 20), "empty select");
    assert!(
        reply.focus_request.is_none(),
        "empty selection supersedes earlier pending focus; got {:?}",
        reply.focus_request
    );
    assert!(
        reply.warp_request.is_none(),
        "empty selection supersedes earlier warp; got {:?}",
        reply.warp_request
    );
    assert!(
        matches!(
            disposition_of(&settlements, 21),
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "trailing implicit after empty selection must refuse focus-unknown; got {:?}",
        disposition_of(&settlements, 21)
    );
    assert!(
        engine.world.focus.pending_focus.is_none(),
        "pending slot superseded, not merely unpublished"
    );
    assert!(
        engine.world.focus.pending_warp.is_none(),
        "warp slot superseded, not merely unpublished"
    );
    assert!(
        engine.world.focus.logical_focus_cursor.is_none(),
        "logical cursor names nothing after the empty selection"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a").cloned(),
        Some(empty_a),
        "the empty switch itself stands"
    );
}

#[test]
fn batch_empty_keyboard_selection_supersedes_pending_warp_and_refuses_trailing_implicit() {
    batch_empty_selection_supersedes_pending_warp_impl(false);
}

#[test]
fn batch_empty_click_selection_changed_supersedes_pending_warp_and_refuses_trailing_implicit() {
    batch_empty_selection_supersedes_pending_warp_impl(true);
}

/// B: an explicit focus earlier in the same batch is superseded by a
/// later keyboard switch or click to an empty workspace in that batch.
fn batch_empty_selection_supersedes_same_batch_focus_impl(click: bool) {
    let (mut engine, ring_a, shown_a) = batch_empty_boot(false, false, false);
    let empty_a = ring_a
        .iter()
        .find(|id| **id != shown_a)
        .expect("empty spare on out-a")
        .clone();
    let mut batch = two_screen_report(2, "win-a", Some(20), Some(focus_cmd("win-b")));
    batch.cursor = Some((10, 10));
    let (reply, settlements) = run_batched(
        &mut engine,
        &batch,
        &[
            BatchedCommand::new(
                21,
                if click {
                    click_select("out-a", &empty_a)
                } else {
                    numbered_select("out-a", &ring_a, &empty_a)
                },
            ),
            BatchedCommand::new(22, toggle_max_current()),
        ],
    );
    assert_not_rejected(disposition_of(&settlements, 20), "same-batch focus B");
    assert_not_rejected(disposition_of(&settlements, 21), "empty select");
    assert!(
        reply.focus_request.is_none(),
        "later empty selection supersedes the same-batch focus effect; got {:?}",
        reply.focus_request
    );
    assert!(
        matches!(
            disposition_of(&settlements, 22),
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "trailing implicit after empty selection must refuse focus-unknown; got {:?}",
        disposition_of(&settlements, 22)
    );
}

#[test]
fn batch_empty_keyboard_selection_supersedes_same_batch_focus() {
    batch_empty_selection_supersedes_same_batch_focus_impl(false);
}

#[test]
fn batch_empty_click_selection_supersedes_same_batch_focus() {
    batch_empty_selection_supersedes_same_batch_focus_impl(true);
}

/// B: a refused intervening command runs the automated focus-follows
/// pass; the empty-selection decision blocks it. The batch report is a
/// genuine cursor entry into win-b (moved, previous hit win-a), proven
/// live by the control arm where the refused command alone mints the
/// hover focus on win-b.
fn batch_empty_selection_blocks_refused_hover_pass_impl(click: bool) {
    fn run_arm(empty_first: bool, click: bool) -> (Option<String>, Vec<BatchDisposition>) {
        let (mut engine, ring_a, shown_a) = batch_empty_boot(true, false, false);
        let empty_a = ring_a
            .iter()
            .find(|id| **id != shown_a)
            .expect("empty spare on out-a")
            .clone();
        let mut batch = two_screen_report(
            2,
            "win-a",
            Some(20),
            Some(if empty_first && click {
                click_select("out-a", &empty_a)
            } else if empty_first {
                relative_select("out-a", &ring_a, &shown_a, &empty_a)
            } else {
                refused_send_unknown()
            }),
        );
        batch.cursor = Some((810, 10));
        batch.cursor_hit = Some(WindowId("win-b".to_owned()));
        let mut queued = Vec::new();
        if empty_first {
            queued.push(BatchedCommand::new(21, refused_send_unknown()));
            queued.push(BatchedCommand::new(22, toggle_max_current()));
        }
        let (reply, settlements) = run_batched(&mut engine, &batch, &queued);
        (
            reply.focus_request.map(|req| {
                req.target
                    .window_id()
                    .expect("window focus target")
                    .0
                    .clone()
            }),
            settlements,
        )
    }
    let (control, control_settlements) = run_arm(false, click);
    assert!(
        matches!(
            disposition_of(&control_settlements, 20),
            CommandDisposition::Refused(_)
        ),
        "control: intervening move refuses; got {:?}",
        disposition_of(&control_settlements, 20)
    );
    assert_eq!(
        control,
        Some("win-b".to_owned()),
        "control: genuine cursor entry mints hover focus at the refused pass"
    );
    let (treatment, settlements) = run_arm(true, click);
    assert_not_rejected(disposition_of(&settlements, 20), "empty select");
    assert!(
        matches!(
            disposition_of(&settlements, 21),
            CommandDisposition::Refused(_)
        ),
        "intervening move refuses; got {:?}",
        disposition_of(&settlements, 21)
    );
    assert_eq!(
        treatment, None,
        "empty selection blocks the refused command's hover pass"
    );
    assert!(
        matches!(
            disposition_of(&settlements, 22),
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "trailing implicit must refuse, not act on the hover target; got {:?}",
        disposition_of(&settlements, 22)
    );
}

#[test]
fn batch_empty_keyboard_selection_blocks_refused_hover_pass() {
    batch_empty_selection_blocks_refused_hover_pass_impl(false);
}

#[test]
fn batch_empty_click_selection_blocks_refused_hover_pass() {
    batch_empty_selection_blocks_refused_hover_pass_impl(true);
}

/// B protection: later explicit commands win over the empty-selection
/// decision in the same batch - an explicit-by-ID window command acts
/// on its named window while the cursor is empty, and a later explicit
/// focus by ID re-owns the subject for trailing implicit commands.
fn batch_empty_selection_later_explicit_focus_and_by_id_win_impl(click: bool) {
    let (mut engine, ring_a, shown_a) = batch_empty_boot(false, false, false);
    let empty_a = ring_a
        .iter()
        .find(|id| **id != shown_a)
        .expect("empty spare on out-a")
        .clone();
    let mut batch = two_screen_report(
        2,
        "win-a",
        Some(20),
        Some(if click {
            click_select("out-a", &empty_a)
        } else {
            relative_select("out-a", &ring_a, &shown_a, &empty_a)
        }),
    );
    batch.cursor = Some((10, 10));
    let explicit_max_a = WorldCommand::ToggleMaximize {
        window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
    };
    let (reply, settlements) = run_batched(
        &mut engine,
        &batch,
        &[
            BatchedCommand::new(21, explicit_max_a),
            BatchedCommand::new(22, focus_cmd("win-b")),
            BatchedCommand::new(23, toggle_max_current()),
        ],
    );
    assert_not_rejected(disposition_of(&settlements, 20), "empty select");
    assert_maximize_on(
        disposition_of(&settlements, 21),
        "win-a",
        "explicit-by-ID maximize after empty selection",
    );
    assert_not_rejected(disposition_of(&settlements, 22), "later explicit focus B");
    assert_maximize_on(
        disposition_of(&settlements, 23),
        "win-b",
        "implicit after later explicit focus acts on the explicit target",
    );
    assert_eq!(
        reply.focus_request.as_ref().map(|req| req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-b"),
        "later explicit focus wins the retained request"
    );
    assert_eq!(
        reply.focus_request.as_ref().and_then(|req| req.cmd_seq),
        Some(22),
        "retained request is the later explicit focus"
    );
}

#[test]
fn batch_empty_keyboard_selection_later_explicit_focus_and_by_id_win() {
    batch_empty_selection_later_explicit_focus_and_by_id_win_impl(false);
}

#[test]
fn batch_empty_click_selection_later_explicit_focus_and_by_id_win() {
    batch_empty_selection_later_explicit_focus_and_by_id_win_impl(true);
}

/// B boundary: the empty-selection decision is batch-local. In the
/// next report the user clicks the old window, which the host still
/// reports natively focused (no clear-focus was ever issued): the
/// boundary admits that foreground evidence, so the click is not
/// ignored and an implicit command acts on the old window - neither
/// the superseded pending target nor a persisting empty block.
#[test]
fn batch_empty_keyboard_selection_boundary_allows_next_report_foreground_click() {
    let (mut engine, ring_a, shown_a) = batch_empty_boot(false, true, false);
    let empty_a = ring_a
        .iter()
        .find(|id| **id != shown_a)
        .expect("empty spare on out-a")
        .clone();
    let mut focus_report = two_screen_report(2, "win-a", Some(11), Some(focus_cmd("win-b")));
    focus_report.cursor = Some((10, 10));
    focus_report.cursor_hit = Some(WindowId("win-a".to_owned()));
    focus_report.pointer_activity = Some(4);
    let (minted, _) = run_batched(&mut engine, &focus_report, &[]);
    assert!(minted.focus_request.is_some(), "setup: pending win-b");
    assert!(minted.warp_request.is_some(), "setup: warp for win-b");
    // Batch report: cursor leaves win-a (no hit), empty select on out-a.
    let mut batch = two_screen_report(
        3,
        "win-a",
        Some(20),
        Some(relative_select("out-a", &ring_a, &shown_a, &empty_a)),
    );
    batch.cursor = Some((20, 10));
    batch.cursor_hit = None;
    batch.pointer_activity = Some(4);
    let (reply, _) = run_batched(&mut engine, &batch, &[]);
    assert!(
        reply.focus_request.is_none() && reply.warp_request.is_none(),
        "setup: empty batch supersedes pending and warp"
    );
    // Next report: the user clicks win-a - cursor genuinely enters it
    // (moved from the batch sample, previous hit none) while the host
    // still reports win-a as the native foreground.
    let mut click = two_screen_report(4, "win-a", None, None);
    click.cursor = Some((10, 10));
    click.cursor_hit = Some(WindowId("win-a".to_owned()));
    click.pointer_activity = Some(5);
    let (_, settlements) = run_batched(
        &mut engine,
        &click,
        &[BatchedCommand::new(30, toggle_max_current())],
    );
    assert_maximize_on(
        disposition_of(&settlements, 30),
        "win-a",
        "next-report click on the still-foreground old window is not ignored",
    );
}

/// B guard: an occupied spare whose only window fact is unreadable is
/// not positively empty, so selecting it (keyboard or click) keeps the
/// focusless latch behaviour but must not supersede a live pending focus.
fn batch_empty_selection_unreadable_occupied_target_keeps_pending_impl(click: bool) {
    let (mut engine, ring_a, shown_a) = batch_empty_boot(false, true, false);
    let empty_a = ring_a
        .iter()
        .find(|id| **id != shown_a)
        .expect("empty spare on out-a")
        .clone();
    let with_spare_window = |seq: u64,
                             focused: &str,
                             cmd_seq: Option<u64>,
                             command: Option<WorldCommand>,
                             readable: bool| {
        let mut windows = batch_empty_windows();
        let mut spare = fact("win-m", "out-a", 100);
        if !readable {
            spare.rect = None;
        }
        windows.push(spare);
        let mut report = report(seq, windows, focused, cmd_seq, command);
        report.screens = vec![screen("out-a", 0), screen("out-b", 800)];
        report
    };
    run_batched(
        &mut engine,
        &two_screen_report(
            2,
            "win-a",
            Some(10),
            Some(relative_select("out-a", &ring_a, &shown_a, &empty_a)),
        ),
        &[],
    );
    // Introduce win-m framed while the spare is shown so it homes
    // there, then drop its rect: retained homing stages it unreadable.
    // Unfocused introduction reports keep win-a out of the spare's
    // last-active memory.
    run_batched(
        &mut engine,
        &with_spare_window(3, "", None, None, true),
        &[],
    );
    run_batched(
        &mut engine,
        &with_spare_window(
            4,
            "",
            Some(11),
            Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(shown_a.clone()),
            }),
            false,
        ),
        &[],
    );
    let batch = with_spare_window(5, "win-a", Some(20), Some(focus_cmd("win-b")), false);
    let (reply, settlements) = run_batched(
        &mut engine,
        &batch,
        &[
            BatchedCommand::new(
                21,
                if click {
                    click_select("out-a", &empty_a)
                } else {
                    relative_select("out-a", &ring_a, &shown_a, &empty_a)
                },
            ),
            BatchedCommand::new(22, toggle_max_current()),
        ],
    );
    assert_not_rejected(disposition_of(&settlements, 20), "focus B");
    assert_not_rejected(disposition_of(&settlements, 21), "select unreadable spare");
    assert_eq!(
        reply.focus_request.as_ref().map(|req| req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-b"),
        "unreadable occupied target keeps the live pending focus"
    );
    assert_eq!(
        reply.focus_request.as_ref().and_then(|req| req.cmd_seq),
        Some(20)
    );
    if click {
        assert_maximize_on(
            disposition_of(&settlements, 22),
            "win-b",
            "trailing implicit after unreadable click acts on the kept pending target",
        );
    }
}

#[test]
fn batch_empty_keyboard_selection_unreadable_occupied_target_keeps_pending() {
    batch_empty_selection_unreadable_occupied_target_keeps_pending_impl(false);
}

#[test]
fn batch_empty_click_selection_unreadable_occupied_target_keeps_pending() {
    batch_empty_selection_unreadable_occupied_target_keeps_pending_impl(true);
}

fn click_select(output: &str, workspace: &str) -> WorldCommand {
    WorldCommand::SelectWorkspace {
        output: OutputId(output.to_owned()),
        workspace: crate::directional::WorkspaceId(workspace.to_owned()),
    }
}

/// Click-only legs with no shared keyboard twin above (the changed,
/// same-batch, hover and inverse bodies are shared impls): a
/// pager/tray/menu click (`SelectWorkspace`) on an empty destination
/// is the same focusless selection as keyboard selection.
/// Click parity, already-shown leg: out-a already shows its empty
/// spare while a retained pending focus owns win-b on out-b. Clicking
/// the shown empty workspace latches out-a and supersedes the stale
/// pending/warp in the same batch (no view change is involved).
#[test]
fn batch_empty_click_selection_already_shown_supersedes_pending_warp() {
    batch_empty_click_selection_already_shown_impl(false);
}

#[test]
fn batch_empty_click_selection_already_shown_capable_emits_clear() {
    batch_empty_click_selection_already_shown_impl(true);
}

fn batch_empty_click_selection_already_shown_impl(clear_capable: bool) {
    let (mut engine, ring_a, shown_a) = batch_empty_boot(false, true, clear_capable);
    let empty_a = ring_a
        .iter()
        .find(|id| **id != shown_a)
        .expect("empty spare on out-a")
        .clone();
    let mut show_empty = two_screen_report(
        2,
        "win-a",
        Some(10),
        Some(relative_select("out-a", &ring_a, &shown_a, &empty_a)),
    );
    show_empty.cursor = Some((10, 10));
    show_empty.cursor_hit = Some(WindowId("win-a".to_owned()));
    run_batched(&mut engine, &show_empty, &[]);
    assert_eq!(
        engine.world.workspace.views.get("out-a").cloned(),
        Some(empty_a.clone()),
        "setup: out-a already shows the empty spare"
    );
    let mut focus_report = two_screen_report(3, "win-a", Some(11), Some(focus_cmd("win-b")));
    focus_report.cursor = Some((10, 10));
    focus_report.cursor_hit = Some(WindowId("win-a".to_owned()));
    focus_report.pointer_activity = Some(4);
    let (minted, _) = run_batched(&mut engine, &focus_report, &[]);
    assert_eq!(
        minted.focus_request.as_ref().map(|req| req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-b"),
        "setup: pending focus on win-b"
    );
    assert!(
        minted.warp_request.is_some(),
        "setup: warp retained for win-b"
    );
    let mut batch = two_screen_report(4, "win-a", Some(20), Some(click_select("out-a", &empty_a)));
    batch.cursor = Some((10, 10));
    batch.cursor_hit = Some(WindowId("win-a".to_owned()));
    batch.pointer_activity = Some(4);
    let (reply, settlements) = run_batched(
        &mut engine,
        &batch,
        &[BatchedCommand::new(21, toggle_max_current())],
    );
    assert_not_rejected(
        disposition_of(&settlements, 20),
        "already-shown empty click",
    );
    if clear_capable {
        let request = reply
            .focus_request
            .as_ref()
            .expect("capable host retains the explicit clear");
        assert_eq!(request.target, crate::world_report::FocusTarget::Clear);
        assert_eq!(
            request.cause,
            crate::world_report::FocusRequestCause::ExplicitCommand
        );
        assert_eq!(request.cmd_seq, Some(20));
        assert_eq!(request.after_shown, None);
        assert_eq!(request.output.0, "out-a");
        assert_eq!(request.workspace, empty_a);
        assert!(
            reply
                .transfers
                .iter()
                .all(|t| t.kind != crate::world_report::TransferKind::View
                    || t.command_seq != Some(20)),
            "already-shown empty click writes no view for its own command; got {:?}",
            reply.transfers
        );
    } else {
        assert!(
            reply.focus_request.is_none(),
            "already-shown empty click supersedes earlier pending focus; got {:?}",
            reply.focus_request
        );
    }
    assert!(
        reply.warp_request.is_none(),
        "already-shown empty click supersedes earlier warp; got {:?}",
        reply.warp_request
    );
    assert!(
        matches!(
            disposition_of(&settlements, 21),
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "trailing implicit after already-shown empty click must refuse focus-unknown; got {:?}",
        disposition_of(&settlements, 21)
    );
    if clear_capable {
        assert!(
            engine
                .world
                .focus
                .pending_focus
                .as_ref()
                .is_some_and(|pending| pending.target == crate::world_report::FocusTarget::Clear),
            "pending slot holds the retained clear, superseding the window focus"
        );
    } else {
        assert!(
            engine.world.focus.pending_focus.is_none(),
            "pending slot superseded"
        );
    }
    assert!(
        engine.world.focus.pending_warp.is_none(),
        "warp slot superseded"
    );
    assert!(
        engine.world.focus.logical_focus_cursor.is_none(),
        "logical cursor names nothing after the already-shown empty click"
    );
    assert_eq!(
        engine.world.focus.fresh_focus.last_output.as_ref(),
        Some(&OutputId("out-a".to_owned())),
        "the clicked display is latched active"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a").cloned(),
        Some(empty_a),
        "the already-shown empty view is unchanged"
    );
}

fn clear_feedback_row(
    id: &str,
    target: Option<&str>,
    revision: u64,
    setter: crate::world_report::FrameSetter,
    pre: Option<&str>,
    post: Option<&str>,
    proven: bool,
) -> crate::world_report::FocusFeedback {
    crate::world_report::FocusFeedback {
        id: id.to_owned(),
        target: target.map(|win| WindowId(win.to_owned())),
        revision,
        disposition: crate::world_report::FocusDisposition::Called {
            setter,
            reason: VisibilityReason::Empty,
        },
        pre: pre.map(|win| WindowId(win.to_owned())),
        post: post.map(|win| WindowId(win.to_owned())),
        foreground_proven: proven,
        arrival: Vec::new(),
        attempt_ms: 7,
    }
}

/// Mint the retained clear by selecting out-a's empty spare on a
/// capable host; returns the ring, the spare, and the clear request.
fn mint_empty_selection_clear(
    engine: &mut WorldEngine,
    ring_a: &[String],
    shown_a: &str,
    empty_a: &str,
) -> crate::world_report::FocusRequest {
    let mut batch = two_screen_report(
        2,
        "win-a",
        Some(20),
        Some(relative_select("out-a", ring_a, shown_a, empty_a)),
    );
    batch.cursor = Some((10, 10));
    batch.cursor_hit = Some(WindowId("win-a".to_owned()));
    batch.pointer_activity = Some(4);
    let (reply, settlements) = run_batched(
        engine,
        &batch,
        &[BatchedCommand::new(21, toggle_max_current())],
    );
    assert_not_rejected(disposition_of(&settlements, 20), "empty select");
    assert!(
        matches!(
            disposition_of(&settlements, 21),
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "trailing implicit during the minting batch must refuse focus-unknown; got {:?}",
        disposition_of(&settlements, 21)
    );
    let request = reply.focus_request.clone().expect("capable clear");
    assert_eq!(request.target, crate::world_report::FocusTarget::Clear);
    assert_eq!(
        request.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );
    assert_eq!(request.cmd_seq, Some(20));
    assert_eq!(request.after_shown, None);
    assert_eq!(request.output.0, "out-a");
    assert_eq!(request.workspace, empty_a);
    request
}

#[test]
fn clear_selection_suppresses_old_foreground_then_windowless_settles() {
    let (mut engine, ring_a, shown_a) = batch_empty_boot(false, false, true);
    let empty_a = ring_a
        .iter()
        .find(|id| **id != shown_a)
        .expect("empty spare on out-a")
        .clone();
    let request = mint_empty_selection_clear(&mut engine, &ring_a, &shown_a, &empty_a);
    // Later report, unchanged old foreground: the clear still owns the
    // subject, so an implicit command refuses instead of acting on win-a.
    let mut later = two_screen_report(3, "win-a", Some(30), Some(toggle_max_current()));
    later.cursor = Some((10, 10));
    later.cursor_hit = Some(WindowId("win-a".to_owned()));
    let (reply, settlements) = run_batched(&mut engine, &later, &[]);
    assert!(
        matches!(
            disposition_of(&settlements, 30),
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "unchanged old foreground must not supply an implicit shortcut while clear is pending; got {:?}",
        disposition_of(&settlements, 30)
    );
    assert_eq!(
        reply.focus_request.as_ref().map(|req| req.id.clone()),
        Some(request.id.clone()),
        "clear retained for the unchanged foreground"
    );
    // Known windowless foreground settles the clear with no feedback.
    let mut windowless = two_screen_report(4, "", None, None);
    windowless.foreground_known = true;
    let (reply, _) = run_batched(&mut engine, &windowless, &[]);
    assert_eq!(reply.focus_request, None, "settled clear is not re-emitted");
    assert!(
        engine.world.focus.pending_focus.is_none(),
        "known windowless foreground settles the clear without feedback"
    );
}

#[test]
fn clear_selection_directional_current_focus_refuses_while_pending() {
    let (mut engine, ring_a, shown_a) = batch_empty_boot(false, false, true);
    let empty_a = ring_a
        .iter()
        .find(|id| **id != shown_a)
        .expect("empty spare on out-a")
        .clone();
    let _request = mint_empty_selection_clear(&mut engine, &ring_a, &shown_a, &empty_a);
    // While the clear owns the subject and the old foreground is
    // unchanged, directional CurrentFocus neither acts on the old
    // window nor takes the authoritative NoFocus route.
    let mut later = two_screen_report(
        3,
        "win-a",
        Some(30),
        Some(WorldCommand::FocusDirectional {
            window: crate::world_report::FocusDirectionalSubject::CurrentFocus,
            direction: crate::directional::Direction::Right,
        }),
    );
    later.cursor = Some((10, 10));
    later.cursor_hit = Some(WindowId("win-a".to_owned()));
    let (reply, settlements) = run_batched(&mut engine, &later, &[]);
    assert!(
        matches!(
            disposition_of(&settlements, 30),
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "directional CurrentFocus must refuse while the clear is pending; got {:?}",
        disposition_of(&settlements, 30)
    );
    assert!(
        reply
            .focus_request
            .as_ref()
            .is_some_and(|req| req.target == crate::world_report::FocusTarget::Clear),
        "clear still pending after the refused directional"
    );
    assert!(
        !engine.tx(|tx| tx.authoritative_windowless_directional_focus()),
        "unchanged old foreground is never authoritative windowless"
    );
}

#[test]
fn clear_selection_refusal_releases_suppression() {
    let (mut engine, ring_a, shown_a) = batch_empty_boot(false, false, true);
    let empty_a = ring_a
        .iter()
        .find(|id| **id != shown_a)
        .expect("empty spare on out-a")
        .clone();
    let request = mint_empty_selection_clear(&mut engine, &ring_a, &shown_a, &empty_a);
    let mut refused = two_screen_report(3, "win-a", Some(30), Some(toggle_max_current()));
    refused.cursor = Some((10, 10));
    refused.cursor_hit = Some(WindowId("win-a".to_owned()));
    refused.focus_feedback = vec![clear_feedback_row(
        &request.id,
        None,
        request.issued_revision,
        crate::world_report::FrameSetter::Refused,
        Some("win-a"),
        Some("win-a"),
        true,
    )];
    let (reply, settlements) = run_batched(&mut engine, &refused, &[]);
    assert_eq!(reply.focus_request, None, "refused clear retires");
    assert!(
        engine.world.focus.pending_focus.is_none(),
        "refusal releases the pending clear"
    );
    assert_not_rejected(
        disposition_of(&settlements, 30),
        "implicit after refusal acts on the observed foreground again",
    );
}

#[test]
fn clear_selection_proven_feedback_settles_and_refocus_wins() {
    let (mut engine, ring_a, shown_a) = batch_empty_boot(false, false, true);
    let empty_a = ring_a
        .iter()
        .find(|id| **id != shown_a)
        .expect("empty spare on out-a")
        .clone();
    let request = mint_empty_selection_clear(&mut engine, &ring_a, &shown_a, &empty_a);
    let mut proven = two_screen_report(3, "", None, None);
    proven.foreground_known = true;
    proven.focus_feedback = vec![clear_feedback_row(
        &request.id,
        None,
        request.issued_revision,
        crate::world_report::FrameSetter::Accepted,
        Some("win-a"),
        None,
        true,
    )];
    let (reply, _) = run_batched(&mut engine, &proven, &[]);
    assert_eq!(reply.focus_request, None);
    assert!(engine.world.focus.pending_focus.is_none());
    // The user refocuses the old window after the clear: it wins and
    // supplies the implicit subject again.
    let mut refocused = two_screen_report(4, "win-a", Some(40), Some(toggle_max_current()));
    refocused.cursor = Some((10, 10));
    refocused.cursor_hit = Some(WindowId("win-a".to_owned()));
    let (_, settlements) = run_batched(&mut engine, &refocused, &[]);
    assert_not_rejected(
        disposition_of(&settlements, 40),
        "implicit after user refocus of the old window",
    );
}

#[test]
fn clear_selection_mismatched_feedback_is_inert() {
    let (mut engine, ring_a, shown_a) = batch_empty_boot(false, false, true);
    let empty_a = ring_a
        .iter()
        .find(|id| **id != shown_a)
        .expect("empty spare on out-a")
        .clone();
    let request = mint_empty_selection_clear(&mut engine, &ring_a, &shown_a, &empty_a);
    let mut mismatched = two_screen_report(3, "win-a", Some(30), Some(toggle_max_current()));
    mismatched.cursor = Some((10, 10));
    mismatched.cursor_hit = Some(WindowId("win-a".to_owned()));
    mismatched.focus_feedback = vec![
        clear_feedback_row(
            &request.id,
            Some("win-a"),
            request.issued_revision,
            crate::world_report::FrameSetter::Refused,
            Some("win-a"),
            Some("win-a"),
            true,
        ),
        clear_feedback_row(
            &request.id,
            None,
            request.issued_revision + 1,
            crate::world_report::FrameSetter::Refused,
            Some("win-a"),
            Some("win-a"),
            true,
        ),
    ];
    let (reply, settlements) = run_batched(&mut engine, &mismatched, &[]);
    assert!(
        matches!(
            disposition_of(&settlements, 30),
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "mismatched feedback must not release suppression; got {:?}",
        disposition_of(&settlements, 30)
    );
    assert_eq!(
        reply.focus_request.as_ref().map(|req| req.id.clone()),
        Some(request.id.clone()),
        "mismatched feedback leaves the clear pending"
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
fn clear_selection_later_other_output_focus_supersedes() {
    let (mut engine, ring_a, shown_a) = batch_empty_boot(false, false, true);
    let empty_a = ring_a
        .iter()
        .find(|id| **id != shown_a)
        .expect("empty spare on out-a")
        .clone();
    let _request = mint_empty_selection_clear(&mut engine, &ring_a, &shown_a, &empty_a);
    let later = two_screen_report(3, "win-b", None, None);
    let (reply, _) = run_batched(&mut engine, &later, &[]);
    assert_eq!(reply.focus_request, None, "user focus on out-b supersedes");
    assert!(engine.world.focus.pending_focus.is_none());
}

#[test]
fn clear_selection_unknown_foreground_retires() {
    let (mut engine, ring_a, shown_a) = batch_empty_boot(false, false, true);
    let empty_a = ring_a
        .iter()
        .find(|id| **id != shown_a)
        .expect("empty spare on out-a")
        .clone();
    let _request = mint_empty_selection_clear(&mut engine, &ring_a, &shown_a, &empty_a);
    // Lock/unknown foreground: the helper already reports
    // `foreground_known == false` for an empty focus read.
    let locked = two_screen_report(3, "", None, None);
    assert!(!locked.foreground_known);
    let (reply, _) = run_batched(&mut engine, &locked, &[]);
    assert_eq!(
        reply.focus_request, None,
        "no clear publishes into unknown foreground"
    );
    assert!(
        engine.world.focus.pending_focus.is_none(),
        "unknown foreground retires the clear unproven, never as proven"
    );
}

#[test]
fn clear_selection_quick_away_and_back_withdraws() {
    let (mut engine, ring_a, shown_a) = batch_empty_boot(false, false, true);
    let empty_a = ring_a
        .iter()
        .find(|id| **id != shown_a)
        .expect("empty spare on out-a")
        .clone();
    let _request = mint_empty_selection_clear(&mut engine, &ring_a, &shown_a, &empty_a);
    let mut back = two_screen_report(
        3,
        "win-a",
        Some(30),
        Some(numbered_select("out-a", &ring_a, &shown_a)),
    );
    back.cursor = Some((10, 10));
    back.cursor_hit = Some(WindowId("win-a".to_owned()));
    let (reply, _) = run_batched(&mut engine, &back, &[]);
    assert!(
        !matches!(
            reply.focus_request.as_ref().map(|req| &req.target),
            Some(crate::world_report::FocusTarget::Clear)
        ),
        "quick return withdraws the clear; got {:?}",
        reply.focus_request
    );
    assert!(
        !engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .is_some_and(|pending| pending.is_clear()),
        "no clear remains owed after the return"
    );
}

#[test]
fn clear_selection_unfocuses_fullscreen_on_other_display() {
    let (mut engine, ring_a, shown_a) = batch_empty_boot(false, false, true);
    let empty_a = ring_a
        .iter()
        .find(|id| **id != shown_a)
        .expect("empty spare on out-a")
        .clone();
    let mut batch = two_screen_report(
        2,
        "win-b",
        Some(20),
        Some(relative_select("out-a", &ring_a, &shown_a, &empty_a)),
    );
    batch.windows[1].fullscreen = Some(true);
    batch.cursor = Some((810, 10));
    batch.cursor_hit = Some(WindowId("win-b".to_owned()));
    let (reply, _) = run_batched(&mut engine, &batch, &[]);
    assert!(
        matches!(
            reply.focus_request.as_ref().map(|req| &req.target),
            Some(crate::world_report::FocusTarget::Clear)
        ),
        "explicit empty selection can clear focus from a fullscreen window; got {:?}",
        reply.focus_request
    );
}

/// Click parity, static-secondary leg: under a proved primary-only
/// selector, clicking the empty shown workspace of the static
/// secondary (the one click exception, with no native view write)
/// supersedes a retained pending focus in the same batch.
#[test]
fn batch_empty_click_selection_static_secondary_shown_empty_supersedes_pending() {
    batch_empty_click_selection_static_secondary_impl(false);
}

#[test]
fn batch_empty_click_selection_static_secondary_capable_emits_clear() {
    batch_empty_click_selection_static_secondary_impl(true);
}

fn batch_empty_click_selection_static_secondary_impl(clear_capable: bool) {
    use crate::connection::NativeSelectorScope;
    fn host_fact(window: &str, output: &str, native: &str, x: i32) -> WindowFact {
        let mut row = fact(window, output, x);
        row.suppression_available = Some(true);
        row.native_workspace = crate::world_report::NativeWorkspaceFact::Value(native.to_owned());
        row
    }
    fn obs(output: &str, order: &[&str], current: &str) -> crate::world_report::NativeObservation {
        crate::world_report::NativeObservation {
            output: OutputId(output.to_owned()),
            native_order: order.iter().map(|id| (*id).to_owned()).collect(),
            current_native: if current.is_empty() {
                None
            } else {
                Some(current.to_owned())
            },
            occupancy: order
                .iter()
                .map(|native| crate::world_report::NativeOccupancy {
                    native: (*native).to_owned(),
                    count: None,
                })
                .collect(),
            current_known: !current.is_empty(),
            detached_current: None,
        }
    }
    fn static_report(
        seq: u64,
        focused: &str,
        command_seq: Option<u64>,
        command: Option<WorldCommand>,
    ) -> WorldReportV4 {
        let mut report = report(
            seq,
            vec![
                host_fact("win-a", "out-a", "native-a1", 8),
                host_fact("win-c", "out-a", "native-a2", 100),
            ],
            focused,
            command_seq,
            command,
        );
        report.screens = vec![screen("out-a", 0), screen("out-b", 1920)];
        report.native = vec![
            obs("out-a", &["native-a1", "native-a2"], "native-a1"),
            obs("out-b", &[], ""),
        ];
        report.primary_output = Some(OutputId("out-a".to_owned()));
        report.action_foreground = Some(OutputId("out-a".to_owned()));
        report.action_outputs = vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())];
        report
    }
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            native_selector_scope: NativeSelectorScope::PrimaryOnly,
            window_suppression: true,
            native_sticky: true,
            maximize: true,
            fullscreen: true,
            warp: true,
            clear_focus: clear_capable,
            ..HostCapabilities::default()
        },
        vec![
            (
                "mode".to_owned(),
                RawSettingValue::String("per-output-local".to_owned()),
            ),
            (
                "focusFollowsCursor".to_owned(),
                RawSettingValue::Bool(false),
            ),
            ("cursorWarp".to_owned(), RawSettingValue::Bool(true)),
        ],
    )
    .expect("valid generation");
    let mut boot = static_report(1, "win-a", None, None);
    boot.cursor = Some((10, 10));
    boot.cursor_hit = Some(WindowId("win-a".to_owned()));
    let (boot_reply, _) = run_batched(&mut engine, &boot, &[]);
    let shown_b = boot_reply
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-b")
        .and_then(|row| row.logical_view.clone())
        .expect("static secondary logical view");
    let mut focus_report = static_report(2, "win-a", Some(11), Some(focus_cmd("win-c")));
    focus_report.cursor = Some((10, 10));
    focus_report.cursor_hit = Some(WindowId("win-a".to_owned()));
    let (minted, _) = run_batched(&mut engine, &focus_report, &[]);
    assert_eq!(
        minted.focus_request.as_ref().map(|req| req
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-c"),
        "setup: pending focus on win-c"
    );
    assert!(
        engine.world.focus.pending_focus.is_some(),
        "setup: pending slot"
    );
    let mut batch = static_report(3, "win-a", Some(20), Some(click_select("out-b", &shown_b)));
    batch.cursor = Some((10, 10));
    batch.cursor_hit = Some(WindowId("win-a".to_owned()));
    let (reply, settlements) = run_batched(
        &mut engine,
        &batch,
        &[BatchedCommand::new(21, toggle_max_current())],
    );
    assert_not_rejected(
        disposition_of(&settlements, 20),
        "static secondary shown-empty click",
    );
    if clear_capable {
        let request = reply
            .focus_request
            .as_ref()
            .expect("capable host retains the explicit clear");
        assert_eq!(request.target, crate::world_report::FocusTarget::Clear);
        assert_eq!(
            request.cause,
            crate::world_report::FocusRequestCause::ExplicitCommand
        );
        assert_eq!(request.cmd_seq, Some(20));
        assert_eq!(request.after_shown, None);
        assert_eq!(request.output.0, "out-b");
        assert_eq!(request.workspace, shown_b);
        assert!(
            reply
                .transfers
                .iter()
                .all(|t| t.kind != crate::world_report::TransferKind::View),
            "static secondary empty click writes no view; got {:?}",
            reply.transfers
        );
    } else {
        assert!(
            reply.focus_request.is_none(),
            "static secondary empty click supersedes earlier pending focus; got {:?}",
            reply.focus_request
        );
    }
    assert!(
        matches!(
            disposition_of(&settlements, 21),
            CommandDisposition::Refused(CommandRejectKind::FocusUnknown)
        ),
        "trailing implicit after static empty click must refuse focus-unknown; got {:?}",
        disposition_of(&settlements, 21)
    );
    if clear_capable {
        assert!(
            engine
                .world
                .focus
                .pending_focus
                .as_ref()
                .is_some_and(|pending| pending.target == crate::world_report::FocusTarget::Clear),
            "pending slot holds the retained clear, not merely unpublished"
        );
    } else {
        assert!(
            engine.world.focus.pending_focus.is_none(),
            "pending slot superseded, not merely unpublished"
        );
    }
    assert!(
        engine.world.focus.logical_focus_cursor.is_none(),
        "logical cursor names nothing after the static empty click"
    );
    assert_eq!(
        engine.world.focus.fresh_focus.last_output.as_ref(),
        Some(&OutputId("out-b".to_owned())),
        "the static secondary is latched active"
    );
}

fn modal_dlg(window: &str, output: &str, x: i32, owner: &str) -> WindowFact {
    let mut dlg = fact(window, output, x);
    dlg.transient = Some(true);
    dlg.modal = Some(true);
    dlg.owner = Some(WindowId(owner.to_owned()));
    dlg
}

fn float_root(window: &str, output: &str, x: i32) -> WindowFact {
    let mut root = fact(window, output, x);
    root.transient = Some(true);
    root.rect = Some(crate::world_v4_support_tests::rect(x, 0, 200, 200));
    root
}

fn float_peer(window: &str, output: &str, x: i32) -> WindowFact {
    let mut peer = fact(window, output, x);
    peer.transient = Some(true);
    peer.rect = Some(crate::world_v4_support_tests::rect(x, 0, 200, 200));
    peer
}

fn modal_focus_dir_cmd(window: &str) -> WorldCommand {
    WorldCommand::FocusDirectional {
        window: crate::world_report::FocusDirectionalSubject::Window(WindowId(window.to_owned())),
        direction: crate::directional::Direction::Right,
    }
}

fn modal_move_dir_cmd(window: &str) -> WorldCommand {
    WorldCommand::MoveDirectional {
        window: crate::directional::WindowSubject::Window(WindowId(window.to_owned())),
        direction: crate::directional::Direction::Right,
        same_axis: SameAxisMove::SwapWithNeighbor,
    }
}

fn modal_move_dir_left_cmd(window: &str) -> WorldCommand {
    WorldCommand::MoveDirectional {
        window: crate::directional::WindowSubject::Window(WindowId(window.to_owned())),
        direction: crate::directional::Direction::Left,
        same_axis: SameAxisMove::SwapWithNeighbor,
    }
}

fn focus_target_id(reply: &WorldReplyV4) -> Option<String> {
    reply.focus_request.as_ref().map(|req| {
        req.target
            .window_id()
            .expect("window focus target")
            .0
            .clone()
    })
}

fn directional_outcome(
    disposition: &CommandDisposition,
) -> Option<crate::world_directional::DirectionalOutcome> {
    match disposition {
        CommandDisposition::Executed(Some(CommandResult::Directional { outcome, .. })) => {
            Some(*outcome)
        }
        _ => None,
    }
}

fn boot_modal(
    engine: &mut WorldEngine,
    roster: Vec<WindowFact>,
    focused: &str,
) -> (WorldReplyV4, Vec<BatchDisposition>) {
    run_batched(engine, &observe(1, roster.clone(), focused), &[])
}

fn modal_host_owned_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            native_sticky: true,
            maximize: true,
            attached_modal_dialogs: true,
            ..HostCapabilities::default()
        },
    )
    .expect("host-owned engine")
}

fn modal_combo_engine(host_owned: bool, attached_modal_dialogs: bool) -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            maximize: true,
            fullscreen: true,
            native_sticky: true,
            above: true,
            window_suppression: true,
            host_owned,
            attached_modal_dialogs,
            ..HostCapabilities::default()
        },
        Vec::<(String, RawSettingValue)>::new(),
    )
    .expect("valid generation")
}

fn modal_combo_report(
    seq: u64,
    roster: Vec<WindowFact>,
    focused: &str,
    host_owned: bool,
) -> WorldReportV4 {
    let mut report = observe(seq, roster, focused);
    report.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    if host_owned {
        let native_obs = |output: &str, native: &str| crate::world_report::NativeObservation {
            output: OutputId(output.to_owned()),
            native_order: vec![native.to_owned()],
            current_native: Some(native.to_owned()),
            occupancy: vec![crate::world_report::NativeOccupancy {
                native: native.to_owned(),
                count: Some(0),
            }],
            current_known: true,
            detached_current: None,
        };
        report.native = vec![
            native_obs("out-a", "native-a1"),
            native_obs("out-b", "native-b1"),
        ];
    }
    report
}

fn modal_combo_roster(host_owned: bool) -> Vec<WindowFact> {
    let host_fact = |window: &str, output: &str, native: &str, x: i32| {
        let mut row = fact(window, output, x);
        if host_owned {
            row.suppression_available = Some(true);
            row.native_workspace =
                crate::world_report::NativeWorkspaceFact::Value(native.to_owned());
        }
        row
    };
    let mut dlg = modal_dlg("win-dlg", "out-a", 200, "win-a");
    if host_owned {
        dlg.suppression_available = Some(true);
        dlg.native_workspace =
            crate::world_report::NativeWorkspaceFact::Value("native-a1".to_owned());
    }
    vec![
        host_fact("win-a", "out-a", "native-a1", 0),
        host_fact("win-b", "out-a", "native-a1", 100),
        host_fact("win-c", "out-b", "native-b1", 800),
        dlg,
    ]
}

fn modal_combo_boot(
    host_owned: bool,
    attached_modal_dialogs: bool,
) -> (WorldEngine, WorldReplyV4, Vec<WindowFact>) {
    let mut engine = modal_combo_engine(host_owned, attached_modal_dialogs);
    let roster = modal_combo_roster(host_owned);
    let (boot_reply, _) = run_batched(
        &mut engine,
        &modal_combo_report(1, roster.clone(), "win-dlg", host_owned),
        &[],
    );
    (engine, boot_reply, roster)
}

#[test]
fn modal_directional_focus_tiled_local_from_dialog() {
    let roster = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        modal_dlg("win-dlg", "out-a", 200, "win-a"),
    ];
    for command in [modal_focus_dir_cmd("win-dlg"), implicit_focus_dir("right")] {
        let mut engine = engine();
        let _boot = boot_modal(&mut engine, roster.clone(), "win-dlg");
        let (reply, settlements) = run_batched(
            &mut engine,
            &observe(2, roster.clone(), "win-dlg"),
            &[BatchedCommand::new(1, command)],
        );
        assert_not_rejected(&settlements[0].disposition, "modal directional focus");
        assert_eq!(focus_target_id(&reply), Some("win-b".to_owned()));
    }
}

#[test]
fn modal_directional_focus_nested_chain() {
    let mut engine = engine();
    let roster = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        modal_dlg("win-mid", "out-a", 200, "win-a"),
        modal_dlg("win-dlg", "out-a", 300, "win-mid"),
    ];
    let boot_reply = boot_modal(&mut engine, roster.clone(), "win-dlg").0;
    let (a_before, b_before) = (
        modal_frame(&boot_reply, "win-a"),
        modal_frame(&boot_reply, "win-b"),
    );
    let (reply, settlements) = run_batched(
        &mut engine,
        &observe(2, roster, "win-dlg"),
        &[BatchedCommand::new(1, modal_focus_dir_cmd("win-dlg"))],
    );
    assert_not_rejected(&settlements[0].disposition, "nested modal focus");
    assert_eq!(
        focus_target_id(&reply),
        Some("win-b".to_owned()),
        "nested dialog resolves through the chain to win-a"
    );
    assert_eq!(
        modal_frame(&reply, "win-a"),
        a_before,
        "focus does not reseat the root tile"
    );
    assert_eq!(
        modal_frame(&reply, "win-b"),
        b_before,
        "focus does not reseat the target tile"
    );
}

#[test]
fn modal_directional_move_nested_chain_preserves_dialog_focus() {
    let mut engine = engine();
    let roster = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        modal_dlg("win-mid", "out-a", 200, "win-a"),
        modal_dlg("win-dlg", "out-a", 300, "win-mid"),
    ];
    let boot_reply = boot_modal(&mut engine, roster.clone(), "win-dlg").0;
    let (a_before, b_before) = (
        modal_frame(&boot_reply, "win-a"),
        modal_frame(&boot_reply, "win-b"),
    );
    let (reply, settlements) = run_batched(
        &mut engine,
        &observe(2, roster, "win-dlg"),
        &[BatchedCommand::new(1, modal_move_dir_cmd("win-dlg"))],
    );
    assert_not_rejected(&settlements[0].disposition, "nested modal move");
    assert_eq!(focus_target_id(&reply), Some("win-dlg".to_owned()));
    let (a_after, b_after) = (modal_frame(&reply, "win-a"), modal_frame(&reply, "win-b"));
    let flipped = if a_before.x != b_before.x {
        (a_after.x - b_after.x).signum() != (a_before.x - b_before.x).signum()
    } else {
        (a_after.y - b_after.y).signum() != (a_before.y - b_before.y).signum()
    };
    assert!(
        flipped,
        "nested move swaps win-a and win-b places: before a={a_before:?} b={b_before:?}, after a={a_after:?} b={b_after:?}"
    );
}

#[test]
fn modal_directional_broken_chain_refuses_without_focus() {
    let mut engine = engine();
    let roster = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        modal_dlg("win-dlg", "out-a", 200, "ghost-owner"),
    ];
    let _boot = boot_modal(&mut engine, roster.clone(), "win-dlg");
    let (reply, settlements) = run_batched(
        &mut engine,
        &observe(2, roster, "win-dlg"),
        &[
            BatchedCommand::new(1, modal_focus_dir_cmd("win-dlg")),
            BatchedCommand::new(2, modal_move_dir_cmd("win-dlg")),
        ],
    );
    assert_eq!(
        directional_outcome(&settlements[0].disposition),
        Some(crate::world_directional::DirectionalOutcome::FocusFloatRefusedStale),
        "broken chain focus refuses stale; got {:?}",
        settlements[0].disposition
    );
    assert_eq!(
        directional_outcome(&settlements[1].disposition),
        Some(crate::world_directional::DirectionalOutcome::MoveFloatRefusedStale),
        "broken chain move refuses stale; got {:?}",
        settlements[1].disposition
    );
    assert_eq!(
        focus_target_id(&reply),
        None,
        "neither dialog nor absent owner takes focus"
    );
}

#[test]
fn modal_directional_held_owner_refuses_without_focus() {
    let mut engine = engine();
    let roster = || {
        vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-a", 100),
            modal_dlg("win-dlg", "out-a", 200, "win-a"),
        ]
    };
    let _boot = boot_modal(&mut engine, roster(), "win-dlg");
    let mut held = observe(
        2,
        vec![
            fact("win-b", "out-a", 100),
            modal_dlg("win-dlg", "out-a", 200, "win-a"),
        ],
        "win-dlg",
    );
    held.held_windows = vec![HeldWindowRow {
        window: WindowId("win-a".to_owned()),
        ordinal: 0,
        output: None,
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    }];
    let (reply, settlements) = run_batched(
        &mut engine,
        &held,
        &[BatchedCommand::new(1, modal_focus_dir_cmd("win-dlg"))],
    );
    assert_eq!(
        directional_outcome(&settlements[0].disposition),
        Some(crate::world_directional::DirectionalOutcome::FocusFloatRefusedStale),
        "held owner breaks the chain and refuses stale; got {:?}",
        settlements[0].disposition
    );
    assert_eq!(focus_target_id(&reply), None);
}

#[test]
fn modal_directional_hidden_root_refuses_without_focus() {
    let mut engine = engine();
    let mut root = fact("win-a", "out-a", 0);
    root.minimized = Some(true);
    let roster = vec![
        root,
        fact("win-b", "out-a", 100),
        modal_dlg("win-dlg", "out-a", 200, "win-a"),
    ];
    let _boot = boot_modal(&mut engine, roster.clone(), "win-dlg");
    let (reply, settlements) = run_batched(
        &mut engine,
        &observe(2, roster, "win-dlg"),
        &[BatchedCommand::new(1, modal_focus_dir_cmd("win-dlg"))],
    );
    assert_eq!(
        directional_outcome(&settlements[0].disposition),
        Some(crate::world_directional::DirectionalOutcome::FocusFloatRefusedStale),
        "hidden root refuses stale after the swap; got {:?}",
        settlements[0].disposition
    );
    assert_eq!(focus_target_id(&reply), None);
}

#[test]
fn modal_directional_no_owner_unchanged() {
    let mut engine = engine();
    let mut dlg = fact("win-dlg", "out-a", 200);
    dlg.transient = Some(true);
    dlg.modal = Some(true);
    let roster = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100), dlg];
    let _boot = boot_modal(&mut engine, roster.clone(), "win-dlg");
    let (reply, settlements) = run_batched(
        &mut engine,
        &observe(2, roster, "win-dlg"),
        &[BatchedCommand::new(1, modal_focus_dir_cmd("win-dlg"))],
    );
    assert_eq!(
        directional_outcome(&settlements[0].disposition),
        Some(crate::world_directional::DirectionalOutcome::FocusFloatRetained),
        "ownerless modal keeps today's lattice retention; got {:?}",
        settlements[0].disposition
    );
    assert_eq!(focus_target_id(&reply), None);
}

#[test]
fn modal_directional_nonmodal_transient_unchanged() {
    let mut engine = engine();
    let mut dlg = fact("win-dlg", "out-a", 200);
    dlg.transient = Some(true);
    dlg.modal = Some(false);
    dlg.owner = Some(WindowId("win-a".to_owned()));
    let roster = vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100), dlg];
    let _boot = boot_modal(&mut engine, roster.clone(), "win-dlg");
    let (reply, settlements) = run_batched(
        &mut engine,
        &observe(2, roster, "win-dlg"),
        &[BatchedCommand::new(1, modal_focus_dir_cmd("win-dlg"))],
    );
    assert_eq!(
        directional_outcome(&settlements[0].disposition),
        Some(crate::world_directional::DirectionalOutcome::FocusFloatRetained),
        "nonmodal transient never swaps; got {:?}",
        settlements[0].disposition
    );
    assert_eq!(focus_target_id(&reply), None);
}

#[test]
fn modal_directional_floating_root_focus() {
    let mut engine = engine();
    let roster = vec![
        float_root("win-a", "out-a", 0),
        float_peer("win-b", "out-a", 300),
        modal_dlg("win-dlg", "out-a", 500, "win-a"),
    ];
    let _boot = boot_modal(&mut engine, roster.clone(), "win-dlg");
    let (reply, settlements) = run_batched(
        &mut engine,
        &observe(2, roster, "win-dlg"),
        &[BatchedCommand::new(1, modal_focus_dir_cmd("win-dlg"))],
    );
    assert_not_rejected(&settlements[0].disposition, "floating root focus");
    assert_eq!(
        focus_target_id(&reply),
        Some("win-b".to_owned()),
        "floating root's lattice neighbour wins, computed from the root"
    );
}

#[test]
fn modal_directional_floating_root_move_half_snap() {
    let mut engine = engine();
    let roster = vec![
        float_root("win-a", "out-a", 0),
        float_peer("win-b", "out-a", 300),
        modal_dlg("win-dlg", "out-a", 500, "win-a"),
    ];
    let _boot = boot_modal(&mut engine, roster.clone(), "win-dlg");
    let (_reply, settlements) = run_batched(
        &mut engine,
        &observe(2, roster, "win-dlg"),
        &[BatchedCommand::new(1, modal_move_dir_cmd("win-dlg"))],
    );
    assert_not_rejected(&settlements[0].disposition, "floating root move");
    let rect = match &settlements[0].disposition {
        CommandDisposition::Executed(Some(CommandResult::Directional { rect, .. })) => *rect,
        other => panic!("expected directional half-snap result, got {other:?}"),
    }
    .expect("floating root move carries the half-snap rect");
    assert!(
        rect.x >= 400 && rect.w >= 300 && rect.w <= 400 && rect.x + rect.w <= 800,
        "half-snap rect is the constrained right half of the 800px output, got {rect:?}"
    );
}

#[test]
fn modal_directional_fullscreen_root_move_refuses() {
    let mut engine = engine();
    let mut root = fact("win-a", "out-a", 0);
    root.fullscreen = Some(true);
    let roster = vec![root, modal_dlg("win-dlg", "out-a", 200, "win-a")];
    let _boot = boot_modal(&mut engine, roster.clone(), "win-dlg");
    let (reply, settlements) = run_batched(
        &mut engine,
        &observe(2, roster, "win-dlg"),
        &[BatchedCommand::new(1, modal_move_dir_cmd("win-dlg"))],
    );
    assert_eq!(
        directional_outcome(&settlements[0].disposition),
        Some(crate::world_directional::DirectionalOutcome::MoveRefusedFullscreen),
        "fullscreen root fence applies after the swap; got {:?}",
        settlements[0].disposition
    );
    assert_eq!(focus_target_id(&reply), None);
}

#[test]
fn modal_directional_maximized_root_cross_output_focus() {
    let mut engine = engine();
    let mut root = fact("win-a", "out-a", 0);
    root.maximized = Some(true);
    let roster = vec![
        root,
        fact("win-b", "out-b", 800),
        modal_dlg("win-dlg", "out-a", 100, "win-a"),
    ];
    let mut boot = observe(1, roster.clone(), "win-dlg");
    boot.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let _ = run_batched(&mut engine, &boot, &[]);
    let mut next = observe(2, roster, "win-dlg");
    next.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let (reply, settlements) = run_batched(
        &mut engine,
        &next,
        &[BatchedCommand::new(1, modal_focus_dir_cmd("win-dlg"))],
    );
    assert_not_rejected(&settlements[0].disposition, "maximized root cross focus");
    assert_eq!(
        focus_target_id(&reply),
        Some("win-b".to_owned()),
        "maximized root crosses in all directions from the root"
    );
}

#[test]
fn modal_directional_host_owned_cross_output_split_home() {
    // Host-owned mode: the dialog's observed home is on out-b while
    // its root and the root's neighbour live on out-a. The swap must
    // still happen (no host-owned exemption) and navigate in the
    // root's home.
    let mut engine = modal_host_owned_engine();
    let host_fact = |window: &str, output: &str, native: &str, x: i32| {
        let mut row = fact(window, output, x);
        row.suppression_available = Some(true);
        row.native_workspace = crate::world_report::NativeWorkspaceFact::Value(native.to_owned());
        row
    };
    let mut dlg = modal_dlg("win-dlg", "out-b", 900, "win-a");
    dlg.suppression_available = Some(true);
    dlg.native_workspace = crate::world_report::NativeWorkspaceFact::Value("native-b1".to_owned());
    let roster = vec![
        host_fact("win-a", "out-a", "native-a1", 0),
        host_fact("win-b", "out-b", "native-b1", 800),
        dlg,
    ];
    let native_obs = |output: &str, native: &str| crate::world_report::NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: vec![native.to_owned()],
        current_native: Some(native.to_owned()),
        occupancy: vec![crate::world_report::NativeOccupancy {
            native: native.to_owned(),
            count: Some(0),
        }],
        current_known: true,
        detached_current: None,
    };
    let mut boot = observe(1, roster.clone(), "win-dlg");
    boot.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    boot.native = vec![
        native_obs("out-a", "native-a1"),
        native_obs("out-b", "native-b1"),
    ];
    let _ = run_batched(&mut engine, &boot, &[]);
    let mut next = observe(2, roster, "win-dlg");
    next.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    next.native = vec![
        native_obs("out-a", "native-a1"),
        native_obs("out-b", "native-b1"),
    ];
    let (reply, settlements) = run_batched(
        &mut engine,
        &next,
        &[BatchedCommand::new(1, modal_focus_dir_cmd("win-dlg"))],
    );
    assert_not_rejected(&settlements[0].disposition, "host-owned modal focus");
    assert_eq!(
        focus_target_id(&reply),
        Some("win-b".to_owned()),
        "host-owned hosts swap too, from the root's home despite the split dialog home"
    );
}

#[test]
fn modal_directional_host_owned_batch_provenance_no_global_alias() {
    // Split-home batch: FocusDirectional(D) focuses B locally (win-a
    // and win-b share out-a), an explicit Focus(B) re-establishes B
    // in-batch, then MoveDirectional(D)
    // must see the in-batch B by provenance - never re-admit the
    // pre-batch global dialog D (which would let the root move and
    // refocus D).
    let mut engine = modal_host_owned_engine();
    let host_fact = |window: &str, output: &str, native: &str, x: i32| {
        let mut row = fact(window, output, x);
        row.suppression_available = Some(true);
        row.native_workspace = crate::world_report::NativeWorkspaceFact::Value(native.to_owned());
        row
    };
    let mut dlg = modal_dlg("win-dlg", "out-b", 900, "win-a");
    dlg.suppression_available = Some(true);
    dlg.native_workspace = crate::world_report::NativeWorkspaceFact::Value("native-b1".to_owned());
    let roster = vec![
        host_fact("win-a", "out-a", "native-a1", 0),
        host_fact("win-b", "out-a", "native-a1", 100),
        host_fact("win-c", "out-b", "native-b1", 800),
        dlg,
    ];
    let native_obs = |output: &str, native: &str| crate::world_report::NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: vec![native.to_owned()],
        current_native: Some(native.to_owned()),
        occupancy: vec![crate::world_report::NativeOccupancy {
            native: native.to_owned(),
            count: Some(0),
        }],
        current_known: true,
        detached_current: None,
    };
    let mut boot = observe(1, roster.clone(), "win-dlg");
    boot.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    boot.native = vec![
        native_obs("out-a", "native-a1"),
        native_obs("out-b", "native-b1"),
    ];
    let _ = run_batched(&mut engine, &boot, &[]);
    let mut next = observe(2, roster, "win-dlg");
    next.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    next.native = vec![
        native_obs("out-a", "native-a1"),
        native_obs("out-b", "native-b1"),
    ];
    let (reply, settlements) = run_batched(
        &mut engine,
        &next,
        &[
            BatchedCommand::new(1, modal_focus_dir_cmd("win-dlg")),
            BatchedCommand::new(2, focus_cmd("win-b")),
            BatchedCommand::new(3, modal_move_dir_cmd("win-dlg")),
        ],
    );
    assert_not_rejected(&settlements[0].disposition, "focus directional to win-b");
    assert_not_rejected(&settlements[1].disposition, "explicit focus win-b");
    assert!(
        command_was_rejected(&settlements[2].disposition),
        "move directional sees in-batch win-b by provenance and refuses; got {:?}",
        settlements[2].disposition
    );
    assert_eq!(
        focus_target_id(&reply),
        Some("win-b".to_owned()),
        "focus stays on the in-batch choice, never the obsolete global dialog"
    );
}

#[test]
fn modal_directional_batch_provenance_beats_stale_global() {
    // The stale dialog must not override a newer same-domain focus.
    let roster = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-a", 100),
        fact("win-c", "out-a", 200),
        modal_dlg("win-dlg", "out-a", 300, "win-a"),
    ];
    for first in [modal_focus_dir_cmd("win-dlg"), focus_cmd("win-b")] {
        let mut engine = engine();
        let _boot = boot_modal(&mut engine, roster.clone(), "win-dlg");
        let home = engine
            .world
            .staged
            .homing
            .get(&WindowId("win-a".to_owned()))
            .cloned()
            .expect("win-a homed at boot");
        let (reply, settlements) = run_batched(
            &mut engine,
            &observe(2, roster.clone(), "win-dlg"),
            &[
                BatchedCommand::new(1, first),
                BatchedCommand::new(2, modal_move_dir_cmd("win-dlg")),
            ],
        );
        assert_not_rejected(&settlements[0].disposition, "first batch command");
        assert!(
            command_was_rejected(&settlements[1].disposition),
            "second command sees in-batch win-b, so the win-a move refuses; got {:?}",
            settlements[1].disposition
        );
        assert_eq!(
            focus_target_id(&reply),
            Some("win-b".to_owned()),
            "focus stays with the in-batch choice, never remapped to the dialog/root"
        );
        let leaf_window = engine
            .world
            .layout
            .focus_leaf(&home)
            .and_then(|leaf| engine.world.layout.window_for_leaf(&home, leaf));
        assert_eq!(
            leaf_window,
            Some(WindowId("win-b".to_owned())),
            "a refused move must not change the focus leaf"
        );
    }
}

fn modal_row<'a>(reply: &'a WorldReplyV4, window: &str) -> &'a crate::world_report::WindowDesire {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .unwrap_or_else(|| panic!("{window} row present"))
}

fn modal_frame(reply: &WorldReplyV4, window: &str) -> crate::geometry::Rect {
    let row = modal_row(reply, window);
    row.effective_frame
        .or(row.allocation)
        .unwrap_or_else(|| panic!("{window} frame present"))
}

/// Admits the tiled windows one report at a time (bulk admission
/// order is not seating-stable), then the full roster including
/// the dialog with `boot_focus` focused. Returns the next seq.
fn modal_boot_sequential(
    engine: &mut WorldEngine,
    tiles: &[WindowFact],
    roster: Vec<WindowFact>,
    boot_focus: &str,
) -> u64 {
    let mut seq = 1;
    for i in 1..=tiles.len() {
        let focused = tiles[i - 1].window.0.clone();
        let _ = run_batched(engine, &observe(seq, tiles[..i].to_vec(), &focused), &[]);
        seq += 1;
    }
    let _ = run_batched(engine, &observe(seq, roster, boot_focus), &[]);
    seq + 1
}

fn modal_local_roster() -> Vec<WindowFact> {
    vec![
        fact("win-a", "out-a", 0),
        fact("win-x", "out-a", 100),
        fact("win-b", "out-a", 200),
        modal_dlg("win-dlg", "out-a", 300, "win-a"),
    ]
}

#[test]
fn modal_directional_obs_local_move_wire_focus_and_place() {
    // (a) Local: win-x was last focused; the move acts on root win-a,
    // the wire focus effect names the dialog (never the root), and
    // win-a actually ends up right of win-x.
    let mut engine = engine();
    let roster = modal_local_roster();
    let boot_reply = boot_modal(&mut engine, roster.clone(), "win-x").0;
    let (a_before, x_before) = (
        modal_frame(&boot_reply, "win-a"),
        modal_frame(&boot_reply, "win-x"),
    );
    let (reply, settlements) = run_batched(
        &mut engine,
        &observe(2, roster, "win-dlg"),
        &[BatchedCommand::new(1, modal_move_dir_cmd("win-dlg"))],
    );
    assert_not_rejected(&settlements[0].disposition, "modal local move");
    assert_eq!(
        focus_target_id(&reply),
        Some("win-dlg".to_owned()),
        "wire focus after the move is the dialog, never win-a"
    );
    let (a_after, x_after) = (modal_frame(&reply, "win-a"), modal_frame(&reply, "win-x"));
    let flipped = if a_before.x != x_before.x {
        (a_after.x - x_after.x).signum() != (a_before.x - x_before.x).signum()
    } else {
        (a_after.y - x_after.y).signum() != (a_before.y - x_before.y).signum()
    };
    assert!(
        flipped,
        "win-a and win-x swapped places: before a={a_before:?} x={x_before:?}, after a={a_after:?} x={x_after:?}"
    );
}

#[test]
fn modal_directional_obs_cross_move_wire_focus_and_place() {
    // (a) Across outputs: root win-a is rightmost on out-a; the move
    // transfers win-a onto win-b's output/workspace while wire focus
    // stays on the dialog.
    let mut engine = engine();
    let roster = vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-b", 800),
        fact("win-x", "out-b", 900),
        modal_dlg("win-dlg", "out-a", 200, "win-a"),
    ];
    let mut boot = observe(1, roster.clone(), "win-x");
    boot.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let _ = run_batched(&mut engine, &boot, &[]);
    let mut next = observe(2, roster, "win-dlg");
    next.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let (reply, settlements) = run_batched(
        &mut engine,
        &next,
        &[BatchedCommand::new(1, modal_move_dir_cmd("win-dlg"))],
    );
    assert_not_rejected(&settlements[0].disposition, "modal cross move");
    assert_eq!(focus_target_id(&reply), Some("win-dlg".to_owned()));
    assert_eq!(
        modal_row(&reply, "win-a").workspace,
        modal_row(&reply, "win-b").workspace,
        "win-a transferred onto win-b's workspace"
    );
    assert_eq!(modal_row(&reply, "win-a").output.0, "out-b");
}

#[test]
fn modal_directional_obs_next_batch_implicit_matches_p_control() {
    // (b) Same-batch CurrentFocus after the move resolves through
    // the dialog to the root, exactly as a P-focused control batch.
    // The follow-on direction reverses the first swap (Up after
    // Right in this stacked seating), so an actual neighbour
    // exists on both paths.
    let run = |modal: bool| {
        let mut engine = engine();
        let roster = modal_local_roster();
        let tiles: Vec<WindowFact> = roster[..3].to_vec();
        let (boot_focus, report_focus, subject) = if modal {
            ("win-x", "win-dlg", "win-dlg")
        } else {
            ("win-x", "win-a", "win-a")
        };
        let seq = modal_boot_sequential(&mut engine, &tiles, roster.clone(), boot_focus);
        run_batched(
            &mut engine,
            &observe(seq, roster, report_focus),
            &[
                BatchedCommand::new(1, modal_move_dir_cmd(subject)),
                BatchedCommand::new(2, implicit_focus_dir("up")),
            ],
        )
        .0
    };
    let modal_reply = run(true);
    let control_reply = run(false);
    assert_eq!(
        focus_target_id(&modal_reply),
        focus_target_id(&control_reply),
        "modal batch observable equals the P-focused control batch"
    );
    let target = focus_target_id(&modal_reply).expect("final focus target");
    assert_ne!(target, "win-dlg", "final target is never the dialog");
    assert_ne!(target, "win-a", "final target is never the root");
    // Geometry: the target is win-a's actual predecessor in the
    // settled tile order (stacked neighbours sort by y, side-by-side
    // by x), i.e. the tile the reversed direction selects.
    let mut ordered: Vec<(&str, crate::geometry::Rect)> = ["win-a", "win-x", "win-b"]
        .iter()
        .map(|w| (*w, modal_frame(&modal_reply, w)))
        .collect();
    let stacked = ordered.windows(2).all(|pair| pair[0].1.x == pair[1].1.x);
    ordered.sort_by_key(|(_, frame)| if stacked { frame.y } else { frame.x });
    let root_index = ordered
        .iter()
        .position(|(window, _)| *window == "win-a")
        .expect("root in tile order");
    assert!(root_index > 0, "root has a predecessor after the swap");
    assert_eq!(
        target,
        ordered[root_index - 1].0,
        "final target is win-a's geometric predecessor"
    );
}

fn modal_cross_roster() -> Vec<WindowFact> {
    vec![
        fact("win-a", "out-a", 0),
        fact("win-b", "out-b", 800),
        fact("win-x", "out-b", 900),
        modal_dlg("win-dlg", "out-a", 200, "win-a"),
    ]
}

fn modal_cross_report(seq: u64, windows: Vec<WindowFact>, focused: &str) -> WorldReportV4 {
    let mut report = observe(seq, windows, focused);
    report.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    report
}

#[test]
fn modal_directional_obs_cross_move_followon_respects_transfer_fence() {
    let run = |subject: &str, do_move: bool| {
        let mut engine = engine();
        let roster = modal_cross_roster();
        let _ = run_batched(
            &mut engine,
            &modal_cross_report(1, roster.clone(), "win-x"),
            &[],
        );
        let commands = if do_move {
            vec![
                BatchedCommand::new(1, modal_move_dir_cmd(subject)),
                BatchedCommand::new(2, implicit_focus_dir("right")),
            ]
        } else {
            vec![BatchedCommand::new(1, implicit_focus_dir("right"))]
        };
        let (reply, settlements) = run_batched(
            &mut engine,
            &modal_cross_report(2, roster, subject),
            &commands,
        );
        (reply, settlements)
    };
    let (modal_reply, modal_settlements) = run("win-dlg", true);
    assert_eq!(
        modal_row(&modal_reply, "win-a").output.0,
        "out-b",
        "cross move transferred win-a to out-b"
    );
    let (_, control_settlements) = run("win-a", true);
    let (separate_reply, _) = run("win-dlg", false);
    let modal_last = &modal_settlements[1].disposition;
    assert_eq!(modal_last, &control_settlements[1].disposition);
    // An in-flight transfer fences a second directional operation.
    assert!(
        matches!(modal_last, CommandDisposition::Refused(_)),
        "cross follow-on fenced by transfer staging: {modal_last:?}"
    );
    assert_eq!(
        focus_target_id(&separate_reply),
        Some("win-b".to_owned()),
        "separate D-focused report crosses to win-b (actual={:?})",
        focus_target_id(&separate_reply)
    );
    assert_eq!(
        focus_target_id(&modal_reply),
        Some("win-dlg".to_owned()),
        "same-batch cross follow-on retains the dialog (actual={:?} separate={:?})",
        focus_target_id(&modal_reply),
        focus_target_id(&separate_reply)
    );
}

#[test]
fn modal_directional_obs_cross_close_dialog_after_move() {
    // (d) cross: positive close of D after the cross move vs the
    // matched no-move baseline (identical D observations). The
    // move changes D's root domain to out-b, so survivor minting
    // may legitimately differ - pin the actual emitted targets.
    let run = |do_move: bool| {
        let mut engine = engine();
        let roster = modal_cross_roster();
        let _ = run_batched(
            &mut engine,
            &modal_cross_report(1, roster.clone(), "win-x"),
            &[],
        );
        if do_move {
            let (_r, settlements) = run_batched(
                &mut engine,
                &modal_cross_report(2, roster.clone(), "win-dlg"),
                &[BatchedCommand::new(1, modal_move_dir_cmd("win-dlg"))],
            );
            assert_not_rejected(&settlements[0].disposition, "cross move step");
        } else {
            let _ = run_batched(
                &mut engine,
                &modal_cross_report(2, roster.clone(), "win-dlg"),
                &[],
            );
        }
        let _ = run_batched(
            &mut engine,
            &modal_cross_report(3, roster.clone(), "win-dlg"),
            &[],
        );
        let survivors: Vec<WindowFact> = roster
            .into_iter()
            .filter(|f| f.window.0 != "win-dlg")
            .collect();
        let mut close = modal_cross_report(4, survivors, "");
        close.closed = vec![WindowId("win-dlg".to_owned())];
        close.foreground_known = true;
        let (close_reply, _s) = run_batched(&mut engine, &close, &[]);
        focus_target_id(&close_reply)
    };
    let modal_target = run(true);
    let baseline_target = run(false);
    // Observed domain limit: after the cross move, D's home
    // workspace on out-a has no remaining tile (win-a transferred
    // to out-b, D closing), so no survivor is minted there. The
    // no-move baseline keeps win-a on out-a and mints win-a. An
    // equivalent comparison inherently changes the modal's domain.
    assert_eq!(
        modal_target, None,
        "cross dialog close mints no survivor on the emptied home workspace (actual={modal_target:?} baseline={baseline_target:?})"
    );
    assert_eq!(
        baseline_target,
        Some("win-a".to_owned()),
        "no-move dialog close survivor is win-a (actual={baseline_target:?})"
    );
}

#[test]
fn modal_directional_obs_cross_workspace_switch_return() {
    // (e) cross: switch away/back on out-a after the cross move vs
    // the aligned no-move baseline (identical seq-2 D observation).
    // The move transfers win-a (and D's root domain) to out-b, so
    // the home workspace's remembered focus may legitimately
    // differ - pin the actual minted return targets.
    let run = |do_move: bool| {
        let mut engine = engine();
        let roster = modal_cross_roster();
        let (boot, _s) = run_batched(
            &mut engine,
            &modal_cross_report(1, roster.clone(), "win-x"),
            &[],
        );
        let home = boot
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-a")
            .expect("win-a row")
            .workspace
            .clone();
        let away = boot
            .workspaces
            .iter()
            .find(|row| row.output.0 == "out-a" && row.id != home)
            .expect("away workspace on out-a")
            .id
            .clone();
        let select = |workspace: &str| WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
        };
        if do_move {
            let (_r, settlements) = run_batched(
                &mut engine,
                &modal_cross_report(2, roster.clone(), "win-dlg"),
                &[BatchedCommand::new(1, modal_move_dir_cmd("win-dlg"))],
            );
            assert_not_rejected(&settlements[0].disposition, "cross move step");
        } else {
            let _ = run_batched(
                &mut engine,
                &modal_cross_report(2, roster.clone(), "win-dlg"),
                &[],
            );
        }
        let (away_reply, away_s) = run_batched(
            &mut engine,
            &modal_cross_report(3, roster.clone(), ""),
            &[BatchedCommand::new(2, select(&away))],
        );
        assert_not_rejected(&away_s[0].disposition, "switch away");
        assert!(
            !matches!(away_s[0].disposition, CommandDisposition::AlreadyConsumed),
            "switch away executed: {:?}",
            away_s[0].disposition
        );
        let out_a_view = |reply: &WorldReplyV4| {
            reply
                .outputs
                .iter()
                .find(|row| row.output.0 == "out-a")
                .expect("out-a row")
                .logical_view
                .clone()
        };
        assert_eq!(out_a_view(&away_reply), Some(away.clone()), "away lands");
        let (back_reply, back_s) = run_batched(
            &mut engine,
            &modal_cross_report(4, roster, ""),
            &[BatchedCommand::new(3, select(&home))],
        );
        assert_not_rejected(&back_s[0].disposition, "switch back");
        assert!(
            !matches!(back_s[0].disposition, CommandDisposition::AlreadyConsumed),
            "switch back executed: {:?}",
            back_s[0].disposition
        );
        assert_eq!(
            out_a_view(&back_reply),
            Some(home.clone()),
            "return lands home"
        );
        focus_target_id(&back_reply)
    };
    let modal_focus = run(true);
    let baseline_focus = run(false);
    assert_eq!(
        modal_focus, baseline_focus,
        "cross return focus matches aligned no-move baseline (modal={modal_focus:?} baseline={baseline_focus:?})"
    );
}
#[test]
fn modal_directional_obs_toggle_maximise_after_move_matches_control() {
    // (b) An implicit ToggleMaximize after the move matches a
    // separate D-focused report (dialog focused, no move).
    let run = |modal: bool| {
        let mut engine = engine();
        let roster = modal_local_roster();
        let toggle = WorldCommand::ToggleMaximize {
            window: crate::directional::WindowSubject::CurrentFocus,
        };
        if modal {
            let _boot = boot_modal(&mut engine, roster.clone(), "win-x");
            let (_reply, settlements) = run_batched(
                &mut engine,
                &observe(2, roster, "win-dlg"),
                &[
                    BatchedCommand::new(1, modal_move_dir_cmd("win-dlg")),
                    BatchedCommand::new(2, toggle),
                ],
            );
            settlements[1].disposition.clone()
        } else {
            let _boot = boot_modal(&mut engine, roster.clone(), "win-dlg");
            let (_reply, settlements) = run_batched(
                &mut engine,
                &observe(2, roster, "win-dlg"),
                &[BatchedCommand::new(1, toggle)],
            );
            settlements[0].disposition.clone()
        }
    };
    let maximize_window = |disposition: &CommandDisposition| match disposition {
        CommandDisposition::Executed(Some(CommandResult::Maximize { window, .. })) => {
            Some(window.clone())
        }
        other => panic!("expected maximize settlement, got {other:?}"),
    };
    assert_eq!(
        maximize_window(&run(true)),
        Some(WindowId("win-dlg".to_owned())),
        "modal batch maximises the focused dialog, as the D-focused baseline does"
    );
    assert_eq!(maximize_window(&run(true)), maximize_window(&run(false)));
}

#[test]
fn modal_directional_obs_focus_then_close_survivor_matches_control() {
    // (c) Focus D -> N, then close N: the survivor focus matches
    // the P-focused control focusing the same N and closing it.
    let run = |modal: bool| {
        let mut engine = engine();
        let roster = modal_local_roster();
        let (boot_focus, report_focus, first_subject) = if modal {
            ("win-x", "win-dlg", "win-dlg")
        } else {
            ("win-x", "win-a", "win-a")
        };
        let tiles: Vec<WindowFact> = roster[..3].to_vec();
        let seq = modal_boot_sequential(&mut engine, &tiles, roster.clone(), boot_focus);
        let (focus_reply, settlements) = run_batched(
            &mut engine,
            &observe(seq, roster.clone(), report_focus),
            &[BatchedCommand::new(1, modal_focus_dir_cmd(first_subject))],
        );
        assert_not_rejected(&settlements[0].disposition, "focus step");
        let landed = focus_target_id(&focus_reply).expect("focus step lands on a window");
        assert_ne!(landed, "win-dlg", "focus step leaves the dialog");
        // Confirm live N (native focus landed), then positive close
        // with known-empty foreground: the reply mints the MRU
        // survivor focus request.
        let _ = run_batched(&mut engine, &observe(seq + 1, roster.clone(), &landed), &[]);
        let survivors: Vec<WindowFact> = roster
            .into_iter()
            .filter(|f| f.window.0 != landed)
            .collect();
        let mut close = observe(seq + 2, survivors, "");
        close.closed = vec![WindowId(landed.clone())];
        close.foreground_known = true;
        let (close_reply, _settlements) = run_batched(&mut engine, &close, &[]);
        let survivor = focus_target_id(&close_reply);
        (landed, survivor)
    };
    let (modal_landed, modal_survivor) = run(true);
    let (control_landed, control_survivor) = run(false);
    assert_eq!(modal_landed, control_landed, "D->N lands where P->N lands");
    // Approved recency equivalence: each arm's survivor is its own
    // next most recent foreground excluding N - the dialog in the
    // modal arm, the root in the P arm.
    assert_eq!(
        modal_survivor,
        Some("win-dlg".to_owned()),
        "modal positive-close survivor is the dialog (actual={modal_survivor:?})"
    );
    assert_eq!(
        control_survivor,
        Some("win-a".to_owned()),
        "P positive-close survivor is the root (actual={control_survivor:?})"
    );
}

#[test]
fn modal_directional_obs_cross_focus_then_close_survivor() {
    // (c) cross-output: Focus D -> win-b on out-b, confirm live,
    // positive close with known-empty foreground. Survivors follow
    // each arm's recency (dialog modal, root P) unless the observed
    // same-display recency minting says otherwise - actual values
    // are asserted from the replies.
    let run = |modal: bool| -> (String, Option<String>) {
        let mut engine = engine();
        let roster = vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-b", 800),
            fact("win-x", "out-b", 900),
            modal_dlg("win-dlg", "out-a", 200, "win-a"),
        ];
        let report2 = |seq: u64, windows: Vec<WindowFact>, focused: &str| {
            let mut report = observe(seq, windows, focused);
            report.screens = vec![screen("out-a", 0), screen("out-b", 800)];
            report
        };
        let _ = run_batched(&mut engine, &report2(1, roster.clone(), "win-x"), &[]);
        let batch_focus = if modal { "win-dlg" } else { "win-a" };
        let focus_cmd = if modal {
            modal_focus_dir_cmd("win-dlg")
        } else {
            modal_focus_dir_cmd("win-a")
        };
        let (focus_reply, settlements) = run_batched(
            &mut engine,
            &report2(2, roster.clone(), batch_focus),
            &[BatchedCommand::new(1, focus_cmd)],
        );
        assert_not_rejected(&settlements[0].disposition, "cross focus step");
        let landed = focus_target_id(&focus_reply).expect("cross focus lands");
        assert_eq!(landed, "win-b", "cross-output focus lands on win-b");
        let _ = run_batched(&mut engine, &report2(3, roster.clone(), &landed), &[]);
        let survivors: Vec<WindowFact> = roster
            .into_iter()
            .filter(|f| f.window.0 != landed)
            .collect();
        let mut close = report2(4, survivors, "");
        close.closed = vec![WindowId(landed.clone())];
        close.foreground_known = true;
        let (close_reply, _settlements) = run_batched(&mut engine, &close, &[]);
        (landed, focus_target_id(&close_reply))
    };
    let (modal_landed, modal_survivor) = run(true);
    let (control_landed, control_survivor) = run(false);
    assert_eq!(modal_landed, control_landed, "both arms land on win-b");
    // Observed same-display recency minting: closing win-b on out-b
    // survivors win-x (out-b's remaining tile) in both arms - not
    // the dialog/root on out-a.
    assert_eq!(
        modal_survivor,
        Some("win-x".to_owned()),
        "modal cross-close survivor is win-x (actual={modal_survivor:?} control={control_survivor:?})"
    );
    assert_eq!(
        control_survivor,
        Some("win-x".to_owned()),
        "P cross-close survivor is win-x (actual={control_survivor:?})"
    );
}

#[test]
fn modal_directional_obs_cross_focus_then_stale_explicit_move_refuses() {
    // r2 blocker exact sequence: boot focus win-x (batch base),
    // [FocusDirectional(win-dlg, Right) crosses to win-b,
    //  MoveDirectional(win-dlg, Left)] - the stale explicit move
    // must refuse FocusMismatch, never steal focus back.
    let mut engine = engine();
    let roster = vec![
        fact("win-x", "out-a", 0),
        fact("win-a", "out-a", 100),
        fact("win-b", "out-b", 800),
        modal_dlg("win-dlg", "out-a", 200, "win-a"),
    ];
    let report2 = |seq: u64, windows: Vec<WindowFact>, focused: &str| {
        let mut report = observe(seq, windows, focused);
        report.screens = vec![screen("out-a", 0), screen("out-b", 800)];
        report
    };
    // Sequential admission X then A (A last on out-a), boot focus
    // win-x so batch_base_focus[out-a] = win-x.
    let tiles = [roster[0].clone(), roster[1].clone(), roster[2].clone()];
    for (i, tile) in tiles.iter().enumerate() {
        let _ = run_batched(
            &mut engine,
            &report2(i as u64 + 1, tiles[..=i].to_vec(), &tile.window.0.clone()),
            &[],
        );
    }
    let _ = run_batched(&mut engine, &report2(4, roster.clone(), "win-x"), &[]);
    let (reply, settlements) = run_batched(
        &mut engine,
        &report2(5, roster, "win-dlg"),
        &[
            BatchedCommand::new(1, modal_focus_dir_cmd("win-dlg")),
            BatchedCommand::new(2, modal_move_dir_left_cmd("win-dlg")),
        ],
    );
    assert_not_rejected(&settlements[0].disposition, "cross focus to win-b");
    assert!(
        command_was_rejected(&settlements[1].disposition),
        "stale explicit modal move refuses after in-batch focus win-b; got {:?}",
        settlements[1].disposition
    );
    assert_eq!(
        focus_target_id(&reply),
        Some("win-b".to_owned()),
        "focus stays on win-b, never stolen back (actual={:?})",
        focus_target_id(&reply)
    );
}

#[test]
fn modal_directional_obs_local_move_focus_then_stale_move_and_send_refuse() {
    // r2 local variant: [Move(win-dlg, Right), Focus(win-c on
    // out-b), stale Move/Send(win-dlg)] - the third command must
    // refuse. Slot 2 focuses another output so out-a's focus_leaf
    // keeps the root committed by the slot-1 local move.
    let run = |send: bool| {
        let mut engine = engine();
        let mut roster = modal_local_roster();
        roster.push(fact("win-c", "out-b", 800));
        let report2 = |seq: u64, windows: Vec<WindowFact>, focused: &str| {
            let mut report = observe(seq, windows, focused);
            report.screens = vec![screen("out-a", 0), screen("out-b", 800)];
            report
        };
        let tiles = roster[..4].to_vec();
        for (i, tile) in tiles.iter().enumerate() {
            let _ = run_batched(
                &mut engine,
                &report2(i as u64 + 1, tiles[..=i].to_vec(), &tile.window.0.clone()),
                &[],
            );
        }
        let mut seq = 5;
        let _ = run_batched(&mut engine, &report2(seq, roster.clone(), "win-x"), &[]);
        seq += 1;
        let (boot_reply, _) =
            run_batched(&mut engine, &report2(seq, roster.clone(), "win-dlg"), &[]);
        seq += 1;
        let home = modal_row(&boot_reply, "win-a").workspace.clone();
        let away = boot_reply
            .workspaces
            .iter()
            .find(|row| row.output.0 == "out-a" && row.id != home)
            .expect("away workspace on out-a")
            .id
            .clone();
        let third = if send {
            WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId("win-dlg".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: crate::directional::WorkspaceId(away),
                follow: false,
            }
        } else {
            modal_move_dir_left_cmd("win-dlg")
        };
        let (reply, settlements) = run_batched(
            &mut engine,
            &report2(seq, roster, "win-dlg"),
            &[
                BatchedCommand::new(1, modal_move_dir_cmd("win-dlg")),
                BatchedCommand::new(2, focus_cmd("win-c")),
                BatchedCommand::new(3, third),
            ],
        );
        assert_not_rejected(&settlements[0].disposition, "local modal move");
        assert_not_rejected(&settlements[1].disposition, "in-batch focus win-c");
        (reply, settlements)
    };
    for send in [false, true] {
        let (reply, settlements) = run(send);
        assert!(
            command_was_rejected(&settlements[2].disposition),
            "stale third command (send={send}) refuses; got {:?}",
            settlements[2].disposition
        );
        assert_eq!(
            focus_target_id(&reply),
            Some("win-c".to_owned()),
            "focus stays on win-c (send={send}, actual={:?})",
            focus_target_id(&reply)
        );
    }
}

#[test]
fn modal_directional_obs_repeated_modal_moves_succeed() {
    // [Move(win-dlg, Right), Move(win-dlg, Left)] same batch: both
    // succeed (cursor stays on the dialog) and the swap undoes.
    let mut engine = engine();
    let roster = modal_local_roster();
    let tiles: Vec<WindowFact> = roster[..3].to_vec();
    let mut seq = modal_boot_sequential(&mut engine, &tiles, roster.clone(), "win-x");
    let (before_reply, _) = run_batched(&mut engine, &observe(seq, roster.clone(), "win-dlg"), &[]);
    seq += 1;
    let (a_before, x_before) = (
        modal_frame(&before_reply, "win-a"),
        modal_frame(&before_reply, "win-x"),
    );
    let (reply, settlements) = run_batched(
        &mut engine,
        &observe(seq, roster, "win-dlg"),
        &[
            BatchedCommand::new(1, modal_move_dir_cmd("win-dlg")),
            BatchedCommand::new(2, modal_move_dir_left_cmd("win-dlg")),
        ],
    );
    assert_not_rejected(&settlements[0].disposition, "first modal move");
    assert_not_rejected(
        &settlements[1].disposition,
        "repeated modal move succeeds via dialog cursor",
    );
    assert_eq!(
        focus_target_id(&reply),
        Some("win-dlg".to_owned()),
        "focus stays on the dialog after repeated moves"
    );
    let (a_after, x_after) = (modal_frame(&reply, "win-a"), modal_frame(&reply, "win-x"));
    let same_order = if a_before.x != x_before.x {
        (a_after.x - x_after.x).signum() == (a_before.x - x_before.x).signum()
    } else {
        (a_after.y - x_after.y).signum() == (a_before.y - x_before.y).signum()
    };
    assert!(
        same_order,
        "right then left restores win-a/win-x order: before a={a_before:?} x={x_before:?}, after a={a_after:?} x={x_after:?}"
    );
}
#[test]
fn modal_directional_obs_followon_send_and_float_match_d_baseline() {
    // (b) Follow-ons after the modal move act on the dialog, exactly
    // as in a separate D-focused report with no move: Send moves the
    // dialog's row to the target workspace; ToggleFloat names the
    // dialog in its result.
    let run = |after_move: bool, send: bool| -> Vec<String> {
        let mut engine = engine();
        let roster = modal_local_roster();
        let tiles: Vec<WindowFact> = roster[..3].to_vec();
        let boot_focus = "win-x";
        let mut seq = modal_boot_sequential(&mut engine, &tiles, roster.clone(), boot_focus);
        let (boot_reply, _) =
            run_batched(&mut engine, &observe(seq, roster.clone(), "win-dlg"), &[]);
        seq += 1;
        let home = modal_row(&boot_reply, "win-a").workspace.clone();
        let away = boot_reply
            .workspaces
            .iter()
            .find(|row| row.output.0 == "out-a" && row.id != home)
            .expect("away workspace on out-a")
            .id
            .clone();
        let follow_on = if send {
            WorldCommand::Send {
                window: crate::directional::WindowSubject::CurrentFocus,
                target_output: OutputId("out-a".to_owned()),
                target_workspace: crate::directional::WorkspaceId(away.clone()),
                follow: false,
            }
        } else {
            toggle_current_float()
        };
        let commands = if after_move {
            vec![
                BatchedCommand::new(1, modal_move_dir_cmd("win-dlg")),
                BatchedCommand::new(2, follow_on),
            ]
        } else {
            vec![BatchedCommand::new(1, follow_on)]
        };
        let (reply, settlements) =
            run_batched(&mut engine, &observe(seq, roster, "win-dlg"), &commands);
        if send {
            let mut acted: Vec<String> = reply
                .windows
                .iter()
                .filter(|row| row.workspace == away)
                .map(|row| row.lifetime.0.clone())
                .collect();
            acted.sort();
            acted
        } else {
            let disposition = &settlements[settlements.len() - 1].disposition;
            match disposition {
                CommandDisposition::Executed(Some(CommandResult::Float { window, .. })) => {
                    vec![window.0.clone()]
                }
                other => panic!("expected float settlement, got {other:?}"),
            }
        }
    };
    for send in [true, false] {
        let modal_acted = run(true, send);
        let baseline_acted = run(false, send);
        assert!(
            !modal_acted.is_empty(),
            "follow-on {send} acted on a window"
        );
        assert_eq!(
            modal_acted, baseline_acted,
            "follow-on send={send} after the modal move matches the D-focused baseline"
        );
    }
    assert_eq!(
        run(true, false),
        vec!["win-dlg".to_owned()],
        "toggle float after the move acts on the dialog"
    );
}
#[test]
fn modal_directional_obs_close_after_move_subject_matches_controls() {
    // (d) Positive close of the dialog after the move: an
    // observation first confirms D foreground in every arm, then
    // the close report (known-empty foreground) mints the survivor
    // focus request. Same as no-move: both survivors are win-x.
    let run = |do_move: bool| {
        let mut engine = engine();
        let roster = modal_local_roster();
        let mut seq = 1;
        let _boot = boot_modal(&mut engine, roster.clone(), "win-x");
        seq += 1;
        if do_move {
            let (_r, settlements) = run_batched(
                &mut engine,
                &observe(seq, roster.clone(), "win-dlg"),
                &[BatchedCommand::new(1, modal_move_dir_cmd("win-dlg"))],
            );
            assert_not_rejected(&settlements[0].disposition, "move step");
        }
        seq += 1;
        let _ = run_batched(&mut engine, &observe(seq, roster.clone(), "win-dlg"), &[]);
        let survivors: Vec<WindowFact> = roster
            .into_iter()
            .filter(|f| f.window.0 != "win-dlg")
            .collect();
        seq += 1;
        let mut close = observe(seq, survivors, "");
        close.closed = vec![WindowId("win-dlg".to_owned())];
        close.foreground_known = true;
        let (close_reply, _settlements) = run_batched(&mut engine, &close, &[]);
        (
            focus_target_id(&close_reply),
            engine.tx(|tx| tx.execution_subject()),
        )
    };
    let (modal_target, modal_subject) = run(true);
    let (no_move_target, no_move_subject) = run(false);
    assert_eq!(
        modal_target,
        Some("win-x".to_owned()),
        "modal-move dialog-close survivor is win-x (actual={modal_target:?})"
    );
    assert_eq!(
        no_move_target,
        Some("win-x".to_owned()),
        "no-move dialog-close survivor is win-x (actual={no_move_target:?})"
    );
    assert_eq!(
        modal_subject, no_move_subject,
        "post-close subject matches no-move control (modal={modal_subject:?} no_move={no_move_subject:?})"
    );
}

#[test]
fn modal_directional_obs_workspace_switch_return_matches_no_move() {
    // (e) Switch away and back after the move, with unique
    // increasing command seqs and known-empty foreground on both
    // switch reports (no preselected return focus): both
    // transitions land on the real replies, and the minted return
    // focus matches the no-move control.
    let run = |do_move: bool| {
        let mut engine = engine();
        let roster = modal_local_roster();
        let boot = boot_modal(&mut engine, roster.clone(), "win-x").0;
        let home = modal_row(&boot, "win-a").workspace.clone();
        let away = boot
            .workspaces
            .iter()
            .find(|row| row.output.0 == "out-a" && row.id != home)
            .expect("away workspace on out-a")
            .id
            .clone();
        let select = |workspace: &str| WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
        };
        let logical_view = |reply: &WorldReplyV4| {
            reply
                .outputs
                .iter()
                .find(|row| row.output.0 == "out-a")
                .expect("out-a row")
                .logical_view
                .clone()
        };
        let mut seq = 1;
        seq += 1;
        if do_move {
            let (_r, settlements) = run_batched(
                &mut engine,
                &observe(seq, roster.clone(), "win-dlg"),
                &[BatchedCommand::new(1, modal_move_dir_cmd("win-dlg"))],
            );
            assert_not_rejected(&settlements[0].disposition, "move step");
        } else {
            // Identical seq-2 D-foreground observation, no command:
            // both arms share the same foreground/recency stack.
            let _ = run_batched(&mut engine, &observe(seq, roster.clone(), "win-dlg"), &[]);
        }
        seq += 1;
        let (away_reply, away_settlements) = run_batched(
            &mut engine,
            &observe(seq, roster.clone(), ""),
            &[BatchedCommand::new(2, select(&away))],
        );
        assert_not_rejected(&away_settlements[0].disposition, "switch away");
        assert!(
            !matches!(
                away_settlements[0].disposition,
                CommandDisposition::AlreadyConsumed
            ),
            "switch away executed, not consumed: {:?}",
            away_settlements[0].disposition
        );
        assert_eq!(
            logical_view(&away_reply),
            Some(away.clone()),
            "away transition lands on the away workspace"
        );
        seq += 1;
        let (back_reply, back_settlements) = run_batched(
            &mut engine,
            &observe(seq, roster, ""),
            &[BatchedCommand::new(3, select(&home))],
        );
        assert_not_rejected(&back_settlements[0].disposition, "switch back");
        assert!(
            !matches!(
                back_settlements[0].disposition,
                CommandDisposition::AlreadyConsumed
            ),
            "switch back executed, not consumed: {:?}",
            back_settlements[0].disposition
        );
        assert_eq!(
            logical_view(&back_reply),
            Some(home.clone()),
            "return transition lands back on the home workspace"
        );
        (
            focus_target_id(&back_reply),
            engine.tx(|tx| tx.execution_subject()),
        )
    };
    let (modal_focus, modal_subject) = run(true);
    let (control_focus, control_subject) = run(false);
    assert_eq!(
        modal_focus,
        Some("win-dlg".to_owned()),
        "workspace return remembers the dialog observed at seq 2 (actual={modal_focus:?} control={control_focus:?})"
    );
    assert_eq!(
        modal_focus, control_focus,
        "return focus matches the aligned no-move control (modal={modal_focus:?} control={control_focus:?})"
    );
    assert_eq!(
        modal_subject, control_subject,
        "return subject matches the no-move control (modal={modal_subject:?} control={control_subject:?})"
    );
}

#[test]
fn modal_combo_host_owned_x_attached_focus_move_send() {
    // Four combos of host_owned x attached_modal_dialogs. Directional
    // focus/move act on the dialog's root win-a only when attached;
    // otherwise the dialog is an ordinary float. Send redirects to
    // the root only when !host_owned, independent of attached.
    for host_owned in [false, true] {
        for attached_modal_dialogs in [false, true] {
            let (mut engine, boot_reply, roster) =
                modal_combo_boot(host_owned, attached_modal_dialogs);
            let (a_before, b_before) = (
                modal_frame(&boot_reply, "win-a"),
                modal_frame(&boot_reply, "win-b"),
            );
            let (reply, settlements) = run_batched(
                &mut engine,
                &modal_combo_report(2, roster.clone(), "win-dlg", host_owned),
                &[BatchedCommand::new(1, modal_focus_dir_cmd("win-dlg"))],
            );
            assert_not_rejected(
                &settlements[0].disposition,
                "combo directional focus (host_owned={host_owned} attached={attached_modal_dialogs})",
            );
            if attached_modal_dialogs {
                assert_eq!(
                    focus_target_id(&reply),
                    Some("win-b".to_owned()),
                    "attached focus acts on the root's tiled neighbour (host_owned={host_owned})"
                );
            } else {
                assert_ne!(
                    focus_target_id(&reply).as_deref(),
                    Some("win-b"),
                    "unattached focus stays off the parent's tiled neighbour (host_owned={host_owned})"
                );
            }
            assert_eq!(
                modal_frame(&reply, "win-a"),
                a_before,
                "focus never reseats the parent tile (host_owned={host_owned} attached={attached_modal_dialogs})"
            );
            assert_eq!(
                modal_frame(&reply, "win-b"),
                b_before,
                "focus never reseats the neighbour tile (host_owned={host_owned} attached={attached_modal_dialogs})"
            );
        }
        for attached_modal_dialogs in [false, true] {
            let (mut engine, boot_reply, roster) =
                modal_combo_boot(host_owned, attached_modal_dialogs);
            let (a_before, b_before) = (
                modal_frame(&boot_reply, "win-a"),
                modal_frame(&boot_reply, "win-b"),
            );
            // The boot reply may publish no dialog frame at all; the
            // move's effect is the settlement rect or the after frame.
            let dlg_before = modal_row(&boot_reply, "win-dlg")
                .effective_frame
                .or(modal_row(&boot_reply, "win-dlg").allocation);
            let (reply, settlements) = run_batched(
                &mut engine,
                &modal_combo_report(2, roster.clone(), "win-dlg", host_owned),
                &[BatchedCommand::new(1, modal_move_dir_cmd("win-dlg"))],
            );
            assert_not_rejected(
                &settlements[0].disposition,
                "combo directional move (host_owned={host_owned} attached={attached_modal_dialogs})",
            );
            let (a_after, b_after) = (modal_frame(&reply, "win-a"), modal_frame(&reply, "win-b"));
            if attached_modal_dialogs {
                assert_eq!(
                    focus_target_id(&reply),
                    Some("win-dlg".to_owned()),
                    "attached move keeps wire focus on the dialog (host_owned={host_owned})"
                );
                let flipped = if a_before.x != b_before.x {
                    (a_after.x - b_after.x).signum() != (a_before.x - b_before.x).signum()
                } else {
                    (a_after.y - b_after.y).signum() != (a_before.y - b_before.y).signum()
                };
                assert!(
                    flipped,
                    "attached move swaps the parent and neighbour tiles (host_owned={host_owned}): before a={a_before:?} b={b_before:?}, after a={a_after:?} b={b_after:?}"
                );
            } else {
                assert_eq!(
                    a_after, a_before,
                    "unattached move leaves the parent tile in place (host_owned={host_owned})"
                );
                assert_eq!(
                    b_after, b_before,
                    "unattached move leaves the neighbour tile in place (host_owned={host_owned})"
                );
                let dlg_rect = match &settlements[0].disposition {
                    CommandDisposition::Executed(Some(CommandResult::Directional {
                        rect, ..
                    })) => *rect,
                    other => panic!("expected directional result, got {other:?}"),
                };
                let dlg_after = modal_row(&reply, "win-dlg")
                    .effective_frame
                    .or(modal_row(&reply, "win-dlg").allocation)
                    .or(dlg_rect);
                assert!(
                    dlg_after.is_some() && dlg_after != dlg_before,
                    "unattached move changes the dialog's own frame (host_owned={host_owned}): before={dlg_before:?} after={dlg_after:?}"
                );
            }
        }
        for attached_modal_dialogs in [false, true] {
            let (mut engine, boot_reply, roster) =
                modal_combo_boot(host_owned, attached_modal_dialogs);
            let (a_home, b_home, c_home, dlg_home) = (
                modal_row(&boot_reply, "win-a").workspace.clone(),
                modal_row(&boot_reply, "win-b").workspace.clone(),
                modal_row(&boot_reply, "win-c").workspace.clone(),
                modal_row(&boot_reply, "win-dlg").workspace.clone(),
            );
            let (reply, settlements) = run_batched(
                &mut engine,
                &modal_combo_report(2, roster, "win-dlg", host_owned),
                &[BatchedCommand::new(
                    1,
                    WorldCommand::SendDirectional {
                        window: crate::directional::WindowSubject::Window(WindowId(
                            "win-dlg".to_owned(),
                        )),
                        direction: crate::directional::Direction::Right,
                        follow: false,
                    },
                )],
            );
            assert_not_rejected(
                &settlements[0].disposition,
                "combo send (host_owned={host_owned} attached={attached_modal_dialogs})",
            );
            assert_eq!(
                modal_row(&reply, "win-b").workspace,
                b_home,
                "send never moves the neighbour (host_owned={host_owned} attached={attached_modal_dialogs})"
            );
            if host_owned {
                assert_eq!(
                    modal_row(&reply, "win-dlg").workspace,
                    c_home,
                    "host-owned send moves the commanded dialog itself (attached={attached_modal_dialogs})"
                );
                assert_eq!(
                    modal_row(&reply, "win-a").workspace,
                    a_home,
                    "host-owned send does not redirect to the root (attached={attached_modal_dialogs})"
                );
            } else {
                assert_eq!(
                    modal_row(&reply, "win-a").workspace,
                    c_home,
                    "non-host-owned send redirects to the root (attached={attached_modal_dialogs})"
                );
                assert_eq!(
                    modal_row(&reply, "win-dlg").workspace,
                    dlg_home,
                    "non-host-owned send leaves the dialog homed behind the redirected root (attached={attached_modal_dialogs})"
                );
            }
        }
    }
}
