//! Raw observation capture regressions (unit 6 sub-increment 4a): the v4
//! intake stages the verbatim observation boundary before any
//! classification, intent ingestion consumes the staged capture before the
//! classifier runs, and capture never mutates retained routing state.

use std::collections::{BTreeMap, BTreeSet};

use crate::connection::{HostCapabilities, RawSettingValue};
use crate::directional::{OutputId, WindowId, WorkspaceId};
use crate::gesture::{GestureIngress, GestureKind, GesturePhase};
use crate::ids::{CorrelationId, OwnerId};
use crate::intent_data::{IntentData, encode_intent_data};
use crate::seed::EngineWindow;
use crate::session::DomainKey;
use crate::world_engine::{
    EventIssue, ExcludedIntent, RetainedTransfer, StagedDomain, StagedObservation, WorldEngine,
};
use crate::world_gesture::GestureOutcome;
use crate::world_members::MemberState;
use crate::world_report::{
    ArrivalBracket, ArrivalLocation, AttemptLaneV4, AttemptOutcome, AuthorityScope, EffectCause,
    FocusFeedback, FocusRequestCause, FrameAttempt, FrameSetter, HeldAttemptRow, HeldNativeRow,
    HeldScreenRow, HeldWindowRow, HoldReason, IntentRecord, LastWritePath, MemberAttempt,
    NativeCreationAttempt, NativeObservation, NativeOccupancy, NativeWorkspaceFact, OneShotEffect,
    OutputIdentity, PresentationIngressV4, PresentationRowV4, RenderTarget, RendererInput,
    RowDiagnostic, RowDiagnosticKind, RowDiagnosticLane, ScopeAuthority, ScreenReport,
    StateAttempt, StateProperty, SwitchOutcome, TransferKind, TransferTarget, ViewAttempt, ViewRef,
    VisibilityAttempt, VisibilityFact, VisibilityReason, VisibilitySample, WORLD_CONTRACT_VERSION,
    WarpRequest, WindowDesire, WindowFact, WorkspaceRef, WorldCommand, WorldReplyV4, WorldReportV4,
};
use crate::world_selection::{
    FrozenArrivalMember, RetainedSelection, SelectionScope, SelectionTarget, SwitchMember,
    SwitchMemberVerdict,
};
use crate::world_state::{RetainedStateBinding, RetainedStateTarget};
use crate::world_transaction::WorldTransaction;
use crate::world_v4_support_tests::{fact, float_fact, rect, screen};

fn engine() -> WorldEngine {
    WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation")
}

fn diag(output: &str, row: RowDiagnosticLane, id: Option<&str>) -> RowDiagnostic {
    RowDiagnostic {
        scope: AuthorityScope::Output(OutputId(output.to_owned())),
        row,
        id: id.map(str::to_owned),
        kind: RowDiagnosticKind::InvalidFact,
    }
}

fn held_screen_row(output: &str, ordinal: usize) -> HeldScreenRow {
    HeldScreenRow {
        output: OutputId(output.to_owned()),
        ordinal,
        diagnostic: diag(output, RowDiagnosticLane::Screen, Some(output)),
    }
}

fn held_window_row(window: &str, output: &str, ordinal: usize) -> HeldWindowRow {
    HeldWindowRow {
        window: WindowId(window.to_owned()),
        ordinal,
        output: Some(OutputId(output.to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    }
}

fn held_native_row(output: &str, ordinal: usize) -> HeldNativeRow {
    HeldNativeRow {
        output: OutputId(output.to_owned()),
        ordinal,
        order_len: 0,
        diagnostic: diag(output, RowDiagnosticLane::Native, None),
    }
}

fn held_frame_row(ordinal: usize) -> HeldAttemptRow {
    HeldAttemptRow {
        lane: AttemptLaneV4::Frame,
        ordinal,
        identity: Vec::new(),
        has_native_ref: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    }
}

fn held_member_row(ordinal: usize) -> HeldAttemptRow {
    HeldAttemptRow {
        lane: AttemptLaneV4::Member,
        ordinal,
        identity: vec!["win-a".to_owned()],
        has_native_ref: false,
        diagnostic: Some(diag("out-a", RowDiagnosticLane::Attempt, Some("win-a"))),
        kind: RowDiagnosticKind::InvalidFact,
    }
}

fn native_row(output: &str) -> NativeObservation {
    NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: vec![format!("native-{output}-0")],
        current_native: Some(format!("native-{output}-0")),
        occupancy: vec![NativeOccupancy {
            native: format!("native-{output}-0"),
            count: None,
        }],
        current_known: true,
        detached_current: None,
    }
}

fn gesture_row() -> GestureIngress {
    GestureIngress {
        id: 7,
        window: WindowId("win-a".to_owned()),
        kind: GestureKind::Move,
        cursor: Some((10, 20)),
        start_cursor: None,
        phase: GesturePhase::Started,
        esc: false,
        modal_move: true,
        start_frame: rect(0, 0, 40, 90),
    }
}

fn frame_row(window: &str) -> FrameAttempt {
    FrameAttempt {
        window: WindowId(window.to_owned()),
        target: rect(0, 0, 40, 90),
        disposition: FrameSetter::Accepted,
        readback: None,
        dpi_before: None,
        dpi_after: None,
        attempt_id: 11,
        attempt_ms: Some(11),
        purpose: crate::world_report::FramePurpose::Layout,
    }
}

fn member_row(operation: &str, window: &str) -> MemberAttempt {
    MemberAttempt {
        operation_id: operation.to_owned(),
        window: WindowId(window.to_owned()),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: "ws-9".to_owned(),
        disposition: FrameSetter::Accepted.into(),
        pre: None,
        post: Some(WorkspaceRef::Logical {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId("ws-9".to_owned()),
        }),
        attempt_ms: 12,
    }
}

fn view_row(operation: &str) -> ViewAttempt {
    ViewAttempt {
        operation_id: operation.to_owned(),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: "ws-1".to_owned(),
        disposition: FrameSetter::Accepted,
        pre: None,
        post: None,
        baseline: None,
        attempt_ms: 13,
        post_member: None,
    }
}

fn creation_row(operation: &str, workspace: &str, output: &str) -> NativeCreationAttempt {
    NativeCreationAttempt {
        operation_id: operation.to_owned(),
        logical_workspace: workspace.to_owned(),
        target_output: OutputId(output.to_owned()),
        setter: FrameSetter::Accepted,
        order_before: vec![format!("native-{output}-0")],
        order_after: vec![format!("native-{output}-0")],
        created_native: None,
        attempt_ms: 15,
    }
}

fn state_row(window: &str, property: StateProperty) -> StateAttempt {
    StateAttempt {
        window: WindowId(window.to_owned()),
        property,
        target: true,
        revision: 1,
        disposition: FrameSetter::Accepted,
        pre: Some(false),
        post: Some(false),
        attempt_ms: 16,
    }
}

fn feedback_row(id: &str, target: &str) -> FocusFeedback {
    FocusFeedback {
        id: id.to_owned(),
        target: Some(WindowId(target.to_owned())),
        revision: 1,
        disposition: crate::world_report::FocusDisposition::Called {
            setter: crate::world_report::FrameSetter::Accepted,
            reason: VisibilityReason::Empty,
        },
        pre: None,
        post: None,
        foreground_proven: false,
        arrival: Vec::<ArrivalBracket>::new(),
        attempt_ms: 17,
    }
}

fn record(win: &str, data: &str) -> IntentRecord {
    IntentRecord {
        win: WindowId(win.to_owned()),
        data: data.to_owned(),
    }
}

fn float_true() -> String {
    encode_intent_data(&IntentData::new(Some(true), None))
}

fn tile_false() -> String {
    encode_intent_data(&IntentData::new(Some(false), None))
}

fn stage_v4_ingested(engine: &mut WorldEngine, report: &WorldReportV4) {
    let observation = WorldEngine::capture_observation_v4(report);
    engine.tx(|tx| tx.ingest_staged_intent(&observation));
    engine.tx(|tx| tx.stage_facts_v4(report));
}

#[test]
fn restage_after_command_mutation_does_not_reingest() {
    let mut subject = engine();
    let mut report = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        Vec::new(),
    );
    report.intent_records = vec![record("win-a", &float_true())];
    stage_v4_ingested(&mut subject, &report);
    let win = WindowId("win-a".to_owned());
    assert!(subject.world.intent.pending_intent.contains_key(&win));
    // Command mutation clears the imported intent and records its own
    // save, mirroring the sticky probes before their restage.
    subject.world.intent.pending_intent.remove(&win);
    subject.world.intent.intent_conflicts.remove(&win);
    let save = IntentData::new(Some(false), None);
    subject
        .world
        .intent
        .intent_desired
        .insert(win.clone(), Some(save.clone()));
    // Restaging the same report (still carrying the import row) must
    // not re-add pending, latch a conflict, or disturb the command's
    // saved state.
    subject.tx(|tx| tx.stage_facts_v4(&report));
    assert!(
        !subject.world.intent.pending_intent.contains_key(&win),
        "restage must not reingest cleared intent"
    );
    assert!(!subject.world.intent.intent_conflicts.contains(&win));
    assert_eq!(
        subject
            .world
            .intent
            .intent_desired
            .get(&win)
            .and_then(|e| e.as_ref()),
        Some(&save)
    );
    // Classification still runs against the command-cleared ledgers:
    // with no pending float the fact classifies tiled.
    assert!(
        !subject
            .world
            .staged
            .derived
            .get(&win)
            .expect("classified")
            .floating
    );
}

/// Classification-only restage parity: `restage_classification` rebuilds
/// exactly what the intake staged (diagnostics, homing, facts, derived)
/// from the retained effective rows, conserves the raw/effective
/// distinction (raw keeps the original conflicted row, effective the
/// capability-graded hold), and never reingests intent the command side
/// already cleared. Managed-gated host so the v4 leg actually grades.
#[test]
fn restage_classification_matches_intake_and_conserves_effective() {
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            fullscreen: true,
            maximize: true,
            native_sticky: true,
            above: true,
            unavailable_facts: vec![crate::connection::FactName::Managed],
            ..Default::default()
        },
    )
    .expect("generation");
    let mut v4report = v4_report(1, vec![fact("win-a", "out-a", 0)], Vec::new());
    v4report.intent_records = vec![record("win-a", &float_true())];
    stage_v4_ingested(&mut engine, &v4report);
    let win = WindowId("win-a".to_owned());
    // Raw/effective conservation straight from intake.
    assert_eq!(engine.world.staged.observation.raw_windows.len(), 1);
    assert!(
        engine.world.staged.effective_windows.is_empty(),
        "graded conflict leaves no effective row"
    );
    assert!(
        engine
            .world
            .staged
            .held_windows
            .iter()
            .any(|held| held.window == win),
        "graded conflict retained as held"
    );
    // Exactly-once ingestion at intake.
    assert!(engine.world.intent.pending_intent.contains_key(&win));
    let diagnostics = engine.world.staged.diagnostics.clone();
    let homing = engine.world.staged.homing.clone();
    let effective = engine.world.staged.effective_windows.clone();
    let held_windows = engine.world.staged.held_windows.clone();
    let facts = engine.world.staged.facts.clone();
    let derived = engine.world.staged.derived.clone();
    // Clean restage first: with untouched ledgers the rebuild must
    // reproduce the intake exactly.
    engine.tx(|tx| tx.restage_classification());
    assert_eq!(
        engine.world.staged.diagnostics, diagnostics,
        "diagnostics parity"
    );
    assert_eq!(engine.world.staged.homing, homing, "homing parity");
    assert_eq!(
        engine.world.staged.effective_windows, effective,
        "effective parity"
    );
    assert_eq!(
        engine.world.staged.held_windows, held_windows,
        "held parity"
    );
    assert_eq!(engine.world.staged.facts, facts, "facts parity");
    assert_eq!(engine.world.staged.derived, derived, "derived parity");
    assert!(
        engine.world.intent.pending_intent.contains_key(&win),
        "clean restage keeps ingested intent"
    );
    // Command-side mutation mirrors the sticky probes: clear the
    // imported intent, record the command's own save. The restage
    // must follow the cleared ledgers (no pending float classifies
    // tiled) and must not resurrect the cleared import row.
    engine.world.intent.pending_intent.remove(&win);
    engine.world.intent.intent_conflicts.remove(&win);
    let save = IntentData::new(Some(false), None);
    engine
        .world
        .intent
        .intent_desired
        .insert(win.clone(), Some(save.clone()));
    engine.tx(|tx| tx.restage_classification());
    assert!(
        engine
            .world
            .staged
            .held_windows
            .iter()
            .any(|held| held.window == win),
        "restage retains the graded hold"
    );
    assert!(
        !engine.world.staged.facts.contains_key(&win),
        "held conflict stages no fact"
    );
    assert!(
        !engine.world.intent.pending_intent.contains_key(&win),
        "restage must not reingest cleared intent"
    );
    assert!(!engine.world.intent.intent_conflicts.contains(&win));
    assert_eq!(
        engine
            .world
            .intent
            .intent_desired
            .get(&win)
            .and_then(|e| e.as_ref()),
        Some(&save)
    );
}

/// Every raw observation lane with at least two distinct rows per
/// order-sensitive lane. Shared by the v4 intake constructor so the
/// boundaries cannot drift.
struct RichLanes {
    windows: Vec<WindowFact>,
    closed: Vec<WindowId>,
    native: Vec<NativeObservation>,
    held_screens: Vec<HeldScreenRow>,
    held_windows: Vec<HeldWindowRow>,
    held_native: Vec<HeldNativeRow>,
    held_attempts: Vec<HeldAttemptRow>,
    cursor: Option<(i32, i32)>,
    cursor_hit: Option<WindowId>,
    focused: String,
    action_foreground: Option<OutputId>,
    action_cached: Option<OutputId>,
    action_outputs: Vec<OutputId>,
    primary: Option<OutputId>,
    gesture: Option<GestureIngress>,
    monotonic: u64,
    frames: Vec<FrameAttempt>,
    member: Vec<MemberAttempt>,
    view: Vec<ViewAttempt>,
    creation: Vec<NativeCreationAttempt>,
    state: Vec<StateAttempt>,
    feedback: Vec<FocusFeedback>,
    records: Vec<IntentRecord>,
}

fn rich_lanes() -> RichLanes {
    RichLanes {
        windows: vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
        closed: vec![
            WindowId("win-gone".to_owned()),
            WindowId("win-old".to_owned()),
        ],
        native: vec![native_row("out-a"), native_row("out-b")],
        // Held ordinals retain original report positions: valid rows
        // precede held rows in each lane. Valid and held native rows
        // share one per-output namespace, so with three screens the two
        // valid rows take out-a/out-b and the single held row takes
        // out-c; every other held lane witnesses two-row ordering.
        held_screens: vec![held_screen_row("out-h1", 3), held_screen_row("out-h2", 4)],
        held_windows: vec![
            held_window_row("win-h1", "out-a", 2),
            held_window_row("win-h2", "out-b", 3),
        ],
        held_native: vec![held_native_row("out-c", 2)],
        // Held property attempt ordinals index the shared propertyAttempts
        // array across all property kinds (10 valid + 2 held = 12).
        held_attempts: vec![held_frame_row(2), held_member_row(5)],
        cursor: Some((10, 20)),
        cursor_hit: Some(WindowId("win-a".to_owned())),
        focused: "win-a".to_owned(),
        action_foreground: Some(OutputId("out-a".to_owned())),
        action_cached: Some(OutputId("out-b".to_owned())),
        action_outputs: vec![
            OutputId("out-a".to_owned()),
            OutputId("out-b".to_owned()),
            OutputId("out-c".to_owned()),
        ],
        primary: Some(OutputId("out-a".to_owned())),
        gesture: Some(gesture_row()),
        monotonic: 1234,
        frames: vec![frame_row("win-a"), frame_row("win-b")],
        member: vec![member_row("op-11", "win-a"), member_row("op-12", "win-b")],
        view: vec![view_row("op-view-1"), view_row("op-view-2")],
        creation: vec![
            creation_row("op-native-1", "ws-1", "out-a"),
            creation_row("op-native-2", "ws-2", "out-b"),
        ],
        state: vec![
            state_row("win-a", StateProperty::Sticky),
            state_row("win-b", StateProperty::Maximized),
        ],
        feedback: vec![feedback_row("ff-1", "win-a"), feedback_row("ff-2", "win-b")],
        records: vec![
            record("win-a", &float_true()),
            record("win-b", &tile_false()),
        ],
    }
}

/// Exact conservation: every capture field equals the source lane.
/// Whole-vector equality fails on any omission or order reversal; every
/// order-sensitive lane carries at least two distinct rows.
fn assert_conservation(captured: &StagedObservation, lanes: &RichLanes, seq: u64) {
    assert!(captured.inventory_complete);
    assert_eq!(captured.observation_seq, seq);
    assert_eq!(captured.raw_windows, lanes.windows);
    assert_eq!(
        captured
            .raw_windows
            .iter()
            .map(|fact| fact.window.0.clone())
            .collect::<Vec<_>>(),
        vec!["win-a".to_owned(), "win-b".to_owned()]
    );
    assert_eq!(captured.closed, lanes.closed);
    assert_eq!(
        captured
            .closed
            .iter()
            .map(|id| id.0.clone())
            .collect::<Vec<_>>(),
        vec!["win-gone".to_owned(), "win-old".to_owned()]
    );
    assert_eq!(captured.native, lanes.native);
    assert_eq!(
        captured
            .native
            .iter()
            .map(|row| row.output.0.clone())
            .collect::<Vec<_>>(),
        vec!["out-a".to_owned(), "out-b".to_owned()]
    );
    assert_eq!(captured.cursor, lanes.cursor);
    assert_eq!(captured.cursor_hit, lanes.cursor_hit);
    assert_eq!(captured.focused_global, lanes.focused);
    assert_eq!(captured.action_foreground, lanes.action_foreground);
    assert_eq!(captured.action_cached, lanes.action_cached);
    assert_eq!(captured.action_outputs, lanes.action_outputs);
    assert_eq!(
        captured
            .action_outputs
            .iter()
            .map(|out| out.0.clone())
            .collect::<Vec<_>>(),
        vec!["out-a".to_owned(), "out-b".to_owned(), "out-c".to_owned()]
    );
    assert_eq!(captured.primary_output, lanes.primary);
    assert_eq!(captured.gesture, lanes.gesture);
    assert_eq!(captured.monotonic_ms, lanes.monotonic);
    let canonical_frames: Vec<crate::world_attempts::PropertyAttempt> = captured
        .property_attempts
        .iter()
        .filter(|attempt| attempt.as_frame().is_some())
        .cloned()
        .collect();
    assert_eq!(
        canonical_frames,
        lanes
            .frames
            .iter()
            .map(crate::world_attempts::PropertyAttempt::from_frame_attempt)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        canonical_frames
            .iter()
            .filter_map(crate::world_attempts::PropertyAttempt::as_frame)
            .map(|evidence| evidence.window.0.clone())
            .collect::<Vec<_>>(),
        vec!["win-a".to_owned(), "win-b".to_owned()]
    );
    let canonical_members: Vec<crate::world_attempts::PropertyAttempt> = captured
        .property_attempts
        .iter()
        .filter(|attempt| attempt.as_member().is_some())
        .cloned()
        .collect();
    assert_eq!(
        canonical_members,
        lanes
            .member
            .iter()
            .map(crate::world_attempts::PropertyAttempt::from_member_attempt)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        canonical_members
            .iter()
            .filter_map(crate::world_attempts::PropertyAttempt::as_member)
            .map(|evidence| evidence.operation_id.clone())
            .collect::<Vec<_>>(),
        vec!["op-11".to_owned(), "op-12".to_owned()]
    );
    let canonical_views: Vec<crate::world_attempts::PropertyAttempt> = captured
        .property_attempts
        .iter()
        .filter(|attempt| attempt.as_view().is_some())
        .cloned()
        .collect();
    assert_eq!(
        canonical_views,
        lanes
            .view
            .iter()
            .map(crate::world_attempts::PropertyAttempt::from_view_attempt)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        canonical_views
            .iter()
            .filter_map(crate::world_attempts::PropertyAttempt::as_view)
            .map(|evidence| evidence.operation_id.clone())
            .collect::<Vec<_>>(),
        vec!["op-view-1".to_owned(), "op-view-2".to_owned()]
    );
    assert_eq!(captured.creation_attempts, lanes.creation);
    assert_eq!(
        captured
            .creation_attempts
            .iter()
            .map(|row| row.operation_id.clone())
            .collect::<Vec<_>>(),
        vec!["op-native-1".to_owned(), "op-native-2".to_owned()]
    );
    let canonical_states: Vec<crate::world_attempts::PropertyAttempt> = captured
        .property_attempts
        .iter()
        .filter(|attempt| attempt.as_state().is_some())
        .cloned()
        .collect();
    assert_eq!(
        canonical_states,
        lanes
            .state
            .iter()
            .map(crate::world_attempts::PropertyAttempt::from_state_attempt)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        canonical_states
            .iter()
            .filter_map(crate::world_attempts::PropertyAttempt::as_state)
            .map(|evidence| evidence.window.0.clone())
            .collect::<Vec<_>>(),
        vec!["win-a".to_owned(), "win-b".to_owned()]
    );
    assert_eq!(captured.focus_feedback, lanes.feedback);
    assert_eq!(
        captured
            .focus_feedback
            .iter()
            .map(|row| row.id.clone())
            .collect::<Vec<_>>(),
        vec!["ff-1".to_owned(), "ff-2".to_owned()]
    );
    assert_eq!(captured.intent_records, lanes.records);
    assert_eq!(
        captured
            .intent_records
            .iter()
            .map(|row| row.win.0.clone())
            .collect::<Vec<_>>(),
        vec!["win-a".to_owned(), "win-b".to_owned()]
    );
}

/// A v4 report carrying the shared rich lanes plus the v4-only rows.
/// Renderer input requires a carried command, so the report carries a
/// bare by-id focus; staging ignores it.
fn rich_v4(seq: u64, lanes: RichLanes) -> WorldReportV4 {
    WorldReportV4 {
        contract_version: WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        observation_seq: seq,
        request_seq: seq,
        request_id: format!("req-{seq}"),
        command_seq: Some(9),
        command: Some(crate::world_report::WorldCommand::Focus {
            window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
        }),
        screens: vec![
            screen("out-a", 0),
            screen("out-b", 800),
            screen("out-c", 1600),
        ],
        held_screens: lanes.held_screens,
        windows: lanes.windows,
        held_windows: lanes.held_windows,
        closed: lanes.closed,
        native: lanes.native,
        held_native: lanes.held_native,
        cursor: lanes.cursor,
        cursor_hit: lanes.cursor_hit,
        focused_global: lanes.focused.clone(),
        foreground_known: !lanes.focused.is_empty(),
        action_foreground: lanes.action_foreground,
        action_cached: lanes.action_cached,
        action_outputs: lanes.action_outputs,
        primary_output: lanes.primary,
        inventory_complete: true,
        gesture_barrier: false,
        gesture: lanes.gesture,
        monotonic_ms: lanes.monotonic,
        frames: lanes.frames,
        member_attempts: lanes.member,
        view_attempts: lanes.view,
        creation_attempts: lanes.creation,
        held_attempts: lanes.held_attempts,
        state_attempts: lanes.state,
        visibility_attempts: Vec::new(),
        focus_changes: None,
        focus_feedback: lanes.feedback,
        presentation: PresentationRowV4::Valid(PresentationIngressV4::default()),
        intent_records: lanes.records,
        renderer_input: Some(RendererInput {
            rev: 7,
            target: RenderTarget::Window {
                out: OutputId("out-a".to_owned()),
                ws: WorkspaceId("ws-1".to_owned()),
                win: WindowId("win-a".to_owned()),
            },
        }),
        pointer_activity: None,
        warp_spent: None,
    }
}

fn diagnostic_lanes(staged: &crate::world_engine::StagedReport) -> Vec<RowDiagnosticLane> {
    staged
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.row)
        .collect()
}

#[test]
fn v4_capture_conserves_raw_lanes_in_order() {
    let mut subject = engine();
    let lanes = rich_lanes();
    let report = rich_v4(5, lanes);
    // The rich report must stay genuinely valid: unrelated report
    // invalidity refuses grading, which would hide a lane regression
    // behind an unchanged staging.
    assert!(
        crate::world_report_v4_checks::validate_report_v4_reason(&report).is_none(),
        "rich v4 report must validate"
    );
    let expected = rich_lanes();
    stage_v4_ingested(&mut subject, &report);
    assert_conservation(&subject.world.staged.observation, &expected, 5);
    assert_eq!(subject.world.staged.screens, report.screens);
    // Every held lane stages verbatim in report order with retained
    // ordinals and diagnostics.
    assert_eq!(subject.world.staged.held_screens, expected.held_screens);
    // Scoped held rows resolve their diagnostic scope at staging;
    // order, identity, ordinal, and output stay verbatim.
    assert_eq!(
        subject
            .world
            .staged
            .held_windows
            .iter()
            .map(|held| (held.window.0.clone(), held.ordinal, held.output.clone()))
            .collect::<Vec<_>>(),
        vec![
            ("win-h1".to_owned(), 2, Some(OutputId("out-a".to_owned()))),
            ("win-h2".to_owned(), 3, Some(OutputId("out-b".to_owned()))),
        ]
    );
    assert_eq!(
        subject
            .world
            .staged
            .held_windows
            .iter()
            .map(|held| held.diagnostic.clone().expect("resolved scope").scope)
            .collect::<Vec<_>>(),
        vec![
            crate::world_report::AuthorityScope::Output(OutputId("out-a".to_owned())),
            crate::world_report::AuthorityScope::Output(OutputId("out-b".to_owned())),
        ]
    );
    assert_eq!(subject.world.staged.held_native, expected.held_native);
    assert_eq!(
        subject
            .world
            .staged
            .held_native
            .iter()
            .map(|held| (held.output.0.clone(), held.ordinal))
            .collect::<Vec<_>>(),
        vec![("out-c".to_owned(), 2)]
    );
    assert_eq!(subject.world.staged.held_attempts, expected.held_attempts);
    assert_eq!(
        subject
            .world
            .staged
            .held_attempts
            .iter()
            .map(|held| (held.lane, held.ordinal))
            .collect::<Vec<_>>(),
        vec![(AttemptLaneV4::Frame, 2), (AttemptLaneV4::Member, 5)]
    );
    // Diagnostics follow lane order: screens, windows, the native row,
    // then the attempt row carrying a diagnostic (the diagnostic-less
    // frame row emits nothing).
    assert_eq!(
        diagnostic_lanes(&subject.world.staged),
        vec![
            RowDiagnosticLane::Screen,
            RowDiagnosticLane::Screen,
            RowDiagnosticLane::Window,
            RowDiagnosticLane::Window,
            RowDiagnosticLane::Native,
            RowDiagnosticLane::Attempt,
        ]
    );
    // v4-only rows stay verbatim with exact content, and echoes stay
    // empty (v4 carries no views).
    assert_eq!(
        subject.world.staged.presentation_v4,
        Some(report.presentation.clone())
    );
    assert_eq!(subject.world.staged.renderer_input, report.renderer_input);
    assert!(subject.world.staged.echoes.is_empty());
    // Same-report intent ingestion feeds classification on v4 too.
    assert!(
        subject
            .world
            .intent
            .pending_intent
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert!(
        subject
            .world
            .intent
            .pending_intent
            .contains_key(&WindowId("win-b".to_owned()))
    );
    assert!(
        subject
            .world
            .staged
            .derived
            .get(&WindowId("win-a".to_owned()))
            .expect("classified")
            .floating,
        "same-report pending float must classify floating on v4"
    );
}

/// Rich v4 restage: the full lane set survives `restage_classification`.
/// One live row, one capability-graded hold, and one own-process row
/// prove raw/effective separation; held/source lanes, v4-only rows, and
/// the exact lane diagnostic order are retained; a clean restage reproduces
/// the whole staged report; repeated build/restage/build never accumulates
/// the use-time scale hold.
#[test]
fn v4_restage_conserves_rich_lanes_without_accumulating_scale_hold() {
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            native_sticky: true,
            maximize: true,
            above: true,
            unavailable_facts: vec![crate::connection::FactName::Managed],
            ..Default::default()
        },
    )
    .expect("generation");
    // win-a stays live, win-b grades to held on the managed conflict,
    // win-own exercises the own-process drop with no grading conflict.
    let mut windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)];
    windows[0].managed = None;
    let mut own = fact("win-own", "out-a", 400);
    own.process_id = Some("test-own-pid".to_owned());
    own.managed = None;
    windows.insert(1, own);
    let mut states = vec![
        state_row("win-a", StateProperty::Sticky),
        state_row("win-b", StateProperty::Maximized),
    ];
    // Fullscreen is unsupported under these caps, so this attempt stages
    // the offroute diagnostic while the supported lanes stay silent.
    states.push(state_row("win-a", StateProperty::Fullscreen));
    let mut lanes = rich_lanes();
    let expected = RichLanes {
        windows: windows.clone(),
        state: states.clone(),
        ..rich_lanes()
    };
    lanes.windows = windows;
    lanes.state = states;
    let mut report = rich_v4(7, lanes);
    report.screens[0].scale = 1e308;
    stage_v4_ingested(&mut engine, &report);
    let win_a = WindowId("win-a".to_owned());
    let win_b = WindowId("win-b".to_owned());
    let win_own = WindowId("win-own".to_owned());
    // Raw capture keeps every row in source order.
    assert_eq!(
        engine.world.staged.observation.raw_windows,
        expected.windows
    );
    assert_eq!(engine.world.staged.observation.closed, expected.closed);
    assert_eq!(
        engine.world.staged.observation.intent_records,
        expected.records
    );
    // Effective rows keep source order minus the graded hold; the
    // own-process row is dropped only at classification, never here.
    assert_eq!(
        engine
            .world
            .staged
            .effective_windows
            .iter()
            .map(|fact| fact.window.0.clone())
            .collect::<Vec<_>>(),
        vec!["win-a".to_owned(), "win-own".to_owned()]
    );
    // The graded row stays held with its conflict diagnostic.
    let graded = engine
        .world
        .staged
        .held_windows
        .iter()
        .find(|held| held.window == win_b)
        .expect("graded hold retained");
    assert_eq!(graded.kind, RowDiagnosticKind::ConflictingFact);
    assert_eq!(
        graded.diagnostic.clone().expect("graded scope").id,
        Some("win-b".to_owned())
    );
    // Classification drops the own-process row into the excluded set.
    assert!(!engine.world.staged.facts.contains_key(&win_own));
    assert!(engine.world.staged.excluded.contains(&win_own));
    assert!(engine.world.staged.facts.contains_key(&win_a));
    // Held/source lanes and v4-only rows stay verbatim.
    assert_eq!(engine.world.staged.held_native, expected.held_native);
    assert_eq!(engine.world.staged.held_attempts, expected.held_attempts);
    assert_eq!(
        engine.world.staged.presentation_v4,
        Some(report.presentation.clone())
    );
    assert_eq!(engine.world.staged.renderer_input, report.renderer_input);
    // Exact lane diagnostic order: screens, windows (source-held then
    // graded), native, attempt with a diagnostic (the diagnostic-less
    // frame row emits nothing), unsupported fullscreen attempt.
    assert_eq!(
        diagnostic_lanes(&engine.world.staged),
        vec![
            RowDiagnosticLane::Screen,
            RowDiagnosticLane::Screen,
            RowDiagnosticLane::Window,
            RowDiagnosticLane::Window,
            RowDiagnosticLane::Window,
            RowDiagnosticLane::Native,
            RowDiagnosticLane::Attempt,
            RowDiagnosticLane::Attempt,
        ]
    );
    // A clean restage reproduces the whole staged report.
    let before = engine.world.staged.clone();
    engine.tx(|tx| tx.restage_classification());
    assert_eq!(engine.world.staged, before);
    // A held singleton retains its row and appends its diagnostic last.
    report.presentation = PresentationRowV4::Held(crate::world_report::HeldPresentationRow {
        kind: RowDiagnosticKind::InvalidFact,
        diagnostic: Some(crate::world_report::RowDiagnostic {
            scope: crate::world_report::AuthorityScope::Output(OutputId("out-a".to_owned())),
            row: RowDiagnosticLane::Presentation,
            id: None,
            kind: RowDiagnosticKind::InvalidFact,
        }),
    });
    stage_v4_ingested(&mut engine, &report);
    let before = engine.world.staged.clone();
    engine.tx(|tx| tx.restage_classification());
    assert_eq!(engine.world.staged, before);
    assert_eq!(
        diagnostic_lanes(&engine.world.staged).last(),
        Some(&RowDiagnosticLane::Presentation)
    );
    // Use-time scale hold: one overflowing output stages exactly one
    // diagnostic across repeated build/restage/build cycles.
    engine
        .world
        .workspace
        .mapping
        .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
    let scale_diags = |engine: &WorldEngine| {
        engine
            .world
            .staged
            .diagnostics
            .iter()
            .filter(|diagnostic| {
                diagnostic.row == RowDiagnosticLane::Screen
                    && diagnostic.kind == RowDiagnosticKind::Unreadable
                    && diagnostic.id.as_deref() == Some("out-a")
            })
            .count()
    };
    engine.tx(|tx| tx.build_staged_domains());
    assert_eq!(scale_diags(&engine), 1);
    engine.tx(|tx| tx.build_staged_domains());
    assert_eq!(scale_diags(&engine), 1);
    engine.tx(|tx| tx.restage_classification());
    assert_eq!(scale_diags(&engine), 0);
    engine.tx(|tx| tx.build_staged_domains());
    assert_eq!(scale_diags(&engine), 1);
}

#[test]
fn raw_keeps_excluded_subjects_apart_from_classified_facts() {
    let mut subject = engine();
    let reply = subject.handshake(&crate::connection::HandshakeRequest {
        adapter: "adapter-1".to_owned(),
        request: "handshake-1".to_owned(),
        application_identity: crate::connection::ApplicationIdentity {
            app_id: None,
            executable: Some("synthetic.exe".to_owned()),
            process_id: Some("pid-own-1".to_owned()),
        },
        capabilities: HostCapabilities {
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
    });
    assert!(reply.kind.is_none(), "handshake binds");
    let mut own_fact = fact("win-own", "out-a", 0);
    own_fact.process_id = Some("pid-own-1".to_owned());
    let mut safety_fact = fact("win-risky", "out-a", 40);
    safety_fact.managed = Some(false);
    let mut report = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 80), own_fact, safety_fact],
        Vec::new(),
        Vec::new(),
    );
    // An intent row for the own-process subject must never import.
    report.intent_records = vec![
        record("win-own", &float_true()),
        record("win-a", &float_true()),
    ];
    stage_v4_ingested(&mut subject, &report);
    let captured = &subject.world.staged.observation;
    // Raw capture keeps every typed row, including excluded subjects.
    assert_eq!(
        captured
            .raw_windows
            .iter()
            .map(|fact| fact.window.0.clone())
            .collect::<Vec<_>>(),
        vec![
            "win-a".to_owned(),
            "win-own".to_owned(),
            "win-risky".to_owned()
        ]
    );
    // Classification drops own-process facts but keeps safety-excluded
    // facts staged under the exclusion ledger.
    assert!(
        subject
            .world
            .staged
            .facts
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert!(
        !subject
            .world
            .staged
            .facts
            .contains_key(&WindowId("win-own".to_owned()))
    );
    assert!(
        subject
            .world
            .staged
            .facts
            .contains_key(&WindowId("win-risky".to_owned()))
    );
    assert!(
        subject
            .world
            .staged
            .excluded
            .contains(&WindowId("win-own".to_owned()))
    );
    assert!(
        subject
            .world
            .staged
            .excluded
            .contains(&WindowId("win-risky".to_owned()))
    );
    // Intent imports the managed subject only.
    assert!(
        subject
            .world
            .intent
            .pending_intent
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert!(
        !subject
            .world
            .intent
            .pending_intent
            .contains_key(&WindowId("win-own".to_owned()))
    );
}

#[test]
fn capture_mutates_no_retained_routing() {
    let mut subject = engine();
    let mut seed = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        Vec::new(),
    );
    seed.focused_global = "win-a".to_owned();
    seed.foreground_known = true;
    match subject.handle_report(&seed, &[]).0 {
        crate::world_run_v4::V4RunOutcome::Accepted(_) => {}
        other => panic!("expected accepted, got {other:?}"),
    }
    let mapping = subject.world.workspace.mapping.clone();
    let views = subject.world.workspace.views.clone();
    let members = subject.world.workspace.members.clone();
    let prior_homing = subject.world.staged.homing.clone();
    assert!(!prior_homing.is_empty());
    // Raw capture alone is pure: no retained mutation, no homing change.
    let observation = WorldEngine::capture_observation_v4(&rich_v4(2, rich_lanes()));
    assert_eq!(subject.world.workspace.mapping, mapping);
    assert_eq!(subject.world.workspace.views, views);
    assert!(subject.world.staged.homing == prior_homing);
    assert_eq!(observation.observation_seq, 2);
    // Full staging replaces the staged view but keeps retained routing.
    // Classification-only staging never ingests: the rich report's
    // import rows leave no ledger trace here.
    subject.tx(|tx| tx.stage_facts_v4(&rich_v4(2, rich_lanes())));
    assert_eq!(subject.world.workspace.mapping, mapping);
    assert_eq!(subject.world.workspace.views, views);
    assert_eq!(subject.world.workspace.members, members);
    assert!(subject.world.intent.pending_intent.is_empty());
}

#[test]
fn held_scope_keeps_prior_staged_homing() {
    let mut subject = engine();
    let seed = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-keep", "out-a", 0)],
        Vec::new(),
        Vec::new(),
    );
    match subject.handle_report(&seed, &[]).0 {
        crate::world_run_v4::V4RunOutcome::Accepted(_) => {}
        other => panic!("expected accepted, got {other:?}"),
    }
    let home = subject
        .world
        .staged
        .homing
        .get(&WindowId("win-keep".to_owned()))
        .expect("seeded home")
        .clone();
    // The follow-up report carries the kept lifetime as an unscoped held
    // row only: the resolved scope must reuse the prior staged home.
    let mut held = report_v4_simple(
        2,
        vec![screen("out-a", 0)],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    held.held_windows = vec![crate::world_report::HeldWindowRow {
        window: WindowId("win-keep".to_owned()),
        ordinal: 0,
        output: None,
        has_native_workspace: false,
        diagnostic: None,
        kind: crate::world_report::RowDiagnosticKind::InvalidFact,
    }];
    subject.tx(|tx| tx.stage_facts_v4(&held));
    let resolved = subject
        .world
        .staged
        .held_windows
        .iter()
        .find(|held| held.window.0 == "win-keep")
        .expect("held row staged");
    let scope = resolved.diagnostic.clone().expect("resolved scope").scope;
    assert_eq!(
        scope,
        crate::world_report::AuthorityScope::Output(home.output.clone())
    );
}

#[test]
fn same_report_intent_shapes_classification() {
    // Without an intent row the synthetic fact classifies tiled.
    let mut plain = engine();
    plain.tx(|tx| {
        tx.stage_facts_v4(&report_v4_simple(
            1,
            vec![screen("out-a", 0)],
            Vec::new(),
            vec![fact("win-a", "out-a", 0)],
            Vec::new(),
            Vec::new(),
        ))
    });
    assert!(
        !plain
            .world
            .intent
            .pending_intent
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert!(
        !plain
            .world
            .staged
            .derived
            .get(&WindowId("win-a".to_owned()))
            .expect("classified")
            .floating
    );
    // The same report with an intent row ingests before classification,
    // so the pending float win is visible to the classifier immediately.
    let mut restored = engine();
    let mut report = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        Vec::new(),
    );
    report.intent_records = vec![record("win-a", &float_true())];
    stage_v4_ingested(&mut restored, &report);
    assert!(
        restored
            .world
            .intent
            .pending_intent
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert!(
        restored
            .world
            .staged
            .derived
            .get(&WindowId("win-a".to_owned()))
            .expect("classified")
            .floating,
        "same-report pending float must classify floating"
    );
}

#[test]
fn intent_pending_survives_hold_cleared_by_close_and_late_fenced() {
    let mut subject = engine();
    let mut open = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        Vec::new(),
    );
    open.intent_records = vec![record("win-a", &float_true())];
    stage_v4_ingested(&mut subject, &open);
    assert!(
        subject
            .world
            .intent
            .pending_intent
            .contains_key(&WindowId("win-a".to_owned()))
    );
    // Pending survives a report where the lifetime is only a held row.
    let mut held = report_v4_simple(
        2,
        vec![screen("out-a", 0)],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    held.held_windows = vec![crate::world_report::HeldWindowRow {
        window: WindowId("win-a".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: crate::world_report::RowDiagnosticKind::InvalidFact,
    }];
    subject.tx(|tx| tx.stage_facts_v4(&held));
    assert!(
        subject
            .world
            .intent
            .pending_intent
            .contains_key(&WindowId("win-a".to_owned()))
    );
    // An admitted lifetime ignores late rows forever.
    subject
        .world
        .intent
        .intent_admitted
        .insert(WindowId("win-a".to_owned()));
    let mut late = report_v4_simple(
        3,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        Vec::new(),
    );
    late.intent_records = vec![record("win-a", &tile_false())];
    stage_v4_ingested(&mut subject, &late);
    assert!(
        subject
            .world
            .intent
            .pending_intent
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert!(
        !subject
            .world
            .intent
            .intent_conflicts
            .contains(&WindowId("win-a".to_owned()))
    );
    // An explicit close ends the lifetime and drops the ledgers.
    let closed = report_v4_simple(
        4,
        vec![screen("out-a", 0)],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        vec![WindowId("win-a".to_owned())],
    );
    stage_v4_ingested(&mut subject, &closed);
    assert!(
        !subject
            .world
            .intent
            .pending_intent
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert!(
        !subject
            .world
            .intent
            .intent_admitted
            .contains(&WindowId("win-a".to_owned()))
    );
    assert_eq!(
        subject.world.staged.observation.closed,
        vec![WindowId("win-a".to_owned())]
    );
}

#[test]
fn v4_capture_keeps_original_rows_through_capability_grading() {
    // Default capabilities bind no native state support, so the sticky
    // fact grades to a narrow conflicting hold. Unrelated report
    // invalidity refuses grading; grading keeps the native hit in the raw
    // capture but clears a held target on the effective copy, so every
    // lane here references the ungraded survivor lifetime only.
    let mut subject = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities::default(),
    )
    .expect("generation");
    let mut sticky = fact("win-a", "out-a", 0);
    sticky.sticky = Some(true);
    // The ungraded lifetime carries null sticky/maximized: under these
    // capabilities any non-null value grades, so only the sticky row
    // must move.
    let mut plain = fact("win-b", "out-a", 40);
    plain.sticky = None;
    plain.maximized = None;
    let report = WorldReportV4 {
        contract_version: WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        observation_seq: 1,
        request_seq: 1,
        request_id: "req-1".to_owned(),
        command_seq: None,
        command: None,
        screens: vec![screen("out-a", 0)],
        held_screens: Vec::new(),
        windows: vec![sticky, plain],
        held_windows: Vec::new(),
        closed: Vec::new(),
        native: Vec::new(),
        held_native: Vec::new(),
        cursor: Some((10, 20)),
        cursor_hit: Some(WindowId("win-b".to_owned())),
        focused_global: String::new(),
        foreground_known: false,
        action_foreground: None,
        action_cached: None,
        action_outputs: Vec::new(),
        primary_output: None,
        inventory_complete: true,
        gesture_barrier: false,
        gesture: None,
        monotonic_ms: 0,
        frames: vec![frame_row("win-b")],
        member_attempts: Vec::new(),
        view_attempts: Vec::new(),
        creation_attempts: Vec::new(),
        held_attempts: Vec::new(),
        state_attempts: Vec::new(),
        visibility_attempts: Vec::new(),
        focus_changes: None,
        focus_feedback: vec![feedback_row("ff-1", "win-b")],
        presentation: PresentationRowV4::Valid(PresentationIngressV4::default()),
        intent_records: vec![record("win-a", &float_true())],
        renderer_input: None,
        pointer_activity: None,
        warp_spent: None,
    };
    assert!(
        crate::world_report_v4_checks::validate_report_v4_reason(&report).is_none(),
        "grading probe must validate"
    );
    let original_windows = report.windows.clone();
    stage_v4_ingested(&mut subject, &report);
    // Raw capture keeps the original typed rows in source order even
    // though grading moves one row into the held set.
    assert_eq!(
        subject.world.staged.observation.raw_windows,
        original_windows
    );
    assert_eq!(
        subject
            .world
            .staged
            .observation
            .raw_windows
            .iter()
            .map(|fact| fact.window.0.clone())
            .collect::<Vec<_>>(),
        vec!["win-a".to_owned(), "win-b".to_owned()]
    );
    assert!(
        subject
            .world
            .staged
            .held_windows
            .iter()
            .any(|held| held.window.0 == "win-a"),
        "conflicting sticky grades to a held row"
    );
    assert!(
        subject
            .world
            .staged
            .diagnostics
            .iter()
            .any(
                |diagnostic| diagnostic.kind == RowDiagnosticKind::ConflictingFact
                    && diagnostic.id.as_deref() == Some("win-a")
            ),
        "graded hold emits its conflicting-fact diagnostic"
    );
    assert!(
        !subject
            .world
            .staged
            .facts
            .contains_key(&WindowId("win-a".to_owned())),
        "graded rows classify from the effective set, not the raw capture"
    );
    // Intent ingestion runs from the raw capture before grading, so the
    // graded-held subject still imports its record.
    assert!(
        subject
            .world
            .intent
            .pending_intent
            .contains_key(&WindowId("win-a".to_owned()))
    );
}
// 4b-1: retained-authority lifetime pruning consumes the staged capture,
// never a report object. The v4 intake drive every pruner; raw own-process
// and safety-excluded subjects stay lifetime evidence despite exclusion
// from control, while capability-held rows keep presence without authority.
fn insert_state_binding(engine: &mut WorldEngine, window: &str) {
    engine.world.settlement.retained_states.insert(
        (WindowId(window.to_owned()), StateProperty::Sticky),
        RetainedStateBinding {
            target: RetainedStateTarget {
                window: WindowId(window.to_owned()),
                property: StateProperty::Sticky,
                value: true,
                revision: 1,
            },
            pending: None,
            spent: false,
            disposition: AttemptOutcome::Unattempted,
            issued_obs: 0,
            meta: crate::world_state::StateBindingMeta::Unattributed,
        },
    );
}

fn seed_lifetime_ledgers(engine: &mut WorldEngine, window: &str, output: &str) {
    let id = WindowId(window.to_owned());
    let home = DomainKey {
        output: OutputId(output.to_owned()),
        workspace: WorkspaceId("ws-1".to_owned()),
    };
    insert_state_binding(engine, window);
    engine
        .world
        .focus
        .automatic_focus_tokens
        .insert(id.clone(), 7);
    engine.world.runtime.composed_maximized.insert(id.clone());
    engine.world.settlement.selection_targets.insert(
        id.clone(),
        SelectionTarget {
            home: home.clone(),
            shown: true,
            rev: 1,
        },
    );
    engine.world.settlement.selection_scopes.insert(
        OutputId(output.to_owned()),
        SelectionScope {
            selected: vec![home.clone()],
            departing: Vec::new(),
            rev: 1,
        },
    );
    engine.world.settlement.retained_selection.insert(
        OutputId(output.to_owned()),
        RetainedSelection {
            effect: Some(OneShotEffect::explicit_focus(3, id.clone(), 1)),
            parent_op: "op-3".to_owned(),
            home: home.clone(),
            rev: 1,
            obs: 1,
            members: vec![FrozenArrivalMember {
                window: id.clone(),
                home: home.clone(),
            }],
            switch_members: vec![SwitchMember {
                window: id.clone(),
                home: home.clone(),
                shown: true,
                rev: 1,
            }],
            switch_evidence: BTreeMap::new(),
            feedback: None,
            arrival_ready: false,
            observed_focus: false,
            scoped_pick: false,
            view_targets: BTreeMap::new(),
            view_raw: BTreeMap::new(),
            selected: vec![home.clone()],
            affected: vec![OutputId(output.to_owned())],
        },
    );
}

fn assert_window_ledgers_hold(engine: &WorldEngine, window: &str) {
    let id = WindowId(window.to_owned());
    assert!(
        engine
            .world
            .settlement
            .retained_states
            .contains_key(&(id.clone(), StateProperty::Sticky)),
        "state binding survives"
    );
    assert!(
        engine.world.focus.automatic_focus_tokens.contains_key(&id),
        "automatic-focus token survives"
    );
    assert!(
        engine.world.runtime.composed_maximized.contains(&id),
        "composed maximize survives"
    );
    assert!(
        engine.world.settlement.selection_targets.contains_key(&id),
        "selection target survives"
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .flat_map(|binding| binding
                .effect
                .as_ref()
                .map(|effect| effect.target.clone())
                .into_iter()
                .chain(binding.members.iter().map(|member| member.window.clone())))
            .any(|target| target == id),
        "selection grant survives"
    );
}

fn assert_window_ledgers_dropped(engine: &WorldEngine, window: &str) {
    let id = WindowId(window.to_owned());
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .contains_key(&(id.clone(), StateProperty::Sticky)),
        "state binding prunes on departure"
    );
    assert!(
        !engine.world.focus.automatic_focus_tokens.contains_key(&id),
        "automatic-focus token prunes on departure"
    );
    assert!(
        !engine.world.runtime.composed_maximized.contains(&id),
        "composed maximize prunes on departure"
    );
    assert!(
        !engine.world.settlement.selection_targets.contains_key(&id),
        "no stale selection target survives departure"
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .flat_map(|binding| binding
                .effect
                .as_ref()
                .map(|effect| effect.target.clone())
                .into_iter()
                .chain(binding.members.iter().map(|member| member.window.clone())))
            .all(|target| target != id),
        "no stale selection grant survives departure"
    );
}

fn report_v4_simple(
    seq: u64,
    screens: Vec<ScreenReport>,
    held_screens: Vec<HeldScreenRow>,
    windows: Vec<WindowFact>,
    held_windows: Vec<HeldWindowRow>,
    closed: Vec<WindowId>,
) -> WorldReportV4 {
    WorldReportV4 {
        contract_version: WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        observation_seq: seq,
        request_seq: seq,
        request_id: format!("req-{seq}"),
        command_seq: None,
        command: None,
        screens,
        held_screens,
        windows,
        held_windows,
        closed,
        native: Vec::new(),
        held_native: Vec::new(),
        cursor: None,
        cursor_hit: None,
        focused_global: String::new(),
        foreground_known: false,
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

#[test]
fn lifetime_prune_drops_true_loss() {
    let mut engine = engine();
    seed_lifetime_ledgers(&mut engine, "win-a", "out-a");
    let report = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-b", "out-a", 100)],
        Vec::new(),
        Vec::new(),
    );
    stage_v4_ingested(&mut engine, &report);
    engine.tx(|tx| tx.prune_lifetime_state());
    assert_window_ledgers_dropped(&engine, "win-a");
    // The output itself stays live, so its scope survives: only true
    // output loss drops scopes, never member departure.
    assert!(
        engine
            .world
            .settlement
            .selection_scopes
            .contains_key(&OutputId("out-a".to_owned())),
        "live output scope survives member loss"
    );
}

#[test]
fn lifetime_prune_preserves_held_windows_and_held_screens() {
    let mut engine = engine();
    seed_lifetime_ledgers(&mut engine, "win-a", "out-a");
    let report = report_v4_simple(
        1,
        Vec::new(),
        vec![held_screen_row("out-a", 0)],
        Vec::new(),
        vec![held_window_row("win-a", "out-a", 0)],
        Vec::new(),
    );
    stage_v4_ingested(&mut engine, &report);
    engine.tx(|tx| tx.prune_lifetime_state());
    assert_window_ledgers_hold(&engine, "win-a");
    assert!(
        engine
            .world
            .settlement
            .selection_scopes
            .contains_key(&OutputId("out-a".to_owned())),
        "held screen is never true output loss"
    );
}

#[test]
fn lifetime_prune_explicit_close_wins_over_carried_presence() {
    // Synthetic overlap: a carried live fact plus an explicit close for the
    // same id exercises the pruner-direct close-wins fence only, not codec
    // acceptance of close/live overlap.
    let mut engine = engine();
    seed_lifetime_ledgers(&mut engine, "win-a", "out-a");
    let report = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        vec![WindowId("win-a".to_owned())],
    );
    stage_v4_ingested(&mut engine, &report);
    engine.tx(|tx| tx.prune_lifetime_state());
    assert_window_ledgers_dropped(&engine, "win-a");
}

#[test]
fn lifetime_prune_incomplete_gap_preserves_without_close() {
    let mut engine = engine();
    seed_lifetime_ledgers(&mut engine, "win-a", "out-a");
    let mut report = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-b", "out-a", 100)],
        Vec::new(),
        Vec::new(),
    );
    report.inventory_complete = false;
    stage_v4_ingested(&mut engine, &report);
    engine.tx(|tx| tx.prune_lifetime_state());
    assert_window_ledgers_hold(&engine, "win-a");
    assert!(
        engine
            .world
            .settlement
            .selection_scopes
            .contains_key(&OutputId("out-a".to_owned())),
        "incomplete inventory never implies output loss"
    );
}

#[test]
fn lifetime_prune_own_process_raw_presence_prunes_without_inventory() {
    let mut engine = engine();
    insert_state_binding(&mut engine, "win-own");
    let mut own_fact = fact("win-own", "out-a", 0);
    own_fact.process_id = Some("test-own-pid".to_owned());
    let mut report = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![own_fact],
        Vec::new(),
        Vec::new(),
    );
    report.inventory_complete = false;
    stage_v4_ingested(&mut engine, &report);
    // Classification drops the own-process subject, but the raw capture
    // keeps it: the own-process filter must read the raw capture, where a
    // classified-facts-only filter would find nothing on this incomplete
    // report and wrongly retain the binding.
    assert!(
        !engine
            .world
            .staged
            .facts
            .contains_key(&WindowId("win-own".to_owned())),
        "own-process subject classifies out of facts"
    );
    assert!(
        engine
            .world
            .staged
            .observation
            .raw_windows
            .iter()
            .any(|fact| fact.window.0 == "win-own"),
        "raw capture retains the own-process subject"
    );
    engine.tx(|tx| tx.prune_state_bindings());
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-own".to_owned()), StateProperty::Sticky)),
        "own-process binding prunes from raw evidence without inventory"
    );
}

#[test]
fn lifetime_prune_member_known_lifetime_survives_complete_absence() {
    let mut engine = engine();
    insert_state_binding(&mut engine, "win-a");
    engine.world.workspace.members.insert(
        WindowId("win-a".to_owned()),
        MemberState {
            home: DomainKey {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId("ws-1".to_owned()),
            },
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
    let report = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-b", "out-a", 100)],
        Vec::new(),
        Vec::new(),
    );
    stage_v4_ingested(&mut engine, &report);
    engine.tx(|tx| tx.prune_state_bindings());
    assert!(
        engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-a".to_owned()), StateProperty::Sticky)),
        "engine/member-known lifetime survives complete absence"
    );
}

#[test]
fn lifetime_prune_uses_current_staged_capture() {
    let mut engine = engine();
    seed_lifetime_ledgers(&mut engine, "win-a", "out-a");
    let live = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
        Vec::new(),
        Vec::new(),
    );
    stage_v4_ingested(&mut engine, &live);
    engine.tx(|tx| tx.prune_lifetime_state());
    assert_window_ledgers_hold(&engine, "win-a");
    // A later stage observing departure must prune: the helper reads the
    // current capture, never a cached older report.
    let gone = report_v4_simple(
        2,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-b", "out-a", 100)],
        Vec::new(),
        Vec::new(),
    );
    stage_v4_ingested(&mut engine, &gone);
    engine.tx(|tx| tx.prune_lifetime_state());
    assert_window_ledgers_dropped(&engine, "win-a");
}

fn home_key(output: &str) -> DomainKey {
    DomainKey {
        output: OutputId(output.to_owned()),
        workspace: WorkspaceId("ws-1".to_owned()),
    }
}

fn seed_canonical_ledgers(engine: &mut WorldEngine, window: &str, output: &str) {
    let id = WindowId(window.to_owned());
    engine
        .world
        .focus
        .last_active_window
        .insert(home_key(output), id.clone());
    engine
        .world
        .intent
        .pending_intent
        .insert(id.clone(), IntentData::new(Some(true), None));
    engine
        .world
        .intent
        .excluded_intent
        .insert(id.clone(), ExcludedIntent::default());
    engine.world.intent.intent_desired.insert(id.clone(), None);
}

#[test]
fn lifetime_prune_canonical_and_intent_ledger_discriminators() {
    // Deliberate predicate differences on a held-only lifetime: canonical
    // last_active_window and excluded_intent need live (or excluded)
    // presence, while pending intent and rollback saves keep held rows.
    // Member knowledge saves neither canonical nor excluded ledgers.
    let mut engine = engine();
    seed_canonical_ledgers(&mut engine, "win-a", "out-a");
    engine.world.workspace.members.insert(
        WindowId("win-a".to_owned()),
        MemberState {
            home: home_key("out-a"),
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
    let mut report = report_v4_simple(
        1,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    report.held_screens = vec![held_screen_row("out-a", 0)];
    report.held_windows = vec![held_window_row("win-a", "out-a", 0)];
    stage_v4_ingested(&mut engine, &report);
    engine.tx(|tx| tx.prune_lifetime_state());
    let id = WindowId("win-a".to_owned());
    assert!(
        !engine
            .world
            .focus
            .last_active_window
            .values()
            .any(|held| held == &id),
        "canonical memory prunes held-only lifetimes"
    );
    assert!(
        engine.world.intent.pending_intent.contains_key(&id),
        "pending intent retains held rows"
    );
    assert!(
        !engine.world.intent.excluded_intent.contains_key(&id),
        "exclusion ledger keeps live/excluded only, never held-only"
    );
    assert!(
        engine.world.intent.intent_desired.contains_key(&id),
        "retained desire retains held rows"
    );
}

#[test]
fn lifetime_prune_known_arm_saves_pending_only() {
    // Engine/member-known presence retains pending intent and the retained
    // desire (known-arm inclusive); the exclusion ledger has no known arm
    // by design.
    let mut engine = engine();
    seed_canonical_ledgers(&mut engine, "win-a", "out-a");
    engine.world.workspace.members.insert(
        WindowId("win-a".to_owned()),
        MemberState {
            home: home_key("out-a"),
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
    let report = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-b", "out-a", 100)],
        Vec::new(),
        Vec::new(),
    );
    stage_v4_ingested(&mut engine, &report);
    engine.tx(|tx| tx.prune_lifetime_state());
    let id = WindowId("win-a".to_owned());
    assert!(
        engine.world.intent.pending_intent.contains_key(&id),
        "member-known lifetime keeps pending intent"
    );
    assert!(
        engine.world.intent.intent_desired.contains_key(&id),
        "retained desire has known-only retention"
    );
    assert!(
        !engine.world.intent.excluded_intent.contains_key(&id),
        "exclusion ledger has no known-only retention"
    );
}

#[test]
fn lifetime_prune_own_process_exclusion_keeps_intent_ledgers() {
    // The own-process subject classifies out of facts (staged.facts lacks
    // it) but stays raw lifetime evidence with an exclusion mark, so both
    // intent ledgers retain it on a complete report.
    let mut engine = engine();
    let id = WindowId("win-b".to_owned());
    engine
        .world
        .intent
        .pending_intent
        .insert(id.clone(), IntentData::new(Some(true), None));
    engine
        .world
        .intent
        .excluded_intent
        .insert(id.clone(), ExcludedIntent::default());
    let mut own_fact = fact("win-b", "out-a", 100);
    own_fact.process_id = Some("test-own-pid".to_owned());
    let report = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![own_fact],
        Vec::new(),
        Vec::new(),
    );
    // Stage without intent ingestion: ingestion owns own-process pending
    // removal (`ingest_staged_intent` drops proven-own pending/conflict
    // entries), so this test isolates the prune-time excluded arm only.
    engine.tx(|tx| tx.stage_facts_v4(&report));
    assert!(
        !engine.world.staged.facts.contains_key(&id),
        "own-process subject classifies out of facts"
    );
    assert!(
        engine.world.staged.excluded.contains(&id),
        "own-process subject marks the exclusion set"
    );
    engine.tx(|tx| tx.prune_lifetime_state());
    assert!(
        engine.world.intent.pending_intent.contains_key(&id),
        "pending intent retains excluded lifetimes"
    );
    assert!(
        engine.world.intent.excluded_intent.contains_key(&id),
        "exclusion ledger retains excluded lifetimes"
    );
}

#[test]
fn lifetime_prune_true_output_loss_drops_scopes_targets_and_grants() {
    // Window loss alone (covered elsewhere) keeps output policy; only a
    // complete inventory with neither a live nor a held screen for the
    // output drops scopes, homed targets, and the finite grant.
    let mut engine = engine();
    seed_lifetime_ledgers(&mut engine, "win-b", "out-b");
    let report = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        Vec::new(),
    );
    stage_v4_ingested(&mut engine, &report);
    engine.tx(|tx| tx.prune_lifetime_state());
    assert!(
        !engine
            .world
            .settlement
            .selection_scopes
            .contains_key(&OutputId("out-b".to_owned())),
        "missing screen with no held twin drops the scope"
    );
    assert!(
        !engine
            .world
            .settlement
            .selection_targets
            .contains_key(&WindowId("win-b".to_owned())),
        "target homed on the lost output drops"
    );
    assert!(
        !engine
            .world
            .settlement
            .retained_selection
            .contains_key(&OutputId("out-b".to_owned())),
        "finite grant on the lost output drops"
    );
    assert_window_ledgers_dropped(&engine, "win-b");
}

#[test]
fn lifetime_prune_v4_graded_hold_keeps_presence_without_eligibility() {
    // A genuinely capability-graded v4 hold (not a synthetic held row):
    // the raw capture keeps the original fact, so raw-presence ledgers
    // retain it, while classification withholds it from facts (presence
    // without authority). Canonical memory follows the same raw-presence
    // predicate the retired lane used; no accepted-run assembly is tested.
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities::default(),
    )
    .expect("generation");
    let mut sticky = fact("win-a", "out-a", 0);
    sticky.sticky = Some(true);
    let report = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![sticky],
        Vec::new(),
        Vec::new(),
    );
    stage_v4_ingested(&mut engine, &report);
    assert!(
        engine
            .world
            .staged
            .held_windows
            .iter()
            .any(|held| held.window.0 == "win-a"),
        "conflicting sticky grades to a held row"
    );
    assert!(
        engine
            .world
            .staged
            .observation
            .raw_windows
            .iter()
            .any(|fact| fact.window.0 == "win-a"),
        "raw capture keeps the graded original"
    );
    insert_state_binding(&mut engine, "win-a");
    engine
        .world
        .focus
        .last_active_window
        .insert(home_key("out-a"), WindowId("win-a".to_owned()));
    engine.tx(|tx| tx.prune_lifetime_state());
    assert!(
        engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-a".to_owned()), StateProperty::Sticky)),
        "graded held row counts as lifetime presence"
    );
    assert!(
        !engine
            .world
            .staged
            .facts
            .contains_key(&WindowId("win-a".to_owned())),
        "graded hold carries no classified authority"
    );
    assert!(
        engine
            .world
            .focus
            .last_active_window
            .values()
            .any(|held| held.0 == "win-a"),
        "canonical memory follows preserved raw presence"
    );
}

// 4b-2: state, ordinary-focus and frame settlement consume the staged
// capture on the v4 intake. The accepted-run domain assembly is unbuilt,
// so tests seed the post-rollback staged join directly (homed window plus
// one readable domain; no conversion, no runtime change) and drive settle_*().
fn engine_settle() -> WorldEngine {
    WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            fullscreen: true,
            maximize: true,
            native_sticky: true,
            above: true,
            ..Default::default()
        },
    )
    .expect("generation")
}

fn seed_readable_domain(engine: &mut WorldEngine, window: &str) {
    let key = home_key("out-a");
    engine
        .world
        .staged
        .homing
        .insert(WindowId(window.to_owned()), key.clone());
    engine.world.staged.domains.push(StagedDomain {
        key,
        bounds: rect(0, 0, 800, 560),
        gap: 0,
        outer_gap: 0,
        resize: crate::policy::ScaledResize::unscaled(),
        windows: Vec::new(),
        focused: WindowId(String::new()),
        minimized: Vec::new(),
        unreadable: Vec::new(),
        closed: Vec::new(),
        readable: true,
        hold: None,
    });
}

/// v4-only report constructor for intake tests (no conversion): screens
/// are the single carried out-a screen, other lanes are set per test.
fn v4_report(seq: u64, windows: Vec<WindowFact>, closed: Vec<WindowId>) -> WorldReportV4 {
    report_v4_simple(
        seq,
        vec![screen("out-a", 0)],
        Vec::new(),
        windows,
        Vec::new(),
        closed,
    )
}

fn sticky_fact(window: &str, value: Option<bool>) -> WindowFact {
    let mut row = fact(window, "out-a", 0);
    row.sticky = value;
    row
}

fn state_attempt(
    target: bool,
    revision: u64,
    setter: FrameSetter,
    pre: Option<bool>,
    post: Option<bool>,
) -> StateAttempt {
    StateAttempt {
        window: WindowId("win-a".to_owned()),
        property: StateProperty::Sticky,
        target,
        revision,
        disposition: setter,
        pre,
        post,
        attempt_ms: 16,
    }
}

fn assert_state(
    engine: &WorldEngine,
    spent: bool,
    pending: Option<StateAttempt>,
    disposition: AttemptOutcome,
    what: &str,
) {
    let got = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding retained");
    let pending =
        pending.map(|raw| crate::world_attempts::PropertyAttempt::from_state_attempt(&raw));
    assert_eq!(
        (got.spent, got.pending.clone(), got.disposition),
        (spent, pending, disposition),
        "{what}"
    );
}

#[allow(clippy::too_many_arguments)]
fn stage_state(
    engine: &mut WorldEngine,
    seq: u64,
    windows: Vec<WindowFact>,
    attempts: Vec<StateAttempt>,
    complete: bool,
    barrier: bool,
    held: Vec<HeldWindowRow>,
) {
    let mut v4report = report_v4_simple(
        seq,
        vec![screen("out-a", 0)],
        Vec::new(),
        windows,
        held,
        Vec::new(),
    );
    v4report.inventory_complete = complete;
    v4report.gesture_barrier = barrier;
    v4report.state_attempts = attempts;
    stage_v4_ingested(engine, &v4report);
    seed_readable_domain(engine, "win-a");
}

#[test]
fn settle_state_gates_latch_first_evidence_then_recovers() {
    let refused = state_attempt(true, 1, FrameSetter::Refused, Some(false), Some(false));
    let mut engine = engine_settle();
    insert_state_binding(&mut engine, "win-a");
    // The inserted binding was published at revision 1: restore the
    // production invariant (`target.revision <= latest published`) the
    // revision interval relies on. The stray rev-2 row stays future.
    engine.world.state_revision = 1;
    // Superseded empty stage: settle must read the current capture.
    let old_v4 = v4_report(0, Vec::new(), Vec::new());
    stage_v4_ingested(&mut engine, &old_v4);
    // An unmatched tuple never spends.
    let stray = state_attempt(true, 2, FrameSetter::Accepted, Some(false), Some(true));
    stage_state(
        &mut engine,
        1,
        vec![sticky_fact("win-a", Some(true))],
        vec![stray],
        true,
        false,
        Vec::new(),
    );
    engine
        .tx(|tx| tx.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::States));
    assert_state(
        &engine,
        false,
        None,
        AttemptOutcome::Unattempted,
        "mismatch",
    );
    // First exact refused receipt DURING incomplete inventory latches
    // spent with PossiblyExecuted: raw evidence records first, the
    // incomplete gate alone denies readability.
    stage_state(
        &mut engine,
        2,
        vec![sticky_fact("win-a", Some(false))],
        vec![refused.clone()],
        false,
        false,
        Vec::new(),
    );
    engine
        .tx(|tx| tx.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::States));
    assert_state(
        &engine,
        true,
        Some(refused.clone()),
        AttemptOutcome::PossiblyExecuted,
        "incomplete latch",
    );
    // Barrier and held-only receipts latch the same way on isolated
    // engines: each gate alone denies readability.
    for (what, complete, barrier, windows, held) in [
        (
            "barrier latch",
            true,
            true,
            vec![sticky_fact("win-a", Some(false))],
            Vec::new(),
        ),
        (
            "hold latch",
            true,
            false,
            Vec::new(),
            vec![held_window_row("win-a", "out-a", 0)],
        ),
    ] {
        let mut gated = engine_settle();
        insert_state_binding(&mut gated, "win-a");
        gated.world.state_revision = 1;
        stage_state(
            &mut gated,
            2,
            windows,
            vec![refused.clone()],
            complete,
            barrier,
            held,
        );
        gated.tx(|tx| {
            tx.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::States)
        });
        assert_state(
            &gated,
            true,
            Some(refused.clone()),
            AttemptOutcome::PossiblyExecuted,
            what,
        );
    }
    // A contradictory SAME-tuple accepted row cannot replace the latch.
    // Leave the current Sticky value unreadable here: a readable match
    // would independently converge without upgrading the retained receipt.
    let contra = state_attempt(true, 1, FrameSetter::Accepted, Some(false), Some(true));
    stage_state(
        &mut engine,
        3,
        vec![sticky_fact("win-a", None)],
        vec![contra],
        true,
        false,
        Vec::new(),
    );
    engine
        .tx(|tx| tx.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::States));
    assert_state(
        &engine,
        true,
        Some(refused.clone()),
        AttemptOutcome::PossiblyExecuted,
        "same tuple kept",
    );
    // Recovery: readable sticky=false proves the ORIGINAL refusal with
    // no new attempt row.
    stage_state(
        &mut engine,
        4,
        vec![sticky_fact("win-a", Some(false))],
        Vec::new(),
        true,
        false,
        Vec::new(),
    );
    let key = (WindowId("win-a".to_owned()), StateProperty::Sticky);
    let binding = &engine.world.settlement.retained_states[&key];
    let target = binding.target.clone();
    let evidence = binding
        .pending
        .as_ref()
        .and_then(crate::world_attempts::PropertyAttempt::as_state)
        .expect("retained original refusal")
        .clone();
    engine.tx(|tx| {
        assert_eq!(
            tx.classify_state_attempt(&target, &evidence),
            AttemptOutcome::RefusedProven,
            "the record-free recovery proves the original refusal",
        );
        tx.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::States);
    });
    assert!(
        !engine.world.settlement.retained_states.contains_key(&key),
        "the proven refusal retires; this unattributed binding has no follow-up",
    );
}

fn focus_row(id: &str, revision: u64) -> FocusFeedback {
    FocusFeedback {
        id: id.to_owned(),
        target: Some(WindowId("win-a".to_owned())),
        revision,
        disposition: crate::world_report::FocusDisposition::Called {
            setter: crate::world_report::FrameSetter::Accepted,
            reason: VisibilityReason::Empty,
        },
        pre: None,
        post: Some(WindowId("win-a".to_owned())),
        foreground_proven: true,
        arrival: Vec::new(),
        attempt_ms: 17,
    }
}

fn frame_attempt(
    target: crate::geometry::Rect,
    readback: Option<crate::geometry::Rect>,
    setter: FrameSetter,
    ms: u64,
) -> FrameAttempt {
    FrameAttempt {
        window: WindowId("win-a".to_owned()),
        target,
        disposition: setter,
        readback,
        dpi_before: None,
        dpi_after: None,
        attempt_id: ms,
        attempt_ms: (ms != 0).then_some(ms),
        purpose: crate::world_report::FramePurpose::Layout,
    }
}

fn stage_frames(
    engine: &mut WorldEngine,
    seq: u64,
    staged: crate::geometry::Rect,
    attempts: Vec<FrameAttempt>,
    ms: u64,
) {
    let mut staged_fact = fact("win-a", "out-a", 0);
    staged_fact.rect = Some(staged);
    let mut v4report = report_v4_simple(
        seq,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![staged_fact],
        Vec::new(),
        Vec::new(),
    );
    v4report.frames = attempts;
    v4report.monotonic_ms = ms;
    stage_v4_ingested(engine, &v4report);
    seed_readable_domain(engine, "win-a");
}

fn burst_of(engine: &WorldEngine) -> (u32, u64) {
    let burst = engine
        .world
        .settlement
        .frame_bursts
        .get(&WindowId("win-a".to_owned()))
        .expect("burst spent");
    (burst.attempts, burst.last_change_ms)
}

fn learned_of(engine: &WorldEngine) -> Option<(Option<i32>, Option<i32>)> {
    engine
        .world
        .settlement
        .learned_mins
        .get(&WindowId("win-a".to_owned()))
        .map(|learned| (learned.min_w, learned.min_h))
}

#[test]
fn settle_frames_replay_never_renews_suppression_or_budget() {
    let mut engine = engine_settle();
    let target = rect(0, 0, 200, 90);
    let observed = rect(0, 0, 40, 90);
    let attempt = frame_attempt(target, Some(observed), FrameSetter::Accepted, 1000);
    stage_frames(&mut engine, 1, observed, vec![attempt.clone()], 1000);
    engine.tx(|tx| tx.settle_frames());
    let captured_frames: Vec<crate::world_attempts::FrameAttemptEvidence> = engine
        .world
        .staged
        .observation
        .property_attempts
        .iter()
        .filter_map(crate::world_attempts::PropertyAttempt::as_frame)
        .cloned()
        .collect();
    assert_eq!(
        captured_frames,
        vec![crate::world_attempts::frame_evidence(&attempt)],
        "current capture"
    );
    let memory = engine
        .world
        .settlement
        .frames
        .get(&WindowId("win-a".to_owned()))
        .expect("clamp recorded")
        .clone();
    assert_eq!(
        (
            memory.desired,
            memory.observed,
            memory.clamped,
            memory.last_ms
        ),
        (target, observed, true, 1000)
    );
    assert_eq!(burst_of(&engine), (1, 1000), "captured clock");
    // Identical restage is a lost-ack redelivery: nothing renews.
    stage_frames(&mut engine, 2, observed, vec![attempt.clone()], 1000);
    engine.tx(|tx| tx.settle_frames());
    assert_eq!(
        engine
            .world
            .settlement
            .frames
            .get(&WindowId("win-a".to_owned())),
        Some(&memory),
        "exact replay"
    );
    assert_eq!(burst_of(&engine).0, 1, "no re-spend");
    // An older stamp for the same pair is stale, not fresh proof.
    let older = frame_attempt(target, Some(observed), FrameSetter::Accepted, 500);
    stage_frames(&mut engine, 3, observed, vec![older], 1500);
    engine.tx(|tx| tx.settle_frames());
    assert_eq!(
        engine
            .world
            .settlement
            .frames
            .get(&WindowId("win-a".to_owned())),
        Some(&memory),
        "older replay"
    );
    // Fresh engine control consumes from the current capture alone.
    let mut fresh = engine_settle();
    stage_frames(&mut fresh, 2, observed, vec![attempt.clone()], 1000);
    fresh.tx(|tx| tx.settle_frames());
    assert_eq!(
        fresh
            .world
            .settlement
            .frames
            .get(&WindowId("win-a".to_owned())),
        Some(&memory),
        "no-history consumption"
    );
}

#[test]
fn settle_frames_learned_counterevidence_vetoes_and_relearns() {
    let mut engine = engine_settle();
    let grown = rect(0, 0, 120, 90);
    let target = rect(0, 0, 40, 90);
    let small = rect(0, 0, 40, 90);
    // Asynchronous growth: readback proves dispatch at target, then the
    // staged fact holds the larger stable size.
    let learn = frame_attempt(target, Some(target), FrameSetter::Accepted, 1000);
    stage_frames(&mut engine, 1, grown, vec![learn], 1000);
    engine.tx(|tx| tx.settle_frames());
    assert_eq!(learned_of(&engine), Some((Some(120), None)), "learn");
    // A smaller observation with a fresh refused attempt is transient
    // preimage: the floor survives while the attempt still spends.
    let refused = frame_attempt(target, Some(small), FrameSetter::Refused, 2000);
    stage_frames(&mut engine, 2, small, vec![refused], 2000);
    engine.tx(|tx| tx.settle_frames());
    assert_eq!(learned_of(&engine), Some((Some(120), None)), "veto");
    assert_eq!(burst_of(&engine).0, 2, "vetoed spends");
    // A stable eligible smaller observation with only a clockless
    // attempt (no ordering claim) clears the floor.
    let clockless = frame_attempt(target, None, FrameSetter::Accepted, 0);
    stage_frames(&mut engine, 3, small, vec![clockless], 3000);
    engine.tx(|tx| tx.settle_frames());
    assert_eq!(learned_of(&engine), None, "cleared");
    // The same growth evidence re-establishes the floor.
    let relearn = frame_attempt(target, Some(target), FrameSetter::Accepted, 4000);
    stage_frames(&mut engine, 4, grown, vec![relearn], 4000);
    engine.tx(|tx| tx.settle_frames());
    assert_eq!(learned_of(&engine), Some((Some(120), None)), "relearn");
    assert!(engine.world.settlement.frames.is_empty(), "no async clamp");
    // Populate the clamp map with an actual inexact synchronous readback
    // so the close leg still proves removal from all four maps.
    let clamped = frame_attempt(target, Some(grown), FrameSetter::Accepted, 4100);
    stage_frames(&mut engine, 5, grown, vec![clamped], 4100);
    engine.tx(|tx| tx.settle_frames());
    // Explicit close retires all four maps even though retained
    // membership would otherwise keep the lifetime.
    let id = WindowId("win-a".to_owned());
    engine.world.workspace.members.insert(
        id.clone(),
        MemberState {
            home: home_key("out-a"),
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
    assert!(
        engine.world.settlement.frames.contains_key(&id)
            && engine.world.settlement.consumed_frames.contains_key(&id)
            && engine.world.settlement.learned_mins.contains_key(&id)
            && engine.world.settlement.frame_bursts.contains_key(&id),
        "populated before close"
    );
    let close_v4 = v4_report(6, Vec::new(), vec![id.clone()]);
    stage_v4_ingested(&mut engine, &close_v4);
    engine.tx(|tx| tx.settle_frames());
    assert!(
        !engine.world.settlement.frames.contains_key(&id)
            && !engine.world.settlement.consumed_frames.contains_key(&id)
            && !engine.world.settlement.learned_mins.contains_key(&id)
            && !engine.world.settlement.frame_bursts.contains_key(&id),
        "close retires all four"
    );
    assert!(
        engine.world.workspace.members.contains_key(&id),
        "close loop retired, not prune"
    );
}

#[test]
fn settle_frames_burst_quiet_gap_rearms_from_captured_clock() {
    let mut engine = engine_settle();
    let target = rect(0, 0, 200, 90);
    let first = rect(0, 0, 40, 90);
    let drifted = rect(0, 0, 60, 90);
    let one = frame_attempt(target, Some(first), FrameSetter::Accepted, 1000);
    stage_frames(&mut engine, 1, first, vec![one], 1000);
    engine.tx(|tx| tx.settle_frames());
    assert_eq!(burst_of(&engine), (1, 1000));
    // Drift after a proven >=500ms quiet gap re-arms then spends once.
    let two = frame_attempt(target, Some(drifted), FrameSetter::Accepted, 1800);
    stage_frames(&mut engine, 2, drifted, vec![two], 1800);
    engine.tx(|tx| tx.settle_frames());
    let rearmed = *engine
        .world
        .settlement
        .frame_bursts
        .get(&WindowId("win-a".to_owned()))
        .expect("burst retained");
    assert_eq!((rearmed.attempts, rearmed.last_change_ms), (1, 1800));
    assert_eq!(rearmed.observed, drifted);
    // Inside the burst the count accumulates with no quiet gap.
    let three = frame_attempt(target, Some(drifted), FrameSetter::Accepted, 1900);
    stage_frames(&mut engine, 3, drifted, vec![three], 1900);
    engine.tx(|tx| tx.settle_frames());
    assert_eq!(burst_of(&engine).0, 2, "accumulates");
}

// --- Unit 4b-2b: `settle_selection_feedback` reads the staged capture ---
//
// The seeds below are test-only retained bindings and homing marks (NOT v4
// runtime or scenario execution): each intake stages real v4 lanes
// and the no-arg settle consumes only the current staged observation.

fn sel_feedback(id: &str, revision: u64, arrival: Vec<ArrivalBracket>) -> FocusFeedback {
    FocusFeedback {
        id: id.to_owned(),
        target: Some(WindowId("win-a".to_owned())),
        revision,
        disposition: crate::world_report::FocusDisposition::Called {
            setter: crate::world_report::FrameSetter::Accepted,
            reason: VisibilityReason::Empty,
        },
        pre: None,
        post: Some(WindowId("win-a".to_owned())),
        foreground_proven: true,
        arrival,
        attempt_ms: 17,
    }
}

fn sel_sample(obs: u64) -> VisibilitySample {
    VisibilitySample {
        obs,
        lifetime_matched: Some(true),
        visibility: VisibilityFact {
            visible: Some(true),
            suppression_owned: Some(false),
        },
        minimized: Some(false),
        host_hidden: Some(false),
    }
}

fn sel_bracket_output(obs: u64) -> ArrivalBracket {
    ArrivalBracket {
        window: WindowId("win-a".to_owned()),
        obs,
        before: sel_sample(obs),
        location: ArrivalLocation::Output {
            out: Some(OutputId("out-a".to_owned())),
        },
        frame: Some(rect(0, 0, 40, 90)),
        after: sel_sample(obs),
    }
}

fn sel_bracket_native(native: &str, obs: u64) -> ArrivalBracket {
    let mut bracket = sel_bracket_output(obs);
    bracket.location = ArrivalLocation::Native {
        home: Some(WorkspaceRef::Native {
            output: OutputId("out-a".to_owned()),
            workspace: crate::ids::NativeWorkspaceId::parse(native).expect("native id"),
        }),
    };
    bracket
}

/// Test-only retained binding seed (NOT runtime scenario execution).
/// Focus-bearing seeds freeze one shown member and mint the producer's
/// `fx-3` arrival grant (`await_shown`, see `resolve_selection_focus`);
/// focusless seeds mint no effect and freeze no members.
fn seed_selection_binding(
    engine: &mut WorldEngine,
    parent_op: &str,
    effect: bool,
    outputs: &[&str],
) {
    let id = WindowId("win-a".to_owned());
    let mut view_targets = BTreeMap::new();
    for output in outputs {
        view_targets.insert(
            OutputId((*output).to_owned()),
            crate::world_selection::SelectionViewTarget::pending(home_key(output), None),
        );
    }
    engine.world.settlement.retained_selection.insert(
        OutputId("out-a".to_owned()),
        RetainedSelection {
            effect: effect.then(|| {
                let mut effect = OneShotEffect::explicit_focus(3, id.clone(), 1);
                effect.await_shown = true;
                effect
            }),
            parent_op: parent_op.to_owned(),
            home: home_key("out-a"),
            rev: 1,
            obs: 1,
            members: if effect {
                vec![FrozenArrivalMember {
                    window: id.clone(),
                    home: home_key("out-a"),
                }]
            } else {
                Vec::new()
            },
            switch_members: Vec::new(),
            switch_evidence: BTreeMap::new(),
            feedback: None,
            arrival_ready: false,
            observed_focus: false,
            scoped_pick: false,
            view_targets,
            view_raw: BTreeMap::new(),
            selected: outputs.iter().map(|o| home_key(o)).collect(),
            affected: outputs.iter().map(|o| OutputId((*o).to_owned())).collect(),
        },
    );
}

#[allow(clippy::too_many_arguments)]
fn stage_selection(
    engine: &mut WorldEngine,
    seq: u64,
    views: Vec<ViewAttempt>,
    feedback: Vec<FocusFeedback>,
    complete: bool,
    barrier: bool,
    held: Vec<HeldWindowRow>,
) {
    let mut v4report = report_v4_simple(
        seq,
        vec![screen("out-a", 0)],
        Vec::new(),
        Vec::new(),
        held,
        Vec::new(),
    );
    // Both obligated outputs are known carried screens, so
    // wrong-output tuples are genuine mismatches, not unknown outputs.
    v4report.screens.push(screen("out-b", 800));
    v4report.inventory_complete = complete;
    v4report.gesture_barrier = barrier;
    v4report.view_attempts = views;
    v4report.focus_feedback = feedback;
    stage_v4_ingested(engine, &v4report);
    // Test-only homing seed (NOT runtime execution): marks win-a homed so
    // the arrival join evaluates against the staged capture.
    engine
        .world
        .staged
        .homing
        .insert(WindowId("win-a".to_owned()), home_key("out-a"));
}

fn assert_selection(
    engine: &WorldEngine,
    views: usize,
    feedback: Option<FocusFeedback>,
    proven: bool,
    ready: bool,
    what: &str,
) {
    let binding = engine
        .world
        .settlement
        .retained_selection
        .get(&OutputId("out-a".to_owned()))
        .expect("binding retained");
    assert_eq!(binding.view_raw.len(), views, "{what} views");
    assert_eq!(binding.feedback, feedback, "{what} feedback");
    let classified = binding.feedback.as_ref().is_some_and(|row| {
        crate::world_focus::classify_focus_feedback(
            &crate::world_report::FocusTarget::Window(WindowId("win-a".to_owned())),
            row,
        ) == crate::world_focus::FocusVerdict::Proven
    });
    assert_eq!(
        (classified, binding.arrival_ready),
        (proven, ready),
        "{what} flags"
    );
    // The receipt latch alone mints no terminal: the switch settle owns
    // proof assembly, and the binding stays retained.
    assert!(
        engine.world.settlement.switch_settled.is_empty(),
        "{what} no terminal"
    );
}

#[test]
fn settle_selection_feedback_first_exact_tuples_latch_from_staged_capture() {
    let mut engine = engine_settle();
    seed_selection_binding(&mut engine, "op-3", true, &["out-a"]);
    // Wrong tuples correlate with nothing and latch nothing. The
    // decoder rejects duplicate view operation ids even across
    // outputs, so each wrong tuple stages alone on an advancing
    // sequence.
    let wrong_views = vec![
        ViewAttempt {
            operation_id: "op-9".to_owned(),
            ..view_row("op-3")
        },
        ViewAttempt {
            target_workspace: "ws-9".to_owned(),
            ..view_row("op-3")
        },
        ViewAttempt {
            target_output: OutputId("out-b".to_owned()),
            ..view_row("op-3")
        },
    ];
    let wrong_feedback = vec![
        focus_row("fx-9", 1),
        focus_row("fx-3", 2),
        FocusFeedback {
            target: Some(WindowId("win-b".to_owned())),
            ..focus_row("fx-3", 1)
        },
    ];
    for (index, wrong) in wrong_views.into_iter().enumerate() {
        let seq = index as u64 + 1;
        stage_selection(
            &mut engine,
            seq,
            vec![wrong],
            wrong_feedback.clone(),
            true,
            false,
            Vec::new(),
        );
        engine.tx(|tx| tx.settle_selection_feedback());
        assert_selection(&engine, 0, None, false, false, "mismatch");
    }
    // The first exact tuples latch under held/incomplete/barrier: no
    // readability gate, no sweep authority.
    let matched = sel_feedback("fx-3", 1, vec![sel_bracket_output(4)]);
    stage_selection(
        &mut engine,
        4,
        vec![view_row("op-3")],
        vec![matched.clone()],
        false,
        true,
        vec![held_window_row("win-a", "out-a", 0)],
    );
    engine.tx(|tx| tx.settle_selection_feedback());
    assert_eq!(
        engine
            .world
            .settlement
            .retained_selection
            .get(&OutputId("out-a".to_owned()))
            .expect("binding")
            .view_raw
            .get(&OutputId("out-a".to_owned())),
        Some(&crate::world_attempts::PropertyAttempt::from_view_attempt(
            &view_row("op-3")
        )),
        "exact view tuple"
    );
    assert_selection(&engine, 1, Some(matched.clone()), true, true, "hold latch");
    // A contradictory same-tuple row cannot replace the original.
    stage_selection(
        &mut engine,
        5,
        vec![ViewAttempt {
            disposition: FrameSetter::Refused,
            ..view_row("op-3")
        }],
        vec![FocusFeedback {
            disposition: crate::world_report::FocusDisposition::Called {
                setter: FrameSetter::Refused,
                reason: VisibilityReason::Empty,
            },
            foreground_proven: false,
            arrival: Vec::new(),
            ..matched.clone()
        }],
        true,
        false,
        Vec::new(),
    );
    engine.tx(|tx| tx.settle_selection_feedback());
    assert_selection(
        &engine,
        1,
        Some(matched.clone()),
        true,
        true,
        "same tuple kept",
    );
    assert_eq!(
        engine
            .world
            .settlement
            .retained_selection
            .get(&OutputId("out-a".to_owned()))
            .expect("binding")
            .view_raw
            .get(&OutputId("out-a".to_owned())),
        Some(&crate::world_attempts::PropertyAttempt::from_view_attempt(
            &view_row("op-3")
        )),
        "original view row kept"
    );
    // Same-lane focus ordering: the first exact row wins within one
    // lane. Repeated focus rows are decoder-preserved facts (no
    // duplicate restriction on the lane); duplicate view attempts are
    // decoder-rejected per operation id, so views keep cross-report
    // coverage only.
    let mut ordered = engine_settle();
    seed_selection_binding(&mut ordered, "op-3", true, &["out-a"]);
    let first = sel_feedback("fx-3", 1, vec![sel_bracket_output(6)]);
    stage_selection(
        &mut ordered,
        6,
        vec![view_row("op-3")],
        vec![
            first.clone(),
            FocusFeedback {
                disposition: crate::world_report::FocusDisposition::Called {
                    setter: FrameSetter::Refused,
                    reason: VisibilityReason::Empty,
                },
                foreground_proven: false,
                arrival: Vec::new(),
                ..first.clone()
            },
        ],
        true,
        false,
        Vec::new(),
    );
    ordered.tx(|tx| tx.settle_selection_feedback());
    assert_selection(&ordered, 1, Some(first), true, true, "lane order");
    // Empty later lanes never clear the latch: the current capture
    // replaces the older staged observation, never rereads it.
    stage_selection(
        &mut engine,
        7,
        Vec::new(),
        Vec::new(),
        true,
        false,
        Vec::new(),
    );
    engine.tx(|tx| tx.settle_selection_feedback());
    assert_selection(
        &engine,
        1,
        Some(matched.clone()),
        true,
        true,
        "empty restage keeps",
    );
    // A future-dated bracket latches feedback without arrival. The
    // bound itself is already discriminated by the first latch
    // (in-window proves, future-dated holds); the later receipt only
    // shows historical no-regrade: its watermark now covers the old
    // sample, yet the latched row is never re-graded, even with a
    // fresh in-window row in the lane.
    let mut fresh = engine_settle();
    seed_selection_binding(&mut fresh, "op-3", true, &["out-a"]);
    let future = sel_feedback("fx-3", 1, vec![sel_bracket_output(9)]);
    stage_selection(
        &mut fresh,
        2,
        vec![view_row("op-3")],
        vec![future.clone()],
        true,
        false,
        Vec::new(),
    );
    fresh.tx(|tx| tx.settle_selection_feedback());
    assert_selection(
        &fresh,
        1,
        Some(future.clone()),
        true,
        false,
        "future bracket holds",
    );
    let late = sel_feedback("fx-3", 1, vec![sel_bracket_output(10)]);
    stage_selection(
        &mut fresh,
        10,
        vec![view_row("op-3")],
        vec![late],
        true,
        false,
        Vec::new(),
    );
    fresh.tx(|tx| tx.settle_selection_feedback());
    assert_selection(&fresh, 1, Some(future), true, false, "no upgrade");
}

fn engine_settle_host() -> WorldEngine {
    WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            fullscreen: true,
            maximize: true,
            native_sticky: true,
            above: true,
            ..Default::default()
        },
    )
    .expect("generation")
}

#[test]
fn settle_selection_feedback_view_receipts_independent_focusless_and_host_owned() {
    // Focusless native obligation on a host-owned engine, the realistic
    // retained shape (direct seed bypasses native/domain assembly, so
    // no codec-validity claim): the view raw latches per output while
    // no feedback gate exists without an effect.
    let mut engine = engine_settle_host();
    seed_selection_binding(&mut engine, "op-4", false, &["out-a", "out-b"]);
    let exact_b = ViewAttempt {
        target_output: OutputId("out-b".to_owned()),
        ..view_row("op-4")
    };
    stage_selection(
        &mut engine,
        1,
        vec![view_row("op-4")],
        vec![focus_row("fx-4", 1)],
        true,
        false,
        Vec::new(),
    );
    engine.tx(|tx| tx.settle_selection_feedback());
    assert_selection(&engine, 1, None, false, false, "focusless partial");
    {
        let binding = engine
            .world
            .settlement
            .retained_selection
            .get(&OutputId("out-a".to_owned()))
            .expect("binding");
        assert_eq!(
            binding.view_raw.get(&OutputId("out-a".to_owned())),
            Some(&crate::world_attempts::PropertyAttempt::from_view_attempt(
                &view_row("op-4")
            )),
            "out-a latched"
        );
        assert!(
            !binding.view_raw.contains_key(&OutputId("out-b".to_owned())),
            "out-b still pending"
        );
    }
    // The second output latches on its own exact tuple; a later
    // same-tuple out-a redelivery cannot replace the original (each
    // lane carries one operation id per the decoder rule).
    stage_selection(
        &mut engine,
        2,
        vec![exact_b.clone()],
        Vec::new(),
        true,
        false,
        Vec::new(),
    );
    engine.tx(|tx| tx.settle_selection_feedback());
    assert_selection(&engine, 2, None, false, false, "focusless complete");
    {
        let binding = engine
            .world
            .settlement
            .retained_selection
            .get(&OutputId("out-a".to_owned()))
            .expect("binding");
        assert_eq!(
            binding.view_raw.get(&OutputId("out-a".to_owned())),
            Some(&crate::world_attempts::PropertyAttempt::from_view_attempt(
                &view_row("op-4")
            )),
            "original out-a kept"
        );
        assert_eq!(
            binding.view_raw.get(&OutputId("out-b".to_owned())),
            Some(&crate::world_attempts::PropertyAttempt::from_view_attempt(
                &exact_b
            )),
            "out-b latched"
        );
    }
    stage_selection(
        &mut engine,
        3,
        vec![ViewAttempt {
            disposition: FrameSetter::Refused,
            ..view_row("op-4")
        }],
        Vec::new(),
        true,
        false,
        Vec::new(),
    );
    engine.tx(|tx| tx.settle_selection_feedback());
    assert_selection(&engine, 2, None, false, false, "focusless redelivery");
    assert_eq!(
        engine
            .world
            .settlement
            .retained_selection
            .get(&OutputId("out-a".to_owned()))
            .expect("binding")
            .view_raw
            .get(&OutputId("out-a".to_owned())),
        Some(&crate::world_attempts::PropertyAttempt::from_view_attempt(
            &view_row("op-4")
        )),
        "original out-a survives redelivery"
    );
    // Host-owned native-map translation: the mapped native home proves
    // arrival through the engine's own bindings.
    let mut host = engine_settle_host();
    host.world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "n1".to_owned()), "ws-1".to_owned());
    seed_selection_binding(&mut host, "op-3", true, &["out-a"]);
    let native_ok = sel_feedback("fx-3", 1, vec![sel_bracket_native("n1", 2)]);
    stage_selection(
        &mut host,
        2,
        Vec::new(),
        vec![native_ok.clone()],
        true,
        false,
        Vec::new(),
    );
    host.tx(|tx| tx.settle_selection_feedback());
    assert_selection(&host, 0, Some(native_ok), true, true, "native mapped");
    // An unmapped native home latches feedback without arrival.
    let mut wrong = engine_settle_host();
    wrong
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "n1".to_owned()), "ws-1".to_owned());
    seed_selection_binding(&mut wrong, "op-3", true, &["out-a"]);
    let native_bad = sel_feedback("fx-3", 1, vec![sel_bracket_native("n0", 2)]);
    stage_selection(
        &mut wrong,
        2,
        Vec::new(),
        vec![native_bad.clone()],
        true,
        false,
        Vec::new(),
    );
    wrong.tx(|tx| tx.settle_selection_feedback());
    assert_selection(
        &wrong,
        0,
        Some(native_bad),
        true,
        false,
        "native unmapped holds",
    );
}

// 4b-2c: cursor focus/warp observation family on the staged v4 capture.
// Tests drive the real `stage_facts_v4` lane, then
// seed the post-rollback staged join directly (TEST-ONLY retained
// view/domain/membership seeds: the v4 accepted-run domain assembly is
// unbuilt, so homing, views, and domains below are seeds, never runtime
// proof), then call the shared staged helpers. No conversion, no runtime
// change, no new files.
fn cursor_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            warp: true,
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
        vec![
            ("focusFollowsCursor".to_owned(), RawSettingValue::Bool(true)),
            ("cursorWarp".to_owned(), RawSettingValue::Bool(true)),
        ],
    )
    .expect("generation")
}

#[allow(clippy::too_many_arguments)]
fn stage_cursor(
    engine: &mut WorldEngine,
    seq: u64,
    windows: Vec<WindowFact>,
    focused: &str,
    cursor: Option<(i32, i32)>,
    hit: Option<&str>,
    complete: bool,
    barrier: bool,
) {
    let mut v4report = report_v4_simple(
        seq,
        vec![screen("out-a", 0), screen("out-b", 800)],
        Vec::new(),
        windows,
        Vec::new(),
        Vec::new(),
    );
    v4report.cursor = cursor;
    v4report.cursor_hit = hit.map(|hit| WindowId(hit.to_owned()));
    v4report.focused_global = focused.to_owned();
    v4report.foreground_known = !focused.is_empty();
    v4report.inventory_complete = complete;
    v4report.gesture_barrier = barrier;
    stage_v4_ingested(engine, &v4report);
    seed_cursor_join(engine);
}

/// TEST-ONLY staged join seed: homes every staged fact with a reported
/// screen to that screen's current-view domain and plants one readable
/// domain per output. Stands in for the unbuilt v4 accepted-run domain
/// assembly; the classification under test still comes from the real
/// staged lanes above.
fn seed_cursor_join(engine: &mut WorldEngine) {
    engine
        .world
        .workspace
        .mapping
        .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
    engine
        .world
        .workspace
        .mapping
        .insert("out-b".to_owned(), vec!["ws-2".to_owned()]);
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-1".to_owned());
    engine
        .world
        .workspace
        .views
        .insert("out-b".to_owned(), "ws-2".to_owned());
    let home = |output: &str| DomainKey {
        output: OutputId(output.to_owned()),
        workspace: WorkspaceId(if output == "out-a" { "ws-1" } else { "ws-2" }.to_owned()),
    };
    let mut ids: Vec<WindowId> = engine.world.staged.facts.keys().cloned().collect();
    ids.sort_by(|a, b| a.0.cmp(&b.0));
    let mut homing = BTreeMap::new();
    let mut carriers_a = Vec::new();
    let mut carriers_b = Vec::new();
    for id in &ids {
        let Some(fact) = engine.world.staged.facts.get(id) else {
            continue;
        };
        let output = fact
            .output
            .as_ref()
            .map(|output| output.0.clone())
            .unwrap_or_else(|| "out-a".to_owned());
        if output != "out-a" && output != "out-b" {
            continue;
        }
        let key = home(&output);
        homing.insert(id.clone(), key.clone());
        if let Some(rect) = fact.rect {
            let carrier = EngineWindow {
                window: id.clone(),
                output: key.output.clone(),
                workspace: key.workspace.clone(),
                rect,
                floating: false,
                fit_excluded: false,
                fullscreen: false,
                maximized: false,
                sticky: false,
                fixed_auto: false,
                fixed_suppress: false,
                hints: fact
                    .hints
                    .unwrap_or(crate::size_hints::WindowSizeHints::none()),
            };
            if output == "out-a" {
                carriers_a.push(carrier);
            } else {
                carriers_b.push(carrier);
            }
        }
    }
    engine.world.staged.homing = homing;
    engine.world.staged.domains = vec![
        StagedDomain {
            key: home("out-a"),
            bounds: rect(0, 0, 800, 560),
            gap: 0,
            outer_gap: 0,
            resize: crate::policy::ScaledResize::unscaled(),
            windows: carriers_a,
            focused: WindowId(String::new()),
            minimized: Vec::new(),
            unreadable: Vec::new(),
            closed: Vec::new(),
            readable: true,
            hold: None,
        },
        StagedDomain {
            key: home("out-b"),
            bounds: rect(800, 0, 800, 560),
            gap: 0,
            outer_gap: 0,
            resize: crate::policy::ScaledResize::unscaled(),
            windows: carriers_b,
            focused: WindowId(String::new()),
            minimized: Vec::new(),
            unreadable: Vec::new(),
            closed: Vec::new(),
            readable: true,
            hold: None,
        },
    ];
}

#[test]
fn cursor_staged_pause_and_hover_parity() {
    let mut engine = cursor_engine();
    let windows = || vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    // Baseline: complete, unbarred, focus on win-a, cursor moved onto
    // the win-b hit. The v4 intake stage the same facts first.
    engine.world.focus.prev_cursor = Some((10, 10));
    stage_cursor(
        &mut engine,
        1,
        windows(),
        "win-a",
        Some((110, 10)),
        Some("win-b"),
        true,
        false,
    );
    for window in ["win-a", "win-b"] {
        assert!(
            engine
                .world
                .staged
                .facts
                .contains_key(&WindowId(window.to_owned())),
            "both intakes stage {window}"
        );
    }
    assert!(!engine.cursor_game_paused(), "no pause without fullscreen");
    let effect = engine
        .tx(|tx| tx.take_focus_follows(&BTreeSet::new()))
        .expect("moved cursor over an eligible hit couples");
    assert_eq!(effect.target.0, "win-b", "hover target");
    assert_eq!(effect.cause, EffectCause::FocusFollowsCursor, "hover cause");
    // Arrival: focus catches up to the hover; the same cursor and hit
    // mint nothing more.
    engine.world.focus.prev_cursor = Some((110, 10));
    engine.world.focus.prev_cursor_hit = Some(WindowId("win-b".to_owned()));
    stage_cursor(
        &mut engine,
        2,
        windows(),
        "win-b",
        Some((110, 10)),
        Some("win-b"),
        true,
        false,
    );
    assert!(
        engine
            .tx(|tx| tx.take_focus_follows(&BTreeSet::new()))
            .is_none(),
        "arrival stops minting"
    );
    // Static cursor over an unchanged hover never re-steals after a
    // keyboard move of focus elsewhere.
    engine.world.focus.prev_cursor = Some((110, 10));
    engine.world.focus.prev_cursor_hit = Some(WindowId("win-b".to_owned()));
    stage_cursor(
        &mut engine,
        3,
        windows(),
        "win-a",
        Some((110, 10)),
        Some("win-b"),
        true,
        false,
    );
    assert!(
        engine
            .tx(|tx| tx.take_focus_follows(&BTreeSet::new()))
            .is_none(),
        "static hover never re-steals"
    );
    // Movement alone never couples: the preceding accepted hit is
    // still win-b, so motion inside the same hovered window after
    // focus moved elsewhere is no crossing (crossing-only rule).
    engine.world.focus.prev_cursor = Some((110, 10));
    engine.world.focus.prev_cursor_hit = Some(WindowId("win-b".to_owned()));
    stage_cursor(
        &mut engine,
        4,
        windows(),
        "win-a",
        Some((120, 10)),
        Some("win-b"),
        true,
        false,
    );
    assert!(
        engine
            .tx(|tx| tx.take_focus_follows(&BTreeSet::new()))
            .is_none(),
        "moved cursor over the same hit never reclaims"
    );
    // Transition alone never couples either: the preceding accepted
    // hit advances to each staged hit, but a new hit under a static
    // cursor (content arriving under a resting pointer) is not an
    // entry.
    engine.world.focus.prev_cursor = Some((120, 10));
    engine.world.focus.prev_cursor_hit = Some(WindowId("win-b".to_owned()));
    stage_cursor(
        &mut engine,
        5,
        windows(),
        "win-b",
        Some((120, 10)),
        Some("win-a"),
        true,
        false,
    );
    assert!(
        engine
            .tx(|tx| tx.take_focus_follows(&BTreeSet::new()))
            .is_none(),
        "new hit under a static cursor never couples"
    );
    // Static counterpart: the same cursor over the same preceding hit
    // mints nothing.
    engine.world.focus.prev_cursor = Some((120, 10));
    engine.world.focus.prev_cursor_hit = Some(WindowId("win-a".to_owned()));
    stage_cursor(
        &mut engine,
        6,
        windows(),
        "win-b",
        Some((120, 10)),
        Some("win-a"),
        true,
        false,
    );
    assert!(
        engine
            .tx(|tx| tx.take_focus_follows(&BTreeSet::new()))
            .is_none(),
        "static cursor over the recorded hover mints nothing"
    );
    // Incomplete inventory, gesture barrier, and a held home scope all
    // gate, with the cursor still moved onto an eligible hit.
    engine.world.focus.prev_cursor = Some((10, 10));
    stage_cursor(
        &mut engine,
        7,
        windows(),
        "win-a",
        Some((110, 10)),
        Some("win-b"),
        false,
        false,
    );
    assert!(
        engine
            .tx(|tx| tx.take_focus_follows(&BTreeSet::new()))
            .is_none(),
        "incomplete inventory gates"
    );
    stage_cursor(
        &mut engine,
        8,
        windows(),
        "win-a",
        Some((110, 10)),
        Some("win-b"),
        true,
        true,
    );
    assert!(
        engine
            .tx(|tx| tx.take_focus_follows(&BTreeSet::new()))
            .is_none(),
        "gesture barrier gates"
    );
    stage_cursor(
        &mut engine,
        9,
        windows(),
        "win-a",
        Some((110, 10)),
        Some("win-b"),
        true,
        false,
    );
    let mut held = BTreeSet::new();
    held.insert(home_key("out-a"));
    assert!(
        engine.tx(|tx| tx.take_focus_follows(&held)).is_none(),
        "held home scope gates"
    );
    // Game pause reads the CURRENT staged capture: a focused
    // fullscreen game pauses hover despite the moved cursor and hit.
    let mut game_windows = windows();
    let mut game = fact("game", "out-a", 200);
    game.fullscreen = Some(true);
    game_windows.push(game);
    engine.world.focus.prev_cursor = Some((10, 10));
    stage_cursor(
        &mut engine,
        10,
        game_windows,
        "game",
        Some((110, 10)),
        Some("win-b"),
        true,
        false,
    );
    assert!(engine.cursor_game_paused(), "focused fullscreen pauses");
    assert!(
        engine
            .tx(|tx| tx.take_focus_follows(&BTreeSet::new()))
            .is_none(),
        "game pause gates hover"
    );
    // Prior capture does not leak: refocusing away clears the pause on
    // the next staged observation.
    engine.world.focus.prev_cursor = Some((110, 10));
    engine.world.focus.prev_cursor_hit = Some(WindowId("win-b".to_owned()));
    stage_cursor(
        &mut engine,
        11,
        windows(),
        "win-a",
        Some((120, 10)),
        Some("win-b"),
        true,
        false,
    );
    assert!(!engine.cursor_game_paused(), "pause clears on refocus");
    // The pause neither froze nor rewound the preceding accepted hit:
    // seq-10 already named win-b, so motion inside win-b after the
    // pause lifts is same-window motion, not a fresh entry. Hover
    // couples again only on a genuine crossing after this.
    assert!(
        engine
            .tx(|tx| tx.take_focus_follows(&BTreeSet::new()))
            .is_none(),
        "moved cursor over the pre-pause hit never reclaims"
    );
}

#[test]
fn cursor_v4_capability_hold_kills_hover() {
    // v4-only: a capability-held cursor-hit subject has no classified
    // eligibility, isolated to the sticky conflict. Both engines bind
    // maximize support and stage the identical v4 report; only the held
    // engine withholds native_sticky support, so only its sticky hit
    // grades. The same TEST-ONLY join seeds both engines and the seeded
    // rings/views match, so the mint/no-mint split comes from
    // classification, never seed drift.
    let caps = |native_sticky: bool| HostCapabilities {
        native_sticky,
        maximize: true,
        ..Default::default()
    };
    let settings = || vec![("focusFollowsCursor".to_owned(), RawSettingValue::Bool(true))];
    let mut supported = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        caps(true),
        settings(),
    )
    .expect("generation");
    let mut held = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        caps(false),
        settings(),
    )
    .expect("generation");
    let mut sticky = fact("win-a", "out-a", 0);
    sticky.sticky = Some(true);
    let mut report = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![sticky],
        Vec::new(),
        Vec::new(),
    );
    report.cursor = Some((10, 10));
    report.cursor_hit = Some(WindowId("win-a".to_owned()));
    report.focused_global = "win-b".to_owned();
    report.foreground_known = true;
    stage_v4_ingested(&mut supported, &report);
    stage_v4_ingested(&mut held, &report);
    // Raw lanes retain the original rows on both engines.
    for engine in [&supported, &held] {
        assert_eq!(
            engine.world.staged.observation.cursor_hit,
            Some(WindowId("win-a".to_owned())),
            "raw capture keeps the original hit"
        );
        assert!(
            engine
                .world
                .staged
                .observation
                .raw_windows
                .iter()
                .any(|fact| fact.window.0 == "win-a"),
            "raw capture keeps the original fact"
        );
    }
    // The held engine grades the sticky conflict to a ConflictingFact row
    // with no classified fact; the supported engine classifies the same
    // fact.
    let held_row = held
        .world
        .staged
        .held_windows
        .iter()
        .find(|held| held.window.0 == "win-a")
        .expect("sticky conflict grades to a held row");
    assert_eq!(
        held_row.kind,
        RowDiagnosticKind::ConflictingFact,
        "graded hold carries the conflicting-fact kind"
    );
    assert!(
        !held
            .world
            .staged
            .facts
            .contains_key(&WindowId("win-a".to_owned())),
        "graded hold leaves no classified fact"
    );
    assert!(
        supported
            .world
            .staged
            .facts
            .contains_key(&WindowId("win-a".to_owned())),
        "supported intake classifies the same fact"
    );
    // Same TEST-ONLY join on both engines; the seeded rings/views match.
    seed_cursor_join(&mut supported);
    seed_cursor_join(&mut held);
    assert_eq!(
        supported.world.workspace.views, held.world.workspace.views,
        "seeded views match"
    );
    assert_eq!(
        supported.world.workspace.mapping, held.world.workspace.mapping,
        "seeded rings match"
    );
    assert_eq!(
        supported
            .world
            .staged
            .domains
            .iter()
            .map(|domain| domain.key.clone())
            .collect::<Vec<_>>(),
        held.world
            .staged
            .domains
            .iter()
            .map(|domain| domain.key.clone())
            .collect::<Vec<_>>(),
        "seeded domain keys match"
    );
    supported.world.focus.prev_cursor = Some((0, 0));
    held.world.focus.prev_cursor = Some((0, 0));
    // Normative automatic restriction (docs/decisions/focus.md): hover
    // never targets a sticky victim, so the supported engine mints nothing
    // despite classifying the fact; the held engine mints nothing because
    // the sticky conflict grades to a held row with no classified fact.
    // The classification split above (held row vs classified fact) is the
    // capability-hold discriminator.
    assert!(
        supported
            .tx(|tx| tx.take_focus_follows(&BTreeSet::new()))
            .is_none(),
        "sticky hover never couples even when classified"
    );
    assert!(
        held.tx(|tx| tx.take_focus_follows(&BTreeSet::new()))
            .is_none(),
        "capability-held hit mints nothing"
    );
}

fn warp_row(
    window: &str,
    output: &str,
    workspace: &str,
    frame: Option<crate::geometry::Rect>,
) -> WindowDesire {
    WindowDesire {
        lifetime: WindowId(window.to_owned()),
        output: OutputId(output.to_owned()),
        workspace: workspace.to_owned(),
        allocation: frame,
        effective_frame: frame,
        frame_authority: ScopeAuthority::Controlled,
        membership_authority: ScopeAuthority::Controlled,
        floating: false,
        float_origin: None,
        frame_operation: None,
        command_seq: None,
        visibility: None,
        visibility_authority: ScopeAuthority::Untouched,
        state: Vec::new(),
    }
}

fn warp_rows(frame_b: Option<crate::geometry::Rect>) -> Vec<WindowDesire> {
    vec![
        warp_row("win-a", "out-a", "ws-1", Some(rect(0, 0, 40, 90))),
        warp_row("win-b", "out-b", "ws-2", frame_b),
    ]
}

/// Stage the warp family on the cursor rig, then stamp the report's
/// hardware-origin pointer generation explicitly (the shared `stage_cursor`
/// helper leaves it unknown).
fn stage_warp_cursor(
    engine: &mut WorldEngine,
    seq: u64,
    cursor: Option<(i32, i32)>,
    complete: bool,
    barrier: bool,
    pointer: Option<u64>,
) {
    stage_cursor(
        engine,
        seq,
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
        "win-a",
        cursor,
        None,
        complete,
        barrier,
    );
    std::sync::Arc::make_mut(&mut engine.world.staged.observation).pointer_activity = pointer;
}

/// Seat the validated winning focus exactly as the run's winner drain would
/// before the warp projection (staged homing is seeded by the cursor rig).
fn seat_warp_focus(engine: &mut WorldEngine, target: &str, revision: u64) {
    engine.tx(|tx| {
        tx.note_focus_decision(
            &WindowId(target.to_owned()),
            FocusRequestCause::ExplicitCommand,
            Some(11),
            revision,
        );
    });
}

/// Seat `target` at `revision` and project the warp for that same issuing
/// revision: the only path that may mint a fresh request.
fn mint_warp(
    engine: &mut WorldEngine,
    target: &str,
    revision: u64,
    windows: &[WindowDesire],
    held_scopes: &BTreeSet<DomainKey>,
) -> Option<WarpRequest> {
    seat_warp_focus(engine, target, revision);
    engine.tx(|tx| tx.warp_for_publish(windows, held_scopes, revision))
}

fn set_spent(engine: &mut WorldEngine, spent: Option<&str>) {
    std::sync::Arc::make_mut(&mut engine.world.staged.observation).warp_spent =
        spent.map(str::to_owned);
}

#[test]
fn warp_staged_clamp_and_winner_parity() {
    // Cursor on out-a; win-b's effective-frame centre (860, 570) falls
    // below out-b's staged work area, so the staged work area clamps it
    // to (860, 559). out-a's staged full rect proves the cursor output.
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, Some((10, 10)), true, false, Some(7));
    let rows = warp_rows(Some(rect(810, 520, 100, 100)));
    let request = mint_warp(&mut engine, "win-b", 3, &rows, &BTreeSet::new())
        .expect("cross-output warp mints");
    assert_eq!(request.id, "warp-0");
    assert_eq!(request.target.0, "win-b");
    assert_eq!(request.revision, 3);
    assert_eq!(request.output.0, "out-b");
    assert_eq!(request.workspace.0, "ws-2");
    assert_eq!(request.point, (860, 559));
    assert_eq!(request.pointer_baseline, Some(7));

    // The VALIDATED winner decides. A same-output winner (win-a on the
    // cursor output) never warps, even though the loser targeted another
    // output.
    let mut veto_engine = cursor_engine();
    stage_warp_cursor(&mut veto_engine, 1, Some((10, 10)), true, false, Some(7));
    seat_warp_focus(&mut veto_engine, "win-a", 3);
    assert_eq!(
        veto_engine.tx(|tx| tx.warp_for_publish(&rows, &BTreeSet::new(), 3)),
        None,
        "same-output validated winner never warps"
    );
}

#[test]
fn warp_staged_pauses_and_holds_withhold() {
    let rows = warp_rows(Some(rect(810, 520, 100, 100)));
    // Held destination scope withholds the point.
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, Some((10, 10)), true, false, Some(1));
    let mut held = BTreeSet::new();
    held.insert(DomainKey {
        output: OutputId("out-b".to_owned()),
        workspace: WorkspaceId("ws-2".to_owned()),
    });
    assert_eq!(
        mint_warp(&mut engine, "win-b", 3, &rows, &held),
        None,
        "held destination withholds warp"
    );
    // Incomplete inventory pauses the request.
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, Some((10, 10)), false, false, Some(1));
    assert_eq!(
        mint_warp(&mut engine, "win-b", 3, &rows, &BTreeSet::new()),
        None,
        "incomplete inventory pauses warp"
    );
    // A gesture barrier pauses the request.
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, Some((10, 10)), true, true, Some(1));
    assert_eq!(
        mint_warp(&mut engine, "win-b", 3, &rows, &BTreeSet::new()),
        None,
        "gesture barrier pauses warp"
    );
    // A focused fullscreen game pauses the request.
    let mut engine = cursor_engine();
    let mut game_windows = vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)];
    let mut game = fact("game", "out-a", 200);
    game.fullscreen = Some(true);
    game_windows.push(game);
    stage_cursor(
        &mut engine,
        1,
        game_windows,
        "game",
        Some((10, 10)),
        None,
        true,
        false,
    );
    std::sync::Arc::make_mut(&mut engine.world.staged.observation).pointer_activity = Some(1);
    assert!(
        engine.cursor_game_paused(),
        "report runs under the game pause"
    );
    assert_eq!(
        mint_warp(&mut engine, "win-b", 3, &rows, &BTreeSet::new()),
        None,
        "game pause withholds warp"
    );
    // Unknown and off-screen cursors warp nothing.
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, None, true, false, Some(1));
    assert_eq!(
        mint_warp(&mut engine, "win-b", 3, &rows, &BTreeSet::new()),
        None,
        "cursorless report warps nothing"
    );
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, Some((5000, 5000)), true, false, Some(1));
    assert_eq!(
        mint_warp(&mut engine, "win-b", 3, &rows, &BTreeSet::new()),
        None,
        "off-screen cursor warps nothing"
    );
}

#[test]
fn warp_retains_across_observation_and_moving_frame() {
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, Some((10, 10)), true, false, Some(2));
    let rows = warp_rows(Some(rect(810, 520, 100, 100)));
    let first = mint_warp(&mut engine, "win-b", 3, &rows, &BTreeSet::new()).expect("minted warp");
    // Observation-only reply: no fresh focus decision, identical facts. A
    // strictly newer issuing revision proves freshness never re-mints.
    let retained = engine
        .tx(|tx| tx.warp_for_publish(&rows, &BTreeSet::new(), 4))
        .expect("retained warp");
    assert_eq!(retained, first, "observation-only reply retains identity");
    // The target frame legitimately moves: the frozen point never
    // recenters, and the id/revision stay identical.
    let moved = warp_rows(Some(rect(820, 100, 60, 60)));
    let after = engine
        .tx(|tx| tx.warp_for_publish(&moved, &BTreeSet::new(), 4))
        .expect("retained warp");
    assert_eq!(after, first, "moving frame retains the frozen request");
}

#[test]
fn warp_clears_on_target_departure() {
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, Some((10, 10)), true, false, Some(3));
    let rows = warp_rows(Some(rect(810, 520, 100, 100)));
    assert!(mint_warp(&mut engine, "win-b", 3, &rows, &BTreeSet::new()).is_some());
    let gone = vec![warp_row("win-a", "out-a", "ws-1", Some(rect(0, 0, 40, 90)))];
    assert_eq!(
        engine.tx(|tx| tx.warp_for_publish(&gone, &BTreeSet::new(), 4)),
        None,
        "target row departure clears the request"
    );
}

#[test]
fn warp_clears_on_unreadable_frame_and_rehome() {
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, Some((10, 10)), true, false, Some(3));
    let rows = warp_rows(Some(rect(810, 520, 100, 100)));
    assert!(mint_warp(&mut engine, "win-b", 3, &rows, &BTreeSet::new()).is_some());
    let frameless = warp_rows(None);
    assert_eq!(
        engine.tx(|tx| tx.warp_for_publish(&frameless, &BTreeSet::new(), 4)),
        None,
        "unreadable target frame clears the request"
    );
    // Fresh mint, then a rehomed row (different workspace) clears.
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, Some((10, 10)), true, false, Some(3));
    assert!(mint_warp(&mut engine, "win-b", 3, &rows, &BTreeSet::new()).is_some());
    let rehomed = vec![
        warp_row("win-a", "out-a", "ws-1", Some(rect(0, 0, 40, 90))),
        warp_row("win-b", "out-b", "ws-9", Some(rect(810, 520, 100, 100))),
    ];
    assert_eq!(
        engine.tx(|tx| tx.warp_for_publish(&rehomed, &BTreeSet::new(), 4)),
        None,
        "target rehoming clears the request"
    );
}

#[test]
fn warp_clears_on_incomplete_inventory_after_mint() {
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, Some((10, 10)), true, false, Some(3));
    let rows = warp_rows(Some(rect(810, 520, 100, 100)));
    assert!(mint_warp(&mut engine, "win-b", 3, &rows, &BTreeSet::new()).is_some());
    stage_warp_cursor(&mut engine, 2, Some((10, 10)), false, false, Some(3));
    assert_eq!(
        engine.tx(|tx| tx.warp_for_publish(&rows, &BTreeSet::new(), 4)),
        None,
        "incomplete inventory clears the retained request"
    );
}

#[test]
fn warp_clears_when_cursor_reaches_pending_output() {
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, Some((10, 10)), true, false, Some(1));
    let rows = warp_rows(Some(rect(810, 520, 100, 100)));
    let first = mint_warp(&mut engine, "win-b", 3, &rows, &BTreeSet::new()).expect("minted warp");
    // The cursor now reads on the pending destination output: never
    // publish a same-output warp.
    stage_warp_cursor(&mut engine, 2, Some((900, 10)), true, false, Some(1));
    assert_eq!(
        engine.tx(|tx| tx.warp_for_publish(&rows, &BTreeSet::new(), 4)),
        None,
        "cursor on the pending output clears: {}",
        first.id
    );
}

#[test]
fn warp_spend_retires_exact_id_only() {
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, Some((10, 10)), true, false, Some(1));
    let rows = warp_rows(Some(rect(810, 520, 100, 100)));
    let first = mint_warp(&mut engine, "win-b", 3, &rows, &BTreeSet::new()).expect("minted warp");
    // A different spent id does nothing.
    set_spent(&mut engine, Some("warp-999"));
    let other = engine
        .tx(|tx| tx.warp_for_publish(&rows, &BTreeSet::new(), 4))
        .expect("different spend retains");
    assert_eq!(other, first);
    // The exact spent id retires; the next reply carries none.
    set_spent(&mut engine, Some(first.id.as_str()));
    assert_eq!(
        engine.tx(|tx| tx.warp_for_publish(&rows, &BTreeSet::new(), 5)),
        None,
        "exact spend retires"
    );
    set_spent(&mut engine, None);
    assert_eq!(
        engine.tx(|tx| tx.warp_for_publish(&rows, &BTreeSet::new(), 6)),
        None,
        "a retired id is never republished"
    );
}

#[test]
fn warp_never_fabricates_a_point() {
    let rows = warp_rows(Some(rect(810, 520, 100, 100)));
    // Unreadable cursor.
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, None, true, false, Some(1));
    assert_eq!(
        mint_warp(&mut engine, "win-b", 3, &rows, &BTreeSet::new()),
        None
    );
    // Unreadable target frame.
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, Some((10, 10)), true, false, Some(1));
    assert_eq!(
        mint_warp(&mut engine, "win-b", 3, &warp_rows(None), &BTreeSet::new()),
        None
    );
    // A centred point outside the carried bounds is never fabricated.
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, Some((10, 10)), true, false, Some(1));
    let overbound = vec![
        warp_row("win-a", "out-a", "ws-1", Some(rect(0, 0, 40, 90))),
        warp_row("win-b", "out-c", "ws-3", Some(rect(32700, 0, 200, 100))),
    ];
    assert_eq!(
        mint_warp(&mut engine, "win-b", 3, &overbound, &BTreeSet::new()),
        None,
        "overbound centre never fabricates a point"
    );
}

#[test]
fn warp_newer_focus_decision_other_lifetime_clears_and_remints() {
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, Some((10, 10)), true, false, Some(0));
    let mut rows = warp_rows(Some(rect(810, 520, 100, 100)));
    rows.push(warp_row(
        "win-c",
        "out-b",
        "ws-2",
        Some(rect(810, 100, 60, 60)),
    ));
    // Test-only staged homing seed for the third lifetime: this projection
    // test drives rows directly, but a valid focus decision needs a home.
    engine.world.staged.homing.insert(
        WindowId("win-c".to_owned()),
        DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId("ws-2".to_owned()),
        },
    );
    let first = mint_warp(&mut engine, "win-b", 3, &rows, &BTreeSet::new()).expect("minted warp");
    assert_eq!(first.id, "warp-0");
    // A newer validated focus decision targets another cross-output
    // lifetime: the old request clears and this reply mints a fresh id
    // (never reused).
    let second =
        mint_warp(&mut engine, "win-c", 4, &rows, &BTreeSet::new()).expect("reminted warp");
    assert_eq!(second.id, "warp-1");
    assert_eq!(second.target.0, "win-c");
    assert_eq!(second.revision, 4);
    assert_ne!(second.point, first.point);
}

#[test]
fn warp_same_target_decision_keeps_identity() {
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, Some((10, 10)), true, false, Some(0));
    let rows = warp_rows(Some(rect(810, 520, 100, 100)));
    let first = mint_warp(&mut engine, "win-b", 3, &rows, &BTreeSet::new()).expect("minted warp");
    // A newer decision for the same lifetime keeps the frozen tuple. A
    // distinct command sequence forces a genuinely fresh seated decision.
    engine.tx(|tx| {
        tx.note_focus_decision(
            &WindowId("win-b".to_owned()),
            FocusRequestCause::ExplicitCommand,
            Some(12),
            4,
        );
    });
    let again = engine
        .tx(|tx| tx.warp_for_publish(&rows, &BTreeSet::new(), 4))
        .expect("retained warp");
    assert_eq!(again, first);
}

#[test]
fn warp_newer_pending_focus_other_lifetime_clears_without_effects() {
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, Some((10, 10)), true, false, Some(0));
    let rows = warp_rows(Some(rect(810, 520, 100, 100)));
    assert!(mint_warp(&mut engine, "win-b", 3, &rows, &BTreeSet::new()).is_some());
    // Retention follows the validated focus request when this reply mints
    // no new decision: a request for another lifetime supersedes the warp.
    engine.world.focus.pending_focus = Some(crate::world_close_focus::PendingFocus {
        id: "focus-9".to_owned(),
        target: crate::world_report::FocusTarget::Window(WindowId("win-c".to_owned())),
        output: OutputId("out-b".to_owned()),
        workspace: "ws-2".to_owned(),
        issued_revision: 9,
        cause: FocusRequestCause::ExplicitCommand,
        cmd_seq: Some(9),
        after_shown: None,
        feedback: None,
        recorded_fallback: None,
        recorded_fallback_via_other_output: false,
        stale_minimized_foreground: None,
        active_destination: None,
    });
    assert_eq!(
        engine.tx(|tx| tx.warp_for_publish(&rows, &BTreeSet::new(), 10)),
        None,
        "newer pending focus for another lifetime clears without effects"
    );
}

#[test]
fn warp_positive_close_pending_focus_mints_without_focus_effects() {
    // A cross-output PositiveClose winner installs only into the retained
    // focus slot (no Focus effect ever reaches the wire). It must still
    // mint the warp from the validated decision alone.
    let mut engine = cursor_engine();
    stage_warp_cursor(&mut engine, 1, Some((10, 10)), true, false, Some(4));
    let rows = warp_rows(Some(rect(810, 520, 100, 100)));
    let request = engine
        .tx(|tx| {
            tx.note_focus_decision(
                &WindowId("win-b".to_owned()),
                FocusRequestCause::PositiveClose,
                None,
                3,
            );
            tx.warp_for_publish(&rows, &BTreeSet::new(), 3)
        })
        .expect("positive-close pending focus mints without effects");
    assert_eq!(request.target.0, "win-b");
    assert_eq!(request.output.0, "out-b");
    assert_eq!(request.revision, 3);
    assert_eq!(request.pointer_baseline, Some(4));
}

// 4b-2d: settlement consumes staged observation lanes on the v4 intake.
// Tests drive the real `stage_facts_v4` lane, seed the
// post-rollback staged join directly (TEST-ONLY retained
// homing/view/domain seeds: the v4 accepted-run domain assembly is
// unbuilt, so homing, views, and domains below are seeds, never runtime
// proof), then call the shared settlement entry points. Attempt evidence,
// inventory, barrier, screens, and focus all read from the current staged
// capture; the passed v4 report only carries command supersession and
// native/view proofs where the callee still takes one. No conversion, no
// runtime change, no new files.
fn settle_engine_4b2d() -> WorldEngine {
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            birth_clear: true,
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
    )
    .expect("generation");
    engine.world.state_revision = 1;
    engine
}

/// TEST-ONLY staged join seed: ring, views, homing, and one readable
/// domain for `window`. Stands in for the unbuilt v4 accepted-run domain
/// assembly; the classification and attempt lanes under test still come
/// from the real staged lanes above.
fn seed_join_4b2d(engine: &mut WorldEngine, window: &str, workspace: &str) {
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-1".to_owned());
    // Typed physical last view (native id), with the binding that maps it
    // back to the logical workspace this helper seeds.
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "n1".to_owned()), "ws-1".to_owned());
    engine
        .world
        .settlement
        .last_views
        .insert(OutputId("out-a".to_owned()), native_ref_4b2d("n1"));
    let key = DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(workspace.to_owned()),
    };
    engine
        .world
        .staged
        .homing
        .insert(WindowId(window.to_owned()), key.clone());
    engine.world.staged.domains.push(StagedDomain {
        key,
        bounds: rect(0, 0, 800, 560),
        gap: 0,
        outer_gap: 0,
        resize: crate::policy::ScaledResize::unscaled(),
        windows: Vec::new(),
        focused: WindowId(String::new()),
        minimized: Vec::new(),
        unreadable: Vec::new(),
        closed: Vec::new(),
        readable: true,
        hold: None,
    });
}

#[allow(clippy::too_many_arguments)]
fn stage_attempts_4b2d(
    engine: &mut WorldEngine,
    seq: u64,
    screens: Vec<ScreenReport>,
    windows: Vec<WindowFact>,
    focused: &str,
    complete: bool,
    barrier: bool,
    held: Vec<HeldWindowRow>,
    clears: Vec<StateAttempt>,
    members: Vec<MemberAttempt>,
    view_attempts: Vec<ViewAttempt>,
    frames: Vec<FrameAttempt>,
    closed: Vec<WindowId>,
) {
    // Logical-view echo lane retired (no v4 views field): the views
    // argument is dropped, focused/views routing comes from staged homing.
    let mut v4report = report_v4_simple(seq, screens, Vec::new(), windows, held, closed);
    v4report.focused_global = focused.to_owned();
    v4report.foreground_known = !focused.is_empty();
    v4report.inventory_complete = complete;
    v4report.gesture_barrier = barrier;
    v4report.state_attempts = clears;
    v4report.member_attempts = members;
    v4report.view_attempts = view_attempts;
    v4report.frames = frames;
    stage_v4_ingested(engine, &v4report);
}

/// Passed report for callees that still take one: same screens, no
/// command, empty attempt lanes, and deliberately wrong focus so only
/// staged inputs can settle (v4 carries no views lane).
fn passed_report_v4_4b2d(seq: u64) -> WorldReportV4 {
    let mut report = report_v4_simple(
        seq,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        Vec::new(),
    );
    report.focused_global = "win-other".to_owned();
    report.foreground_known = true;
    report
}

/// 5a seam for the 4b2d view tests below: the host-owned view echo reads
/// the staged native current, so staging carries the same current the
/// passed report names. Attempt lanes stay exactly as staged.
#[allow(clippy::too_many_arguments)]
fn stage_views_pre_4b2d(
    engine: &mut WorldEngine,
    seq: u64,
    screens: Vec<ScreenReport>,
    complete: bool,
    barrier: bool,
    view_attempts: Vec<ViewAttempt>,
    current: &str,
) {
    let native = vec![NativeObservation {
        output: OutputId("out-a".to_owned()),
        native_order: vec!["n9".to_owned(), "n1".to_owned()],
        current_native: Some(current.to_owned()),
        occupancy: vec![
            NativeOccupancy {
                native: "n9".to_owned(),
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
    let mut v4report = report_v4_simple(
        seq,
        screens,
        Vec::new(),
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        Vec::new(),
    );
    v4report.focused_global = "win-a".to_owned();
    v4report.foreground_known = true;
    v4report.inventory_complete = complete;
    v4report.gesture_barrier = barrier;
    v4report.view_attempts = view_attempts;
    v4report.native = native;
    stage_v4_ingested(engine, &v4report);
}

fn max_fact_4b2d(window: &str) -> WindowFact {
    WindowFact {
        maximized: Some(true),
        ..fact(window, "out-a", 0)
    }
}

fn clear_4b2d(
    revision: u64,
    window: &str,
    setter: FrameSetter,
    pre: Option<bool>,
    post: Option<bool>,
) -> StateAttempt {
    StateAttempt {
        window: WindowId(window.to_owned()),
        property: StateProperty::Maximized,
        target: false,
        revision,
        disposition: setter,
        pre,
        post,
        attempt_ms: 7,
    }
}

fn member_4b2d(
    operation: &str,
    window: &str,
    target_workspace: &str,
    setter: FrameSetter,
    pre: Option<WorkspaceRef>,
    post: Option<WorkspaceRef>,
) -> MemberAttempt {
    MemberAttempt {
        operation_id: operation.to_owned(),
        window: WindowId(window.to_owned()),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: target_workspace.to_owned(),
        disposition: setter.into(),
        pre,
        post,
        attempt_ms: 7,
    }
}

fn logical_4b2d(workspace: &str) -> WorkspaceRef {
    WorkspaceRef::Logical {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(workspace.to_owned()),
    }
}

fn view_4b2d(operation: &str, target_workspace: &str) -> ViewAttempt {
    ViewAttempt {
        operation_id: operation.to_owned(),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: target_workspace.to_owned(),
        disposition: FrameSetter::Accepted,
        pre: None,
        post: None,
        baseline: None,
        attempt_ms: 7,
        post_member: None,
    }
}

fn frame_4b2d(
    target: crate::geometry::Rect,
    setter: FrameSetter,
    ms: u64,
    dpi: (Option<u32>, Option<u32>),
) -> FrameAttempt {
    FrameAttempt {
        window: WindowId("win-a".to_owned()),
        target,
        disposition: setter,
        readback: None,
        dpi_before: dpi.0,
        dpi_after: dpi.1,
        attempt_id: ms,
        attempt_ms: (ms != 0).then_some(ms),
        purpose: crate::world_report::FramePurpose::FloatPlacement {
            operation_id: "op-f".to_owned(),
            prewrite: None,
        },
    }
}

fn seed_clear_4b2d(engine: &mut WorldEngine, operation: &str) {
    engine.world.settlement.retained_states.insert(
        (WindowId("win-a".to_owned()), StateProperty::Maximized),
        RetainedStateBinding {
            target: RetainedStateTarget {
                window: WindowId("win-a".to_owned()),
                property: StateProperty::Maximized,
                value: false,
                revision: 1,
            },
            pending: None,
            spent: false,
            disposition: AttemptOutcome::Unattempted,
            issued_obs: 0,
            meta: crate::world_state::StateBindingMeta::Clear(
                crate::world_state::ClearProvenance::Directional(
                    crate::world_state::DirectionalClearMeta {
                        operation_id: operation.to_owned(),
                        command_seq: 13,
                        direction: "right".to_owned(),
                        home: home_key("out-a"),
                        view: Some("ws-1".to_owned()),
                        focus: "win-a".to_owned(),
                        float_route: false,
                        same_axis: crate::directional::SameAxisMove::default(),
                        ambiguous: false,
                    },
                ),
            ),
        },
    );
}

fn seed_born_4b2d(engine: &mut WorldEngine, operation: &str) {
    engine.world.settlement.retained_states.insert(
        (WindowId("win-a".to_owned()), StateProperty::Maximized),
        RetainedStateBinding {
            target: RetainedStateTarget {
                window: WindowId("win-a".to_owned()),
                property: StateProperty::Maximized,
                value: false,
                revision: 1,
            },
            pending: None,
            spent: false,
            disposition: AttemptOutcome::Unattempted,
            issued_obs: 0,
            meta: crate::world_state::StateBindingMeta::Clear(
                crate::world_state::ClearProvenance::Born(crate::world_state::BornClearMeta {
                    operation_id: operation.to_owned(),
                    home: home_key("out-a"),
                    ambiguous: false,
                }),
            ),
        },
    );
}

fn seed_window_transfer_4b2d(engine: &mut WorldEngine, operation: &str) {
    engine
        .world
        .settlement
        .retained
        .push(crate::world_engine::RetainedTransfer {
            target: crate::world_report::TransferTarget {
                operation_id: operation.to_owned(),
                kind: crate::world_report::TransferKind::Window(WindowId("win-a".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: "ws-1".to_owned(),
                follow: false,
                held: false,
            },
            policy: false,
            fresh_placement: false,
            command_seq: None,
            source_output: OutputId("out-a".to_owned()),
            source_workspace: "ws-9".to_owned(),
            members: Vec::new(),
            migration_refill: None,
            migration_parent_op: Some(operation.to_owned()),
            migration_initial_empty: false,
            migration_source_index: None,
            migration_source_view: None,
            migration_target_view: None,
            migration_terminal: None,
            migration_selection_rev: None,
            pending_member: None,
            member_predecessors: Vec::new(),
            predecessor_overflowed: false,
            pending_members: BTreeMap::new(),
            pending_view: None,
            detached_destination: None,
            swap: None,
        });
}

fn seed_view_transfer_4b2d(engine: &mut WorldEngine, operation: &str) {
    engine
        .world
        .settlement
        .retained
        .push(crate::world_engine::RetainedTransfer {
            target: crate::world_report::TransferTarget {
                operation_id: operation.to_owned(),
                kind: crate::world_report::TransferKind::View,
                target_output: OutputId("out-a".to_owned()),
                target_workspace: "ws-1".to_owned(),
                follow: false,
                held: false,
            },
            policy: false,
            fresh_placement: false,
            command_seq: None,
            source_output: OutputId("out-a".to_owned()),
            source_workspace: "ws-1".to_owned(),
            members: Vec::new(),
            migration_refill: None,
            migration_parent_op: Some(operation.to_owned()),
            migration_initial_empty: false,
            migration_source_index: None,
            migration_source_view: None,
            migration_target_view: None,
            migration_terminal: None,
            migration_selection_rev: None,
            pending_member: None,
            member_predecessors: Vec::new(),
            predecessor_overflowed: false,
            pending_members: BTreeMap::new(),
            pending_view: None,
            detached_destination: None,
            swap: None,
        });
}

/// TEST-ONLY migration join seed: two-output rings, a refill child
/// (with `migration_parent_op` pointing to its parent) pushed before its
/// migration parent so `settle_migration` reconciles them together. Staged homing
/// is seeded per report below: the v4 accepted-run domain assembly is
/// unbuilt, so this is a seed, never runtime proof.
fn seed_migration_4b2d(engine: &mut WorldEngine, operation: &str) {
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    engine.world.workspace.mapping.insert(
        "out-b".to_owned(),
        vec!["ws-1".to_owned(), "ws-8".to_owned()],
    );
    engine
        .world
        .settlement
        .retained
        .push(crate::world_engine::RetainedTransfer {
            target: crate::world_report::TransferTarget {
                operation_id: "view-alpha-9".to_owned(),
                kind: crate::world_report::TransferKind::View,
                target_output: OutputId("out-a".to_owned()),
                target_workspace: "ws-9".to_owned(),
                follow: false,
                held: false,
            },
            policy: false,
            fresh_placement: false,
            command_seq: None,
            source_output: OutputId("out-a".to_owned()),
            source_workspace: "ws-1".to_owned(),
            members: Vec::new(),
            migration_refill: None,
            migration_parent_op: Some(operation.to_owned()),
            migration_initial_empty: false,
            migration_source_index: None,
            migration_source_view: None,
            migration_target_view: None,
            migration_terminal: None,
            migration_selection_rev: None,
            pending_member: None,
            member_predecessors: Vec::new(),
            predecessor_overflowed: false,
            pending_members: BTreeMap::new(),
            pending_view: None,
            detached_destination: None,
            swap: None,
        });
    engine
        .world
        .settlement
        .retained
        .push(crate::world_engine::RetainedTransfer {
            target: crate::world_report::TransferTarget {
                operation_id: operation.to_owned(),
                kind: crate::world_report::TransferKind::Migration,
                target_output: OutputId("out-b".to_owned()),
                target_workspace: "ws-1".to_owned(),
                follow: false,
                held: false,
            },
            policy: false,
            fresh_placement: false,
            command_seq: None,
            source_output: OutputId("out-a".to_owned()),
            source_workspace: "ws-1".to_owned(),
            members: vec![WindowId("win-a".to_owned())],
            migration_refill: Some("ws-9".to_owned()),
            migration_parent_op: None,
            migration_initial_empty: false,
            migration_source_index: Some(0),
            migration_source_view: Some("ws-1".to_owned()),
            migration_target_view: Some("ws-1".to_owned()),
            migration_terminal: None,
            migration_selection_rev: None,
            pending_member: None,
            member_predecessors: Vec::new(),
            predecessor_overflowed: false,
            pending_members: BTreeMap::new(),
            pending_view: None,
            detached_destination: None,
            swap: None,
        });
}

fn home_migration_4b2d(engine: &mut WorldEngine, output: &str, workspace: &str) {
    engine.world.staged.homing.insert(
        WindowId("win-a".to_owned()),
        DomainKey {
            output: OutputId(output.to_owned()),
            workspace: WorkspaceId(workspace.to_owned()),
        },
    );
}

fn member_out_4b2d(
    operation: &str,
    window: &str,
    output: &str,
    target_workspace: &str,
    setter: FrameSetter,
    pre: Option<WorkspaceRef>,
    post: Option<WorkspaceRef>,
) -> MemberAttempt {
    MemberAttempt {
        operation_id: operation.to_owned(),
        window: WindowId(window.to_owned()),
        target_output: OutputId(output.to_owned()),
        target_workspace: target_workspace.to_owned(),
        disposition: setter.into(),
        pre,
        post,
        attempt_ms: 7,
    }
}

fn view_out_4b2d(operation: &str, output: &str, target_workspace: &str) -> ViewAttempt {
    ViewAttempt {
        operation_id: operation.to_owned(),
        target_output: OutputId(output.to_owned()),
        target_workspace: target_workspace.to_owned(),
        disposition: FrameSetter::Accepted,
        pre: None,
        post: None,
        baseline: None,
        attempt_ms: 7,
        post_member: None,
    }
}

/// Host-owned 4b2d engine: same caps plus `host_owned`, required only
/// for the view-refusal lane (effective view pre/post translate natives
/// solely under the capability; the tiler-owned engine can never take
/// the `settle_views_pre` Refused branch).
fn settle_engine_4b2d_host() -> WorldEngine {
    WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            birth_clear: true,
            native_sticky: true,
            maximize: true,
            host_owned: true,
            ..Default::default()
        },
    )
    .expect("generation")
}

fn native_ref_4b2d(native: &str) -> ViewRef {
    ViewRef::Native {
        output: OutputId("out-a".to_owned()),
        workspace: crate::ids::NativeWorkspaceId::parse(native).expect("native id"),
    }
}

fn view_native_refused_4b2d(
    operation: &str,
    target_workspace: &str,
    pre_native: &str,
) -> ViewAttempt {
    ViewAttempt {
        operation_id: operation.to_owned(),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: target_workspace.to_owned(),
        disposition: FrameSetter::Refused,
        pre: Some(native_ref_4b2d(pre_native)),
        post: Some(native_ref_4b2d(pre_native)),
        baseline: None,
        attempt_ms: 7,
        post_member: None,
    }
}

fn seed_native_views_4b2d(engine: &mut WorldEngine) {
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-9".to_owned());
    engine
        .world
        .settlement
        .last_views
        .insert(OutputId("out-a".to_owned()), native_ref_4b2d("n9"));
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "n1".to_owned()), "ws-1".to_owned());
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "n9".to_owned()), "ws-9".to_owned());
}

fn seed_float_clear_4b2d(engine: &mut WorldEngine, operation: &str) {
    engine.world.settlement.retained_states.insert(
        (WindowId("win-a".to_owned()), StateProperty::Maximized),
        RetainedStateBinding {
            target: RetainedStateTarget {
                window: WindowId("win-a".to_owned()),
                property: StateProperty::Maximized,
                value: false,
                revision: 1,
            },
            pending: None,
            spent: false,
            disposition: AttemptOutcome::Unattempted,
            issued_obs: 0,
            meta: crate::world_state::StateBindingMeta::Clear(
                crate::world_state::ClearProvenance::Directional(
                    crate::world_state::DirectionalClearMeta {
                        operation_id: operation.to_owned(),
                        command_seq: 13,
                        direction: "right".to_owned(),
                        home: home_key("out-a"),
                        view: Some("ws-1".to_owned()),
                        focus: "win-a".to_owned(),
                        float_route: true,
                        same_axis: crate::directional::SameAxisMove::default(),
                        ambiguous: false,
                    },
                ),
            ),
        },
    );
}

fn seed_float_4b2d(
    engine: &mut WorldEngine,
    target: crate::geometry::Rect,
    source: crate::geometry::Rect,
) {
    engine
        .world
        .settlement
        .retained_floats
        .push(crate::world_engine::RetainedFloat {
            operation_id: "op-f".to_owned(),
            command_seq: 11,
            window: WindowId("win-a".to_owned()),
            target,
            source: Some(source),
            output: OutputId("out-a".to_owned()),
            workspace: "ws-1".to_owned(),
            pending: None,
        });
}

#[test]
fn settle_clear_uses_staged_lane_not_passed_report() {
    use crate::world_report::OperationOutcome;
    // Exact staged refusal retires even though the passed report
    // carries no attempts and names the wrong focus/view.
    let mut engine = settle_engine_4b2d();
    let refused = clear_4b2d(1, "win-a", FrameSetter::Refused, Some(true), Some(true));
    stage_attempts_4b2d(
        &mut engine,
        1,
        vec![screen("out-a", 0)],
        vec![max_fact_4b2d("win-a")],
        "win-a",
        true,
        false,
        Vec::new(),
        vec![refused],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    seed_join_4b2d(&mut engine, "win-a", "ws-1");
    seed_clear_4b2d(&mut engine, "op-1");
    engine.tx(|tx| {
        tx.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::Clears {
            current_command: passed_report_v4_4b2d(90).command.as_ref(),
            issue: &test_issue(&passed_report_v4_4b2d(90)),
            consumed: false,
        })
    });
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .values()
            .any(|b| b.clear_meta().is_some()),
        "staged refusal retires despite contradictory report"
    );
    assert!(
        engine
            .world
            .settlement
            .operation_settled
            .values()
            .any(|event| event.operation_id == "op-1"
                && event.window.0 == "win-a"
                && event.outcome == OperationOutcome::ClearRefusedProven),
        "refused-proven event carries op/window/outcome, got {:?}",
        engine.world.settlement.operation_settled
    );
    // Forged rows (operation or window mismatch) read as absent: the
    // flight holds with nothing staged and no event.
    for (what, forged) in [
        (
            "wrong-op",
            clear_4b2d(99, "win-a", FrameSetter::Refused, Some(true), Some(true)),
        ),
        (
            "wrong-window",
            clear_4b2d(1, "win-b", FrameSetter::Refused, Some(true), Some(true)),
        ),
    ] {
        let mut forged_engine = settle_engine_4b2d();
        stage_attempts_4b2d(
            &mut forged_engine,
            1,
            vec![screen("out-a", 0)],
            vec![max_fact_4b2d("win-a")],
            "win-a",
            true,
            false,
            Vec::new(),
            vec![forged],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        seed_join_4b2d(&mut forged_engine, "win-a", "ws-1");
        seed_clear_4b2d(&mut forged_engine, "op-1");
        forged_engine.tx(|tx| {
            tx.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::Clears {
                current_command: passed_report_v4_4b2d(90).command.as_ref(),
                issue: &test_issue(&passed_report_v4_4b2d(90)),
                consumed: false,
            })
        });
        assert_eq!(
            forged_engine
                .world
                .settlement
                .retained_states
                .values()
                .filter(|b| b.clear_meta().is_some())
                .count(),
            1,
            "{what} holds"
        );
        assert!(
            forged_engine.world.settlement.operation_settled.is_empty(),
            "{what} emits nothing"
        );
        assert!(
            forged_engine
                .world
                .settlement
                .retained_states
                .get(&(WindowId("win-a".to_owned()), StateProperty::Maximized))
                .expect("retained clear")
                .pending
                .is_none(),
            "{what} stages nothing"
        );
    }
    // Receipt before each gate latches evidence, then a readable
    // recovery with an empty lane still retires via the latch.
    for (what, complete, barrier, windows, held) in [
        (
            "incomplete",
            false,
            false,
            vec![max_fact_4b2d("win-a")],
            Vec::new(),
        ),
        (
            "barrier",
            true,
            true,
            vec![max_fact_4b2d("win-a")],
            Vec::new(),
        ),
        (
            "held",
            true,
            false,
            Vec::new(),
            vec![held_window_row("win-a", "out-a", 0)],
        ),
    ] {
        let mut gated = settle_engine_4b2d();
        stage_attempts_4b2d(
            &mut gated,
            1,
            vec![screen("out-a", 0)],
            windows,
            "win-a",
            complete,
            barrier,
            held,
            vec![clear_4b2d(
                1,
                "win-a",
                FrameSetter::Refused,
                Some(true),
                Some(true),
            )],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        seed_join_4b2d(&mut gated, "win-a", "ws-1");
        seed_clear_4b2d(&mut gated, "op-1");
        gated.tx(|tx| {
            tx.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::Clears {
                current_command: passed_report_v4_4b2d(90).command.as_ref(),
                issue: &test_issue(&passed_report_v4_4b2d(90)),
                consumed: false,
            })
        });
        assert_eq!(
            gated
                .world
                .settlement
                .retained_states
                .values()
                .filter(|b| b.clear_meta().is_some())
                .count(),
            1,
            "{what} holds"
        );
        assert!(
            gated.world.settlement.operation_settled.is_empty(),
            "{what} emits nothing"
        );
        assert!(
            gated
                .world
                .settlement
                .retained_states
                .get(&(WindowId("win-a".to_owned()), StateProperty::Maximized))
                .expect("retained clear")
                .pending
                .is_some(),
            "{what} latches evidence before the hold"
        );
        // Readable recovery carries no fresh attempt: the latch
        // reconciles on readable facts.
        stage_attempts_4b2d(
            &mut gated,
            2,
            vec![screen("out-a", 0)],
            vec![max_fact_4b2d("win-a")],
            "win-a",
            true,
            false,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        seed_join_4b2d(&mut gated, "win-a", "ws-1");
        gated.tx(|tx| {
            tx.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::Clears {
                current_command: passed_report_v4_4b2d(91).command.as_ref(),
                issue: &test_issue(&passed_report_v4_4b2d(91)),
                consumed: false,
            })
        });
        assert!(
            !gated
                .world
                .settlement
                .retained_states
                .values()
                .any(|b| b.clear_meta().is_some()),
            "{what} recovers readable"
        );
        assert!(
            gated
                .world
                .settlement
                .operation_settled
                .values()
                .any(|event| event.operation_id == "op-1"
                    && event.outcome == OperationOutcome::ClearRefusedProven),
            "{what} recovery retires refused-proven"
        );
    }
}

#[test]
fn settle_born_uses_staged_lane_with_gates_and_recovery() {
    use crate::world_report::OperationOutcome;
    // settle_born_clears takes no report: the staged capture alone
    // decides. Exact staged refusal retires.
    let mut engine = settle_engine_4b2d();
    stage_attempts_4b2d(
        &mut engine,
        1,
        vec![screen("out-a", 0)],
        vec![max_fact_4b2d("win-a")],
        "win-a",
        true,
        false,
        Vec::new(),
        vec![clear_4b2d(
            1,
            "win-a",
            FrameSetter::Refused,
            Some(true),
            Some(true),
        )],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    seed_join_4b2d(&mut engine, "win-a", "ws-1");
    seed_born_4b2d(&mut engine, "op-born-1");
    engine.tx(|tx| {
        tx.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::Clears {
            current_command: None,
            issue: &test_issue(&passed_report_v4_4b2d(90)),
            consumed: false,
        })
    });
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .values()
            .any(|b| b.clear_meta().is_some()),
        "staged refusal retires"
    );
    assert!(
        engine
            .world
            .settlement
            .operation_settled
            .values()
            .any(|event| event.operation_id == "op-born-1"
                && event.window.0 == "win-a"
                && event.outcome == OperationOutcome::ClearRefusedProven),
        "refused-proven event carries op/window/outcome, got {:?}",
        engine.world.settlement.operation_settled
    );
    for (what, forged) in [
        (
            "wrong-op",
            clear_4b2d(99, "win-a", FrameSetter::Refused, Some(true), Some(true)),
        ),
        (
            "wrong-window",
            clear_4b2d(1, "win-b", FrameSetter::Refused, Some(true), Some(true)),
        ),
    ] {
        let mut forged_engine = settle_engine_4b2d();
        stage_attempts_4b2d(
            &mut forged_engine,
            1,
            vec![screen("out-a", 0)],
            vec![max_fact_4b2d("win-a")],
            "win-a",
            true,
            false,
            Vec::new(),
            vec![forged],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        seed_join_4b2d(&mut forged_engine, "win-a", "ws-1");
        seed_born_4b2d(&mut forged_engine, "op-born-1");
        forged_engine.tx(|tx| {
            tx.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::Clears {
                current_command: None,
                issue: &test_issue(&passed_report_v4_4b2d(90)),
                consumed: false,
            })
        });
        assert_eq!(
            forged_engine
                .world
                .settlement
                .retained_states
                .values()
                .filter(|b| b.clear_meta().is_some())
                .count(),
            1,
            "{what} holds"
        );
        assert!(
            forged_engine.world.settlement.operation_settled.is_empty(),
            "{what} emits nothing"
        );
    }
    for (what, complete, barrier, windows, held) in [
        (
            "incomplete",
            false,
            false,
            vec![max_fact_4b2d("win-a")],
            Vec::new(),
        ),
        (
            "barrier",
            true,
            true,
            vec![max_fact_4b2d("win-a")],
            Vec::new(),
        ),
        (
            "held",
            true,
            false,
            Vec::new(),
            vec![held_window_row("win-a", "out-a", 0)],
        ),
    ] {
        let mut gated = settle_engine_4b2d();
        stage_attempts_4b2d(
            &mut gated,
            1,
            vec![screen("out-a", 0)],
            windows,
            "win-a",
            complete,
            barrier,
            held,
            vec![clear_4b2d(
                1,
                "win-a",
                FrameSetter::Refused,
                Some(true),
                Some(true),
            )],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        seed_join_4b2d(&mut gated, "win-a", "ws-1");
        seed_born_4b2d(&mut gated, "op-born-1");
        gated.tx(|tx| {
            tx.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::Clears {
                current_command: None,
                issue: &test_issue(&passed_report_v4_4b2d(90)),
                consumed: false,
            })
        });
        assert_eq!(
            gated
                .world
                .settlement
                .retained_states
                .values()
                .filter(|b| b.clear_meta().is_some())
                .count(),
            1,
            "{what} holds"
        );
        assert!(
            gated
                .world
                .settlement
                .retained_states
                .get(&(WindowId("win-a".to_owned()), StateProperty::Maximized))
                .expect("retained born")
                .pending
                .is_some(),
            "{what} latches evidence before the hold"
        );
        stage_attempts_4b2d(
            &mut gated,
            2,
            vec![screen("out-a", 0)],
            vec![max_fact_4b2d("win-a")],
            "win-a",
            true,
            false,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        seed_join_4b2d(&mut gated, "win-a", "ws-1");
        gated.tx(|tx| {
            tx.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::Clears {
                current_command: None,
                issue: &test_issue(&passed_report_v4_4b2d(90)),
                consumed: false,
            })
        });
        assert!(
            !gated
                .world
                .settlement
                .retained_states
                .values()
                .any(|b| b.clear_meta().is_some()),
            "{what} recovers readable"
        );
    }
}

#[test]
fn settle_transfer_uses_staged_member_lane_not_passed_report() {
    // A staged accepted logical post proves arrival even though the
    // staged homing still names the source and the passed report
    // carries no member attempts at all.
    let mut engine = settle_engine_4b2d();
    let arrival = member_4b2d(
        "op-t",
        "win-a",
        "ws-1",
        FrameSetter::Accepted,
        None,
        Some(logical_4b2d("ws-1")),
    );
    stage_attempts_4b2d(
        &mut engine,
        1,
        vec![screen("out-a", 0)],
        vec![fact("win-a", "out-a", 0)],
        "win-a",
        true,
        false,
        Vec::new(),
        Vec::new(),
        vec![arrival],
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    seed_join_4b2d(&mut engine, "win-a", "ws-9");
    seed_window_transfer_4b2d(&mut engine, "op-t");
    engine.tx(|tx| {
        tx.settle_rest(
            passed_report_v4_4b2d(90).command.as_ref(),
            &test_issue(&passed_report_v4_4b2d(90)),
            false,
        )
    });
    assert!(
        engine.world.settlement.retained.is_empty(),
        "staged arrival proof settles despite contradictory report"
    );
    // Forged member rows read as absent: the flight holds at the
    // source with nothing staged.
    for (what, forged) in [
        (
            "wrong-op",
            member_4b2d(
                "op-X",
                "win-a",
                "ws-1",
                FrameSetter::Accepted,
                None,
                Some(logical_4b2d("ws-1")),
            ),
        ),
        (
            "wrong-window",
            member_4b2d(
                "op-t",
                "win-b",
                "ws-1",
                FrameSetter::Accepted,
                None,
                Some(logical_4b2d("ws-1")),
            ),
        ),
        (
            "wrong-target",
            member_4b2d(
                "op-t",
                "win-a",
                "ws-9",
                FrameSetter::Accepted,
                None,
                Some(logical_4b2d("ws-9")),
            ),
        ),
    ] {
        let mut forged_engine = settle_engine_4b2d();
        stage_attempts_4b2d(
            &mut forged_engine,
            1,
            vec![screen("out-a", 0)],
            vec![fact("win-a", "out-a", 0)],
            "win-a",
            true,
            false,
            Vec::new(),
            Vec::new(),
            vec![forged],
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        seed_join_4b2d(&mut forged_engine, "win-a", "ws-9");
        seed_window_transfer_4b2d(&mut forged_engine, "op-t");
        forged_engine.tx(|tx| {
            tx.settle_rest(
                passed_report_v4_4b2d(90).command.as_ref(),
                &test_issue(&passed_report_v4_4b2d(90)),
                false,
            )
        });
        assert_eq!(
            forged_engine.world.settlement.retained.len(),
            1,
            "{what} holds"
        );
        assert!(
            forged_engine.world.settlement.retained[0]
                .pending_member
                .is_none(),
            "{what} stages nothing"
        );
    }
    // Proven refusal reconciles against staged homing: the incomplete
    // gate holds with the evidence latched, then the readable
    // recovery with an empty lane settles to observed.
    let refused = member_4b2d(
        "op-t",
        "win-a",
        "ws-1",
        FrameSetter::Refused,
        Some(logical_4b2d("ws-9")),
        Some(logical_4b2d("ws-9")),
    );
    let mut gated = settle_engine_4b2d();
    stage_attempts_4b2d(
        &mut gated,
        1,
        vec![screen("out-a", 0)],
        vec![fact("win-a", "out-a", 0)],
        "win-a",
        false,
        false,
        Vec::new(),
        Vec::new(),
        vec![refused],
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    seed_join_4b2d(&mut gated, "win-a", "ws-9");
    seed_window_transfer_4b2d(&mut gated, "op-t");
    gated.tx(|tx| {
        tx.settle_rest(
            passed_report_v4_4b2d(90).command.as_ref(),
            &test_issue(&passed_report_v4_4b2d(90)),
            false,
        )
    });
    assert_eq!(
        gated.world.settlement.retained.len(),
        1,
        "incomplete holds the refused flight"
    );
    assert!(
        gated.world.settlement.retained[0].pending_member.is_some(),
        "refusal evidence latches before the hold"
    );
    assert!(
        gated.world.settlement.retained[0].target.held,
        "gate marks held"
    );
    stage_attempts_4b2d(
        &mut gated,
        2,
        vec![screen("out-a", 0)],
        vec![fact("win-a", "out-a", 0)],
        "win-a",
        true,
        false,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    seed_join_4b2d(&mut gated, "win-a", "ws-9");
    let pending_forget = gated.tx(|tx| {
        tx.settle_rest(
            passed_report_v4_4b2d(91).command.as_ref(),
            &test_issue(&passed_report_v4_4b2d(91)),
            false,
        );
        tx.scratch.pending_forget.len()
    });
    assert!(
        gated.world.settlement.retained.is_empty(),
        "readable recovery settles the refused flight"
    );
    assert_eq!(pending_forget, 1, "refusal defers the target forget");
}

#[test]
fn shared_roster_recovery_requires_exact_refusal_and_caps_edge_retries() {
    use crate::world_roster::{
        RosterFeedback, RosterReadback, RosterSlot, RosterStepFeedback, RosterStepStatus,
    };
    for exact in [true, false] {
        let mut engine = WorldEngine::new_test_bound_with_capabilities(
            "gen-1",
            "adapter-1",
            HostCapabilities {
                host_owned: true,
                shared_native_roster: true,
                native_sticky: true,
                maximize: true,
                ..HostCapabilities::default()
            },
        )
        .expect("generation");
        let capture =
            |engine: &mut WorldEngine, seq, scale, complete, feedback: Option<&RosterFeedback>| {
                let mut output = screen("out-a", 0);
                output.scale = scale;
                let mut window = fact("win-a", "out-a", 0);
                window.native_workspace = NativeWorkspaceFact::Value("n-a".to_owned());
                let mut report = report_v4_simple(
                    seq,
                    vec![output],
                    Vec::new(),
                    vec![window],
                    Vec::new(),
                    Vec::new(),
                );
                report.inventory_complete = complete;
                report.native.push(NativeObservation {
                    output: OutputId("out-a".to_owned()),
                    native_order: vec!["n-a".to_owned()],
                    current_native: Some("n-a".to_owned()),
                    occupancy: vec![NativeOccupancy {
                        native: "n-a".to_owned(),
                        count: Some(1),
                    }],
                    current_known: true,
                    detached_current: None,
                });
                stage_v4_ingested(engine, &report);
                engine.tx(|tx| {
                    tx.world.staged.revision = seq;
                    tx.settle_shared_roster(feedback);
                    tx.observe_shared_slots();
                    tx.build_staged_domains();
                    tx.plan_shared_roster(&BTreeSet::new());
                });
            };
        capture(&mut engine, 1, 1.0, true, None);
        let mut seq = 1;
        let mut scale = 1.0;
        for issue_count in 1..=if exact { 4 } else { 1 } {
            let plan = engine
                .desired_shared_roster_plan()
                .expect("occupied tail must grow");
            let step = plan
                .slots
                .iter()
                .find_map(|slot| match slot {
                    RosterSlot::Append(step) => Some(step.clone()),
                    RosterSlot::Existing(_) => None,
                })
                .expect("append step");
            let before = RosterReadback::Order(plan.baseline.native_order.clone());
            let refusal = RosterFeedback {
                operation_id: plan.operation_id.clone(),
                generation: plan.generation.clone(),
                revision: plan.revision,
                steps: BTreeMap::from([(
                    step,
                    RosterStepFeedback {
                        status: RosterStepStatus::Refused,
                        before: Some(before.clone()),
                        after: exact.then_some(before),
                    },
                )]),
            };
            // The first refusal is latched before inventory becomes
            // coherent, so its observed recovery can be the retry edge.
            let complete = issue_count != 1;
            seq += 1;
            capture(&mut engine, seq, scale, complete, Some(&refusal));
            assert!(
                engine.desired_shared_roster_plan().is_none(),
                "refused plan"
            );
            seq += 1;
            capture(&mut engine, seq, scale, complete, None);
            assert!(
                engine.desired_shared_roster_plan().is_none(),
                "steady-state retry"
            );
            seq += 1;
            if complete {
                scale += 0.25;
            }
            capture(&mut engine, seq, scale, true, None);
            assert_eq!(
                engine.desired_shared_roster_plan().is_some(),
                exact && issue_count < 4,
                "only proven no-write refusals may retry, three times",
            );
        }
    }
}

#[test]
fn held_member_abandons_exact_third_workspace_on_same_output() {
    assert_held_member_recovery("n-third", 1.0);
}

#[test]
fn held_member_reconciles_readable_source_on_scale_recovery() {
    assert_held_member_recovery("n-source", 1.25);
}

fn assert_held_member_recovery(native: &str, scale: f64) {
    let mut engine = engine_settle_host();
    let output = "out-a";
    let window = WindowId("win-a".to_owned());
    engine.world.workspace.mapping.insert(
        output.to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned(), "ws-third".to_owned()],
    );
    for (native, logical) in [
        ("n-target", "ws-1"),
        ("n-source", "ws-9"),
        ("n-third", "ws-third"),
    ] {
        engine
            .world
            .settlement
            .native_map
            .insert((output.to_owned(), native.to_owned()), logical.to_owned());
    }
    let capture = |engine: &mut WorldEngine, seq, native: &str, scale| {
        let mut output_row = screen(output, 0);
        output_row.scale = scale;
        let mut row = fact(&window.0, output, 0);
        row.native_workspace = NativeWorkspaceFact::Value(native.to_owned());
        let mut report = report_v4_simple(
            seq,
            vec![output_row],
            Vec::new(),
            vec![row],
            Vec::new(),
            Vec::new(),
        );
        report.native.push(NativeObservation {
            output: OutputId(output.to_owned()),
            native_order: ["n-target", "n-source", "n-third"]
                .map(str::to_owned)
                .to_vec(),
            current_native: Some("n-source".to_owned()),
            occupancy: Vec::new(),
            current_known: true,
            detached_current: None,
        });
        stage_v4_ingested(engine, &report);
        engine.tx(|tx| {
            tx.build_staged_domains();
            tx.settle_rest(None, &test_issue(&report), false);
            tx.build_staged_domains();
            tx.scratch.pending_forget.len()
        })
    };
    capture(&mut engine, 1, "n-source", 1.0);
    seed_window_transfer_4b2d(&mut engine, "op-held");
    engine.world.settlement.retained[0].target.held = true;
    capture(&mut engine, 2, "n-source", 1.0);
    assert!(engine.world.settlement.retained[0].target.held);

    let pending_forget = capture(&mut engine, 3, native, scale);
    assert!(
        engine.world.settlement.retained.is_empty(),
        "held move retired"
    );
    assert_eq!(pending_forget, 1);
    assert_eq!(
        engine.world.staged.homing[&window].workspace.0,
        if native == "n-source" {
            "ws-9"
        } else {
            "ws-third"
        },
    );
}

#[test]
fn settle_view_stages_pending_across_stale_echo() {
    // Native-free view proof is the frozen selection binding, never
    // the echo lane: the flight is kept for its binding terminal and
    // no staged attempt latches here, on the v4 intake.
    let mut engine = settle_engine_4b2d();
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-9".to_owned());
    engine
        .world
        .settlement
        .last_views
        .insert(OutputId("out-a".to_owned()), native_ref_4b2d("n9"));
    stage_attempts_4b2d(
        &mut engine,
        1,
        vec![screen("out-a", 0)],
        vec![fact("win-a", "out-a", 0)],
        "win-a",
        true,
        false,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        vec![view_4b2d("op-v", "ws-1")],
        Vec::new(),
        Vec::new(),
    );
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    seed_view_transfer_4b2d(&mut engine, "op-v");
    engine.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        engine.world.settlement.retained.len(),
        1,
        "native-free flight kept for its binding"
    );
    assert!(
        engine.world.settlement.retained[0].pending_view.is_none(),
        "native-free latches no echo attempt"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-9".to_owned()),
        "no echo confirm moves the native-free view"
    );
    // Forged view rows read as absent: same keep, no latch.
    for (what, forged) in [
        ("wrong-op", view_4b2d("op-X", "ws-1")),
        ("wrong-target", view_4b2d("op-v", "ws-9")),
    ] {
        let mut forged_engine = settle_engine_4b2d();
        forged_engine
            .world
            .workspace
            .views
            .insert("out-a".to_owned(), "ws-9".to_owned());
        forged_engine
            .world
            .settlement
            .last_views
            .insert(OutputId("out-a".to_owned()), native_ref_4b2d("n9"));
        stage_attempts_4b2d(
            &mut forged_engine,
            1,
            vec![screen("out-a", 0)],
            vec![fact("win-a", "out-a", 0)],
            "win-a",
            true,
            false,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![forged],
            Vec::new(),
            Vec::new(),
        );
        forged_engine.world.workspace.mapping.insert(
            "out-a".to_owned(),
            vec!["ws-1".to_owned(), "ws-9".to_owned()],
        );
        seed_view_transfer_4b2d(&mut forged_engine, "op-v");
        forged_engine.tx(|tx| tx.settle_views_pre());
        assert_eq!(
            forged_engine.world.settlement.retained.len(),
            1,
            "{what} keeps the flight"
        );
        assert!(
            forged_engine.world.settlement.retained[0]
                .pending_view
                .is_none(),
            "{what} stages nothing"
        );
    }
    // Exact echo no longer confirms native-free: the flight is kept for
    // the frozen selection binding terminal, never settled from echoes.
    let mut engine = settle_engine_4b2d();
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-9".to_owned());
    engine
        .world
        .settlement
        .last_views
        .insert(OutputId("out-a".to_owned()), native_ref_4b2d("n9"));
    stage_attempts_4b2d(
        &mut engine,
        1,
        vec![screen("out-a", 0)],
        vec![fact("win-a", "out-a", 0)],
        "win-a",
        true,
        false,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    seed_view_transfer_4b2d(&mut engine, "op-v");
    engine.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        engine.world.settlement.retained.len(),
        1,
        "exact echo keeps the native-free flight for its binding"
    );
    assert!(
        engine.world.settlement.retained[0].pending_view.is_none(),
        "exact echo latches nothing native-free"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-9".to_owned()),
        "echo alone never moves the native-free view"
    );
}

#[test]
fn settle_float_uses_staged_frames_with_replay_dpi_and_close() {
    use crate::world_report::OperationOutcome;
    let target = rect(404, 8, 388, 544);
    let source = rect(100, 100, 200, 200);
    let external = rect(10, 10, 50, 50);
    let seed_float = |engine: &mut WorldEngine| {
        engine
            .world
            .settlement
            .retained_floats
            .push(crate::world_engine::RetainedFloat {
                operation_id: "op-f".to_owned(),
                command_seq: 11,
                window: WindowId("win-a".to_owned()),
                target,
                source: Some(source),
                output: OutputId("out-a".to_owned()),
                workspace: "ws-1".to_owned(),
                pending: None,
            });
    };
    let fact_at = |rect: crate::geometry::Rect| {
        let mut row = fact("win-a", "out-a", 0);
        row.rect = Some(rect);
        row
    };
    // Observation alone at the target confirms with no attempts.
    let mut engine = settle_engine_4b2d();
    stage_attempts_4b2d(
        &mut engine,
        1,
        vec![screen("out-a", 0)],
        vec![fact_at(target)],
        "win-a",
        true,
        false,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    seed_float(&mut engine);
    engine.tx(|tx| tx.settle_floats());
    assert!(
        engine.world.settlement.retained_floats.is_empty(),
        "arrival confirms"
    );
    assert!(
        engine
            .world
            .settlement
            .operation_settled
            .values()
            .any(|event| event.operation_id == "op-f"
                && event.window.0 == "win-a"
                && event.outcome == OperationOutcome::FloatFrameProven),
        "frame-proven event carries op/window/outcome"
    );
    // A forged frame tuple (wrong operation) reads as absent: the
    // source frame holds with nothing staged.
    let mut forged = frame_4b2d(target, FrameSetter::Accepted, 5, (None, None));
    forged.purpose = crate::world_report::FramePurpose::FloatPlacement {
        operation_id: "op-X".to_owned(),
        prewrite: None,
    };
    let mut forged_engine = settle_engine_4b2d();
    stage_attempts_4b2d(
        &mut forged_engine,
        1,
        vec![screen("out-a", 0)],
        vec![fact_at(source)],
        "win-a",
        true,
        false,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        vec![forged],
        Vec::new(),
    );
    seed_float(&mut forged_engine);
    forged_engine.tx(|tx| tx.settle_floats());
    assert_eq!(
        forged_engine.world.settlement.retained_floats.len(),
        1,
        "forged frame holds"
    );
    assert!(
        forged_engine.world.settlement.retained_floats[0]
            .pending
            .is_none(),
        "forged frame stages nothing"
    );
    // Stale replay is ignored: the third-location frame abandons as
    // external input instead of latching ambiguity.
    let prior = frame_4b2d(target, FrameSetter::Accepted, 5, (None, None));
    let mut replayed = settle_engine_4b2d();
    stage_attempts_4b2d(
        &mut replayed,
        1,
        vec![screen("out-a", 0)],
        vec![fact_at(external)],
        "win-a",
        true,
        false,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        vec![prior.clone()],
        Vec::new(),
    );
    seed_float(&mut replayed);
    replayed.world.settlement.consumed_frames.insert(
        WindowId("win-a".to_owned()),
        crate::world_attempts::ConsumedFrameWatermark {
            attempt_id: prior.attempt_id,
            timed_echo: None,
        },
    );
    replayed.tx(|tx| tx.settle_floats());
    assert!(
        replayed.world.settlement.retained_floats.is_empty(),
        "replay keeps external abandonment"
    );
    assert!(
        replayed
            .world
            .settlement
            .operation_settled
            .values()
            .any(|event| event.operation_id == "op-f"
                && event.outcome == OperationOutcome::FloatAbandoned),
        "replay abandons as external"
    );
    // Fresh evidence on the same shape latches ambiguity instead.
    let mut fresh = settle_engine_4b2d();
    stage_attempts_4b2d(
        &mut fresh,
        1,
        vec![screen("out-a", 0)],
        vec![fact_at(external)],
        "win-a",
        true,
        false,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        vec![frame_4b2d(target, FrameSetter::Accepted, 6, (None, None))],
        Vec::new(),
    );
    seed_float(&mut fresh);
    fresh.world.settlement.consumed_frames.insert(
        WindowId("win-a".to_owned()),
        crate::world_attempts::ConsumedFrameWatermark {
            attempt_id: 5,
            timed_echo: None,
        },
    );
    fresh.tx(|tx| tx.settle_floats());
    assert_eq!(
        fresh.world.settlement.retained_floats.len(),
        1,
        "fresh evidence holds"
    );
    assert!(
        fresh.world.settlement.retained_floats[0].pending.is_some(),
        "fresh evidence spends the write"
    );
    assert!(
        fresh.world.settlement.operation_settled.is_empty(),
        "fresh evidence emits nothing"
    );
    // A fresh DPI transition suspends same-report confirmation; the
    // next stable observation confirms.
    let mut dpi = settle_engine_4b2d();
    stage_attempts_4b2d(
        &mut dpi,
        1,
        vec![screen("out-a", 0)],
        vec![fact_at(target)],
        "win-a",
        true,
        false,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        vec![frame_4b2d(
            target,
            FrameSetter::Accepted,
            5,
            (Some(96), Some(192)),
        )],
        Vec::new(),
    );
    seed_float(&mut dpi);
    dpi.tx(|tx| tx.settle_floats());
    assert_eq!(
        dpi.world.settlement.retained_floats.len(),
        1,
        "DPI transition suspends confirmation"
    );
    assert!(
        dpi.world.settlement.operation_settled.is_empty(),
        "DPI transition emits nothing"
    );
    stage_attempts_4b2d(
        &mut dpi,
        2,
        vec![screen("out-a", 0)],
        vec![fact_at(target)],
        "win-a",
        true,
        false,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    dpi.tx(|tx| tx.settle_floats());
    assert!(
        dpi.world.settlement.retained_floats.is_empty(),
        "stable recovery confirms"
    );
    assert!(
        dpi.world
            .settlement
            .operation_settled
            .values()
            .any(|event| event.operation_id == "op-f"
                && event.outcome == OperationOutcome::FloatFrameProven),
        "stable recovery proves the frame"
    );
    // Explicit close settles even across an inventory gap.
    let mut closed = settle_engine_4b2d();
    stage_attempts_4b2d(
        &mut closed,
        1,
        vec![screen("out-a", 0)],
        vec![fact_at(source)],
        "win-a",
        false,
        false,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        vec![WindowId("win-a".to_owned())],
    );
    seed_float(&mut closed);
    closed.tx(|tx| tx.settle_floats());
    assert!(
        closed.world.settlement.retained_floats.is_empty(),
        "close settles across gaps"
    );
    assert!(
        closed
            .world
            .settlement
            .operation_settled
            .values()
            .any(|event| event.operation_id == "op-f"
                && event.outcome == OperationOutcome::FloatAbandoned
                && event.cause.as_deref() == Some("closed")),
        "close abandons with cause"
    );
}

#[test]
fn settle_float_holds_own_prior_tile_echo_not_external() {
    use crate::boundary::CoreCommand;
    use crate::world_engine::WorldOutcome;
    use crate::world_report::OperationOutcome;

    for (defer_attempt, superseding_tile) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        // Floating-start -> unfloat -> refloat -> delayed own tile echo.
        // All geometry and tokens come from real produced worlds; no
        // hand-seeded retained state.
        let float_rect = rect(414, 270, 1219, 655);
        let mut engine = settle_engine_4b2d();
        let accepted =
            |engine: &mut WorldEngine, r: &WorldReportV4| match engine.handle_report(r, &[]) {
                (WorldOutcome::Accepted(reply), _) => reply,
                other => panic!("expected accepted, got {other:?}"),
            };
        // Bootstrap tiled window, establish a genuine starting float with an
        // explicit placement, then prove it with a real observation so the
        // engine holds settled floating state before the tested sequence.
        let r1 = report_v4_simple(
            1,
            vec![screen("out-a", 0)],
            Vec::new(),
            vec![fact("win-a", "out-a", 0)],
            Vec::new(),
            Vec::new(),
        );
        let mut r1 = r1;
        r1.focused_global = "win-a".to_owned();
        r1.foreground_known = true;
        accepted(&mut engine, &r1);
        let mut start = report_v4_simple(
            2,
            vec![screen("out-a", 0)],
            Vec::new(),
            vec![fact("win-a", "out-a", 0)],
            Vec::new(),
            Vec::new(),
        );
        start.focused_global = "win-a".to_owned();
        start.foreground_known = true;
        start.command_seq = Some(11);
        start.command = Some(WorldCommand::Operation(CoreCommand::ToggleFloat {
            window: crate::directional::WindowSubject::Window(crate::directional::WindowId(
                "win-a".to_owned(),
            )),
            float_rect: Some(float_rect),
        }));
        let start_reply = accepted(&mut engine, &start);
        let start_row = start_reply
            .windows
            .iter()
            .find(|w| w.lifetime.0 == "win-a")
            .expect("win-a row after starting float");
        assert!(start_row.floating, "win-a floats after start command");
        assert_eq!(
            start_row.frame_operation.as_deref(),
            Some("op-11"),
            "starting float publishes its op token"
        );
        assert_eq!(
            start_row.effective_frame,
            Some(float_rect),
            "starting float publishes the explicit rect"
        );
        // Real observation proof at the float rect settles the starting float.
        let mut proof = report_v4_simple(
            3,
            vec![screen("out-a", 0)],
            Vec::new(),
            {
                let mut f = fact("win-a", "out-a", 0);
                f.rect = Some(float_rect);
                vec![f]
            },
            Vec::new(),
            Vec::new(),
        );
        proof.focused_global = "win-a".to_owned();
        proof.foreground_known = true;
        accepted(&mut engine, &proof);
        assert!(
            engine.world.settlement.retained_floats.is_empty(),
            "starting float proved by observation"
        );
        // Unfloat with None (Meta+G semantics): core resolves remembered
        // geometry and publishes a real tiled frame for this window.
        let mut unfloat = report_v4_simple(
            4,
            vec![screen("out-a", 0)],
            Vec::new(),
            {
                let mut f = fact("win-a", "out-a", 0);
                f.rect = Some(float_rect);
                vec![f]
            },
            Vec::new(),
            Vec::new(),
        );
        unfloat.focused_global = "win-a".to_owned();
        unfloat.foreground_known = true;
        unfloat.command_seq = Some(12);
        unfloat.command = Some(WorldCommand::Operation(CoreCommand::ToggleFloat {
            window: crate::directional::WindowSubject::Window(crate::directional::WindowId(
                "win-a".to_owned(),
            )),
            float_rect: None,
        }));
        let tile_reply = accepted(&mut engine, &unfloat);
        let tile_row = tile_reply
            .windows
            .iter()
            .find(|w| w.lifetime.0 == "win-a")
            .expect("win-a row after unfloat");
        let own_tile_rect = tile_row
            .effective_frame
            .expect("unfloat publishes a real tiled frame");
        let own_tile_token = tile_row.frame_operation.clone();
        assert!(
            !tile_row.floating,
            "unfloat publishes a non-floating (tiled) row"
        );
        assert_ne!(
            own_tile_rect, float_rect,
            "published tile frame differs from float rect"
        );
        let mut latest_screen = screen("out-a", 0);
        if superseding_tile {
            latest_screen.work_area = Some(rect(0, 0, 780, 560));
            let mut newer_tile = unfloat.clone();
            newer_tile.observation_seq = 5;
            newer_tile.request_seq = 5;
            newer_tile.request_id = "req-5".to_owned();
            newer_tile.command_seq = None;
            newer_tile.command = None;
            newer_tile.screens = vec![latest_screen.clone()];
            let newer_reply = accepted(&mut engine, &newer_tile);
            let newer_frame = newer_reply
                .windows
                .iter()
                .find(|row| row.lifetime.0 == "win-a")
                .and_then(|row| row.effective_frame)
                .expect("newer unissued tiled target");
            assert_ne!(newer_frame, own_tile_rect);
            assert_ne!(newer_frame, float_rect);
        }
        // Refloat with None before the native tile lands: core resolves the
        // remembered float rect at execution and retires the start tile.
        let mut refloat = report_v4_simple(
            6,
            vec![latest_screen.clone()],
            Vec::new(),
            {
                let mut f = fact("win-a", "out-a", 0);
                f.rect = Some(float_rect);
                vec![f]
            },
            Vec::new(),
            Vec::new(),
        );
        refloat.focused_global = "win-a".to_owned();
        refloat.foreground_known = true;
        refloat.command_seq = Some(13);
        refloat.command = Some(WorldCommand::Operation(CoreCommand::ToggleFloat {
            window: crate::directional::WindowSubject::Window(crate::directional::WindowId(
                "win-a".to_owned(),
            )),
            float_rect: None,
        }));
        let own_attempt = FrameAttempt {
            window: WindowId("win-a".to_owned()),
            target: own_tile_rect,
            disposition: FrameSetter::Accepted,
            readback: Some(float_rect),
            dpi_before: None,
            dpi_after: None,
            attempt_id: 100,
            attempt_ms: Some(100),
            purpose: crate::world_report::FramePurpose::Layout,
        };
        if !defer_attempt {
            refloat.frames.push(own_attempt.clone());
        }
        let refloat_reply = accepted(&mut engine, &refloat);
        let refloat_row = refloat_reply
            .windows
            .iter()
            .find(|w| w.lifetime.0 == "win-a")
            .expect("win-a row after refloat");
        let final_target = refloat_row
            .effective_frame
            .expect("refloat publishes a frame");
        let final_token = refloat_row
            .frame_operation
            .clone()
            .expect("refloat publishes its frame token");
        assert!(refloat_row.floating, "refloat publishes a floating row");
        assert_eq!(
            final_target, float_rect,
            "refloat target is remembered rect"
        );
        assert_ne!(own_tile_rect, final_target);
        assert_eq!(
            engine.world.settlement.retained_floats.len(),
            1,
            "refloat minted retained float"
        );
        // Delayed own tile observation: the frame the core itself published
        // for the unfloat step (recorded verbatim), not an arbitrary rect.
        assert!(
            own_tile_token.is_none(),
            "tiled rows carry no float token (tile frame is the evidence)"
        );
        let mut other_engine = engine.clone();
        let mut echo = report_v4_simple(
            7,
            vec![latest_screen.clone()],
            Vec::new(),
            {
                let mut f = fact("win-a", "out-a", 0);
                f.rect = Some(own_tile_rect);
                vec![f]
            },
            Vec::new(),
            Vec::new(),
        );
        echo.focused_global = "win-a".to_owned();
        echo.foreground_known = true;
        if defer_attempt {
            for invalid in ["clockless", "refused", "dpi"] {
                let mut bad_attempt = own_attempt.clone();
                match invalid {
                    "clockless" => bad_attempt.attempt_ms = None,
                    "refused" => bad_attempt.disposition = FrameSetter::Refused,
                    "dpi" => {
                        bad_attempt.dpi_before = Some(96);
                        bad_attempt.dpi_after = Some(144);
                    }
                    _ => unreachable!(),
                }
                let mut bad_echo = echo.clone();
                bad_echo.frames.push(bad_attempt);
                let mut bad_engine = other_engine.clone();
                accepted(&mut bad_engine, &bad_echo);
                assert!(
                    bad_engine.world.settlement.retained_floats.is_empty(),
                    "{invalid} does not prove an earlier write landed"
                );
            }
            echo.frames.push(own_attempt);
        }
        let echo_reply = accepted(&mut engine, &echo);
        let held = echo_reply
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-a")
            .expect("held float row");
        assert_eq!(held.effective_frame, Some(final_target));
        assert_eq!(held.frame_operation.as_deref(), Some(final_token.as_str()));
        assert_eq!(
            engine.world.settlement.retained_floats.len(),
            1,
            "own prior published tile echo holds the final float"
        );
        assert!(
            engine
                .world
                .settlement
                .operation_settled
                .values()
                .all(|event| event.outcome != OperationOutcome::FloatAbandoned),
            "no float-abandoned on own tile echo: {:?}",
            engine.world.settlement.operation_settled
        );
        // The held float still confirms when the real target lands.
        let mut landed = report_v4_simple(
            8,
            vec![latest_screen],
            Vec::new(),
            {
                let mut f = fact("win-a", "out-a", 0);
                f.rect = Some(final_target);
                vec![f]
            },
            Vec::new(),
            Vec::new(),
        );
        landed.focused_global = "win-a".to_owned();
        landed.foreground_known = true;
        accepted(&mut engine, &landed);
        assert!(
            engine.world.settlement.retained_floats.is_empty(),
            "held float confirms at its target"
        );
        assert!(
            engine
                .world
                .settlement
                .operation_settled
                .values()
                .any(|event| event.operation_id == final_token
                    && event.outcome == OperationOutcome::FloatFrameProven),
            "frame-proven under final token: {:?}",
            engine.world.settlement.operation_settled
        );
        // The identical refloat state still abandons an unrelated external frame.
        let unrelated = rect(10, 10, 50, 50);
        let mut other_echo = echo.clone();
        other_echo.windows = {
            let mut f = fact("win-a", "out-a", 0);
            f.rect = Some(unrelated);
            vec![f]
        };
        accepted(&mut other_engine, &other_echo);
        assert!(
            other_engine.world.settlement.retained_floats.is_empty(),
            "unrelated frame still abandons as external"
        );
        assert!(
            other_engine
                .world
                .settlement
                .operation_settled
                .values()
                .any(|event| event.operation_id == final_token
                    && event.outcome == OperationOutcome::FloatAbandoned
                    && event.cause.as_deref() == Some("external")),
            "external abandonment preserved: {:?}",
            other_engine.world.settlement.operation_settled
        );
    }
}

#[test]
fn settle_migration_uses_staged_lanes_not_passed_report() {
    let screens = || vec![screen("out-a", 0), screen("out-b", 800)];
    let windows = || vec![fact("win-a", "out-b", 800)];
    let arrival = || {
        member_out_4b2d(
            "op-m",
            "win-a",
            "out-b",
            "ws-1",
            FrameSetter::Accepted,
            None,
            Some(WorkspaceRef::Logical {
                output: OutputId("out-b".to_owned()),
                workspace: WorkspaceId("ws-1".to_owned()),
            }),
        )
    };
    let parent_view = || view_out_4b2d("op-m", "out-b", "ws-1");
    let refill_view = || view_4b2d("view-alpha-9", "ws-9");
    let parent_of = |engine: &WorldEngine| {
        engine
            .world
            .settlement
            .retained
            .iter()
            .find(|row| row.target.operation_id == "op-m")
            .expect("migration parent held")
            .clone()
    };
    let child_of = |engine: &WorldEngine| {
        engine
            .world
            .settlement
            .retained
            .iter()
            .find(|row| row.migration_parent_op.as_deref() == Some("op-m"))
            .expect("refill child held")
            .clone()
    };
    // The v4 wire carries no explicit views lane, so staged echoes
    // stay unknown there: echo-gated settlement below holds on v4
    // while receipt latching is intake-independent. The v4 legs
    // prove the full settle; the v4 legs prove the hold keeps every
    // staged receipt.
    // Staged arrival at the target homing settles on both wires even
    // though the passed report carries no attempts: membership arrival
    // retires the native-free parent with no echo proof (v4 carries
    // no explicit views lane, so no binding ever reverts to the echo
    // path there either).
    let mut engine = settle_engine_4b2d();
    stage_attempts_4b2d(
        &mut engine,
        1,
        screens(),
        windows(),
        "win-a",
        true,
        false,
        Vec::new(),
        Vec::new(),
        vec![arrival()],
        vec![parent_view(), refill_view()],
        Vec::new(),
        Vec::new(),
    );
    seed_migration_4b2d(&mut engine, "op-m");
    home_migration_4b2d(&mut engine, "out-b", "ws-1");
    engine.tx(|tx| {
        tx.settle_rest(
            passed_report_v4_4b2d(90).command.as_ref(),
            &test_issue(&passed_report_v4_4b2d(90)),
            false,
        )
    });
    // The native-free binding owns both views through the member
    // settlement: staged arrival retires the parent with no echo
    // proof, so v4 settles exactly like the v4 baseline (no binding ever
    // reverts to the echo path).
    assert!(
        engine.world.settlement.retained.is_empty(),
        "staged arrival settles without echoes"
    );
    // Forged member rows read as absent: homing stays at the source,
    // the flight holds with no member evidence staged.
    for (what, forged) in [
        (
            "wrong-op",
            member_out_4b2d(
                "op-X",
                "win-a",
                "out-b",
                "ws-1",
                FrameSetter::Accepted,
                None,
                Some(logical_4b2d("ws-1")),
            ),
        ),
        (
            "wrong-target",
            member_out_4b2d(
                "op-m",
                "win-a",
                "out-b",
                "ws-9",
                FrameSetter::Accepted,
                None,
                Some(logical_4b2d("ws-9")),
            ),
        ),
    ] {
        let mut forged_engine = settle_engine_4b2d();
        stage_attempts_4b2d(
            &mut forged_engine,
            1,
            screens(),
            windows(),
            "win-a",
            true,
            false,
            Vec::new(),
            Vec::new(),
            vec![forged],
            vec![parent_view(), refill_view()],
            Vec::new(),
            Vec::new(),
        );
        seed_migration_4b2d(&mut forged_engine, "op-m");
        home_migration_4b2d(&mut forged_engine, "out-a", "ws-1");
        forged_engine.tx(|tx| {
            tx.settle_rest(
                passed_report_v4_4b2d(90).command.as_ref(),
                &test_issue(&passed_report_v4_4b2d(90)),
                false,
            )
        });
        // The synthetic refill child holds echo-less on the v4 intake:
        // the staged echo lane carries no logical echoes native-free,
        // and production no longer mints refill children on this route
        // (the frozen selection binding owns both views). Only the
        // parent holds on the outstanding member with no member
        // evidence staged.
        assert_eq!(
            forged_engine.world.settlement.retained.len(),
            2,
            "{what} holds"
        );
        assert!(
            parent_of(&forged_engine).pending_members.is_empty(),
            "{what} stages no member"
        );
    }
    // Receipt latches before an incomplete hold; a later barrier
    // report replaces the member tuple outright (latest-wins, never
    // first-wins); a readable empty-lane recovery then settles.
    let mut gated = settle_engine_4b2d();
    stage_attempts_4b2d(
        &mut gated,
        1,
        screens(),
        windows(),
        "win-a",
        false,
        false,
        Vec::new(),
        Vec::new(),
        vec![arrival()],
        vec![parent_view(), refill_view()],
        Vec::new(),
        Vec::new(),
    );
    seed_migration_4b2d(&mut gated, "op-m");
    home_migration_4b2d(&mut gated, "out-b", "ws-1");
    gated.tx(|tx| {
        tx.settle_rest(
            passed_report_v4_4b2d(90).command.as_ref(),
            &test_issue(&passed_report_v4_4b2d(90)),
            false,
        )
    });
    // Eligible homing and echoes: only the incomplete gate holds, so
    // the hold discriminates the gate. The synthetic refill child
    // holds echo-less on the v4 intake (no logical echoes staged
    // native-free; production mints no refill children here).
    assert_eq!(gated.world.settlement.retained.len(), 2, "incomplete holds");
    assert_eq!(
        parent_of(&gated)
            .pending_members
            .get(&WindowId("win-a".to_owned())),
        Some(&crate::world_attempts::PropertyAttempt::from_member_attempt(&arrival())),
        "member receipt latches before the hold"
    );
    assert_eq!(
        parent_of(&gated).pending_view,
        Some(crate::world_attempts::PropertyAttempt::from_view_attempt(
            &parent_view()
        )),
        "parent view receipt latches before the hold"
    );
    assert!(parent_of(&gated).target.held, "latched receipt marks held");
    assert_eq!(
        child_of(&gated).pending_view,
        Some(crate::world_attempts::PropertyAttempt::from_view_attempt(
            &refill_view()
        )),
        "refill receipt latches before the hold"
    );
    let replacement = crate::world_report::MemberAttempt {
        attempt_ms: 9,
        ..arrival()
    };
    stage_attempts_4b2d(
        &mut gated,
        2,
        screens(),
        windows(),
        "win-a",
        true,
        true,
        Vec::new(),
        Vec::new(),
        vec![replacement.clone()],
        vec![parent_view(), refill_view()],
        Vec::new(),
        Vec::new(),
    );
    home_migration_4b2d(&mut gated, "out-b", "ws-1");
    gated.tx(|tx| {
        tx.settle_rest(
            passed_report_v4_4b2d(91).command.as_ref(),
            &test_issue(&passed_report_v4_4b2d(91)),
            false,
        )
    });
    assert_eq!(
        gated.world.settlement.retained.len(),
        2,
        "barrier holds with the echo-less refill child"
    );
    assert_eq!(
        parent_of(&gated)
            .pending_members
            .get(&WindowId("win-a".to_owned())),
        Some(&crate::world_attempts::PropertyAttempt::from_member_attempt(&replacement)),
        "later tuple replaces, never first-wins"
    );
    stage_attempts_4b2d(
        &mut gated,
        3,
        screens(),
        windows(),
        "win-a",
        true,
        false,
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    home_migration_4b2d(&mut gated, "out-b", "ws-1");
    gated.tx(|tx| {
        tx.settle_rest(
            passed_report_v4_4b2d(92).command.as_ref(),
            &test_issue(&passed_report_v4_4b2d(92)),
            false,
        )
    });
    // The readable empty-lane recovery settles on both wires:
    // staged target homing already proved arrival, so the parent
    // retires with no echo proof (v4 settles exactly like the v4 baseline).
    assert!(
        gated.world.settlement.retained.is_empty(),
        "readable empty-lane recovery settles"
    );
}

#[test]
fn settle_views_pre_refused_reads_staged_screens_not_passed_report() {
    // View refusal needs the host-owned native lane: effective view
    // pre/post translate natives solely under the capability, so the
    // tiler-owned 4b2d engine can never take this branch.
    let refused = || view_native_refused_4b2d("op-v", "ws-1", "n9");
    // Each gap holds with the exact staged attempt latched, then a
    // readable empty-lane recovery settles to observed. The first row
    // is the discriminator: the staged screen is incomplete while the
    // passed report screen is complete, yet settlement still holds.
    for (what, complete, staged_complete, barrier) in [
        ("staged-screen", true, false, false),
        ("incomplete", false, true, false),
        ("barrier", true, true, true),
    ] {
        let mut engine = settle_engine_4b2d_host();
        let mut staged_screen = screen("out-a", 0);
        staged_screen.complete = staged_complete;
        stage_views_pre_4b2d(
            &mut engine,
            1,
            vec![staged_screen],
            complete,
            barrier,
            vec![refused()],
            "n9",
        );
        seed_native_views_4b2d(&mut engine);
        seed_view_transfer_4b2d(&mut engine, "op-v");
        engine.tx(|tx| tx.settle_views_pre());
        assert_eq!(engine.world.settlement.retained.len(), 1, "{what} holds");
        assert_eq!(
            engine.world.settlement.retained[0].pending_view,
            Some(crate::world_attempts::PropertyAttempt::from_view_attempt(
                &refused()
            )),
            "{what} latches before the hold"
        );
        stage_views_pre_4b2d(
            &mut engine,
            2,
            vec![screen("out-a", 0)],
            true,
            false,
            Vec::new(),
            "n9",
        );
        engine.tx(|tx| tx.settle_views_pre());
        assert!(
            engine.world.settlement.retained.is_empty(),
            "{what} recovers readable"
        );
    }
    // Positive control: a complete staged capture settles outright.
    let mut engine = settle_engine_4b2d_host();
    stage_views_pre_4b2d(
        &mut engine,
        1,
        vec![screen("out-a", 0)],
        true,
        false,
        vec![refused()],
        "n9",
    );
    seed_native_views_4b2d(&mut engine);
    seed_view_transfer_4b2d(&mut engine, "op-v");
    engine.tx(|tx| tx.settle_views_pre());
    assert!(
        engine.world.settlement.retained.is_empty(),
        "complete eligible refusal settles"
    );
    // A forged view row reads as absent: the stale echo holds with
    // nothing staged.
    let mut forged_engine = settle_engine_4b2d_host();
    stage_views_pre_4b2d(
        &mut forged_engine,
        1,
        vec![screen("out-a", 0)],
        true,
        false,
        vec![view_native_refused_4b2d("op-X", "ws-1", "n9")],
        "n9",
    );
    seed_native_views_4b2d(&mut forged_engine);
    seed_view_transfer_4b2d(&mut forged_engine, "op-v");
    forged_engine.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        forged_engine.world.settlement.retained.len(),
        1,
        "forged row holds"
    );
    assert!(
        forged_engine.world.settlement.retained[0]
            .pending_view
            .is_none(),
        "forged row stages nothing"
    );
    // An echo naming the target confirms and adopts despite the same
    // staged attempt shape proving nothing there.
    let mut proving = settle_engine_4b2d_host();
    stage_views_pre_4b2d(
        &mut proving,
        1,
        vec![screen("out-a", 0)],
        true,
        false,
        vec![refused()],
        "n1",
    );
    seed_native_views_4b2d(&mut proving);
    seed_view_transfer_4b2d(&mut proving, "op-v");
    proving.tx(|tx| tx.settle_views_pre());
    assert!(
        proving.world.settlement.retained.is_empty(),
        "exact echo confirms"
    );
    assert_eq!(
        proving.world.workspace.views.get("out-a"),
        Some(&"ws-1".to_owned()),
        "confirmation adopts the proven view"
    );
}
#[test]
fn settle_views_pre_refused_unreadable_post_holds() {
    // A `Refused` row whose post read is unreadable (`post: None`, or a
    // bare row with no reads at all) proves nothing: on the wire it is
    // indistinguishable from a called switch the native side refused
    // with an unreadable readback (the KDE shape), so the flight holds
    // — never settles to the preimage — even when a fresh complete echo
    // still names that preimage. Only the genuine readable unchanged
    // pair (`pre == post`) settles on the corroborating echo. Ambiguous
    // called attempts (`Threw`, unverified `Accepted`) likewise hold.
    let attempt =
        |disposition: FrameSetter, pre: Option<&str>, post: Option<&str>| -> ViewAttempt {
            view_pred_attempt_4b2d("op-v", "ws-1", disposition, pre, post)
        };
    let setup = |row: ViewAttempt, complete: bool, barrier: bool, current: &str| {
        let mut engine = settle_engine_4b2d_host();
        stage_views_pre_4b2d(
            &mut engine,
            1,
            vec![screen("out-a", 0)],
            complete,
            barrier,
            vec![row],
            current,
        );
        seed_native_views_4b2d(&mut engine);
        // The desired logical current advanced to the target at retain
        // time, ahead of any native arrival.
        engine
            .world
            .workspace
            .views
            .insert("out-a".to_owned(), "ws-1".to_owned());
        seed_view_transfer_4b2d(&mut engine, "op-v");
        engine
    };
    // Unreadable-post refusal with a readable preimage: the fresh echo
    // naming the preimage cannot complete a proof the row never carried.
    let mut engine = setup(
        attempt(FrameSetter::Refused, Some("n9"), None),
        true,
        false,
        "n9",
    );
    engine.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        engine.world.settlement.retained.len(),
        1,
        "unreadable-post refusal cannot settle on the corroborating echo"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-1".to_owned()),
        "the desired target survives while the refusal is unproven"
    );
    // Bare refusal (no reads staged): the retained physical baseline is
    // not a substitute for the missing readable pair either.
    let mut engine = setup(attempt(FrameSetter::Refused, None, None), true, false, "n9");
    engine.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        engine.world.settlement.retained.len(),
        1,
        "bare unreadable-post refusal cannot settle on the baseline echo"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-1".to_owned())
    );
    // Legitimate control: the genuine readable unchanged pair still
    // settles on the corroborating echo.
    let mut engine = setup(
        attempt(FrameSetter::Refused, Some("n9"), Some("n9")),
        true,
        false,
        "n9",
    );
    engine.tx(|tx| tx.settle_views_pre());
    assert!(
        engine.world.settlement.retained.is_empty(),
        "genuine refusal settles on the corroborating echo"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-9".to_owned()),
        "the view returns to the observed preimage"
    );
    // A gapped or barred capture holds with the attempt latched, and
    // the first fresh complete echo does not recover an unreadable-post
    // refusal either: no readable pair ever arrives.
    for (what, complete, barrier) in [("incomplete", false, false), ("barrier", true, true)] {
        let row = attempt(FrameSetter::Refused, Some("n9"), None);
        let mut engine = setup(row, complete, barrier, "n9");
        engine.tx(|tx| tx.settle_views_pre());
        assert_eq!(
            engine.world.settlement.retained.len(),
            1,
            "{what} unreadable-post refusal holds"
        );
        assert_eq!(
            engine.world.workspace.views.get("out-a"),
            Some(&"ws-1".to_owned()),
            "{what} keeps the desired target while unproven"
        );
        stage_views_pre_4b2d(
            &mut engine,
            2,
            vec![screen("out-a", 0)],
            true,
            false,
            Vec::new(),
            "n9",
        );
        engine.tx(|tx| tx.settle_views_pre());
        assert_eq!(
            engine.world.settlement.retained.len(),
            1,
            "{what} still holds on the fresh complete echo"
        );
        assert_eq!(
            engine.world.workspace.views.get("out-a"),
            Some(&"ws-1".to_owned())
        );
    }
    // Ambiguous called attempts never settle from the echo naming the
    // preimage: a thrown or unverified dispatch may still land.
    for (what, row) in [
        ("threw", attempt(FrameSetter::Threw, Some("n9"), None)),
        (
            "accepted-unverified",
            attempt(FrameSetter::Accepted, Some("n9"), None),
        ),
    ] {
        let mut engine = setup(row, true, false, "n9");
        engine.tx(|tx| tx.settle_views_pre());
        assert_eq!(
            engine.world.settlement.retained.len(),
            1,
            "{what} keeps the flight"
        );
        assert!(
            engine.world.settlement.retained[0].target.held,
            "{what} is held against replay"
        );
        assert_eq!(
            engine.world.workspace.views.get("out-a"),
            Some(&"ws-1".to_owned()),
            "{what} keeps the desired target (ambiguous stays unproven)"
        );
    }
    // Refusal followed by an external move to a third location: a
    // fresh coherent echo naming a known logical other than the
    // retained baseline is proved external input and supersedes the
    // spent flight, for the unreadable-post shape (through the
    // ordinary proved-external lane) and the genuine shape alike.
    for (what, post) in [("unreadable-post", None), ("genuine", Some("n9"))] {
        let mut engine = settle_engine_4b2d_host();
        seed_view_pred_world_4b2d(&mut engine);
        seed_view_successor_4b2d(&mut engine, "op-v", "ws-1", Vec::new());
        stage_view_pred_4b2d(
            &mut engine,
            1,
            Some("n5"),
            true,
            vec![view_pred_attempt_4b2d(
                "op-v",
                "ws-1",
                FrameSetter::Refused,
                Some("n9"),
                post,
            )],
        );
        engine.tx(|tx| tx.settle_views_pre());
        assert!(
            engine.world.settlement.retained.is_empty(),
            "{what} refusal superseded by proved external echo"
        );
        assert_eq!(
            engine.world.workspace.views.get("out-a"),
            Some(&"ws-5".to_owned()),
            "{what} adopts the externally observed third location"
        );
    }
}

fn view_pred_attempt_4b2d(
    operation: &str,
    target_workspace: &str,
    disposition: FrameSetter,
    pre_native: Option<&str>,
    post_native: Option<&str>,
) -> ViewAttempt {
    ViewAttempt {
        operation_id: operation.to_owned(),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: target_workspace.to_owned(),
        disposition,
        pre: pre_native.map(native_ref_4b2d),
        post: post_native.map(native_ref_4b2d),
        baseline: None,
        attempt_ms: 7,
        post_member: None,
    }
}

fn view_pred_4b2d(
    operation: &str,
    target_workspace: &str,
    attempt: Option<ViewAttempt>,
) -> crate::world_settlement_state::ViewPredecessor {
    crate::world_settlement_state::ViewPredecessor {
        operation_id: operation.to_owned(),
        target_workspace: target_workspace.to_owned(),
        detached_destination: None,
        attempt: attempt.map(|row| crate::world_attempts::PropertyAttempt::from_view_attempt(&row)),
    }
}

/// Three-workspace host-owned world for predecessor settlement: ring
/// ws-9/ws-1/ws-5 over natives n9/n1/n5, retained logical view ws-9 and
/// typed last view n9 unless a test removes it (the gap case).
fn seed_view_pred_world_4b2d(engine: &mut WorldEngine) {
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-9".to_owned(), "ws-1".to_owned(), "ws-5".to_owned()],
    );
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-9".to_owned());
    for (native, logical) in [("n9", "ws-9"), ("n1", "ws-1"), ("n5", "ws-5")] {
        engine
            .world
            .settlement
            .native_map
            .insert(("out-a".to_owned(), native.to_owned()), logical.to_owned());
    }
    engine
        .world
        .settlement
        .last_views
        .insert(OutputId("out-a".to_owned()), native_ref_4b2d("n9"));
}

fn view_pred_report_4b2d(
    seq: u64,
    current: Option<&str>,
    current_known: bool,
    attempts: Vec<ViewAttempt>,
) -> WorldReportV4 {
    let native = vec![NativeObservation {
        output: OutputId("out-a".to_owned()),
        native_order: vec!["n9".to_owned(), "n1".to_owned(), "n5".to_owned()],
        current_native: current.map(str::to_owned),
        occupancy: vec![
            NativeOccupancy {
                native: "n9".to_owned(),
                count: None,
            },
            NativeOccupancy {
                native: "n1".to_owned(),
                count: None,
            },
            NativeOccupancy {
                native: "n5".to_owned(),
                count: None,
            },
        ],
        current_known,
        detached_current: None,
    }];
    let mut report = report_v4_simple(
        seq,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        Vec::new(),
    );
    report.focused_global = "win-a".to_owned();
    report.foreground_known = true;
    report.inventory_complete = true;
    report.view_attempts = attempts;
    report.native = native;
    report
}

fn stage_view_pred_4b2d(
    engine: &mut WorldEngine,
    seq: u64,
    current: Option<&str>,
    current_known: bool,
    attempts: Vec<ViewAttempt>,
) {
    stage_v4_ingested(
        engine,
        &view_pred_report_4b2d(seq, current, current_known, attempts),
    );
}

fn seed_view_successor_4b2d(
    engine: &mut WorldEngine,
    operation: &str,
    target_workspace: &str,
    predecessors: Vec<crate::world_settlement_state::ViewPredecessor>,
) {
    seed_view_transfer_4b2d(engine, operation);
    {
        let retained = &mut engine.world.settlement.retained[0];
        retained.target.target_workspace = target_workspace.to_owned();
        retained.migration_parent_op = None;
    }
    if !predecessors.is_empty() {
        engine
            .world
            .settlement
            .view_predecessors
            .insert(OutputId("out-a".to_owned()), predecessors);
    }
}

fn view_pred_flight_4b2d(engine: &WorldEngine) -> &RetainedTransfer {
    &engine.world.settlement.retained[0]
}

fn view_pred_entries_4b2d(
    engine: &WorldEngine,
) -> Vec<&crate::world_settlement_state::ViewPredecessor> {
    engine
        .world
        .settlement
        .view_predecessors
        .get(&OutputId("out-a".to_owned()))
        .map(|entries| entries.iter().collect())
        .unwrap_or_default()
}

#[test]
fn view_predecessor_proved_arrival_rebases_detached_successor() {
    // Proved own arrival at the predecessor destination must rebase the
    // surviving detached successor's preimage and last_views BEFORE the
    // pre-attempt departure check: the coherent current at the arrived
    // destination is the successor's baseline, never external input.
    let mut engine = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut engine);
    let destination = crate::world_report::DetachedDestination {
        surface: crate::world_report::DetachedRef {
            output: OutputId("out-a".to_owned()),
            surface: crate::ids::DetachedSurfaceId::parse("surf-1").expect("surface id"),
        },
        member: WindowId("win-a".to_owned()),
    };
    seed_view_successor_4b2d(
        &mut engine,
        "op-2",
        "ws-9",
        vec![view_pred_4b2d(
            "op-1",
            "ws-5",
            Some(view_pred_attempt_4b2d(
                "op-1",
                "ws-5",
                FrameSetter::Accepted,
                Some("n1"),
                Some("n5"),
            )),
        )],
    );
    engine.world.settlement.retained[0].detached_destination = Some(destination.clone());
    seed_selection_binding(&mut engine, "op-2", false, &["out-a"]);
    {
        let binding = engine
            .world
            .settlement
            .retained_selection
            .get_mut(&OutputId("out-a".to_owned()))
            .expect("seeded binding");
        let target = binding
            .view_targets
            .get_mut(&OutputId("out-a".to_owned()))
            .expect("seeded target");
        target.preimage = Some(native_ref_4b2d("n1"));
        target.detached_destination = Some(destination);
    }
    // Executed logical toggle stands through predecessor proof.
    engine.world.workspace.history.record_logical_change(
        "out-a",
        "ws-1",
        "ws-9",
        &["ws-9".to_owned(), "ws-1".to_owned(), "ws-5".to_owned()],
    );
    stage_view_pred_4b2d(&mut engine, 1, Some("n5"), true, Vec::new());
    engine.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        engine.world.settlement.retained.len(),
        1,
        "successor survives"
    );
    let flight = view_pred_flight_4b2d(&engine);
    assert_eq!(flight.target.operation_id, "op-2");
    assert!(
        view_pred_entries_4b2d(&engine).is_empty(),
        "proved arrival consumed"
    );
    assert!(!flight.target.held, "rebased baseline is a pending grant");
    assert_eq!(
        engine
            .world
            .settlement
            .last_views
            .get(&OutputId("out-a".to_owned())),
        Some(&native_ref_4b2d("n5")),
        "last_views rebased to the arrived destination"
    );
    let binding = engine
        .world
        .settlement
        .retained_selection
        .get(&OutputId("out-a".to_owned()))
        .expect("binding survives");
    assert_eq!(
        binding.view_targets[&OutputId("out-a".to_owned())].preimage,
        Some(native_ref_4b2d("n5")),
        "surviving preimage rebased before departure classification"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-9".to_owned()),
        "no external adoption of the arrived destination"
    );
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-a"),
        Some("ws-1".to_owned()),
        "predecessor arrival never reconciles the logical pair"
    );
}

#[test]
fn follow_arrival_with_zero_view_attempt_retires_threw_predecessor() {
    let mut engine = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut engine);
    let output = OutputId("out-a".to_owned());
    engine
        .world
        .settlement
        .last_views
        .insert(output.clone(), native_ref_4b2d("n1"));
    seed_view_transfer_4b2d(&mut engine, "op-select");
    engine.world.settlement.retained[0].target.target_workspace = "ws-5".to_owned();
    stage_view_pred_4b2d(
        &mut engine,
        1,
        Some("n1"),
        true,
        vec![view_pred_attempt_4b2d(
            "op-select",
            "ws-5",
            FrameSetter::Threw,
            Some("n1"),
            None,
        )],
    );
    engine.tx(|tx| {
        tx.settle_views_pre();
        tx.supersede_views_on(std::slice::from_ref(&output));
    });
    seed_window_transfer_4b2d(&mut engine, "op-follow");
    engine.world.settlement.retained[0].target.follow = true;
    let follow_flight = engine.world.settlement.retained[0].clone();
    engine.tx(|tx| tx.register_view_follow(&follow_flight));
    seed_selection_binding(&mut engine, "op-follow", false, &["out-a"]);

    // An exact Desktop echo without the follow member's independent
    // arrival is not proof that a newer follow superseded the thrown call.
    // Arrival proof arrives through membership settlement: the follow
    // flight retires there and only then latches.
    for (seq, member_native) in [(2, "n9"), (3, "n1")] {
        let mut report = view_pred_report_4b2d(seq, Some("n1"), true, Vec::new());
        report.windows[0].native_workspace = NativeWorkspaceFact::Value(member_native.to_owned());
        stage_v4_ingested(&mut engine, &report);
        engine.world.staged.homing.insert(
            WindowId("win-a".to_owned()),
            DomainKey {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(
                    if member_native == "n1" {
                        "ws-1"
                    } else {
                        "ws-9"
                    }
                    .to_owned(),
                ),
            },
        );
        engine.tx(|tx| {
            tx.settle_views_pre();
            tx.settle_rest(None, &test_issue(&report), false);
            tx.settle_selection_switch(None, None);
        });
        if seq == 2 {
            assert!(!engine.world.settlement.switch_settled.contains_key(&output));
            assert!(!view_pred_entries_4b2d(&engine).is_empty());
        }
    }
    let settled = &engine.world.settlement.switch_settled[&output];
    assert_eq!(settled.operation_id, "op-follow");
    assert_eq!(settled.outcome, SwitchOutcome::Complete);
    assert!(view_pred_entries_4b2d(&engine).is_empty());
}

#[test]
fn view_predecessor_detached_accepted_post_elsewhere_does_not_rebase() {
    // A detached predecessor's Accepted post naming its frozen
    // destination proves nothing while the coherent current is
    // elsewhere: it neither rebases last_views/the binding preimage
    // nor clears the output list.
    let mut engine = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut engine);
    let destination = crate::world_report::DetachedDestination {
        surface: crate::world_report::DetachedRef {
            output: OutputId("out-a".to_owned()),
            surface: crate::ids::DetachedSurfaceId::parse("surf-1").expect("surface id"),
        },
        member: WindowId("win-a".to_owned()),
    };
    let mut attempt =
        view_pred_attempt_4b2d("op-1", "ws-5", FrameSetter::Accepted, Some("n1"), None);
    attempt.post = Some(crate::world_report::ViewRef::Detached(
        destination.surface.clone(),
    ));
    attempt.post_member = Some(destination.member.clone());
    let mut predecessor = view_pred_4b2d("op-1", "ws-5", Some(attempt));
    predecessor.detached_destination = Some(destination.clone());
    seed_view_successor_4b2d(&mut engine, "op-2", "ws-9", vec![predecessor]);
    engine.world.settlement.retained[0].detached_destination = Some(destination.clone());
    seed_selection_binding(&mut engine, "op-2", false, &["out-a"]);
    {
        let binding = engine
            .world
            .settlement
            .retained_selection
            .get_mut(&OutputId("out-a".to_owned()))
            .expect("seeded binding");
        let target = binding
            .view_targets
            .get_mut(&OutputId("out-a".to_owned()))
            .expect("seeded target");
        target.preimage = Some(native_ref_4b2d("n1"));
        target.detached_destination = Some(destination.clone());
    }
    stage_view_pred_4b2d(&mut engine, 1, Some("n5"), true, Vec::new());
    engine.tx(|tx| {
        tx.settle_views_pre();
        tx.retain_native_last_views();
    });
    let entries = view_pred_entries_4b2d(&engine);
    assert_eq!(entries.len(), 1, "unproved detached predecessor stays");
    assert_eq!(entries[0].operation_id, "op-1");
    assert_eq!(entries[0].detached_destination, Some(destination));
    assert_eq!(
        engine
            .world
            .settlement
            .last_views
            .get(&OutputId("out-a".to_owned())),
        Some(&native_ref_4b2d("n9")),
        "baseline not rebased to the frozen post or the elsewhere current"
    );
    let binding = engine
        .world
        .settlement
        .retained_selection
        .get(&OutputId("out-a".to_owned()))
        .expect("binding survives");
    assert_eq!(
        binding.view_targets[&OutputId("out-a".to_owned())].preimage,
        Some(native_ref_4b2d("n1")),
        "preimage not rebased"
    );
    assert_eq!(
        engine.world.settlement.retained.len(),
        1,
        "detached successor survives the fenced departure"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-9".to_owned()),
        "current elsewhere not adopted while the predecessor is unproved"
    );
}

#[test]
fn view_predecessor_unevidenced_matched_echo_adopts_externally() {
    // Publication alone does not explain a coherent departure. The
    // external echo retires the successor and its predecessor list.
    let mut engine = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut engine);
    seed_view_successor_4b2d(
        &mut engine,
        "op-2",
        "ws-9",
        vec![view_pred_4b2d("op-1", "ws-5", None)],
    );
    stage_view_pred_4b2d(&mut engine, 1, Some("n5"), true, Vec::new());
    engine.tx(|tx| tx.settle_views_pre());
    assert!(
        engine.world.settlement.retained.is_empty(),
        "unevidenced matched echo does not fence external adoption"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-5".to_owned()),
        "coherent echo adopted over the known baseline"
    );
    assert!(
        view_pred_entries_4b2d(&engine).is_empty(),
        "external supersession clears the output list"
    );
}

#[test]
fn view_predecessor_exact_current_blocked_by_positive_evidence() {
    // Unresolved positive predecessor evidence blocks the exact-current
    // shortcut: the flight is kept fenced and no successor attempt is
    // fabricated. A merely published predecessor never blocks.
    let mut blocked = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut blocked);
    seed_view_successor_4b2d(
        &mut blocked,
        "op-2",
        "ws-1",
        vec![view_pred_4b2d(
            "op-1",
            "ws-5",
            Some(view_pred_attempt_4b2d(
                "op-1",
                "ws-5",
                FrameSetter::Threw,
                Some("n1"),
                None,
            )),
        )],
    );
    stage_view_pred_4b2d(&mut blocked, 1, Some("n1"), true, Vec::new());
    blocked.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        blocked.world.settlement.retained.len(),
        1,
        "exact current blocked"
    );
    let flight = view_pred_flight_4b2d(&blocked);
    assert!(
        !flight.target.held,
        "blocked exact current stays pending but unheld (behind busy actuator)"
    );
    assert!(
        flight.pending_view.is_none(),
        "no fabricated successor attempt"
    );
    assert_eq!(
        view_pred_entries_4b2d(&blocked).len(),
        1,
        "unresolved predecessor kept"
    );

    let mut published = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut published);
    seed_view_successor_4b2d(
        &mut published,
        "op-2",
        "ws-1",
        vec![view_pred_4b2d("op-1", "ws-5", None)],
    );
    stage_view_pred_4b2d(&mut published, 1, Some("n1"), true, Vec::new());
    published.tx(|tx| tx.settle_views_pre());
    assert!(
        published.world.settlement.retained.is_empty(),
        "published-only predecessor does not block exact current"
    );
    assert_eq!(
        published.world.workspace.views.get("out-a"),
        Some(&"ws-1".to_owned())
    );
}

#[test]
fn view_predecessor_accepted_stale_post_short_of_target_does_not_prove() {
    // B1: an Accepted post naming the old Desktop (equal to the coherent
    // current) for a predecessor targeting ws-5 does not prove the
    // predecessor reached ws-5. The unissued successor returning to the
    // current ws-1 stays fenced on the bare echo.
    let mut blocked = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut blocked);
    seed_view_successor_4b2d(
        &mut blocked,
        "op-2",
        "ws-1",
        vec![view_pred_4b2d(
            "op-1",
            "ws-5",
            Some(view_pred_attempt_4b2d(
                "op-1",
                "ws-5",
                FrameSetter::Accepted,
                Some("n9"),
                Some("n1"),
            )),
        )],
    );
    stage_view_pred_4b2d(&mut blocked, 1, Some("n1"), true, Vec::new());
    blocked.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        blocked.world.settlement.retained.len(),
        1,
        "stale-post Accepted predecessor keeps the return fenced"
    );
    assert_eq!(view_pred_flight_4b2d(&blocked).target.operation_id, "op-2");
    assert_eq!(
        view_pred_entries_4b2d(&blocked).len(),
        1,
        "unverified Accepted post does not drain the predecessor"
    );
    assert_eq!(
        blocked
            .world
            .settlement
            .last_views
            .get(&OutputId("out-a".to_owned())),
        Some(&native_ref_4b2d("n9")),
        "baseline not rebased to the short post"
    );
    assert_eq!(
        blocked.world.workspace.views.get("out-a"),
        Some(&"ws-9".to_owned()),
        "bare echo of the old Desktop does not settle the return"
    );

    // Control: an Accepted post that does reach the predecessor target
    // (ws-5, the current) proves it and rebases the baseline.
    let mut proved = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut proved);
    seed_view_successor_4b2d(
        &mut proved,
        "op-2",
        "ws-1",
        vec![view_pred_4b2d(
            "op-1",
            "ws-5",
            Some(view_pred_attempt_4b2d(
                "op-1",
                "ws-5",
                FrameSetter::Accepted,
                Some("n9"),
                Some("n5"),
            )),
        )],
    );
    stage_view_pred_4b2d(&mut proved, 1, Some("n5"), true, Vec::new());
    proved.tx(|tx| tx.settle_views_pre());
    assert!(
        view_pred_entries_4b2d(&proved).is_empty(),
        "post reaching the target proves the predecessor"
    );
    assert_eq!(
        proved
            .world
            .settlement
            .last_views
            .get(&OutputId("out-a".to_owned())),
        Some(&native_ref_4b2d("n5")),
        "baseline rebased to the proved target"
    );
    assert_eq!(
        proved.world.settlement.retained.len(),
        1,
        "successor to another Desktop stays pending"
    );
}

#[test]
fn follow_latch_member_fence_overflow_and_refused_predecessor() {
    // The membership arrival latch requires the member fence clear:
    // cap overflow and an unevidenced member predecessor block the
    // follow flight's confirmed arrival even when fresh facts and the
    // coherent current both name the follow target, while a member
    // predecessor proven refused (non-executing) is pruned by the
    // membership engine and does not block.
    let seeded = |overflow: bool,
                  member_predecessors: Vec<(
        crate::world_report::TransferTarget,
        Option<crate::world_attempts::PropertyAttempt>,
    )>| {
        let mut engine = settle_engine_4b2d_host();
        seed_view_pred_world_4b2d(&mut engine);
        let output = OutputId("out-a".to_owned());
        engine
            .world
            .settlement
            .last_views
            .insert(output.clone(), native_ref_4b2d("n1"));
        seed_view_transfer_4b2d(&mut engine, "op-select");
        engine.world.settlement.retained[0].target.target_workspace = "ws-5".to_owned();
        stage_view_pred_4b2d(
            &mut engine,
            1,
            Some("n1"),
            true,
            vec![view_pred_attempt_4b2d(
                "op-select",
                "ws-5",
                FrameSetter::Threw,
                Some("n1"),
                None,
            )],
        );
        engine.tx(|tx| {
            tx.settle_views_pre();
            tx.supersede_views_on(std::slice::from_ref(&output));
        });
        seed_window_transfer_4b2d(&mut engine, "op-follow");
        engine.world.settlement.retained[0].target.follow = true;
        engine.world.settlement.retained[0].predecessor_overflowed = overflow;
        engine.world.settlement.retained[0].member_predecessors = member_predecessors;
        let follow_flight = engine.world.settlement.retained[0].clone();
        engine.tx(|tx| tx.register_view_follow(&follow_flight));
        let mut report = view_pred_report_4b2d(2, Some("n1"), true, Vec::new());
        report.windows[0].native_workspace = NativeWorkspaceFact::Value("n1".to_owned());
        stage_v4_ingested(&mut engine, &report);
        engine.world.staged.homing.insert(
            WindowId("win-a".to_owned()),
            DomainKey {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId("ws-1".to_owned()),
            },
        );
        engine.tx(|tx| {
            tx.settle_views_pre();
            tx.settle_rest(None, &test_issue(&report), false);
        });
        engine
    };
    let member_attempt = |attempt: Option<crate::world_attempts::PropertyAttempt>| {
        vec![(
            crate::world_report::TransferTarget {
                operation_id: "op-x".to_owned(),
                kind: TransferKind::Window(WindowId("win-a".to_owned())),
                target_output: OutputId("out-a".to_owned()),
                target_workspace: "ws-5".to_owned(),
                follow: false,
                held: false,
            },
            attempt,
        )]
    };
    let native_ws = |native: &str| crate::world_report::WorkspaceRef::Native {
        output: OutputId("out-a".to_owned()),
        workspace: crate::ids::NativeWorkspaceId::parse(native).expect("native id"),
    };

    let overflowed = seeded(true, Vec::new());
    assert_eq!(
        view_pred_entries_4b2d(&overflowed).len(),
        1,
        "overflowed member fence blocks the follow latch"
    );

    let unevidenced = seeded(false, member_attempt(None));
    assert_eq!(
        view_pred_entries_4b2d(&unevidenced).len(),
        1,
        "unevidenced member predecessor blocks the follow latch"
    );

    let refused = crate::world_attempts::PropertyAttempt::from_member_attempt(
        &crate::world_report::MemberAttempt {
            operation_id: "op-x".to_owned(),
            window: WindowId("win-a".to_owned()),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: "ws-5".to_owned(),
            disposition: FrameSetter::Refused.into(),
            pre: Some(native_ws("n1")),
            post: Some(native_ws("n1")),
            attempt_ms: 7,
        },
    );
    let pruned = seeded(false, member_attempt(Some(refused)));
    assert!(
        view_pred_entries_4b2d(&pruned).is_empty(),
        "proven-refused member predecessor is pruned and the follow latch fires"
    );
}

#[test]
fn follow_proved_clears_unevidenced_predecessor_only_on_member_arrival() {
    // An unevidenced predecessor clears only on a proved follow: the
    // coherent current naming the follow target is a bare echo while
    // the follow member has not arrived, and the proved member arrival
    // (fresh fact receipt at the target home) retires the list.
    let mut engine = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut engine);
    let output = OutputId("out-a".to_owned());
    engine
        .world
        .settlement
        .last_views
        .insert(output.clone(), native_ref_4b2d("n1"));
    engine
        .world
        .settlement
        .view_predecessors
        .insert(output.clone(), vec![view_pred_4b2d("op-1", "ws-5", None)]);
    seed_window_transfer_4b2d(&mut engine, "op-follow");
    engine.world.settlement.retained[0].target.follow = true;
    let follow_flight = engine.world.settlement.retained[0].clone();
    engine.tx(|tx| tx.register_view_follow(&follow_flight));

    let mut report = view_pred_report_4b2d(1, Some("n1"), true, Vec::new());
    report.windows[0].native_workspace = NativeWorkspaceFact::Value("n9".to_owned());
    stage_v4_ingested(&mut engine, &report);
    engine.world.staged.homing.insert(
        WindowId("win-a".to_owned()),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId("ws-9".to_owned()),
        },
    );
    engine.tx(|tx| {
        tx.settle_views_pre();
        tx.settle_rest(None, &test_issue(&report), false);
    });
    assert_eq!(
        view_pred_entries_4b2d(&engine).len(),
        1,
        "target current alone is a bare echo for an unevidenced predecessor"
    );

    let mut report = view_pred_report_4b2d(2, Some("n1"), true, Vec::new());
    report.windows[0].native_workspace = NativeWorkspaceFact::Value("n1".to_owned());
    stage_v4_ingested(&mut engine, &report);
    engine.world.staged.homing.insert(
        WindowId("win-a".to_owned()),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId("ws-1".to_owned()),
        },
    );
    engine.tx(|tx| {
        tx.settle_views_pre();
        tx.settle_rest(None, &test_issue(&report), false);
    });
    assert!(
        view_pred_entries_4b2d(&engine).is_empty(),
        "proved follow arrival clears the unevidenced predecessor"
    );
}

#[test]
fn follow_latch_closed_window_never_proves() {
    // Closed-follow residual: a follow whose window closes in the same
    // report that would otherwise prove arrival never latches, so the
    // Threw predecessor keeps fencing. A closed window carries no safe
    // arrival evidence for the follow.
    let mut engine = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut engine);
    let output = OutputId("out-a".to_owned());
    engine
        .world
        .settlement
        .last_views
        .insert(output.clone(), native_ref_4b2d("n1"));
    engine.world.settlement.view_predecessors.insert(
        output.clone(),
        vec![view_pred_4b2d(
            "op-1",
            "ws-5",
            Some(view_pred_attempt_4b2d(
                "op-1",
                "ws-5",
                FrameSetter::Threw,
                Some("n1"),
                None,
            )),
        )],
    );
    seed_window_transfer_4b2d(&mut engine, "op-follow");
    engine.world.settlement.retained[0].target.follow = true;
    let follow_flight = engine.world.settlement.retained[0].clone();
    engine.tx(|tx| tx.register_view_follow(&follow_flight));
    let mut report = view_pred_report_4b2d(1, Some("n1"), true, Vec::new());
    report.windows[0].native_workspace = NativeWorkspaceFact::Value("n1".to_owned());
    stage_v4_ingested(&mut engine, &report);
    engine.world.staged.homing.insert(
        WindowId("win-a".to_owned()),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId("ws-1".to_owned()),
        },
    );
    engine
        .world
        .staged
        .closes
        .insert(WindowId("win-a".to_owned()));
    engine.tx(|tx| {
        tx.settle_views_pre();
        tx.settle_rest(None, &test_issue(&report), false);
    });
    assert_eq!(
        view_pred_entries_4b2d(&engine).len(),
        1,
        "closed follow window cannot prove the follow"
    );
}

#[test]
fn older_follow_arrival_after_newer_view_supersession_does_not_clear_predecessor() {
    // A newer View supersession removes the follow record before the
    // older follow Window flight's confirmed arrival. The later
    // arrival (fresh receipt at the follow target, coherent current
    // naming that target) must not revive the removed record or
    // clear the retained predecessor: only a record still
    // registered for that follow can latch.
    let mut engine = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut engine);
    let output = OutputId("out-a".to_owned());
    engine
        .world
        .settlement
        .last_views
        .insert(output.clone(), native_ref_4b2d("n1"));
    engine.world.settlement.view_predecessors.insert(
        output.clone(),
        vec![view_pred_4b2d(
            "op-1",
            "ws-5",
            Some(view_pred_attempt_4b2d(
                "op-1",
                "ws-5",
                FrameSetter::Threw,
                Some("n1"),
                None,
            )),
        )],
    );
    seed_window_transfer_4b2d(&mut engine, "op-follow");
    engine.world.settlement.retained[0].target.follow = true;
    let follow_flight = engine.world.settlement.retained[0].clone();
    engine.tx(|tx| tx.register_view_follow(&follow_flight));
    assert_eq!(
        engine
            .world
            .settlement
            .view_follows
            .get(&output)
            .map(|record| record.operation_id.as_str()),
        Some("op-follow"),
        "old follow registered at its mint"
    );

    // The newer View supersedes the output before the older Window
    // flight arrives, invalidating its follow record.
    engine.tx(|tx| tx.supersede_views_on(std::slice::from_ref(&output)));
    assert!(
        !engine.world.settlement.view_follows.contains_key(&output),
        "newer view supersession removes the older follow record"
    );
    assert_eq!(
        view_pred_entries_4b2d(&engine).len(),
        1,
        "supersession itself leaves the retained predecessor unresolved"
    );

    // Confirmed fresh arrival of the older follow: receipt and
    // homing at its target (ws-1) with the coherent current there.
    let mut report = view_pred_report_4b2d(1, Some("n1"), true, Vec::new());
    report.windows[0].native_workspace = NativeWorkspaceFact::Value("n1".to_owned());
    stage_v4_ingested(&mut engine, &report);
    engine.world.staged.homing.insert(
        WindowId("win-a".to_owned()),
        DomainKey {
            output: output.clone(),
            workspace: WorkspaceId("ws-1".to_owned()),
        },
    );
    engine.tx(|tx| {
        tx.settle_views_pre();
        tx.settle_rest(None, &test_issue(&report), false);
    });
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .all(|retained| retained.target.operation_id != "op-follow"),
        "older follow flight retired on confirmed arrival, so its latch handoff ran"
    );
    assert!(
        !engine.world.settlement.view_follows.contains_key(&output),
        "superseded follow record is not revived by the older arrival"
    );
    let entries = view_pred_entries_4b2d(&engine);
    assert_eq!(
        entries.len(),
        1,
        "retained predecessor remains unresolved after the superseded follow arrival: {entries:?}"
    );
    assert_eq!(entries[0].operation_id, "op-1");
    assert_eq!(entries[0].target_workspace, "ws-5");
}

#[test]
fn follow_arrival_during_gesture_barrier_latches_but_defers_clear() {
    // Confirmed membership arrival during a gesture barrier latches
    // the follow but must not clear same-report (the settle_views_pre
    // barrier guard); the latched arrival clears at the first
    // post-barrier evaluation.
    let mut engine = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut engine);
    let output = OutputId("out-a".to_owned());
    engine
        .world
        .settlement
        .last_views
        .insert(output.clone(), native_ref_4b2d("n1"));
    engine.world.settlement.view_predecessors.insert(
        output.clone(),
        vec![view_pred_4b2d(
            "op-1",
            "ws-5",
            Some(view_pred_attempt_4b2d(
                "op-1",
                "ws-5",
                FrameSetter::Threw,
                Some("n1"),
                None,
            )),
        )],
    );
    seed_window_transfer_4b2d(&mut engine, "op-follow");
    engine.world.settlement.retained[0].target.follow = true;
    let follow_flight = engine.world.settlement.retained[0].clone();
    engine.tx(|tx| tx.register_view_follow(&follow_flight));

    let mut report = view_pred_report_4b2d(1, Some("n1"), true, Vec::new());
    report.windows[0].native_workspace = NativeWorkspaceFact::Value("n1".to_owned());
    stage_v4_ingested(&mut engine, &report);
    engine.world.staged.homing.insert(
        WindowId("win-a".to_owned()),
        DomainKey {
            output: output.clone(),
            workspace: WorkspaceId("ws-1".to_owned()),
        },
    );
    engine.world.staged.gesture_barrier = true;
    engine.tx(|tx| {
        tx.settle_views_pre();
        tx.settle_rest(None, &test_issue(&report), false);
    });
    assert_eq!(
        view_pred_entries_4b2d(&engine).len(),
        1,
        "gesture barrier defers same-report clearing"
    );
    assert!(
        engine.world.settlement.view_follows[&output].arrived,
        "confirmed arrival still latches under the barrier"
    );

    let mut report = view_pred_report_4b2d(2, Some("n1"), true, Vec::new());
    report.windows[0].native_workspace = NativeWorkspaceFact::Value("n1".to_owned());
    stage_v4_ingested(&mut engine, &report);
    engine.tx(|tx| tx.settle_views_pre());
    assert!(
        view_pred_entries_4b2d(&engine).is_empty(),
        "latched arrival clears at the first post-barrier evaluation"
    );
}

#[test]
fn proved_predecessor_plus_arrived_follow_clears_later_entries() {
    // FIFO rebase plus an already-arrived follow: the proved prefix
    // drains and rebases, and the arrived follow retires the later
    // unresolved entry in the same evaluation instead of delaying it.
    let mut engine = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut engine);
    let output = OutputId("out-a".to_owned());
    engine.world.settlement.view_predecessors.insert(
        output.clone(),
        vec![
            view_pred_4b2d(
                "op-1",
                "ws-5",
                Some(view_pred_attempt_4b2d(
                    "op-1",
                    "ws-5",
                    FrameSetter::Accepted,
                    Some("n9"),
                    Some("n5"),
                )),
            ),
            view_pred_4b2d(
                "op-2",
                "ws-9",
                Some(view_pred_attempt_4b2d(
                    "op-2",
                    "ws-9",
                    FrameSetter::Threw,
                    Some("n1"),
                    None,
                )),
            ),
        ],
    );
    engine.world.settlement.view_follows.insert(
        output.clone(),
        crate::world_settlement_state::ViewFollow {
            operation_id: "op-follow".to_owned(),
            target_workspace: "ws-5".to_owned(),
            arrived: true,
        },
    );
    stage_view_pred_4b2d(&mut engine, 1, Some("n5"), true, Vec::new());
    engine.tx(|tx| tx.settle_views_pre());
    assert!(
        view_pred_entries_4b2d(&engine).is_empty(),
        "proved prefix plus arrived follow clears later unresolved entries"
    );
    assert_eq!(
        engine.world.settlement.last_views.get(&output),
        Some(&native_ref_4b2d("n5")),
        "proved prefix still rebases the baseline"
    );
}

#[test]
fn view_predecessor_refusal_rebases_then_latest_refusal_settles() {
    // A proved predecessor refusal rebases baseline and preimage without
    // touching the logical pair or the retained view; the successor's
    // own genuine refusal then settles the flight back to the observed
    // source, reconciles the toggle, and latches the selection verdict.
    let mut engine = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut engine);
    engine
        .world
        .settlement
        .last_views
        .remove(&OutputId("out-a".to_owned()));
    seed_view_successor_4b2d(
        &mut engine,
        "op-2",
        "ws-9",
        vec![view_pred_4b2d(
            "op-1",
            "ws-5",
            Some(view_pred_attempt_4b2d(
                "op-1",
                "ws-5",
                FrameSetter::Refused,
                Some("n1"),
                Some("n1"),
            )),
        )],
    );
    seed_selection_binding(&mut engine, "op-2", false, &["out-a"]);
    engine
        .world
        .settlement
        .retained_selection
        .get_mut(&OutputId("out-a".to_owned()))
        .expect("binding")
        .view_targets
        .get_mut(&OutputId("out-a".to_owned()))
        .expect("target")
        .preimage = Some(native_ref_4b2d("n5"));
    let ring = vec!["ws-9".to_owned(), "ws-1".to_owned(), "ws-5".to_owned()];
    engine
        .world
        .workspace
        .history
        .observe("out-a", "ws-9", &ring);
    engine
        .world
        .workspace
        .history
        .observe("out-a", "ws-1", &ring);
    engine
        .world
        .workspace
        .history
        .record_logical_change("out-a", "ws-1", "ws-9", &ring);
    stage_view_pred_4b2d(&mut engine, 1, Some("n1"), true, Vec::new());
    engine.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        engine.world.settlement.retained.len(),
        1,
        "rebased successor pending"
    );
    assert!(
        view_pred_entries_4b2d(&engine).is_empty(),
        "proved refusal consumed"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .last_views
            .get(&OutputId("out-a".to_owned())),
        Some(&native_ref_4b2d("n1")),
        "baseline rebased to the refused source"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-9".to_owned()),
        "predecessor refusal never changes the retained view"
    );
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-a"),
        Some("ws-1".to_owned()),
        "predecessor refusal never reconciles the logical pair"
    );
    let binding = engine
        .world
        .settlement
        .retained_selection
        .get(&OutputId("out-a".to_owned()))
        .expect("binding survives rebase");
    assert_eq!(
        binding.view_targets[&OutputId("out-a".to_owned())].preimage,
        Some(native_ref_4b2d("n1")),
        "stale preimage rebased to the refusal source"
    );
    // The successor's own genuine refusal now settles it.
    stage_view_pred_4b2d(
        &mut engine,
        2,
        Some("n1"),
        true,
        vec![view_pred_attempt_4b2d(
            "op-2",
            "ws-9",
            FrameSetter::Refused,
            Some("n1"),
            Some("n1"),
        )],
    );
    engine.tx(|tx| tx.settle_views_pre());
    assert!(
        engine.world.settlement.retained.is_empty(),
        "latest refusal settles the flight"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-1".to_owned()),
        "retained view settles back to the observed source"
    );
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-a"),
        Some("ws-9".to_owned()),
        "genuine latest refusal reconciles logical previous from observed"
    );
    engine.tx(|tx| tx.settle_selection_switch(None, None));
    assert!(
        !engine
            .world
            .settlement
            .retained_selection
            .contains_key(&OutputId("out-a".to_owned())),
        "rebased preimage lets the refusal verdict latch and terminate the switch"
    );
}
#[test]
fn view_predecessor_refused_unreadable_post_cannot_rebase() {
    // The unreadable-post shape is not the genuine predecessor refusal
    // above: a `Refused` predecessor whose post read is missing
    // (`post: None`) is indistinguishable from a called switch the
    // native side refused, so it never rebases the successor
    // baseline/preimage — even when the fresh coherent current matches
    // its readable preimage — and the successor's own unreadable-post
    // refusal likewise neither settles the flight nor latches the
    // binding verdict. The genuine readable pair above still rebases,
    // settles, and latches.
    let mut engine = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut engine);
    engine
        .world
        .settlement
        .last_views
        .remove(&OutputId("out-a".to_owned()));
    seed_view_successor_4b2d(
        &mut engine,
        "op-2",
        "ws-9",
        vec![view_pred_4b2d(
            "op-1",
            "ws-5",
            Some(view_pred_attempt_4b2d(
                "op-1",
                "ws-5",
                FrameSetter::Refused,
                Some("n1"),
                None,
            )),
        )],
    );
    seed_selection_binding(&mut engine, "op-2", false, &["out-a"]);
    engine
        .world
        .settlement
        .retained_selection
        .get_mut(&OutputId("out-a".to_owned()))
        .expect("binding")
        .view_targets
        .get_mut(&OutputId("out-a".to_owned()))
        .expect("target")
        .preimage = Some(native_ref_4b2d("n5"));
    let ring = vec!["ws-9".to_owned(), "ws-1".to_owned(), "ws-5".to_owned()];
    engine
        .world
        .workspace
        .history
        .observe("out-a", "ws-9", &ring);
    engine
        .world
        .workspace
        .history
        .observe("out-a", "ws-1", &ring);
    engine
        .world
        .workspace
        .history
        .record_logical_change("out-a", "ws-1", "ws-9", &ring);
    stage_view_pred_4b2d(&mut engine, 1, Some("n1"), true, Vec::new());
    engine.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        engine.world.settlement.retained.len(),
        1,
        "unrebased successor pending"
    );
    assert_eq!(
        view_pred_entries_4b2d(&engine).len(),
        1,
        "unreadable-post refusal is not proved: the predecessor stays"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-9".to_owned()),
        "predecessor refusal never changes the retained view"
    );
    let binding = engine
        .world
        .settlement
        .retained_selection
        .get(&OutputId("out-a".to_owned()))
        .expect("binding survives");
    assert_eq!(
        binding.view_targets[&OutputId("out-a".to_owned())].preimage,
        Some(native_ref_4b2d("n5")),
        "stale preimage is not rebased to the unproven refusal source"
    );
    // The successor's own unreadable-post refusal cannot settle it either.
    stage_view_pred_4b2d(
        &mut engine,
        2,
        Some("n1"),
        true,
        vec![view_pred_attempt_4b2d(
            "op-2",
            "ws-9",
            FrameSetter::Refused,
            Some("n1"),
            None,
        )],
    );
    engine.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        engine.world.settlement.retained.len(),
        1,
        "latest unreadable-post refusal cannot settle the flight"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-9".to_owned()),
        "the retained view never settles back on an unproven refusal"
    );
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-a"),
        Some("ws-1".to_owned()),
        "logical previous is not reconciled on an unproven refusal"
    );
    engine.tx(|tx| tx.settle_selection_switch(None, None));
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .contains_key(&OutputId("out-a".to_owned())),
        "no rebased preimage and no readable pair: the verdict never latches"
    );
}
#[test]
fn detached_refused_unreadable_post_holds_switch() {
    // Detached destination: a refused row with an unreadable post never
    // latches the refusal verdict, even with the frozen preimage still
    // the physical current on a fresh coherent capture — it cannot
    // distinguish a never-issued select from a called switch the
    // native side refused. The genuine readable unchanged pair (the
    // control) still latches and retires the switch.
    let run = |post: Option<&str>| {
        let mut engine = settle_engine_4b2d_host();
        seed_view_pred_world_4b2d(&mut engine);
        seed_selection_binding(&mut engine, "op-2", false, &["out-a"]);
        let binding = engine
            .world
            .settlement
            .retained_selection
            .get_mut(&OutputId("out-a".to_owned()))
            .expect("binding");
        let target = binding
            .view_targets
            .get_mut(&OutputId("out-a".to_owned()))
            .expect("target");
        target.detached_destination = Some(crate::world_report::DetachedDestination {
            surface: crate::world_report::DetachedRef {
                output: OutputId("out-a".to_owned()),
                surface: crate::ids::DetachedSurfaceId::parse("surf-1").expect("surface id"),
            },
            member: WindowId("win-a".to_owned()),
        });
        target.preimage = Some(native_ref_4b2d("n1"));
        stage_view_pred_4b2d(
            &mut engine,
            1,
            Some("n1"),
            true,
            vec![view_pred_attempt_4b2d(
                "op-2",
                "ws-1",
                FrameSetter::Refused,
                Some("n1"),
                post,
            )],
        );
        engine.tx(|tx| tx.settle_views_pre());
        engine.tx(|tx| tx.settle_selection_switch(None, None));
        engine
            .world
            .settlement
            .retained_selection
            .contains_key(&OutputId("out-a".to_owned()))
    };
    assert!(
        run(None),
        "unreadable-post detached refusal holds the switch"
    );
    assert!(
        !run(Some("n1")),
        "genuine detached refusal retires the switch"
    );
}
#[test]
fn native_refused_unreadable_post_holds_after_remap() {
    // An unreadable-post desktop refusal never latches the verdict,
    // whatever the fresh capture corroborates: after a remap where the
    // physically current native (n1) names the frozen preimage's
    // logical (ws-9), and equally when the frozen native (n9) is still
    // physically current — exact physical identity cannot substitute
    // for the missing readable post pair. The genuine control
    // (readable unchanged pair, frozen native current) retires.
    let run = |current: &str, post: Option<&str>| {
        let mut engine = settle_engine_4b2d_host();
        seed_view_pred_world_4b2d(&mut engine);
        // Remap: n1 now names ws-9, the frozen n9's logical.
        engine
            .world
            .settlement
            .native_map
            .insert(("out-a".to_owned(), "n1".to_owned()), "ws-9".to_owned());
        seed_selection_binding(&mut engine, "op-2", false, &["out-a"]);
        engine
            .world
            .settlement
            .retained_selection
            .get_mut(&OutputId("out-a".to_owned()))
            .expect("binding")
            .view_targets
            .get_mut(&OutputId("out-a".to_owned()))
            .expect("target")
            .preimage = Some(native_ref_4b2d("n9"));
        stage_view_pred_4b2d(
            &mut engine,
            1,
            Some(current),
            true,
            vec![view_pred_attempt_4b2d(
                "op-2",
                "ws-1",
                FrameSetter::Refused,
                Some("n9"),
                post,
            )],
        );
        engine.tx(|tx| tx.settle_views_pre());
        engine.tx(|tx| tx.settle_selection_switch(None, None));
        engine
            .world
            .settlement
            .retained_selection
            .contains_key(&OutputId("out-a".to_owned()))
    };
    assert!(
        run("n1", None),
        "remapped logical echo without exact physical identity holds"
    );
    assert!(
        run("n9", None),
        "exact physical identity cannot substitute for the readable post pair"
    );
    assert!(
        !run("n9", Some("n9")),
        "genuine readable pair with the frozen native current retires"
    );
}

#[test]
fn settle_views_pre_absent_baseline_never_external() {
    // With no typed last_views baseline the readable echo is unknown, not
    // external input: the flight holds unchanged. The known-baseline
    // control adopts the echo as proved external input.
    let mut gapped = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut gapped);
    gapped
        .world
        .settlement
        .last_views
        .remove(&OutputId("out-a".to_owned()));
    seed_view_successor_4b2d(&mut gapped, "op-2", "ws-5", Vec::new());
    stage_view_pred_4b2d(&mut gapped, 1, Some("n1"), true, Vec::new());
    gapped.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        gapped.world.settlement.retained.len(),
        1,
        "absent baseline holds"
    );
    assert_eq!(
        gapped.world.workspace.views.get("out-a"),
        Some(&"ws-9".to_owned()),
        "no adoption without a known prior baseline"
    );

    let mut known = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut known);
    seed_view_successor_4b2d(&mut known, "op-2", "ws-5", Vec::new());
    stage_view_pred_4b2d(&mut known, 1, Some("n1"), true, Vec::new());
    known.tx(|tx| tx.settle_views_pre());
    assert!(
        known.world.settlement.retained.is_empty(),
        "known changed baseline settles as external"
    );
    assert_eq!(
        known.world.workspace.views.get("out-a"),
        Some(&"ws-1".to_owned()),
        "external echo adopted over the known baseline"
    );
}

#[test]
fn settle_views_pre_external_requires_physically_coherent_echo() {
    // A cached echo (current unknown) or a held native row is not proved
    // external input even with a known changed baseline: both hold.
    let mut cached = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut cached);
    seed_view_successor_4b2d(&mut cached, "op-2", "ws-5", Vec::new());
    stage_view_pred_4b2d(&mut cached, 1, Some("n1"), false, Vec::new());
    cached.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        cached.world.settlement.retained.len(),
        1,
        "cached echo holds"
    );
    assert_eq!(
        cached.world.workspace.views.get("out-a"),
        Some(&"ws-9".to_owned())
    );

    let mut held = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut held);
    seed_view_successor_4b2d(&mut held, "op-2", "ws-5", Vec::new());
    stage_view_pred_4b2d(&mut held, 1, Some("n1"), true, Vec::new());
    held.world.staged.held_attempts = vec![HeldAttemptRow {
        lane: AttemptLaneV4::View,
        ordinal: 0,
        identity: vec!["op-2".to_owned()],
        has_native_ref: false,
        diagnostic: Some(diag("out-a", RowDiagnosticLane::Attempt, Some("op-2"))),
        kind: RowDiagnosticKind::InvalidFact,
    }];
    held.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        held.world.settlement.retained.len(),
        1,
        "held native row holds"
    );
    assert_eq!(
        held.world.workspace.views.get("out-a"),
        Some(&"ws-9".to_owned())
    );
}

#[test]
fn retain_view_absorbs_published_predecessor_only() {
    use crate::world_report::TransferTargetV4;
    let published_target = |operation: &str| TransferTargetV4 {
        operation_id: operation.to_owned(),
        kind: TransferKind::View,
        target_output: OutputId("out-a".to_owned()),
        target_workspace: "ws-5".to_owned(),
        follow: false,
        held: false,
        command_seq: None,
        parent: None,
        detached_destination: None,
    };
    // Same-batch unpublished predecessor is not absorbed.
    let mut unpublished = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut unpublished);
    seed_view_transfer_4b2d(&mut unpublished, "op-1");
    {
        let mut tx = WorldTransaction::new(&unpublished.connection, &[], &mut unpublished.world);
        tx.retain_view_inner_with_destination(
            &OutputId("out-a".to_owned()),
            "ws-9",
            "op-2".to_owned(),
            Some(2),
            None,
        );
    }
    assert_eq!(unpublished.world.settlement.retained.len(), 1);
    assert!(
        view_pred_entries_4b2d(&unpublished).is_empty(),
        "unpublished same-batch predecessor is not absorbed"
    );
    // Published predecessor is absorbed into the per-output list;
    // cap 8 evicts the oldest unevidenced entry after the pinned
    // oldest, with no overflow latch.
    let mut engine = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut engine);
    seed_view_transfer_4b2d(&mut engine, "op-1");
    engine.world.settlement.retained[0].target.target_workspace = "ws-5".to_owned();
    engine.world.settlement.view_predecessors.insert(
        OutputId("out-a".to_owned()),
        (1..=8)
            .map(|index| view_pred_4b2d(&format!("p-{index}"), "ws-1", None))
            .collect(),
    );
    let prev_reply = vec![published_target("op-1")];
    {
        let mut tx = WorldTransaction::new(&engine.connection, &prev_reply, &mut engine.world);
        tx.retain_view_inner_with_destination(
            &OutputId("out-a".to_owned()),
            "ws-9",
            "op-2".to_owned(),
            Some(2),
            None,
        );
    }
    let flight = &engine.world.settlement.retained[0];
    assert_eq!(flight.target.operation_id, "op-2");
    let entries = view_pred_entries_4b2d(&engine);
    assert_eq!(entries.len(), 8, "predecessor cap holds at 8");
    assert!(
        entries.iter().any(|pred| pred.operation_id == "op-1"),
        "published predecessor absorbed"
    );
    assert!(
        entries.iter().any(|pred| pred.operation_id == "p-1"),
        "oldest predecessor preserved on eviction"
    );
    assert!(
        !entries.iter().any(|pred| pred.operation_id == "p-2"),
        "oldest unevidenced entry after index 0 evicted first"
    );
}

#[test]
fn proved_external_reconciles_logical_but_confirmation_does_not() {
    // Observed history 9 -> 1 underlies executed logical steps 1 -> 9 -> 5:
    // Previous must keep answering the observed predecessor (ws-9) until a
    // proved external echo replaces it. Confirmation records observed
    // history only and never rewrites the logical pair.
    let seed_history = |engine: &mut WorldEngine| {
        let ring = vec!["ws-9".to_owned(), "ws-1".to_owned(), "ws-5".to_owned()];
        engine
            .world
            .workspace
            .history
            .observe("out-a", "ws-9", &ring);
        engine
            .world
            .workspace
            .history
            .observe("out-a", "ws-1", &ring);
        engine
            .world
            .workspace
            .history
            .record_logical_change("out-a", "ws-1", "ws-9", &ring);
        engine
            .world
            .workspace
            .history
            .record_logical_change("out-a", "ws-9", "ws-5", &ring);
    };
    let mut external = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut external);
    seed_history(&mut external);
    external
        .world
        .settlement
        .last_views
        .insert(OutputId("out-a".to_owned()), native_ref_4b2d("n1"));
    seed_view_successor_4b2d(&mut external, "op-2", "ws-5", Vec::new());
    stage_view_pred_4b2d(&mut external, 1, Some("n9"), true, Vec::new());
    external.tx(|tx| tx.settle_views_pre());
    assert!(external.world.settlement.retained.is_empty());
    assert_eq!(
        external.world.workspace.history.logical_previous("out-a"),
        Some("ws-1".to_owned()),
        "proved external input reconciles logical previous from observed"
    );

    let mut confirmed = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut confirmed);
    seed_history(&mut confirmed);
    confirmed
        .world
        .settlement
        .last_views
        .insert(OutputId("out-a".to_owned()), native_ref_4b2d("n1"));
    seed_view_successor_4b2d(&mut confirmed, "op-2", "ws-5", Vec::new());
    stage_view_pred_4b2d(&mut confirmed, 1, Some("n5"), true, Vec::new());
    confirmed.tx(|tx| tx.settle_views_pre());
    assert!(confirmed.world.settlement.retained.is_empty());
    assert_eq!(
        confirmed.world.workspace.history.logical_previous("out-a"),
        Some("ws-9".to_owned()),
        "confirmation leaves the executed logical pair untouched"
    );
}

#[test]
fn migrate_target_absent_baseline_holds_parent() {
    // Migration target-side external exit requires a known prior target
    // baseline: with no last_views entry the parent holds instead of
    // settling as external input. The known-baseline control settles.
    let stage_two_output = |engine: &mut WorldEngine| {
        let native = vec![
            NativeObservation {
                output: OutputId("out-a".to_owned()),
                native_order: vec!["n9".to_owned(), "n1".to_owned()],
                current_native: Some("n9".to_owned()),
                occupancy: vec![
                    NativeOccupancy {
                        native: "n9".to_owned(),
                        count: None,
                    },
                    NativeOccupancy {
                        native: "n1".to_owned(),
                        count: None,
                    },
                ],
                current_known: true,
                detached_current: None,
            },
            NativeObservation {
                output: OutputId("out-b".to_owned()),
                native_order: vec!["n8".to_owned(), "n1".to_owned()],
                current_native: Some("n8".to_owned()),
                occupancy: vec![
                    NativeOccupancy {
                        native: "n8".to_owned(),
                        count: None,
                    },
                    NativeOccupancy {
                        native: "n1".to_owned(),
                        count: None,
                    },
                ],
                current_known: true,
                detached_current: None,
            },
        ];
        let homed = WindowFact {
            native_workspace: crate::world_report::NativeWorkspaceFact::Value("n1".to_owned()),
            ..fact("win-a", "out-b", 800)
        };
        let mut report = report_v4_simple(
            1,
            vec![screen("out-a", 0), screen("out-b", 800)],
            Vec::new(),
            vec![homed],
            Vec::new(),
            Vec::new(),
        );
        report.focused_global = "win-a".to_owned();
        report.foreground_known = true;
        report.inventory_complete = true;
        report.native = native;
        stage_v4_ingested(engine, &report);
        // build_staged derivations seeded directly: per-output echoes
        // and the member's target homing (staging resets homing).
        engine
            .world
            .staged
            .echoes
            .insert("out-a".to_owned(), "ws-9".to_owned());
        engine
            .world
            .staged
            .echoes
            .insert("out-b".to_owned(), "ws-8".to_owned());
        home_migration_4b2d(engine, "out-b", "ws-1");
        report
    };
    let seed_maps = |engine: &mut WorldEngine| {
        for (output, native, logical) in [
            ("out-a", "n1", "ws-1"),
            ("out-a", "n9", "ws-9"),
            ("out-b", "n1", "ws-1"),
            ("out-b", "n8", "ws-8"),
        ] {
            engine
                .world
                .settlement
                .native_map
                .insert((output.to_owned(), native.to_owned()), logical.to_owned());
        }
    };
    let mut gapped = settle_engine_4b2d_host();
    seed_migration_4b2d(&mut gapped, "op-m");
    seed_maps(&mut gapped);
    home_migration_4b2d(&mut gapped, "out-b", "ws-1");
    let report = stage_two_output(&mut gapped);
    gapped.tx(|tx| tx.settle_rest(None, &test_issue(&report), false));
    assert!(
        gapped
            .world
            .settlement
            .retained
            .iter()
            .any(|retained| retained.target.operation_id == "op-m"),
        "absent target baseline holds the migration parent"
    );

    let mut known = settle_engine_4b2d_host();
    seed_migration_4b2d(&mut known, "op-m");
    seed_maps(&mut known);
    known
        .world
        .settlement
        .last_views
        .insert(OutputId("out-b".to_owned()), native_ref_4b2d("n1"));
    home_migration_4b2d(&mut known, "out-b", "ws-1");
    let report = stage_two_output(&mut known);
    known.tx(|tx| tx.settle_rest(None, &test_issue(&report), false));
    assert!(
        !known
            .world
            .settlement
            .retained
            .iter()
            .any(|retained| retained.target.operation_id == "op-m"),
        "known changed target baseline settles externally"
    );
}

fn stage_view_pred_detached_4b2d(engine: &mut WorldEngine, seq: u64, surface: &str) {
    let native = vec![NativeObservation {
        output: OutputId("out-a".to_owned()),
        native_order: vec!["n9".to_owned(), "n1".to_owned(), "n5".to_owned()],
        current_native: None,
        occupancy: vec![
            NativeOccupancy {
                native: "n9".to_owned(),
                count: None,
            },
            NativeOccupancy {
                native: "n1".to_owned(),
                count: None,
            },
            NativeOccupancy {
                native: "n5".to_owned(),
                count: None,
            },
        ],
        current_known: true,
        detached_current: Some(crate::world_report::DetachedRef {
            output: OutputId("out-a".to_owned()),
            surface: crate::ids::DetachedSurfaceId::parse(surface).expect("surface id"),
        }),
    }];
    let detached_fact = WindowFact {
        native_workspace: crate::world_report::NativeWorkspaceFact::Null,
        detached_surface: Some(crate::world_report::DetachedRef {
            output: OutputId("out-a".to_owned()),
            surface: crate::ids::DetachedSurfaceId::parse(surface).expect("surface id"),
        }),
        ..fact("win-a", "out-a", 0)
    };
    let mut report = report_v4_simple(
        seq,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![detached_fact],
        Vec::new(),
        Vec::new(),
    );
    report.focused_global = "win-a".to_owned();
    report.foreground_known = true;
    report.inventory_complete = true;
    report.native = native;
    stage_v4_ingested(engine, &report);
}

#[test]
fn view_predecessor_threw_fences_third_location_echo() {
    // A threw predecessor can explain a third current it never named
    // (partial swipe): baseline change alone must neither adopt the
    // echo as external input nor grant newer writes, in either the
    // ordinary or the detached-departure lane.
    let threw = || {
        view_pred_4b2d(
            "op-1",
            "ws-5",
            Some(view_pred_attempt_4b2d(
                "op-1",
                "ws-5",
                FrameSetter::Threw,
                Some("n1"),
                None,
            )),
        )
    };
    let mut ordinary = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut ordinary);
    seed_view_successor_4b2d(&mut ordinary, "op-2", "ws-9", vec![threw()]);
    stage_view_pred_4b2d(&mut ordinary, 1, Some("n1"), true, Vec::new());
    ordinary.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        ordinary.world.settlement.retained.len(),
        1,
        "third location holds"
    );
    let flight = view_pred_flight_4b2d(&ordinary);
    assert!(
        !flight.target.held,
        "unexplained positive evidence fences settlement only, never held"
    );
    assert_eq!(view_pred_entries_4b2d(&ordinary).len(), 1);
    assert_eq!(
        ordinary.world.workspace.views.get("out-a"),
        Some(&"ws-9".to_owned()),
        "baseline change alone never adopts as external"
    );

    let mut detached = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut detached);
    seed_view_successor_4b2d(&mut detached, "op-2", "ws-9", vec![threw()]);
    detached.world.settlement.retained[0].detached_destination =
        Some(crate::world_report::DetachedDestination {
            surface: crate::world_report::DetachedRef {
                output: OutputId("out-a".to_owned()),
                surface: crate::ids::DetachedSurfaceId::parse("surf-2").expect("surface id"),
            },
            member: WindowId("win-a".to_owned()),
        });
    seed_selection_binding(&mut detached, "op-2", false, &["out-a"]);
    detached
        .world
        .settlement
        .retained_selection
        .get_mut(&OutputId("out-a".to_owned()))
        .expect("binding")
        .view_targets
        .get_mut(&OutputId("out-a".to_owned()))
        .expect("target")
        .preimage = Some(native_ref_4b2d("n9"));
    stage_view_pred_4b2d(&mut detached, 1, Some("n1"), true, Vec::new());
    detached.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        detached.world.settlement.retained.len(),
        1,
        "departure fenced"
    );
    assert!(!view_pred_flight_4b2d(&detached).target.held);
    assert_eq!(
        detached.world.workspace.views.get("out-a"),
        Some(&"ws-9".to_owned()),
        "departure echo not adopted while predecessor unexplained"
    );
    assert!(
        detached
            .world
            .settlement
            .retained_selection
            .contains_key(&OutputId("out-a".to_owned())),
        "binding target survives the fenced departure"
    );
}

#[test]
fn view_predecessor_coherent_detached_current_is_not_a_gap() {
    // A coherent typed detached current is known, not a read gap: it
    // never holds the flight, whether an unevidenced predecessor names
    // that surface or not (unevidenced entries never fence).
    let detached_host = || {
        WorldEngine::new_test_bound_with_capabilities(
            "gen-1",
            "adapter-1",
            HostCapabilities {
                host_owned: true,
                native_sticky: true,
                maximize: true,
                fullscreen: true,
                detached_fullscreen_view: true,
                ..HostCapabilities::default()
            },
        )
        .expect("generation")
    };
    let mut unrelated = detached_host();
    seed_view_pred_world_4b2d(&mut unrelated);
    seed_view_successor_4b2d(
        &mut unrelated,
        "op-2",
        "ws-5",
        vec![view_pred_4b2d("op-1", "ws-1", None)],
    );
    stage_view_pred_detached_4b2d(&mut unrelated, 1, "surf-x");
    unrelated.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        unrelated.world.settlement.retained.len(),
        1,
        "detached current holds"
    );
    assert!(
        !view_pred_flight_4b2d(&unrelated).target.held,
        "known detached current with an unrelated unevidenced predecessor never holds"
    );

    let mut matched = detached_host();
    seed_view_pred_world_4b2d(&mut matched);
    let mut predecessor = view_pred_4b2d("op-1", "ws-1", None);
    predecessor.detached_destination = Some(crate::world_report::DetachedDestination {
        surface: crate::world_report::DetachedRef {
            output: OutputId("out-a".to_owned()),
            surface: crate::ids::DetachedSurfaceId::parse("surf-x").expect("surface id"),
        },
        member: WindowId("win-a".to_owned()),
    });
    seed_view_successor_4b2d(&mut matched, "op-2", "ws-5", vec![predecessor]);
    stage_view_pred_detached_4b2d(&mut matched, 1, "surf-x");
    matched.tx(|tx| tx.settle_views_pre());
    assert_eq!(matched.world.settlement.retained.len(), 1);
    assert!(
        !view_pred_flight_4b2d(&matched).target.held,
        "unevidenced predecessor naming the detached surface never holds"
    );
}

#[test]
fn view_predecessor_proven_then_abandoned_latest_post_overrides_threw() {
    // The survivor's own accepted post proves its target was reached;
    // that latest proof is newer than predecessor history, so even an
    // unresolved Threw predecessor naming the echo destination cannot
    // fence proven-then-abandoned adoption. The unevidenced control
    // adopts the same way.
    let survivor = || {
        view_pred_attempt_4b2d(
            "op-2",
            "ws-9",
            FrameSetter::Accepted,
            Some("n1"),
            Some("n9"),
        )
    };
    let ring = vec!["ws-9".to_owned(), "ws-1".to_owned(), "ws-5".to_owned()];
    let mut fenced = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut fenced);
    seed_view_successor_4b2d(
        &mut fenced,
        "op-2",
        "ws-9",
        vec![view_pred_4b2d(
            "op-1",
            "ws-5",
            Some(view_pred_attempt_4b2d(
                "op-1",
                "ws-5",
                FrameSetter::Threw,
                Some("n1"),
                None,
            )),
        )],
    );
    fenced
        .world
        .workspace
        .history
        .record_logical_change("out-a", "ws-1", "ws-9", &ring);
    stage_view_pred_4b2d(&mut fenced, 1, Some("n5"), true, vec![survivor()]);
    fenced.tx(|tx| tx.settle_views_pre());
    assert!(
        fenced.world.settlement.retained.is_empty(),
        "latest accepted post proof is newer than predecessor history"
    );
    assert_eq!(
        fenced.world.workspace.views.get("out-a"),
        Some(&"ws-5".to_owned()),
        "proven-then-abandoned adopts the echo despite the Threw predecessor"
    );
    assert_eq!(
        fenced.world.workspace.history.logical_previous("out-a"),
        None,
        "proved external adoption reconciles the logical toggle from observed history"
    );
    assert!(
        view_pred_entries_4b2d(&fenced).is_empty(),
        "external supersession clears the output list"
    );

    let mut control = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut control);
    seed_view_successor_4b2d(
        &mut control,
        "op-2",
        "ws-9",
        vec![view_pred_4b2d("op-1", "ws-5", None)],
    );
    control
        .world
        .workspace
        .history
        .record_logical_change("out-a", "ws-1", "ws-9", &ring);
    stage_view_pred_4b2d(&mut control, 1, Some("n5"), true, vec![survivor()]);
    control.tx(|tx| tx.settle_views_pre());
    assert!(
        control.world.settlement.retained.is_empty(),
        "unevidenced predecessor never fences proven-then-abandoned"
    );
    assert_eq!(
        control.world.workspace.views.get("out-a"),
        Some(&"ws-5".to_owned()),
        "unevidenced proven abandonment adopts the echo"
    );
}

#[test]
fn view_predecessor_third_location_fenced_on_post_match() {
    // Survivor's proved post lands at a third location naming an
    // ambiguous predecessor's destination: ownership is unresolved, so
    // the flight holds instead of retiring as external input. The
    // publication-only control retires normally.
    let survivor = || {
        let mut attempt = view_pred_attempt_4b2d(
            "op-2",
            "ws-9",
            FrameSetter::Accepted,
            Some("n1"),
            Some("n5"),
        );
        attempt.baseline = Some(native_ref_4b2d("n1"));
        attempt
    };
    let mut fenced = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut fenced);
    seed_view_successor_4b2d(
        &mut fenced,
        "op-2",
        "ws-9",
        vec![view_pred_4b2d(
            "op-1",
            "ws-5",
            Some(view_pred_attempt_4b2d(
                "op-1",
                "ws-5",
                FrameSetter::Threw,
                Some("n1"),
                None,
            )),
        )],
    );
    stage_view_pred_4b2d(&mut fenced, 1, Some("n1"), true, vec![survivor()]);
    fenced.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        fenced.world.settlement.retained.len(),
        1,
        "pred-matched post holds"
    );
    assert!(
        view_pred_flight_4b2d(&fenced).target.held,
        "a latest View with its own ambiguous call cannot replay"
    );

    let mut control = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut control);
    seed_view_successor_4b2d(
        &mut control,
        "op-2",
        "ws-9",
        vec![view_pred_4b2d("op-1", "ws-5", None)],
    );
    stage_view_pred_4b2d(&mut control, 1, Some("n1"), true, vec![survivor()]);
    control.tx(|tx| tx.settle_views_pre());
    assert!(
        control.world.settlement.retained.is_empty(),
        "published-only predecessor never fences third-location retirement"
    );
}

#[test]
fn shared_ordinary_external_reconciles_canonical_same_report() {
    // Shared mode (host-owned, non-roster): one coherent all-output
    // external proof adopts canonically and reconciles the shared
    // logical pair in the same report — sibling views move together
    // and the shared observed pair rotates at most once.
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("shared".to_owned()),
        )],
    )
    .expect("generation");
    seed_view_transfer_4b2d(&mut engine, "op-2");
    engine.world.settlement.retained[0].target.target_workspace = "ws-5".to_owned();
    engine.world.settlement.retained[0].migration_parent_op = None;
    let ring = vec!["ws-9".to_owned(), "ws-1".to_owned(), "ws-5".to_owned()];
    for output in ["out-a", "out-b"] {
        engine
            .world
            .workspace
            .mapping
            .insert(output.to_owned(), ring.clone());
        engine
            .world
            .workspace
            .views
            .insert(output.to_owned(), "ws-5".to_owned());
        engine
            .world
            .settlement
            .last_views
            .insert(OutputId(output.to_owned()), native_ref_4b2d("n9"));
        for (native, logical) in [("n9", "ws-9"), ("n1", "ws-1"), ("n5", "ws-5")] {
            engine
                .world
                .settlement
                .native_map
                .insert((output.to_owned(), native.to_owned()), logical.to_owned());
        }
    }
    engine.world.workspace.history.observe_shared(&ring, "ws-9");
    engine.world.workspace.history.observe_shared(&ring, "ws-1");
    engine
        .world
        .workspace
        .history
        .record_shared_logical_change("ws-1", "ws-5", &ring);
    let native_row = |output: &str| NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: vec!["n9".to_owned(), "n1".to_owned(), "n5".to_owned()],
        current_native: Some("n1".to_owned()),
        occupancy: vec![
            NativeOccupancy {
                native: "n9".to_owned(),
                count: None,
            },
            NativeOccupancy {
                native: "n1".to_owned(),
                count: None,
            },
            NativeOccupancy {
                native: "n5".to_owned(),
                count: None,
            },
        ],
        current_known: true,
        detached_current: None,
    };
    let mut report = report_v4_simple(
        1,
        vec![screen("out-a", 0), screen("out-b", 800)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        Vec::new(),
    );
    report.focused_global = "win-a".to_owned();
    report.foreground_known = true;
    report.inventory_complete = true;
    report.native = vec![native_row("out-a"), native_row("out-b")];
    stage_v4_ingested(&mut engine, &report);
    engine.tx(|tx| tx.settle_views_pre());
    assert!(
        engine.world.settlement.retained.is_empty(),
        "external settles"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-b"),
        Some(&"ws-1".to_owned()),
        "canonical adoption moves sibling views in the same report"
    );
    assert_eq!(
        engine.world.workspace.history.shared_logical_previous(),
        Some("ws-9".to_owned()),
        "shared logical previous reconciled from the shared observed pair"
    );
    assert_eq!(
        engine.world.workspace.history.shared_previous(),
        Some("ws-9".to_owned()),
        "shared observed pair never rotates per sibling"
    );
}

#[test]
fn view_predecessor_proof_retires_only_through_its_fifo_position() {
    let build = |threw_last: bool| {
        let mut engine = settle_engine_4b2d_host();
        seed_view_pred_world_4b2d(&mut engine);
        let accepted = view_pred_4b2d(
            "op-accepted",
            "ws-5",
            Some(view_pred_attempt_4b2d(
                "op-accepted",
                "ws-5",
                FrameSetter::Accepted,
                Some("n1"),
                Some("n5"),
            )),
        );
        let threw = view_pred_4b2d(
            "op-threw",
            "ws-1",
            Some(view_pred_attempt_4b2d(
                "op-threw",
                "ws-1",
                FrameSetter::Threw,
                None,
                None,
            )),
        );
        let predecessors = if threw_last {
            vec![accepted, threw]
        } else {
            vec![threw, accepted]
        };
        seed_view_successor_4b2d(&mut engine, "op-latest", "ws-5", predecessors);
        engine
            .world
            .workspace
            .views
            .insert("out-a".to_owned(), "ws-5".to_owned());
        stage_view_pred_4b2d(&mut engine, 1, Some("n5"), true, Vec::new());
        engine.tx(|tx| tx.settle_views_pre());
        engine
    };

    let mut fenced = build(true);
    let entries = view_pred_entries_4b2d(&fenced);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].operation_id, "op-threw");
    assert_eq!(
        view_pred_flight_4b2d(&fenced).target.operation_id,
        "op-latest",
        "later unresolved call blocks bare exact-current settlement"
    );
    stage_view_pred_4b2d(&mut fenced, 2, Some("n1"), true, Vec::new());
    fenced.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        fenced.world.workspace.views["out-a"], "ws-5",
        "later unresolved call also blocks external adoption"
    );

    let cleared = build(false);
    assert!(view_pred_entries_4b2d(&cleared).is_empty());
    assert!(
        cleared.world.settlement.retained.is_empty(),
        "latest predecessor proof retires both entries and permits exact-current settlement"
    );
}

#[test]
fn view_predecessor_eviction_preserves_evidenced_oldest() {
    use crate::world_report::TransferTargetV4;
    let mut engine = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut engine);
    seed_view_transfer_4b2d(&mut engine, "op-1");
    engine.world.settlement.retained[0].target.target_workspace = "ws-5".to_owned();
    let mut predecessors = vec![view_pred_4b2d(
        "p-1",
        "ws-5",
        Some(view_pred_attempt_4b2d(
            "p-1",
            "ws-5",
            FrameSetter::Threw,
            Some("n1"),
            None,
        )),
    )];
    predecessors.extend((2..=8).map(|index| view_pred_4b2d(&format!("p-{index}"), "ws-1", None)));
    engine
        .world
        .settlement
        .view_predecessors
        .insert(OutputId("out-a".to_owned()), predecessors);
    let prev_reply = vec![TransferTargetV4 {
        operation_id: "op-1".to_owned(),
        kind: TransferKind::View,
        target_output: OutputId("out-a".to_owned()),
        target_workspace: "ws-5".to_owned(),
        follow: false,
        held: false,
        command_seq: None,
        parent: None,
        detached_destination: None,
    }];
    {
        let mut tx = WorldTransaction::new(&engine.connection, &prev_reply, &mut engine.world);
        tx.retain_view_inner_with_destination(
            &OutputId("out-a".to_owned()),
            "ws-9",
            "op-2".to_owned(),
            Some(2),
            None,
        );
    }
    let entries = view_pred_entries_4b2d(&engine);
    assert_eq!(entries.len(), 8);
    assert_eq!(
        entries[0].operation_id, "p-1",
        "oldest (evidenced) predecessor preserved at index 0"
    );
    assert!(
        entries[0].attempt.is_some(),
        "preserved oldest keeps its evidence"
    );
    assert!(
        !entries.iter().any(|pred| pred.operation_id == "p-2"),
        "first unevidenced entry after index 0 evicted"
    );
}

#[test]
fn view_predecessor_successor_after_terminal_ambiguity_unheld() {
    // Reference outcome 2: 1->5 ends unverified (Threw), press 2 issues
    // from a fresh read — the successor is never held by the ambiguous
    // predecessor, and 1->5 is never replayed (no fabricated attempt).
    // Corner (b): successor target already matching current behind the
    // predecessor stays pending but unheld.
    let threw = || {
        view_pred_4b2d(
            "op-1",
            "ws-5",
            Some(view_pred_attempt_4b2d(
                "op-1",
                "ws-5",
                FrameSetter::Threw,
                Some("n1"),
                None,
            )),
        )
    };
    let mut successor = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut successor);
    successor
        .world
        .settlement
        .last_views
        .insert(OutputId("out-a".to_owned()), native_ref_4b2d("n1"));
    seed_view_successor_4b2d(&mut successor, "op-2", "ws-5", vec![threw()]);
    stage_view_pred_4b2d(&mut successor, 1, Some("n1"), true, Vec::new());
    successor.tx(|tx| tx.settle_views_pre());
    let flight = view_pred_flight_4b2d(&successor);
    assert_eq!(flight.target.operation_id, "op-2");
    assert!(!flight.target.held, "successor issuable from a fresh read");
    assert!(
        flight.pending_view.is_none(),
        "1->5 never replayed/fabricated"
    );
    assert_eq!(
        view_pred_entries_4b2d(&successor).len(),
        1,
        "ambiguity retained as fence only"
    );

    let mut exact = settle_engine_4b2d_host();
    seed_view_pred_world_4b2d(&mut exact);
    exact
        .world
        .settlement
        .last_views
        .insert(OutputId("out-a".to_owned()), native_ref_4b2d("n1"));
    seed_view_successor_4b2d(&mut exact, "op-2", "ws-1", vec![threw()]);
    stage_view_pred_4b2d(&mut exact, 1, Some("n1"), true, Vec::new());
    exact.tx(|tx| tx.settle_views_pre());
    assert_eq!(
        exact.world.settlement.retained.len(),
        1,
        "exact echo stays pending"
    );
    assert!(
        !view_pred_flight_4b2d(&exact).target.held,
        "pending exact echo behind a busy actuator is unheld"
    );
    assert!(view_pred_flight_4b2d(&exact).pending_view.is_none());
}

#[test]
fn view_predecessor_thirteen_press_pressure_both_arrivals() {
    // Reference outcome 1: issue 1->5, 12 further distinct presses
    // ending on 4 (13 ops, capped predecessor pressure at 8 with the
    // oldest pinned, latest never held). Variant A: proved arrival
    // at 5 clears the whole output list, latest target 4 stays
    // pending unheld for exactly one post 5->4 at the publish seam.
    // Variant B: that post lands current already 4 — exact echo
    // settles with no further post.
    use crate::world_report::TransferTargetV4;
    let build = |first: &str, latest: &str| {
        let mut engine = settle_engine_4b2d_host();
        let ring: Vec<String> = (1..=5).map(|index| format!("ws-{index}")).collect();
        engine
            .world
            .workspace
            .mapping
            .insert("out-a".to_owned(), ring);
        engine
            .world
            .workspace
            .views
            .insert("out-a".to_owned(), "ws-1".to_owned());
        for index in 1..=5 {
            engine.world.settlement.native_map.insert(
                ("out-a".to_owned(), format!("n{index}")),
                format!("ws-{index}"),
            );
        }
        engine
            .world
            .settlement
            .last_views
            .insert(OutputId("out-a".to_owned()), native_ref_4b2d("n1"));
        seed_view_transfer_4b2d(&mut engine, "op-1");
        engine.world.settlement.retained[0].target.target_workspace = first.to_owned();
        let presses: [(&str, &str); 12] = [
            ("op-2", "ws-2"),
            ("op-3", "ws-3"),
            ("op-4", "ws-4"),
            ("op-5", "ws-5"),
            ("op-6", "ws-2"),
            ("op-7", "ws-3"),
            ("op-8", "ws-4"),
            ("op-9", "ws-5"),
            ("op-10", "ws-2"),
            ("op-11", "ws-3"),
            ("op-12", "ws-5"),
            ("op-13", latest),
        ];
        let (mut prev_op, mut prev_ws) = ("op-1", first);
        for (index, (operation, workspace)) in presses.iter().enumerate() {
            let prev_reply = vec![TransferTargetV4 {
                operation_id: prev_op.to_owned(),
                kind: TransferKind::View,
                target_output: OutputId("out-a".to_owned()),
                target_workspace: prev_ws.to_owned(),
                follow: false,
                held: false,
                command_seq: None,
                parent: None,
                detached_destination: None,
            }];
            {
                let mut tx =
                    WorldTransaction::new(&engine.connection, &prev_reply, &mut engine.world);
                tx.retain_view_inner_with_destination(
                    &OutputId("out-a".to_owned()),
                    workspace,
                    (*operation).to_owned(),
                    Some((index + 2) as u64),
                    None,
                );
            }
            prev_op = operation;
            prev_ws = workspace;
        }
        engine
    };
    let stage_press =
        |engine: &mut WorldEngine, seq: u64, current: &str, attempts: Vec<ViewAttempt>| {
            let native_order: Vec<String> = (1..=5).map(|index| format!("n{index}")).collect();
            let native = vec![NativeObservation {
                output: OutputId("out-a".to_owned()),
                occupancy: native_order
                    .iter()
                    .map(|native| NativeOccupancy {
                        native: native.clone(),
                        count: None,
                    })
                    .collect(),
                native_order,
                current_native: Some(current.to_owned()),
                current_known: true,
                detached_current: None,
            }];
            let mut report = report_v4_simple(
                seq,
                vec![screen("out-a", 0)],
                Vec::new(),
                vec![fact("win-a", "out-a", 0)],
                Vec::new(),
                Vec::new(),
            );
            report.focused_global = "win-a".to_owned();
            report.foreground_known = true;
            report.inventory_complete = true;
            report.view_attempts = attempts;
            report.native = native;
            stage_v4_ingested(engine, &report);
        };
    let arrival = view_pred_attempt_4b2d(
        "op-1",
        "ws-5",
        FrameSetter::Accepted,
        Some("n1"),
        Some("n5"),
    );

    let mut variant_a = build("ws-5", "ws-4");
    {
        let flight = &variant_a.world.settlement.retained[0];
        assert_eq!(flight.target.operation_id, "op-13");
        assert_eq!(flight.target.target_workspace, "ws-4");
        let entries = view_pred_entries_4b2d(&variant_a);
        assert_eq!(entries.len(), 8, "cap holds at 8");
        assert_eq!(
            entries[0].operation_id, "op-1",
            "oldest in-flight predecessor preserved"
        );
        assert!(!flight.target.held, "latest never held under pressure");
    }
    stage_press(&mut variant_a, 1, "n5", vec![arrival]);
    variant_a.tx(|tx| tx.settle_views_pre());
    let flight = view_pred_flight_4b2d(&variant_a);
    assert_eq!(
        flight.target.operation_id, "op-13",
        "latest survives arrival proof"
    );
    assert_eq!(
        view_pred_entries_4b2d(&variant_a).len(),
        7,
        "arrival at 5 retires the oldest call, retaining later publications"
    );
    assert!(!flight.target.held, "only the latest 5->4 remains issuable");
    let latest_arrival = view_pred_attempt_4b2d(
        "op-13",
        "ws-4",
        FrameSetter::Accepted,
        Some("n5"),
        Some("n4"),
    );
    stage_press(&mut variant_a, 2, "n4", vec![latest_arrival]);
    variant_a.tx(|tx| tx.settle_views_pre());
    assert!(variant_a.world.settlement.retained.is_empty());
    assert!(view_pred_entries_4b2d(&variant_a).is_empty());

    let mut variant_b = build("ws-4", "ws-4");
    let arrival_at_latest = view_pred_attempt_4b2d(
        "op-1",
        "ws-4",
        FrameSetter::Accepted,
        Some("n1"),
        Some("n4"),
    );
    stage_press(&mut variant_b, 1, "n4", vec![arrival_at_latest]);
    variant_b.tx(|tx| tx.settle_views_pre());
    assert!(
        variant_b.world.settlement.retained.is_empty(),
        "arrival already 4: exact echo settles, no further post"
    );

    // A return to the starting Desktop settles on its bare echo even
    // when many older operations were published and never issued.
    let mut exact_return = build("ws-5", "ws-1");
    stage_press(&mut exact_return, 1, "n1", Vec::new());
    exact_return.tx(|tx| tx.settle_views_pre());
    assert!(
        exact_return.world.settlement.retained.is_empty(),
        "exact return settles with no overflow latch fencing it"
    );
    assert_eq!(
        exact_return.world.workspace.views.get("out-a"),
        Some(&"ws-1".to_owned())
    );
    assert!(view_pred_entries_4b2d(&exact_return).is_empty());
}

#[test]
fn settle_clear_focus_view_home_read_staged_not_passed_report() {
    use crate::world_report::OperationOutcome;
    let refused = || clear_4b2d(1, "win-a", FrameSetter::Refused, Some(true), Some(true));
    // Staged focus divergence abandons even though the passed report
    // names the bound subject: the staged gate fires before refusal.
    let mut engine = settle_engine_4b2d();
    stage_attempts_4b2d(
        &mut engine,
        1,
        vec![screen("out-a", 0)],
        vec![max_fact_4b2d("win-a")],
        "win-b",
        true,
        false,
        Vec::new(),
        vec![refused()],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    seed_join_4b2d(&mut engine, "win-a", "ws-1");
    seed_clear_4b2d(&mut engine, "op-1");
    let mut proving_focus = passed_report_v4_4b2d(90);
    proving_focus.focused_global = "win-a".to_owned();
    proving_focus.foreground_known = true;
    engine.tx(|tx| {
        tx.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::Clears {
            current_command: proving_focus.command.as_ref(),
            issue: &test_issue(&proving_focus),
            consumed: false,
        })
    });
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .values()
            .any(|b| b.clear_meta().is_some()),
        "staged focus divergence retires"
    );
    assert!(
        engine
            .world
            .settlement
            .operation_settled
            .values()
            .any(|event| event.operation_id == "op-1"
                && event.outcome == OperationOutcome::ClearAbandonedFocusChanged),
        "divergence abandons at the staged focus gate, got {:?}",
        engine.world.settlement.operation_settled
    );
    // Staged view divergence abandons with the retained view intact:
    // the passed report carries no view authority for clears. The v4
    // wire has no explicit views lane, so there the divergent retained
    // view itself governs through the same effective-view fallback.
    let mut viewed = settle_engine_4b2d();
    stage_attempts_4b2d(
        &mut viewed,
        1,
        vec![screen("out-a", 0)],
        vec![max_fact_4b2d("win-a")],
        "win-a",
        true,
        false,
        Vec::new(),
        vec![refused()],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    seed_join_4b2d(&mut viewed, "win-a", "ws-1");
    viewed
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-9".to_owned());
    seed_clear_4b2d(&mut viewed, "op-1");
    viewed.tx(|tx| {
        tx.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::Clears {
            current_command: passed_report_v4_4b2d(90).command.as_ref(),
            issue: &test_issue(&passed_report_v4_4b2d(90)),
            consumed: false,
        })
    });
    assert!(
        !viewed
            .world
            .settlement
            .retained_states
            .values()
            .any(|b| b.clear_meta().is_some()),
        "staged view divergence retires"
    );
    assert!(
        viewed
            .world
            .settlement
            .operation_settled
            .values()
            .any(|event| event.operation_id == "op-1"
                && event.outcome == OperationOutcome::ClearAbandonedViewChanged),
        "divergence abandons at the staged view gate, got {:?}",
        viewed.world.settlement.operation_settled
    );
    // Staged home divergence abandons before the view gate.
    let mut homed = settle_engine_4b2d();
    stage_attempts_4b2d(
        &mut homed,
        1,
        vec![screen("out-a", 0)],
        vec![max_fact_4b2d("win-a")],
        "win-a",
        true,
        false,
        Vec::new(),
        vec![refused()],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    seed_join_4b2d(&mut homed, "win-a", "ws-9");
    seed_clear_4b2d(&mut homed, "op-1");
    homed.tx(|tx| {
        tx.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::Clears {
            current_command: passed_report_v4_4b2d(90).command.as_ref(),
            issue: &test_issue(&passed_report_v4_4b2d(90)),
            consumed: false,
        })
    });
    assert!(
        !homed
            .world
            .settlement
            .retained_states
            .values()
            .any(|b| b.clear_meta().is_some()),
        "staged home divergence retires"
    );
    assert!(
        homed
            .world
            .settlement
            .operation_settled
            .values()
            .any(|event| event.operation_id == "op-1"
                && event.outcome == OperationOutcome::ClearAbandonedHomingChanged),
        "divergence abandons at the staged home gate, got {:?}",
        homed.world.settlement.operation_settled
    );
}

#[test]
fn settle_clear_float_continuation_uses_staged_geometry() {
    use crate::world_report::OperationOutcome;
    // The float continuation derives its half from the staged work
    // area: the passed report below names a contradictory one.
    let mut engine = settle_engine_4b2d();
    stage_attempts_4b2d(
        &mut engine,
        1,
        vec![screen("out-a", 0)],
        vec![fact("win-a", "out-a", 0)],
        "win-a",
        true,
        false,
        Vec::new(),
        vec![clear_4b2d(
            1,
            "win-a",
            FrameSetter::Accepted,
            Some(true),
            Some(false),
        )],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    seed_join_4b2d(&mut engine, "win-a", "ws-1");
    seed_float_clear_4b2d(&mut engine, "op-1");
    let mut crossed = passed_report_v4_4b2d(90);
    let mut crossed_screen = screen("out-a", 0);
    crossed_screen.work_area = Some(rect(0, 0, 400, 300));
    crossed.screens = vec![crossed_screen];
    engine.tx(|tx| {
        tx.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::Clears {
            current_command: crossed.command.as_ref(),
            issue: &test_issue(&crossed),
            consumed: false,
        })
    });
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .values()
            .any(|b| b.clear_meta().is_some()),
        "proven clear continues"
    );
    assert!(
        engine
            .world
            .settlement
            .operation_settled
            .values()
            .any(|event| event.operation_id == "op-1"
                && event.outcome == OperationOutcome::ClearContinuedFloat),
        "continuation rides the original op, got {:?}",
        engine.world.settlement.operation_settled
    );
    assert_eq!(
        engine.world.settlement.retained_floats.len(),
        1,
        "continuation retains one float"
    );
    assert_eq!(
        engine.world.settlement.retained_floats[0].target,
        rect(404, 8, 388, 544),
        "staged work area decides the half, not the passed report"
    );
}

#[test]
fn settle_float_receipt_before_gap_with_empty_lane_recovery() {
    use crate::world_report::OperationOutcome;
    let target = rect(404, 8, 388, 544);
    let source = rect(100, 100, 200, 200);
    let fact_at = |rect: crate::geometry::Rect| {
        let mut row = fact("win-a", "out-a", 0);
        row.rect = Some(rect);
        row
    };
    // Fresh frame evidence latches before each gap hold; a later
    // readable observation with an empty lane still confirms.
    for (what, complete, barrier, windows, held) in [
        (
            "incomplete",
            false,
            false,
            vec![fact_at(target)],
            Vec::new(),
        ),
        ("barrier", true, true, vec![fact_at(target)], Vec::new()),
        (
            "held",
            true,
            false,
            Vec::new(),
            vec![held_window_row("win-a", "out-a", 0)],
        ),
    ] {
        let mut engine = settle_engine_4b2d();
        stage_attempts_4b2d(
            &mut engine,
            1,
            vec![screen("out-a", 0)],
            windows,
            "win-a",
            complete,
            barrier,
            held,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![frame_4b2d(target, FrameSetter::Accepted, 5, (None, None))],
            Vec::new(),
        );
        seed_float_4b2d(&mut engine, target, source);
        engine.tx(|tx| tx.settle_floats());
        assert_eq!(
            engine.world.settlement.retained_floats.len(),
            1,
            "{what} holds"
        );
        assert!(
            engine.world.settlement.retained_floats[0].pending.is_some(),
            "{what} latches receipt before the hold"
        );
        assert!(
            engine.world.settlement.operation_settled.is_empty(),
            "{what} emits nothing"
        );
        stage_attempts_4b2d(
            &mut engine,
            2,
            vec![screen("out-a", 0)],
            vec![fact_at(target)],
            "win-a",
            true,
            false,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        engine.tx(|tx| tx.settle_floats());
        assert!(
            engine.world.settlement.retained_floats.is_empty(),
            "{what} recovers readable"
        );
        assert!(
            engine
                .world
                .settlement
                .operation_settled
                .values()
                .any(|event| event.operation_id == "op-f"
                    && event.outcome == OperationOutcome::FloatFrameProven),
            "{what} recovery proves the frame"
        );
    }
}

#[test]
fn ambiguous_float_holds_own_readback_but_abandons_a_later_external_frame() {
    use crate::world_report::OperationOutcome;

    let target = rect(404, 8, 388, 544);
    let source = rect(100, 100, 200, 200);
    let readback = rect(404, 8, 400, 544);
    let external = rect(32, 42, 500, 400);
    let mut receipt = frame_4b2d(target, FrameSetter::Accepted, 5, (None, None));
    receipt.readback = Some(readback);
    let mut engine = settle_engine_4b2d();
    seed_float_4b2d(&mut engine, target, source);
    let capture = |engine: &mut WorldEngine, seq, frame, frames| {
        let mut window = fact("win-a", "out-a", 0);
        window.rect = Some(frame);
        stage_attempts_4b2d(
            engine,
            seq,
            vec![screen("out-a", 0)],
            vec![window],
            "win-a",
            true,
            false,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            frames,
            Vec::new(),
        );
        engine.tx(|tx| tx.settle_floats());
    };
    capture(&mut engine, 1, readback, vec![receipt]);
    assert!(engine.world.settlement.retained_floats[0].pending.is_some());
    capture(&mut engine, 2, readback, Vec::new());
    assert_eq!(engine.world.settlement.retained_floats.len(), 1);
    capture(&mut engine, 3, external, Vec::new());
    assert!(engine.world.settlement.retained_floats.is_empty());
    assert!(
        engine
            .world
            .settlement
            .operation_settled
            .values()
            .any(|event| {
                event.operation_id == "op-f"
                    && event.outcome == OperationOutcome::FloatAbandoned
                    && event.cause.as_deref() == Some("external")
            })
    );
}

// 4b-2e: raw observation gates consume the staged capture on the v4 intake.
// Each test sets raw lanes on the independently constructed v4
// reports BEFORE the v4 intake, stages through the actual intake, then
// drives the real consumer; the staged capture wins. Only retained joins are seeded after capture (homing,
// domains, retained bindings, lifetime marks), explicitly TEST-ONLY, never
// v4 runtime. Gesture preview authority comes from an explicit v4
// admission rig (Engine sessions, mapping, views); v4 iterations reuse
// that rig and stage only their own capture.

fn born_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            birth_clear: true,
            fullscreen: true,
            maximize: true,
            native_sticky: true,
            above: true,
            ..Default::default()
        },
    )
    .expect("generation")
}

fn staged_ingress(id: u64, phase: GesturePhase) -> GestureIngress {
    GestureIngress {
        id,
        phase,
        ..gesture_row()
    }
}

/// Started ingress with a moved cursor: the bind-only guard holds it at the
/// staged watermark, while a later watermark previews at (150, 50).
fn moved_started_ingress(id: u64) -> GestureIngress {
    GestureIngress {
        id,
        kind: GestureKind::Move,
        cursor: Some((150, 50)),
        start_cursor: None,
        phase: GesturePhase::Started,
        start_frame: rect(0, 0, 40, 90),
        ..gesture_row()
    }
}

fn contra_v4(seq: u64, windows: Vec<WindowFact>) -> WorldReportV4 {
    report_v4_simple(
        seq,
        vec![screen("out-a", 0)],
        Vec::new(),
        windows,
        Vec::new(),
        Vec::new(),
    )
}

/// Explicit v4 setup: bootstrap two tiled windows through the v4 intake so
/// sessions, mapping, and views exist before test staging.
fn gesture_rig() -> WorldEngine {
    let mut engine = engine();
    let mut bootstrap = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
        Vec::new(),
        Vec::new(),
    );
    bootstrap.focused_global = "win-a".to_owned();
    bootstrap.foreground_known = true;
    match engine.handle_report(&bootstrap, &[]).0 {
        crate::world_run_v4::V4RunOutcome::Accepted(_) => {}
        other => panic!("expected accepted, got {other:?}"),
    }
    engine
}

/// Stage one gesture report through the real v4 intake: raw gesture,
/// inventory, and closes sit on the source report BEFORE staging.
/// Topology retention reads staged screens.
fn stage_gesture(
    engine: &mut WorldEngine,
    seq: u64,
    windows: Vec<WindowFact>,
    ingress: Option<GestureIngress>,
    complete: bool,
    closed: Vec<WindowId>,
) {
    let mut v4report = report_v4_simple(
        seq,
        vec![screen("out-a", 0)],
        Vec::new(),
        windows,
        Vec::new(),
        closed,
    );
    v4report.gesture = ingress;
    v4report.inventory_complete = complete;
    stage_v4_ingested(engine, &v4report);
    engine.tx(|tx| tx.build_staged_domains());
    engine.tx(|tx| tx.retain_live_topology());
}

#[test]
fn staged_gesture_bind_gates_win_from_staged_only() {
    let windows = || vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    // Staged ingress binds with the staged watermark alone: no report
    // input reaches the helper, so staged state alone explains the bind.
    let mut engine = gesture_rig();
    stage_gesture(
        &mut engine,
        5,
        windows(),
        Some(staged_ingress(7, GesturePhase::Started)),
        true,
        Vec::new(),
    );
    assert!(
        engine.tx(|tx| tx.gesture_bind(&BTreeSet::new())),
        "staged ingress binds"
    );
    let retained = engine
        .world
        .gesture
        .retained
        .clone()
        .expect("session retained");
    assert_eq!(
        (retained.id, retained.start_seq),
        (7, 5),
        "identity from staged"
    );
    // Negative: staged absent never binds even with a live staged
    // ingress shape on a complete inventory: binding reads staged
    // state only.
    let mut engine = gesture_rig();
    stage_gesture(&mut engine, 5, windows(), None, true, Vec::new());
    assert!(
        !engine.tx(|tx| tx.gesture_bind(&BTreeSet::new())),
        "staged absent refuses"
    );
    assert!(engine.world.gesture.retained.is_none(), "no session");
    // Staged inventory gate: staged incomplete refuses with the same
    // live ingress shape staged.
    let mut engine = gesture_rig();
    stage_gesture(
        &mut engine,
        5,
        windows(),
        Some(staged_ingress(7, GesturePhase::Started)),
        false,
        Vec::new(),
    );
    assert!(
        !engine.tx(|tx| tx.gesture_bind(&BTreeSet::new())),
        "staged gap refuses"
    );
    assert!(engine.world.gesture.retained.is_none(), "no session");
    // Staged close gate: staged explicit close refuses on a complete
    // inventory.
    let mut engine = gesture_rig();
    stage_gesture(
        &mut engine,
        5,
        windows(),
        Some(staged_ingress(7, GesturePhase::Started)),
        true,
        vec![WindowId("win-a".to_owned())],
    );
    assert!(
        !engine.tx(|tx| tx.gesture_bind(&BTreeSet::new())),
        "staged close refuses"
    );
    assert!(engine.world.gesture.retained.is_none(), "no session");
    // Fresh staged id holds the old session under a staged gap, then
    // supersedes once the staged inventory completes: the start gate,
    // not any report input, decides.
    let mut engine = gesture_rig();
    stage_gesture(
        &mut engine,
        5,
        windows(),
        Some(staged_ingress(7, GesturePhase::Started)),
        true,
        Vec::new(),
    );
    assert!(engine.tx(|tx| tx.gesture_bind(&BTreeSet::new())));
    stage_gesture(
        &mut engine,
        6,
        windows(),
        Some(staged_ingress(8, GesturePhase::Started)),
        false,
        Vec::new(),
    );
    assert!(
        !engine.tx(|tx| tx.gesture_bind(&BTreeSet::new())),
        "staged gap holds old session"
    );
    assert_eq!(
        engine
            .world
            .gesture
            .retained
            .clone()
            .expect("old session held")
            .id,
        7,
        "no silent replacement"
    );
    stage_gesture(
        &mut engine,
        7,
        windows(),
        Some(staged_ingress(8, GesturePhase::Started)),
        true,
        Vec::new(),
    );
    assert!(
        engine.tx(|tx| tx.gesture_bind(&BTreeSet::new())),
        "staged complete supersedes"
    );
    assert_eq!(
        engine
            .world
            .gesture
            .retained
            .clone()
            .expect("new session")
            .id,
        8,
        "fresh staged id wins"
    );
}

#[test]
fn staged_gesture_act_watermark_guard_drives_preview() {
    // Same Started ingress, only the staged watermark differs: seq 5 holds
    // bind-only with no overlay, seq 6 previews. The helper takes no report
    // input, so only the staged watermark explains the pair.
    let windows = || vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    let mut engine = gesture_rig();
    stage_gesture(
        &mut engine,
        5,
        windows(),
        Some(moved_started_ingress(7)),
        true,
        Vec::new(),
    );
    assert!(engine.tx(|tx| tx.gesture_bind(&BTreeSet::new())));
    // Same staged watermark: bind-only hold, no overlay, no terminal.
    match engine
        .tx(|tx| tx.gesture_act(&test_issue(&contra_v4(99, windows())), &mut BTreeSet::new()))
    {
        GestureOutcome::Held => {}
        _ => panic!("same staged watermark holds bind-only"),
    }
    assert!(
        engine.world.gesture.terminal.is_none()
            && engine.world.gesture.retained.is_some()
            && engine
                .world
                .gesture
                .retained
                .clone()
                .expect("session")
                .hover
                .is_none(),
        "no overlay, no terminal, session kept"
    );
    // Next staged watermark, SAME Started ingress: the update path
    // previews.
    stage_gesture(
        &mut engine,
        6,
        windows(),
        Some(moved_started_ingress(7)),
        true,
        Vec::new(),
    );
    match engine
        .tx(|tx| tx.gesture_act(&test_issue(&contra_v4(5, windows())), &mut BTreeSet::new()))
    {
        GestureOutcome::Settled { committed: false } => {
            assert!(engine.world.gesture.drag_preview.is_some());
        }
        _ => panic!("next staged watermark previews"),
    }
    assert!(
        engine.world.gesture.retained.is_some() && engine.world.gesture.terminal.is_none(),
        "preview retains the session with no terminal"
    );
}

#[test]
fn staged_gesture_continue_fences_gate_update_and_release() {
    // Genuine continue-fence discrimination through the real consumer with
    // Engine session authority: inventory comes from staged; no report
    // input reaches the helper.
    let windows = || vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    let updated = || GestureIngress {
        phase: GesturePhase::Updated,
        ..moved_started_ingress(7)
    };
    // Updated under a staged gap holds with no preview.
    let mut engine = gesture_rig();
    stage_gesture(
        &mut engine,
        5,
        windows(),
        Some(moved_started_ingress(7)),
        true,
        Vec::new(),
    );
    assert!(engine.tx(|tx| tx.gesture_bind(&BTreeSet::new())));
    stage_gesture(
        &mut engine,
        6,
        windows(),
        Some(updated()),
        false,
        Vec::new(),
    );
    match engine
        .tx(|tx| tx.gesture_act(&test_issue(&contra_v4(6, windows())), &mut BTreeSet::new()))
    {
        GestureOutcome::Held => {}
        _ => panic!("staged gap holds the update"),
    }
    assert!(
        engine.world.gesture.terminal.is_none() && engine.world.gesture.retained.is_some(),
        "no preview, no terminal, session kept"
    );
    // Staged complete previews.
    stage_gesture(&mut engine, 7, windows(), Some(updated()), true, Vec::new());
    match engine
        .tx(|tx| tx.gesture_act(&test_issue(&contra_v4(7, windows())), &mut BTreeSet::new()))
    {
        GestureOutcome::Settled { committed: false } => {
            assert!(engine.world.gesture.drag_preview.is_some());
        }
        _ => panic!("staged complete previews"),
    }
    // Released under a staged gap records uncommitted with no commit,
    // even with a moved release frame.
    let mut engine = gesture_rig();
    stage_gesture(
        &mut engine,
        5,
        windows(),
        Some(moved_started_ingress(7)),
        true,
        Vec::new(),
    );
    assert!(engine.tx(|tx| tx.gesture_bind(&BTreeSet::new())));
    let moved_windows = || vec![fact("win-a", "out-a", 100), fact("win-b", "out-a", 100)];
    let released = || GestureIngress {
        phase: GesturePhase::Released,
        ..moved_started_ingress(7)
    };
    stage_gesture(
        &mut engine,
        6,
        moved_windows(),
        Some(released()),
        false,
        Vec::new(),
    );
    match engine.tx(|tx| {
        tx.gesture_act(
            &test_issue(&contra_v4(6, moved_windows())),
            &mut BTreeSet::new(),
        )
    }) {
        GestureOutcome::Settled {
            committed: false, ..
        } => {}
        _ => panic!("staged gap release never commits"),
    }
    assert!(
        engine.world.gesture.retained.is_none() && engine.world.gesture.terminal.is_some(),
        "gap terminal clears and records uncommitted"
    );
    // Staged complete with the same moved frame commits.
    let mut engine = gesture_rig();
    stage_gesture(
        &mut engine,
        5,
        windows(),
        Some(moved_started_ingress(7)),
        true,
        Vec::new(),
    );
    assert!(engine.tx(|tx| tx.gesture_bind(&BTreeSet::new())));
    stage_gesture(
        &mut engine,
        6,
        moved_windows(),
        Some(released()),
        true,
        Vec::new(),
    );
    match engine.tx(|tx| {
        tx.gesture_act(
            &test_issue(&contra_v4(6, moved_windows())),
            &mut BTreeSet::new(),
        )
    }) {
        GestureOutcome::Settled {
            committed: true, ..
        } => {}
        _ => panic!("staged complete release commits"),
    }
    assert!(
        engine.world.gesture.retained.is_none() && engine.world.gesture.terminal.is_some(),
        "commit terminal clears and records"
    );
}

#[test]
fn staged_gesture_act_close_follows_staged() {
    let windows = || vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)];
    // Staged explicit close clears with no ingress: staged closes
    // decide.
    let mut engine = gesture_rig();
    stage_gesture(
        &mut engine,
        5,
        windows(),
        Some(moved_started_ingress(7)),
        true,
        Vec::new(),
    );
    let open = contra_v4(5, windows());
    assert!(engine.tx(|tx| tx.gesture_bind(&BTreeSet::new())));
    stage_gesture(
        &mut engine,
        6,
        windows(),
        None,
        true,
        vec![WindowId("win-a".to_owned())],
    );
    match engine.tx(|tx| tx.gesture_act(&test_issue(&open), &mut BTreeSet::new())) {
        GestureOutcome::Settled {
            committed: false, ..
        } => {}
        _ => panic!("staged close clears"),
    }
    assert!(
        engine.world.gesture.retained.is_none(),
        "closed session cleared"
    );
    // Staged without ingress or close holds the session.
    let mut engine = gesture_rig();
    stage_gesture(
        &mut engine,
        5,
        windows(),
        Some(moved_started_ingress(7)),
        true,
        Vec::new(),
    );
    assert!(engine.tx(|tx| tx.gesture_bind(&BTreeSet::new())));
    stage_gesture(&mut engine, 6, windows(), None, true, Vec::new());
    match engine
        .tx(|tx| tx.gesture_act(&test_issue(&contra_v4(6, windows())), &mut BTreeSet::new()))
    {
        GestureOutcome::Held => {}
        _ => panic!("no staged close holds"),
    }
    assert!(engine.world.gesture.retained.is_some(), "session held");
}

/// Stage one born report through the real v4 intake: raw inventory and
/// barrier sit on the source report BEFORE staging. The retained binding
/// below is the TEST-ONLY seeded join.
fn stage_born(engine: &mut WorldEngine, complete: bool, barrier: bool) {
    let mut v4report = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        Vec::new(),
    );
    v4report.inventory_complete = complete;
    v4report.gesture_barrier = barrier;
    stage_v4_ingested(engine, &v4report);
    seed_readable_domain(engine, "win-a");
}

fn seed_born_desire(engine: &mut WorldEngine, complete: bool, barrier: bool) {
    stage_born(engine, complete, barrier);
    seed_born_4b2d(engine, "op-born-1");
}

fn touching_migration() -> RetainedTransfer {
    RetainedTransfer {
        target: TransferTarget {
            operation_id: "op-1".to_owned(),
            kind: TransferKind::Migration,
            target_output: OutputId("out-b".to_owned()),
            target_workspace: "ws-1".to_owned(),
            follow: false,
            held: false,
        },
        policy: false,
        fresh_placement: false,
        command_seq: None,
        source_output: OutputId("out-a".to_owned()),
        source_workspace: "ws-1".to_owned(),
        members: Vec::new(),
        migration_refill: None,
        migration_parent_op: None,
        migration_initial_empty: true,
        migration_source_index: None,
        migration_source_view: None,
        migration_target_view: None,
        migration_terminal: None,
        migration_selection_rev: None,
        pending_member: None,
        member_predecessors: Vec::new(),
        predecessor_overflowed: false,
        pending_members: BTreeMap::new(),
        pending_view: None,
        detached_destination: None,
        swap: None,
    }
}

#[test]
fn staged_born_authorization_gates_read_staged() {
    let id = WindowId("win-a".to_owned());
    let home = home_key("out-a");
    // Control: staged complete with no barrier desires (no blanket
    // inventory gate).
    let mut engine = born_engine();
    seed_born_desire(&mut engine, true, false);
    assert!(
        engine
            .tx_ro(|tx| !tx.world.staged.gesture_barrier
                && tx.born_clear_authorized(false, &id, &home)),
        "staged complete desires"
    );
    // Staged barrier vetoes on a staged barrier rail.
    let mut engine = born_engine();
    seed_born_desire(&mut engine, true, true);
    assert!(
        !engine
            .tx_ro(|tx| !tx.world.staged.gesture_barrier
                && tx.born_clear_authorized(false, &id, &home)),
        "staged barrier holds"
    );
    // Touching migration: staged incomplete holds; staged complete desires.
    let mut engine = born_engine();
    seed_born_desire(&mut engine, false, false);
    engine.world.settlement.retained.push(touching_migration());
    assert!(
        !engine
            .tx_ro(|tx| !tx.world.staged.gesture_barrier
                && tx.born_clear_authorized(false, &id, &home)),
        "touching gap holds"
    );
    // Restage staged complete through the real intake (retained binding
    // and touching migration survive): staged complete desires.
    stage_born(&mut engine, true, false);
    assert!(
        engine
            .tx_ro(|tx| !tx.world.staged.gesture_barrier
                && tx.born_clear_authorized(false, &id, &home)),
        "staged complete desires under touching migration"
    );
    // v4 carries no presentation pause lane: the paused sub-case is retired.
}

#[test]
fn staged_born_mint_departure_prune_reads_staged() {
    let departed = WindowId("win-x".to_owned());
    // Staged complete with no barrier prunes the departed lifetime.
    let mut engine = born_engine();
    let v4report = v4_report(1, vec![fact("win-a", "out-a", 0)], Vec::new());
    stage_v4_ingested(&mut engine, &v4report);
    engine
        .world
        .settlement
        .born_attempted
        .insert(departed.clone());
    engine.tx(|tx| tx.mint_born_clears_v4(&BTreeSet::new(), &BTreeSet::new()));
    assert!(
        !engine.world.settlement.born_attempted.contains(&departed),
        "staged complete prunes departure"
    );
    // Staged barrier preserves the departed lifetime.
    let mut engine = born_engine();
    stage_born_mint(&mut engine, true, true, Vec::new());
    engine
        .world
        .settlement
        .born_attempted
        .insert(departed.clone());
    engine.tx(|tx| tx.mint_born_clears_v4(&BTreeSet::new(), &BTreeSet::new()));
    assert!(
        engine.world.settlement.born_attempted.contains(&departed),
        "staged barrier preserves"
    );
    // Staged incomplete preserves the departed lifetime.
    let mut engine = born_engine();
    stage_born_mint(&mut engine, false, false, Vec::new());
    engine
        .world
        .settlement
        .born_attempted
        .insert(departed.clone());
    engine.tx(|tx| tx.mint_born_clears_v4(&BTreeSet::new(), &BTreeSet::new()));
    assert!(
        engine.world.settlement.born_attempted.contains(&departed),
        "staged gap preserves"
    );
    // Held rows are live presence (facts OR held): staged complete
    // keeps the held lifetime.
    let mut engine = born_engine();
    let held = held_window_row("win-x", "out-a", 0);
    stage_born_mint(&mut engine, true, false, vec![held]);
    engine
        .world
        .settlement
        .born_attempted
        .insert(departed.clone());
    engine.tx(|tx| tx.mint_born_clears_v4(&BTreeSet::new(), &BTreeSet::new()));
    assert!(
        engine.world.settlement.born_attempted.contains(&departed),
        "held presence preserves"
    );
}

/// Stage one born-mint report through the real v4 intake: raw inventory,
/// barrier, and held rows sit on the source report BEFORE staging. The
/// departed-lifetime marks below are the TEST-ONLY seeded join.
fn stage_born_mint(
    engine: &mut WorldEngine,
    complete: bool,
    barrier: bool,
    held: Vec<HeldWindowRow>,
) {
    let mut v4report = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        Vec::new(),
    );
    v4report.inventory_complete = complete;
    v4report.gesture_barrier = barrier;
    v4report.held_windows = held;
    stage_v4_ingested(engine, &v4report);
}

fn confirm_visibility_attempt(
    window: &str,
    target: bool,
    rev: u64,
    post_obs: u64,
) -> VisibilityAttempt {
    VisibilityAttempt {
        window: WindowId(window.to_owned()),
        target,
        revision: rev,
        path: LastWritePath::Staged,
        disposition: crate::world_report::VisibilityDisposition::Called {
            setter: crate::world_report::FrameSetter::Accepted,
            reason: VisibilityReason::Empty,
        },
        pre: None,
        post: Some(VisibilitySample {
            obs: post_obs,
            lifetime_matched: Some(true),
            visibility: VisibilityFact {
                visible: Some(target),
                suppression_owned: Some(false),
            },
            minimized: Some(false),
            host_hidden: Some(false),
        }),
    }
}

fn report_with_vis(mut report: WorldReportV4, attempts: Vec<VisibilityAttempt>) -> WorldReportV4 {
    report.visibility_attempts = attempts;
    report
}

fn seed_switch_binding(engine: &mut WorldEngine, members: Vec<SwitchMember>) {
    let mut selected: Vec<DomainKey> = members.iter().map(|member| member.home.clone()).collect();
    selected.sort();
    selected.dedup();
    let mut affected: Vec<OutputId> = selected.iter().map(|home| home.output.clone()).collect();
    affected.sort();
    affected.dedup();
    engine.world.settlement.retained_selection.insert(
        OutputId("out-a".to_owned()),
        RetainedSelection {
            effect: None,
            parent_op: "op-4".to_owned(),
            home: home_key("out-a"),
            rev: 1,
            obs: 1,
            members: Vec::new(),
            switch_members: members,
            switch_evidence: BTreeMap::new(),
            feedback: None,
            arrival_ready: false,
            observed_focus: false,
            scoped_pick: false,
            view_targets: BTreeMap::new(),
            view_raw: BTreeMap::new(),
            selected,
            affected,
        },
    );
}

fn switch_member(window: &str, shown: bool) -> SwitchMember {
    SwitchMember {
        window: WindowId(window.to_owned()),
        home: home_key("out-a"),
        shown,
        rev: 1,
    }
}

#[test]
fn staged_switch_receipt_and_close_win_over_passed_report() {
    // First LastWrite grades against the staged receipt watermark: a
    // post beyond the staged seq fails even though the passed report
    // seq would bracket it.
    let mut engine = engine_settle();
    seed_switch_binding(&mut engine, vec![switch_member("win-a", true)]);
    let v4report = report_with_vis(
        v4_report(2, vec![fact("win-a", "out-a", 0)], Vec::new()),
        vec![confirm_visibility_attempt("win-a", true, 1, 5)],
    );
    stage_v4_ingested(&mut engine, &v4report);
    engine.tx(|tx| tx.settle_selection_switch(None, None));
    let binding = engine
        .world
        .settlement
        .retained_selection
        .get(&OutputId("out-a".to_owned()));
    assert!(
        engine.world.settlement.switch_settled.len() == 1
            && binding.is_none()
            && engine
                .world
                .settlement
                .switch_settled
                .values()
                .next()
                .is_some_and(|event| event.outcome == SwitchOutcome::CompletedWithFailures),
        "staged out-of-bracket verdict terminates failed"
    );
    // Later watermarks never upgrade the latched verdict: restage with
    // a would-confirm LastWrite plus the pending member, and the first
    // verdict stands until the terminal below.
    let mut engine = engine_settle();
    seed_switch_binding(
        &mut engine,
        vec![switch_member("win-a", true), switch_member("win-b", false)],
    );
    let v4report = report_with_vis(
        v4_report(
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            Vec::new(),
        ),
        vec![confirm_visibility_attempt("win-a", true, 1, 5)],
    );
    stage_v4_ingested(&mut engine, &v4report);
    engine.tx(|tx| tx.settle_selection_switch(None, None));
    assert!(
        engine.world.settlement.switch_settled.is_empty(),
        "pending member holds terminal"
    );
    let v4report = report_with_vis(
        v4_report(
            3,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            Vec::new(),
        ),
        vec![confirm_visibility_attempt("win-a", true, 1, 2)],
    );
    stage_v4_ingested(&mut engine, &v4report);
    engine.tx(|tx| tx.settle_selection_switch(None, None));
    let latched = engine
        .world
        .settlement
        .retained_selection
        .get(&OutputId("out-a".to_owned()))
        .and_then(|binding| {
            binding
                .switch_evidence
                .get(&WindowId("win-a".to_owned()))
                .copied()
        });
    assert_eq!(
        latched,
        Some(SwitchMemberVerdict::Failed),
        "first verdict never upgrades"
    );
    // Staged close suppresses receipt and terminal despite passed empty
    // closes; a passed-only close changes nothing.
    let mut engine = engine_settle();
    seed_switch_binding(&mut engine, vec![switch_member("win-a", true)]);
    let v4report = report_with_vis(
        v4_report(
            2,
            vec![fact("win-a", "out-a", 0)],
            vec![WindowId("win-a".to_owned())],
        ),
        vec![confirm_visibility_attempt("win-a", true, 1, 2)],
    );
    stage_v4_ingested(&mut engine, &v4report);
    engine.tx(|tx| tx.settle_selection_switch(None, None));
    assert!(
        engine.world.settlement.switch_settled.is_empty()
            && engine
                .world
                .settlement
                .retained_selection
                .contains_key(&OutputId("out-a".to_owned())),
        "staged close suppresses"
    );
    let mut engine = engine_settle();
    seed_switch_binding(&mut engine, vec![switch_member("win-a", true)]);
    let v4report = report_with_vis(
        v4_report(2, vec![fact("win-a", "out-a", 0)], Vec::new()),
        vec![confirm_visibility_attempt("win-a", true, 1, 2)],
    );
    stage_v4_ingested(&mut engine, &v4report);
    let mut _contra_closed = contra_v4(2, Vec::new());
    _contra_closed.closed = vec![WindowId("win-a".to_owned())];
    engine.tx(|tx| tx.settle_selection_switch(None, None));
    assert_eq!(
        engine.world.settlement.switch_settled.len(),
        1,
        "passed-only close changes nothing"
    );
}

#[test]
fn visibility_normalization_grades_held_window_and_ignores_absent() {
    // Eligible window facts and held window rows join uniformly into
    // standalone visibility attempts with no provenance distinction; absent
    // windows are ignored; duplicate visibility attempts refuse directly.
    let mut engine = engine();
    let mut v4report = report_with_vis(
        v4_report(2, vec![fact("win-eligible", "out-a", 0)], Vec::new()),
        vec![
            confirm_visibility_attempt("win-eligible", true, 1, 2),
            confirm_visibility_attempt("win-held", false, 1, 2),
            confirm_visibility_attempt("win-absent", true, 1, 2),
        ],
    );
    v4report.held_windows = vec![HeldWindowRow {
        window: WindowId("win-held".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: false,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    }];
    assert_eq!(
        crate::world_report_v4_checks::validate_report_v4_reason(&v4report),
        None
    );
    stage_v4_ingested(&mut engine, &v4report);
    let targets: Vec<(String, bool)> = engine
        .world
        .staged
        .observation
        .property_attempts
        .iter()
        .filter_map(crate::world_attempts::PropertyAttempt::as_visibility)
        .map(|evidence| (evidence.window.0.clone(), evidence.target))
        .collect();
    assert_eq!(
        targets,
        vec![
            ("win-eligible".to_owned(), true),
            ("win-held".to_owned(), false),
        ],
        "eligible and held windows join uniformly; absent window is ignored"
    );

    let dup_report = report_with_vis(
        v4_report(3, vec![fact("win-eligible", "out-a", 0)], Vec::new()),
        vec![
            confirm_visibility_attempt("win-eligible", true, 1, 2),
            confirm_visibility_attempt("win-eligible", false, 2, 3),
        ],
    );
    assert_eq!(
        crate::world_report_v4_checks::validate_report_v4_reason(&dup_report),
        Some("duplicate-visibility-attempt")
    );
    let err = engine
        .handle_report_v4_for_test(&dup_report)
        .expect_err("duplicate visibility attempts refuse directly");
    assert_eq!(err, ("snapshot-invalid", "duplicate-visibility-attempt"));
}

#[test]
fn visibility_normalization_is_once_across_restage_even_at_zero() {
    // Zero visibility evidence still marks the report normalized, so later
    // classification restages cannot re-ingest. With evidence, exactly one
    // canonical row survives repeated restages with no duplicates.
    let mut engine = engine();
    let zero = v4_report(2, vec![fact("win-a", "out-a", 0)], Vec::new());
    stage_v4_ingested(&mut engine, &zero);
    assert!(engine.world.staged.observation.visibility_normalized);
    assert!(
        engine
            .world
            .staged
            .observation
            .property_attempts
            .iter()
            .all(|attempt| attempt.as_visibility().is_none())
    );
    let before = engine.world.staged.observation.property_attempts.clone();
    engine.tx(|tx| tx.restage_classification());
    engine.tx(|tx| tx.restage_classification());
    assert!(engine.world.staged.observation.visibility_normalized);
    assert_eq!(engine.world.staged.observation.property_attempts, before);

    let mut witness = engine;
    let with_evidence = report_with_vis(
        v4_report(2, vec![fact("win-a", "out-a", 0)], Vec::new()),
        vec![confirm_visibility_attempt("win-a", true, 1, 2)],
    );
    stage_v4_ingested(&mut witness, &with_evidence);
    let count = |engine: &WorldEngine| {
        engine
            .world
            .staged
            .observation
            .property_attempts
            .iter()
            .filter(|attempt| attempt.as_visibility().is_some())
            .count()
    };
    assert_eq!(count(&witness), 1);
    witness.tx(|tx| tx.restage_classification());
    witness.tx(|tx| tx.restage_classification());
    assert_eq!(count(&witness), 1, "restage never re-normalizes");
}

/// Stage one topology report through the real v4 intake: raw screens, held
/// screens, and inventory sit on the source report BEFORE staging.
/// Malformed typed screen rows below are defensive staged inputs only;
/// they are never codec-accepted.
fn stage_topology(
    engine: &mut WorldEngine,
    screens: Vec<ScreenReport>,
    held_screens: Vec<HeldScreenRow>,
    complete: bool,
) {
    let mut v4report = report_v4_simple(1, screens, Vec::new(), Vec::new(), Vec::new(), Vec::new());
    v4report.held_screens = held_screens;
    v4report.inventory_complete = complete;
    stage_v4_ingested(engine, &v4report);
}

#[test]
fn staged_topology_retention_reads_staged_screens() {
    // Staged complete geometry retains under an incomplete staged
    // inventory: window inventory never gates topology.
    let mut engine = engine();
    stage_topology(&mut engine, vec![screen("out-a", 0)], Vec::new(), false);
    engine.tx(|tx| tx.retain_live_topology());
    let entries = engine.tx_ro(|tx| tx.live_topology_entries());
    assert_eq!(entries.len(), 1, "complete topology retains under gap");
    assert_eq!(entries[0].id.0, "out-a", "staged output");
    assert_eq!(entries[0].rect, rect(0, 0, 800, 600), "staged geometry");
    // Held rows never feed topology: a held-only output retains nothing
    // extra and never clears the staged map.
    stage_topology(
        &mut engine,
        vec![screen("out-a", 0)],
        vec![held_screen_row("out-b", 0)],
        true,
    );
    engine.tx(|tx| tx.retain_live_topology());
    assert_eq!(
        engine.tx_ro(|tx| tx.live_topology_entries()).len(),
        1,
        "held rows ignored"
    );
    // Each fence clears with no prior retention: incomplete, missing,
    // duplicate, and full-rect-invalid staged screens.
    let mut incomplete = screen("out-a", 0);
    incomplete.complete = false;
    stage_topology(&mut engine, vec![incomplete], Vec::new(), true);
    engine.tx(|tx| tx.retain_live_topology());
    assert!(
        engine.tx_ro(|tx| tx.live_topology_entries()).is_empty(),
        "incomplete clears"
    );
    stage_topology(&mut engine, Vec::new(), Vec::new(), true);
    engine.tx(|tx| tx.retain_live_topology());
    assert!(
        engine.tx_ro(|tx| tx.live_topology_entries()).is_empty(),
        "missing clears"
    );
    stage_topology(
        &mut engine,
        vec![screen("out-a", 0), screen("out-a", 800)],
        Vec::new(),
        true,
    );
    engine.tx(|tx| tx.retain_live_topology());
    assert!(
        engine.tx_ro(|tx| tx.live_topology_entries()).is_empty(),
        "duplicate clears"
    );
    let mut invalid = screen("out-a", 0);
    invalid.full_rect = Some(rect(0, 0, 0, 600));
    stage_topology(&mut engine, vec![invalid], Vec::new(), true);
    engine.tx(|tx| tx.retain_live_topology());
    assert!(
        engine.tx_ro(|tx| tx.live_topology_entries()).is_empty(),
        "invalid full rect clears"
    );
    let mut missing_rect = screen("out-a", 0);
    missing_rect.full_rect = None;
    stage_topology(&mut engine, vec![missing_rect], Vec::new(), true);
    engine.tx(|tx| tx.retain_live_topology());
    assert!(
        engine.tx_ro(|tx| tx.live_topology_entries()).is_empty(),
        "missing full rect clears"
    );
    // Repeated captures keep no prior map: a complete restage retains
    // current geometry again.
    stage_topology(&mut engine, vec![screen("out-a", 0)], Vec::new(), true);
    engine.tx(|tx| tx.retain_live_topology());
    assert_eq!(
        engine.tx_ro(|tx| tx.live_topology_entries()).len(),
        1,
        "complete restage retains"
    );
}

// 4b-2f: logical-convergence and domain-staging reads on the staged
// observation, the v4 intake. Raw lanes sit on the source report BEFORE
// intake; assertions read staged state or staged-fed results, with a
// divergent v4 proof join passed only where a signature still needs a
// report (native/homing/conflict proof). Retained mapping/view/member
// seeds below are TEST-ONLY authority stand-ins, never v4 runtime proof.

#[test]
fn staged_live_order_and_designated_primary_win_over_contra() {
    let screens = vec![screen("out-a", 0), screen("out-c", 800)];
    let mut v4report = report_v4_simple(
        1,
        screens.clone(),
        vec![held_screen_row("out-b", 1)],
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    v4report.primary_output = Some(OutputId("out-c".to_owned()));
    let mut engine = engine();
    stage_v4_ingested(&mut engine, &v4report);
    // Valid rows keep staged order, the held row returns to its carried
    // ordinal: the merge reads staged slices on the v4 intake.
    assert_eq!(
        WorldTransaction::live_output_order(
            &engine.world.staged.screens,
            &engine.world.staged.held_screens
        ),
        vec!["out-a", "out-b", "out-c"],
        "staged valid+held merge"
    );
    // No report parameter remains: convergence reads staged slices
    // only, so a divergent source cannot retarget live-set or primary.
    engine.tx(|tx| tx.converge_logical_pre());
    let mut keys: Vec<&str> = engine
        .world
        .workspace
        .output_facts
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec!["out-a", "out-b", "out-c"],
        "staged live set wins"
    );
    assert!(
        engine
            .world
            .workspace
            .output_facts
            .get("out-c")
            .is_some_and(|facts| facts.primary),
        "staged designated primary wins"
    );
    assert!(
        engine
            .world
            .workspace
            .output_facts
            .get("out-a")
            .is_some_and(|facts| !facts.primary),
        "contra first-valid refused"
    );
    // Fallback: designated absent or held falls back to first valid in
    // staged order, never a held output. Observed through displacement:
    // the removed origin's units land on the resolved primary survivor.
    // The contra join designates out-c, which the staged fallback must
    // refuse. Removed origins carry no staged facts, so no survivor
    // rect outranks the primary.
    for (primary, expect) in [
        (None, "out-a"),
        (Some(OutputId("out-b".to_owned())), "out-a"),
    ] {
        let mut v4leg = report_v4_simple(
            1,
            screens.clone(),
            vec![held_screen_row("out-b", 1)],
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
        v4leg.primary_output = primary;
        let mut fallback = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        fallback
            .world
            .workspace
            .mapping
            .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
        fallback
            .world
            .workspace
            .mapping
            .insert("out-c".to_owned(), vec!["ws-2".to_owned()]);
        fallback
            .world
            .workspace
            .mapping
            .insert("out-x".to_owned(), vec!["ws-9".to_owned()]);
        fallback
            .world
            .workspace
            .views
            .insert("out-a".to_owned(), "ws-1".to_owned());
        fallback
            .world
            .workspace
            .views
            .insert("out-c".to_owned(), "ws-2".to_owned());
        fallback
            .world
            .workspace
            .views
            .insert("out-x".to_owned(), "ws-9".to_owned());
        stage_v4_ingested(&mut fallback, &v4leg);
        // No report parameter remains: the staged fallback (never a
        // divergent source) owns displacement.
        fallback.tx(|tx| tx.converge_logical_pre());
        assert_eq!(
            fallback
                .world
                .workspace
                .displaced
                .get("out-x")
                .map(|entry| entry.dest.clone()),
            Some(expect.to_owned()),
            "fallback lands on first valid {expect}"
        );
        assert!(
            !fallback.world.workspace.mapping.contains_key("out-x"),
            "removed origin displaced"
        );
    }
}

#[test]
fn staged_logical_post_parity_pad_and_gap_hold() {
    // Parity: the shorter ring pads to the longest on complete staged
    // inventory. Retained ring/view/member seeds stand in for ring
    // authority; occupancy proves through the real staged homing below.
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            equal_count: true,
            fullscreen: true,
            maximize: true,
            native_sticky: true,
            above: true,
            ..Default::default()
        },
    )
    .expect("generation");
    engine
        .world
        .workspace
        .mapping
        .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
    engine.world.workspace.mapping.insert(
        "out-b".to_owned(),
        vec!["ws-1".to_owned(), "ws-2".to_owned()],
    );
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-1".to_owned());
    engine
        .world
        .workspace
        .views
        .insert("out-b".to_owned(), "ws-2".to_owned());
    engine.world.workspace.members.insert(
        WindowId("win-b".to_owned()),
        MemberState {
            home: DomainKey {
                output: OutputId("out-b".to_owned()),
                workspace: WorkspaceId("ws-1".to_owned()),
            },
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
    let screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let windows = vec![fact("win-b", "out-b", 800)];
    let mut v4report = report_v4_simple(2, screens, Vec::new(), windows, Vec::new(), Vec::new());
    v4report.inventory_complete = true;
    stage_v4_ingested(&mut engine, &v4report);
    engine.tx(|tx| tx.build_staged_domains());
    assert_eq!(
        engine
            .world
            .staged
            .homing
            .get(&WindowId("win-b".to_owned())),
        Some(&DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId("ws-1".to_owned()),
        }),
        "resident keeps homing"
    );
    engine.tx(|tx| tx.converge_logical_post());
    assert_eq!(
        engine.world.workspace.mapping.get("out-a").map(Vec::len),
        Some(2),
        "parity pads short ring"
    );
    assert_eq!(
        engine.world.workspace.mapping.get("out-b").map(Vec::len),
        Some(2),
        "long ring kept"
    );
    assert!(
        engine
            .world
            .workspace
            .mapping
            .get("out-a")
            .is_some_and(|ring| ring.contains(&"ws-1".to_owned())),
        "original id kept"
    );
    // Gap: incomplete staged inventory blocks lifecycle and parity.
    let mut gapped = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            equal_count: true,
            fullscreen: true,
            maximize: true,
            native_sticky: true,
            above: true,
            ..Default::default()
        },
    )
    .expect("generation");
    gapped
        .world
        .workspace
        .mapping
        .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
    gapped.world.workspace.mapping.insert(
        "out-b".to_owned(),
        vec!["ws-1".to_owned(), "ws-2".to_owned()],
    );
    gapped
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-1".to_owned());
    gapped
        .world
        .workspace
        .views
        .insert("out-b".to_owned(), "ws-2".to_owned());
    let mut gap_v4 = v4_report(3, Vec::new(), Vec::new());
    gap_v4.inventory_complete = false;
    gap_v4.screens = vec![screen("out-a", 0), screen("out-b", 800)];
    stage_v4_ingested(&mut gapped, &gap_v4);
    assert!(!gapped.world.staged.observation.inventory_complete);
    let before = gapped.world.workspace.mapping.clone();
    gapped.tx(|tx| tx.converge_logical_post());
    assert_eq!(gapped.world.workspace.mapping, before, "staged gap holds");
    // Host-owned native order-presence gates under equal_count: parity
    // pads only with a non-empty staged native order per live output on
    // a complete inventory. No retained native bindings or echoes are
    // seeded; post-convergence receives only the staged native lanes.
    let template = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            equal_count: true,
            fullscreen: true,
            maximize: true,
            native_sticky: true,
            above: true,
            ..Default::default()
        },
    )
    .expect("generation");
    for (name, complete, native_kind, expect_pad) in [
        ("positive", true, 0u8, true),
        ("missing", true, 1u8, false),
        ("empty", true, 2u8, false),
        ("gapped", false, 0u8, false),
    ] {
        let mut host = template.clone();
        host.world.workspace.creation_counter = 100;
        host.world.workspace.mapping.insert(
            "out-a".to_owned(),
            vec!["ws-1".to_owned(), "ws-2".to_owned()],
        );
        host.world.workspace.mapping.insert(
            "out-b".to_owned(),
            vec!["ws-1".to_owned(), "ws-2".to_owned(), "ws-3".to_owned()],
        );
        host.world
            .workspace
            .views
            .insert("out-a".to_owned(), "ws-2".to_owned());
        host.world
            .workspace
            .views
            .insert("out-b".to_owned(), "ws-3".to_owned());
        host.world.workspace.members.insert(
            WindowId("win-a".to_owned()),
            MemberState {
                home: DomainKey {
                    output: OutputId("out-a".to_owned()),
                    workspace: WorkspaceId("ws-1".to_owned()),
                },
                floating: false,
                minimized: false,
                geometry: None,
            },
        );
        host.world.workspace.members.insert(
            WindowId("win-b".to_owned()),
            MemberState {
                home: DomainKey {
                    output: OutputId("out-b".to_owned()),
                    workspace: WorkspaceId("ws-1".to_owned()),
                },
                floating: false,
                minimized: false,
                geometry: None,
            },
        );
        host.world.workspace.members.insert(
            WindowId("win-c".to_owned()),
            MemberState {
                home: DomainKey {
                    output: OutputId("out-b".to_owned()),
                    workspace: WorkspaceId("ws-2".to_owned()),
                },
                floating: false,
                minimized: false,
                geometry: None,
            },
        );
        let native = match native_kind {
            0 => vec![native_row("out-a"), native_row("out-b")],
            1 => Vec::new(),
            _ => {
                let mut rows = vec![native_row("out-a"), native_row("out-b")];
                rows[1].native_order = Vec::new();
                rows
            }
        };
        let screens = vec![screen("out-a", 0), screen("out-b", 800)];
        let windows = vec![
            fact("win-a", "out-a", 0),
            fact("win-b", "out-b", 800),
            fact("win-c", "out-b", 900),
        ];
        let mut v4leg = report_v4_simple(10, screens, Vec::new(), windows, Vec::new(), Vec::new());
        v4leg.inventory_complete = complete;
        v4leg.native = native;
        stage_v4_ingested(&mut host, &v4leg);
        host.tx(|tx| tx.build_staged_domains());
        host.tx(|tx| tx.converge_logical_post());
        if expect_pad {
            assert_eq!(
                host.world.workspace.mapping.get("out-a").map(Vec::len),
                Some(3),
                "{name} pads host ring"
            );
            assert_eq!(
                host.world.workspace.mapping.get("out-b").map(Vec::len),
                Some(3),
                "{name} keeps host ring"
            );
            assert!(
                host.world
                    .workspace
                    .mapping
                    .get("out-a")
                    .is_some_and(|ring| ring.iter().take(2).eq(["ws-1", "ws-2"].iter())),
                "{name} keeps host ids"
            );
        } else {
            assert_eq!(
                host.world.workspace.mapping.get("out-a"),
                Some(&vec!["ws-1".to_owned(), "ws-2".to_owned()]),
                "{name} holds host short ring"
            );
            assert_eq!(
                host.world.workspace.mapping.get("out-b"),
                Some(&vec![
                    "ws-1".to_owned(),
                    "ws-2".to_owned(),
                    "ws-3".to_owned()
                ]),
                "{name} holds host long ring"
            );
        }
    }
}

#[test]
fn staged_displacement_reads_staged_live_not_contra() {
    // Retained rings seed the pre-report topology; the staged screens
    // drop out-a while the contra proof join still claims it live.
    let mut engine = engine();
    engine
        .world
        .workspace
        .mapping
        .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
    engine
        .world
        .workspace
        .mapping
        .insert("out-b".to_owned(), vec!["ws-2".to_owned()]);
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-1".to_owned());
    engine
        .world
        .workspace
        .views
        .insert("out-b".to_owned(), "ws-2".to_owned());
    let mut v4report = v4_report(2, Vec::new(), Vec::new());
    v4report.screens = vec![screen("out-b", 800)];
    stage_v4_ingested(&mut engine, &v4report);
    // No report parameter remains: staged liveness (never a passed
    // live claim) owns displacement.
    engine.tx(|tx| tx.converge_logical_pre());
    assert_eq!(
        engine
            .world
            .workspace
            .displaced
            .get("out-a")
            .map(|entry| entry.dest.clone()),
        Some("out-b".to_owned()),
        "removed origin displaced to staged survivor"
    );
    assert!(
        engine
            .world
            .workspace
            .mapping
            .get("out-b")
            .is_some_and(|ring| ring.contains(&"ws-1".to_owned())),
        "survivor hosts staged unit"
    );
    assert!(
        !engine.world.workspace.mapping.contains_key("out-a"),
        "contra live claim refused"
    );
    // Focused branch: staged focus on a window homed in the displaced
    // unit retains the survivor view; an unfocused staged report mints
    // no view transfer. V4 grades facts without sticky/maximize caps,
    // so this leg uses the settle-grade engine like the other
    // fact-bearing controls above.
    for (focused, expect_view) in [("win-a", true), ("", false)] {
        let mut focus_engine = engine_settle();
        focus_engine
            .world
            .workspace
            .mapping
            .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
        focus_engine
            .world
            .workspace
            .mapping
            .insert("out-b".to_owned(), vec!["ws-2".to_owned()]);
        focus_engine
            .world
            .workspace
            .views
            .insert("out-a".to_owned(), "ws-1".to_owned());
        focus_engine
            .world
            .workspace
            .views
            .insert("out-b".to_owned(), "ws-2".to_owned());
        focus_engine.world.workspace.members.insert(
            WindowId("win-a".to_owned()),
            MemberState {
                home: home_key("out-a"),
                floating: false,
                minimized: false,
                geometry: None,
            },
        );
        let mut fv4 = v4_report(2, vec![fact("win-a", "out-b", 800)], Vec::new());
        fv4.screens = vec![screen("out-b", 800)];
        fv4.focused_global = focused.to_owned();
        fv4.foreground_known = !focused.is_empty();
        stage_v4_ingested(&mut focus_engine, &fv4);
        // Proof-only join: homing proves through retained residency,
        // the view transfer must come from the staged focus above.
        focus_engine.tx(|tx| tx.converge_logical_pre());
        let has_view = focus_engine
            .world
            .settlement
            .retained
            .iter()
            .any(|retained| {
                matches!(&retained.target.kind, TransferKind::View)
                    && retained.target.target_output == OutputId("out-b".to_owned())
                    && retained.target.target_workspace == "ws-1"
            });
        assert_eq!(
            has_view, expect_view,
            "staged focus drives survivor view (focused={focused:?})"
        );
    }
}

#[test]
fn staged_trailing_marker_reads_staged_gates_not_contra() {
    // Retained ring/view/member seeds; occupancy proves through the
    // real staged homing. The contra proof join carries an incomplete
    // inventory, which the staged gates must override.
    let mut engine = engine_settle();
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-2".to_owned()],
    );
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-1".to_owned());
    engine.world.workspace.members.insert(
        WindowId("win-a".to_owned()),
        MemberState {
            home: home_key("out-a"),
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
    let mut v4report = v4_report(2, vec![fact("win-a", "out-a", 0)], Vec::new());
    v4report.inventory_complete = true;
    stage_v4_ingested(&mut engine, &v4report);
    engine.tx(|tx| tx.build_staged_domains());
    // views: retained ws-1 shows, ws-2 tail spare is unoccupied.
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-1".to_owned());
    assert_eq!(
        engine.tx_ro(|tx| tx.trailing_marked_id("out-a")),
        Some("ws-2".to_owned()),
        "staged gates mark the spare tail"
    );
    // Staged gap fails closed despite a complete contra report.
    let mut gap_v4 = v4_report(3, vec![fact("win-a", "out-a", 0)], Vec::new());
    gap_v4.inventory_complete = false;
    stage_v4_ingested(&mut engine, &gap_v4);
    engine.tx(|tx| tx.build_staged_domains());
    let _complete = contra_v4(3, vec![fact("win-a", "out-a", 0)]);
    assert_eq!(
        engine.tx_ro(|tx| tx.trailing_marked_id("out-a")),
        None,
        "staged gap fails closed"
    );
}

#[test]
fn staged_domain_focus_and_host_readability_win_over_contra() {
    // Focus: staged focus wins; the contra proof join names an unknown
    // window that must never surface as domain focus.
    let mut engine = engine_settle();
    engine
        .world
        .workspace
        .mapping
        .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-1".to_owned());
    engine.world.workspace.members.insert(
        WindowId("win-a".to_owned()),
        MemberState {
            home: home_key("out-a"),
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
    let mut v4report = v4_report(2, vec![fact("win-a", "out-a", 0)], Vec::new());
    v4report.focused_global = "win-a".to_owned();
    v4report.foreground_known = true;
    stage_v4_ingested(&mut engine, &v4report);
    // Staged focus wins with no report parameter: a ghost focus has
    // no staged fact, so it can never surface as domain focus.
    engine.tx(|tx| tx.build_staged_domains());
    let domain = engine
        .world
        .staged
        .domains
        .iter()
        .find(|domain| domain.key == home_key("out-a"))
        .expect("domain staged");
    assert_eq!(
        domain.focused,
        WindowId("win-a".to_owned()),
        "staged focus wins"
    );
    assert!(
        engine
            .world
            .staged
            .domains
            .iter()
            .all(|domain| domain.focused.0 != "win-ghost"),
        "contra focus refused"
    );
    // Host-owned readability: staged gap holds despite a complete
    // contra report; staged completeness reads on a fresh engine.
    let mut host = engine_settle_host();
    host.world
        .workspace
        .mapping
        .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
    host.world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-1".to_owned());
    host.world.workspace.members.insert(
        WindowId("win-a".to_owned()),
        MemberState {
            home: home_key("out-a"),
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
    let mut gap_v4 = v4_report(3, vec![fact("win-a", "out-a", 0)], Vec::new());
    gap_v4.inventory_complete = false;
    stage_v4_ingested(&mut host, &gap_v4);
    host.tx(|tx| tx.build_staged_domains());
    let gap_domain = host
        .world
        .staged
        .domains
        .iter()
        .find(|domain| domain.key == home_key("out-a"))
        .expect("host domain staged");
    assert!(!gap_domain.readable, "staged gap holds host domain");
    let mut clear = engine_settle_host();
    clear
        .world
        .workspace
        .mapping
        .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
    clear
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-1".to_owned());
    clear.world.workspace.members.insert(
        WindowId("win-a".to_owned()),
        MemberState {
            home: home_key("out-a"),
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
    let mut ok_v4 = v4_report(4, vec![fact("win-a", "out-a", 0)], Vec::new());
    ok_v4.inventory_complete = true;
    stage_v4_ingested(&mut clear, &ok_v4);
    clear.tx(|tx| tx.build_staged_domains());
    let clear_domain = clear
        .world
        .staged
        .domains
        .iter()
        .find(|domain| domain.key == home_key("out-a"))
        .expect("host domain staged");
    assert!(clear_domain.readable, "staged complete reads host domain");
}

#[test]
fn staged_routing_owns_post_capture_fresh_placement() {
    // Fresh-placement routing must come from the captured staged
    // observation even when the source report object changes
    // afterward: the accepted caller boundary already captured.
    let mut engine = engine_settle();
    let bootstrap_7280 = report_v4_simple(
        1,
        vec![screen("out-a", 0), screen("out-b", 800)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        Vec::new(),
    );
    match engine.handle_report(&bootstrap_7280, &[]).0 {
        crate::world_run_v4::V4RunOutcome::Accepted(_) => {}
        other => panic!("expected accepted, got {other:?}"),
    }
    engine
        .world
        .workspace
        .mapping
        .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
    engine
        .world
        .workspace
        .mapping
        .insert("out-b".to_owned(), vec!["ws-2".to_owned()]);
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-1".to_owned());
    engine
        .world
        .workspace
        .views
        .insert("out-b".to_owned(), "ws-2".to_owned());
    let screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let mut v4report = v4_report(
        2,
        vec![fact("win-a", "out-a", 0), fact("win-new", "out-a", 0)],
        Vec::new(),
    );
    v4report.screens = screens;
    v4report.inventory_complete = true;
    v4report.cursor = Some((900, 100));
    stage_v4_ingested(&mut engine, &v4report);
    // Mutate the source objects after capture: staged routing owns
    // post-capture fresh placement, never the mutated source.
    v4report.cursor = Some((100, 100));
    engine.tx(|tx| tx.converge_logical_pre());
    engine.tx(|tx| tx.build_staged_domains());
    assert_eq!(
        engine
            .world
            .staged
            .homing
            .get(&WindowId("win-new".to_owned())),
        Some(&DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId("ws-2".to_owned()),
        }),
        "captured routing owns fresh placement"
    );
}

#[test]
fn staged_focused_policy_owns_post_capture_routing_and_trace() {
    // Focused-output placement ignores the cursor: the captured
    // managed-focus leg must own fresh placement even when the
    // source objects mutate afterward. Cursor sits on out-a while
    // the focused resident lives on out-b, so policy (out-b) and
    // native fallback (out-a) disagree.
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            fullscreen: true,
            maximize: true,
            native_sticky: true,
            above: true,
            ..Default::default()
        },
        vec![(
            "freshPlacement".to_owned(),
            RawSettingValue::String("focused-output-last-focused".to_owned()),
        )],
    )
    .expect("generation");
    let bootstrap_7340 = report_v4_simple(
        1,
        vec![screen("out-a", 0), screen("out-b", 800)],
        Vec::new(),
        vec![fact("win-focus", "out-b", 800)],
        Vec::new(),
        Vec::new(),
    );
    match engine.handle_report(&bootstrap_7340, &[]).0 {
        crate::world_run_v4::V4RunOutcome::Accepted(_) => {}
        other => panic!("expected accepted, got {other:?}"),
    }
    engine
        .world
        .workspace
        .mapping
        .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
    engine
        .world
        .workspace
        .mapping
        .insert("out-b".to_owned(), vec!["ws-2".to_owned()]);
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-1".to_owned());
    engine
        .world
        .workspace
        .views
        .insert("out-b".to_owned(), "ws-2".to_owned());
    let screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let mut v4report = v4_report(
        2,
        vec![fact("win-focus", "out-b", 800), fact("win-new", "out-a", 0)],
        Vec::new(),
    );
    v4report.screens = screens;
    v4report.inventory_complete = true;
    v4report.focused_global = "win-focus".to_owned();
    v4report.foreground_known = true;
    v4report.cursor = Some((100, 100));
    v4report.primary_output = Some(OutputId("out-b".to_owned()));
    stage_v4_ingested(&mut engine, &v4report);
    // Mutate the sources after capture: ghost focus, retargeted
    // primary, cursor swung to the other output. Staged routing owns
    // post-capture fresh placement, never the mutated source.
    v4report.focused_global = "win-ghost".to_owned();
    v4report.foreground_known = true;
    v4report.primary_output = Some(OutputId("out-a".to_owned()));
    v4report.cursor = Some((900, 100));
    engine.tx(|tx| tx.converge_logical_pre());
    engine.tx(|tx| tx.build_staged_domains());
    let key = DomainKey {
        output: OutputId("out-b".to_owned()),
        workspace: WorkspaceId("ws-2".to_owned()),
    };
    assert_eq!(
        engine
            .world
            .staged
            .homing
            .get(&WindowId("win-new".to_owned())),
        Some(&key),
        "captured focused leg owns fresh placement"
    );
    assert!(
        engine
            .world
            .staged
            .domains
            .iter()
            .any(|domain| domain.key == key && domain.readable),
        "captured routing assembles a readable domain"
    );
    let trace = &engine.world.focus.fresh_focus.trace;
    assert_eq!(
        trace.basis,
        crate::fresh_focus::FreshFocusBasis::Current,
        "trace basis"
    );
    assert_eq!(
        trace.chosen,
        Some(OutputId("out-b".to_owned())),
        "trace chosen"
    );
    assert_eq!(
        trace.current,
        Some(OutputId("out-b".to_owned())),
        "trace current"
    );
}

#[test]
fn staged_fresh_gate_holds_native_affinity_without_trace_update() {
    // Gate matrix on staged-only homing: unbootstrapped or incomplete
    // inventory keeps native affinity even with the cursor (and primary)
    // on the competing output, and leaves a preseeded trace untouched.
    for (bootstrapped, complete) in [(false, true), (true, false)] {
        let mut engine = engine_settle();
        if bootstrapped {
            let bootstrap_7415 = report_v4_simple(
                1,
                vec![screen("out-a", 0), screen("out-b", 800)],
                Vec::new(),
                vec![fact("win-a", "out-a", 0)],
                Vec::new(),
                Vec::new(),
            );
            match engine.handle_report(&bootstrap_7415, &[]).0 {
                crate::world_run_v4::V4RunOutcome::Accepted(_) => {}
                other => panic!("expected accepted, got {other:?}"),
            }
        }
        engine
            .world
            .workspace
            .mapping
            .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
        engine
            .world
            .workspace
            .mapping
            .insert("out-b".to_owned(), vec!["ws-2".to_owned()]);
        engine
            .world
            .workspace
            .views
            .insert("out-a".to_owned(), "ws-1".to_owned());
        engine
            .world
            .workspace
            .views
            .insert("out-b".to_owned(), "ws-2".to_owned());
        let screens = vec![screen("out-a", 0), screen("out-b", 800)];
        let mut v4report = v4_report(
            2,
            vec![fact("win-a", "out-a", 0), fact("win-new", "out-a", 0)],
            Vec::new(),
        );
        v4report.screens = screens;
        v4report.inventory_complete = complete;
        v4report.cursor = Some((900, 100));
        v4report.primary_output = Some(OutputId("out-b".to_owned()));
        stage_v4_ingested(&mut engine, &v4report);
        engine.world.focus.fresh_focus.trace = crate::fresh_focus::FreshFocusTrace {
            current: Some(OutputId("out-z".to_owned())),
            retained: Some(OutputId("out-a".to_owned())),
            chosen: Some(OutputId("out-z".to_owned())),
            basis: crate::fresh_focus::FreshFocusBasis::Current,
        };
        engine.tx(|tx| tx.converge_logical_pre());
        engine.tx(|tx| tx.build_staged_domains());
        assert_eq!(
            engine
                .world
                .staged
                .homing
                .get(&WindowId("win-new".to_owned())),
            Some(&DomainKey {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId("ws-1".to_owned()),
            }),
            "gate holds native affinity (bootstrapped={bootstrapped}, complete={complete})"
        );
        let trace = &engine.world.focus.fresh_focus.trace;
        assert_eq!(
            (
                trace.current.clone(),
                trace.retained.clone(),
                trace.chosen.clone(),
                trace.basis
            ),
            (
                Some(OutputId("out-z".to_owned())),
                Some(OutputId("out-a".to_owned())),
                Some(OutputId("out-z".to_owned())),
                crate::fresh_focus::FreshFocusBasis::Current,
            ),
            "gate leaves the trace untouched (bootstrapped={bootstrapped}, complete={complete})"
        );
    }
}

#[test]
fn staged_retained_home_survives_mutated_source() {
    // A resident keeps its retained homing even when the source
    // report mutates after capture; routing is never consulted.
    let mut engine = engine_settle();
    let bootstrap_7479 = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        Vec::new(),
    );
    match engine.handle_report(&bootstrap_7479, &[]).0 {
        crate::world_run_v4::V4RunOutcome::Accepted(_) => {}
        other => panic!("expected accepted, got {other:?}"),
    }
    engine
        .world
        .workspace
        .mapping
        .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-1".to_owned());
    let mut v4report = v4_report(2, vec![fact("win-a", "out-a", 0)], Vec::new());
    v4report.inventory_complete = true;
    stage_v4_ingested(&mut engine, &v4report);
    v4report.screens = vec![screen("out-a", 0)];
    v4report.focused_global = "win-ghost".to_owned();
    v4report.foreground_known = true;
    engine.tx(|tx| tx.converge_logical_pre());
    engine.tx(|tx| tx.build_staged_domains());
    assert_eq!(
        engine
            .world
            .staged
            .homing
            .get(&WindowId("win-a".to_owned())),
        Some(&home_key("out-a")),
        "retained home survives mutated source"
    );
}

#[test]
fn v4_staging_drives_convergence_homing_and_resweep() {
    // Genuine v4 intake with no conversion: staging, logical
    // convergence, domain assembly, homing, and a float-to-tiled
    // resweep all run from the staged v4 capture.
    let mut engine = engine_settle();
    let bootstrap_7507 = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        Vec::new(),
    );
    match engine.handle_report(&bootstrap_7507, &[]).0 {
        crate::world_run_v4::V4RunOutcome::Accepted(_) => {}
        other => panic!("expected accepted, got {other:?}"),
    }
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-2".to_owned()],
    );
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-2".to_owned());
    let mut v4report = report_v4_simple(
        2,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0), fact("win-new", "out-a", 100)],
        Vec::new(),
        Vec::new(),
    );
    v4report.inventory_complete = true;
    stage_v4_ingested(&mut engine, &v4report);
    engine.tx(|tx| tx.converge_logical_pre());
    engine.tx(|tx| tx.build_staged_domains());
    let key = DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId("ws-2".to_owned()),
    };
    assert_eq!(
        engine
            .world
            .staged
            .homing
            .get(&WindowId("win-new".to_owned())),
        Some(&key),
        "v4 capture homes the newcomer"
    );
    assert!(
        engine
            .world
            .staged
            .domains
            .iter()
            .any(|domain| domain.key == key && domain.readable),
        "v4 capture assembles a readable domain"
    );
    // Float-to-tiled resweep: the sessionless second workspace converges
    // through the real sweep.
    let mut held_scopes = BTreeSet::new();
    let mut was_floating = BTreeSet::new();
    let spare = key.clone();
    was_floating.insert(spare.clone());
    assert!(
        !engine.world.layout.contains_domain(&spare),
        "sessionless before resweep"
    );
    engine.tx(|tx| tx.resweep_retiled(&mut held_scopes, &was_floating));
    assert!(
        engine.world.layout.contains_domain(&spare),
        "resweep converges the retiled domain"
    );
    assert!(held_scopes.is_empty(), "resweep holds nothing");
}

fn admission_known_before(engine: &WorldEngine) -> BTreeMap<DomainKey, BTreeSet<String>> {
    // Mirrors the `run_accepted_v4_batched` pre-sweep snapshot (`known_before`
    // in `world_run_v4.rs`): retained sessions per readable staged domain
    // only.
    let mut known_before: BTreeMap<DomainKey, BTreeSet<String>> = BTreeMap::new();
    for domain in &engine.world.staged.domains {
        if !domain.readable {
            continue;
        }
        if !engine.world.layout.contains_domain(&domain.key) {
            continue;
        }
        let mut known = BTreeSet::new();
        known.extend(
            engine
                .world
                .layout
                .tiled_windows(&domain.key)
                .map(|window| window.0.clone()),
        );
        known.extend(
            engine
                .world
                .layout
                .exception_windows(&domain.key)
                .map(|window| window.0.clone()),
        );
        known.extend(
            engine
                .world
                .layout
                .minimized_windows(&domain.key)
                .map(|window| window.0.clone()),
        );
        known_before.insert(domain.key.clone(), known);
    }
    known_before
}

fn sweep_all(engine: &mut WorldEngine) {
    let mut held_scopes = BTreeSet::new();
    let domains = engine.world.staged.domains.clone();
    for domain in &domains {
        if !domain.readable {
            continue;
        }
        engine.tx(|tx| tx.sweep_domain(domain, &mut held_scopes));
    }
}

fn test_issue(report: &WorldReportV4) -> crate::world_engine::EventIssue {
    crate::world_engine::EventIssue {
        owner: OwnerId::parse("adapter-1").expect("owner"),
        correlation: CorrelationId::parse(&report.request_id).expect("correlation"),
    }
}

#[test]
fn staged_admission_focus_at_most_once_and_barrier_spend() {
    // Explicit v4 baseline (no v4 runtime claim): sessions,
    // mapping, views, and the bootstrap watermark exist before the
    // staged newcomer reports below.
    let mut rig = engine_settle();
    let bootstrap_7623 = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        Vec::new(),
    );
    match rig.handle_report(&bootstrap_7623, &[]).0 {
        crate::world_run_v4::V4RunOutcome::Accepted(_) => {}
        other => panic!("expected accepted, got {other:?}"),
    }
    // Newcomer raw lanes sit on the source report BEFORE intake.
    let mut v4report = v4_report(
        2,
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
        Vec::new(),
    );
    v4report.inventory_complete = true;
    stage_v4_ingested(&mut rig, &v4report);
    rig.tx(|tx| tx.converge_logical_pre());
    rig.tx(|tx| tx.build_staged_domains());
    let known_before = admission_known_before(&rig);
    sweep_all(&mut rig);
    let held = BTreeSet::new();
    let effects = rig.tx(|tx| tx.take_admission_focus(&known_before, &held));
    assert_eq!(effects.len(), 1, "newcomer mints once");
    assert_eq!(effects[0].target, WindowId("win-b".to_owned()));
    assert_eq!(effects[0].cause, EffectCause::AutomaticAdmission);
    assert!(effects[0].id.starts_with("af-"));
    // Same eligible input replays: already spent, never replays.
    assert!(
        rig.tx(|tx| tx.take_admission_focus(&known_before, &held))
            .is_empty(),
        "at-most-once holds"
    );
    assert!(
        rig.world.focus.admission_focus_spent.contains("win-b"),
        "watermark records the mint"
    );
    // Barrier: a mid-gesture newcomer spends with no effect, and the
    // spend survives a later clean report.
    let mut barred = engine_settle();
    let bootstrap_7657 = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        Vec::new(),
    );
    match barred.handle_report(&bootstrap_7657, &[]).0 {
        crate::world_run_v4::V4RunOutcome::Accepted(_) => {}
        other => panic!("expected accepted, got {other:?}"),
    }
    let mut bar_v4 = v4_report(
        2,
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
        Vec::new(),
    );
    bar_v4.inventory_complete = true;
    bar_v4.gesture_barrier = true;
    stage_v4_ingested(&mut barred, &bar_v4);
    barred.tx(|tx| tx.converge_logical_pre());
    barred.tx(|tx| tx.build_staged_domains());
    let bar_known = admission_known_before(&barred);
    sweep_all(&mut barred);
    assert!(
        barred
            .tx(|tx| tx.take_admission_focus(&bar_known, &held))
            .is_empty(),
        "barrier spends silently"
    );
    assert!(
        barred.world.focus.admission_focus_spent.contains("win-b"),
        "barrier spend watermarks"
    );
    let mut clean_v4 = v4_report(
        3,
        vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
        Vec::new(),
    );
    clean_v4.inventory_complete = true;
    stage_v4_ingested(&mut barred, &clean_v4);
    barred.tx(|tx| tx.converge_logical_pre());
    barred.tx(|tx| tx.build_staged_domains());
    let clean_known = admission_known_before(&barred);
    sweep_all(&mut barred);
    assert!(
        barred
            .tx(|tx| tx.take_admission_focus(&clean_known, &held))
            .is_empty(),
        "spent barrier never replays"
    );
}

// 4b-2f: membership, decorator, above, frame-clock, and output-plan reads
// use staged inputs on the v4 intake. Raw lanes sit on the source report
// BEFORE intake; assertions read staged state or staged-fed results, with a
// divergent v4 proof join passed only where a signature still needs a
// report (native/homing/conflict proof). Retained mapping/view/member and
// domain/binding seeds below are TEST-ONLY authority stand-ins, never v4
// runtime proof.

fn fullscreen_binding(engine: &mut WorldEngine, window: &str, home: &DomainKey, command_seq: u64) {
    engine.world.settlement.retained_states.insert(
        (WindowId(window.to_owned()), StateProperty::Fullscreen),
        RetainedStateBinding {
            target: RetainedStateTarget {
                window: WindowId(window.to_owned()),
                property: StateProperty::Fullscreen,
                value: true,
                revision: 1,
            },
            pending: None,
            spent: false,
            disposition: AttemptOutcome::Unattempted,
            issued_obs: 0,
            meta: crate::world_state::StateBindingMeta::Fullscreen(
                crate::world_state::NativeFullscreenMeta {
                    command_seq,
                    home: home.clone(),
                },
            ),
        },
    );
}

fn desire_row(window: &str, output: &str, workspace: &str) -> WindowDesire {
    WindowDesire {
        lifetime: WindowId(window.to_owned()),
        output: OutputId(output.to_owned()),
        workspace: workspace.to_owned(),
        allocation: None,
        effective_frame: None,
        frame_authority: ScopeAuthority::Controlled,
        membership_authority: ScopeAuthority::Controlled,
        floating: false,
        float_origin: None,
        frame_operation: None,
        command_seq: None,
        visibility: None,
        visibility_authority: ScopeAuthority::Untouched,
        state: Vec::new(),
    }
}

#[test]
fn staged_member_prune_gap_and_held_presence_win_over_contra() {
    // Gap holds: staged incomplete retains an absent member even though
    // the divergent complete contra would prune it.
    let mut engine_gap = engine();
    engine_gap.world.workspace.members.insert(
        WindowId("win-a".to_owned()),
        MemberState {
            home: home_key("out-a"),
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
    let mut v4report = v4_report(1, vec![fact("win-b", "out-a", 100)], Vec::new());
    v4report.inventory_complete = false;
    stage_v4_ingested(&mut engine_gap, &v4report);
    engine_gap.tx(|tx| tx.reconcile_members());
    assert!(
        engine_gap
            .world
            .workspace
            .members
            .contains_key(&WindowId("win-a".to_owned())),
        "staged gap blocks prune despite complete contra"
    );
    // Positive prune: staged complete drops the absent member even
    // though the divergent gapped contra would hold it.
    let mut engine_prune = engine();
    engine_prune.world.workspace.members.insert(
        WindowId("win-a".to_owned()),
        MemberState {
            home: home_key("out-a"),
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
    let mut v4report = v4_report(1, vec![fact("win-b", "out-a", 100)], Vec::new());
    v4report.inventory_complete = true;
    stage_v4_ingested(&mut engine_prune, &v4report);
    engine_prune.tx(|tx| tx.reconcile_members());
    assert!(
        !engine_prune
            .world
            .workspace
            .members
            .contains_key(&WindowId("win-a".to_owned())),
        "staged complete prunes despite gapped contra"
    );
    // Held presence: staged complete with a held row retains the
    // member; the divergent contra without held rows would prune it.
    let mut engine_held = engine();
    engine_held.world.workspace.members.insert(
        WindowId("win-a".to_owned()),
        MemberState {
            home: home_key("out-a"),
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
    let mut v4report = v4_report(1, vec![fact("win-b", "out-a", 100)], Vec::new());
    v4report.inventory_complete = true;
    v4report.held_windows = vec![held_window_row("win-a", "out-a", 1)];
    stage_v4_ingested(&mut engine_held, &v4report);
    engine_held.tx(|tx| tx.reconcile_members());
    assert!(
        engine_held
            .world
            .workspace
            .members
            .contains_key(&WindowId("win-a".to_owned())),
        "staged held presence retains despite bare contra"
    );
}

#[test]
fn staged_fullscreen_decorator_controlled_and_reason_precedence() {
    // Clean staged inventory authorizes Controlled (positive control).
    let mut engine = engine_settle();
    let mut v4report = v4_report(1, vec![fact("win-a", "out-a", 0)], Vec::new());
    v4report.inventory_complete = true;
    v4report.gesture_barrier = false;
    stage_v4_ingested(&mut engine, &v4report);
    seed_readable_domain(&mut engine, "win-a");
    engine.world.workspace.members.insert(
        WindowId("win-a".to_owned()),
        MemberState {
            home: home_key("out-a"),
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
    fullscreen_binding(&mut engine, "win-a", &home_key("out-a"), 7);
    let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
    engine.tx_ro(|tx| tx.decorate_native_fullscreen_state(&BTreeSet::new(), &mut windows));
    let row = windows[0]
        .state
        .iter()
        .find(|row| row.property == StateProperty::Fullscreen)
        .expect("fullscreen row minted");
    assert_eq!(
        row.authority,
        ScopeAuthority::Controlled,
        "clean Controlled"
    );
    assert_eq!(row.command_seq, Some(7));
    // Staged gap holds with IncompleteInventory.
    let mut engine = engine_settle();
    let mut v4report = v4_report(1, vec![fact("win-a", "out-a", 0)], Vec::new());
    v4report.inventory_complete = false;
    stage_v4_ingested(&mut engine, &v4report);
    seed_readable_domain(&mut engine, "win-a");
    engine.world.workspace.members.insert(
        WindowId("win-a".to_owned()),
        MemberState {
            home: home_key("out-a"),
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
    fullscreen_binding(&mut engine, "win-a", &home_key("out-a"), 7);
    let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
    engine.tx_ro(|tx| tx.decorate_native_fullscreen_state(&BTreeSet::new(), &mut windows));
    let row = windows[0]
        .state
        .iter()
        .find(|row| row.property == StateProperty::Fullscreen)
        .expect("gap row minted");
    assert_eq!(
        row.authority,
        ScopeAuthority::Hold(HoldReason::IncompleteInventory),
        "gap holds"
    );
    // Staged barrier holds with GestureBarrier, and wins over a
    // simultaneous gap (reason precedence).
    for (complete, what) in [(true, "barrier"), (false, "barrier-over-gap")] {
        let mut engine = engine_settle();
        let mut v4report = v4_report(1, vec![fact("win-a", "out-a", 0)], Vec::new());
        v4report.inventory_complete = complete;
        v4report.gesture_barrier = true;
        stage_v4_ingested(&mut engine, &v4report);
        seed_readable_domain(&mut engine, "win-a");
        engine.world.workspace.members.insert(
            WindowId("win-a".to_owned()),
            MemberState {
                home: home_key("out-a"),
                floating: false,
                minimized: false,
                geometry: None,
            },
        );
        fullscreen_binding(&mut engine, "win-a", &home_key("out-a"), 7);
        let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
        engine.tx_ro(|tx| tx.decorate_native_fullscreen_state(&BTreeSet::new(), &mut windows));
        let row = windows[0]
            .state
            .iter()
            .find(|row| row.property == StateProperty::Fullscreen)
            .expect("barrier row minted");
        assert_eq!(
            row.authority,
            ScopeAuthority::Hold(HoldReason::GestureBarrier),
            "{what} precedence"
        );
    }
    // Excluded lane stays Untouched even when complete and unbarriered.
    let mut engine = engine_settle();
    let mut excluded_fact = fact("win-a", "out-a", 0);
    excluded_fact.managed = Some(false);
    let mut v4report = v4_report(1, vec![excluded_fact], Vec::new());
    v4report.inventory_complete = true;
    stage_v4_ingested(&mut engine, &v4report);
    seed_readable_domain(&mut engine, "win-a");
    engine.world.workspace.members.insert(
        WindowId("win-a".to_owned()),
        MemberState {
            home: home_key("out-a"),
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
    fullscreen_binding(&mut engine, "win-a", &home_key("out-a"), 7);
    let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
    engine.tx_ro(|tx| tx.decorate_native_fullscreen_state(&BTreeSet::new(), &mut windows));
    let row = windows[0]
        .state
        .iter()
        .find(|row| row.property == StateProperty::Fullscreen)
        .expect("excluded row minted");
    assert_eq!(
        row.authority,
        ScopeAuthority::Untouched,
        "excluded stays Untouched"
    );
}

fn selection_caps() -> HostCapabilities {
    HostCapabilities {
        window_suppression: true,
        fullscreen: true,
        maximize: true,
        native_sticky: true,
        above: true,
        ..HostCapabilities::default()
    }
}

fn composed_visibility_caps() -> HostCapabilities {
    HostCapabilities {
        window_suppression: true,
        maximize: false,
        ..HostCapabilities::default()
    }
}

fn seed_member(engine: &mut WorldEngine, window: &str) {
    engine.world.workspace.members.insert(
        WindowId(window.to_owned()),
        MemberState {
            home: home_key("out-a"),
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
}

#[test]
fn staged_selection_visibility_gates_win_over_contra() {
    // Show target on win-a: staged inventory/barrier lanes gate the
    // same Controlled target the clean intake authorizes, and the
    // excluded lane stays Untouched. The v4 intake stage the same
    // lanes before intake; no passed report is read here.
    let setup = |complete: bool, barrier: bool, managed: Option<bool>| {
        let mut engine =
            WorldEngine::new_test_bound_with_capabilities("gen-1", "adapter-1", selection_caps())
                .expect("generation");
        let mut window_fact = fact("win-a", "out-a", 0);
        window_fact.suppression_available = Some(true);
        window_fact.visibility.suppression_owned = Some(true);
        window_fact.managed = managed;
        let mut v4report = v4_report(1, vec![window_fact], Vec::new());
        v4report.inventory_complete = complete;
        v4report.gesture_barrier = barrier;
        stage_v4_ingested(&mut engine, &v4report);
        engine
            .world
            .workspace
            .mapping
            .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
        engine.tx(|tx| tx.build_staged_domains());
        seed_member(&mut engine, "win-a");
        engine.world.settlement.selection_targets.insert(
            WindowId("win-a".to_owned()),
            SelectionTarget {
                home: home_key("out-a"),
                shown: true,
                rev: 1,
            },
        );
        engine
    };
    // Clean staged inventory authorizes Controlled (positive control).
    let engine = setup(true, false, Some(true));
    let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
    engine.tx_ro(|tx| tx.decorate_selection_visibility(&BTreeSet::new(), &mut windows));
    let vis = windows[0].visibility.expect("clean visibility minted");
    assert!(vis.shown, "clean shows");
    assert_eq!(vis.revision, 1, "clean keeps the retained revision");
    assert!(!vis.fallback, "clean is not a fallback");
    assert_eq!(
        windows[0].visibility_authority,
        ScopeAuthority::Controlled,
        "clean Controlled"
    );
    // Staged gap holds with IncompleteInventory.
    let engine = setup(false, false, Some(true));
    let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
    engine.tx_ro(|tx| tx.decorate_selection_visibility(&BTreeSet::new(), &mut windows));
    assert_eq!(
        windows[0].visibility_authority,
        ScopeAuthority::Hold(HoldReason::IncompleteInventory),
        "gap holds"
    );
    // Staged barrier holds with GestureBarrier, and wins over a
    // simultaneous gap (reason precedence).
    for (complete, what) in [(true, "barrier"), (false, "barrier-over-gap")] {
        let engine = setup(complete, true, Some(true));
        let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
        engine.tx_ro(|tx| tx.decorate_selection_visibility(&BTreeSet::new(), &mut windows));
        assert_eq!(
            windows[0].visibility_authority,
            ScopeAuthority::Hold(HoldReason::GestureBarrier),
            "{what} precedence"
        );
    }
    // Excluded lane stays Untouched even when complete and unbarriered.
    let engine = setup(true, false, Some(false));
    let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
    engine.tx_ro(|tx| tx.decorate_selection_visibility(&BTreeSet::new(), &mut windows));
    assert_eq!(
        windows[0].visibility_authority,
        ScopeAuthority::Untouched,
        "excluded stays Untouched"
    );
}

#[test]
fn staged_sticky_visibility_gates_win_over_contra() {
    // Composed sticky show on win-a: retained provenance plus a
    // visible revision decorates Controlled when clean, holds on
    // staged gap/barrier lanes, and stays Untouched when excluded.
    // Null sticky/maximized facts are the contract-valid absent
    // values on this route (non-null sticky would hold admission).
    let setup = |complete: bool, barrier: bool, managed: Option<bool>| {
        let mut engine = WorldEngine::new_test_bound_with_capabilities(
            "gen-1",
            "adapter-1",
            composed_visibility_caps(),
        )
        .expect("generation");
        let mut window_fact = fact("win-a", "out-a", 0);
        window_fact.sticky = None;
        window_fact.maximized = None;
        window_fact.suppression_available = Some(true);
        window_fact.visibility.suppression_owned = Some(true);
        window_fact.managed = managed;
        let mut v4report = v4_report(1, vec![window_fact], Vec::new());
        v4report.inventory_complete = complete;
        v4report.gesture_barrier = barrier;
        stage_v4_ingested(&mut engine, &v4report);
        engine
            .world
            .workspace
            .mapping
            .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
        engine.tx(|tx| tx.build_staged_domains());
        seed_member(&mut engine, "win-a");
        engine
            .world
            .intent
            .restored_sticky
            .insert(WindowId("win-a".to_owned()), false);
        engine
            .world
            .intent
            .sticky_visible_rev
            .insert(WindowId("win-a".to_owned()), 4);
        engine
    };
    let engine = setup(true, false, Some(true));
    let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
    engine.tx_ro(|tx| tx.decorate_sticky_visibility(&BTreeSet::new(), &mut windows));
    let vis = windows[0].visibility.expect("clean visibility minted");
    assert!(vis.shown, "clean shows");
    assert_eq!(vis.revision, 4, "clean keeps the retained revision");
    assert!(!vis.fallback, "clean is not a fallback");
    assert_eq!(
        windows[0].visibility_authority,
        ScopeAuthority::Controlled,
        "clean Controlled"
    );
    let engine = setup(false, false, Some(true));
    let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
    engine.tx_ro(|tx| tx.decorate_sticky_visibility(&BTreeSet::new(), &mut windows));
    assert_eq!(
        windows[0].visibility_authority,
        ScopeAuthority::Hold(HoldReason::IncompleteInventory),
        "gap holds"
    );
    for (complete, what) in [(true, "barrier"), (false, "barrier-over-gap")] {
        let engine = setup(complete, true, Some(true));
        let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
        engine.tx_ro(|tx| tx.decorate_sticky_visibility(&BTreeSet::new(), &mut windows));
        assert_eq!(
            windows[0].visibility_authority,
            ScopeAuthority::Hold(HoldReason::GestureBarrier),
            "{what} precedence"
        );
    }
    let engine = setup(true, false, Some(false));
    let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
    engine.tx_ro(|tx| tx.decorate_sticky_visibility(&BTreeSet::new(), &mut windows));
    assert_eq!(
        windows[0].visibility_authority,
        ScopeAuthority::Untouched,
        "excluded stays Untouched"
    );
}

fn sticky_binding(engine: &mut WorldEngine, window: &str, home: &DomainKey, command_seq: u64) {
    engine.world.settlement.retained_states.insert(
        (WindowId(window.to_owned()), StateProperty::Sticky),
        RetainedStateBinding {
            target: RetainedStateTarget {
                window: WindowId(window.to_owned()),
                property: StateProperty::Sticky,
                value: true,
                revision: 1,
            },
            pending: None,
            spent: false,
            disposition: AttemptOutcome::Unattempted,
            issued_obs: 0,
            meta: crate::world_state::StateBindingMeta::Sticky(
                crate::world_state::NativeStickyMeta {
                    command_seq: Some(command_seq),
                    prior_saved: None,
                    prior_restored_sticky: None,
                    prior_restored_floats: false,
                    prior_live_rule_only_sticky: false,
                    prior_float: false,
                    home: home.clone(),
                    dest: home.clone(),
                    requested: false,
                    requested_save: Some(IntentData::new(None, None)),
                    is_toggle_float_clear: false,
                    followup_done: false,
                },
            ),
        },
    );
}

fn maximize_binding(engine: &mut WorldEngine, window: &str, home: &DomainKey, command_seq: u64) {
    engine.world.settlement.retained_states.insert(
        (WindowId(window.to_owned()), StateProperty::Maximized),
        RetainedStateBinding {
            target: RetainedStateTarget {
                window: WindowId(window.to_owned()),
                property: StateProperty::Maximized,
                value: true,
                revision: 1,
            },
            pending: None,
            spent: false,
            disposition: AttemptOutcome::Unattempted,
            issued_obs: 0,
            meta: crate::world_state::StateBindingMeta::Maximize(
                crate::world_state::NativeMaximizeMeta {
                    command_seq,
                    home: home.clone(),
                    clear_fullscreen: false,
                },
            ),
        },
    );
}

#[test]
fn staged_native_sticky_state_gates_win_over_contra() {
    let setup = |complete: bool, barrier: bool, managed: Option<bool>| {
        let mut engine = engine_settle();
        let mut window_fact = fact("win-a", "out-a", 0);
        window_fact.managed = managed;
        let mut v4report = v4_report(1, vec![window_fact], Vec::new());
        v4report.inventory_complete = complete;
        v4report.gesture_barrier = barrier;
        stage_v4_ingested(&mut engine, &v4report);
        seed_readable_domain(&mut engine, "win-a");
        seed_member(&mut engine, "win-a");
        sticky_binding(&mut engine, "win-a", &home_key("out-a"), 7);
        engine
    };
    // Clean staged inventory authorizes Controlled (positive control).
    let engine = setup(true, false, Some(true));
    let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
    engine.tx_ro(|tx| tx.decorate_native_sticky_state(&BTreeSet::new(), &mut windows));
    let row = windows[0]
        .state
        .iter()
        .find(|row| row.property == StateProperty::Sticky)
        .expect("clean row minted");
    assert!(row.value, "clean keeps the retained value");
    assert_eq!(
        row.authority,
        ScopeAuthority::Controlled,
        "clean Controlled"
    );
    assert_eq!(row.command_seq, Some(7));
    // Staged gap holds with IncompleteInventory.
    let engine = setup(false, false, Some(true));
    let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
    engine.tx_ro(|tx| tx.decorate_native_sticky_state(&BTreeSet::new(), &mut windows));
    let row = windows[0]
        .state
        .iter()
        .find(|row| row.property == StateProperty::Sticky)
        .expect("gap row minted");
    assert_eq!(
        row.authority,
        ScopeAuthority::Hold(HoldReason::IncompleteInventory),
        "gap holds"
    );
    // Staged barrier holds with GestureBarrier, and wins over a
    // simultaneous gap (reason precedence).
    for (complete, what) in [(true, "barrier"), (false, "barrier-over-gap")] {
        let engine = setup(complete, true, Some(true));
        let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
        engine.tx_ro(|tx| tx.decorate_native_sticky_state(&BTreeSet::new(), &mut windows));
        let row = windows[0]
            .state
            .iter()
            .find(|row| row.property == StateProperty::Sticky)
            .expect("barrier row minted");
        assert_eq!(
            row.authority,
            ScopeAuthority::Hold(HoldReason::GestureBarrier),
            "{what} precedence"
        );
    }
    // Excluded lane stays Untouched even when complete and unbarriered.
    let engine = setup(true, false, Some(false));
    let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
    engine.tx_ro(|tx| tx.decorate_native_sticky_state(&BTreeSet::new(), &mut windows));
    let row = windows[0]
        .state
        .iter()
        .find(|row| row.property == StateProperty::Sticky)
        .expect("excluded row minted");
    assert_eq!(
        row.authority,
        ScopeAuthority::Untouched,
        "excluded stays Untouched"
    );
}

#[test]
fn staged_native_maximize_state_gates_win_over_contra() {
    let setup = |complete: bool, barrier: bool, managed: Option<bool>| {
        let mut engine = engine_settle();
        let mut window_fact = fact("win-a", "out-a", 0);
        window_fact.managed = managed;
        let mut v4report = v4_report(1, vec![window_fact], Vec::new());
        v4report.inventory_complete = complete;
        v4report.gesture_barrier = barrier;
        stage_v4_ingested(&mut engine, &v4report);
        seed_readable_domain(&mut engine, "win-a");
        seed_member(&mut engine, "win-a");
        maximize_binding(&mut engine, "win-a", &home_key("out-a"), 7);
        engine
    };
    // Clean staged inventory authorizes Controlled (positive control).
    let engine = setup(true, false, Some(true));
    let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
    engine.tx_ro(|tx| tx.decorate_native_maximize_state(&BTreeSet::new(), &mut windows));
    let row = windows[0]
        .state
        .iter()
        .find(|row| row.property == StateProperty::Maximized)
        .expect("clean row minted");
    assert!(row.value, "clean keeps the retained value");
    assert_eq!(
        row.authority,
        ScopeAuthority::Controlled,
        "clean Controlled"
    );
    assert_eq!(row.command_seq, Some(7));
    // Staged gap holds with IncompleteInventory.
    let engine = setup(false, false, Some(true));
    let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
    engine.tx_ro(|tx| tx.decorate_native_maximize_state(&BTreeSet::new(), &mut windows));
    let row = windows[0]
        .state
        .iter()
        .find(|row| row.property == StateProperty::Maximized)
        .expect("gap row minted");
    assert_eq!(
        row.authority,
        ScopeAuthority::Hold(HoldReason::IncompleteInventory),
        "gap holds"
    );
    // Staged barrier holds with GestureBarrier, and wins over a
    // simultaneous gap (reason precedence).
    for (complete, what) in [(true, "barrier"), (false, "barrier-over-gap")] {
        let engine = setup(complete, true, Some(true));
        let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
        engine.tx_ro(|tx| tx.decorate_native_maximize_state(&BTreeSet::new(), &mut windows));
        let row = windows[0]
            .state
            .iter()
            .find(|row| row.property == StateProperty::Maximized)
            .expect("barrier row minted");
        assert_eq!(
            row.authority,
            ScopeAuthority::Hold(HoldReason::GestureBarrier),
            "{what} precedence"
        );
    }
    // Excluded lane stays Untouched even when complete and unbarriered.
    let engine = setup(true, false, Some(false));
    let mut windows = vec![desire_row("win-a", "out-a", "ws-1")];
    engine.tx_ro(|tx| tx.decorate_native_maximize_state(&BTreeSet::new(), &mut windows));
    let row = windows[0]
        .state
        .iter()
        .find(|row| row.property == StateProperty::Maximized)
        .expect("excluded row minted");
    assert_eq!(
        row.authority,
        ScopeAuthority::Untouched,
        "excluded stays Untouched"
    );
}

#[test]
fn staged_above_suspends_focused_fullscreen_scope() {
    // Clean: the same staged fullscreen fact as the suspended leg,
    // but with no focus, so no scope suspends. The healthy float
    // acquires a Controlled Above true (positive control). Focus is
    // the only difference between the legs.
    let mut engine = engine_settle();
    let mut full = fact("win-full", "out-a", 300);
    full.fullscreen = Some(true);
    let mut v4report = v4_report(1, vec![fact("win-a", "out-a", 0), full], Vec::new());
    v4report.inventory_complete = true;
    v4report.focused_global = String::new();
    v4report.foreground_known = true;
    stage_v4_ingested(&mut engine, &v4report);
    seed_readable_domain(&mut engine, "win-a");
    // Same homing seed as the suspended leg: identical staged
    // homing on both engines, only the focus differs.
    engine
        .world
        .staged
        .homing
        .insert(WindowId("win-full".to_owned()), home_key("out-a"));
    engine.world.workspace.members.insert(
        WindowId("win-a".to_owned()),
        MemberState {
            home: home_key("out-a"),
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
    let mut windows = vec![
        {
            let mut row = desire_row("win-a", "out-a", "ws-1");
            row.floating = true;
            row
        },
        desire_row("win-full", "out-a", "ws-1"),
    ];
    engine.tx(|tx| tx.reconcile_and_decorate_native_above_state(&BTreeSet::new(), &mut windows));
    assert!(
        engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-a".to_owned()), StateProperty::Above)),
        "clean float acquires"
    );
    let row = windows[0]
        .state
        .iter()
        .find(|row| row.property == StateProperty::Above)
        .expect("above row minted");
    assert!(row.value);
    assert_eq!(row.authority, ScopeAuthority::Controlled);
    // Suspended: staged focused fullscreen on the same scope blocks the
    // float acquire with no binding and no row.
    let mut engine = engine_settle();
    let mut full = fact("win-full", "out-a", 300);
    full.fullscreen = Some(true);
    let mut v4report = v4_report(1, vec![fact("win-a", "out-a", 0), full], Vec::new());
    v4report.inventory_complete = true;
    v4report.focused_global = "win-full".to_owned();
    v4report.foreground_known = true;
    stage_v4_ingested(&mut engine, &v4report);
    seed_readable_domain(&mut engine, "win-a");
    // TEST-ONLY homing seed: the focused fullscreen lifetime homes on
    // the same staged scope as the float candidate.
    engine
        .world
        .staged
        .homing
        .insert(WindowId("win-full".to_owned()), home_key("out-a"));
    engine.world.workspace.members.insert(
        WindowId("win-a".to_owned()),
        MemberState {
            home: home_key("out-a"),
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
    let mut windows = vec![
        {
            let mut row = desire_row("win-a", "out-a", "ws-1");
            row.floating = true;
            row
        },
        desire_row("win-full", "out-a", "ws-1"),
    ];
    engine.tx(|tx| tx.reconcile_and_decorate_native_above_state(&BTreeSet::new(), &mut windows));
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .contains_key(&(WindowId("win-a".to_owned()), StateProperty::Above)),
        "suspended scope mints nothing"
    );
    assert!(
        windows[0]
            .state
            .iter()
            .all(|row| row.property != StateProperty::Above),
        "suspended scope publishes no row"
    );
}

#[test]
fn staged_above_health_fallback_holds_rows_over_contra() {
    // Producer-owned Above false binding on the float candidate: the
    // staged health lanes decide the row authority on the v4 intake.
    // The binding is observation-only seeded (Unattempted, unlatched)
    // so only decoration asserts.
    let setup = |complete: bool, barrier: bool, managed: Option<bool>| {
        let mut engine = engine_settle();
        let mut window_fact = fact("win-a", "out-a", 0);
        window_fact.managed = managed;
        // A retained false target publishes Controlled only while
        // the native fact still reads above=true (direction-symmetric
        // stack gate); the seeded false binding is that release.
        window_fact.above = Some(true);
        let mut v4report = v4_report(1, vec![window_fact], Vec::new());
        v4report.inventory_complete = complete;
        v4report.gesture_barrier = barrier;
        v4report.focused_global = String::new();
        v4report.foreground_known = false;
        stage_v4_ingested(&mut engine, &v4report);
        seed_readable_domain(&mut engine, "win-a");
        seed_member(&mut engine, "win-a");
        engine.world.settlement.retained_states.insert(
            (WindowId("win-a".to_owned()), StateProperty::Above),
            RetainedStateBinding {
                target: RetainedStateTarget {
                    window: WindowId("win-a".to_owned()),
                    property: StateProperty::Above,
                    value: false,
                    revision: 1,
                },
                pending: None,
                spent: false,
                disposition: AttemptOutcome::Unattempted,
                issued_obs: 0,
                meta: crate::world_state::StateBindingMeta::Above(
                    crate::world_state::NativeAboveMeta {
                        home: home_key("out-a"),
                        latched: false,
                    },
                ),
            },
        );
        engine
    };
    let float_row = || {
        let mut row = desire_row("win-a", "out-a", "ws-1");
        row.floating = true;
        row
    };
    // Clean staged inventory: the healthy binding publishes
    // Controlled false (positive control).
    let mut engine = setup(true, false, Some(true));
    let mut windows = vec![float_row()];
    engine.tx(|tx| tx.reconcile_and_decorate_native_above_state(&BTreeSet::new(), &mut windows));
    let row = windows[0]
        .state
        .iter()
        .find(|row| row.property == StateProperty::Above)
        .expect("clean row minted");
    assert!(!row.value, "clean keeps the retained value");
    assert_eq!(
        row.authority,
        ScopeAuthority::Controlled,
        "clean Controlled"
    );
    assert_eq!(row.command_seq, None);
    // Staged gap holds with IncompleteInventory.
    let mut engine = setup(false, false, Some(true));
    let mut windows = vec![float_row()];
    engine.tx(|tx| tx.reconcile_and_decorate_native_above_state(&BTreeSet::new(), &mut windows));
    let row = windows[0]
        .state
        .iter()
        .find(|row| row.property == StateProperty::Above)
        .expect("gap row minted");
    assert_eq!(
        row.authority,
        ScopeAuthority::Hold(HoldReason::IncompleteInventory),
        "gap holds"
    );
    // Staged barrier holds with GestureBarrier, and wins over a
    // simultaneous gap (reason precedence).
    for (complete, what) in [(true, "barrier"), (false, "barrier-over-gap")] {
        let mut engine = setup(complete, true, Some(true));
        let mut windows = vec![float_row()];
        engine
            .tx(|tx| tx.reconcile_and_decorate_native_above_state(&BTreeSet::new(), &mut windows));
        let row = windows[0]
            .state
            .iter()
            .find(|row| row.property == StateProperty::Above)
            .expect("barrier row minted");
        assert_eq!(
            row.authority,
            ScopeAuthority::Hold(HoldReason::GestureBarrier),
            "{what} precedence"
        );
    }
    // Excluded lane stays Untouched even when complete and unbarriered.
    let mut engine = setup(true, false, Some(false));
    let mut windows = vec![float_row()];
    engine.tx(|tx| tx.reconcile_and_decorate_native_above_state(&BTreeSet::new(), &mut windows));
    let row = windows[0]
        .state
        .iter()
        .find(|row| row.property == StateProperty::Above)
        .expect("excluded row minted");
    assert_eq!(
        row.authority,
        ScopeAuthority::Untouched,
        "excluded stays Untouched"
    );
}

#[test]
fn staged_native_sticky_followup_uses_staged_gates_and_original_seq() {
    // Spent Applied off-binding awaiting its followup: the staged
    // lanes decide completion. The unfinished binding and prior
    // sticky provenance stand in for an earlier OFF producer.
    let setup = |complete: bool, sticky: Option<bool>| {
        let mut engine = engine_settle();
        let mut window_fact = fact("win-a", "out-a", 0);
        window_fact.sticky = sticky;
        let mut v4report = v4_report(1, vec![window_fact], Vec::new());
        v4report.inventory_complete = complete;
        stage_v4_ingested(&mut engine, &v4report);
        seed_readable_domain(&mut engine, "win-a");
        seed_member(&mut engine, "win-a");
        let home = home_key("out-a");
        engine
            .world
            .workspace
            .mapping
            .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
        engine.world.floating_scopes.insert(home.clone());
        engine
            .world
            .intent
            .restored_sticky
            .insert(WindowId("win-a".to_owned()), false);
        engine
            .world
            .workspace
            .members
            .get_mut(&WindowId("win-a".to_owned()))
            .expect("member")
            .floating = true;
        engine.world.settlement.retained_states.insert(
            (WindowId("win-a".to_owned()), StateProperty::Sticky),
            RetainedStateBinding {
                target: RetainedStateTarget {
                    window: WindowId("win-a".to_owned()),
                    property: StateProperty::Sticky,
                    value: false,
                    revision: 1,
                },
                pending: None,
                spent: true,
                disposition: AttemptOutcome::Applied,
                issued_obs: 0,
                meta: crate::world_state::StateBindingMeta::Sticky(
                    crate::world_state::NativeStickyMeta {
                        command_seq: Some(7),
                        prior_saved: None,
                        prior_restored_sticky: None,
                        prior_restored_floats: false,
                        prior_live_rule_only_sticky: false,
                        prior_float: false,
                        home: home.clone(),
                        dest: home.clone(),
                        requested: false,
                        requested_save: Some(IntentData::new(None, None)),
                        is_toggle_float_clear: false,
                        followup_done: false,
                    },
                ),
            },
        );
        (engine, v4report)
    };
    let done = |engine: &WorldEngine| {
        engine
            .world
            .settlement
            .retained_states
            .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
            .expect("binding retained")
            .sticky_meta()
            .expect("sticky meta")
            .followup_done
    };
    // Staged gap retains proof and sticky provenance.
    let (mut engine, _staged) = setup(false, Some(false));
    engine.tx(|tx| tx.run_native_sticky_followups(&BTreeSet::new()));
    assert!(!done(&engine), "staged gap holds");
    // Staged restick retains proof while the current fact is sticky.
    let (mut engine, _staged) = setup(true, Some(true));
    engine.tx(|tx| tx.run_native_sticky_followups(&BTreeSet::new()));
    assert!(!done(&engine), "staged restick holds");
    // Staged complete with a fresh non-sticky fact finishes the
    // followup (positive control).
    let (mut engine, _staged) = setup(true, Some(false));
    engine.tx(|tx| tx.run_native_sticky_followups(&BTreeSet::new()));
    assert!(done(&engine), "staged complete finishes the followup");
    assert!(
        !engine
            .world
            .intent
            .restored_sticky
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert_eq!(engine.world.command_highwater, Some(7));
    assert!(
        !engine
            .world
            .intent
            .intent_desired
            .contains_key(&WindowId("win-a".to_owned()))
    );
    assert!(engine.world.command_result.is_none());
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId("win-a".to_owned()), StateProperty::Sticky))
        .expect("binding retained");
    assert_eq!(binding.target.revision, 1);
    assert_eq!(
        binding.sticky_meta().expect("sticky meta").command_seq,
        Some(7)
    );
}

/// v4-staged proven-refusal rollback: `run_native_sticky_followups` driven
/// directly off a v4 capture restores the exact pre-command runtime, stores
/// one explicit null clear for a prior-less producer, and leaves the original
/// producer seq/revision untouched under a distinct followup issue.
/// Held scopes and incomplete inventory retain proof with no write.
#[test]
fn v4_staged_native_sticky_refused_proven_rolls_back_with_original_seq() {
    let win = WindowId("win-a".to_owned());
    let home = home_key("out-a");
    let setup = || {
        let mut engine = engine_settle();
        let v4report = v4_report(1, vec![fact("win-a", "out-a", 0)], Vec::new());
        stage_v4_ingested(&mut engine, &v4report);
        engine
            .world
            .workspace
            .mapping
            .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
        seed_readable_domain(&mut engine, "win-a");
        seed_member(&mut engine, "win-a");
        // Runtime after an ON producer from a tiled base.
        engine
            .world
            .intent
            .restored_sticky
            .insert(win.clone(), false);
        engine
            .world
            .intent
            .intent_desired
            .insert(win.clone(), Some(IntentData::new(Some(true), Some(false))));
        let member = engine
            .world
            .workspace
            .members
            .get_mut(&win)
            .expect("member seeded");
        member.floating = true;
        engine.world.settlement.retained_states.insert(
            (win.clone(), StateProperty::Sticky),
            RetainedStateBinding {
                target: RetainedStateTarget {
                    window: win.clone(),
                    property: StateProperty::Sticky,
                    value: true,
                    revision: 1,
                },
                pending: None,
                spent: true,
                disposition: AttemptOutcome::RefusedProven,
                issued_obs: 0,
                meta: crate::world_state::StateBindingMeta::Sticky(
                    crate::world_state::NativeStickyMeta {
                        command_seq: Some(7),
                        prior_saved: None,
                        prior_restored_sticky: None,
                        prior_restored_floats: false,
                        prior_live_rule_only_sticky: false,
                        prior_float: false,
                        home: home.clone(),
                        dest: home.clone(),
                        requested: true,
                        requested_save: Some(IntentData::new(Some(true), Some(false))),
                        is_toggle_float_clear: false,
                        followup_done: false,
                    },
                ),
            },
        );
        engine
    };
    let binding_of = |engine: &WorldEngine| {
        engine
            .world
            .settlement
            .retained_states
            .get(&(win.clone(), StateProperty::Sticky))
            .expect("binding retained")
            .clone()
    };
    // Held home retains proof with no write and no runtime change.
    let mut held_engine = setup();
    let mut held = BTreeSet::new();
    held.insert(home.clone());
    held_engine.tx(|tx| tx.run_native_sticky_followups(&held));
    let held_binding = binding_of(&held_engine);
    assert!(!held_binding.sticky_meta().expect("meta").followup_done);
    assert_eq!(
        held_engine
            .world
            .intent
            .intent_desired
            .get(&win)
            .and_then(|e| e.as_ref()),
        Some(&IntentData::new(Some(true), Some(false))),
        "held retains proof with no write"
    );
    assert!(held_engine.world.intent.restored_sticky.contains_key(&win));
    // Incomplete inventory retains proof the same way.
    let mut gapped_engine = setup();
    std::sync::Arc::make_mut(&mut gapped_engine.world.staged.observation).inventory_complete =
        false;
    gapped_engine.tx(|tx| tx.run_native_sticky_followups(&BTreeSet::new()));
    let gapped_binding = binding_of(&gapped_engine);
    assert!(!gapped_binding.sticky_meta().expect("meta").followup_done);
    assert_eq!(
        gapped_engine
            .world
            .intent
            .intent_desired
            .get(&win)
            .and_then(|e| e.as_ref()),
        Some(&IntentData::new(Some(true), Some(false))),
        "gap retains proof with no write"
    );
    // Healthy run: prior runtime restored through fresh restage.
    let mut engine = setup();
    engine.tx(|tx| tx.run_native_sticky_followups(&BTreeSet::new()));
    let binding = binding_of(&engine);
    let meta = binding.sticky_meta().expect("meta");
    assert!(meta.followup_done);
    assert!(!engine.world.intent.restored_sticky.contains_key(&win));
    assert!(!engine.world.intent.restored_floats.contains(&win));
    let member = engine.world.workspace.members.get(&win).expect("member");
    assert_eq!(member.home, home);
    assert!(!member.floating);
    assert_eq!(
        engine.tx_ro(|tx| tx.staged_homing(&win)).as_ref(),
        Some(&home)
    );
    // Prior-less producer: retained desire holds an explicit null clear.
    assert_eq!(
        engine.world.intent.intent_desired.get(&win),
        Some(&None),
        "prior-less rollback stores explicit clear"
    );
    // Original producer identity untouched by the distinct issue.
    assert_eq!(binding.target.revision, 1);
    assert_eq!(meta.command_seq, Some(7));
    // Exactly-once retained target: a second run writes nothing new.
    engine.tx(|tx| tx.run_native_sticky_followups(&BTreeSet::new()));
    assert_eq!(
        engine.world.intent.intent_desired.get(&win),
        Some(&None),
        "second run retains the clear"
    );
    assert_eq!(engine.world.intent.intent_desired.len(), 1);
}

#[test]
fn staged_frame_clock_drives_suppression_and_burst() {
    // Publish-driven: the staged source clock drives the tiled, float
    // token, and composed-overlay frame gates through `publish`, even
    // when the passed contra report carries a rearming clock. A caller
    // reverted to the passed-report clock would publish Controlled
    // under the contra clock, so these rows pin the staged input.
    // Retained seeds (frames, bursts, float target, composed bit) are
    // disclosed below; raw lanes sit on source reports pre-intake.
    let mut engine = engine();
    // Baseline: win-a tiles, win-b floats. The tiled row publishes
    // Controlled with its tile frame (positive unsuppressed
    // control); the float row carries no token yet.
    let mut base = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![
            fact("win-a", "out-a", 0),
            float_fact("win-b", "out-a", 100, 100),
        ],
        Vec::new(),
        Vec::new(),
    );
    base.monotonic_ms = 0;
    let first = match engine.handle_report(&base, &[]).0 {
        crate::world_run_v4::V4RunOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    let tile = first
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .expect("tiled baseline row")
        .effective_frame
        .expect("tiled baseline frame");
    assert_eq!(
        first
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-a")
            .expect("tiled baseline row")
            .frame_authority,
        ScopeAuthority::Controlled,
        "baseline publishes Controlled"
    );
    let float_row = first
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-b")
        .expect("float baseline row");
    assert!(float_row.floating, "win-b floats at baseline");
    assert_eq!(
        float_row.frame_operation, None,
        "baseline carries no float token"
    );
    let float_home = float_row.workspace.clone();
    // Retained float placement for the token lane: the desired
    // target is the seeded rect below, independent of the
    // (tokenless) baseline.
    let float_target = rect(100, 100, 200, 200);
    // Mismatched readbacks: the staged facts sit away from every
    // desired target so the seeded memories stay applicable.
    let mut fa = fact("win-a", "out-a", 0);
    fa.rect = Some(rect(10, 0, 40, 90));
    let mut fb = float_fact("win-b", "out-a", 100, 100);
    fb.rect = Some(rect(110, 110, 200, 200));
    let observed_a = rect(10, 0, 40, 90);
    let observed_b = rect(110, 110, 200, 200);
    let stage_source = |engine: &mut WorldEngine, clock: u64| {
        let mut v4report = v4_report(2, vec![fa.clone(), fb.clone()], Vec::new());
        v4report.inventory_complete = true;
        v4report.monotonic_ms = clock;
        stage_v4_ingested(engine, &v4report);
        assert_eq!(
            engine.world.staged.observation.monotonic_ms, clock,
            "staged clock stages"
        );
        // Rebuild domains against the converged mapping (same shape
        // as the accepted baseline) so `publish_v4` resolves sessions.
        engine.tx(|tx| tx.build_staged_domains());
        v4report
    };
    // Staged 1200 sits 200ms after the seeded failure: inside the
    // 1000ms backoff on both lanes. The contra 5000 sits
    // outside, so a passed-report clock would not suppress.
    let staged = stage_source(&mut engine, 1200);
    let id_a = WindowId("win-a".to_owned());
    let id_b = WindowId("win-b".to_owned());
    engine.world.settlement.frames.insert(
        id_a.clone(),
        crate::world_frames::FrameMemory {
            desired: tile,
            observed: observed_a,
            failures: 1,
            last_ms: 1000,
            clamped: false,
        },
    );
    engine.world.settlement.frames.insert(
        id_b.clone(),
        crate::world_frames::FrameMemory {
            desired: float_target,
            observed: observed_b,
            failures: 1,
            last_ms: 1000,
            clamped: false,
        },
    );
    engine
        .world
        .settlement
        .retained_floats
        .push(crate::world_engine::RetainedFloat {
            operation_id: "op-9".to_owned(),
            command_seq: 9,
            window: id_b.clone(),
            target: float_target,
            source: None,
            output: OutputId("out-a".to_owned()),
            workspace: float_home,
            pending: None,
        });
    let mut contra = staged.clone();
    contra.monotonic_ms = 5000;
    let reply = engine.tx(|tx| {
        tx.publish_v4(
            crate::world_publish_v4::PublishEnvelopeV4 {
                adapter_incarnation: "adapter-1".to_owned(),
                request_id: contra.request_id.clone(),
                observation_seq: contra.observation_seq,
                command_consumed: false,
                issuing_revision: tx.world.state_revision + 1,
            },
            None,
            Vec::new(),
            &BTreeSet::new(),
        )
    });
    let row_a = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .expect("published tiled row");
    assert_eq!(
        row_a.frame_authority,
        ScopeAuthority::Hold(HoldReason::ConstraintClamp),
        "staged 1200 suppresses tiled despite contra 5000"
    );
    assert_eq!(
        row_a.effective_frame,
        Some(tile),
        "suppressed desire stays intact"
    );
    let row_b = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-b")
        .expect("published float row");
    assert_eq!(
        row_b.frame_operation, None,
        "staged 1200 withholds the float token despite contra 5000"
    );
    assert_eq!(
        row_b.effective_frame,
        Some(float_target),
        "withheld float keeps its base frame"
    );
    // Staged 5000 re-arms both lanes: the tiled row publishes
    // Controlled and the float token rides again.
    let staged = stage_source(&mut engine, 5000);
    let mut contra = staged.clone();
    contra.monotonic_ms = 5000;
    let reply = engine.tx(|tx| {
        tx.publish_v4(
            crate::world_publish_v4::PublishEnvelopeV4 {
                adapter_incarnation: "adapter-1".to_owned(),
                request_id: contra.request_id.clone(),
                observation_seq: contra.observation_seq,
                command_consumed: false,
                issuing_revision: tx.world.state_revision + 1,
            },
            None,
            Vec::new(),
            &BTreeSet::new(),
        )
    });
    let row_a = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .expect("rearmed tiled row");
    assert_eq!(
        row_a.frame_authority,
        ScopeAuthority::Controlled,
        "staged 5000 re-arms tiled"
    );
    let row_b = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-b")
        .expect("rearmed float row");
    assert_eq!(
        row_b.frame_operation.as_deref(),
        Some("op-9"),
        "staged 5000 releases the float token"
    );
    // Composed-overlay lane: with native maximize unsupported the
    // retained bit selects the work-area frame. Same publish-driven
    // shape as above on a no-max engine with contract-valid null
    // sticky/maximized facts (a non-null sticky would hold admission
    // on this route, so the nulls are required, not incidental).
    let mut engine = WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            maximize: false,
            fullscreen: true,
            ..HostCapabilities::default()
        },
    )
    .expect("generation");
    let mut composed_fact = float_fact("win-c", "out-a", 300, 100);
    composed_fact.sticky = None;
    composed_fact.maximized = None;
    let mut base = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![composed_fact.clone()],
        Vec::new(),
        Vec::new(),
    );
    base.monotonic_ms = 0;
    let first = match engine.handle_report(&base, &[]).0 {
        crate::world_run_v4::V4RunOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    let baseline_row = first
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-c")
        .expect("overlay baseline row");
    assert!(baseline_row.floating, "win-c floats at baseline");
    engine
        .world
        .runtime
        .composed_maximized
        .insert(WindowId("win-c".to_owned()));
    let mut staged_fact = composed_fact.clone();
    staged_fact.rect = Some(rect(310, 110, 200, 200));
    let observed = rect(310, 110, 200, 200);
    let overlay = rect(0, 0, 800, 560);
    let stage_source = |engine: &mut WorldEngine, clock: u64| {
        let mut v4report = v4_report(2, vec![staged_fact.clone()], Vec::new());
        v4report.inventory_complete = true;
        v4report.monotonic_ms = clock;
        stage_v4_ingested(engine, &v4report);
        assert_eq!(
            engine.world.staged.observation.monotonic_ms, clock,
            "staged clock stages"
        );
        engine.tx(|tx| tx.build_staged_domains());
        v4report
    };
    let id = WindowId("win-c".to_owned());
    let staged = stage_source(&mut engine, 1200);
    engine.world.settlement.frames.insert(
        id.clone(),
        crate::world_frames::FrameMemory {
            desired: overlay,
            observed,
            failures: 1,
            last_ms: 1000,
            clamped: false,
        },
    );
    let mut contra = staged.clone();
    contra.monotonic_ms = 5000;
    let reply = engine.tx(|tx| {
        tx.publish_v4(
            crate::world_publish_v4::PublishEnvelopeV4 {
                adapter_incarnation: "adapter-1".to_owned(),
                request_id: contra.request_id.clone(),
                observation_seq: contra.observation_seq,
                command_consumed: false,
                issuing_revision: tx.world.state_revision + 1,
            },
            None,
            Vec::new(),
            &BTreeSet::new(),
        )
    });
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-c")
        .expect("published overlay row");
    assert_eq!(
        row.frame_authority,
        ScopeAuthority::Hold(HoldReason::ConstraintClamp),
        "staged 1200 suppresses the overlay despite contra 5000"
    );
    assert_eq!(
        row.effective_frame,
        Some(overlay),
        "suppressed overlay stays on the work area"
    );
    let staged = stage_source(&mut engine, 5000);
    let mut contra = staged.clone();
    contra.monotonic_ms = 5000;
    let reply = engine.tx(|tx| {
        tx.publish_v4(
            crate::world_publish_v4::PublishEnvelopeV4 {
                adapter_incarnation: "adapter-1".to_owned(),
                request_id: contra.request_id.clone(),
                observation_seq: contra.observation_seq,
                command_consumed: false,
                issuing_revision: tx.world.state_revision + 1,
            },
            None,
            Vec::new(),
            &BTreeSet::new(),
        )
    });
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-c")
        .expect("rearmed overlay row");
    assert_eq!(
        row.frame_authority,
        ScopeAuthority::Controlled,
        "staged 5000 re-arms the overlay"
    );
    // Burst family on the tiled lane: staged 1200 sits 200ms after the
    // last change (inside the 500ms quiet window) so the exhausted
    // budget holds; staged 2000 proves quiet and re-arms. The observed
    // frame stays away from the desired target throughout (continuous
    // burst, never an exact arrival).
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut base = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![fact("win-a", "out-a", 0)],
        Vec::new(),
        Vec::new(),
    );
    base.monotonic_ms = 0;
    let first = match engine.handle_report(&base, &[]).0 {
        crate::world_run_v4::V4RunOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    let tile = first
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .expect("tiled baseline row")
        .effective_frame
        .expect("tiled baseline frame");
    assert_eq!(
        first
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-a")
            .expect("tiled baseline row")
            .frame_authority,
        ScopeAuthority::Controlled,
        "baseline publishes Controlled"
    );
    let mut fa = fact("win-a", "out-a", 0);
    fa.rect = Some(rect(10, 0, 40, 90));
    let burst_observed = rect(10, 0, 40, 90);
    let id = WindowId("win-a".to_owned());
    let stage_source = |engine: &mut WorldEngine, clock: u64| {
        let mut v4report = v4_report(2, vec![fa.clone()], Vec::new());
        v4report.inventory_complete = true;
        v4report.monotonic_ms = clock;
        stage_v4_ingested(engine, &v4report);
        engine.tx(|tx| tx.build_staged_domains());
        v4report
    };
    let staged = stage_source(&mut engine, 1200);
    engine.world.settlement.frame_bursts.insert(
        id.clone(),
        crate::world_frames::FrameBurst {
            desired: tile,
            attempts: 2,
            observed: burst_observed,
            last_change_ms: 1000,
        },
    );
    let mut contra = staged.clone();
    contra.monotonic_ms = 2000;
    let reply = engine.tx(|tx| {
        tx.publish_v4(
            crate::world_publish_v4::PublishEnvelopeV4 {
                adapter_incarnation: "adapter-1".to_owned(),
                request_id: contra.request_id.clone(),
                observation_seq: contra.observation_seq,
                command_consumed: false,
                issuing_revision: tx.world.state_revision + 1,
            },
            None,
            Vec::new(),
            &BTreeSet::new(),
        )
    });
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .expect("published tiled row");
    assert_eq!(
        row.frame_authority,
        ScopeAuthority::Hold(HoldReason::ConstraintClamp),
        "staged 1200 holds the burst despite contra 2000"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&id)
            .expect("burst retained")
            .attempts,
        2,
        "held burst spends no budget"
    );
    // Proven quiet re-arms through the same publish path: the
    // budget resets and the row publishes Controlled.
    let staged = stage_source(&mut engine, 2000);
    let mut contra = staged.clone();
    contra.monotonic_ms = 2000;
    let reply = engine.tx(|tx| {
        tx.publish_v4(
            crate::world_publish_v4::PublishEnvelopeV4 {
                adapter_incarnation: "adapter-1".to_owned(),
                request_id: contra.request_id.clone(),
                observation_seq: contra.observation_seq,
                command_consumed: false,
                issuing_revision: tx.world.state_revision + 1,
            },
            None,
            Vec::new(),
            &BTreeSet::new(),
        )
    });
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-a")
        .expect("rearmed tiled row");
    assert_eq!(
        row.frame_authority,
        ScopeAuthority::Controlled,
        "staged 2000 re-arms the burst"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .frame_bursts
            .get(&id)
            .expect("burst retained")
            .attempts,
        0,
        "re-armed burst resets its budget"
    );
}

#[test]
fn staged_output_plan_follows_staged_screens() {
    let mut v4report = v4_report(1, Vec::new(), Vec::new());
    v4report.inventory_complete = true;
    let mut engine = engine();
    stage_v4_ingested(&mut engine, &v4report);
    // Staged screens win: the staged complete screen authorizes
    // with no hold (positive control).
    let rows = engine.tx(|tx| tx.plan_outputs_inner(None, &BTreeSet::new()));
    assert_eq!(rows.len(), 1, "staged screen plans");
    assert_eq!(rows[0].output.0, "out-a");
    assert_eq!(rows[0].hold, None, "clean staged screen holds nothing");
}

// 4b-2f closure: `note_focused_output` reads the staged capture on both
// intakes (no accepted-run proof). Source focus/screens sit on both source
// reports BEFORE intake; retained seeds are disclosed below (member home
// for win-a plus a prior last_output). The finish call position
// (pre-reconcile, before `reconcile_members`) is source-reviewed, not
// executed here: this test drives stage + the no-arg latch directly.
#[test]
fn staged_focused_output_latch_reads_staged_capture() {
    let mut subject = engine();
    // Retained seeds: win-a homes on out-a (so `core_homing` proves
    // genuine managed focus), win-new has no homing (a stealing
    // newcomer), and a prior latch predates every intake.
    subject.world.workspace.members.insert(
        WindowId("win-a".to_owned()),
        MemberState {
            home: home_key("out-a"),
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
    // Retained ring so `core_homing` resolves the home (fresh engines
    // carry no rings; the accepted run converges them pre-reconcile).
    subject
        .world
        .workspace
        .mapping
        .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
    subject.world.focus.fresh_focus.last_output = Some(OutputId("out-prior".to_owned()));
    // Genuine managed focus on a live screen latches, overwriting the
    // prior context.
    let mut v4report = v4_report(1, vec![fact("win-a", "out-a", 0)], Vec::new());
    v4report.focused_global = "win-a".to_owned();
    v4report.foreground_known = true;
    stage_v4_ingested(&mut subject, &v4report);
    assert_eq!(
        subject.world.staged.observation.focused_global, "win-a",
        "staged focus stages"
    );
    subject.tx(|tx| tx.note_focused_output());
    assert_eq!(
        subject.world.focus.fresh_focus.last_output,
        Some(OutputId("out-a".to_owned())),
        "genuine managed focus on a live screen latches"
    );
    // Unknown/newcomer focus (no retained homing) never overwrites.
    let mut v4report = v4_report(2, vec![fact("win-a", "out-a", 0)], Vec::new());
    v4report.focused_global = "win-new".to_owned();
    v4report.foreground_known = true;
    stage_v4_ingested(&mut subject, &v4report);
    subject.tx(|tx| tx.note_focused_output());
    assert_eq!(
        subject.world.focus.fresh_focus.last_output,
        Some(OutputId("out-a".to_owned())),
        "newcomer keeps the latch"
    );
    // Empty focus never overwrites.
    let mut v4report = v4_report(3, vec![fact("win-a", "out-a", 0)], Vec::new());
    v4report.focused_global = String::new();
    v4report.foreground_known = false;
    stage_v4_ingested(&mut subject, &v4report);
    subject.tx(|tx| tx.note_focused_output());
    assert_eq!(
        subject.world.focus.fresh_focus.last_output,
        Some(OutputId("out-a".to_owned())),
        "empty focus keeps the latch"
    );
    // Managed focus whose home left the live set never overwrites:
    // focus still names win-a, but only out-b stages live.
    let mut v4report = v4_report(4, vec![fact("win-a", "out-a", 0)], Vec::new());
    v4report.focused_global = "win-a".to_owned();
    v4report.foreground_known = true;
    v4report.screens = vec![screen("out-b", 800)];
    stage_v4_ingested(&mut subject, &v4report);
    subject.world.focus.fresh_focus.last_output = Some(OutputId("out-prior".to_owned()));
    subject.tx(|tx| tx.note_focused_output());
    assert_eq!(
        subject.world.focus.fresh_focus.last_output,
        Some(OutputId("out-prior".to_owned())),
        "absent live output keeps the latch"
    );
    // Prior memory survival without any latch ever firing: a fresh
    // engine holding only prior context keeps it through empty focus.
    let mut prior = engine();
    prior.world.focus.fresh_focus.last_output = Some(OutputId("out-prior".to_owned()));
    let mut v4report = v4_report(5, vec![fact("win-a", "out-a", 0)], Vec::new());
    v4report.focused_global = String::new();
    v4report.foreground_known = false;
    stage_v4_ingested(&mut prior, &v4report);
    prior.tx(|tx| tx.note_focused_output());
    assert_eq!(
        prior.world.focus.fresh_focus.last_output,
        Some(OutputId("out-prior".to_owned())),
        "prior memory survives empty focus"
    );
}

/// Unit 6 sub-increment 5a: stage one native lane through the real intake.
/// Source reports carry the native rows BEFORE staging on the v4 intake.
fn stage_native_5a(
    engine: &mut WorldEngine,
    seq: u64,
    native: Vec<NativeObservation>,
    views: Vec<ViewAttempt>,
    complete: bool,
) {
    let mut v4report = v4_report(seq, Vec::new(), Vec::new());
    v4report.inventory_complete = complete;
    v4report.native = native;
    v4report.view_attempts = views;
    stage_v4_ingested(engine, &v4report);
}

fn shared_host_engine_5a() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            ..Default::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("shared".to_owned()),
        )],
    )
    .expect("generation")
}

fn native_lane_5a(output: &str, order: Vec<&str>, current: &str) -> NativeObservation {
    NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: order.iter().map(|id| (*id).to_owned()).collect(),
        current_native: Some(current.to_owned()),
        occupancy: order
            .iter()
            .map(|id| NativeOccupancy {
                native: (*id).to_owned(),
                count: None,
            })
            .collect(),
        current_known: true,
        detached_current: None,
    }
}

#[test]
fn staged_native_completeness_echo_receipt_and_order_conflict() {
    // Eligible positive: a complete staged list proves the current
    // echo and the native-derived member receipt.
    let mut engine = engine_settle_host();
    engine
        .world
        .workspace
        .mapping
        .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
    engine.world.settlement.native_map.insert(
        ("out-a".to_owned(), "native-out-a-0".to_owned()),
        "ws-1".to_owned(),
    );
    stage_native_5a(&mut engine, 2, vec![native_row("out-a")], Vec::new(), true);
    assert!(
        engine.tx(|tx| tx.native_list_complete("out-a")),
        "complete list"
    );
    assert_eq!(
        engine.tx(|tx| tx.native_echo_for(&OutputId("out-a".to_owned()))),
        Some("ws-1".to_owned()),
        "staged current echo"
    );
    let mut receipt_fact = fact("win-a", "out-a", 0);
    receipt_fact.native_workspace =
        crate::world_report::NativeWorkspaceFact::Value("native-out-a-0".to_owned());
    assert_eq!(
        engine.tx(|tx| tx.effective_logical_receipt(&receipt_fact)),
        Some("ws-1".to_owned()),
        "staged member receipt"
    );
    // Negative: an unmapped current proves nothing on the same joins.
    stage_native_5a(
        &mut engine,
        3,
        vec![native_lane_5a(
            "out-a",
            vec!["native-unknown"],
            "native-unknown",
        )],
        Vec::new(),
        true,
    );
    assert_eq!(
        engine.tx(|tx| tx.native_echo_for(&OutputId("out-a".to_owned()))),
        None,
        "unknown current holds echo"
    );
    receipt_fact.native_workspace =
        crate::world_report::NativeWorkspaceFact::Value("native-unknown".to_owned());
    assert_eq!(
        engine.tx(|tx| tx.effective_logical_receipt(&receipt_fact)),
        None,
        "unmapped receipt holds"
    );
    // Negative: a staged inventory gap fails closed even with the
    // mapped rows restaged.
    stage_native_5a(&mut engine, 4, vec![native_row("out-a")], Vec::new(), false);
    assert!(
        !engine.tx(|tx| tx.native_list_complete("out-a")),
        "staged gap fails list"
    );
    assert_eq!(
        engine.tx(|tx| tx.native_echo_for(&OutputId("out-a".to_owned()))),
        None,
        "staged gap holds echo"
    );
    receipt_fact.native_workspace =
        crate::world_report::NativeWorkspaceFact::Value("native-out-a-0".to_owned());
    assert_eq!(
        engine.tx(|tx| tx.effective_logical_receipt(&receipt_fact)),
        None,
        "staged gap holds receipt"
    );
}

#[test]
fn staged_native_shared_order_conflict_current_vs_stale() {
    // Positive: first-appearance union across sorted outputs reverses
    // out-b's reported order, so the fresh snapshot is ambiguous.
    let mut engine = shared_host_engine_5a();
    let screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let mut v4report = report_v4_simple(2, screens, Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let conflict = vec![
        native_lane_5a("out-a", vec!["n1", "n2"], "n1"),
        native_lane_5a("out-b", vec!["n2", "n1"], "n2"),
    ];
    v4report.native = conflict;
    stage_v4_ingested(&mut engine, &v4report);
    assert!(
        engine.tx(|tx| tx.native_order_conflict()),
        "conflicting snapshot holds adoption"
    );
    // Negative: identical lists are consistent on the same screens.
    let mut engine = shared_host_engine_5a();
    let screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let mut v4report = report_v4_simple(2, screens, Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let aligned = vec![
        native_lane_5a("out-a", vec!["n1", "n2"], "n1"),
        native_lane_5a("out-b", vec!["n1", "n2"], "n1"),
    ];
    v4report.native = aligned;
    stage_v4_ingested(&mut engine, &v4report);
    assert!(
        !engine.tx(|tx| tx.native_order_conflict()),
        "aligned snapshot consistent"
    );
    // Negative: a staged inventory gap never conflicts even with the
    // conflicting rows restaged.
    let mut engine = shared_host_engine_5a();
    let screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let mut v4report = report_v4_simple(2, screens, Vec::new(), Vec::new(), Vec::new(), Vec::new());
    v4report.inventory_complete = false;
    let conflict = vec![
        native_lane_5a("out-a", vec!["n1", "n2"], "n1"),
        native_lane_5a("out-b", vec!["n2", "n1"], "n2"),
    ];
    v4report.native = conflict;
    stage_v4_ingested(&mut engine, &v4report);
    assert!(
        !engine.tx(|tx| tx.native_order_conflict()),
        "staged gap never conflicts"
    );
}

/// Unit 6 sub-increment 5a: creation correlation reads the staged raw
/// creation lane with the exact op/logical/output tuple, bounds the
/// attempt stamp against the staged receipt clock and the mint clock,
/// and never upgrades the latched first receipt.
fn stage_creation_5a(
    engine: &mut WorldEngine,
    seq: u64,
    attempts: Vec<NativeCreationAttempt>,
    monotonic_ms: u64,
) {
    let mut v4report = v4_report(seq, Vec::new(), Vec::new());
    v4report.monotonic_ms = monotonic_ms;
    v4report.native = vec![native_row("out-a")];
    v4report.creation_attempts = attempts;
    stage_v4_ingested(engine, &v4report);
}

fn retained_creation_5a(minted_ms: u64) -> crate::world_engine::RetainedNativeCreation {
    crate::world_engine::RetainedNativeCreation {
        operation_id: "op-c".to_owned(),
        logical_workspace: "ws-9".to_owned(),
        target_output: OutputId("out-a".to_owned()),
        order_before: vec!["native-out-a-0".to_owned()],
        minted_ms,
        pending: None,
        ambiguous: false,
    }
}

#[test]
fn ambiguous_native_creation_survives_screen_hold_but_not_departure() {
    let mut engine = engine_settle_host();
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    let mut creation = retained_creation_5a(0);
    creation.ambiguous = true;
    engine.world.settlement.retained_creations.push(creation);

    let mut held = v4_report(2, Vec::new(), Vec::new());
    held.screens.clear();
    held.held_screens.push(held_screen_row("out-a", 0));
    stage_v4_ingested(&mut engine, &held);
    engine.tx(|tx| tx.converge_native_pre());
    assert_eq!(engine.world.settlement.retained_creations.len(), 1);

    let mut departed = v4_report(3, Vec::new(), Vec::new());
    departed.screens = vec![screen("out-b", 0)];
    stage_v4_ingested(&mut engine, &departed);
    engine.tx(|tx| tx.converge_native_pre());
    assert!(engine.world.settlement.retained_creations.is_empty());
}

#[test]
fn staged_native_creation_exact_tuple_clocks_and_first_receipt() {
    // Eligible positive: the exact-tuple Accepted attempt inside both
    // clocks latches pending, and the unconsumed creation still reads
    // as a desire before settlement consumes the evidence.
    let mut engine = engine_settle_host();
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    engine.world.settlement.native_map.insert(
        ("out-a".to_owned(), "native-out-a-0".to_owned()),
        "ws-1".to_owned(),
    );
    engine
        .world
        .settlement
        .retained_creations
        .push(retained_creation_5a(10));
    let mut attempt = creation_row("op-c", "ws-9", "out-a");
    attempt.attempt_ms = 15;
    stage_creation_5a(&mut engine, 2, vec![attempt], 20);
    assert_eq!(
        engine.tx(|tx| tx.native_creation_desires()).len(),
        1,
        "desire"
    );
    engine.tx(|tx| tx.converge_native_pre());
    let retained = engine
        .world
        .settlement
        .retained_creations
        .first()
        .expect("creation");
    assert!(retained.pending.is_some(), "exact tuple latches");
    assert!(!retained.ambiguous, "in-bounds attempt clean");
    assert!(
        engine.tx(|tx| tx.native_creation_desires()).is_empty(),
        "consumed evidence leaves desires"
    );
    // A contradictory replay never upgrades the latched first
    // receipt: the second tuple latches ambiguity, pending stays.
    let mut replay = creation_row("op-c", "ws-9", "out-a");
    replay.attempt_ms = 16;
    replay.order_after = vec!["native-out-a-0".to_owned(), "native-out-a-9".to_owned()];
    stage_creation_5a(&mut engine, 3, vec![replay], 20);
    engine.tx(|tx| tx.converge_native_pre());
    let retained = engine
        .world
        .settlement
        .retained_creations
        .first()
        .expect("creation");
    assert!(retained.ambiguous, "replay latches ambiguity");
    assert_eq!(
        retained.pending.as_ref().map(|pending| pending.attempt_ms),
        Some(15),
        "first receipt never upgrades"
    );
    // Negative: a wrong-tuple row reads as absent, never latches.
    // Same eligible baseline as the positive (bound head, no unmapped
    // candidate) so absence proves the tuple, not a race hold.
    let mut engine = engine_settle_host();
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    engine.world.settlement.native_map.insert(
        ("out-a".to_owned(), "native-out-a-0".to_owned()),
        "ws-1".to_owned(),
    );
    engine
        .world
        .settlement
        .retained_creations
        .push(retained_creation_5a(10));
    let mut forged = creation_row("op-other", "ws-9", "out-a");
    forged.attempt_ms = 15;
    stage_creation_5a(&mut engine, 2, vec![forged], 20);
    engine.tx(|tx| tx.converge_native_pre());
    let retained = engine
        .world
        .settlement
        .retained_creations
        .first()
        .expect("creation");
    assert!(retained.pending.is_none(), "forged tuple absent");
    assert!(!retained.ambiguous, "forged tuple clean");
    // Negative: a stale stamp before the mint clock latches
    // ambiguity instead of proving the creation. Same eligible
    // baseline with no unmapped candidate: the positive above latches
    // clean at 15ms, so ambiguity is causal to the stamp.
    let mut engine = engine_settle_host();
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    engine.world.settlement.native_map.insert(
        ("out-a".to_owned(), "native-out-a-0".to_owned()),
        "ws-1".to_owned(),
    );
    engine
        .world
        .settlement
        .retained_creations
        .push(retained_creation_5a(10));
    let mut stale = creation_row("op-c", "ws-9", "out-a");
    stale.attempt_ms = 5;
    stage_creation_5a(&mut engine, 2, vec![stale], 20);
    engine.tx(|tx| tx.converge_native_pre());
    let retained = engine
        .world
        .settlement
        .retained_creations
        .first()
        .expect("creation");
    assert!(retained.pending.is_some(), "stale receipt latched");
    assert!(retained.ambiguous, "stale stamp ambiguous");
    // Negative: a future stamp past the staged receipt clock latches
    // ambiguity instead of proving the creation. Same eligible
    // baseline, so ambiguity is causal to the stamp.
    let mut engine = engine_settle_host();
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    engine.world.settlement.native_map.insert(
        ("out-a".to_owned(), "native-out-a-0".to_owned()),
        "ws-1".to_owned(),
    );
    engine
        .world
        .settlement
        .retained_creations
        .push(retained_creation_5a(10));
    let mut future = creation_row("op-c", "ws-9", "out-a");
    future.attempt_ms = 25;
    stage_creation_5a(&mut engine, 2, vec![future], 20);
    engine.tx(|tx| tx.converge_native_pre());
    let retained = engine
        .world
        .settlement
        .retained_creations
        .first()
        .expect("creation");
    assert!(retained.pending.is_some(), "future receipt latched");
    assert!(retained.ambiguous, "future stamp ambiguous");
}

fn seed_incomplete_creation_engine_5a() -> WorldEngine {
    let mut engine = engine_settle_host();
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    engine.world.settlement.native_map.insert(
        ("out-a".to_owned(), "native-out-a-0".to_owned()),
        "ws-1".to_owned(),
    );
    engine
        .world
        .settlement
        .retained_creations
        .push(retained_creation_5a(10));
    // A complete usable baseline latches readiness; the incomplete report
    // under test is a later topology readback, never the pre-ready bootstrap.
    let boot = host_report(
        1,
        vec![host_screen("out-a", 0, "a")],
        vec![host_native("out-a", &["native-out-a-0"], "native-out-a-0")],
        vec![host_fact("win-a", "out-a", 0, "native-out-a-0")],
        "",
        None,
    );
    host_accepted(&mut engine, &boot);
    engine
}

fn incomplete_creation_report_5a(seq: u64, order: &[&str]) -> WorldReportV4 {
    let mut report = host_report(
        seq,
        vec![host_screen("out-a", 0, "a")],
        vec![host_native("out-a", order, "native-out-a-0")],
        vec![host_fact("win-a", "out-a", 0, "native-out-a-0")],
        "",
        None,
    );
    report.inventory_complete = false;
    report.monotonic_ms = 20;
    report
}

#[test]
fn incomplete_native_creation_attempt_settles_on_later_complete_list() {
    // The adapter's one-shot attempt arrives on an incomplete-inventory
    // report and is drained from its pending lane there. Core must consume
    // the exact receipt anyway: the later complete list carries no repeated
    // receipt, so only that retained evidence can bind the created desktop
    // instead of republishing the spent authorization for a blind
    // re-execution (which the adapter no longer holds).
    let mut engine = seed_incomplete_creation_engine_5a();
    let order = ["native-out-a-0", "native-out-a-2"];
    let mut first = incomplete_creation_report_5a(2, &order);
    let mut attempt = creation_row("op-c", "ws-9", "out-a");
    attempt.order_after = order.iter().map(|id| (*id).to_owned()).collect();
    attempt.attempt_ms = 15;
    first.creation_attempts = vec![attempt];
    let first_reply = host_accepted(&mut engine, &first);
    assert!(
        first_reply
            .workspaces
            .iter()
            .all(|row| row.native_binding.as_deref() != Some("native-out-a-2")),
        "incomplete inventory never binds: {:?}",
        first_reply.workspaces
    );
    let mut second = host_report(
        3,
        vec![host_screen("out-a", 0, "a")],
        vec![host_native("out-a", &order, "native-out-a-0")],
        vec![host_fact("win-a", "out-a", 0, "native-out-a-0")],
        "",
        None,
    );
    second.monotonic_ms = 30;
    let settled = host_accepted(&mut engine, &second);
    let bound = settled
        .workspaces
        .iter()
        .find(|row| row.existence && row.native_binding.as_deref() == Some("native-out-a-2"));
    assert_eq!(
        bound.map(|row| row.id.as_str()),
        Some("ws-9"),
        "first exact receipt settles the later complete list: {:?}",
        settled.workspaces
    );
    assert!(
        settled.native_creations.is_empty(),
        "spent evidence is never republished: {:?}",
        settled.native_creations
    );
}

#[test]
fn changed_native_creation_replay_across_incomplete_boundary_holds() {
    // A changed replay for the same op across the incomplete boundary must
    // latch ambiguity without overwriting the first receipt. The replay names
    // a desktop the first receipt never claimed; settling it would bind a
    // fabricated mapping, so the hold is the only correct outcome.
    let mut engine = shared_host_engine_5a();
    for output in ["out-a", "out-b"] {
        engine.world.workspace.mapping.insert(
            output.to_owned(),
            vec!["ws-1".to_owned(), "ws-9".to_owned()],
        );
        engine
            .world
            .workspace
            .views
            .insert(output.to_owned(), "ws-1".to_owned());
        engine.world.settlement.native_map.insert(
            (output.to_owned(), "native-out-a-0".to_owned()),
            "ws-1".to_owned(),
        );
    }
    engine
        .world
        .settlement
        .retained_creations
        .push(retained_creation_5a(10));
    let boot = host_report(
        1,
        vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
        vec![
            host_native("out-a", &["native-out-a-0"], "native-out-a-0"),
            host_native("out-b", &["native-out-a-0"], "native-out-a-0"),
        ],
        vec![host_fact("win-a", "out-a", 0, "native-out-a-0")],
        "",
        None,
    );
    host_accepted(&mut engine, &boot);
    let mut first = incomplete_creation_report_5a(2, &["native-out-a-0", "native-out-a-1"]);
    first.screens = vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")];
    first.native = vec![
        host_native(
            "out-a",
            &["native-out-a-0", "native-out-a-1"],
            "native-out-a-0",
        ),
        host_native(
            "out-b",
            &["native-out-a-0", "native-out-a-1"],
            "native-out-a-0",
        ),
    ];
    let mut attempt = creation_row("op-c", "ws-9", "out-a");
    attempt.order_after = vec!["native-out-a-0".to_owned(), "native-out-a-1".to_owned()];
    attempt.created_native = Some("native-out-a-1".to_owned());
    attempt.attempt_ms = 15;
    first.creation_attempts = vec![attempt];
    host_accepted(&mut engine, &first);

    let mut replay = host_report(
        3,
        vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
        vec![
            host_native(
                "out-a",
                &["native-out-a-0", "native-out-a-2"],
                "native-out-a-0",
            ),
            host_native(
                "out-b",
                &["native-out-a-0", "native-out-a-2"],
                "native-out-a-0",
            ),
        ],
        vec![host_fact("win-a", "out-a", 0, "native-out-a-0")],
        "",
        None,
    );
    replay.monotonic_ms = 20;
    let mut changed = creation_row("op-c", "ws-9", "out-a");
    changed.order_after = vec!["native-out-a-0".to_owned(), "native-out-a-2".to_owned()];
    changed.created_native = Some("native-out-a-2".to_owned());
    changed.attempt_ms = 16;
    replay.creation_attempts = vec![changed];
    let held = host_accepted(&mut engine, &replay);
    assert!(
        held.workspaces
            .iter()
            .all(|row| row.native_binding.as_deref() != Some("native-out-a-2")),
        "changed replay never binds its fabricated id: {:?}",
        held.workspaces
    );
    let row = held
        .workspaces
        .iter()
        .find(|row| row.output.0 == "out-a" && row.id == "ws-9")
        .expect("pending logical publishes");
    assert_eq!(
        row.hold,
        Some(HoldReason::AmbiguousCreation),
        "changed evidence holds: {:?}",
        held.workspaces
    );
    assert!(
        held.native_creations.is_empty(),
        "ambiguous evidence carries no execution work: {:?}",
        held.native_creations
    );
    assert_eq!(
        engine
            .world
            .settlement
            .retained_creations
            .first()
            .and_then(|retained| retained.pending.as_ref())
            .and_then(|pending| pending.created_native.as_deref()),
        Some("native-out-a-1"),
        "the first receipt is never overwritten"
    );
}

#[test]
fn incomplete_future_native_creation_receipt_holds_after_clock_catches_up() {
    // The receipt is future at delivery on the incomplete report. Once the
    // complete list arrives the receipt clock has caught up, but invalid
    // timing must stay recorded: the late readback settles nothing and never
    // re-authorizes execution.
    let mut engine = seed_incomplete_creation_engine_5a();
    let order = ["native-out-a-0", "native-out-a-1"];
    let mut first = incomplete_creation_report_5a(2, &order);
    let mut future = creation_row("op-c", "ws-9", "out-a");
    future.order_after = order.iter().map(|id| (*id).to_owned()).collect();
    future.attempt_ms = 25;
    first.creation_attempts = vec![future];
    host_accepted(&mut engine, &first);
    let mut second = host_report(
        3,
        vec![host_screen("out-a", 0, "a")],
        vec![host_native("out-a", &order, "native-out-a-0")],
        vec![host_fact("win-a", "out-a", 0, "native-out-a-0")],
        "",
        None,
    );
    second.monotonic_ms = 30;
    let held = host_accepted(&mut engine, &second);
    assert!(
        held.workspaces
            .iter()
            .all(|row| row.native_binding.as_deref() != Some("native-out-a-1")),
        "caught-up clock never proves invalid timing: {:?}",
        held.workspaces
    );
    let row = held
        .workspaces
        .iter()
        .find(|row| row.output.0 == "out-a" && row.id == "ws-9")
        .expect("pending logical publishes");
    assert_eq!(
        row.hold,
        Some(HoldReason::AmbiguousCreation),
        "invalid timing holds: {:?}",
        held.workspaces
    );
    assert!(
        held.native_creations.is_empty(),
        "held evidence carries no execution work: {:?}",
        held.native_creations
    );
}

#[test]
fn staged_native_creation_hold_exact_tuple_and_unmapped_gate() {
    // Positive: an outstanding creation faces a fresh unmapped
    // staged candidate, so the row holds.
    let mut engine = engine_settle_host();
    engine
        .world
        .settlement
        .retained_creations
        .push(retained_creation_5a(0));
    stage_native_5a(&mut engine, 2, vec![native_row("out-a")], Vec::new(), true);
    assert!(
        engine.tx(|tx| tx.creation_hold_for("out-a", "ws-9")),
        "unmapped candidate holds"
    );
    // Exact tuple: neighbouring rows never hold.
    assert!(
        !engine.tx(|tx| tx.creation_hold_for("out-a", "ws-8")),
        "wrong logical free"
    );
    assert!(
        !engine.tx(|tx| tx.creation_hold_for("out-b", "ws-9")),
        "wrong output free"
    );
    // Negative: once the staged candidate binds, the hold clears.
    engine.world.settlement.native_map.insert(
        ("out-a".to_owned(), "native-out-a-0".to_owned()),
        "ws-9".to_owned(),
    );
    assert!(
        !engine.tx(|tx| tx.creation_hold_for("out-a", "ws-9")),
        "bound candidate frees"
    );
}

#[test]
fn staged_selection_native_proof_success_refusal_and_latched_hold() {
    // Positive: the staged current echo names the obligated home.
    let mut engine = engine_settle_host();
    seed_selection_binding(&mut engine, "op-4", false, &["out-a"]);
    engine
        .world
        .workspace
        .mapping
        .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
    engine.world.settlement.native_map.insert(
        ("out-a".to_owned(), "native-out-a-0".to_owned()),
        "ws-1".to_owned(),
    );
    stage_native_5a(&mut engine, 2, vec![native_row("out-a")], Vec::new(), true);
    engine.tx(|tx| tx.settle_selection_switch(None, None));
    assert_eq!(
        engine.world.settlement.switch_settled.len(),
        1,
        "staged echo proves"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .switch_settled
            .values()
            .next()
            .map(|event| event.outcome),
        Some(SwitchOutcome::Complete),
        "proven outcome"
    );
    // Negative: a staged gap holds the terminal with the binding kept.
    let mut engine = engine_settle_host();
    seed_selection_binding(&mut engine, "op-4", false, &["out-a"]);
    engine
        .world
        .workspace
        .mapping
        .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
    engine.world.settlement.native_map.insert(
        ("out-a".to_owned(), "native-out-a-0".to_owned()),
        "ws-1".to_owned(),
    );
    stage_native_5a(&mut engine, 2, vec![native_row("out-a")], Vec::new(), false);
    engine.tx(|tx| tx.settle_selection_switch(None, None));
    assert!(
        engine.world.settlement.switch_settled.is_empty()
            && engine
                .world
                .settlement
                .retained_selection
                .contains_key(&OutputId("out-a".to_owned())),
        "staged gap holds terminal"
    );
    // Proven refusal: the exact-tuple Refused attempt keeps its
    // readable preimage while the staged echo still names it.
    let mut engine = engine_settle_host();
    seed_selection_binding(&mut engine, "op-4", false, &["out-a"]);
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-2".to_owned()],
    );
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "n0".to_owned()), "ws-2".to_owned());
    let refused = ViewAttempt {
        operation_id: "op-4".to_owned(),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: "ws-1".to_owned(),
        disposition: FrameSetter::Refused,
        pre: Some(ViewRef::Native {
            output: OutputId("out-a".to_owned()),
            workspace: crate::ids::NativeWorkspaceId::parse("n0").expect("native id"),
        }),
        post: Some(ViewRef::Native {
            output: OutputId("out-a".to_owned()),
            workspace: crate::ids::NativeWorkspaceId::parse("n0").expect("native id"),
        }),
        baseline: None,
        attempt_ms: 7,
        post_member: None,
    };
    stage_native_5a(
        &mut engine,
        2,
        vec![native_lane_5a("out-a", vec!["n0"], "n0")],
        vec![refused.clone()],
        true,
    );
    engine.tx(|tx| tx.settle_selection_switch(None, None));
    assert_eq!(
        engine.world.settlement.switch_settled.len(),
        1,
        "refusal terminates"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .switch_settled
            .values()
            .next()
            .map(|event| event.outcome),
        Some(SwitchOutcome::CompletedWithFailures),
        "refused outcome"
    );
    // The identical refusal under a wrong operation never latches.
    let mut engine = engine_settle_host();
    seed_selection_binding(&mut engine, "op-4", false, &["out-a"]);
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-2".to_owned()],
    );
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "n0".to_owned()), "ws-2".to_owned());
    let mut forged = refused;
    forged.operation_id = "op-other".to_owned();
    stage_native_5a(
        &mut engine,
        2,
        vec![native_lane_5a("out-a", vec!["n0"], "n0")],
        vec![forged],
        true,
    );
    engine.tx(|tx| tx.settle_selection_feedback());
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .get(&OutputId("out-a".to_owned()))
            .expect("binding")
            .view_raw
            .is_empty(),
        "wrong-tuple source row never latches"
    );
    engine.tx(|tx| tx.settle_selection_switch(None, None));
    assert!(
        engine.world.settlement.switch_settled.is_empty()
            && engine
                .world
                .settlement
                .retained_selection
                .contains_key(&OutputId("out-a".to_owned())),
        "wrong-tuple source row holds"
    );
}

#[test]
fn selection_native_proof_fresh_fallback_scans_past_unrelated_first_view() {
    // The unlatched fresh proof must scan every canonical view arm for the
    // exact (op, output, workspace) tuple: an unrelated view reported first
    // cannot hide a later exact refusal. Regression for the find_map-then-
    // filter mistake that selected only the first view of any identity.
    let mut engine = engine_settle_host();
    seed_selection_binding(&mut engine, "op-4", false, &["out-a"]);
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-2".to_owned()],
    );
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "n0".to_owned()), "ws-2".to_owned());
    let exact = ViewAttempt {
        operation_id: "op-4".to_owned(),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: "ws-1".to_owned(),
        disposition: FrameSetter::Refused,
        pre: Some(ViewRef::Native {
            output: OutputId("out-a".to_owned()),
            workspace: crate::ids::NativeWorkspaceId::parse("n0").expect("native id"),
        }),
        post: Some(ViewRef::Native {
            output: OutputId("out-a".to_owned()),
            workspace: crate::ids::NativeWorkspaceId::parse("n0").expect("native id"),
        }),
        baseline: None,
        attempt_ms: 7,
        post_member: None,
    };
    let unrelated = ViewAttempt {
        operation_id: "op-unrelated".to_owned(),
        ..exact.clone()
    };
    stage_native_5a(
        &mut engine,
        2,
        vec![native_lane_5a("out-a", vec!["n0"], "n0")],
        vec![unrelated, exact],
        true,
    );
    // Feedback staging is intentionally skipped: view_raw stays empty so the
    // fresh fallback is the only path that can prove the native obligation.
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .get(&OutputId("out-a".to_owned()))
            .expect("binding")
            .view_raw
            .is_empty(),
        "no latched view"
    );
    engine.tx(|tx| tx.settle_selection_switch(None, None));
    assert_eq!(
        engine.world.settlement.switch_settled.len(),
        1,
        "later exact view proves"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .switch_settled
            .values()
            .next()
            .map(|event| event.outcome),
        Some(SwitchOutcome::CompletedWithFailures),
        "exact refusal still terminates"
    );
}

fn native_occ_5a(
    output: &str,
    order: &[&str],
    current: &str,
    counts: &[Option<u32>],
) -> NativeObservation {
    assert_eq!(order.len(), counts.len(), "order/counts keyed coverage");
    NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: order.iter().map(|id| (*id).to_owned()).collect(),
        current_native: Some(current.to_owned()),
        occupancy: order
            .iter()
            .zip(counts.iter())
            .map(|(id, count)| NativeOccupancy {
                native: (*id).to_owned(),
                count: *count,
            })
            .collect(),
        current_known: true,
        detached_current: None,
    }
}

fn seed_domain_5a(engine: &mut WorldEngine, output: &str, workspace: &str, readable: bool) {
    engine.world.staged.domains.push(StagedDomain {
        key: DomainKey {
            output: OutputId(output.to_owned()),
            workspace: WorkspaceId(workspace.to_owned()),
        },
        bounds: rect(0, 0, 800, 560),
        gap: 0,
        outer_gap: 0,
        resize: crate::policy::ScaledResize::unscaled(),
        windows: Vec::new(),
        focused: WindowId(String::new()),
        minimized: Vec::new(),
        unreadable: Vec::new(),
        closed: Vec::new(),
        readable,
        hold: None,
    });
}

/// Eligible four-row retirement seed: d1 viewed, d4 the bound trailing
/// spare, d2/d3 empty with every guard clear. Call after staging: the
/// intake rebuilds staged domains, so domain seeds would not survive.
fn seed_retirement_5a(engine: &mut WorldEngine) {
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec![
            "ws-1".to_owned(),
            "ws-2".to_owned(),
            "ws-3".to_owned(),
            "ws-4".to_owned(),
        ],
    );
    for (native, logical) in [
        ("d1", "ws-1"),
        ("d2", "ws-2"),
        ("d3", "ws-3"),
        ("d4", "ws-4"),
    ] {
        engine
            .world
            .settlement
            .native_map
            .insert(("out-a".to_owned(), native.to_owned()), logical.to_owned());
    }
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-1".to_owned());
    for workspace in ["ws-1", "ws-2", "ws-3", "ws-4"] {
        seed_domain_5a(engine, "out-a", workspace, true);
    }
}

fn stage_retire_5a(
    engine: &mut WorldEngine,
    seq: u64,
    native: Vec<NativeObservation>,
    complete: bool,
    barrier: bool,
    screen_complete: bool,
) {
    let mut v4report = v4_report(seq, Vec::new(), Vec::new());
    v4report.inventory_complete = complete;
    v4report.gesture_barrier = barrier;
    v4report.screens[0].complete = screen_complete;
    v4report.native = native;
    stage_v4_ingested(engine, &v4report);
}

fn empty_retire_5a() -> NativeObservation {
    native_occ_5a(
        "out-a",
        &["d1", "d2", "d3", "d4"],
        "d1",
        &[Some(0), Some(0), Some(0), Some(0)],
    )
}

#[test]
fn staged_native_retirement_occupancy_join_and_holds() {
    use std::collections::BTreeSet;
    // Eligible positive: zero-count d2/d3 with exact coverage join;
    // the viewed d1 and the trailing d4 veto.
    let mut engine = engine_settle_host();
    stage_retire_5a(&mut engine, 2, vec![empty_retire_5a()], true, false, true);
    seed_retirement_5a(&mut engine);
    assert_eq!(
        engine.tx(|tx| tx.retirement_deletion_set()),
        BTreeSet::from([
            ("out-a".to_owned(), "ws-2".to_owned()),
            ("out-a".to_owned(), "ws-3".to_owned()),
        ]),
        "empty join retires"
    );
    // Negative: staged inventory gap authorizes no deletion.
    let mut engine = engine_settle_host();
    stage_retire_5a(&mut engine, 2, vec![empty_retire_5a()], false, false, true);
    seed_retirement_5a(&mut engine);
    assert!(
        engine.tx(|tx| tx.retirement_deletion_set()).is_empty(),
        "inventory gap holds"
    );
    // Negative: incomplete staged screen authorizes no deletion.
    let mut engine = engine_settle_host();
    stage_retire_5a(&mut engine, 2, vec![empty_retire_5a()], true, false, false);
    seed_retirement_5a(&mut engine);
    assert!(
        engine.tx(|tx| tx.retirement_deletion_set()).is_empty(),
        "screen gap holds"
    );
    // Negative: inexact occupancy coverage authorizes no deletion.
    let mut engine = engine_settle_host();
    let mut bad = empty_retire_5a();
    bad.occupancy.pop();
    stage_retire_5a(&mut engine, 2, vec![bad], true, false, true);
    seed_retirement_5a(&mut engine);
    assert!(
        engine.tx(|tx| tx.retirement_deletion_set()).is_empty(),
        "coverage gap holds"
    );
    // Negative: gesture barrier vetoes every retirement.
    let mut engine = engine_settle_host();
    stage_retire_5a(&mut engine, 2, vec![empty_retire_5a()], true, true, true);
    seed_retirement_5a(&mut engine);
    assert!(
        engine.tx(|tx| tx.retirement_deletion_set()).is_empty(),
        "barrier holds"
    );
    // Occupied d2 survives while the eligible d3 still retires.
    let mut engine = engine_settle_host();
    stage_retire_5a(
        &mut engine,
        2,
        vec![native_occ_5a(
            "out-a",
            &["d1", "d2", "d3", "d4"],
            "d1",
            &[Some(0), Some(2), Some(0), Some(0)],
        )],
        true,
        false,
        true,
    );
    seed_retirement_5a(&mut engine);
    assert_eq!(
        engine.tx(|tx| tx.retirement_deletion_set()),
        BTreeSet::from([("out-a".to_owned(), "ws-3".to_owned())]),
        "occupied vetoes narrowly"
    );
    // Unreadable d3 domain holds while the eligible d2 still retires.
    let mut engine = engine_settle_host();
    stage_retire_5a(&mut engine, 2, vec![empty_retire_5a()], true, false, true);
    seed_retirement_5a(&mut engine);
    engine
        .world
        .staged
        .domains
        .retain(|domain| domain.key.workspace.0 != "ws-3");
    seed_domain_5a(&mut engine, "out-a", "ws-3", false);
    assert_eq!(
        engine.tx(|tx| tx.retirement_deletion_set()),
        BTreeSet::from([("out-a".to_owned(), "ws-2".to_owned())]),
        "unreadable holds narrowly"
    );
}

#[test]
fn staged_native_adoption_reorder_and_prune() {
    // Outside desktop binds at native-order position behind the
    // retained head; the ring follows the staged current order.
    let mut engine = engine_settle_host();
    // Fresh mints count from ws-1: skip past the seeded row.
    engine.world.workspace.creation_counter = 100;
    engine
        .world
        .workspace
        .mapping
        .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "d1".to_owned()), "ws-1".to_owned());
    stage_native_5a(
        &mut engine,
        2,
        vec![native_lane_5a("out-a", vec!["d1", "d2"], "d2")],
        Vec::new(),
        true,
    );
    engine.tx(|tx| tx.converge_native_pre());
    let ring = engine
        .world
        .workspace
        .mapping
        .get("out-a")
        .cloned()
        .unwrap_or_default();
    assert_eq!(ring.len(), 2, "outside desktop binds");
    assert_eq!(ring[0], "ws-1", "head keeps order");
    let fresh = ring[1].clone();
    assert_ne!(fresh, "ws-1", "fresh id minted");
    assert_eq!(
        engine
            .world
            .settlement
            .native_map
            .get(&("out-a".to_owned(), "d2".to_owned())),
        Some(&fresh),
        "outside desktop bound"
    );
    // Reorder-only: the same identities follow the observed order.
    let mut engine = engine_settle_host();
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-2".to_owned(), "ws-1".to_owned()],
    );
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "d1".to_owned()), "ws-1".to_owned());
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "d2".to_owned()), "ws-2".to_owned());
    stage_native_5a(
        &mut engine,
        2,
        vec![native_lane_5a("out-a", vec!["d1", "d2"], "d1")],
        Vec::new(),
        true,
    );
    engine.tx(|tx| tx.converge_native_pre());
    assert_eq!(
        engine.world.workspace.mapping.get("out-a"),
        Some(&vec!["ws-1".to_owned(), "ws-2".to_owned()]),
        "reorder follows native order"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .native_map
            .get(&("out-a".to_owned(), "d1".to_owned())),
        Some(&"ws-1".to_owned()),
        "identities preserved"
    );
    // Vanished native prunes its pair on a complete snapshot.
    let mut engine = engine_settle_host();
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "d1".to_owned()), "ws-1".to_owned());
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "dx".to_owned()), "ws-9".to_owned());
    stage_native_5a(
        &mut engine,
        2,
        vec![native_lane_5a("out-a", vec!["d1"], "d1")],
        Vec::new(),
        true,
    );
    engine.tx(|tx| tx.converge_native_pre());
    assert!(
        !engine
            .world
            .settlement
            .native_map
            .contains_key(&("out-a".to_owned(), "dx".to_owned())),
        "vanished pair prunes"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .native_map
            .get(&("out-a".to_owned(), "d1".to_owned())),
        Some(&"ws-1".to_owned()),
        "survivor keeps binding"
    );
    // Negative: an incomplete staged list never prunes.
    let mut engine = engine_settle_host();
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "d1".to_owned()), "ws-1".to_owned());
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "dx".to_owned()), "ws-9".to_owned());
    stage_native_5a(
        &mut engine,
        2,
        vec![native_lane_5a("out-a", vec!["d1"], "d1")],
        Vec::new(),
        false,
    );
    engine.tx(|tx| tx.converge_native_pre());
    assert_eq!(
        engine
            .world
            .settlement
            .native_map
            .get(&("out-a".to_owned(), "dx".to_owned())),
        Some(&"ws-9".to_owned()),
        "gap holds vanished pair"
    );
}

#[test]
fn staged_native_provisioning_mint_authorization_and_gates() {
    // Eligible positive: the unbound demanded ws-9 mints one desire
    // stamped with the staged clock, stable across repeats.
    let mut engine = engine_settle_host();
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-9".to_owned());
    stage_creation_5a(&mut engine, 2, Vec::new(), 42);
    engine.tx(|tx| tx.ensure_native_creations("out-a"));
    assert_eq!(
        engine.world.settlement.retained_creations.len(),
        1,
        "demand mints"
    );
    let minted = engine
        .world
        .settlement
        .retained_creations
        .first()
        .expect("minted")
        .clone();
    assert_eq!(minted.logical_workspace, "ws-9", "mint target");
    assert_eq!(minted.minted_ms, 42, "staged mint clock");
    assert_eq!(
        minted.order_before,
        vec!["native-out-a-0".to_owned()],
        "mint baseline order"
    );
    let desires = engine.tx(|tx| tx.native_creation_desires());
    assert_eq!(desires.len(), 1, "desire emitted");
    assert_eq!(desires[0].logical_workspace, "ws-9", "desire target");
    assert_eq!(
        desires[0].operation_id, minted.operation_id,
        "desire operation"
    );
    engine.tx(|tx| tx.ensure_native_creations("out-a"));
    assert_eq!(
        engine.world.settlement.retained_creations.len(),
        1,
        "repeat mints nothing"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .retained_creations
            .first()
            .expect("minted")
            .operation_id,
        minted.operation_id,
        "stable operation id"
    );
    // Negative: incomplete inventory mints nothing.
    let mut engine = engine_settle_host();
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-9".to_owned());
    let mut v4report = v4_report(2, Vec::new(), Vec::new());
    v4report.inventory_complete = false;
    v4report.native = vec![native_row("out-a")];
    stage_v4_ingested(&mut engine, &v4report);
    engine.tx(|tx| tx.ensure_native_creations("out-a"));
    assert!(
        engine.world.settlement.retained_creations.is_empty()
            && engine.tx(|tx| tx.native_creation_desires()).is_empty(),
        "inventory gap blocks mint"
    );
    // Negative: incomplete staged screen mints nothing.
    let mut engine = engine_settle_host();
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-9".to_owned());
    let mut v4report = v4_report(2, Vec::new(), Vec::new());
    v4report.screens[0].complete = false;
    v4report.native = vec![native_row("out-a")];
    stage_v4_ingested(&mut engine, &v4report);
    engine.tx(|tx| tx.ensure_native_creations("out-a"));
    assert!(
        engine.world.settlement.retained_creations.is_empty()
            && engine.tx(|tx| tx.native_creation_desires()).is_empty(),
        "screen gap blocks mint"
    );
    // Negative: absent native row mints nothing.
    let mut engine = engine_settle_host();
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-9".to_owned());
    let v4report = v4_report(2, Vec::new(), Vec::new());
    stage_v4_ingested(&mut engine, &v4report);
    engine.tx(|tx| tx.ensure_native_creations("out-a"));
    assert!(
        engine.world.settlement.retained_creations.is_empty()
            && engine.tx(|tx| tx.native_creation_desires()).is_empty(),
        "absent row blocks mint"
    );
    // Negative: pending and ambiguous creations emit no desire.
    let mut engine = engine_settle_host();
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-9".to_owned());
    stage_creation_5a(&mut engine, 2, Vec::new(), 42);
    engine.tx(|tx| tx.ensure_native_creations("out-a"));
    let pending = creation_row("op-c", "ws-9", "out-a");
    engine.world.settlement.retained_creations[0].pending = Some(pending);
    assert!(
        engine.tx(|tx| tx.native_creation_desires()).is_empty(),
        "pending emits nothing"
    );
    engine.world.settlement.retained_creations[0].pending = None;
    engine.world.settlement.retained_creations[0].ambiguous = true;
    assert!(
        engine.tx(|tx| tx.native_creation_desires()).is_empty(),
        "ambiguous emits nothing"
    );
    // Shared gate positive: a complete Shared snapshot emits the
    // seeded retained desire; the identical incomplete non-target
    // screen then hides the same retained row.
    let mut engine = shared_host_engine_5a();
    engine
        .world
        .settlement
        .retained_creations
        .push(retained_creation_5a(10));
    let screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let mut v4report = report_v4_simple(2, screens, Vec::new(), Vec::new(), Vec::new(), Vec::new());
    v4report.native = vec![native_row("out-a"), native_row("out-b")];
    stage_v4_ingested(&mut engine, &v4report);
    assert_eq!(
        engine.tx(|tx| tx.native_creation_desires()).len(),
        1,
        "shared complete emits"
    );
    let mut engine = shared_host_engine_5a();
    engine
        .world
        .settlement
        .retained_creations
        .push(retained_creation_5a(10));
    let screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let mut v4report = report_v4_simple(2, screens, Vec::new(), Vec::new(), Vec::new(), Vec::new());
    v4report.screens[1].complete = false;
    v4report.native = vec![native_row("out-a"), native_row("out-b")];
    stage_v4_ingested(&mut engine, &v4report);
    assert!(
        engine.tx(|tx| tx.native_creation_desires()).is_empty(),
        "shared screen gap blocks desires"
    );
}

#[test]
fn staged_native_source_release_defer_and_retry() {
    // The migrated ws-9 left the out-a ring; its dx pair is dormant.
    let mut engine = engine_settle_host();
    // Fresh mints count from ws-1: skip past the seeded row.
    engine.world.workspace.creation_counter = 100;
    engine
        .world
        .workspace
        .mapping
        .insert("out-a".to_owned(), vec!["ws-1".to_owned()]);
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "d1".to_owned()), "ws-1".to_owned());
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "dx".to_owned()), "ws-9".to_owned());
    // Incomplete staged list requeues the pair without adopting.
    stage_native_5a(
        &mut engine,
        2,
        vec![native_lane_5a("out-a", vec!["d1", "dx"], "d1")],
        Vec::new(),
        false,
    );
    let out = OutputId("out-a".to_owned());
    assert!(
        engine
            .tx(|tx| tx.release_migrated_source_backing(&out, "ws-9"))
            .is_empty(),
        "gap releases nothing"
    );
    assert_eq!(
        engine.world.settlement.pending_source_releases,
        vec![("out-a".to_owned(), "ws-9".to_owned())],
        "gap requeues pair"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .native_map
            .get(&("out-a".to_owned(), "dx".to_owned())),
        Some(&"ws-9".to_owned()),
        "gap holds pair"
    );
    engine.tx(|tx| tx.release_migrated_source_backing(&out, "ws-9"));
    assert_eq!(
        engine.world.settlement.pending_source_releases.len(),
        1,
        "requeue deduplicates"
    );
    // Complete recovery drives the retry itself: the complete
    // snapshot converges while the pair is pending, so native intake
    // releases and adopts once with a fresh binding and drained queue.
    stage_native_5a(
        &mut engine,
        3,
        vec![native_lane_5a("out-a", vec!["d1", "dx"], "d1")],
        Vec::new(),
        true,
    );
    engine.tx(|tx| tx.converge_native_pre());
    assert!(
        engine.world.settlement.pending_source_releases.is_empty(),
        "retry drains queue"
    );
    let fresh = engine
        .world
        .settlement
        .native_map
        .get(&("out-a".to_owned(), "dx".to_owned()))
        .cloned()
        .expect("dx rebound");
    assert_ne!(fresh, "ws-9", "fresh id minted");
    assert_eq!(
        engine.world.workspace.mapping.get("out-a"),
        Some(&vec!["ws-1".to_owned(), fresh.clone()]),
        "fresh row at order"
    );
    engine.tx(|tx| tx.converge_native_pre());
    assert!(
        engine.world.settlement.pending_source_releases.is_empty(),
        "repeat drains queue"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .native_map
            .get(&("out-a".to_owned(), "dx".to_owned())),
        Some(&fresh),
        "retry binds nothing new"
    );
    assert_eq!(
        engine.world.workspace.mapping.get("out-a"),
        Some(&vec!["ws-1".to_owned(), fresh.clone()]),
        "repeat stable"
    );
}

#[test]
fn staged_selection_feedback_first_latch_across_restage() {
    // Refusal latches at feedback; a later recovery that omits fresh
    // attempts still terminates against the readable preimage.
    let mut engine = engine_settle_host();
    seed_selection_binding(&mut engine, "op-4", false, &["out-a"]);
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-2".to_owned()],
    );
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "n0".to_owned()), "ws-2".to_owned());
    let refused = ViewAttempt {
        operation_id: "op-4".to_owned(),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: "ws-1".to_owned(),
        disposition: FrameSetter::Refused,
        pre: Some(ViewRef::Native {
            output: OutputId("out-a".to_owned()),
            workspace: crate::ids::NativeWorkspaceId::parse("n0").expect("native id"),
        }),
        post: Some(ViewRef::Native {
            output: OutputId("out-a".to_owned()),
            workspace: crate::ids::NativeWorkspaceId::parse("n0").expect("native id"),
        }),
        baseline: None,
        attempt_ms: 7,
        post_member: None,
    };
    stage_native_5a(
        &mut engine,
        2,
        vec![native_lane_5a("out-a", vec!["n0"], "n0")],
        vec![refused],
        true,
    );
    engine.tx(|tx| tx.settle_selection_feedback());
    assert_eq!(
        engine
            .world
            .settlement
            .retained_selection
            .get(&OutputId("out-a".to_owned()))
            .and_then(|binding| binding.view_raw.get(&OutputId("out-a".to_owned())))
            .and_then(crate::world_attempts::PropertyAttempt::as_view)
            .map(|evidence| evidence.attempt_ms),
        Some(7),
        "first raw latches"
    );
    // Fresh attempts gone on recovery: the latched raw still proves.
    stage_native_5a(
        &mut engine,
        3,
        vec![native_lane_5a("out-a", vec!["n0"], "n0")],
        Vec::new(),
        true,
    );
    engine.tx(|tx| tx.settle_selection_feedback());
    engine.tx(|tx| tx.settle_selection_switch(None, None));
    assert_eq!(
        engine.world.settlement.switch_settled.len(),
        1,
        "latched refusal terminates"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .switch_settled
            .values()
            .next()
            .map(|event| event.outcome),
        Some(SwitchOutcome::CompletedWithFailures),
        "refused outcome"
    );
    // Accepted ambiguous original: a later genuinely-proving raw
    // (Accepted post n1 -> ws-1) never upgrades the latch, so the
    // terminal still holds while the current echo stays n0/ws-2.
    let mut engine = engine_settle_host();
    seed_selection_binding(&mut engine, "op-4", false, &["out-a"]);
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-2".to_owned()],
    );
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "n0".to_owned()), "ws-2".to_owned());
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "n1".to_owned()), "ws-1".to_owned());
    let mut original = view_row("op-4");
    original.attempt_ms = 7;
    stage_native_5a(
        &mut engine,
        2,
        vec![native_lane_5a("out-a", vec!["n0"], "n0")],
        vec![original],
        true,
    );
    engine.tx(|tx| tx.settle_selection_feedback());
    engine.tx(|tx| tx.settle_selection_switch(None, None));
    assert!(
        engine.world.settlement.switch_settled.is_empty(),
        "ambiguous original holds"
    );
    let mut contradict = view_row("op-4");
    contradict.attempt_ms = 8;
    contradict.post = Some(ViewRef::Native {
        output: OutputId("out-a".to_owned()),
        workspace: crate::ids::NativeWorkspaceId::parse("n1").expect("native id"),
    });
    stage_native_5a(
        &mut engine,
        3,
        vec![native_lane_5a("out-a", vec!["n0"], "n0")],
        vec![contradict],
        true,
    );
    engine.tx(|tx| tx.settle_selection_feedback());
    engine.tx(|tx| tx.settle_selection_switch(None, None));
    assert!(
        engine.world.settlement.switch_settled.is_empty(),
        "contradiction never upgrades"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .retained_selection
            .get(&OutputId("out-a".to_owned()))
            .and_then(|binding| binding.view_raw.get(&OutputId("out-a".to_owned())))
            .and_then(crate::world_attempts::PropertyAttempt::as_view)
            .map(|evidence| evidence.attempt_ms),
        Some(7),
        "first raw kept"
    );
    // Positive control: the same proving raw without the original
    // latch actually completes, so the hold above proves the
    // first-latch guard rather than an unprovable row.
    let mut control = engine_settle_host();
    seed_selection_binding(&mut control, "op-4", false, &["out-a"]);
    control.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-2".to_owned()],
    );
    control
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "n0".to_owned()), "ws-2".to_owned());
    control
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "n1".to_owned()), "ws-1".to_owned());
    let mut proof = view_row("op-4");
    proof.attempt_ms = 8;
    proof.post = Some(ViewRef::Native {
        output: OutputId("out-a".to_owned()),
        workspace: crate::ids::NativeWorkspaceId::parse("n1").expect("native id"),
    });
    stage_native_5a(
        &mut control,
        3,
        vec![native_lane_5a("out-a", vec!["n0"], "n0")],
        vec![proof],
        true,
    );
    control.tx(|tx| tx.settle_selection_feedback());
    control.tx(|tx| tx.settle_selection_switch(None, None));
    assert_eq!(
        control.world.settlement.switch_settled.len(),
        1,
        "proving raw completes without latch"
    );
    assert_eq!(
        control
            .world
            .settlement
            .switch_settled
            .values()
            .next()
            .map(|event| event.outcome),
        Some(SwitchOutcome::Complete),
        "control proven outcome"
    );
    // ... but the independent fresh current-target echo proves.
    stage_native_5a(
        &mut engine,
        4,
        vec![native_lane_5a("out-a", vec!["n0", "n1"], "n1")],
        Vec::new(),
        true,
    );
    engine.tx(|tx| tx.settle_selection_feedback());
    engine.tx(|tx| tx.settle_selection_switch(None, None));
    assert_eq!(
        engine.world.settlement.switch_settled.len(),
        1,
        "fresh echo proves"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .switch_settled
            .values()
            .next()
            .map(|event| event.outcome),
        Some(SwitchOutcome::Complete),
        "proven outcome"
    );
}

#[test]
fn staged_native_last_views_follow_only_staged_echo() {
    // Helper-level staged probe only (no v4 runtime claim: the v4
    // accepted-run domain assembly is unbuilt, so mappings are seeds and
    // only the staged native/current lanes under test come from the real
    // intake). The staged native echo alone decides the retained view.
    let mut engine = engine_settle_host();
    engine.world.workspace.mapping.insert(
        "out-a".to_owned(),
        vec!["ws-1".to_owned(), "ws-9".to_owned()],
    );
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "n0".to_owned()), "ws-1".to_owned());
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "n1".to_owned()), "ws-9".to_owned());
    stage_native_5a(
        &mut engine,
        2,
        vec![native_lane_5a("out-a", vec!["n0", "n1"], "n0")],
        Vec::new(),
        true,
    );
    engine.tx(|tx| tx.retain_native_last_views());
    assert_eq!(
        engine
            .world
            .settlement
            .last_views
            .get(&OutputId("out-a".to_owned())),
        Some(&native_ref_4b2d("n0")),
        "staged n0 echo retains as the typed native ref"
    );
    // Same staged native move through the same intake: the staged n1
    // echo supersedes the staged n0 echo.
    let mut v4report = v4_report(3, Vec::new(), Vec::new());
    let lane = native_lane_5a("out-a", vec!["n0", "n1"], "n1");
    v4report.native = vec![lane];
    v4report.inventory_complete = true;
    stage_v4_ingested(&mut engine, &v4report);
    engine.tx(|tx| tx.retain_native_last_views());
    assert_eq!(
        engine
            .world
            .settlement
            .last_views
            .get(&OutputId("out-a".to_owned())),
        Some(&native_ref_4b2d("n1")),
        "staged n1 echo supersedes staged n0 echo"
    );
}

// Host-owned physical-reconnect regression rig (full pipeline): two
// outputs with readable panel identities plus native lanes, driven
// through `handle_report` on a host-owned engine. Baselines adopt the
// staged native order into logical rings; facts carry known native
// values so every receipt resolves through the engine's own bindings.
// Helpers reuse `report_v4_simple`/`fact` plus field overrides only;
// no independent model.
fn host_panel(tag: &str) -> OutputIdentity {
    OutputIdentity {
        manufacturer: Some("SynthMfg".to_owned()),
        model: Some(format!("SynthModel-{tag}")),
        serial: Some(format!("serial-{tag}")),
        connector: None,
    }
}

fn host_screen(output: &str, x: i32, tag: &str) -> ScreenReport {
    ScreenReport {
        output: OutputId(output.to_owned()),
        full_rect: Some(rect(x, 0, 800, 600)),
        work_area: Some(rect(x, 0, 800, 560)),
        complete: true,
        scale: 1.0,
        identity: host_panel(tag),
    }
}

fn host_native(output: &str, order: &[&str], current: &str) -> NativeObservation {
    NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: order.iter().map(|id| (*id).to_owned()).collect(),
        current_native: Some(current.to_owned()),
        occupancy: order
            .iter()
            .map(|id| NativeOccupancy {
                native: (*id).to_owned(),
                count: None,
            })
            .collect(),
        current_known: true,
        detached_current: None,
    }
}

fn host_fact(window: &str, output: &str, x: i32, native: &str) -> WindowFact {
    let mut row = fact(window, output, x);
    row.native_workspace = NativeWorkspaceFact::Value(native.to_owned());
    row
}

fn host_unknown_fact(window: &str, output: &str, x: i32) -> WindowFact {
    let mut row = fact(window, output, x);
    row.native_workspace = NativeWorkspaceFact::Omitted;
    row
}

fn host_accepted(engine: &mut WorldEngine, report: &WorldReportV4) -> WorldReplyV4 {
    match engine.handle_report(report, &[]).0 {
        crate::world_run_v4::V4RunOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    }
}

fn host_report(
    seq: u64,
    screens: Vec<ScreenReport>,
    native: Vec<NativeObservation>,
    windows: Vec<WindowFact>,
    focused: &str,
    command: Option<(u64, WorldCommand)>,
) -> WorldReportV4 {
    let mut out = report_v4_simple(seq, screens, Vec::new(), windows, Vec::new(), Vec::new());
    out.native = native;
    out.focused_global = focused.to_owned();
    out.foreground_known = !focused.is_empty();
    if let Some((command_seq, cmd)) = command {
        out.command_seq = Some(command_seq);
        out.command = Some(cmd);
    }
    out
}

struct HostRig {
    a1: String,
    a2: String,
    b1: String,
    b2: String,
}

fn host_home(engine: &WorldEngine, window: &str) -> DomainKey {
    engine
        .world
        .workspace
        .members
        .get(&WindowId(window.to_owned()))
        .unwrap_or_else(|| panic!("{window} admitted"))
        .home
        .clone()
}

fn host_hp_for(reply: &WorldReplyV4, window: &str) -> Vec<String> {
    reply
        .transfers
        .iter()
        .filter(|t| {
            t.operation_id.starts_with("op-hp-")
                && matches!(&t.kind, TransferKind::Window(w) if w.0 == window)
        })
        .map(|t| t.operation_id.clone())
        .collect()
}

fn host_disconnect_rig() -> (WorldEngine, HostRig) {
    let mut engine = engine_settle_host();
    assert!(
        engine.connection.host_owned_workspace_domains(),
        "rig is host-owned"
    );
    let reply = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-b", 800, "nb1"),
            ],
            "",
            None,
        ),
    );
    // Rings adopt the staged native order; views follow staged currents.
    let ring = |engine: &WorldEngine, out: &str| {
        engine
            .world
            .workspace
            .mapping
            .get(out)
            .cloned()
            .unwrap_or_default()
    };
    let a = ring(&engine, "out-a");
    let b = ring(&engine, "out-b");
    assert_eq!(a.len(), 2, "survivor adopts two natives: {a:?}");
    assert_eq!(b.len(), 2, "removed adopts two natives: {b:?}");
    for (out, native, want) in [
        ("out-a", "na1", &a[0]),
        ("out-a", "na2", &a[1]),
        ("out-b", "nb1", &b[0]),
        ("out-b", "nb2", &b[1]),
    ] {
        assert_eq!(
            engine
                .world
                .settlement
                .native_map
                .get(&(out.to_owned(), native.to_owned())),
            Some(want),
            "binding ({out},{native})"
        );
    }
    assert_eq!(
        host_home(&engine, "win-a"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(a[0].clone()),
        },
        "win-a receipt home"
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(b[0].clone()),
        },
        "win-b receipt home"
    );
    assert!(
        reply.transfers.is_empty(),
        "baseline actuates nothing: {:?}",
        reply.transfers
    );
    assert!(
        reply.native_creations.is_empty(),
        "baseline backs everything: {:?}",
        reply.native_creations
    );
    (
        engine,
        HostRig {
            a1: a[0].clone(),
            a2: a[1].clone(),
            b1: b[0].clone(),
            b2: b[1].clone(),
        },
    )
}

fn host_policy_view_ops(
    reply: &crate::world_report::WorldReplyV4,
    output: &str,
    workspace: &str,
) -> Vec<String> {
    reply
        .transfers
        .iter()
        .filter(|t| {
            t.operation_id.starts_with("op-dpv-")
                && matches!(t.kind, TransferKind::View)
                && t.target_output.0 == output
                && t.target_workspace == workspace
        })
        .map(|t| t.operation_id.clone())
        .collect()
}

fn host_row<'a>(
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
fn host_focused_return_view_policy_survivor_observed() {
    // KDE host-owned return: the focused window is still observed on
    // the survivor (stale vanished-native receipt) while its panel
    // returns currently showing the sibling desktop. The returning
    // active workspace is shown under a focusless op-dpv parent.
    let (mut engine, rig) = host_disconnect_rig();
    let _gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "nb1"),
            ],
            "win-b",
            None,
        ),
    );
    assert!(
        engine.world.workspace.displaced.contains_key("out-b"),
        "removed origin displaced"
    );
    let back = host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b", &["nb1", "nb2"], "nb2"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "nb1"),
            ],
            "win-b",
            None,
        ),
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(rig.b1.clone()),
        },
        "focused window reclaimed home"
    );
    assert_eq!(
        host_row(&back, "win-b").output.0,
        "out-b",
        "row home: {back:?}"
    );
    let ops = host_policy_view_ops(&back, "out-b", &rig.b1);
    assert_eq!(
        ops.len(),
        1,
        "one focusless policy view flight shows the returning workspace: {back:?}"
    );
    let binding = engine
        .world
        .settlement
        .retained_selection
        .get(&OutputId("out-b".to_owned()))
        .expect("policy binding on the returned display");
    assert_eq!(binding.parent_op, ops[0], "binding rides the policy parent");
    assert!(binding.effect.is_none(), "policy binding is focusless");
    assert!(
        host_row(&back, "win-b").visibility.is_none(),
        "host-owned publishes no per-window hide: {back:?}"
    );
    // Arrival: the host actuated the view (current nb1) and moved the
    // window home. No new view operation is minted.
    let mut seen = ops.clone();
    for seq in 4..=5u64 {
        let settled = host_accepted(
            &mut engine,
            &host_report(
                seq,
                vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
                vec![
                    host_native("out-a", &["na1", "na2"], "na1"),
                    host_native("out-b", &["nb1", "nb2"], "nb1"),
                ],
                vec![
                    host_fact("win-a", "out-a", 0, "na1"),
                    host_fact("win-b", "out-b", 800, "nb1"),
                ],
                "win-b",
                None,
            ),
        );
        assert!(
            host_row(&settled, "win-b").visibility.is_none(),
            "host-owned never hides the focused window (seq {seq}): {settled:?}"
        );
        for op in host_policy_view_ops(&settled, "out-b", &rig.b1) {
            if !seen.contains(&op) {
                seen.push(op);
            }
        }
        assert_eq!(seen, ops, "quiescence mints no repeated view operation");
    }
    assert_eq!(
        engine.tx_ro(|tx| tx.effective_view(&OutputId("out-b".to_owned()))),
        Some(rig.b1.clone()),
        "returned display shows the focused workspace"
    );
}

#[test]
fn host_focused_return_view_policy_already_home() {
    // The host already moved the focused window back before the
    // return report lands; the returned display still currently
    // shows the sibling desktop, so the policy view must land on
    // the return reply itself.
    let (mut engine, rig) = host_disconnect_rig();
    let _gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "nb1"),
            ],
            "win-b",
            None,
        ),
    );
    let back = host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b", &["nb1", "nb2"], "nb2"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-b", 800, "nb1"),
            ],
            "win-b",
            None,
        ),
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(rig.b1.clone()),
        },
        "focused window home on return"
    );
    let ops = host_policy_view_ops(&back, "out-b", &rig.b1);
    assert_eq!(
        ops.len(),
        1,
        "already home: policy view flight on the return reply: {back:?}"
    );
    assert!(
        host_row(&back, "win-b").visibility.is_none(),
        "host-owned publishes no per-window hide: {back:?}"
    );
}

/// Three-desktop host-owned rig driven to a focused return whose
/// policy view flight is published on seq 3 (returned monitor
/// currently showing its second desktop). Returns the engine, the
/// returned monitor's logical ids `(b1, b2, b3)`, and the policy op.
fn host_focused_return_mint() -> (WorldEngine, String, String, String, String) {
    let mut engine = engine_settle_host();
    let boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2", "na3"], "na1"),
                host_native("out-b", &["nb1", "nb2", "nb3"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-b", 800, "nb1"),
            ],
            "",
            None,
        ),
    );
    assert!(boot.transfers.is_empty(), "baseline: {boot:?}");
    let ring_b = engine
        .world
        .workspace
        .mapping
        .get("out-b")
        .cloned()
        .unwrap_or_default();
    assert_eq!(ring_b.len(), 3, "adopted natives: {ring_b:?}");
    let (b1, b2, b3) = (ring_b[0].clone(), ring_b[1].clone(), ring_b[2].clone());
    let _gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2", "na3"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "nb1"),
            ],
            "win-b",
            None,
        ),
    );
    let back = host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2", "na3"], "na1"),
                host_native("out-b", &["nb1", "nb2", "nb3"], "nb2"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "nb1"),
            ],
            "win-b",
            None,
        ),
    );
    let ops = host_policy_view_ops(&back, "out-b", &b1);
    assert_eq!(ops.len(), 1, "policy view minted on return: {back:?}");
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .contains_key(&OutputId("out-b".to_owned())),
        "policy binding frozen at publish"
    );
    (engine, b1, b2, b3, ops[0].clone())
}

fn host_user_switch_report(seq: u64) -> crate::world_report::WorldReportV4 {
    // The user switches the returned monitor to its third desktop
    // after the policy flight was published.
    host_report(
        seq,
        vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
        vec![
            host_native("out-a", &["na1", "na2", "na3"], "na1"),
            host_native("out-b", &["nb1", "nb2", "nb3"], "nb3"),
        ],
        vec![
            host_fact("win-a", "out-a", 0, "na1"),
            host_fact("win-b", "out-a", 100, "nb1"),
        ],
        "win-b",
        None,
    )
}

#[test]
fn host_focused_return_user_switch_third_desktop_wins() {
    let (mut engine, b1, _b2, b3, op) = host_focused_return_mint();
    // The very next report: the user has switched the returned
    // monitor to its third desktop. The user wins - the echo differing
    // from the last proved view supersedes the policy flight and it
    // retires instead of being held or re-actuated.
    let switched = host_accepted(&mut engine, &host_user_switch_report(4));
    assert!(
        switched.transfers.iter().all(|t| t.operation_id != op),
        "user view change retires the policy flight: {switched:?}"
    );
    assert!(
        host_policy_view_ops(&switched, "out-b", &b1).is_empty(),
        "no policy view republishes after supersession: {switched:?}"
    );
    assert_eq!(
        engine.tx_ro(|tx| tx.effective_view(&OutputId("out-b".to_owned()))),
        Some(b3),
        "returned monitor shows the user's third desktop"
    );
}

#[test]
fn host_focused_return_binding_pruned_flight_still_supersedes() {
    let (mut engine, b1, _b2, b3, op) = host_focused_return_mint();
    // The binding is pruned while the view flight persists. The
    // same-report hold must not become a forever hold: a real user
    // view change still supersedes the bindingless flight. (Under a
    // bindingless-ever hold this flight would republish below.)
    engine.tx(|tx| {
        tx.prune_selection_for_outputs(std::slice::from_ref(&OutputId("out-b".to_owned())))
    });
    assert!(
        !engine
            .world
            .settlement
            .retained_selection
            .contains_key(&OutputId("out-b".to_owned())),
        "binding pruned, flight persists"
    );
    let switched = host_accepted(&mut engine, &host_user_switch_report(4));
    assert!(
        switched.transfers.iter().all(|t| t.operation_id != op),
        "bindingless flight still superseded by the user switch: {switched:?}"
    );
    assert!(
        host_policy_view_ops(&switched, "out-b", &b1).is_empty(),
        "no policy view republishes after supersession: {switched:?}"
    );
    assert_eq!(
        engine.tx_ro(|tx| tx.effective_view(&OutputId("out-b".to_owned()))),
        Some(b3),
        "returned monitor shows the user's third desktop"
    );
}

/// Host-owned engine on the shared native roster (the real KDE
/// setting; `engine_settle_host` above is the independent roster).
fn engine_settle_host_shared() -> WorldEngine {
    WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            shared_native_roster: true,
            native_selector_scope: crate::connection::NativeSelectorScope::PerOutput,
            fullscreen: true,
            maximize: true,
            native_sticky: true,
            above: true,
            ..Default::default()
        },
    )
    .expect("generation")
}

#[test]
fn host_shared_roster_disconnect_shows_focused_workspace() {
    // Shared-roster disconnect: the focused window is on the removed
    // display's current workspace and rehomes to a distinct displaced
    // unit on the survivor. The focused window is never hidden: a
    // focusless `op-dpv-*` policy view shows its displaced workspace
    // on the survivor (retained-home match; the shared native receipt
    // names the survivor's own slot logical and never the displaced
    // unit). Native focus stays untouched: no focus effect is minted.
    let mut engine = engine_settle_host_shared();
    let boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b", &["na1", "na2"], "na2"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-b", 800, "na2"),
            ],
            "win-b",
            None,
        ),
    );
    let row_a = boot
        .windows
        .iter()
        .find(|w| w.lifetime.0 == "win-a")
        .expect("win-a row");
    let survivor_ws = row_a.workspace.clone();
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "win-b",
            None,
        ),
    );
    let displaced_ws = host_home(&engine, "win-b").workspace.0;
    assert_ne!(
        displaced_ws, survivor_ws,
        "win-b keeps its distinct displaced workspace"
    );
    let ops = host_policy_view_ops(&gone, "out-a", &displaced_ws);
    assert_eq!(
        ops.len(),
        1,
        "one focusless policy view flight shows the displaced workspace: {gone:?}"
    );
    let binding = engine
        .world
        .settlement
        .retained_selection
        .get(&OutputId("out-a".to_owned()))
        .expect("policy binding on the survivor");
    assert_eq!(binding.parent_op, ops[0], "binding rides the policy parent");
    assert!(binding.effect.is_none(), "policy binding is focusless");
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&displaced_ws),
        "survivor's retained view is the focused window's displaced workspace"
    );
    assert!(
        host_hp_for(&gone, "win-b").len() == 1,
        "displaced member separation flight rides beside the view: {gone:?}"
    );
    assert!(gone.focus_request.is_none(), "no admission focus: {gone:?}");
    let row_b = gone
        .windows
        .iter()
        .find(|w| w.lifetime.0 == "win-b")
        .expect("win-b row");
    assert_eq!(row_b.output.0, "out-a", "win-b rehomed to the survivor");
    assert_eq!(
        row_b.workspace, displaced_ws,
        "win-b row publishes the displaced workspace"
    );
    assert!(
        host_row(&gone, "win-b").visibility.is_none(),
        "host-owned publishes no per-window hide: {gone:?}"
    );
}

#[test]
fn host_shared_roster_return_reclaims_displaced_unit_survivor_view_kept() {
    // Shared-roster return of the same journey: disconnect showed the
    // displaced unit on the survivor; on return under its renamed
    // handle (same physical identity) the unit rides home with the
    // focused window under a return policy view, and the survivor
    // shows its own workspace again.
    let mut engine = engine_settle_host_shared();
    let boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b", &["na1", "na2"], "na2"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-b", 800, "na2"),
            ],
            "win-b",
            None,
        ),
    );
    let survivor_ws = boot
        .windows
        .iter()
        .find(|w| w.lifetime.0 == "win-a")
        .expect("win-a row")
        .workspace
        .clone();
    let _gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "win-b",
            None,
        ),
    );
    let displaced_ws = engine
        .tx_ro(|tx| {
            tx.world
                .workspace
                .members
                .get(&WindowId("win-b".to_owned()))
                .map(|state| state.home.workspace.0.clone())
        })
        .expect("win-b home after disconnect");
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&displaced_ws),
        "survivor retained view was the displaced workspace while displaced"
    );
    // Return under a renamed handle carrying the same physical
    // identity; the returned display re-inits to its first desktop.
    let back = host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![
                host_screen("out-a", 0, "a"),
                host_screen("out-b2", 800, "b"),
            ],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b2", &["na1", "na2"], "na1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "win-b",
            None,
        ),
    );
    // The return rekey homes win-b's members entry onto the returned
    // handle under the same displaced workspace identity, with a
    // focusless return policy view and one member pull-back flight
    // (the producer journey actuates both from here).
    let ops = host_policy_view_ops(&back, "out-b2", &displaced_ws);
    assert_eq!(
        ops.len(),
        1,
        "one focusless policy view flight shows the returning workspace: {back:?}"
    );
    assert_eq!(
        host_hp_for(&back, "win-b").len(),
        1,
        "focused member rides home under one policy flight: {back:?}"
    );
    assert_eq!(
        engine.tx_ro(|tx| {
            tx.world
                .workspace
                .members
                .get(&WindowId("win-b".to_owned()))
                .map(|state| (state.home.output.0.clone(), state.home.workspace.0.clone()))
        }),
        Some(("out-b2".to_owned(), displaced_ws)),
        "win-b's home rides home to the returned output in its displaced workspace"
    );
    assert_eq!(
        engine.tx_ro(|tx| tx.effective_view(&OutputId("out-a".to_owned()))),
        Some(survivor_ws),
        "survivor keeps its own view across the return"
    );
}

#[test]
fn host_shared_roster_disconnect_shows_focused_noncurrent_workspace() {
    // Focused window on the removed display's NON-current native
    // desktop: the focused window is never hidden, so its displaced
    // workspace is shown on the survivor exactly as for the current
    // workspace.
    let mut engine = engine_settle_host_shared();
    let _boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b", &["na1", "na2"], "na1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-b", 800, "na2"),
            ],
            "win-b",
            None,
        ),
    );
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "win-b",
            None,
        ),
    );
    let displaced_ws = host_home(&engine, "win-b").workspace.0;
    assert_eq!(
        host_policy_view_ops(&gone, "out-a", &displaced_ws).len(),
        1,
        "non-current focused workspace is shown: {gone:?}"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&displaced_ws),
        "survivor's retained view is the non-current displaced workspace"
    );
}

#[test]
fn host_shared_roster_disconnect_shows_focused_empty_survivor() {
    // Empty survivor: no window on the surviving display at all. The
    // focused displaced workspace is still shown there.
    let mut engine = engine_settle_host_shared();
    let _boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b", &["na1", "na2"], "na2"),
            ],
            vec![host_fact("win-b", "out-b", 800, "na2")],
            "win-b",
            None,
        ),
    );
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![host_fact("win-b", "out-a", 100, "na2")],
            "win-b",
            None,
        ),
    );
    let displaced_ws = host_home(&engine, "win-b").workspace.0;
    assert_eq!(
        host_policy_view_ops(&gone, "out-a", &displaced_ws).len(),
        1,
        "displaced workspace shown on the empty survivor: {gone:?}"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&displaced_ws),
        "empty survivor's retained view is the displaced workspace"
    );
}

#[test]
fn host_shared_roster_disconnect_shows_focused_survivor_slot_occupied() {
    // Survivor's same-slot workspace is occupied by its own window:
    // the focused displaced workspace is still shown, as a unit
    // distinct from the survivor occupant's workspace (never merged).
    let mut engine = engine_settle_host_shared();
    let _boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b", &["na1", "na2"], "na2"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-c", "out-a", 0, "na2"),
                host_fact("win-b", "out-b", 800, "na2"),
            ],
            "win-b",
            None,
        ),
    );
    let survivor_slot_ws = host_home(&engine, "win-c").workspace.0;
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-c", "out-a", 0, "na2"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "win-b",
            None,
        ),
    );
    let displaced_ws = host_home(&engine, "win-b").workspace.0;
    assert_ne!(
        displaced_ws, survivor_slot_ws,
        "displaced unit stays separate from the occupied survivor slot"
    );
    assert_eq!(
        host_home(&engine, "win-c").workspace.0,
        survivor_slot_ws,
        "survivor occupant keeps its workspace"
    );
    assert_eq!(
        host_policy_view_ops(&gone, "out-a", &displaced_ws).len(),
        1,
        "displaced workspace shown beside the occupied slot: {gone:?}"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&displaced_ws),
        "survivor's retained view is the displaced workspace"
    );
}

#[test]
fn host_shared_roster_disconnect_survivor_focused_keeps_view() {
    // User working on the remaining display: focus is on the
    // survivor's own window, so disconnect changes neither its view
    // nor focus; the displaced window lands on a non-shown unit.
    let mut engine = engine_settle_host_shared();
    let boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b", &["na1", "na2"], "na2"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-b", 800, "na2"),
            ],
            "win-a",
            None,
        ),
    );
    let survivor_ws = host_row(&boot, "win-a").workspace.clone();
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "win-a",
            None,
        ),
    );
    assert!(
        gone.transfers
            .iter()
            .all(|t| !matches!(t.kind, TransferKind::View)),
        "survivor-focused disconnect mints no policy view: {gone:?}"
    );
    assert_eq!(
        engine.tx_ro(|tx| tx.effective_view(&OutputId("out-a".to_owned()))),
        Some(survivor_ws.clone()),
        "survivor keeps its own view"
    );
    let displaced_ws = host_home(&engine, "win-b").workspace.0;
    assert_ne!(displaced_ws, survivor_ws, "displaced unit is separate");
}

#[test]
fn host_shared_roster_disconnect_user_switch_wins_immediately() {
    // A user desktop switch on the survivor carried in the very
    // disconnect report supersedes the just-minted shared-route
    // displacement flight at once, exactly as on the independent
    // roster: the flight retires and the user's workspace shows.
    let mut engine = engine_settle_host_shared();
    let _boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b", &["na1", "na2"], "na2"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-b", 800, "na2"),
            ],
            "win-b",
            None,
        ),
    );
    let a2 = engine
        .world
        .workspace
        .mapping
        .get("out-a")
        .and_then(|ring| ring.get(1).cloned())
        .expect("survivor second workspace");
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na2")],
            vec![
                host_fact("win-a", "out-a", 0, "na2"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "win-b",
            None,
        ),
    );
    assert!(
        gone.transfers
            .iter()
            .all(|t| !matches!(t.kind, TransferKind::View)),
        "same-report user switch supersedes the displacement view at once: {gone:?}"
    );
    assert_eq!(
        gone.outputs
            .iter()
            .find(|o| o.output.0 == "out-a")
            .and_then(|o| o.logical_view.clone()),
        Some(a2.clone()),
        "survivor.logical_view stays the user's switched-to workspace: {gone:?}"
    );
    assert_eq!(
        engine.tx_ro(|tx| tx.effective_view(&OutputId("out-a".to_owned()))),
        Some(a2),
        "survivor shows the user's workspace"
    );
}

#[test]
fn host_shared_roster_return_focus_elsewhere_restores_active_view() {
    // Return while focus is on the survivor's window: displaced
    // members still ride home under member flights, but no return
    // policy view steals the survivor's (restored) view, and the
    // survivor shows its own workspace again after the unit leaves.
    let mut engine = engine_settle_host_shared();
    let boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b", &["na1", "na2"], "na2"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-b", 800, "na2"),
            ],
            "win-b",
            None,
        ),
    );
    let survivor_ws = host_row(&boot, "win-a").workspace.clone();
    let _gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "win-b",
            None,
        ),
    );
    let displaced_ws = host_home(&engine, "win-b").workspace.0;
    let back = host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![
                host_screen("out-a", 0, "a"),
                host_screen("out-b2", 800, "b"),
            ],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b2", &["na1", "na2"], "na1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "win-a",
            None,
        ),
    );
    assert_eq!(
        host_policy_view_ops(&back, "out-b2", &displaced_ws).len(),
        1,
        "focus elsewhere: the returning display restores its \
         disconnect-time active view (decisions: output reconnection): {back:?}"
    );
    assert_eq!(
        host_hp_for(&back, "win-b").len(),
        1,
        "member still rides home: {back:?}"
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-b2".to_owned()),
            workspace: WorkspaceId(displaced_ws),
        },
        "displaced member home rides home"
    );
    assert_eq!(
        engine.tx_ro(|tx| tx.effective_view(&OutputId("out-a".to_owned()))),
        Some(survivor_ws),
        "survivor shows its own workspace after the unit leaves"
    );
}

#[test]
fn host_displaced_member_native_move_stays_on_return() {
    // Independent roster: while displaced, the user natively moves
    // the window onto the survivor's own desktop. The move adopts
    // the survivor workspace as its home, so return does not pull
    // it back.
    let (mut engine, rig) = host_disconnect_rig();
    let _gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "nb1"),
            ],
            "win-b",
            None,
        ),
    );
    let _moved = host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na1"),
            ],
            "win-b",
            None,
        ),
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(rig.a1.clone()),
        },
        "native move adopts the survivor workspace"
    );
    let back = host_accepted(
        &mut engine,
        &host_report(
            4,
            vec![
                host_screen("out-a", 0, "a"),
                host_screen("out-b2", 800, "b"),
            ],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b2", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na1"),
            ],
            "win-b",
            None,
        ),
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(rig.a1.clone()),
        },
        "explicitly moved window stays on the survivor"
    );
    assert!(
        host_hp_for(&back, "win-b").is_empty(),
        "no pull-back flight for the moved window: {back:?}"
    );
    assert!(
        !engine.world.workspace.displaced.contains_key("out-b"),
        "displaced record reclaimed on return"
    );
}

#[test]
fn host_displaced_member_send_stays_on_return() {
    // Independent roster: while displaced, an explicit OmniTiler
    // send moves the window to the survivor's own workspace and
    // settles there. Return does not pull it back.
    let (mut engine, rig) = host_disconnect_rig();
    // No focused window at disconnect: no displacement policy binding
    // is pending when the explicit send is issued below.
    let _gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "nb1"),
            ],
            "",
            None,
        ),
    );
    // External evidence first drops the pending displacement policy
    // (the compositor kept win-b on a survivor native), adopting the
    // survivor slot as its home; the explicit send then owns it.
    let _moved = host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "win-b",
            None,
        ),
    );
    let sent = host_accepted(
        &mut engine,
        &host_report(
            4,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "win-b",
            Some((
                11,
                WorldCommand::Send {
                    window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
                    target_output: OutputId("out-a".to_owned()),
                    target_workspace: crate::directional::WorkspaceId(rig.a1.clone()),
                    follow: false,
                },
            )),
        ),
    );
    assert!(
        sent.transfers.iter().any(|t| t.operation_id == "op-11"),
        "explicit send executes: {sent:?}"
    );
    let _arrived = host_accepted(
        &mut engine,
        &host_report(
            5,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na1"),
            ],
            "win-b",
            None,
        ),
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(rig.a1.clone()),
        },
        "settled send homes on the survivor workspace"
    );
    let back = host_accepted(
        &mut engine,
        &host_report(
            6,
            vec![
                host_screen("out-a", 0, "a"),
                host_screen("out-b2", 800, "b"),
            ],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b2", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na1"),
            ],
            "win-b",
            None,
        ),
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(rig.a1.clone()),
        },
        "sent window stays on the survivor"
    );
    assert!(
        host_hp_for(&back, "win-b").is_empty(),
        "no pull-back flight for the sent window: {back:?}"
    );
}
#[test]
fn host_indep_disconnect_user_switch_in_report_wins_immediately() {
    // Host-owned independent roster, focused window on the removed
    // display: displacement legitimately mints its policy view via
    // observed homing, but a user desktop switch carried in the
    // disconnect report itself supersedes that just-minted flight
    // at once (pre-existing behaviour). The same-report settlement
    // hold applies only to retention-widened return flights, never
    // to displacement flights.
    let mut engine = engine_settle_host();
    let _boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-b", 800, "nb1"),
            ],
            "win-b",
            None,
        ),
    );
    let a2 = engine
        .world
        .workspace
        .mapping
        .get("out-a")
        .and_then(|ring| ring.get(1).cloned())
        .expect("survivor second workspace");
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na2")],
            vec![
                host_fact("win-a", "out-a", 0, "na2"),
                host_fact("win-b", "out-a", 100, "nb1"),
            ],
            "win-b",
            None,
        ),
    );
    assert!(
        gone.transfers
            .iter()
            .all(|t| !matches!(t.kind, TransferKind::View)),
        "same-report user switch supersedes the displacement view at once: {gone:?}"
    );
    assert_eq!(
        gone.outputs
            .iter()
            .find(|o| o.output.0 == "out-a")
            .and_then(|o| o.logical_view.clone()),
        Some(a2.clone()),
        "survivor.logical_view stays the user's switched-to workspace: {gone:?}"
    );
    assert_eq!(
        engine.tx_ro(|tx| tx.effective_view(&OutputId("out-a".to_owned()))),
        Some(a2),
        "survivor shows the user's workspace"
    );
}

#[test]
fn host_return_keeps_outstanding_send_without_pullback() {
    let (mut engine, rig) = host_disconnect_rig();
    // The output disappears with a stale topology receipt: win-b still
    // names its vanished native, so the displacement policy holds
    // pending.
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "nb1"),
            ],
            "",
            None,
        ),
    );
    assert!(
        engine.world.workspace.displaced.contains_key("out-b"),
        "removed origin displaced"
    );
    let hp0 = host_hp_for(&gone, "win-b");
    assert_eq!(
        hp0.len(),
        1,
        "displacement policy pending: {:?}",
        gone.transfers
    );
    // Truthful external evidence: the compositor kept win-b on a
    // survivor native, so the pending policy drops and the home adopts.
    let moved = host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "",
            None,
        ),
    );
    assert!(moved.focus_request.is_none());
    assert!(
        !engine
            .retained_transfers()
            .iter()
            .any(|t| { matches!(&t.kind, TransferKind::Window(w) if w.0 == "win-b") }),
        "policy superseded before the send: {:?}",
        engine.retained_transfers()
    );
    // Explicit same-output send of win-b onto the displaced unit hosted
    // by the survivor. The mover is the observed focus.
    let sent = host_accepted(
        &mut engine,
        &host_report(
            4,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "win-b",
            Some((
                11,
                WorldCommand::Send {
                    window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
                    target_output: OutputId("out-a".to_owned()),
                    target_workspace: crate::directional::WorkspaceId(rig.b1.clone()),
                    follow: false,
                },
            )),
        ),
    );
    assert!(
        sent.transfers.iter().any(|t| t.operation_id == "op-11"),
        "explicit send executes: {:?}",
        sent.transfers
    );
    assert_eq!(
        host_home(&engine, "win-b").workspace.0,
        rig.b1,
        "send commits the member home"
    );
    // The panel returns under a renamed handle while the send is still
    // outstanding (no arrival evidence is ever supplied). The departed
    // member stays where sent: no return pullback replaces the
    // command-owned flight.
    let back = host_accepted(
        &mut engine,
        &host_report(
            5,
            vec![host_screen("out-a", 0, "a"), host_screen("out-c", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-c", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "",
            None,
        ),
    );
    assert!(
        !engine.world.workspace.displaced.contains_key("out-b"),
        "same panel under a new handle reclaims: {:?}",
        engine.world.workspace.displaced
    );
    assert!(
        host_hp_for(&back, "win-b").is_empty(),
        "no return pullback for the departed member: {:?}",
        back.transfers
    );
    assert!(
        back.transfers.iter().any(|t| t.operation_id == "op-11"),
        "explicit departure association survives the return: {:?}",
        back.transfers
    );
    assert_eq!(
        host_home(&engine, "win-b").workspace.0,
        rig.b1,
        "departed member keeps its unit"
    );
    assert!(
        engine
            .world
            .settlement
            .native_map
            .keys()
            .all(|(out, _)| out != "out-b"),
        "no stale origin bindings pin the dead handle: {:?}",
        engine.world.settlement.native_map
    );
    // Quiescent follow-up: still no pullback, still no leak.
    let quiet = host_accepted(
        &mut engine,
        &host_report(
            6,
            vec![host_screen("out-a", 0, "a"), host_screen("out-c", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-c", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "",
            None,
        ),
    );
    assert!(
        host_hp_for(&quiet, "win-b").is_empty()
            && !engine
                .retained_transfers()
                .iter()
                .any(|t| t.operation_id.starts_with("op-hp-")),
        "quiescence leaks no return flight: {:?} {:?}",
        quiet.transfers,
        engine.retained_transfers()
    );
    assert!(
        engine
            .retained_transfers()
            .iter()
            .any(|t| t.operation_id == "op-11"),
        "genuinely outstanding send stays retained"
    );
}

#[test]
fn host_newcomer_admits_survivor_unit_and_pending_policy_still_returns() {
    let (mut engine, rig) = host_disconnect_rig();
    // Disconnect with a stale topology receipt: win-b still names its
    // vanished native, so the displacement policy holds pending.
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "nb1"),
            ],
            "",
            None,
        ),
    );
    assert!(
        engine.world.workspace.displaced.contains_key("out-b"),
        "removed origin displaced"
    );
    let hp1 = host_hp_for(&gone, "win-b");
    assert_eq!(
        hp1.len(),
        1,
        "displacement mints one pull-aside flight: {:?}",
        gone.transfers
    );
    // A newcomer during the absence admits the survivor's own unit: it
    // is not displaced, and the pending policy is untouched.
    let arrival = host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-n", "out-a", 400, "na2"),
                host_fact("win-b", "out-a", 100, "nb1"),
            ],
            "",
            None,
        ),
    );
    assert_eq!(
        host_home(&engine, "win-n"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(rig.a2.clone()),
        },
        "newcomer admits the survivor unit"
    );
    assert!(
        host_hp_for(&arrival, "win-n").is_empty()
            && !engine
                .retained_transfers()
                .iter()
                .any(|t| { matches!(&t.kind, TransferKind::Window(w) if w.0 == "win-n") }),
        "newcomer rides no hotplug flight: {:?}",
        arrival.transfers
    );
    assert!(
        !engine
            .world
            .focus
            .automatic_focus_tokens
            .contains_key(&WindowId("win-a".to_owned()))
            && !engine
                .world
                .focus
                .automatic_focus_tokens
                .contains_key(&WindowId("win-b".to_owned())),
        "newcomer birth takes no focus token for pre-existing members: {:?}",
        engine.world.focus.automatic_focus_tokens
    );
    assert!(
        engine
            .retained_transfers()
            .iter()
            .any(|t| t.operation_id == hp1[0]),
        "displacement policy still pending across the newcomer report"
    );
    // The panel returns under a renamed handle while the displacement
    // policy is still pending and members are unrestored. The return
    // must replace the pending policy with a pull-back flight (never
    // skip it, never keep both).
    let back = host_accepted(
        &mut engine,
        &host_report(
            4,
            vec![host_screen("out-a", 0, "a"), host_screen("out-c", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-c", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-n", "out-a", 400, "na2"),
                host_fact("win-b", "out-a", 100, "nb1"),
            ],
            "",
            None,
        ),
    );
    assert!(
        !engine.world.workspace.displaced.contains_key("out-b"),
        "same panel under a new handle reclaims: {:?}",
        engine.world.workspace.displaced
    );
    let hp2 = host_hp_for(&back, "win-b");
    assert_eq!(
        hp2.len(),
        1,
        "return replaces the pending policy with one pull-back: {:?}",
        back.transfers
    );
    assert_ne!(
        hp2[0], hp1[0],
        "return mints a fresh pull-back, never republishes the pending policy"
    );
    assert!(
        !engine
            .retained_transfers()
            .iter()
            .any(|t| t.operation_id == hp1[0]),
        "superseded displacement policy retires"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .native_map
            .get(&("out-c".to_owned(), "nb1".to_owned())),
        Some(&rig.b1),
        "carried binding reclaims the owned unit"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .native_map
            .get(&("out-c".to_owned(), "nb2".to_owned())),
        Some(&rig.b2),
        "carried binding reclaims the sibling unit"
    );
    assert!(
        engine
            .world
            .settlement
            .native_map
            .keys()
            .all(|(out, _)| out != "out-b"),
        "no stale origin bindings pin the dead handle: {:?}",
        engine.world.settlement.native_map
    );
    assert_eq!(
        host_home(&engine, "win-n"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(rig.a2.clone()),
        },
        "newcomer excluded from the return"
    );
    assert!(
        host_hp_for(&back, "win-n").is_empty(),
        "return mints no flight for the newcomer: {:?}",
        back.transfers
    );
    // The adapter actuates the pull-back: arrival settles the return
    // flight and the world drains with separate homes preserved.
    let settled = host_accepted(
        &mut engine,
        &host_report(
            5,
            vec![host_screen("out-a", 0, "a"), host_screen("out-c", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-c", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-n", "out-a", 400, "na2"),
                host_fact("win-b", "out-c", 800, "nb1"),
            ],
            "",
            None,
        ),
    );
    assert!(
        host_hp_for(&settled, "win-b").is_empty()
            && !engine
                .retained_transfers()
                .iter()
                .any(|t| { matches!(&t.kind, TransferKind::Window(w) if w.0 == "win-b") }),
        "arrival settles the return flight: {:?} {:?}",
        settled.transfers,
        engine.retained_transfers()
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-c".to_owned()),
            workspace: WorkspaceId(rig.b1.clone()),
        },
        "returned member home"
    );
    assert_eq!(
        host_home(&engine, "win-n"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(rig.a2.clone()),
        },
        "survivor home preserved"
    );
    let live_trailing = engine
        .world
        .workspace
        .mapping
        .get("out-a")
        .and_then(|ring| ring.last().cloned())
        .expect("live trailing spare");
    assert_eq!(
        settled.native_creations.len(),
        1,
        "live trailing spare requests backing: {:?}",
        settled.native_creations
    );
    assert_eq!(
        settled.native_creations[0].logical_workspace, live_trailing,
        "creation targets the live trailing spare: {:?}",
        settled.native_creations
    );
    assert!(
        engine
            .world
            .settlement
            .retained_creations
            .iter()
            .all(|c| !c.ambiguous),
        "retained creation stays non-ambiguous: {:?}",
        engine.world.settlement.retained_creations
    );
}

#[test]
fn host_external_native_move_supersedes_pending_policy() {
    let (mut engine, rig) = host_disconnect_rig();
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "nb1"),
            ],
            "",
            None,
        ),
    );
    assert_eq!(
        host_hp_for(&gone, "win-b").len(),
        1,
        "displacement policy pending: {:?}",
        gone.transfers
    );
    // Genuine external move while the policy is pending: the adapter
    // reports win-b on a different known survivor native. Truth wins
    // immediately: the policy drops and the receipt adopts.
    let moved = host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "",
            None,
        ),
    );
    assert!(
        host_hp_for(&moved, "win-b").is_empty()
            && !engine
                .retained_transfers()
                .iter()
                .any(|t| { matches!(&t.kind, TransferKind::Window(w) if w.0 == "win-b") }),
        "different known native supersedes the pending policy: {:?} {:?}",
        moved.transfers,
        engine.retained_transfers()
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(rig.a2.clone()),
        },
        "external receipt adopts"
    );
    // The panel returns; the departed member is not on a returning
    // unit, so no pull-back may mint.
    let back = host_accepted(
        &mut engine,
        &host_report(
            4,
            vec![host_screen("out-a", 0, "a"), host_screen("out-c", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-c", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "",
            None,
        ),
    );
    assert!(
        !engine.world.workspace.displaced.contains_key("out-b"),
        "panel reclaims: {:?}",
        engine.world.workspace.displaced
    );
    assert!(
        host_hp_for(&back, "win-b").is_empty()
            && !engine
                .retained_transfers()
                .iter()
                .any(|t| { matches!(&t.kind, TransferKind::Window(w) if w.0 == "win-b") }),
        "no return pullback off the returning unit: {:?} {:?}",
        back.transfers,
        engine.retained_transfers()
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(rig.a2.clone()),
        },
        "external home survives the return"
    );
}

#[test]
fn host_backed_unit_move_back_truth_wins_then_returns() {
    let (mut engine, rig) = host_disconnect_rig();
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_unknown_fact("win-b", "out-a", 100),
            ],
            "",
            None,
        ),
    );
    // Unknown native evidence holds the displacement policy too (not
    // just an explicit stale native).
    assert_eq!(
        host_hp_for(&gone, "win-b").len(),
        1,
        "unknown evidence holds policy pending: {:?}",
        gone.transfers
    );
    // An inventory gap also holds: partial observations never prove.
    let mut gapped = host_report(
        3,
        vec![host_screen("out-a", 0, "a")],
        vec![host_native("out-a", &["na1", "na2"], "na1")],
        vec![
            host_fact("win-a", "out-a", 0, "na1"),
            host_unknown_fact("win-b", "out-a", 100),
        ],
        "",
        None,
    );
    gapped.inventory_complete = false;
    let held_gap = host_accepted(&mut engine, &gapped);
    assert_eq!(
        host_hp_for(&held_gap, "win-b"),
        host_hp_for(&gone, "win-b"),
        "inventory gap republishes the pending policy without re-minting: {:?} {:?}",
        held_gap.transfers,
        engine.retained_transfers()
    );
    // Back the displaced unit before any external move: the adapter
    // fulfills the outstanding creation desire while the member still
    // needs it. Desires mint at displacement and stay retained; read
    // them there. Only the occupied unit wants backing; trailing
    // spares need none. Fulfilling after the member leaves would let
    // the ordinary prune drop the emptied desire, so the order here
    // is load-bearing.
    let new_natives = ["na3", "na4"];
    let desires: Vec<(String, String, String, Vec<String>)> = gone
        .native_creations
        .iter()
        .enumerate()
        .map(|(index, d)| {
            (
                d.operation_id.clone(),
                d.logical_workspace.clone(),
                new_natives[index].to_owned(),
                vec!["na1".to_owned(), "na2".to_owned()],
            )
        })
        .collect();
    assert!(
        !desires.is_empty(),
        "displaced units want backing: {:?}",
        gone.native_creations
    );
    let mut backing = host_report(
        4,
        vec![host_screen("out-a", 0, "a")],
        vec![host_native("out-a", &["na1", "na2", "na3", "na4"], "na1")],
        vec![
            host_fact("win-a", "out-a", 0, "na1"),
            host_unknown_fact("win-b", "out-a", 100),
        ],
        "",
        None,
    );
    backing.creation_attempts = desires
        .iter()
        .map(|(op, logical, created, before)| NativeCreationAttempt {
            operation_id: op.clone(),
            logical_workspace: logical.clone(),
            target_output: OutputId("out-a".to_owned()),
            setter: FrameSetter::Accepted,
            order_before: before.clone(),
            order_after: vec![
                "na1".to_owned(),
                "na2".to_owned(),
                "na3".to_owned(),
                "na4".to_owned(),
            ],
            created_native: Some(created.clone()),
            attempt_ms: 15,
        })
        .collect();
    let backed = host_accepted(&mut engine, &backing);
    for (_, logical, created, _) in &desires {
        assert_eq!(
            engine
                .world
                .settlement
                .native_map
                .get(&("out-a".to_owned(), created.clone())),
            Some(logical),
            "distinct backing binds {logical} to {created}: {:?}",
            engine.world.settlement.native_map
        );
    }
    assert!(
        backed.native_creations.is_empty()
            && engine
                .world
                .settlement
                .retained_creations
                .iter()
                .all(|c| !c.ambiguous),
        "backing settles creation desires: {:?} {:?}",
        backed.native_creations,
        engine.world.settlement.retained_creations
    );
    // External move onto the survivor's other unit supersedes policy.
    host_accepted(
        &mut engine,
        &host_report(
            5,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2", "na3", "na4"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "",
            None,
        ),
    );
    assert!(
        !engine
            .retained_transfers()
            .iter()
            .any(|t| { matches!(&t.kind, TransferKind::Window(w) if w.0 == "win-b") }),
        "policy superseded: {:?}",
        engine.retained_transfers()
    );
    // External move back onto the originally displaced (now distinctly
    // backed) unit: truth wins again, home adopts, no flight mints.
    let home_again = host_accepted(
        &mut engine,
        &host_report(
            6,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2", "na3", "na4"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na3"),
            ],
            "",
            None,
        ),
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(rig.b1.clone()),
        },
        "move back onto backed unit adopts"
    );
    assert!(
        home_again
            .transfers
            .iter()
            .all(|t| { !matches!(&t.kind, TransferKind::Window(w) if w.0 == "win-b") }),
        "truthful receipt mints no flight: {:?}",
        home_again.transfers
    );
    // Return now pulls back: the member is home on the returning unit.
    let back = host_accepted(
        &mut engine,
        &host_report(
            7,
            vec![host_screen("out-a", 0, "a"), host_screen("out-c", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2", "na3", "na4"], "na1"),
                host_native("out-c", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na3"),
            ],
            "",
            None,
        ),
    );
    let hp = host_hp_for(&back, "win-b");
    assert_eq!(
        hp.len(),
        1,
        "member home on the returning unit rides home: {:?}",
        back.transfers
    );
    assert_eq!(
        back.transfers
            .iter()
            .find(|t| t.operation_id == hp[0])
            .map(|t| (t.target_output.0.clone(), t.target_workspace.clone())),
        Some(("out-c".to_owned(), rig.b1.clone())),
        "pull-back targets the reclaimed unit"
    );
    // Arrival drains everything with separate homes preserved.
    let settled = host_accepted(
        &mut engine,
        &host_report(
            8,
            vec![host_screen("out-a", 0, "a"), host_screen("out-c", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2", "na3", "na4"], "na1"),
                host_native("out-c", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-c", 800, "nb1"),
            ],
            "",
            None,
        ),
    );
    assert!(settled.focus_request.is_none());
    assert!(
        !engine
            .retained_transfers()
            .iter()
            .any(|t| { matches!(&t.kind, TransferKind::Window(w) if w.0 == "win-b") })
            && !engine
                .retained_transfers()
                .iter()
                .any(|t| t.operation_id.starts_with("op-hp-")),
        "arrival drains return flights: {:?}",
        engine.retained_transfers()
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-c".to_owned()),
            workspace: WorkspaceId(rig.b1.clone()),
        },
        "returned member home"
    );
    assert_eq!(
        host_home(&engine, "win-a"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(rig.a1.clone()),
        },
        "survivor home preserved"
    );
    assert!(
        engine
            .world
            .settlement
            .native_map
            .keys()
            .all(|(out, _)| out != "out-b"),
        "no stale origin bindings: {:?}",
        engine.world.settlement.native_map
    );
}

#[test]
fn native_value_without_capability_rejects_pipeline_unchanged() {
    // Native-free engines carry no native vocabulary: a report naming
    // a native workspace value refuses at the boundary, so later
    // settlement never observes it. This pins the native-free contract
    // while host-owned tests above supply the same values lawfully.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    assert!(
        !engine.connection.host_owned_workspace_domains(),
        "control engine is native-free"
    );
    let mut valued = fact("win-a", "out-a", 0);
    valued.native_workspace = NativeWorkspaceFact::Value("na1".to_owned());
    let report = report_v4_simple(
        1,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![valued],
        Vec::new(),
        Vec::new(),
    );
    match engine.handle_report(&report, &[]).0 {
        crate::world_run_v4::V4RunOutcome::Rejected { message, .. } => assert_eq!(
            message, "native-without-capability",
            "native value refuses without the capability"
        ),
        other => panic!("expected rejection, got {other:?}"),
    }
}

#[test]
fn settle_policy_hold_ignores_value_without_capability() {
    // Capability-off settlement holds a hotplug policy flight even when
    // the staged fact names a native value: without host-owned
    // evidence no value ever proves external input. Seeded ledgers
    // drive the real sweep; the pipeline above can never stage this
    // combination (it rejects at the boundary).
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    assert!(
        !engine.connection.host_owned_workspace_domains(),
        "control engine is native-free"
    );
    let window = WindowId("win-b".to_owned());
    let mut valued = fact("win-b", "out-c", 800);
    valued.native_workspace = NativeWorkspaceFact::Value("nx9".to_owned());
    engine.world.staged.facts.insert(window.clone(), valued);
    engine.world.staged.homing.insert(
        window.clone(),
        DomainKey {
            output: OutputId("out-c".to_owned()),
            workspace: WorkspaceId("ws-9".to_owned()),
        },
    );
    engine.world.settlement.retained.push(RetainedTransfer {
        target: TransferTarget {
            operation_id: "op-hp-1-0".to_owned(),
            kind: TransferKind::Window(window.clone()),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: "ws-3".to_owned(),
            follow: false,
            held: false,
        },
        policy: true,
        fresh_placement: false,
        command_seq: None,
        source_output: OutputId("out-b".to_owned()),
        source_workspace: "ws-3".to_owned(),
        members: Vec::new(),
        migration_refill: None,
        migration_parent_op: None,
        migration_initial_empty: false,
        migration_source_index: None,
        migration_source_view: None,
        migration_target_view: None,
        migration_terminal: None,
        migration_selection_rev: None,
        pending_member: None,
        member_predecessors: Vec::new(),
        predecessor_overflowed: false,
        pending_members: BTreeMap::new(),
        pending_view: None,
        detached_destination: None,
        swap: None,
    });
    let issue = EventIssue {
        owner: OwnerId::parse("adapter-1").expect("owner"),
        correlation: CorrelationId::parse("req-9").expect("correlation"),
    };
    engine.tx(|tx| tx.settle_rest(None, &issue, false));
    assert!(
        engine
            .retained_transfers()
            .iter()
            .any(|t| t.operation_id == "op-hp-1-0"),
        "capability-off policy holds on value evidence: {:?}",
        engine.retained_transfers()
    );
}

#[test]
fn host_predisconnect_send_survives_displacement_without_replacement() {
    let (mut engine, rig) = host_disconnect_rig();
    // Two explicit same-output sends filed before the disconnect: win-b
    // rides b1 -> b2 on the doomed output, win-a rides a1 -> a2 on the
    // survivor. Neither has arrival evidence, so both stay outstanding.
    let sent_b = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-b", 800, "nb1"),
            ],
            "win-b",
            Some((
                11,
                WorldCommand::Send {
                    window: crate::directional::WindowSubject::Window(WindowId("win-b".to_owned())),
                    target_output: OutputId("out-b".to_owned()),
                    target_workspace: crate::directional::WorkspaceId(rig.b2.clone()),
                    follow: false,
                },
            )),
        ),
    );
    assert!(
        sent_b.transfers.iter().any(|t| t.operation_id == "op-11"),
        "doomed-output send executes: {:?}",
        sent_b.transfers
    );
    let sent_a = host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na1"),
                host_native("out-b", &["nb1", "nb2"], "nb1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-b", 800, "nb1"),
            ],
            "win-a",
            Some((
                12,
                WorldCommand::Send {
                    window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
                    target_output: OutputId("out-a".to_owned()),
                    target_workspace: crate::directional::WorkspaceId(rig.a2.clone()),
                    follow: false,
                },
            )),
        ),
    );
    assert!(
        sent_a.transfers.iter().any(|t| t.operation_id == "op-12"),
        "survivor send executes: {:?}",
        sent_a.transfers
    );
    // The output disappears with stale topology receipts. The
    // displacement scan must replace neither command flight with a
    // policy pull-aside: win-b is a stray candidate but occupied by
    // its non-policy send, win-a is untouched on the survivor.
    let gone = host_accepted(
        &mut engine,
        &host_report(
            4,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "nb1"),
            ],
            "",
            None,
        ),
    );
    assert!(
        engine.world.workspace.displaced.contains_key("out-b"),
        "removed origin displaced"
    );
    assert!(
        host_hp_for(&gone, "win-b").is_empty() && host_hp_for(&gone, "win-a").is_empty(),
        "displacement mints no policy over either command flight: {:?}",
        gone.transfers
    );
    assert!(
        !engine
            .retained_transfers()
            .iter()
            .any(|t| t.operation_id.starts_with("op-hp-")),
        "no policy flight minted at all: {:?}",
        engine.retained_transfers()
    );
    // The survivor send stays outstanding on its live target. The
    // doomed-output send reconciles through the rehome (its member is
    // already on the target workspace b2, now hosted by the survivor),
    // so it settles without any policy replacement.
    assert!(
        engine
            .retained_transfers()
            .iter()
            .any(|t| t.operation_id == "op-12"),
        "survivor send survives the displacement: {:?}",
        engine.retained_transfers()
    );
    assert_eq!(
        host_home(&engine, "win-a"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(rig.a2.clone()),
        },
        "survivor send home holds"
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(rig.b2.clone()),
        },
        "displaced member rekeys with its unit, never pulled aside"
    );
}

#[test]
fn host_known_value_gap_holds_policy_until_complete() {
    let (mut engine, rig) = host_disconnect_rig();
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "nb1"),
            ],
            "",
            None,
        ),
    );
    let hp0 = host_hp_for(&gone, "win-b");
    assert_eq!(
        hp0.len(),
        1,
        "displacement policy pending: {:?}",
        gone.transfers
    );
    let home0 = host_home(&engine, "win-b");
    // A known-different native value during an inventory gap still
    // holds: partial observations never prove external input.
    let mut gapped = host_report(
        3,
        vec![host_screen("out-a", 0, "a")],
        vec![host_native("out-a", &["na1", "na2"], "na1")],
        vec![
            host_fact("win-a", "out-a", 0, "na1"),
            host_fact("win-b", "out-a", 100, "na2"),
        ],
        "",
        None,
    );
    gapped.inventory_complete = false;
    let held = host_accepted(&mut engine, &gapped);
    assert_eq!(
        host_hp_for(&held, "win-b"),
        hp0,
        "gap republishes the pending policy without re-minting: {:?} {:?}",
        held.transfers,
        engine.retained_transfers()
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        home0,
        "gap holds homing on partial evidence"
    );
    // The same value on complete evidence is truth: the policy drops
    // and the receipt adopts.
    let moved = host_accepted(
        &mut engine,
        &host_report(
            4,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na1")],
            vec![
                host_fact("win-a", "out-a", 0, "na1"),
                host_fact("win-b", "out-a", 100, "na2"),
            ],
            "",
            None,
        ),
    );
    assert!(
        host_hp_for(&moved, "win-b").is_empty()
            && !engine
                .retained_transfers()
                .iter()
                .any(|t| { matches!(&t.kind, TransferKind::Window(w) if w.0 == "win-b") }),
        "complete known-different value supersedes the policy: {:?} {:?}",
        moved.transfers,
        engine.retained_transfers()
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(rig.a2.clone()),
        },
        "truthful receipt adopts on complete evidence"
    );
}

#[test]
fn host_shared_native_pending_return_before_settle() {
    let mut engine = engine_settle_host();
    let base = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["ws1", "ws2"], "ws1"),
                host_native("out-b", &["ws1", "ws2"], "ws1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "ws1"),
                host_fact("win-b", "out-b", 800, "ws1"),
            ],
            "",
            None,
        ),
    );
    assert!(base.transfers.is_empty(), "baseline actuates nothing");
    let b_ring = engine
        .world
        .workspace
        .mapping
        .get("out-b")
        .cloned()
        .unwrap_or_default();
    assert_eq!(b_ring.len(), 2, "removed adopts two natives");
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["ws1", "ws2"], "ws1")],
            vec![
                host_fact("win-a", "out-a", 0, "ws1"),
                host_fact("win-b", "out-a", 100, "ws1"),
            ],
            "",
            None,
        ),
    );
    assert!(
        engine.world.workspace.displaced.contains_key("out-b"),
        "removed displaced"
    );
    assert_eq!(
        host_hp_for(&gone, "win-b").len(),
        1,
        "displacement pending: {:?}",
        gone.transfers
    );
    let back = host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![host_screen("out-a", 0, "a"), host_screen("out-c", 800, "b")],
            vec![
                host_native("out-a", &["ws1", "ws2"], "ws1"),
                host_native("out-c", &["ws1", "ws2"], "ws1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "ws1"),
                host_fact("win-b", "out-a", 100, "ws1"),
            ],
            "",
            None,
        ),
    );
    assert!(
        !engine.world.workspace.displaced.contains_key("out-b"),
        "panel reclaims: {:?}",
        engine.world.workspace.displaced
    );
    assert_eq!(
        host_hp_for(&back, "win-b").len(),
        1,
        "shared return keeps pull-back: {:?} {:?}",
        back.transfers,
        engine.retained_transfers()
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-c".to_owned()),
            workspace: WorkspaceId(b_ring[0].clone()),
        },
        "returned member home"
    );
    let settled = host_accepted(
        &mut engine,
        &host_report(
            4,
            vec![host_screen("out-a", 0, "a"), host_screen("out-c", 800, "b")],
            vec![
                host_native("out-a", &["ws1", "ws2"], "ws1"),
                host_native("out-c", &["ws1", "ws2"], "ws1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "ws1"),
                host_fact("win-b", "out-c", 800, "ws1"),
            ],
            "",
            None,
        ),
    );
    assert!(
        host_hp_for(&settled, "win-b").is_empty()
            && !engine
                .retained_transfers()
                .iter()
                .any(|t| { matches!(&t.kind, TransferKind::Window(w) if w.0 == "win-b") }),
        "arrival settles the return: {:?} {:?}",
        settled.transfers,
        engine.retained_transfers()
    );
}

#[test]
fn host_shared_native_pending_return_genuine_supersedes() {
    let mut engine = engine_settle_host();
    let base = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["ws1", "ws2"], "ws1"),
                host_native("out-b", &["ws1", "ws2"], "ws1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "ws1"),
                host_fact("win-b", "out-b", 800, "ws1"),
            ],
            "",
            None,
        ),
    );
    assert!(base.transfers.is_empty(), "baseline actuates nothing");
    let a_ring = engine
        .world
        .workspace
        .mapping
        .get("out-a")
        .cloned()
        .unwrap_or_default();
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["ws1", "ws2"], "ws1")],
            vec![
                host_fact("win-a", "out-a", 0, "ws1"),
                host_fact("win-b", "out-a", 100, "ws1"),
            ],
            "",
            None,
        ),
    );
    assert_eq!(
        host_hp_for(&gone, "win-b").len(),
        1,
        "displacement pending: {:?}",
        gone.transfers
    );
    let back = host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![host_screen("out-a", 0, "a"), host_screen("out-c", 800, "b")],
            vec![
                host_native("out-a", &["ws1", "ws2"], "ws1"),
                host_native("out-c", &["ws1", "ws2"], "ws1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "ws1"),
                host_fact("win-b", "out-a", 100, "ws2"),
            ],
            "",
            None,
        ),
    );
    assert!(
        host_hp_for(&back, "win-b").is_empty()
            && !engine
                .retained_transfers()
                .iter()
                .any(|t| { matches!(&t.kind, TransferKind::Window(w) if w.0 == "win-b") }),
        "different known native supersedes: {:?} {:?}",
        back.transfers,
        engine.retained_transfers()
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(a_ring[1].clone()),
        },
        "external receipt adopts"
    );
}

#[test]
fn host_shared_native_pending_return_backed_source_genuine_supersedes() {
    let mut engine = engine_settle_host();
    let base = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["ws1", "ws2"], "ws1"),
                host_native("out-b", &["ws1", "ws2"], "ws1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "ws1"),
                host_fact("win-b", "out-b", 800, "ws1"),
            ],
            "",
            None,
        ),
    );
    assert!(base.transfers.is_empty(), "baseline actuates nothing");
    let a_ring = engine
        .world
        .workspace
        .mapping
        .get("out-a")
        .cloned()
        .unwrap_or_default();
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["ws1", "ws2"], "ws1")],
            vec![
                host_fact("win-a", "out-a", 0, "ws1"),
                host_fact("win-b", "out-a", 100, "ws1"),
            ],
            "",
            None,
        ),
    );
    assert_eq!(
        host_hp_for(&gone, "win-b").len(),
        1,
        "displacement pending: {:?}",
        gone.transfers
    );
    let b1 = engine
        .world
        .workspace
        .mapping
        .get("out-a")
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .find(|id| *id != a_ring[0] && *id != a_ring[1])
        .expect("hosted unit");
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "n3".to_owned()), b1.clone());
    let back = host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![host_screen("out-a", 0, "a"), host_screen("out-c", 800, "b")],
            vec![
                host_native("out-a", &["ws1", "ws2", "n3"], "ws1"),
                host_native("out-c", &["ws1", "ws2"], "ws1"),
            ],
            vec![
                host_fact("win-a", "out-a", 0, "ws1"),
                host_fact("win-b", "out-a", 100, "ws1"),
            ],
            "",
            None,
        ),
    );
    assert!(
        host_hp_for(&back, "win-b").is_empty()
            && !engine
                .retained_transfers()
                .iter()
                .any(|t| { matches!(&t.kind, TransferKind::Window(w) if w.0 == "win-b") }),
        "backed source stays authoritative: {:?} {:?}",
        back.transfers,
        engine.retained_transfers()
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(a_ring[0].clone()),
        },
        "genuine receipt adopts over backed source"
    );
}

#[test]
fn publish_v4_projects_explicit_refill_parent_for_unrelated_opaque_ids() {
    let mut engine = WorldEngine::new_test_host_owned("gen-1", "adapter-1").expect("gen");
    seed_migration_4b2d(&mut engine, "opaque-mig-parent-42");
    engine
        .world
        .settlement
        .retained
        .push(crate::world_engine::RetainedTransfer {
            target: crate::world_report::TransferTarget {
                operation_id: "unrelated-window-xfer".to_owned(),
                kind: crate::world_report::TransferKind::Window(WindowId("win-x".to_owned())),
                target_output: OutputId("out-b".to_owned()),
                target_workspace: "ws-8".to_owned(),
                follow: false,
                held: false,
            },
            policy: false,
            fresh_placement: false,
            command_seq: None,
            source_output: OutputId("out-a".to_owned()),
            source_workspace: "ws-1".to_owned(),
            members: Vec::new(),
            migration_refill: None,
            migration_parent_op: None,
            migration_initial_empty: false,
            migration_source_index: None,
            migration_source_view: None,
            migration_target_view: None,
            migration_terminal: None,
            migration_selection_rev: None,
            pending_member: None,
            member_predecessors: Vec::new(),
            predecessor_overflowed: false,
            pending_members: BTreeMap::new(),
            pending_view: None,
            detached_destination: None,
            swap: None,
        });

    let reply = engine.tx(|tx| {
        tx.publish_v4(
            crate::world_publish_v4::PublishEnvelopeV4 {
                adapter_incarnation: "adapter-1".to_owned(),
                request_id: "req-1".to_owned(),
                observation_seq: 1,
                command_consumed: false,
                issuing_revision: tx.world.state_revision + 1,
            },
            None,
            Vec::new(),
            &BTreeSet::new(),
        )
    });

    let mig = reply
        .transfers
        .iter()
        .find(|t| t.operation_id == "opaque-mig-parent-42")
        .expect("migration transfer");
    assert_eq!(mig.parent, None);

    let refill = reply
        .transfers
        .iter()
        .find(|t| t.operation_id == "view-alpha-9")
        .expect("refill transfer");
    assert_eq!(refill.parent.as_deref(), Some("opaque-mig-parent-42"));

    let win_xfer = reply
        .transfers
        .iter()
        .find(|t| t.operation_id == "unrelated-window-xfer")
        .expect("window transfer");
    assert_eq!(win_xfer.parent, None);
}

struct RestoreRig {
    a1: String,
    a2: String,
    a3: String,
    b1: String,
}

fn restore_facts(
    win_a_native: &str,
    win_b_output: &str,
    win_b_native: &str,
) -> Vec<crate::world_report::WindowFact> {
    vec![
        host_fact("win-s", "out-a", 0, "na1"),
        host_fact("win-a", "out-a", 0, win_a_native),
        host_fact("win-t", "out-a", 0, "na3"),
        host_fact("win-b", win_b_output, 100, win_b_native),
    ]
}

/// Independent-roster prefix through the actuated displacement switch:
/// out-a shows its second workspace, out-b disconnects with win-b
/// focused, the policy view shows the displaced unit on out-a, and
/// the next report proves it. Returns the engine after seq 3.
fn host_restore_prefix() -> (WorldEngine, RestoreRig) {
    let mut engine = engine_settle_host();
    let _boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2", "na3"], "na2"),
                host_native("out-b", &["nb1", "nb2"], "nb1"),
            ],
            restore_facts("na2", "out-b", "nb1"),
            "win-b",
            None,
        ),
    );
    let ring_a = engine
        .world
        .workspace
        .mapping
        .get("out-a")
        .cloned()
        .unwrap_or_default();
    let ring_b = engine
        .world
        .workspace
        .mapping
        .get("out-b")
        .cloned()
        .unwrap_or_default();
    let rig = RestoreRig {
        a1: ring_a[0].clone(),
        a2: ring_a[1].clone(),
        a3: ring_a[2].clone(),
        b1: ring_b[0].clone(),
    };
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&rig.a2),
        "survivor shows its second workspace before disconnect"
    );
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2", "na3"], "na2")],
            restore_facts("na2", "out-a", "nb1"),
            "win-b",
            None,
        ),
    );
    assert_eq!(
        host_policy_view_ops(&gone, "out-a", &rig.b1).len(),
        1,
        "displacement policy view shows the displaced unit: {gone:?}"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&rig.b1),
        "survivor retained view is the displaced unit while away"
    );
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-a"),
        None,
        "policy view does not rotate the logical toggle pair"
    );
    // Actuated: the created backing for the displaced unit is now
    // out-a's native current (nb1 stands in for the created id),
    // and the adapter's accepted attempt for the policy view lands.
    let policy_op = host_policy_view_ops(&gone, "out-a", &rig.b1)[0].clone();
    let mut actuated = host_report(
        3,
        vec![host_screen("out-a", 0, "a")],
        vec![host_native("out-a", &["na1", "na2", "na3", "nb1"], "nb1")],
        restore_facts("na2", "out-a", "nb1"),
        "win-b",
        None,
    );
    actuated.view_attempts = vec![ViewAttempt {
        operation_id: policy_op,
        target_output: OutputId("out-a".to_owned()),
        target_workspace: rig.b1.clone(),
        disposition: FrameSetter::Accepted,
        pre: Some(ViewRef::Native {
            output: OutputId("out-a".to_owned()),
            workspace: crate::ids::NativeWorkspaceId::parse("na2").expect("native id"),
        }),
        post: Some(ViewRef::Native {
            output: OutputId("out-a".to_owned()),
            workspace: crate::ids::NativeWorkspaceId::parse("nb1").expect("native id"),
        }),
        baseline: None,
        attempt_ms: 7,
        post_member: None,
    }];
    let member_op = host_hp_for(&gone, "win-b")[0].clone();
    actuated.member_attempts = vec![MemberAttempt {
        operation_id: member_op,
        window: WindowId("win-b".to_owned()),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: rig.b1.clone(),
        disposition: FrameSetter::Accepted.into(),
        pre: None,
        post: Some(WorkspaceRef::Logical {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(rig.b1.clone()),
        }),
        attempt_ms: 8,
    }];
    let _actuated = host_accepted(&mut engine, &actuated);
    assert_eq!(
        engine.world.workspace.history.previous("out-a"),
        Some(rig.a2.clone()),
        "observed history records the survivor's pre-displacement view"
    );
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-a"),
        None,
        "observed policy switch still leaves the logical pair alone"
    );
    (engine, rig)
}

fn host_restore_return(
    engine: &mut WorldEngine,
    seq: u64,
    a_order: &[&str],
    a_current: &str,
    win_a_native: &str,
) -> crate::world_report::WorldReplyV4 {
    host_accepted(
        engine,
        &host_report(
            seq,
            vec![
                host_screen("out-a", 0, "a"),
                host_screen("out-b2", 800, "b"),
            ],
            vec![
                host_native("out-a", a_order, a_current),
                host_native("out-b2", &["nb1", "nb2"], "nb1"),
            ],
            restore_facts(win_a_native, "out-a", "nb1"),
            "win-b",
            None,
        ),
    )
}

#[test]
fn host_indep_return_restores_survivor_second_view() {
    let (mut engine, rig) = host_restore_prefix();
    let back = host_restore_return(&mut engine, 4, &["na1", "na2", "na3", "nb1"], "nb1", "na2");
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-b2".to_owned()),
            workspace: WorkspaceId(rig.b1.clone()),
        },
        "displaced window rides home"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&rig.a2),
        "survivor shows its second workspace again after return: {back:?}"
    );
    assert_eq!(
        engine.tx_ro(|tx| tx.effective_view(&OutputId("out-a".to_owned()))),
        Some(rig.a2.clone()),
        "survivor effective view restored"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-b2"),
        Some(&rig.b1),
        "returning display view is the existing return policy outcome"
    );
    assert!(
        back.focus_request.is_none(),
        "restore mints no focus: {back:?}"
    );
    assert!(
        back.transfers.iter().all(|t| t.command_seq.is_none()),
        "restore invents no command: {back:?}"
    );
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-a"),
        None,
        "restore does not rotate the logical toggle pair"
    );
    assert_eq!(
        engine.world.workspace.history.previous("out-a"),
        None,
        "remembered view is consumed on return, not retained"
    );
    // Actuated restore: the survivor's native current lands on its
    // second workspace and stays there.
    let _settled = host_accepted(
        &mut engine,
        &host_report(
            5,
            vec![
                host_screen("out-a", 0, "a"),
                host_screen("out-b2", 800, "b"),
            ],
            vec![
                host_native("out-a", &["na1", "na2", "na3"], "na2"),
                host_native("out-b2", &["nb1", "nb2"], "nb1"),
            ],
            restore_facts("na2", "out-b2", "nb1"),
            "win-b",
            None,
        ),
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&rig.a2),
        "survivor view stable after actuated restore"
    );
}

#[test]
fn host_indep_return_keeps_user_switch_while_away() {
    let (mut engine, rig) = host_restore_prefix();
    // While away the user switches out-a to its third workspace and
    // stays there.
    let _switched = host_accepted(
        &mut engine,
        &host_report(
            4,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2", "na3", "nb1"], "na3")],
            restore_facts("na2", "out-a", "nb1"),
            "win-b",
            None,
        ),
    );
    assert_eq!(
        engine.tx_ro(|tx| tx.effective_view(&OutputId("out-a".to_owned()))),
        Some(rig.a3.clone()),
        "user view while away is the third workspace"
    );
    let back = host_restore_return(&mut engine, 5, &["na1", "na2", "na3", "nb1"], "na3", "na2");
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-b2".to_owned()),
            workspace: WorkspaceId(rig.b1.clone()),
        },
        "displaced window still rides home"
    );
    // The user's native choice is the effective (shown) view before
    // and after return; the synthetic policy binding still owns the
    // retained map in this harness (no return-flight attempts), so
    // the retained map is not asserted here.
    assert_eq!(
        engine.tx_ro(|tx| tx.effective_view(&OutputId("out-a".to_owned()))),
        Some(rig.a3.clone()),
        "survivor effective view is the user's latest choice after return: {back:?}"
    );
}

#[test]
fn host_indep_return_restores_latest_own_after_user_returns_to_displaced() {
    let (mut engine, rig) = host_restore_prefix();
    // User switches to the third workspace, then back to the
    // displaced unit: the most recent own view is the third.
    let _away = host_accepted(
        &mut engine,
        &host_report(
            4,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2", "na3", "nb1"], "na3")],
            restore_facts("na2", "out-a", "nb1"),
            "win-b",
            None,
        ),
    );
    let _back_to_displaced = host_accepted(
        &mut engine,
        &host_report(
            5,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2", "na3", "nb1"], "nb1")],
            restore_facts("na2", "out-a", "nb1"),
            "win-b",
            None,
        ),
    );
    assert_eq!(
        engine.world.workspace.history.previous("out-a"),
        Some(rig.a3.clone()),
        "most recent own view is remembered"
    );
    let _back = host_restore_return(&mut engine, 6, &["na1", "na2", "na3", "nb1"], "nb1", "na2");
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&rig.a3),
        "survivor restores its most recent own workspace"
    );
}

#[test]
fn host_indep_return_falls_back_to_ring_head_when_remembered_pruned() {
    let (mut engine, rig) = host_restore_prefix();
    // While away, win-a moves natively onto the first workspace;
    // the remembered second workspace empties unshown and prunes.
    // Occupancy counts are known so the empty row may retire.
    let mut a_native = host_native("out-a", &["na1", "na2", "na3", "nb1"], "nb1");
    for occ in &mut a_native.occupancy {
        occ.count = Some(match occ.native.as_str() {
            "na1" => 2,
            "na2" => 0,
            "na3" => 1,
            _ => 1,
        });
    }
    let _moved = host_accepted(
        &mut engine,
        &host_report(
            4,
            vec![host_screen("out-a", 0, "a")],
            vec![a_native],
            restore_facts("na1", "out-a", "nb1"),
            "win-b",
            None,
        ),
    );
    assert!(
        !engine
            .world
            .workspace
            .mapping
            .get("out-a")
            .is_some_and(|ring| ring.contains(&rig.a2)),
        "remembered workspace pruned while away: {:?}",
        engine.world.workspace.mapping.get("out-a")
    );
    let _back = host_restore_return(&mut engine, 5, &["na1", "na2", "na3", "nb1"], "nb1", "na1");
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&rig.a1),
        "existing ring-head fallback when the remembered workspace is gone"
    );
    assert_eq!(
        host_home(&engine, "win-b").workspace.0,
        rig.b1,
        "displaced window still rides home"
    );
}

// Both of out-b's workspaces are displaced to out-a (nb1 focused,
// nb2 occupied); the user switches out-a from the displaced nb1
// to the displaced nb2 while away. On return both displaced units
// go home, so the observed previous (nb1) leaves with them and
// out-a falls back to its ring head, not its pre-displacement
// second workspace.
#[test]
fn host_indep_return_survivor_switched_between_displaced_falls_to_ring_head() {
    let mut engine = engine_settle_host();
    let facts_to_a = |win_b2_native: &str| {
        let mut facts = restore_facts("na2", "out-a", "nb1");
        facts.push(host_fact("win-b2", "out-a", 100, win_b2_native));
        facts
    };
    let _boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2", "na3"], "na2"),
                host_native("out-b", &["nb1", "nb2"], "nb1"),
            ],
            {
                let mut facts = restore_facts("na2", "out-b", "nb1");
                facts.push(host_fact("win-b2", "out-b", 100, "nb2"));
                facts
            },
            "win-b",
            None,
        ),
    );
    let ring_a = engine
        .world
        .workspace
        .mapping
        .get("out-a")
        .cloned()
        .unwrap_or_default();
    let rig = RestoreRig {
        a1: ring_a[0].clone(),
        a2: ring_a[1].clone(),
        a3: ring_a[2].clone(),
        b1: engine
            .world
            .workspace
            .mapping
            .get("out-b")
            .and_then(|ring| ring[0].clone().into())
            .expect("out-b first workspace"),
    };
    let b2_home = engine
        .world
        .workspace
        .mapping
        .get("out-b")
        .and_then(|ring| ring.get(1).cloned())
        .expect("out-b second workspace");
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&rig.a2),
        "survivor shows its second workspace before disconnect"
    );
    let order5 = ["na1", "na2", "na3", "nb1", "nb2"];
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2", "na3"], "na2")],
            facts_to_a("nb2"),
            "win-b",
            None,
        ),
    );
    let policy_op = host_policy_view_ops(&gone, "out-a", &rig.b1)[0].clone();
    let mut actuated = host_report(
        3,
        vec![host_screen("out-a", 0, "a")],
        vec![host_native("out-a", &order5, "nb1")],
        facts_to_a("nb2"),
        "win-b",
        None,
    );
    actuated.view_attempts = vec![ViewAttempt {
        operation_id: policy_op,
        target_output: OutputId("out-a".to_owned()),
        target_workspace: rig.b1.clone(),
        disposition: FrameSetter::Accepted,
        pre: Some(ViewRef::Native {
            output: OutputId("out-a".to_owned()),
            workspace: crate::ids::NativeWorkspaceId::parse("na2").expect("native id"),
        }),
        post: Some(ViewRef::Native {
            output: OutputId("out-a".to_owned()),
            workspace: crate::ids::NativeWorkspaceId::parse("nb1").expect("native id"),
        }),
        baseline: None,
        attempt_ms: 7,
        post_member: None,
    }];
    let member_op = host_hp_for(&gone, "win-b")[0].clone();
    actuated.member_attempts = vec![MemberAttempt {
        operation_id: member_op,
        window: WindowId("win-b".to_owned()),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: rig.b1.clone(),
        disposition: FrameSetter::Accepted.into(),
        pre: None,
        post: Some(WorkspaceRef::Logical {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(rig.b1.clone()),
        }),
        attempt_ms: 8,
    }];
    let member_op2 = host_hp_for(&gone, "win-b2")[0].clone();
    actuated.member_attempts.push(MemberAttempt {
        operation_id: member_op2,
        window: WindowId("win-b2".to_owned()),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: b2_home.clone(),
        disposition: FrameSetter::Accepted.into(),
        pre: None,
        post: Some(WorkspaceRef::Logical {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(b2_home.clone()),
        }),
        attempt_ms: 9,
    });
    // Fulfil both displaced units' creation desires: the adapter
    // backs nb1 with "nb1" and nb2 with "nb2" on out-a.
    assert!(
        !gone.native_creations.is_empty(),
        "displaced units want backing: {:?}",
        gone.native_creations
    );
    actuated.creation_attempts = gone
        .native_creations
        .iter()
        .filter(|d| d.logical_workspace == rig.b1 || d.logical_workspace == b2_home)
        .map(|d| NativeCreationAttempt {
            operation_id: d.operation_id.clone(),
            logical_workspace: d.logical_workspace.clone(),
            target_output: OutputId("out-a".to_owned()),
            setter: FrameSetter::Accepted,
            order_before: vec!["na1".to_owned(), "na2".to_owned(), "na3".to_owned()],
            order_after: order5.iter().map(|s| (*s).to_owned()).collect(),
            created_native: Some(
                if d.logical_workspace == rig.b1 {
                    "nb1"
                } else {
                    "nb2"
                }
                .to_owned(),
            ),
            attempt_ms: 10,
        })
        .collect();
    let _actuated = host_accepted(&mut engine, &actuated);
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&rig.b1),
        "survivor shows the first displaced unit while away"
    );
    let b2_displaced = host_home(&engine, "win-b2").workspace.0.clone();
    assert!(
        engine
            .world
            .workspace
            .mapping
            .get("out-a")
            .is_some_and(|ring| ring.contains(&b2_displaced)),
        "second displaced unit held on out-a: {:?}",
        engine.world.workspace.mapping.get("out-a")
    );
    // User switches to the second displaced unit while away.
    let _switched = host_accepted(
        &mut engine,
        &host_report(
            4,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &order5, "nb2")],
            facts_to_a("nb2"),
            "win-b2",
            None,
        ),
    );
    let b2 = engine
        .world
        .workspace
        .views
        .get("out-a")
        .cloned()
        .expect("survivor view after user switch");
    assert_eq!(
        b2, b2_displaced,
        "user switch shows the second displaced unit"
    );
    assert_eq!(
        engine.world.workspace.history.previous("out-a"),
        Some(rig.b1.clone()),
        "observed previous is the first displaced unit"
    );
    let back = host_accepted(
        &mut engine,
        &host_report(
            5,
            vec![
                host_screen("out-a", 0, "a"),
                host_screen("out-b2", 800, "b"),
            ],
            vec![
                host_native("out-a", &order5, "nb2"),
                host_native("out-b2", &["nb1", "nb2"], "nb1"),
            ],
            facts_to_a("nb2"),
            "win-b",
            None,
        ),
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-b2".to_owned()),
            workspace: WorkspaceId(rig.b1.clone()),
        },
        "first displaced window rides home: {back:?}"
    );
    assert_eq!(
        host_home(&engine, "win-b2"),
        DomainKey {
            output: OutputId("out-b2".to_owned()),
            workspace: WorkspaceId(b2.clone()),
        },
        "second displaced window rides home"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&rig.a1),
        "observed previous left with the displaced units, so the survivor falls back to its ring head, not its pre-displacement second workspace: {back:?}"
    );
}

#[test]
fn host_indep_return_after_survivor_focused_disconnect_leaves_view() {
    // The focused window is on the survivor at disconnect: no policy
    // switch, so return leaves the survivor view exactly as it was.
    let mut engine = engine_settle_host();
    let _boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2", "na3"], "na2"),
                host_native("out-b", &["nb1", "nb2"], "nb1"),
            ],
            restore_facts("na2", "out-b", "nb1"),
            "win-a",
            None,
        ),
    );
    let a2 = engine
        .world
        .workspace
        .mapping
        .get("out-a")
        .and_then(|ring| ring.get(1).cloned())
        .expect("survivor second workspace");
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2", "na3"], "na2")],
            restore_facts("na2", "out-a", "nb1"),
            "win-a",
            None,
        ),
    );
    assert!(
        host_policy_view_ops(&gone, "out-a", &a2).is_empty(),
        "no policy view for the survivor: {gone:?}"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&a2),
        "survivor view untouched by disconnect"
    );
    let _back = host_restore_return(&mut engine, 3, &["na1", "na2", "na3"], "na2", "na2");
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&a2),
        "survivor view untouched by return when it never switched"
    );
    assert!(
        !engine.world.workspace.displaced.contains_key("out-b"),
        "displaced record reclaimed on return"
    );
}

#[test]
fn host_indep_displaced_view_never_returning_memory_overwritten_by_user() {
    let (mut engine, rig) = host_restore_prefix();
    // R never returns: user switches out-a first to its first, then
    // its third workspace. Each switch overwrites the single
    // remembered entry; nothing restores the pre-displacement view.
    let _first = host_accepted(
        &mut engine,
        &host_report(
            4,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2", "na3", "nb1"], "na1")],
            restore_facts("na2", "out-a", "nb1"),
            "win-b",
            None,
        ),
    );
    let _third = host_accepted(
        &mut engine,
        &host_report(
            5,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2", "na3", "nb1"], "na3")],
            restore_facts("na2", "out-a", "nb1"),
            "win-b",
            None,
        ),
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&rig.a3),
        "latest user view stands while away"
    );
    assert_eq!(
        engine.world.workspace.history.previous("out-a"),
        Some(rig.a1.clone()),
        "single remembered entry is the latest departing view"
    );
    assert!(
        engine.world.workspace.displaced.contains_key("out-b"),
        "displaced record still held while away"
    );
}

#[test]
fn host_indep_chain_restores_each_survivor_only_when_its_unit_leaves() {
    let mut engine = engine_settle_host();
    let _boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![
                host_screen("out-a", 0, "a"),
                host_screen("out-b", 700, "b"),
                host_screen("out-c", 1600, "c"),
            ],
            vec![
                host_native("out-a", &["na1", "na2"], "na2"),
                host_native("out-b", &["nb1", "nb2"], "nb1"),
                host_native("out-c", &["nc1", "nc2", "nc3"], "nc2"),
            ],
            vec![
                host_fact("win-s", "out-a", 0, "na1"),
                host_fact("win-a", "out-a", 0, "na2"),
                host_fact("win-b", "out-b", 700, "nb1"),
                host_fact("win-c1", "out-c", 1600, "nc1"),
                host_fact("win-c", "out-c", 1600, "nc2"),
            ],
            "win-b",
            None,
        ),
    );
    let ring = |engine: &WorldEngine, out: &str| {
        engine
            .world
            .workspace
            .mapping
            .get(out)
            .cloned()
            .unwrap_or_default()
    };
    let a2 = ring(&engine, "out-a")[1].clone();
    let b1 = ring(&engine, "out-b")[0].clone();
    let c1 = ring(&engine, "out-c")[0].clone();
    let c2 = ring(&engine, "out-c")[1].clone();
    // B disconnects onto A (nearest geometry); A shows B's unit.
    let _gone_b = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![
                host_screen("out-a", 0, "a"),
                host_screen("out-c", 1600, "c"),
            ],
            vec![
                host_native("out-a", &["na1", "na2"], "na2"),
                host_native("out-c", &["nc1", "nc2", "nc3"], "nc2"),
            ],
            vec![
                host_fact("win-s", "out-a", 0, "na1"),
                host_fact("win-a", "out-a", 0, "na2"),
                host_fact("win-b", "out-a", 100, "nb1"),
                host_fact("win-c1", "out-c", 1600, "nc1"),
                host_fact("win-c", "out-c", 1600, "nc2"),
            ],
            "win-b",
            None,
        ),
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&b1),
        "A shows B's unit while B away"
    );
    let _actuated_a = host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![
                host_screen("out-a", 0, "a"),
                host_screen("out-c", 1600, "c"),
            ],
            vec![
                host_native("out-a", &["na1", "na2", "nb1"], "nb1"),
                host_native("out-c", &["nc1", "nc2", "nc3"], "nc2"),
            ],
            vec![
                host_fact("win-s", "out-a", 0, "na1"),
                host_fact("win-a", "out-a", 0, "na2"),
                host_fact("win-b", "out-a", 100, "nb1"),
                host_fact("win-c1", "out-c", 1600, "nc1"),
                host_fact("win-c", "out-c", 1600, "nc2"),
            ],
            "win-b",
            None,
        ),
    );
    assert_eq!(
        engine.world.workspace.history.previous("out-a"),
        Some(a2.clone()),
        "A remembers its own second workspace"
    );
    // A disconnects onto C, carrying B's units; C shows B's unit.
    let _gone_a = host_accepted(
        &mut engine,
        &host_report(
            4,
            vec![host_screen("out-c", 1600, "c")],
            vec![host_native("out-c", &["nc1", "nc2", "nc3"], "nc2")],
            vec![
                host_fact("win-s", "out-c", 1600, "na1"),
                host_fact("win-a", "out-c", 1600, "na2"),
                host_fact("win-b", "out-c", 1700, "nb1"),
                host_fact("win-c1", "out-c", 1600, "nc1"),
                host_fact("win-c", "out-c", 1600, "nc2"),
            ],
            "win-b",
            None,
        ),
    );
    assert_eq!(
        engine.world.workspace.views.get("out-c"),
        Some(&b1),
        "C shows B's unit while A and B away"
    );
    let _actuated_c = host_accepted(
        &mut engine,
        &host_report(
            5,
            vec![host_screen("out-c", 1600, "c")],
            vec![host_native("out-c", &["nc1", "nc2", "nc3", "nb1"], "nb1")],
            vec![
                host_fact("win-s", "out-c", 1600, "na1"),
                host_fact("win-a", "out-c", 1600, "na2"),
                host_fact("win-b", "out-c", 1700, "nb1"),
                host_fact("win-c1", "out-c", 1600, "nc1"),
                host_fact("win-c", "out-c", 1600, "nc2"),
            ],
            "win-b",
            None,
        ),
    );
    assert_eq!(
        engine.world.workspace.history.previous("out-c"),
        Some(c2.clone()),
        "C remembers its own second workspace"
    );
    // A returns: A reclaims only its own units; B's unit stays on C,
    // so C does not restore yet.
    let _back_a = host_accepted(
        &mut engine,
        &host_report(
            6,
            vec![
                host_screen("out-a2", 0, "a"),
                host_screen("out-c", 1600, "c"),
            ],
            vec![
                host_native("out-a2", &["na1", "na2"], "na1"),
                host_native("out-c", &["nc1", "nc2", "nc3", "nb1"], "nb1"),
            ],
            vec![
                host_fact("win-s", "out-c", 1600, "na1"),
                host_fact("win-a", "out-c", 1600, "na2"),
                host_fact("win-b", "out-c", 1700, "nb1"),
                host_fact("win-c1", "out-c", 1600, "nc1"),
                host_fact("win-c", "out-c", 1600, "nc2"),
            ],
            "win-b",
            None,
        ),
    );
    assert_eq!(
        host_home(&engine, "win-a"),
        DomainKey {
            output: OutputId("out-a2".to_owned()),
            workspace: WorkspaceId(a2.clone()),
        },
        "A reclaims its own unit"
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-c".to_owned()),
            workspace: WorkspaceId(b1.clone()),
        },
        "B's unit stays hosted on C after A's return"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-c"),
        Some(&b1),
        "C still shows B's unit after A's return"
    );
    let a_view_after_return = engine.world.workspace.views.get("out-a2").cloned();
    // B returns: B's unit leaves C, so C restores its own second
    // workspace; A's view is untouched.
    let _back_b = host_accepted(
        &mut engine,
        &host_report(
            7,
            vec![
                host_screen("out-a2", 0, "a"),
                host_screen("out-b2", 700, "b"),
                host_screen("out-c", 1600, "c"),
            ],
            vec![
                host_native("out-a2", &["na1", "na2"], "na1"),
                host_native("out-b2", &["nb1", "nb2"], "nb1"),
                host_native("out-c", &["nc1", "nc2", "nc3", "nb1"], "nb1"),
            ],
            vec![
                host_fact("win-s", "out-a2", 0, "na1"),
                host_fact("win-a", "out-a2", 0, "na2"),
                host_fact("win-b", "out-c", 1700, "nb1"),
                host_fact("win-c1", "out-c", 1600, "nc1"),
                host_fact("win-c", "out-c", 1600, "nc2"),
            ],
            "win-b",
            None,
        ),
    );
    assert_eq!(
        host_home(&engine, "win-b"),
        DomainKey {
            output: OutputId("out-b2".to_owned()),
            workspace: WorkspaceId(b1.clone()),
        },
        "B reclaims its unit from C"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-c"),
        Some(&c2),
        "C restores its own second workspace when B's unit leaves"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a2"),
        a_view_after_return.as_ref(),
        "A's view untouched by B's return"
    );
    assert_ne!(
        Some(&c1),
        engine.world.workspace.views.get("out-c"),
        "C did not fall back to its ring head"
    );
    assert!(
        engine.world.workspace.displaced.is_empty(),
        "all displaced records reclaimed"
    );
}

// The user selects the survivor's second workspace before the
// disconnect, so the logical toggle previous is the ring head.
// Policy displacement and the return restore must not rotate the
// logical pair; a later SelectPrevious still targets the ring head,
// now as a real select because the restored current differs from it
// (the pre-change ring-head current would have made it AlreadyThere).
#[test]
fn host_indep_restore_leaves_logical_previous_toggle_target() {
    let mut engine = engine_settle_host();
    let screens2 = || vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")];
    let natives_a = |current: &str| {
        vec![
            host_native("out-a", &["na1", "na2", "na3"], current),
            host_native("out-b", &["nb1", "nb2"], "nb1"),
        ]
    };
    let _boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            screens2(),
            natives_a("na1"),
            restore_facts("na2", "out-b", "nb1"),
            "win-b",
            None,
        ),
    );
    let ring_a = engine
        .world
        .workspace
        .mapping
        .get("out-a")
        .cloned()
        .unwrap_or_default();
    let ring_b = engine
        .world
        .workspace
        .mapping
        .get("out-b")
        .cloned()
        .unwrap_or_default();
    let (a1, a2, b1) = (ring_a[0].clone(), ring_a[1].clone(), ring_b[0].clone());
    // User selects the second workspace: logical previous becomes a1.
    let _sel = host_accepted(
        &mut engine,
        &host_report(
            2,
            screens2(),
            natives_a("na1"),
            restore_facts("na2", "out-b", "nb1"),
            "win-b",
            Some((
                1,
                WorldCommand::SelectWorkspace {
                    output: OutputId("out-a".to_owned()),
                    workspace: WorkspaceId(a2.clone()),
                },
            )),
        ),
    );
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-a"),
        Some(a1.clone()),
        "user select rotates the logical pair to the ring head"
    );
    // Adapter lands the switch.
    let _landed = host_accepted(
        &mut engine,
        &host_report(
            3,
            screens2(),
            natives_a("na2"),
            restore_facts("na2", "out-b", "nb1"),
            "win-b",
            None,
        ),
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&a2),
        "survivor shows its second workspace"
    );
    // Disconnect with win-b focused; policy shows b1 on out-a.
    let gone = host_accepted(
        &mut engine,
        &host_report(
            4,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2", "na3"], "na2")],
            restore_facts("na2", "out-a", "nb1"),
            "win-b",
            None,
        ),
    );
    let policy_op = host_policy_view_ops(&gone, "out-a", &b1)[0].clone();
    let mut actuated = host_report(
        5,
        vec![host_screen("out-a", 0, "a")],
        vec![host_native("out-a", &["na1", "na2", "na3", "nb1"], "nb1")],
        restore_facts("na2", "out-a", "nb1"),
        "win-b",
        None,
    );
    actuated.view_attempts = vec![ViewAttempt {
        operation_id: policy_op.clone(),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: b1.clone(),
        disposition: FrameSetter::Accepted,
        pre: Some(ViewRef::Native {
            output: OutputId("out-a".to_owned()),
            workspace: crate::ids::NativeWorkspaceId::parse("na2").expect("native id"),
        }),
        post: Some(ViewRef::Native {
            output: OutputId("out-a".to_owned()),
            workspace: crate::ids::NativeWorkspaceId::parse("nb1").expect("native id"),
        }),
        baseline: None,
        attempt_ms: 7,
        post_member: None,
    }];
    let member_op = host_hp_for(&gone, "win-b")[0].clone();
    actuated.member_attempts = vec![MemberAttempt {
        operation_id: member_op,
        window: WindowId("win-b".to_owned()),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: b1.clone(),
        disposition: FrameSetter::Accepted.into(),
        pre: None,
        post: Some(WorkspaceRef::Logical {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(b1.clone()),
        }),
        attempt_ms: 8,
    }];
    let _actuated = host_accepted(&mut engine, &actuated);
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-a"),
        Some(a1.clone()),
        "policy displacement leaves the logical pair alone"
    );
    // Return: restore shows a2 again.
    let back = host_restore_return(&mut engine, 6, &["na1", "na2", "na3", "nb1"], "nb1", "na2");
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&a2),
        "restore returns the survivor to its second workspace: {back:?}"
    );
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-a"),
        Some(a1.clone()),
        "restore leaves the logical pair alone"
    );
    // Toggle now reselects a1 (the pre-change ring-head current would
    // have made the same toggle AlreadyThere).
    let toggled = host_accepted(
        &mut engine,
        &host_report(
            7,
            vec![
                host_screen("out-a", 0, "a"),
                host_screen("out-b2", 800, "b"),
            ],
            vec![
                host_native("out-a", &["na1", "na2", "na3", "nb1"], "na2"),
                host_native("out-b2", &["nb1", "nb2"], "nb1"),
            ],
            restore_facts("na2", "out-a", "nb1"),
            "win-b",
            Some((
                2,
                WorldCommand::SelectPrevious {
                    output: Some(OutputId("out-a".to_owned())),
                },
            )),
        ),
    );
    assert!(
        toggled.transfers.iter().any(|transfer| {
            transfer.target_output.0 == "out-a"
                && transfer.target_workspace == a1
                && matches!(transfer.kind, TransferKind::View)
        }),
        "toggle targets the unchanged logical previous a1: {toggled:?}"
    );
}

fn ret_view(engine: &WorldEngine, output: &str) -> Option<String> {
    engine.world.workspace.views.get(output).cloned()
}

/// Independent-roster boot: out-a shows its second workspace (na2),
/// out-b shows its second (nb2) with win-b on nb1 and win-b2 on nb2,
/// focus on win-a. Returns `(engine, a1, a2, b1, b2)`.
fn host_indep_second_views_rig() -> (WorldEngine, String, String, String, String) {
    let mut engine = engine_settle_host();
    let mut boot_facts = restore_facts("na2", "out-b", "nb1");
    boot_facts.push(host_fact("win-b2", "out-b", 100, "nb2"));
    let _boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2", "na3"], "na2"),
                host_native("out-b", &["nb1", "nb2"], "nb2"),
            ],
            boot_facts,
            "win-a",
            None,
        ),
    );
    let ring_a = engine
        .world
        .workspace
        .mapping
        .get("out-a")
        .cloned()
        .unwrap_or_default();
    let ring_b = engine
        .world
        .workspace
        .mapping
        .get("out-b")
        .cloned()
        .unwrap_or_default();
    let (a1, a2) = (ring_a[0].clone(), ring_a[1].clone());
    let (b1, b2) = (ring_b[0].clone(), ring_b[1].clone());
    assert_eq!(
        ret_view(&engine, "out-a").as_deref(),
        Some(a2.as_str()),
        "precondition: out-a shows its second workspace"
    );
    assert_eq!(
        ret_view(&engine, "out-b").as_deref(),
        Some(b2.as_str()),
        "precondition: out-b shows its second workspace"
    );
    (engine, a1, a2, b1, b2)
}

fn host_indep_second_views_facts_away() -> Vec<crate::world_report::WindowFact> {
    let mut facts = restore_facts("na2", "out-a", "nb1");
    facts.push(host_fact("win-b2", "out-a", 100, "nb2"));
    facts
}

#[test]
fn host_indep_return_rapid_restores_survivor_second_view() {
    // D1 rapid on a host-owned independent roster: out-b unplugs
    // with win-b focused, the policy switch to the displaced unit
    // is minted on out-a, and out-b returns in the very next
    // report before any echo proves that switch (out-a still
    // echoes na2). The survivor must still restore a2.
    let mut engine = engine_settle_host();
    let _boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2", "na3"], "na2"),
                host_native("out-b", &["nb1", "nb2"], "nb1"),
            ],
            restore_facts("na2", "out-b", "nb1"),
            "win-b",
            None,
        ),
    );
    let ring_a = engine
        .world
        .workspace
        .mapping
        .get("out-a")
        .cloned()
        .unwrap_or_default();
    let (a1, a2) = (ring_a[0].clone(), ring_a[1].clone());
    let b1 = engine
        .world
        .workspace
        .mapping
        .get("out-b")
        .and_then(|ring| ring.first().cloned())
        .expect("out-b first workspace");
    let gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2", "na3"], "na2")],
            restore_facts("na2", "out-a", "nb1"),
            "win-b",
            None,
        ),
    );
    assert_eq!(
        host_policy_view_ops(&gone, "out-a", &b1).len(),
        1,
        "displacement policy view minted: {gone:?}"
    );
    // Rapid return: the creation for the displaced backing lands,
    // but out-a's echo still names na2 (the policy switch never
    // proved). No view attempt accompanies the return.
    let mut back_report = host_report(
        3,
        vec![
            host_screen("out-a", 0, "a"),
            host_screen("out-b2", 800, "b"),
        ],
        vec![
            host_native("out-a", &["na1", "na2", "na3", "nb1"], "na2"),
            host_native("out-b2", &["nb1", "nb2"], "nb1"),
        ],
        restore_facts("na2", "out-a", "nb1"),
        "win-b",
        None,
    );
    back_report.creation_attempts = gone
        .native_creations
        .iter()
        .filter(|d| d.logical_workspace == b1)
        .map(|d| NativeCreationAttempt {
            operation_id: d.operation_id.clone(),
            logical_workspace: d.logical_workspace.clone(),
            target_output: OutputId("out-a".to_owned()),
            setter: FrameSetter::Accepted,
            order_before: vec!["na1".to_owned(), "na2".to_owned(), "na3".to_owned()],
            order_after: vec![
                "na1".to_owned(),
                "na2".to_owned(),
                "na3".to_owned(),
                "nb1".to_owned(),
            ],
            created_native: Some("nb1".to_owned()),
            attempt_ms: 10,
        })
        .collect();
    let back = host_accepted(&mut engine, &back_report);
    assert_eq!(
        ret_view(&engine, "out-a").as_deref(),
        Some(a2.as_str()),
        "survivor restores its second workspace on rapid return (not head {a1}): {back:?}"
    );
    assert_eq!(
        ret_view(&engine, "out-b2").as_deref(),
        Some(b1.as_str()),
        "returning display shows the focused workspace"
    );
}

#[test]
fn host_indep_return_shows_disconnect_time_active_workspace() {
    // D7 independent: out-b was showing b2 when unplugged and
    // focus stayed on win-a, so the returning display shows b2
    // under a policy view even though its panel currently shows
    // nb1 in the return report.
    let (mut engine, _a1, a2, _b1, b2) = host_indep_second_views_rig();
    let _gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2", "na3"], "na2")],
            host_indep_second_views_facts_away(),
            "win-a",
            None,
        ),
    );
    assert!(
        engine.world.workspace.displaced.contains_key("out-b"),
        "out-b displaced"
    );
    let back = host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![
                host_screen("out-a", 0, "a"),
                host_screen("out-b2", 800, "b"),
            ],
            vec![
                host_native("out-a", &["na1", "na2", "na3"], "na2"),
                host_native("out-b2", &["nb1", "nb2"], "nb1"),
            ],
            host_indep_second_views_facts_away(),
            "win-a",
            None,
        ),
    );
    assert_eq!(
        ret_view(&engine, "out-b2").as_deref(),
        Some(b2.as_str()),
        "returning display shows its disconnect-time active workspace: {back:?}"
    );
    assert_eq!(
        host_policy_view_ops(&back, "out-b2", &b2).len(),
        1,
        "one policy view flight actuates the remembered active workspace: {back:?}"
    );
    assert_eq!(
        ret_view(&engine, "out-a").as_deref(),
        Some(a2.as_str()),
        "survivor view unchanged"
    );
}

#[test]
fn host_indep_return_focused_workspace_overrides_active() {
    // D7 focused override (independent): active at disconnect was
    // b2, but focused win-b homes on returning b1, so the
    // returning display shows b1.
    let (mut engine, _a1, _a2, b1, _b2) = host_indep_second_views_rig();
    let _gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2", "na3"], "na2")],
            host_indep_second_views_facts_away(),
            "win-a",
            None,
        ),
    );
    let back = host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![
                host_screen("out-a", 0, "a"),
                host_screen("out-b2", 800, "b"),
            ],
            vec![
                host_native("out-a", &["na1", "na2", "na3"], "na2"),
                host_native("out-b2", &["nb1", "nb2"], "nb2"),
            ],
            host_indep_second_views_facts_away(),
            "win-b",
            None,
        ),
    );
    assert_eq!(
        ret_view(&engine, "out-b2").as_deref(),
        Some(b1.as_str()),
        "focused returning workspace wins over disconnect-time active: {back:?}"
    );
    assert_eq!(
        host_policy_view_ops(&back, "out-b2", &b1).len(),
        1,
        "focused return policy flight minted: {back:?}"
    );
}

#[test]
fn host_shared_return_shows_disconnect_time_active_workspace() {
    // D7 shared roster: out-b was showing its second slot (na2)
    // when unplugged, focus stayed on win-a; on return under a
    // renamed handle the returning display shows that slot's
    // workspace under a policy view.
    let mut engine = engine_settle_host_shared();
    let _boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na2"),
                host_native("out-b", &["na1", "na2"], "na2"),
            ],
            vec![
                host_fact("win-s", "out-a", 0, "na1"),
                host_fact("win-a", "out-a", 0, "na2"),
                host_fact("win-b", "out-b", 800, "na1"),
                host_fact("win-b2", "out-b", 900, "na2"),
            ],
            "win-a",
            None,
        ),
    );
    let b2 = engine
        .world
        .workspace
        .mapping
        .get("out-b")
        .and_then(|ring| ring.get(1).cloned())
        .expect("out-b second slot workspace");
    let away = || {
        vec![
            host_fact("win-s", "out-a", 0, "na1"),
            host_fact("win-a", "out-a", 0, "na2"),
            host_fact("win-b", "out-a", 800, "na1"),
            host_fact("win-b2", "out-a", 900, "na2"),
        ]
    };
    let _gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na2")],
            away(),
            "win-a",
            None,
        ),
    );
    assert!(
        engine.world.workspace.displaced.contains_key("out-b"),
        "out-b displaced on shared roster"
    );
    let back = host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![
                host_screen("out-a", 0, "a"),
                host_screen("out-b2", 800, "b"),
            ],
            vec![
                host_native("out-a", &["na1", "na2"], "na2"),
                host_native("out-b2", &["na1", "na2"], "na1"),
            ],
            away(),
            "win-a",
            None,
        ),
    );
    assert_eq!(
        ret_view(&engine, "out-b2").as_deref(),
        Some(b2.as_str()),
        "returning display shows its disconnect-time active workspace: {back:?}"
    );
    assert_eq!(
        host_policy_view_ops(&back, "out-b2", &b2).len(),
        1,
        "one policy view flight actuates the remembered active workspace: {back:?}"
    );
}

#[test]
fn host_shared_return_restores_survivor_second_view() {
    // D1 shared roster: out-a shows its second workspace, out-b
    // unplugs with win-b focused and the displaced unit is shown
    // on out-a (actuated), then out-b returns and out-a shows its
    // second workspace again.
    let mut engine = engine_settle_host_shared();
    let _boot = host_accepted(
        &mut engine,
        &host_report(
            1,
            vec![host_screen("out-a", 0, "a"), host_screen("out-b", 800, "b")],
            vec![
                host_native("out-a", &["na1", "na2"], "na2"),
                host_native("out-b", &["na1", "na2"], "na1"),
            ],
            vec![
                host_fact("win-s", "out-a", 0, "na1"),
                host_fact("win-a", "out-a", 0, "na2"),
                host_fact("win-b", "out-b", 800, "na1"),
            ],
            "win-b",
            None,
        ),
    );
    let ring_a = engine
        .world
        .workspace
        .mapping
        .get("out-a")
        .cloned()
        .unwrap_or_default();
    let (a1, a2) = (ring_a[0].clone(), ring_a[1].clone());
    let _gone = host_accepted(
        &mut engine,
        &host_report(
            2,
            vec![host_screen("out-a", 0, "a")],
            vec![host_native("out-a", &["na1", "na2"], "na2")],
            vec![
                host_fact("win-s", "out-a", 0, "na1"),
                host_fact("win-a", "out-a", 0, "na2"),
                host_fact("win-b", "out-a", 800, "na1"),
            ],
            "win-b",
            None,
        ),
    );
    let b1 = host_home(&engine, "win-b").workspace.0;
    assert_eq!(
        ret_view(&engine, "out-a").as_deref(),
        Some(b1.as_str()),
        "displaced unit shown on the survivor while away"
    );
    // Return: the displaced backing was created on out-a and the
    // survivor still echoes it; the unit now goes home.
    let back = host_accepted(
        &mut engine,
        &host_report(
            3,
            vec![
                host_screen("out-a", 0, "a"),
                host_screen("out-b2", 800, "b"),
            ],
            vec![
                host_native("out-a", &["na1", "na2", "nb1"], "nb1"),
                host_native("out-b2", &["na1", "na2"], "na1"),
            ],
            vec![
                host_fact("win-s", "out-a", 0, "na1"),
                host_fact("win-a", "out-a", 0, "na2"),
                host_fact("win-b", "out-a", 800, "na1"),
            ],
            "win-b",
            None,
        ),
    );
    assert_eq!(
        engine
            .tx_ro(|tx| tx.effective_view(&OutputId("out-a".to_owned())))
            .as_deref(),
        Some(a2.as_str()),
        "survivor shows its second workspace again after return (not head {a1}): {back:?}"
    );
}

#[cfg(test)]
mod refused_before_call_tests;
