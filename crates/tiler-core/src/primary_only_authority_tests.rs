//! D5.2 primary-only selector authority regressions.
//!
//! One host-owned primary-only connection: the designated primary owns the
//! mutable native workspace selector; every other live output keeps one
//! static view. Positional selection authority is fail-closed on a valid
//! primary, implicit switches redirect before ring/history resolution, and
//! explicit static targets still refuse.

use crate::connection::{HostCapabilities, NativeSelectorScope, RawSettingValue};
use crate::directional::{Direction, OutputId, WindowId, WindowSubject};
use crate::ids::NativeWorkspaceId;
use crate::world_engine::{SelectionResolution, WorldEngine};
use crate::world_report::{
    ArrivalBracket, ArrivalLocation, AuthorityScope, BatchDisposition, CommandDisposition,
    CommandRejectKind, FocusChange, FocusChanges, FocusDisposition, FocusFeedback, FrameSetter,
    HeldScreenRow, NativeObservation, NativeOccupancy, NativeWorkspaceFact, RowDiagnostic,
    RowDiagnosticKind, RowDiagnosticLane, TransferKind, VisibilityReason, VisibilitySample,
    WindowFact, WorkspaceRef, WorldCommand, WorldReplyV4, WorldReportV4,
};
use crate::world_v4_support_tests::{
    accepted, accepted_with_settlements, fact, rect, report_full, screen,
};

fn primary_only_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            native_selector_scope: NativeSelectorScope::PrimaryOnly,
            window_suppression: true,
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("per-output-local".to_owned()),
        )],
    )
    .expect("generation")
}

fn host_fact(window: &str, output: &str, native: &str, x: i32) -> crate::world_report::WindowFact {
    let mut row = fact(window, output, x);
    row.suppression_available = Some(true);
    row.native_workspace = NativeWorkspaceFact::Value(native.to_owned());
    row
}

fn obs(output: &str, order: &[&str], current: &str) -> NativeObservation {
    obs_counted(output, order, current, &[])
}

fn obs_counted(
    output: &str,
    order: &[&str],
    current: &str,
    counts: &[(&str, Option<u32>)],
) -> NativeObservation {
    NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: order.iter().map(|id| (*id).to_owned()).collect(),
        current_native: Some(current.to_owned()),
        occupancy: order
            .iter()
            .map(|native| NativeOccupancy {
                native: (*native).to_owned(),
                count: counts
                    .iter()
                    .find(|(id, _)| id == native)
                    .and_then(|(_, count)| *count),
            })
            .collect(),
        current_known: true,
        detached_current: None,
    }
}

fn boot_report() -> WorldReportV4 {
    let mut report = report_full(
        1,
        1,
        vec![screen("out-a", 0), screen("out-b", 1920)],
        vec![
            host_fact("win-a", "out-a", "native-a2", 8),
            host_fact("win-b", "out-b", "native-b1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    report.native = vec![
        obs("out-a", &["native-a1", "native-a2"], "native-a2"),
        obs("out-b", &["native-b1"], "native-b1"),
    ];
    report.primary_output = Some(OutputId("out-a".to_owned()));
    report.action_foreground = Some(OutputId("out-a".to_owned()));
    report.action_outputs = vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())];
    report
}

