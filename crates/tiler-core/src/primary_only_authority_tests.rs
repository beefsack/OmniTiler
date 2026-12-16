//! D5.2 primary-only selector authority regressions.
//!
//! One host-owned primary-only connection: the designated primary owns the
//! mutable native workspace selector; every other live output keeps one
//! static view. Positional selection authority is fail-closed on a valid
//! primary, implicit switches redirect before ring/history resolution, and
//! explicit static targets still refuse.

use crate::connection::{HostCapabilities, NativeSelectorScope, RawSettingValue};
use crate::directional::OutputId;
use crate::world_engine::{SelectionResolution, WorldEngine};
use crate::world_report::{
    AuthorityScope, BatchDisposition, CommandDisposition, CommandRejectKind, HeldScreenRow,
    NativeObservation, NativeOccupancy, NativeWorkspaceFact, RowDiagnostic, RowDiagnosticKind,
    RowDiagnosticLane, WorldCommand, WorldReplyV4, WorldReportV4,
};
use crate::world_v4_support_tests::{
    accepted, accepted_with_settlements, fact, report_full, screen,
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
