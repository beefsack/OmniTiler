//! Shared v4 report builders for world regression tests: same names
//! and argument shapes across ported modules. `screen`, `fact`,
//! `float_fact`, and `rect` are type-shared; `report_full`, `report`,
//! and `accepted` build and drive [`WorldReportV4`] through the
//! real [`WorldEngine::handle_report`](crate::world_engine::WorldEngine::handle_report).
//!
//! The legacy `report_full` takes a `views` echo lane which has no v4
//! slot, so the v4 counterpart keeps the parameter and asserts it is
//! empty rather than silently dropping view echoes.

use crate::directional::{OutputId, WindowId};
use crate::geometry::Rect;
use crate::size_hints::WindowSizeHints;
use crate::world_diagnostics::DiagnosticSink;
use crate::world_engine::{WorldEngine, WorldOutcome};
use crate::world_report::{
    CommandDisposition, CommandResult, PresentationIngressV4, PresentationRowV4, ScreenReport,
    WORLD_CONTRACT_VERSION, WindowFact, WorldCommand, WorldReplyV4, WorldReportV4,
};

pub(crate) fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

pub(crate) fn screen(output: &str, x: i32) -> ScreenReport {
    ScreenReport {
        output: OutputId(output.to_owned()),
        full_rect: Some(rect(x, 0, 800, 600)),
        work_area: Some(rect(x, 0, 800, 560)),
        complete: true,
        scale: 1.0,
        identity: crate::world_report::OutputIdentity::unknown(),
    }
}

pub(crate) fn fact(window: &str, output: &str, x: i32) -> WindowFact {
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

pub(crate) fn float_fact(window: &str, output: &str, x: i32, y: i32) -> WindowFact {
    WindowFact {
        rect: Some(rect(x, y, 200, 200)),
        transient: Some(true),
        ..fact(window, output, x)
    }
}

pub(crate) fn empty_ingress() -> PresentationIngressV4 {
    PresentationIngressV4 {
        foreground: String::new(),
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
        foreground_out: None,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn report_full(
    request_seq: u64,
    observation_seq: u64,
    screens: Vec<ScreenReport>,
    windows: Vec<WindowFact>,
    views: Vec<(&str, &str)>,
    focused: &str,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
) -> WorldReportV4 {
    assert!(
        views.is_empty(),
        "v4 has no views lane: {} view echo(s) cannot convert",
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
        presentation: PresentationRowV4::Valid(empty_ingress()),
        intent_records: Vec::new(),
        renderer_input: None,
        pointer_activity: None,
        warp_spent: None,
    }
}

pub(crate) fn report(
    request_seq: u64,
    observation_seq: u64,
    screens: Vec<ScreenReport>,
    windows: Vec<WindowFact>,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
) -> WorldReportV4 {
    report_full(
        request_seq,
        observation_seq,
        screens,
        windows,
        Vec::new(),
        "",
        command_seq,
        command,
    )
}

pub(crate) fn accepted(engine: &mut WorldEngine, report: &WorldReportV4) -> WorldReplyV4 {
    accepted_with_settlements(engine, report).0
}

/// Like [`accepted`], emitting this run's core diagnostics to `sink`.
pub(crate) fn accepted_with_sink(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
    sink: &mut dyn DiagnosticSink,
) -> WorldReplyV4 {
    match engine.handle_report_with_diagnostics(report, &[], sink).0 {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    }
}

/// Accepted reply plus the transaction-local scratch left after finalization.
/// White-box tests assert ephemeral carriers and drop buffers drained here
/// rather than reading engine-owned settlement state.
pub(crate) fn accepted_with_scratch(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
) -> (WorldReplyV4, crate::world_transaction::TransactionScratch) {
    match engine.handle_report_with_scratch(report, &[]) {
        (WorldOutcome::Accepted(reply), _, scratch) => (reply, scratch),
        (other, _, _) => panic!("expected accepted, got {other:?}"),
    }
}

/// Accepted reply plus the normal positional batch dispositions for the
/// run, read from the typed transition result.
pub(crate) fn accepted_with_dispositions(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
) -> (WorldReplyV4, Vec<crate::world_report::BatchDisposition>) {
    let result = engine
        .handle_report_with_gate_and_prepare(
            report,
            &[],
            &crate::world_admit_v4::StructuralCoreAdmissionGate,
            |_| Ok::<(), ()>(()),
        )
        .expect("prepare");
    match result.outcome {
        crate::world_run_v4::V4RunOutcome::Accepted(reply) => (reply, result.dispositions),
        other => panic!("expected accepted, got {other:?}"),
    }
}

pub(crate) fn accepted_with_settlements(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
) -> (WorldReplyV4, Vec<crate::world_report::BatchDisposition>) {
    match engine.handle_report(report, &[]) {
        (WorldOutcome::Accepted(reply), settlements) => (reply, settlements),
        (other, _) => panic!("expected accepted, got {other:?}"),
    }
}

/// An admitted command can execute and still return a typed rejection.
pub(crate) fn command_was_rejected(disposition: &CommandDisposition) -> bool {
    matches!(
        disposition,
        CommandDisposition::Refused(_)
            | CommandDisposition::Executed(Some(CommandResult::Rejected { .. }))
    )
}

pub(crate) fn outcome_str(disposition: &CommandDisposition) -> Option<&'static str> {
    match disposition {
        CommandDisposition::Executed(Some(CommandResult::Directional { outcome, .. })) => {
            Some(outcome.as_str())
        }
        _ => None,
    }
}

pub(crate) fn desire<'a>(
    reply: &'a WorldReplyV4,
    window: &str,
) -> &'a crate::world_report::WindowDesire {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .expect("window keeps a row")
}