fn held_screen(output: &str, ordinal: usize) -> HeldScreenRow {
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

fn report_at(base: &WorldReportV4, seq: u64) -> WorldReportV4 {
    let mut report = base.clone();
    report.observation_seq = seq;
    report.request_seq = seq;
    report.request_id = format!("req-{seq}");
    report.command_seq = None;
    report.command = None;
    report
}

fn command_report_at(base: &WorldReportV4, seq: u64, command: WorldCommand) -> WorldReportV4 {
    let mut report = report_at(base, seq);
    report.command_seq = Some(seq);
    report.command = Some(command);
    report
}

/// A state-consistent capture after the host shows the primary's first ring
/// row as current: commandless confirmation and subsequent command reports
/// carry it so dispatch never re-adopts a stale native current.
fn primary_current_a1(base: &WorldReportV4, seq: u64) -> WorldReportV4 {
    let mut report = report_at(base, seq);
    report.windows = vec![
        host_fact("win-a", "out-a", "native-a1", 8),
        host_fact("win-b", "out-b", "native-b1", 1928),
    ];
    report.native = vec![
        obs("out-a", &["native-a1", "native-a2"], "native-a1"),
        obs("out-b", &["native-b1"], "native-b1"),
    ];
    report
}

fn steer_cursor_to_secondary(report: &mut WorldReportV4) {
    report.cursor = Some((2400, 500));
    report.focused_global = "win-a".to_owned();
    report.foreground_known = true;
}

fn steer_focus_to_secondary(report: &mut WorldReportV4) {
    report.cursor = None;
    report.focused_global = "win-b".to_owned();
    report.foreground_known = true;
}

fn ring(reply: &WorldReplyV4, output: &str) -> Vec<(String, Option<String>, bool)> {
    reply
        .workspaces
        .iter()
        .filter(|row| row.output.0 == output)
        .map(|row| (row.id.clone(), row.native_binding.clone(), row.existence))
        .collect()
}

fn ring_ids(reply: &WorldReplyV4, output: &str) -> Vec<String> {
    reply
        .workspaces
        .iter()
        .filter(|row| row.output.0 == output)
        .map(|row| row.id.clone())
        .collect()
}

fn view(reply: &WorldReplyV4, output: &str) -> Option<String> {
    reply
        .outputs
        .iter()
        .find(|row| row.output.0 == output)
        .and_then(|row| row.logical_view.clone())
}

fn trailing_count(reply: &WorldReplyV4, output: &str) -> usize {
    reply
        .workspaces
        .iter()
        .filter(|row| row.output.0 == output && row.trailing)
        .count()
}

fn all_exist(reply: &WorldReplyV4) -> bool {
    reply.workspaces.iter().all(|row| row.existence)
}

fn refusal(settlements: &[BatchDisposition], seq: u64) -> Option<CommandRejectKind> {
    match settlements
        .iter()
        .find(|entry| entry.seq == seq)
        .map(|entry| &entry.disposition)
    {
        Some(CommandDisposition::Refused(kind)) => Some(*kind),
        _ => None,
    }
}

fn selected_target(preview: SelectionResolution) -> (OutputId, String) {
    match preview {
        SelectionResolution::Existing { output, workspace } => (output, workspace),
        other => panic!("expected an existing positional target, got {other:?}"),
    }
}

/// Assert one fail-closed authority capture: no positional selection
/// executes, no native creation authorization survives, no workspace is
/// delete-eligible, and the named rings are byte-identical.
fn assert_authority_capture(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
    output: &str,
    before: &[(String, Option<String>, bool)],
) -> WorldReplyV4 {
    let (reply, settlements) = accepted_with_settlements(engine, report);
    let seq = report.command_seq.expect("command capture");
    assert_eq!(
        refusal(&settlements, seq),
        Some(CommandRejectKind::SelectionUnknown),
        "an absent or ambiguous primary refuses positional selection"
    );
    assert_eq!(
        ring(&reply, output),
        before,
        "{output} keeps its exact ring and delete eligibility"
    );
    assert!(
        reply.native_creations.is_empty(),
        "no automatic native create authority without a valid primary: {:?}",
        reply.native_creations
    );
    assert!(
        all_exist(&reply),
        "no workspace becomes delete-eligible without a valid primary"
    );
    reply
}

#[test]
fn primary_only_authority_missing_designation_fails_closed() {
    let mut engine = primary_only_engine();
    let base = boot_report();
    let boot = accepted(&mut engine, &base);
    let a_before = ring(&boot, "out-a");
    let b_before = ring(&boot, "out-b");

    let mut report = command_report_at(
        &base,
        2,
        WorldCommand::SelectNumbered {
            output: None,
            index: 2,
        },
    );
    report.primary_output = None;
    report.focused_global = "win-a".to_owned();
    report.foreground_known = true;
    report.cursor = Some((100, 100));

    let reply = assert_authority_capture(&mut engine, &report, "out-a", &a_before);
    assert_eq!(ring(&reply, "out-b"), b_before);
    assert_eq!(
        view(&reply, "out-a"),
        view(&boot, "out-a"),
        "implicit selection never falls through to a first-screen primary"
    );
}

#[test]
fn primary_only_authority_invalid_designation_fails_closed() {
    let mut engine = primary_only_engine();
    let base = boot_report();
    let boot = accepted(&mut engine, &base);
    let a_before = ring(&boot, "out-a");
    let b_before = ring(&boot, "out-b");

    let mut report = command_report_at(
        &base,
        2,
        WorldCommand::SelectNumbered {
            output: None,
            index: 2,
        },
    );
    report.primary_output = Some(OutputId("out-x".to_owned()));
    report.focused_global = "win-a".to_owned();
    report.foreground_known = true;
    report.cursor = Some((100, 100));

    let reply = assert_authority_capture(&mut engine, &report, "out-a", &a_before);
    assert_eq!(ring(&reply, "out-b"), b_before);
    assert_eq!(
        view(&reply, "out-a"),
        view(&boot, "out-a"),
        "an unknown designated primary grants no first-screen authority"
    );
}

#[test]
fn primary_only_authority_held_primary_fails_closed() {
    let mut engine = primary_only_engine();
    let base = boot_report();
    let boot = accepted(&mut engine, &base);
    let b_before = ring(&boot, "out-b");
    let b_view = view(&boot, "out-b");

    let mut report = command_report_at(
        &base,
        2,
        WorldCommand::SelectNumbered {
            output: None,
            index: 1,
        },
    );
    // The designated primary becomes unreadable while the formerly static
    // secondary stays a valid screen. A held designation must not promote
    // that secondary to authority.
    report.screens = vec![screen("out-b", 1920)];
    report.held_screens = vec![held_screen("out-a", 0)];
    report.windows = vec![host_fact("win-b", "out-b", "native-b1", 1928)];
    report.native = vec![obs_counted(
        "out-b",
        &["native-b0", "native-b1"],
        "native-b1",
        &[("native-b0", Some(0)), ("native-b1", Some(1))],
    )];
    report.primary_output = Some(OutputId("out-a".to_owned()));
    report.action_outputs = vec![OutputId("out-b".to_owned())];
    report.focused_global = "win-b".to_owned();
    report.foreground_known = true;
    report.cursor = Some((2400, 500));

    let reply = assert_authority_capture(&mut engine, &report, "out-b", &b_before);
    assert_eq!(
        view(&reply, "out-b"),
        b_view,
        "the held designation never switches the static secondary"
    );
    assert!(
        reply.workspaces.iter().all(
            |row| row.output.0 != "out-b" || row.native_binding.as_deref() != Some("native-b0")
        ),
        "a new native desktop on the non-authoritative secondary is never adopted"
    );
}

#[test]
fn primary_only_authority_lone_unheld_screen_keeps_primary_fallback() {
    let mut engine = primary_only_engine();
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0)],
        vec![host_fact("win-a", "out-a", "native-a2", 8)],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![obs("out-a", &["native-a1", "native-a2"], "native-a2")];
    base.primary_output = None;
    base.action_foreground = Some(OutputId("out-a".to_owned()));
    base.action_outputs = vec![OutputId("out-a".to_owned())];
    let boot = accepted(&mut engine, &base);
    let ring_before = ring_ids(&boot, "out-a");

    let mut report = command_report_at(
        &base,
        2,
        WorldCommand::SelectNumbered {
            output: None,
            index: 1,
        },
    );
    report.primary_output = None;
    report.focused_global = "win-a".to_owned();
    report.foreground_known = true;
    report.cursor = Some((100, 100));
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);

    assert_eq!(
        refusal(&settlements, 2),
        None,
        "a lone unheld valid screen retains primary fallback compatibility"
    );
    assert_eq!(
        view(&reply, "out-a").as_deref(),
        Some(ring_before[0].as_str()),
        "the fallback primary still resolves its own ring"
    );
}

#[test]
fn primary_only_authority_implicit_numbered_and_relative_redirect() {
    let mut engine = primary_only_engine();
    let base = boot_report();
    let boot = accepted(&mut engine, &base);
    let a_ring = ring_ids(&boot, "out-a");
    let b_ring = ring_ids(&boot, "out-b");
    assert!(a_ring.len() >= 2, "primary ring carries ordered targets");

    let numbered = WorldCommand::SelectNumbered {
        output: None,
        index: 1,
    };
    let mut report = command_report_at(&base, 2, numbered);
    steer_cursor_to_secondary(&mut report);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(
        refusal(&settlements, 2),
        None,
        "an implicit numbered selection on the static secondary redirects"
    );
    assert_eq!(
        view(&reply, "out-a").as_deref(),
        Some(a_ring[0].as_str()),
        "the index applies to the primary ring"
    );
    assert_eq!(view(&reply, "out-b"), view(&boot, "out-b"));
    assert_eq!(ring_ids(&reply, "out-b"), b_ring);

    // The host shows the selected row as current before the next command.
    let settled = primary_current_a1(&base, 3);
    let settled_reply = accepted(&mut engine, &settled);
    assert_eq!(
        view(&settled_reply, "out-a").as_deref(),
        Some(a_ring[0].as_str())
    );

    let relative = WorldCommand::SelectRelative {
        output: None,
        delta: 1,
    };
    let (preview_output, relative_target) = selected_target(engine.preview_selection(&relative));
    assert_eq!(
        preview_output.0, "out-a",
        "preview redirects relative to the primary"
    );
    assert_ne!(
        relative_target, a_ring[0],
        "relative advances from the primary current view"
    );
    let mut report = command_report_at(&settled, 4, relative);
    steer_focus_to_secondary(&mut report);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(
        refusal(&settlements, 4),
        None,
        "an implicit relative selection on the static secondary redirects"
    );
    assert_eq!(
        view(&reply, "out-a").as_deref(),
        Some(relative_target.as_str()),
        "relative dispatch matches the redirected preview target"
    );
    assert_eq!(view(&reply, "out-b"), view(&boot, "out-b"));
    assert_eq!(ring_ids(&reply, "out-b"), b_ring);

    let explicit_numbered = command_report_at(
        &base,
        5,
        WorldCommand::SelectNumbered {
            output: Some(OutputId("out-b".to_owned())),
            index: 1,
        },
    );
    let (reply, settlements) = accepted_with_settlements(&mut engine, &explicit_numbered);
    assert_eq!(
        refusal(&settlements, 5),
        Some(CommandRejectKind::ViewOutputUnknown),
        "an explicit static numbered target never redirects"
    );
    assert_eq!(ring_ids(&reply, "out-b"), b_ring);

    let explicit_relative = command_report_at(
        &base,
        6,
        WorldCommand::SelectRelative {
            output: Some(OutputId("out-b".to_owned())),
            delta: 1,
        },
    );
    let (reply, settlements) = accepted_with_settlements(&mut engine, &explicit_relative);
    assert_eq!(
        refusal(&settlements, 6),
        Some(CommandRejectKind::ViewOutputUnknown),
        "an explicit static relative target never redirects"
    );
    assert_eq!(ring_ids(&reply, "out-b"), b_ring);
}

#[test]
fn primary_only_previous_returns_before_native_arrival_without_authorizing_secondary() {
    let mut engine = primary_only_engine();
    let base = boot_report();
    let boot = accepted(&mut engine, &base);
    let primary = OutputId("out-a".to_owned());
    let origin = view(&boot, "out-a").unwrap();
    let secondary = view(&boot, "out-b").unwrap();
    let select = command_report_at(
        &base,
        2,
        WorldCommand::SelectNumbered {
            output: Some(primary.clone()),
            index: 1,
        },
    );
    let selected = accepted(&mut engine, &select);
    let away = view(&selected, "out-a").unwrap();
    assert_ne!(away, origin);

    let mut previous = command_report_at(&base, 3, WorldCommand::SelectPrevious { output: None });
    steer_focus_to_secondary(&mut previous);
    let returned = accepted(&mut engine, &previous);
    assert_eq!(view(&returned, "out-a").as_deref(), Some(origin.as_str()));
    assert_eq!(
        view(&returned, "out-b").as_deref(),
        Some(secondary.as_str())
    );
    assert!(
        returned
            .transfers
            .iter()
            .all(|target| target.target_output == primary && target.target_workspace == origin)
    );

    // The first target was published, but neither target required a call.
    // Confirmation must remove the return without erasing logical Previous.
    let confirmed = accepted(&mut engine, &report_at(&base, 4));
    assert!(confirmed.transfers.is_empty());
    assert_eq!(
        selected_target(engine.preview_selection(&WorldCommand::SelectPrevious { output: None })),
        (primary, away)
    );
}

#[test]
fn primary_only_authority_implicit_previous_and_trailing_redirect() {
    let mut engine = primary_only_engine();
    let base = boot_report();
    let boot = accepted(&mut engine, &base);
    let a_ring = ring_ids(&boot, "out-a");
    let b_ring = ring_ids(&boot, "out-b");
    let b_view = view(&boot, "out-b");

    // Make the primary's previous view provable: select a1, then observe
    // the host's native current a1 so the selection settles and history
    // records a2 as previous.
    let select_first = command_report_at(
        &base,
        2,
        WorldCommand::SelectNumbered {
            output: Some(OutputId("out-a".to_owned())),
            index: 1,
        },
    );
    accepted(&mut engine, &select_first);
    let settled = primary_current_a1(&base, 3);
    let settled_reply = accepted(&mut engine, &settled);
    assert_eq!(
        view(&settled_reply, "out-a").as_deref(),
        Some(a_ring[0].as_str())
    );

    let previous = WorldCommand::SelectPrevious { output: None };
    let (preview_output, previous_target) = selected_target(engine.preview_selection(&previous));
    assert_eq!(
        preview_output.0, "out-a",
        "preview consults the redirected primary history"
    );
    assert_ne!(
        previous_target, a_ring[0],
        "previous history resolves the view before the current one"
    );
    let mut report = command_report_at(&settled, 4, previous);
    steer_focus_to_secondary(&mut report);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(
        refusal(&settlements, 4),
        None,
        "an implicit previous on the static secondary redirects"
    );
    assert_eq!(
        view(&reply, "out-a").as_deref(),
        Some(previous_target.as_str()),
        "previous dispatch matches the redirected preview target"
    );
    assert_eq!(view(&reply, "out-b"), b_view);
    assert_eq!(ring_ids(&reply, "out-b"), b_ring);

    let trailing = WorldCommand::SelectTrailing { output: None };
    let (preview_output, trailing_target) = selected_target(engine.preview_selection(&trailing));
    assert_eq!(
        preview_output.0, "out-a",
        "preview resolves the redirected primary trailing row"
    );
    assert_ne!(
        trailing_target, previous_target,
        "trailing resolves the primary trailing row, not the current view"
    );
    let mut report = command_report_at(&settled, 5, trailing);
    steer_focus_to_secondary(&mut report);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(
        refusal(&settlements, 5),
        None,
        "an implicit trailing selection on the static secondary redirects"
    );
    assert_eq!(
        view(&reply, "out-a").as_deref(),
        Some(trailing_target.as_str()),
        "trailing dispatch matches the redirected preview target"
    );
    assert_eq!(view(&reply, "out-b"), b_view);
    assert_eq!(ring_ids(&reply, "out-b"), b_ring);

    let explicit_previous = command_report_at(
        &settled,
        6,
        WorldCommand::SelectPrevious {
            output: Some(OutputId("out-b".to_owned())),
        },
    );
    let (reply, settlements) = accepted_with_settlements(&mut engine, &explicit_previous);
    assert_eq!(
        refusal(&settlements, 6),
        Some(CommandRejectKind::ViewOutputUnknown),
        "an explicit static previous target never redirects"
    );
    assert_eq!(ring_ids(&reply, "out-b"), b_ring);

    let explicit_trailing = command_report_at(
        &settled,
        7,
        WorldCommand::SelectTrailing {
            output: Some(OutputId("out-b".to_owned())),
        },
    );
    let (reply, settlements) = accepted_with_settlements(&mut engine, &explicit_trailing);
    assert_eq!(
        refusal(&settlements, 7),
        Some(CommandRejectKind::ViewOutputUnknown),
        "an explicit static trailing target never redirects or mints"
    );
    assert_eq!(ring_ids(&reply, "out-b"), b_ring);
}

#[test]
fn primary_only_authority_no_valid_primary_refuses_positional_selects() {
    for command in [
        WorldCommand::SelectNumbered {
            output: None,
            index: 1,
        },
        WorldCommand::SelectRelative {
            output: None,
            delta: 1,
        },
        WorldCommand::SelectPrevious { output: None },
        WorldCommand::SelectTrailing { output: None },
    ] {
        let mut engine = primary_only_engine();
        let base = boot_report();
        accepted(&mut engine, &base);
        let mut report = command_report_at(&base, 2, command);
        report.primary_output = None;
        report.focused_global = "win-a".to_owned();
        report.foreground_known = true;
        report.cursor = Some((100, 100));
        let (_, settlements) = accepted_with_settlements(&mut engine, &report);
        assert_eq!(
            refusal(&settlements, 2),
            Some(CommandRejectKind::SelectionUnknown),
            "no valid primary refuses every positional select"
        );
    }
}

#[test]
fn primary_only_authority_recovery_holds_one_report_without_stacking() {
    let mut engine = primary_only_engine();
    let base = boot_report();
    let boot = accepted(&mut engine, &base);
    // Startup is not delayed: the bootstrap capture already appends the
    // ordinary primary trailing spare.
    assert_eq!(
        trailing_count(&boot, "out-a"),
        1,
        "bootstrap authority is not held"
    );
    let a_before = ring(&boot, "out-a");
    let b_before = ring(&boot, "out-b");
    assert_eq!(b_before.len(), 1, "static secondary keeps one row");

    // Both screens become unreadable: no valid primary exists, so every
    // output is static and no lifecycle runs.
    let mut held = report_at(&base, 2);
    held.screens.clear();
    held.held_screens = vec![held_screen("out-a", 0), held_screen("out-b", 1)];
    held.primary_output = None;
    let held_reply = accepted(&mut engine, &held);
    assert_eq!(ring(&held_reply, "out-a"), a_before);
    assert_eq!(ring(&held_reply, "out-b"), b_before);
    assert!(held_reply.native_creations.is_empty());
    assert!(all_exist(&held_reply));

    // Recovery from an accepted no-authority capture to a valid primary is
    // a real authority edge: hold exactly this one capture.
    let mut recovered = report_at(&base, 3);
    recovered.primary_output = Some(OutputId("out-b".to_owned()));
    let recovered_reply = accepted(&mut engine, &recovered);
    assert_eq!(
        ring(&recovered_reply, "out-b"),
        b_before,
        "the recovery capture holds the new primary ring"
    );
    assert_eq!(ring(&recovered_reply, "out-a"), a_before);
    assert!(recovered_reply.native_creations.is_empty());

    // The next unchanged capture resumes automatic trailing exactly once.
    let resumed = accepted(&mut engine, &report_at(&recovered, 4));
    assert_eq!(
        ring(&resumed, "out-b").len(),
        b_before.len() + 1,
        "the unchanged capture after recovery appends one trailing spare"
    );
    assert_eq!(trailing_count(&resumed, "out-b"), 1);
    assert_eq!(ring(&resumed, "out-a"), a_before);

    // No accumulation: a later unchanged capture keeps the same row set.
    let stable = accepted(&mut engine, &report_at(&recovered, 5));
    assert_eq!(ring(&stable, "out-b"), ring(&resumed, "out-b"));
    assert_eq!(trailing_count(&stable, "out-b"), 1);
    assert_eq!(ring(&stable, "out-a"), a_before);
}

fn null_sticky_boot() -> WorldReportV4 {
    let mut report = boot_report();
    for window in &mut report.windows {
        window.sticky = None;
    }
    report
}

fn derived_hold(engine: &WorldEngine, window: &str) -> bool {
    engine
        .world
        .staged
        .derived
        .get(&crate::directional::WindowId(window.to_owned()))
        .expect("classified window")
        .hold
}

fn has_member(engine: &WorldEngine, window: &str) -> bool {
    engine
        .logical_members_all()
        .iter()
        .any(|member| member.0 == window)
}

fn state_unknown_refusal(settlements: &[BatchDisposition]) -> bool {
    settlements.iter().any(|entry| {
        entry.disposition
            == crate::world_report::CommandDisposition::Executed(Some(
                crate::world_report::CommandResult::Rejected {
                    kind: CommandRejectKind::StateUnknown,
                },
            ))
    })
}

fn controlled_reply(reply: &WorldReplyV4, window: &str) -> bool {
    reply.windows.iter().any(|row| {
        row.lifetime.0 == window
            && row.membership_authority == crate::world_report::ScopeAuthority::Controlled
            && row.frame_authority == crate::world_report::ScopeAuthority::Controlled
    })
}

#[test]
fn primary_only_static_secondary_null_sticky_admits_but_primary_null_holds() {
    let mut engine = primary_only_engine();
    let reply = accepted(&mut engine, &null_sticky_boot());
    assert!(
        has_member(&engine, "win-b"),
        "proved static secondary admits the unobservable-pin window to tiling"
    );
    assert!(
        !controlled_reply(&reply, "win-a"),
        "sticky:null on the proved primary still holds fail-closed"
    );
    let win_b = crate::directional::WindowId("win-b".to_owned());
    let derived_b = &engine.world.staged.derived[&win_b];
    assert!(
        !derived_b.hold && !derived_b.sticky && !derived_b.floating,
        "{derived_b:?}"
    );
    assert!(derived_hold(&engine, "win-a"));
    // The wire fact stays null: admission never records sticky:false.
    assert_eq!(
        engine.world.staged.facts[&win_b].sticky, None,
        "raw fact is preserved verbatim"
    );
    assert!(reply.windows.iter().any(|row| row.lifetime.0 == "win-b"));
}

fn primary_only_global_unique_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            native_selector_scope: NativeSelectorScope::PrimaryOnly,
            window_suppression: true,
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("global-unique".to_owned()),
        )],
    )
    .expect("generation")
}

#[test]
fn primary_only_swap_secondary_null_member_refuses_unchanged() {
    // Host-owned primary-only: classification still admits the null
    // secondary member (proved static secondary). The swap itself
    // refuses as it did before the secondary allowance: primary-only
    // settings force per-output-local mode, so the global-unique swap
    // branch is unreachable and the visible-elsewhere selection
    // refuses unknown, with no mutation.
    let mut engine = primary_only_global_unique_engine();
    let base = boot_report();
    let boot = accepted(&mut engine, &base);
    let view_a = view(&boot, "out-a").expect("view a");
    let view_b = view(&boot, "out-b").expect("view b");
    let key_a = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: crate::directional::WorkspaceId(view_a.clone()),
    };
    let key_b = crate::session::DomainKey {
        output: OutputId("out-b".to_owned()),
        workspace: crate::directional::WorkspaceId(view_b.clone()),
    };
    let mapping_before = engine.world.workspace.mapping.clone();
    let views_before = engine.world.workspace.views.clone();
    let members_before = engine.world.workspace.members.clone();
    let layout_before = [&key_a, &key_b].map(|key| {
        (
            engine.world.layout().contains_domain(key),
            engine.world.layout().tree(key).cloned(),
            engine
                .world
                .layout()
                .tiled_windows(key)
                .cloned()
                .collect::<Vec<_>>(),
        )
    });

    let mut report = command_report_at(
        &base,
        2,
        WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(view_b.clone()),
        },
    );
    let mut null_b = host_fact("win-b", "out-b", "native-b1", 1928);
    null_b.sticky = None;
    report.windows = vec![host_fact("win-a", "out-a", "native-a2", 8), null_b];
    let (_reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(
        refusal(&settlements, 2),
        Some(CommandRejectKind::ViewTargetUnknown),
        "host-owned primary-only swap attempt refuses as before: {settlements:?}"
    );
    let derived_b = &engine.world.staged.derived[&WindowId("win-b".to_owned())];
    assert!(
        !derived_b.hold && !derived_b.sticky,
        "classification admits the secondary null member: {derived_b:?}"
    );
    assert_eq!(engine.world.workspace.mapping, mapping_before);
    assert_eq!(engine.world.workspace.views, views_before);
    assert_eq!(engine.world.workspace.members, members_before);
    let layout_after = [&key_a, &key_b].map(|key| {
        (
            engine.world.layout().contains_domain(key),
            engine.world.layout().tree(key).cloned(),
            engine
                .world
                .layout()
                .tiled_windows(key)
                .cloned()
                .collect::<Vec<_>>(),
        )
    });
    assert_eq!(
        layout_after, layout_before,
        "layout unchanged by refused swap"
    );
}
#[test]
fn primary_only_sticky_null_holds_without_proved_primary() {
    // Undesignated across two live screens: no output relaxes.
    let mut engine = primary_only_engine();
    let mut undesignated = null_sticky_boot();
    undesignated.primary_output = None;
    let reply = accepted(&mut engine, &undesignated);
    assert!(!controlled_reply(&reply, "win-b"));
    assert!(derived_hold(&engine, "win-b"));
    assert!(derived_hold(&engine, "win-a"));

    // Held secondary screen: its sticky-null window never relaxes, while
    // the proved primary's known-false window still tiles.
    let mut engine = primary_only_engine();
    let mut held_secondary = boot_report();
    held_secondary.screens = vec![screen("out-a", 0)];
    held_secondary.held_screens = vec![held_screen("out-b", 1)];
    held_secondary.windows = vec![host_fact("win-a", "out-a", "native-a2", 8), {
        let mut row = host_fact("win-b", "out-b", "native-b1", 1928);
        row.sticky = None;
        row
    }];
    held_secondary.native = vec![obs("out-a", &["native-a1", "native-a2"], "native-a2")];
    held_secondary.action_outputs = vec![OutputId("out-a".to_owned())];
    let reply = accepted(&mut engine, &held_secondary);
    assert!(has_member(&engine, "win-a"));
    assert!(!controlled_reply(&reply, "win-b"));
    assert!(derived_hold(&engine, "win-b"));

    // Held designated primary: the formerly static secondary is not
    // promoted, so its sticky-null window still holds.
    let mut engine = primary_only_engine();
    let mut held_primary = boot_report();
    held_primary.screens = vec![screen("out-b", 1920)];
    held_primary.held_screens = vec![held_screen("out-a", 0)];
    held_primary.windows = vec![{
        let mut row = host_fact("win-b", "out-b", "native-b1", 1928);
        row.sticky = None;
        row
    }];
    held_primary.native = vec![obs("out-b", &["native-b1"], "native-b1")];
    held_primary.action_outputs = vec![OutputId("out-b".to_owned())];
    let reply = accepted(&mut engine, &held_primary);
    assert!(!controlled_reply(&reply, "win-b"));
    assert!(derived_hold(&engine, "win-b"));
}

#[test]
fn primary_only_role_change_uses_incoming_primary_for_sticky_null() {
    let mut engine = primary_only_engine();
    let base = boot_report();
    accepted(&mut engine, &base);
    // B becomes primary on this capture while A was primary when staged.
    // Reading the previous capture would relax B and hold A; the incoming
    // report must do the opposite.
    let mut role_change = report_at(&base, 2);
    role_change.primary_output = Some(OutputId("out-b".to_owned()));
    for window in &mut role_change.windows {
        window.sticky = None;
    }
    accepted(&mut engine, &role_change);
    assert!(
        !derived_hold(&engine, "win-a"),
        "new secondary A relaxes under the incoming primary B"
    );
    assert!(
        derived_hold(&engine, "win-b"),
        "new primary B holds fail-closed on this same capture"
    );
    for window in ["win-a", "win-b"] {
        let id = crate::directional::WindowId(window.to_owned());
        assert_eq!(engine.world.staged.facts[&id].sticky, None);
    }
}

#[test]
fn primary_only_static_secondary_sticky_commands_refuse_without_target() {
    use crate::boundary::CoreCommand;
    use crate::directional::{WindowId, WindowSubject};
    use crate::world_report::StateProperty;

    let mut engine = primary_only_engine();
    let mut base = boot_report();
    for window in &mut base.windows {
        if window.window.0 == "win-b" {
            window.sticky = None;
        }
    }
    accepted(&mut engine, &base);
    assert!(
        has_member(&engine, "win-b"),
        "ordinary secondary window tiles"
    );

    for (seq, command) in [
        (
            2,
            WorldCommand::SetSticky {
                window: WindowSubject::Window(WindowId("win-b".to_owned())),
                value: true,
            },
        ),
        (
            3,
            WorldCommand::ToggleSticky {
                window: WindowSubject::Window(WindowId("win-b".to_owned())),
            },
        ),
    ] {
        let report = command_report_at(&base, seq, command);
        let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
        assert!(
            state_unknown_refusal(&settlements),
            "unobservable pin refuses sticky commands: {settlements:?}"
        );
        assert!(
            !engine
                .world
                .settlement
                .retained_states
                .contains_key(&(WindowId("win-b".to_owned()), StateProperty::Sticky)),
            "no sticky StateTarget is minted"
        );
        let row = reply
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-b")
            .expect("secondary window still published");
        assert!(
            !row.state
                .iter()
                .any(|target| target.property == StateProperty::Sticky),
            "no sticky target is published: {:?}",
            row.state
        );
    }

    // Ordinary ToggleFloat still works on the non-sticky secondary window.
    let report = command_report_at(
        &base,
        4,
        WorldCommand::Operation(CoreCommand::ToggleFloat {
            window: WindowSubject::Window(WindowId("win-b".to_owned())),
            float_rect: None,
        }),
    );
    let (_reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(refusal(&settlements, 4), None, "{settlements:?}");
    assert!(
        engine
            .world
            .layout
            .is_exception_window_any(&WindowId("win-b".to_owned())),
        "ordinary toggle floats the secondary window"
    );
}

#[test]
fn primary_only_retained_sticky_secondary_floats_without_reacquire_write() {
    use crate::boundary::CoreCommand;
    use crate::directional::{WindowId, WindowSubject};
    use crate::intent_data::{IntentData, encode_intent_data};
    use crate::world_report::{IntentRecord, StateProperty};

    let mut engine = primary_only_engine();
    let mut base = boot_report();
    for window in &mut base.windows {
        if window.window.0 == "win-b" {
            window.sticky = None;
            window.rect = Some(crate::world_v4_support_tests::rect(1928, 0, 200, 200));
        }
    }
    base.intent_records = vec![IntentRecord {
        win: WindowId("win-b".to_owned()),
        data: encode_intent_data(&IntentData::new(Some(true), Some(false))),
    }];
    let reply = accepted(&mut engine, &base);
    let win_b = WindowId("win-b".to_owned());
    assert_eq!(
        engine.world.intent.restored_sticky.get(&win_b),
        Some(&false),
        "semantic sticky intent is retained"
    );
    let derived_b = &engine.world.staged.derived[&win_b];
    assert!(
        derived_b.sticky && derived_b.floating && !derived_b.hold,
        "retained intent classifies as the sticky float: {derived_b:?}"
    );
    assert!(
        engine.world.layout.is_exception_window_any(&win_b),
        "retained intent floats on the secondary"
    );
    assert_eq!(
        engine.world.staged.facts[&win_b].sticky, None,
        "wire fact stays null"
    );
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .contains_key(&(win_b.clone(), StateProperty::Sticky)),
        "reacquirement mints no native sticky target while the pin is unobservable"
    );
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-b")
        .expect("sticky float published");
    assert!(
        !row.state
            .iter()
            .any(|target| target.property == StateProperty::Sticky),
        "no sticky target is published: {:?}",
        row.state
    );

    // ToggleFloat on the retained-sticky subject refuses StateUnknown
    // instead of clearing a pin core cannot observe.
    let report = command_report_at(
        &base,
        2,
        WorldCommand::Operation(CoreCommand::ToggleFloat {
            window: WindowSubject::Window(win_b.clone()),
            float_rect: None,
        }),
    );
    let (_reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert!(
        state_unknown_refusal(&settlements),
        "retained sticky toggle-float refuses StateUnknown: {settlements:?}"
    );
    assert!(engine.world.intent.restored_sticky.contains_key(&win_b));
    assert!(
        !engine
            .world
            .settlement
            .retained_states
            .contains_key(&(win_b, StateProperty::Sticky)),
        "still no reacquisition write"
    );
}

/// GNOME scoped static-secondary projection: singleton proxy order with
/// unknown occupancy and current (observe.ts scoped branch).
fn scoped_proxy_obs(output: &str, order: &[&str]) -> NativeObservation {
    NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: order.iter().map(|id| (*id).to_owned()).collect(),
        current_native: None,
        occupancy: order
            .iter()
            .map(|native| NativeOccupancy {
                native: (*native).to_owned(),
                count: None,
            })
            .collect(),
        current_known: false,
        detached_current: None,
    }
}

#[test]
fn primary_only_external_move_to_scoped_secondary_then_close_leaves_no_phantom() {
    let mut engine = primary_only_engine();
    // R1: both ordinary windows homed on the primary's active workspace.
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0), screen("out-b", 1920)],
        vec![
            host_fact("win-a", "out-a", "native-a1", 8),
            host_fact("win-b", "out-a", "native-a1", 200),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![
        obs("out-a", &["native-a1", "native-a2"], "native-a1"),
        scoped_proxy_obs("out-b", &[]),
    ];
    base.primary_output = Some(OutputId("out-a".to_owned()));
    base.action_foreground = Some(OutputId("out-a".to_owned()));
    base.action_outputs = vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())];
    accepted(&mut engine, &base);
    assert!(
        has_member(&engine, "win-a") && has_member(&engine, "win-b"),
        "R1 admits both on A"
    );

    // R2: both moved externally to the static secondary. Their native
    // workspace is the primary-active proxy; B's scoped native row is
    // that singleton with unknown occupancy/current, sticky unobservable.
    let moved = |window: &str, x: i32| {
        let mut row = host_fact(window, "out-b", "native-a1", x);
        row.sticky = None;
        row
    };
    let mut r2 = report_at(&base, 2);
    r2.windows = vec![moved("win-a", 1928), moved("win-b", 2100)];
    r2.native = vec![
        obs("out-a", &["native-a1", "native-a2"], "native-a1"),
        scoped_proxy_obs("out-b", &["native-a1"]),
    ];
    accepted(&mut engine, &r2);
    assert!(
        !derived_hold(&engine, "win-a") && !derived_hold(&engine, "win-b"),
        "R2 admits both sticky:null on B"
    );

    // R3: win-b closes; only win-a remains, still on B.
    let mut r3 = report_at(&base, 3);
    r3.windows = vec![moved("win-a", 1928)];
    r3.closed = vec![crate::directional::WindowId("win-b".to_owned())];
    r3.native = r2.native.clone();
    let reply = accepted(&mut engine, &r3);
    let lifetimes: Vec<&str> = reply
        .windows
        .iter()
        .map(|row| row.lifetime.0.as_str())
        .collect();
    assert_eq!(
        lifetimes,
        vec!["win-a"],
        "only the active lifetime remains in the reply"
    );
    assert!(
        engine
            .world
            .layout
            .all_minimized_windows()
            .filter(|window| window.0 == "win-b")
            .count()
            == 0,
        "no stale restore slot survives for the closed lifetime"
    );
    assert_eq!(
        engine
            .world
            .workspace
            .members
            .get(&crate::directional::WindowId("win-a".to_owned()))
            .map(|member| member.home.output.0.as_str()),
        Some("out-b"),
        "survivor is homed on the secondary, not a phantom primary home"
    );
}

/// Boot rig with a sound-empty static secondary: primary `out-a`
/// showing `native-a`, secondary `out-b` with the empty native shape
/// (order [], current null/unknown), so the secondary adopts one
/// unbound logical workspace. Returns the adopted workspace id.
fn empty_static_follow_boot() -> (WorldEngine, WorldReportV4, String) {
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-a",
        HostCapabilities {
            host_owned: true,
            shared_native_roster: true,
            birth_clear: true,
            native_selector_scope: NativeSelectorScope::PrimaryOnly,
            maximize: true,
            fullscreen: true,
            native_sticky: true,
            native_dynamic_roster: true,
            ..HostCapabilities::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("per-output-local".to_owned()),
        )],
    )
    .expect("primary-only dynamic generation");
    let mut screen_a = screen("out-a", 0);
    screen_a.full_rect = Some(rect(0, 0, 2048, 1152));
    screen_a.work_area = Some(rect(0, 0, 2048, 1112));
    let mut screen_b = screen("out-b", 2048);
    screen_b.full_rect = Some(rect(2048, 72, 1920, 1080));
    screen_b.work_area = Some(rect(2048, 72, 1920, 1040));
    let mut win_a = fact("win-a", "out-a", 8);
    win_a.native_workspace = NativeWorkspaceFact::Value("native-a".to_owned());
    win_a.rect = Some(rect(8, 100, 800, 600));
    let mut base = report_full(
        1,
        1,
        vec![screen_a, screen_b],
        vec![win_a],
        Vec::new(),
        "win-a",
        None,
        None,
    );
    base.adapter_incarnation = "adapter-a".to_owned();
    base.native = vec![
        obs("out-a", &["native-a"], "native-a"),
        NativeObservation {
            output: OutputId("out-b".to_owned()),
            native_order: Vec::new(),
            current_native: None,
            occupancy: Vec::new(),
            current_known: false,
            detached_current: None,
        },
    ];
    base.primary_output = Some(OutputId("out-a".to_owned()));
    base.action_outputs = vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())];
    let first = accepted(&mut engine, &base);
    let secondary = first
        .workspaces
        .iter()
        .find(|row| row.output.0 == "out-b")
        .expect("empty secondary adopts a logical workspace");
    assert_eq!(
        secondary.native_binding.as_deref(),
        None,
        "the adopted empty-secondary row is born unbound"
    );
    let secondary_ws = secondary.id.clone();
    (engine, base, secondary_ws)
}

fn static_follow_complete_proven(reply: &WorldReplyV4, op: &str) -> bool {
    reply.switch_settled.iter().any(|event| {
        event.operation_id == op
            && event.outcome == crate::world_report::SwitchOutcome::Complete
            && event.focus == crate::world_report::SwitchFocus::Proven
    })
}

/// Landed follow capture for the empty-secondary rig: the mover is
/// reported on `out-b` under `native-a`, the secondary row is the
/// singleton bound shape over that home, and the host reports the
/// activation change with a correlated accepted focus bracket.
fn static_follow_landed(
    base: &WorldReportV4,
    seq: u64,
    issued: &WorldReplyV4,
    primary: Option<String>,
) -> WorldReportV4 {
    let mut report = report_at(base, seq);
    report.primary_output = primary.map(OutputId);
    let landing_row = report
        .native
        .iter_mut()
        .find(|row| row.output.0 == "out-b")
        .expect("secondary native row");
    *landing_row = NativeObservation {
        output: OutputId("out-b".to_owned()),
        native_order: vec!["native-a".to_owned()],
        current_native: None,
        occupancy: vec![NativeOccupancy {
            native: "native-a".to_owned(),
            count: None,
        }],
        current_known: false,
        detached_current: None,
    };
    let mover: WindowFact = report.windows[0].clone();
    let frozen_frame = issued
        .windows
        .iter()
        .find(|row| row.lifetime == mover.window)
        .and_then(|row| row.effective_frame)
        .or(mover.rect)
        .expect("published or observed frame");
    report.windows[0].output = Some(OutputId("out-b".to_owned()));
    report.windows[0].native_workspace = NativeWorkspaceFact::Value("native-a".to_owned());
    report.windows[0].rect = Some(frozen_frame);
    let focus = issued.focus_request.clone().expect("follow focus request");
    let obs = report.observation_seq;
    let sample = VisibilitySample {
        obs,
        lifetime_matched: Some(true),
        visibility: report.windows[0].visibility,
        minimized: Some(false),
        host_hidden: Some(false),
    };
    report.focused_global.clear();
    report.foreground_known = false;
    report.focus_changes = Some(FocusChanges {
        after: Some(issued.state_revision),
        events: Some(vec![FocusChange::Foreground {
            win: Some(mover.window.clone()),
        }]),
    });
    report.focus_feedback.push(FocusFeedback {
        id: focus.id.clone(),
        target: Some(mover.window.clone()),
        revision: focus.issued_revision,
        disposition: FocusDisposition::Called {
            setter: FrameSetter::Accepted,
            reason: VisibilityReason::Empty,
        },
        pre: None,
        post: Some(mover.window.clone()),
        foreground_proven: true,
        arrival: vec![ArrivalBracket {
            window: mover.window.clone(),
            obs,
            before: sample,
            location: ArrivalLocation::Native {
                home: Some(WorkspaceRef::Native {
                    output: OutputId("out-b".to_owned()),
                    workspace: NativeWorkspaceId::parse("native-a").expect("native workspace id"),
                }),
            },
            frame: Some(frozen_frame),
            after: sample,
        }],
        attempt_ms: 7,
    });
    report
}

#[test]
fn primary_only_static_follow_empty_prearrival_latch_cannot_complete_on_primary_loss() {
    let (mut engine, base, _secondary_ws) = empty_static_follow_boot();
    let mut send = report_at(&base, 2);
    send.command_seq = Some(2);
    send.command = Some(WorldCommand::SendDirectional {
        window: WindowSubject::Window(WindowId("win-a".to_owned())),
        direction: Direction::Right,
        follow: true,
    });
    let issued = accepted(&mut engine, &send);
    let transfer = issued
        .transfers
        .iter()
        .find(|row| matches!(&row.kind, TransferKind::Window(id) if id.0 == "win-a"))
        .expect("follow window transfer");
    assert_eq!(transfer.target_output.0, "out-b");

    // Pre-arrival report: the mover is still on the primary and the
    // secondary still reads the empty unbound shape. The empty shape
    // alone must not latch the static view verdict settled.
    let pre_arrival = report_at(&base, 3);
    let reply = accepted(&mut engine, &pre_arrival);
    assert!(
        !static_follow_complete_proven(&reply, "op-2"),
        "pre-arrival report settles nothing: {:?}",
        reply.switch_settled
    );

    // Landed report under a lost primary designation: bound singleton
    // shape and a real mover arrival with foreground proof, but no
    // explicit valid primary, so the fresh static proof fails closed
    // and the switch must hold instead of completing on a verdict
    // latched from the earlier empty pre-arrival report.
    let landed_unproven = static_follow_landed(&base, 4, &issued, None);
    let reply = accepted(&mut engine, &landed_unproven);
    assert!(
        !static_follow_complete_proven(&reply, "op-2"),
        "primary-loss landing must not complete on a pre-arrival latch: {:?}",
        reply.switch_settled
    );

    // Restoring the designation re-proves the bound landed shape in a
    // fresh report: the held binding now completes.
    let landed_proven = static_follow_landed(&base, 5, &issued, Some("out-a".to_owned()));
    let reply = accepted(&mut engine, &landed_proven);
    assert!(
        static_follow_complete_proven(&reply, "op-2"),
        "restored-primary landing completes: {:?}",
        reply.switch_settled
    );
}
