//! D5.2 primary-only native-selector conformance against the active v4
//! handshake. The active `handshake-primary-only` fixture declares
//! `hostOwned:true`, `nativeSelectorScope:"primary-only"`,
//! `nonOverlayPager:true`, `detachedFullscreenView:false`, and `warp:true`;
//! the canonical report carries a distinguishable two-row primary order
//! (`out-a`) and a positively observed one-row static secondary (`out-b`).
//!
//! These tests pin the typed core contract only. UI acceptance for native
//! adoption, refusal presentation, pager details, warp versus focus, and
//! append refusal remains tracked by
//! `docs/spec/reference-outcomes.md#primary-only-native-selector`.

use std::path::PathBuf;

use tiler_core::connection::{
    HandshakeRequest, NativeSelectorScope, RawSettingValue, SettingsDiagnosticKind, SettingsReply,
};
use tiler_core::directional::{Direction, OutputId, WindowId, WindowSubject, WorkspaceId};
use tiler_core::geometry::Rect;
use tiler_core::workspace_scope::WorkspaceMode;
use tiler_core::world_engine::{TransitionResult, WorldEngine, WorldOutcome};
use tiler_core::world_report::{
    ArrivalBracket, ArrivalLocation, BatchDisposition, CommandDisposition, CommandRejectKind,
    CommandResult, FocusChange, FocusChanges, FocusDisposition, FocusFeedback, FocusRequest,
    FrameSetter, NativeObservation, PresentationIngressV4, PresentationRowV4, ScreenReport,
    SendSource, SwitchFocus, SwitchOutcome, TransferKind, VisibilityReason, VisibilitySample,
    WorkspaceRef, WorldCommand, WorldReplyV4, WorldReportV4,
};
use tiler_protocol::connection_protocol::{decode_handshake_request, encode_handshake_request};
use tiler_protocol::world_admission::ProtocolAdmissionGate;
use tiler_protocol::world_protocol::{decode_report_v4, encode_report_v4};

const PRIMARY_ONLY_HANDSHAKE: &str = "messages/handshake-primary-only.json";
const PRIMARY_ONLY_REPORT: &str = "messages/report-primary-only.json";

fn fixture_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test-fixtures/world-wire/v4-active")
}

fn fixture_text(file: &str) -> String {
    std::fs::read_to_string(fixture_root().join(file)).expect("fixture reads")
}

fn primary_only_handshake() -> HandshakeRequest {
    let text = fixture_text(PRIMARY_ONLY_HANDSHAKE);
    let request = decode_handshake_request(&text).expect("active handshake decodes");
    assert_eq!(
        encode_handshake_request(&request).expect("active handshake re-encodes"),
        text,
        "active handshake bytes are canonical"
    );
    request
}

fn canonical_report() -> WorldReportV4 {
    let text = fixture_text(PRIMARY_ONLY_REPORT);
    let decoded = decode_report_v4(&text).expect("canonical primary-only report decodes");
    let encoded = encode_report_v4(&decoded).expect("canonical primary-only report re-encodes");
    assert_eq!(encoded, text, "canonical primary-only report is byte-exact");
    decoded.report
}

fn bound_report(generation: &str) -> WorldReportV4 {
    let mut report = canonical_report();
    report.core_generation = generation.to_owned();
    report
}

fn shared_report(generation: &str) -> WorldReportV4 {
    let mut report = bound_report(generation);
    report.native.reverse();
    report.native[0].output = OutputId("out-a".to_owned());
    report.native[1] = report.native[0].clone();
    report.native[1].output = OutputId("out-b".to_owned());
    report.windows[0].native_workspace = report.windows[1].native_workspace.clone();
    report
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

fn engine_with(request: &HandshakeRequest, mode: &str) -> (WorldEngine, String, SettingsReply) {
    let mut engine = WorldEngine::new("gen-1").expect("generation parses");
    let handshake = engine.handshake(request);
    assert!(handshake.kind.is_none(), "active handshake accepted");
    let generation = handshake.generation.expect("handshake mints a generation");
    let settings = engine
        .apply_test_settings(
            0,
            vec![("mode".to_owned(), RawSettingValue::String(mode.to_owned()))],
        )
        .expect("settings correlate");
    (engine, generation, settings)
}

fn primary_only_engine() -> (WorldEngine, String) {
    let request = primary_only_handshake();
    let (engine, generation, settings) = engine_with(&request, "per-output-local");
    assert!(
        !settings.diagnostics.iter().any(|row| row.key == "mode"),
        "primary-only selects per-output-local without normalization"
    );
    (engine, generation)
}

fn all_outputs_request() -> HandshakeRequest {
    let mut request = primary_only_handshake();
    request.request = "handshake-all-outputs".to_owned();
    request.capabilities.native_selector_scope = NativeSelectorScope::AllOutputs;
    request
}

fn all_outputs_engine() -> (WorldEngine, String) {
    let request = all_outputs_request();
    let (engine, generation, settings) = engine_with(&request, "shared");
    assert_eq!(
        settings.status,
        tiler_core::connection::SettingsStatus::Accepted,
        "all-outputs settings accepted"
    );
    assert!(
        !settings.diagnostics.iter().any(|row| row.key == "mode"),
        "requested shared is the effective all-outputs mode"
    );
    (engine, generation)
}

fn run(engine: &mut WorldEngine, report: &WorldReportV4) -> (WorldOutcome, Vec<BatchDisposition>) {
    let gate = ProtocolAdmissionGate::new();
    let result: TransitionResult = engine
        .handle_report_with_gate_and_prepare(report, &[], &gate, |_| {
            Ok::<(), std::convert::Infallible>(())
        })
        .expect("protocol gate never fails typed staging");
    (result.outcome, result.dispositions)
}

fn accepted(engine: &mut WorldEngine, report: &WorldReportV4) -> WorldReplyV4 {
    match run(engine, report).0 {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted report, got {other:?}"),
    }
}

fn command_result(dispositions: &[BatchDisposition], seq: u64) -> Option<CommandResult> {
    dispositions
        .iter()
        .find(|row| row.seq == seq)
        .and_then(|row| match &row.disposition {
            CommandDisposition::Executed(result) => result.clone(),
            CommandDisposition::Refused(kind) => Some(CommandResult::Rejected { kind: *kind }),
            CommandDisposition::RedundantDetached(_) => None,
            CommandDisposition::AlreadyConsumed | CommandDisposition::NotRun => None,
        })
}

fn expect_rejected(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
    seq: u64,
    kind: CommandRejectKind,
) -> WorldReplyV4 {
    let (outcome, dispositions) = run(engine, report);
    let reply = match outcome {
        WorldOutcome::Accepted(reply) | WorldOutcome::CommandConsumed(reply) => reply,
        other => panic!("expected accepted command report, got {other:?}"),
    };
    assert_eq!(
        command_result(&dispositions, seq),
        Some(CommandResult::Rejected { kind }),
        "command settles as {kind:?}"
    );
    reply
}

fn view_of(reply: &WorldReplyV4, output: &str) -> Option<String> {
    reply
        .outputs
        .iter()
        .find(|row| row.output.0 == output)
        .and_then(|row| row.logical_view.clone())
}

fn ring_snapshot(reply: &WorldReplyV4, output: &str) -> Vec<(usize, String, Option<String>, bool)> {
    reply
        .workspaces
        .iter()
        .filter(|row| row.output.0 == output)
        .map(|row| {
            (
                row.order,
                row.id.clone(),
                row.native_binding.clone(),
                row.existence,
            )
        })
        .collect()
}

fn window_home(reply: &WorldReplyV4, window: &str) -> Option<(String, String)> {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .map(|row| (row.output.0.clone(), row.workspace.clone()))
}

fn creation_targets(reply: &WorldReplyV4, output: &str) -> Vec<String> {
    reply
        .native_creations
        .iter()
        .filter(|row| row.target_output.0 == output)
        .map(|row| row.operation_id.clone())
        .collect()
}

fn trailing_count(reply: &WorldReplyV4, output: &str) -> usize {
    reply
        .workspaces
        .iter()
        .filter(|row| row.output.0 == output && row.trailing)
        .count()
}

fn transfer_targets(reply: &WorldReplyV4, output: &str) -> Vec<String> {
    reply
        .transfers
        .iter()
        .filter(|row| row.target_output.0 == output)
        .map(|row| row.operation_id.clone())
        .collect()
}

fn workspace_bound(reply: &WorldReplyV4, output: &str, binding: &str) -> String {
    reply
        .workspaces
        .iter()
        .find(|row| row.output.0 == output && row.native_binding.as_deref() == Some(binding))
        .unwrap_or_else(|| panic!("{output} has a workspace bound to {binding}"))
        .id
        .clone()
}

fn native_observation(output: &str, order: &[&str], current: &str) -> NativeObservation {
    NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: order.iter().map(|id| (*id).to_owned()).collect(),
        current_native: Some(current.to_owned()),
        occupancy: order
            .iter()
            .map(|native| tiler_core::world_report::NativeOccupancy {
                native: (*native).to_owned(),
                count: None,
            })
            .collect(),
        current_known: true,
        detached_current: None,
    }
}

fn screen(output: &str, x: i32) -> ScreenReport {
    ScreenReport {
        output: OutputId(output.to_owned()),
        full_rect: Some(Rect {
            x,
            y: 0,
            w: 1920,
            h: 1080,
        }),
        work_area: Some(Rect {
            x,
            y: 0,
            w: 1920,
            h: 1040,
        }),
        complete: true,
        scale: 1.0,
        identity: tiler_core::world_report::OutputIdentity::unknown(),
    }
}

fn mode_diagnostic(reply: &SettingsReply) -> Option<SettingsDiagnosticKind> {
    reply
        .diagnostics
        .iter()
        .find(|row| row.key == "mode")
        .map(|row| row.kind)
}

#[test]
fn active_primary_only_fixture_and_handshake_are_canonical_and_stage() {
    let request = primary_only_handshake();
    assert_eq!(request.adapter, "adapter-a");
    assert!(request.capabilities.host_owned);
    assert_eq!(
        request.capabilities.native_selector_scope,
        NativeSelectorScope::PrimaryOnly
    );
    assert!(request.capabilities.non_overlay_pager);
    assert!(request.capabilities.warp);
    assert!(!request.capabilities.detached_fullscreen_view);

    let report = canonical_report();
    assert_eq!(report.contract_version, 4);
    assert!(report.pointer_activity.is_none());
    assert_eq!(report.screens.len(), 2);
    assert_eq!(
        report.native[0].native_order,
        vec!["native-a1".to_owned(), "native-a2".to_owned()]
    );
    assert_eq!(report.native[1].native_order, vec!["native-b1".to_owned()]);
    assert_eq!(
        report.windows[0].native_workspace.as_deref(),
        Some("native-a2")
    );
    assert_eq!(
        report.windows[1].native_workspace.as_deref(),
        Some("native-b1")
    );

    let (mut engine, generation) = primary_only_engine();
    let first = accepted(&mut engine, &bound_report(&generation));
    assert_eq!(generation, "gen-1");

    let b_ring = ring_snapshot(&first, "out-b");
    assert_eq!(b_ring.len(), 1, "static secondary keeps one workspace");
    assert_eq!(b_ring[0].2.as_deref(), Some("native-b1"));
    assert_eq!(
        view_of(&first, "out-b").as_deref(),
        Some(b_ring[0].1.as_str())
    );
    assert_eq!(
        window_home(&first, "win-b"),
        Some(("out-b".to_owned(), b_ring[0].1.clone()))
    );
    assert!(creation_targets(&first, "out-b").is_empty());
    assert!(transfer_targets(&first, "out-b").is_empty());
    assert!(
        first.warp_request.is_none(),
        "commandless snapshot never warps"
    );
    assert!(
        first.workspaces.len() >= 3,
        "primary ring plus static secondary rows exist"
    );
}

#[test]
fn primary_native_selection_changes_primary_only() {
    let (mut engine, generation) = primary_only_engine();
    let base = bound_report(&generation);
    let first = accepted(&mut engine, &base);

    let a1 = workspace_bound(&first, "out-a", "native-a1");
    let a2 = workspace_bound(&first, "out-a", "native-a2");
    let b_ring = ring_snapshot(&first, "out-b");
    let b_view = view_of(&first, "out-b");
    let b_window = window_home(&first, "win-b");
    assert_eq!(view_of(&first, "out-a").as_deref(), Some(a2.as_str()));

    let mut second = report_at(&base, 2);
    second.native[0].current_native = Some("native-a1".to_owned());
    second.windows[0].native_workspace =
        tiler_core::world_report::NativeWorkspaceFact::Value("native-a1".to_owned());
    let reply = accepted(&mut engine, &second);

    assert_eq!(view_of(&reply, "out-a").as_deref(), Some(a1.as_str()));
    assert_eq!(ring_snapshot(&reply, "out-b"), b_ring);
    assert_eq!(view_of(&reply, "out-b"), b_view);
    assert_eq!(window_home(&reply, "win-b"), b_window);
    assert!(creation_targets(&reply, "out-b").is_empty());
    assert!(transfer_targets(&reply, "out-b").is_empty());
}

#[test]
fn static_secondary_click_focuses_and_numbered_refuses_without_view_write() {
    let (mut engine, generation) = primary_only_engine();
    let base = bound_report(&generation);
    let first = accepted(&mut engine, &base);
    let b_ws = view_of(&first, "out-b").expect("static secondary has a proven view");
    let a_view = view_of(&first, "out-a");
    let b_ring = ring_snapshot(&first, "out-b");

    let report = command_report_at(
        &base,
        2,
        WorldCommand::SelectWorkspace {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(b_ws.clone()),
        },
    );
    let (outcome, dispositions) = run(&mut engine, &report);
    let reply = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted click report, got {other:?}"),
    };
    assert!(
        !matches!(
            command_result(&dispositions, 2),
            Some(CommandResult::Rejected { .. })
        ),
        "clicking the shown static workspace is accepted, not refused"
    );
    let focus = reply
        .focus_request
        .as_ref()
        .expect("clicking the shown static workspace focuses its window");
    assert_eq!(
        focus
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-b"
    );
    assert_eq!(focus.output.0, "out-b");
    assert_eq!(focus.workspace.as_str(), b_ws.as_str());
    assert_eq!(focus.cmd_seq, Some(2));

    let numbered = command_report_at(
        &base,
        3,
        WorldCommand::SelectNumbered {
            output: Some(OutputId("out-b".to_owned())),
            index: 1,
        },
    );
    let refused = expect_rejected(
        &mut engine,
        &numbered,
        3,
        CommandRejectKind::ViewOutputUnknown,
    );

    // #primary-only-native-selector TBD (native/refusal UI acceptance):
    // only the typed click outcome and numbered refusal are pinned;
    // adapter refusal presentation is not.
    for checked in [&reply, &refused] {
        assert_eq!(view_of(checked, "out-a"), a_view);
        assert_eq!(view_of(checked, "out-b").as_deref(), Some(b_ws.as_str()));
        assert_eq!(ring_snapshot(checked, "out-b"), b_ring);
        assert!(
            checked.transfers.is_empty(),
            "a static secondary neither writes nor redirects a view"
        );
    }
}

#[test]
fn cross_output_focus_with_unknown_pointer_keeps_static_writes_absent() {
    let (mut engine, generation) = primary_only_engine();
    let settings = engine
        .apply_test_settings(
            1,
            vec![("cursorWarp".to_owned(), RawSettingValue::Bool(true))],
        )
        .expect("settings correlate");
    assert!(
        !settings
            .diagnostics
            .iter()
            .any(|row| row.key == "cursorWarp"),
        "active handshake declares warp"
    );

    let base = bound_report(&generation);
    let first = accepted(&mut engine, &base);
    let b_ws = view_of(&first, "out-b").expect("static secondary view");
    let b_ring = ring_snapshot(&first, "out-b");

    let mut report = command_report_at(
        &base,
        2,
        WorldCommand::Focus {
            window: WindowSubject::Window(WindowId("win-b".to_owned())),
        },
    );
    report.pointer_activity = None;
    report.cursor = Some((10, 10));
    let (outcome, dispositions) = run(&mut engine, &report);
    let reply = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted focus report, got {other:?}"),
    };
    assert!(!matches!(
        command_result(&dispositions, 2),
        Some(CommandResult::Rejected { .. })
    ));

    // #primary-only-native-selector TBD (cross-output focus/cursor warp with
    // missing pointer evidence): neither a focus request nor a warp request
    // is required by this test. Only static write safety and request coherence
    // are pinned; adapter focus/warp acceptance stays unpinned.
    assert_eq!(view_of(&reply, "out-b"), Some(b_ws.clone()));
    assert_eq!(ring_snapshot(&reply, "out-b"), b_ring);
    assert!(
        reply
            .transfers
            .iter()
            .all(|row| !matches!(&row.kind, TransferKind::View)),
        "focusing never emits a view write, on B or as a redirect"
    );
    assert!(
        transfer_targets(&reply, "out-b").is_empty(),
        "focusing a static secondary never writes a window there"
    );
    assert!(creation_targets(&reply, "out-b").is_empty());
    if let Some(focus) = reply.focus_request.as_ref() {
        assert_eq!(
            focus
                .target
                .window_id()
                .expect("window focus target")
                .0
                .clone(),
            "win-b"
        );
        assert_eq!(focus.output.0, "out-b");
        assert_eq!(focus.workspace, b_ws);
        assert_eq!(focus.cmd_seq, Some(2));
    }
    if let Some(warp) = reply.warp_request.as_ref() {
        assert_eq!(
            warp.pointer_baseline, report.pointer_activity,
            "a warp request carries the observed pointer baseline truth"
        );
    }
}

#[test]
fn non_overlay_pager_fullscreen_keeps_static_secondary_safe() {
    let (mut engine, generation) = primary_only_engine();
    let base = bound_report(&generation);
    let first = accepted(&mut engine, &base);
    let b_ring = ring_snapshot(&first, "out-b");
    let b_view = view_of(&first, "out-b");

    let mut report = report_at(&base, 2);
    report.windows[1].fullscreen = Some(true);
    report.presentation = PresentationRowV4::Valid(PresentationIngressV4 {
        foreground: "win-b".to_owned(),
        foreground_fullscreen: Some(true),
        foreground_out: Some(OutputId("out-b".to_owned())),
        ..PresentationIngressV4::default()
    });
    let reply = accepted(&mut engine, &report);

    let live: Vec<&str> = reply
        .outputs
        .iter()
        .map(|row| row.output.0.as_str())
        .collect();
    assert!(
        reply
            .workspaces
            .iter()
            .all(|row| live.contains(&row.output.0.as_str())),
        "every workspace row names a live output"
    );
    assert!(
        reply
            .windows
            .iter()
            .all(|row| live.contains(&row.output.0.as_str())),
        "every window row names a live output"
    );
    assert!(
        reply
            .transfers
            .iter()
            .all(|row| row.detached_destination.is_none()),
        "detachedFullscreenView:false authorizes no detached transfer"
    );
    assert!(transfer_targets(&reply, "out-b").is_empty());
    assert!(creation_targets(&reply, "out-b").is_empty());
    assert_eq!(ring_snapshot(&reply, "out-b"), b_ring);
    assert_eq!(view_of(&reply, "out-b"), b_view);
    assert!(
        reply
            .presentation
            .suspended_output
            .as_ref()
            .is_none_or(|output| live.contains(&output.0.as_str())),
        "a suspended output is always a live output"
    );
    // #primary-only-native-selector TBD (static-secondary pager details):
    // B's pager rows under nonOverlayPager + detachedFullscreenView:false are
    // intentionally not asserted here.
}

#[test]
fn rehandshake_all_outputs_restores_shared_and_refuses_old_generation() {
    let request = primary_only_handshake();
    let mut engine = WorldEngine::new("gen-1").expect("generation parses");
    let first_handshake = engine.handshake(&request);
    let old_generation = first_handshake.generation.expect("old generation");
    engine
        .apply_test_settings(
            0,
            vec![(
                "mode".to_owned(),
                RawSettingValue::String("per-output-local".to_owned()),
            )],
        )
        .expect("old settings accepted");
    accepted(&mut engine, &bound_report(&old_generation));

    let mut rebind = request.clone();
    rebind.request = "handshake-all-outputs".to_owned();
    rebind.capabilities.native_selector_scope = NativeSelectorScope::AllOutputs;
    let rebound = engine.handshake(&rebind);
    let new_generation = rebound.generation.expect("re-handshake mints a generation");
    assert_ne!(new_generation, old_generation);
    assert!(rebound.kind.is_none());

    let stale = bound_report(&old_generation);
    let stale_report = report_at(&stale, 2);
    let (outcome, _) = run(&mut engine, &stale_report);
    match outcome {
        WorldOutcome::Rejected { kind, .. } => {
            assert_eq!(kind, "generation-mismatch", "old generation is fenced")
        }
        other => panic!("expected generation refusal, got {other:?}"),
    }

    let settings = engine
        .apply_test_settings(
            0,
            vec![(
                "mode".to_owned(),
                RawSettingValue::String("shared".to_owned()),
            )],
        )
        .expect("new settings accepted");
    assert_eq!(
        settings.status,
        tiler_core::connection::SettingsStatus::Accepted
    );
    assert_eq!(mode_diagnostic(&settings), None);
    assert_eq!(engine.settings().workspace_mode, WorkspaceMode::Shared);

    let shared_base = shared_report(&new_generation);
    let shared = accepted(&mut engine, &shared_base);
    assert_eq!(
        ring_snapshot(&shared, "out-a"),
        ring_snapshot(&shared, "out-b")
    );
    assert_eq!(view_of(&shared, "out-a"), view_of(&shared, "out-b"));

    let (mut fallback_engine, generation, fallback) = engine_with(&rebind, "global-unique");
    assert_eq!(
        mode_diagnostic(&fallback),
        Some(SettingsDiagnosticKind::UnsupportedMode)
    );
    assert_eq!(
        fallback_engine.settings().workspace_mode,
        WorkspaceMode::Shared
    );
    let still_shared = accepted(&mut fallback_engine, &shared_report(&generation));
    assert_eq!(
        ring_snapshot(&still_shared, "out-a"),
        ring_snapshot(&still_shared, "out-b")
    );
    assert_eq!(
        view_of(&still_shared, "out-a"),
        view_of(&still_shared, "out-b")
    );
}

#[test]
fn requested_global_unique_normalizes_and_never_swaps_static_secondary() {
    let request = primary_only_handshake();
    let (mut engine, generation, settings) = engine_with(&request, "global-unique");
    assert_eq!(
        mode_diagnostic(&settings),
        Some(SettingsDiagnosticKind::UnsupportedMode)
    );
    assert_eq!(
        engine.settings().workspace_mode,
        WorkspaceMode::PerOutputLocal
    );

    let base = bound_report(&generation);
    let first = accepted(&mut engine, &base);
    let b_ws = view_of(&first, "out-b").expect("static secondary view");
    let a_view = view_of(&first, "out-a");
    let b_ring = ring_snapshot(&first, "out-b");
    let b_window = window_home(&first, "win-b");

    let report = command_report_at(
        &base,
        2,
        WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(b_ws),
        },
    );
    let reply = expect_rejected(
        &mut engine,
        &report,
        2,
        CommandRejectKind::ViewTargetUnknown,
    );

    assert_eq!(view_of(&reply, "out-a"), a_view);
    assert_eq!(ring_snapshot(&reply, "out-b"), b_ring);
    assert_eq!(window_home(&reply, "win-b"), b_window);
    assert!(
        reply.transfers.is_empty(),
        "normalized global-unique selection performs no cross-output swap"
    );
}

#[test]
fn migration_refusals_leave_rings_and_native_mappings_intact() {
    let (mut engine, generation) = primary_only_engine();
    let base = bound_report(&generation);
    let first = accepted(&mut engine, &base);
    let a_ws = view_of(&first, "out-a").expect("primary view");
    let b_ws = view_of(&first, "out-b").expect("static secondary view");

    let a_before = ring_snapshot(&first, "out-a");
    let b_before = ring_snapshot(&first, "out-b");
    let windows_before: Vec<_> = first
        .windows
        .iter()
        .map(|row| {
            (
                row.lifetime.0.clone(),
                row.output.0.clone(),
                row.workspace.clone(),
            )
        })
        .collect();
    let creations_before = first.native_creations.clone();

    let a_to_b = command_report_at(
        &base,
        2,
        WorldCommand::MigrateWorkspace {
            source_output: OutputId("out-a".to_owned()),
            target_output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(a_ws),
        },
    );
    let reply = expect_rejected(&mut engine, &a_to_b, 2, CommandRejectKind::MigrationRefused);
    assert_eq!(ring_snapshot(&reply, "out-a"), a_before);
    assert_eq!(ring_snapshot(&reply, "out-b"), b_before);
    assert!(reply.native_creations == creations_before);
    assert!(
        reply
            .transfers
            .iter()
            .all(|row| !matches!(&row.kind, TransferKind::Migration | TransferKind::View))
    );
    // #primary-only-native-selector TBD (native/refusal UI acceptance):
    // the typed migration refusal is pinned; adapter presentation is not.

    let b_to_a = command_report_at(
        &base,
        3,
        WorldCommand::MigrateWorkspace {
            source_output: OutputId("out-b".to_owned()),
            target_output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(b_ws),
        },
    );
    let reply = expect_rejected(&mut engine, &b_to_a, 3, CommandRejectKind::MigrationRefused);
    assert_eq!(ring_snapshot(&reply, "out-a"), a_before);
    assert_eq!(ring_snapshot(&reply, "out-b"), b_before);
    let windows_after: Vec<_> = reply
        .windows
        .iter()
        .map(|row| {
            (
                row.lifetime.0.clone(),
                row.output.0.clone(),
                row.workspace.clone(),
            )
        })
        .collect();
    assert_eq!(windows_after, windows_before);
    assert!(reply.native_creations == creations_before);
    assert!(
        reply
            .transfers
            .iter()
            .all(|row| !matches!(&row.kind, TransferKind::Migration | TransferKind::View))
    );
}

#[test]
fn all_outputs_shared_migration_still_refuses() {
    let (mut engine, generation) = all_outputs_engine();
    let base = bound_report(&generation);
    let first = accepted(&mut engine, &base);
    let a_ws = view_of(&first, "out-a").expect("shared view");
    let a_before = ring_snapshot(&first, "out-a");
    let b_before = ring_snapshot(&first, "out-b");

    let report = command_report_at(
        &base,
        2,
        WorldCommand::MigrateWorkspace {
            source_output: OutputId("out-a".to_owned()),
            target_output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId(a_ws),
        },
    );
    let reply = expect_rejected(&mut engine, &report, 2, CommandRejectKind::MigrationRefused);
    assert_eq!(ring_snapshot(&reply, "out-a"), a_before);
    assert_eq!(ring_snapshot(&reply, "out-b"), b_before);
    assert!(
        reply
            .transfers
            .iter()
            .all(|row| !matches!(&row.kind, TransferKind::Migration))
    );
}

#[test]
fn ordinary_send_to_static_secondary_moves_window_not_view() {
    let (mut engine, generation) = primary_only_engine();
    let base = bound_report(&generation);
    let first = accepted(&mut engine, &base);
    let b_ws = view_of(&first, "out-b").expect("static secondary view");
    let b_view = view_of(&first, "out-b");
    let b_ring = ring_snapshot(&first, "out-b");

    let report = command_report_at(
        &base,
        2,
        WorldCommand::SendDirectional {
            window: WindowSubject::Window(WindowId("win-a".to_owned())),
            direction: Direction::Right,
            follow: false,
        },
    );
    let (outcome, dispositions) = run(&mut engine, &report);
    let reply = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted send report, got {other:?}"),
    };
    assert!(
        !matches!(
            command_result(&dispositions, 2),
            Some(CommandResult::Rejected { .. })
        ),
        "ordinary send into the static existing workspace is allowed"
    );

    let transfer = reply
        .transfers
        .iter()
        .find(|row| matches!(&row.kind, TransferKind::Window(window) if window.0 == "win-a"))
        .expect("window transfer retained");
    assert_eq!(transfer.target_output.0, "out-b");
    assert_eq!(transfer.target_workspace, b_ws);
    assert!(
        reply
            .transfers
            .iter()
            .all(|row| !matches!(&row.kind, TransferKind::View)),
        "a stay send adds a member without a view write"
    );
    assert_eq!(view_of(&reply, "out-b"), b_view);
    assert_eq!(ring_snapshot(&reply, "out-b"), b_ring);
}

#[test]
fn occupied_append_on_static_secondary_refuses_and_all_outputs_mints() {
    let (mut engine, generation) = primary_only_engine();
    let base = bound_report(&generation);
    let first = accepted(&mut engine, &base);
    let b_view = view_of(&first, "out-b");
    let b_ring = ring_snapshot(&first, "out-b");
    let b_window = window_home(&first, "win-b");

    let append = command_report_at(
        &base,
        2,
        WorldCommand::SendNumbered {
            window: WindowSubject::Window(WindowId("win-b".to_owned())),
            source: SendSource::Explicit(OutputId("out-b".to_owned())),
            index: 0,
            follow: false,
        },
    );
    let reply = expect_rejected(
        &mut engine,
        &append,
        2,
        CommandRejectKind::SendTargetUnknown,
    );
    // #primary-only-native-selector TBD (append refusal UI acceptance):
    // only the typed send-target refusal is pinned; adapter UI is not.
    assert_eq!(view_of(&reply, "out-b"), b_view);
    assert_eq!(ring_snapshot(&reply, "out-b"), b_ring);
    assert_eq!(window_home(&reply, "win-b"), b_window);
    assert!(transfer_targets(&reply, "out-b").is_empty());
    assert!(creation_targets(&reply, "out-b").is_empty());

    // All-outputs matching contrast: the shared ring may mint the trailing
    // workspace and carry the member instead of refusing.
    let (mut shared_engine, shared_generation) = all_outputs_engine();
    let shared_base = shared_report(&shared_generation);
    let mut warm = shared_base.clone();
    warm.windows.clear();
    warm.focused_global.clear();
    warm.action_foreground = None;
    warm.action_cached = None;
    let shared_first = accepted(&mut shared_engine, &warm);
    let shared_b_ws = view_of(&shared_first, "out-b").expect("shared view");
    let mut shared_append = command_report_at(
        &shared_base,
        2,
        WorldCommand::SendNumbered {
            window: WindowSubject::Window(WindowId("win-b".to_owned())),
            source: SendSource::Explicit(OutputId("out-b".to_owned())),
            index: 0,
            follow: false,
        },
    );
    shared_append.focused_global = "win-b".to_owned();
    // Hold automatic shared lifecycle without holding the sending output.
    shared_append.screens[0].complete = false;
    let (outcome, dispositions) = run(&mut shared_engine, &shared_append);
    let shared_reply = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted shared append, got {other:?}"),
    };
    assert!(
        !matches!(
            command_result(&dispositions, 2),
            Some(CommandResult::Rejected {
                kind: CommandRejectKind::SendTargetUnknown
            })
        ),
        "all-outputs shared append is not statically refused"
    );
    let shared_transfer = shared_reply
        .transfers
        .iter()
        .find(|row| {
            matches!(&row.kind, TransferKind::Window(window) if window.0 == "win-b")
                && row.target_output.0 == "out-b"
        })
        .expect("shared append sends the member to the trailing path");
    assert_ne!(
        shared_transfer.target_workspace, shared_b_ws,
        "all-outputs append uses the trailing path instead of the static row"
    );
    assert_eq!(
        ring_snapshot(&shared_reply, "out-b").len(),
        ring_snapshot(&shared_first, "out-b").len() + 1,
        "all-outputs append mints one row"
    );
}

#[test]
fn hotplug_secondary_reconnect_preserves_static_workspace_id() {
    let (mut engine, generation) = primary_only_engine();
    let base = bound_report(&generation);
    let first = accepted(&mut engine, &base);
    let b_ring = ring_snapshot(&first, "out-b");
    let b_view = view_of(&first, "out-b");
    assert_eq!(b_ring.len(), 1, "static secondary starts with one row");

    let mut disconnected = report_at(&base, 2);
    disconnected.screens.retain(|row| row.output.0 == "out-a");
    disconnected
        .windows
        .retain(|row| row.output.as_ref().is_some_and(|out| out.0 == "out-a"));
    disconnected.native.retain(|row| row.output.0 == "out-a");
    disconnected.action_outputs = vec![OutputId("out-a".to_owned())];
    accepted(&mut engine, &disconnected);

    let reconnect = report_at(&base, 3);
    let reply = accepted(&mut engine, &reconnect);
    // #primary-only-native-selector TBD (hotplug final placement):
    // where a disconnected static secondary's row lives is unpinned, but
    // reconnect must not collapse or remint its stable workspace id.
    assert_eq!(ring_snapshot(&reply, "out-b"), b_ring);
    assert_eq!(view_of(&reply, "out-b"), b_view);
    assert!(transfer_targets(&reply, "out-b").is_empty());
    assert!(creation_targets(&reply, "out-b").is_empty());
}

#[test]
fn primary_unplug_does_not_displace_rows_onto_static_secondary() {
    let (mut engine, generation) = primary_only_engine();
    let base = bound_report(&generation);
    let first = accepted(&mut engine, &base);
    let b_ring = ring_snapshot(&first, "out-b");
    let b_view = view_of(&first, "out-b");

    let mut unplugged = report_at(&base, 2);
    unplugged.screens.retain(|row| row.output.0 == "out-b");
    unplugged.screens.push(screen("out-c", 3840));
    unplugged
        .windows
        .retain(|row| row.output.as_ref().is_some_and(|out| out.0 == "out-b"));
    unplugged.native.retain(|row| row.output.0 == "out-b");
    unplugged
        .native
        .push(native_observation("out-c", &["native-c1"], "native-c1"));
    unplugged.focused_global = "win-b".to_owned();
    unplugged.primary_output = Some(OutputId("out-c".to_owned()));
    unplugged.action_foreground = None;
    unplugged.action_cached = None;
    unplugged.action_outputs = vec![OutputId("out-b".to_owned()), OutputId("out-c".to_owned())];
    let reply = accepted(&mut engine, &unplugged);

    // #primary-only-native-selector TBD (hotplug final placement):
    // A's displaced rows may land elsewhere, but never on the static B ring.
    assert_eq!(ring_snapshot(&reply, "out-b"), b_ring);
    assert_eq!(view_of(&reply, "out-b"), b_view);
    assert!(transfer_targets(&reply, "out-b").is_empty());
    assert!(creation_targets(&reply, "out-b").is_empty());
    assert!(
        reply
            .workspaces
            .iter()
            .filter(|row| row.output.0 == "out-b")
            .all(|row| row.native_binding.as_deref() == Some("native-b1")),
        "no displaced primary workspace binds on the static secondary"
    );
}

#[test]
fn primary_role_move_holds_both_rings_without_moves() {
    let (mut engine, generation) = primary_only_engine();
    let base = bound_report(&generation);
    let first = accepted(&mut engine, &base);
    let a_ring = ring_snapshot(&first, "out-a");
    let b_ring = ring_snapshot(&first, "out-b");
    let a_view = view_of(&first, "out-a");
    let b_view = view_of(&first, "out-b");
    assert_eq!(
        a_ring.iter().filter(|row| row.2.is_some()).count(),
        2,
        "primary starts with two native rows"
    );

    let mut role_move = report_at(&base, 2);
    role_move.primary_output = Some(OutputId("out-b".to_owned()));
    let reply = accepted(&mut engine, &role_move);

    // B is occupied, so the role-change capture holds automatic lifecycle:
    // both rings keep their exact rows and delete eligibility.
    assert_eq!(ring_snapshot(&reply, "out-a"), a_ring);
    assert_eq!(ring_snapshot(&reply, "out-b"), b_ring);
    assert_eq!(view_of(&reply, "out-a"), a_view);
    assert_eq!(view_of(&reply, "out-b"), b_view);
    assert!(
        reply.transfers.is_empty(),
        "hotplug role change authorizes zero core-owned moves"
    );
    assert!(creation_targets(&reply, "out-a").is_empty());
    assert!(creation_targets(&reply, "out-b").is_empty());
    assert!(
        reply
            .workspaces
            .iter()
            .filter(|row| row.output.0 == "out-a" || row.output.0 == "out-b")
            .all(|row| row.existence),
        "neither side becomes delete-eligible on the role-change capture"
    );

    // The hold lasts exactly one capture: the next unchanged B-primary
    // capture resumes automatic trailing on B (exactly one new spare) while
    // static A is untouched.
    let resumed = accepted(&mut engine, &report_at(&role_move, 3));
    let b_resumed = ring_snapshot(&resumed, "out-b");
    assert_eq!(
        b_resumed.len(),
        b_ring.len() + 1,
        "resumed B-primary capture appends one trailing workspace"
    );
    assert_eq!(trailing_count(&resumed, "out-b"), 1);
    assert_eq!(ring_snapshot(&resumed, "out-a"), a_ring);
    assert!(resumed.transfers.is_empty());

    // Later role changes re-arm the hold instead of accumulating spares.
    let mut back = report_at(&base, 4);
    back.primary_output = Some(OutputId("out-a".to_owned()));
    let back_reply = accepted(&mut engine, &back);
    assert_eq!(ring_snapshot(&back_reply, "out-a"), a_ring);
    assert_eq!(ring_snapshot(&back_reply, "out-b"), b_resumed);
    assert!(back_reply.transfers.is_empty());

    let mut again = report_at(&base, 5);
    again.primary_output = Some(OutputId("out-b".to_owned()));
    let again_reply = accepted(&mut engine, &again);
    assert_eq!(ring_snapshot(&again_reply, "out-a"), a_ring);
    assert_eq!(ring_snapshot(&again_reply, "out-b"), b_resumed);
    assert_eq!(trailing_count(&again_reply, "out-b"), 1);
    assert!(again_reply.transfers.is_empty());

    let stable = accepted(&mut engine, &report_at(&again, 6));
    assert_eq!(ring_snapshot(&stable, "out-a"), a_ring);
    assert_eq!(ring_snapshot(&stable, "out-b"), b_resumed);
    assert_eq!(
        trailing_count(&stable, "out-b"),
        1,
        "no accumulating trailing spare"
    );
    assert!(stable.transfers.is_empty());
    // #primary-only-native-selector TBD (hotplug final placement and old
    // static ring presentation): the row set above is pinned; adapter-side
    // presentation of the former primary's static ring is not.
}

#[test]
fn primary_unplug_then_return_keeps_dormant_ring_and_surviving_primary() {
    let (mut engine, generation) = primary_only_engine();
    let base = bound_report(&generation);
    let first = accepted(&mut engine, &base);
    let a_ring = ring_snapshot(&first, "out-a");

    let mut unplug = report_at(&base, 2);
    unplug.screens.retain(|row| row.output.0 == "out-b");
    unplug
        .windows
        .retain(|row| row.output.as_ref().is_some_and(|out| out.0 == "out-b"));
    unplug.native.retain(|row| row.output.0 == "out-b");
    unplug.primary_output = Some(OutputId("out-b".to_owned()));
    unplug.focused_global = "win-b".to_owned();
    unplug.action_foreground = None;
    unplug.action_cached = None;
    unplug.action_outputs = vec![OutputId("out-b".to_owned())];
    let _survived = accepted(&mut engine, &unplug);

    // The unchanged B-primary capture settles the normal trailing lifecycle
    // before A returns, so the return capture is not compared across an
    // expected one-shot append.
    let settled = accepted(&mut engine, &report_at(&unplug, 3));
    let b_ring = ring_snapshot(&settled, "out-b");
    let b_view = view_of(&settled, "out-b");
    let creations = settled.native_creations.clone();

    let mut returned = report_at(&base, 4);
    returned.primary_output = Some(OutputId("out-b".to_owned()));
    returned.focused_global = "win-b".to_owned();
    returned.action_foreground = None;
    returned.action_cached = None;
    let reply = accepted(&mut engine, &returned);

    // B survived as primary and keeps its exact post-settle ring; A returns
    // as the dormant static ring with no core-owned movement.
    assert_eq!(ring_snapshot(&reply, "out-b"), b_ring);
    assert_eq!(view_of(&reply, "out-b"), b_view);
    assert_eq!(ring_snapshot(&reply, "out-a"), a_ring);
    assert!(reply.transfers.is_empty(), "return authorizes zero moves");
    assert!(creation_targets(&reply, "out-a").is_empty());
    assert!(
        reply.native_creations == creations,
        "return adds no native workspace write"
    );
    // #primary-only-native-selector TBD (hotplug final placement): where A's
    // dormant rows are stored while absent is unpinned; their returned row
    // set is asserted above.
}

#[test]
fn numbered_selection_refuses_explicit_static_target_and_redirects_implicit() {
    let (mut engine, generation) = primary_only_engine();
    let base = bound_report(&generation);
    let first = accepted(&mut engine, &base);
    let a_view = view_of(&first, "out-a");
    let b_view = view_of(&first, "out-b");
    let b_ring = ring_snapshot(&first, "out-b");

    let explicit = command_report_at(
        &base,
        2,
        WorldCommand::SelectNumbered {
            output: Some(OutputId("out-b".to_owned())),
            index: 1,
        },
    );
    let reply = expect_rejected(
        &mut engine,
        &explicit,
        2,
        CommandRejectKind::ViewOutputUnknown,
    );
    assert_eq!(view_of(&reply, "out-a"), a_view);
    assert_eq!(view_of(&reply, "out-b"), b_view);
    assert_eq!(ring_snapshot(&reply, "out-b"), b_ring);
    assert!(
        reply.transfers.is_empty(),
        "explicit refusal writes nothing"
    );

    // A fresh cursor on static B redirects an output-unspecified selection
    // to A before resolving the index in A's ring.
    let mut implicit = command_report_at(
        &base,
        3,
        WorldCommand::SelectNumbered {
            output: None,
            index: 1,
        },
    );
    implicit.cursor = Some((2400, 500));
    let target = workspace_bound(&first, "out-a", "native-a1");
    let reply = accepted(&mut engine, &implicit);
    assert_eq!(view_of(&reply, "out-a").as_deref(), Some(target.as_str()));
    assert_eq!(view_of(&reply, "out-b"), b_view);
    assert_eq!(ring_snapshot(&reply, "out-b"), b_ring);
    assert_eq!(reply.transfers.len(), 1);
    assert!(matches!(reply.transfers[0].kind, TransferKind::View));
    assert_eq!(reply.transfers[0].target_output.0, "out-a");
    assert_eq!(reply.transfers[0].target_workspace, target);
    assert!(creation_targets(&reply, "out-b").is_empty());
    // #primary-only-native-selector TBD (native/refusal UI acceptance):
    // only the typed view-guard refusal is pinned; UI feedback is not.

    // The same implicit input under AllOutputs stays an ordinary accepted
    // shared selection targeting B.
    let (mut shared_engine, shared_generation) = all_outputs_engine();
    let shared_base = bound_report(&shared_generation);
    let _shared_first = accepted(&mut shared_engine, &shared_base);
    let mut shared = command_report_at(
        &shared_base,
        2,
        WorldCommand::SelectNumbered {
            output: None,
            index: 1,
        },
    );
    shared.cursor = Some((2400, 500));
    let (outcome, dispositions) = run(&mut shared_engine, &shared);
    let shared_reply = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted shared numbered selection, got {other:?}"),
    };
    assert!(
        !matches!(
            command_result(&dispositions, 2),
            Some(CommandResult::Rejected { .. })
        ),
        "all-outputs shared numbered selection is accepted"
    );
    assert!(
        shared_reply
            .transfers
            .iter()
            .any(|row| matches!(&row.kind, TransferKind::View) && row.target_output.0 == "out-b"),
        "shared selection targets B"
    );
}

/// Host-observed follow arrival built from the issued command reply, the same
/// shape the passing host-owned core fixture uses: every frozen member gets a
/// native before/after bracket at its published frame, and the host reports
/// the activation change in `focusChanges` rather than pinning the final
/// snapshot foreground (which would short-circuit to `already-target`).
fn report_follow_arrival(
    report: &mut WorldReportV4,
    issued: &WorldReplyV4,
    predecessor: u64,
    mover: usize,
    focus: Option<&FocusRequest>,
) {
    let mover_id = report.windows[mover].window.clone();
    let transfer = issued
        .transfers
        .iter()
        .find(|row| matches!(&row.kind, TransferKind::Window(window) if window == &mover_id))
        .expect("follow issues a window transfer");
    let destination = 1 - mover;
    assert_eq!(
        report.windows[destination].output.as_ref(),
        Some(&transfer.target_output),
        "destination window is observed on the transfer target"
    );
    report.windows[mover].output = report.windows[destination].output.clone();
    report.windows[mover].rect = report.windows[destination].rect;
    report.windows[mover].native_workspace = report.windows[destination].native_workspace.clone();
    let Some(focus) = focus else {
        return;
    };
    // The retained selection freezes every window published at the transfer
    // target home, plus the follow mover which freezes at that home.
    let mut members: Vec<WindowId> = issued
        .windows
        .iter()
        .filter(|row| {
            row.output == transfer.target_output && row.workspace == transfer.target_workspace
        })
        .map(|row| row.lifetime.clone())
        .collect();
    if !members.contains(&mover_id) {
        members.push(mover_id.clone());
    }
    let frozen_frame = |window: &WindowId| {
        issued
            .windows
            .iter()
            .find(|row| &row.lifetime == window)
            .and_then(|row| row.effective_frame)
    };
    if let Some(frame) = frozen_frame(&mover_id) {
        report.windows[mover].rect = Some(frame);
    }
    let obs = report.observation_seq;
    let mut arrival = Vec::with_capacity(members.len());
    for member in &members {
        let window = report
            .windows
            .iter()
            .find(|row| &row.window == member)
            .unwrap_or_else(|| panic!("{} has an observed arrival fact", member.0));
        let sample = VisibilitySample {
            obs,
            lifetime_matched: Some(true),
            visibility: window.visibility,
            minimized: Some(false),
            host_hidden: Some(false),
        };
        arrival.push(ArrivalBracket {
            window: member.clone(),
            obs,
            before: sample,
            location: ArrivalLocation::Native {
                home: Some(WorkspaceRef::Native {
                    output: window.output.clone().expect("reported output"),
                    workspace: tiler_core::ids::NativeWorkspaceId::parse(
                        window
                            .native_workspace
                            .as_deref()
                            .expect("reported workspace"),
                    )
                    .expect("native workspace id"),
                }),
            },
            frame: Some(
                frozen_frame(member)
                    .or(window.rect)
                    .expect("published or observed frame"),
            ),
            after: sample,
        });
    }
    report.focused_global.clear();
    report.foreground_known = false;
    report.focus_changes = Some(FocusChanges {
        after: Some(predecessor),
        events: Some(vec![FocusChange::Foreground {
            win: Some(mover_id.clone()),
        }]),
    });
    report.focus_feedback.push(FocusFeedback {
        id: focus.id.clone(),
        target: Some(mover_id),
        revision: focus.issued_revision,
        disposition: FocusDisposition::Called {
            setter: FrameSetter::Accepted,
            reason: VisibilityReason::Empty,
        },
        pre: None,
        post: Some(report.windows[mover].window.clone()),
        foreground_proven: true,
        arrival,
        attempt_ms: 7,
    });
}

fn assert_follow_focus_completed(reply: &WorldReplyV4, output: &str) {
    assert!(
        reply.switch_settled.iter().any(|event| {
            event.output.0 == output
                && event.operation_id == "op-2"
                && event.focus == SwitchFocus::Proven
                && event.outcome == SwitchOutcome::Complete
        }),
        "switches={:?}, focus={:?}",
        reply.switch_settled,
        reply.focus_request
    );
    assert!(reply.focus_request.is_none());
}

#[test]
fn follow_send_to_shown_static_workspace_preserves_focus_without_view_authority() {
    let (mut engine, generation) = primary_only_engine();
    let base = bound_report(&generation);
    let first = accepted(&mut engine, &base);
    let send = command_report_at(
        &base,
        2,
        WorldCommand::SendDirectional {
            window: WindowSubject::Window(WindowId("win-a".to_owned())),
            direction: Direction::Right,
            follow: true,
        },
    );
    let reply = accepted(&mut engine, &send);
    let transfer = reply
        .transfers
        .iter()
        .find(|row| matches!(&row.kind, TransferKind::Window(window) if window.0 == "win-a"))
        .expect("member transfer");
    assert_eq!(transfer.target_output.0, "out-b");
    assert!(
        !transfer.follow,
        "static output has no native view authority"
    );
    assert!(
        reply
            .transfers
            .iter()
            .all(|row| row.kind != TransferKind::View)
    );
    assert_eq!(
        reply.transfers.len(),
        1,
        "retained Window membership is the only flight"
    );
    assert_eq!(
        ring_snapshot(&reply, "out-b"),
        ring_snapshot(&first, "out-b")
    );
    assert_eq!(view_of(&reply, "out-b"), view_of(&first, "out-b"));
    assert!(creation_targets(&reply, "out-b").is_empty());
    assert_eq!(
        reply.focus_request.as_ref().map(|request| request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
        Some("win-a")
    );
    assert!(
        reply
            .focus_request
            .as_ref()
            .expect("retained focus request")
            .after_shown
            .is_some(),
        "membership arrival gates the retained focus"
    );

    let mut arrived = report_at(&base, 3);
    report_follow_arrival(
        &mut arrived,
        &reply,
        reply.state_revision,
        0,
        reply.focus_request.as_ref(),
    );
    let arrived_reply = accepted(&mut engine, &arrived);
    assert_eq!(
        window_home(&arrived_reply, "win-a"),
        window_home(&first, "win-b")
    );
    assert!(arrived_reply.transfers.is_empty());
    assert_eq!(
        ring_snapshot(&arrived_reply, "out-b"),
        ring_snapshot(&first, "out-b")
    );
    assert_eq!(view_of(&arrived_reply, "out-b"), view_of(&first, "out-b"));
    assert!(creation_targets(&arrived_reply, "out-b").is_empty());
    assert_follow_focus_completed(&arrived_reply, "out-b");
}

#[test]
fn primary_role_edge_strips_only_inflight_follow_view_authority() {
    for follow in [true, false] {
        let (mut engine, generation) = primary_only_engine();
        let mut base = bound_report(&generation);
        base.focused_global = "win-b".to_owned();
        accepted(&mut engine, &base);
        let send = command_report_at(
            &base,
            2,
            WorldCommand::SendDirectional {
                window: WindowSubject::Window(WindowId("win-b".to_owned())),
                direction: Direction::Left,
                follow,
            },
        );
        let issued = accepted(&mut engine, &send);
        assert_eq!(issued.transfers.len(), 1);
        assert!(matches!(
            &issued.transfers[0].kind,
            TransferKind::Window(window) if window.0 == "win-b"
        ));
        assert_eq!(issued.transfers[0].target_output.0, "out-a");
        assert_eq!(issued.transfers[0].follow, follow);

        let mut role_edge = report_at(&base, 3);
        role_edge.primary_output = Some(OutputId("out-b".to_owned()));
        let edge = accepted(&mut engine, &role_edge);
        assert_eq!(edge.transfers.len(), 1);
        assert_eq!(
            edge.transfers[0].operation_id,
            issued.transfers[0].operation_id
        );
        assert!(!edge.transfers[0].follow);
        assert!(
            edge.transfers
                .iter()
                .all(|row| row.kind != TransferKind::View),
            "role edge authorizes no native view write"
        );
        assert_eq!(
            edge.focus_request, issued.focus_request,
            "role edge adds no focus write"
        );
        if follow {
            assert_eq!(
                edge.focus_request.as_ref().map(|request| request
                    .target
                    .window_id()
                    .expect("window focus target")
                    .0
                    .as_str()),
                Some("win-b")
            );
            assert!(
                edge.focus_request
                    .as_ref()
                    .expect("retained focus request")
                    .after_shown
                    .is_some(),
                "membership arrival still gates the retained focus"
            );
        }

        let mut arrived = report_at(&role_edge, 4);
        report_follow_arrival(
            &mut arrived,
            &issued,
            edge.state_revision,
            1,
            edge.focus_request.as_ref(),
        );
        let settled = accepted(&mut engine, &arrived);
        assert_eq!(
            window_home(&settled, "win-b"),
            window_home(&settled, "win-a")
        );
        assert!(settled.transfers.is_empty());
        if follow {
            assert_follow_focus_completed(&settled, "out-a");
        }
        let next = accepted(&mut engine, &report_at(&arrived, 5));
        assert!(next.transfers.is_empty());
    }
}

#[test]
fn follow_to_unshown_former_primary_refuses_before_moving_member() {
    let (mut engine, generation) = primary_only_engine();
    let base = bound_report(&generation);
    let first = accepted(&mut engine, &base);
    let target = workspace_bound(&first, "out-a", "native-a1");
    let select = command_report_at(
        &base,
        2,
        WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(target.clone()),
        },
    );
    let selected = accepted(&mut engine, &select);
    assert_eq!(
        view_of(&selected, "out-a").as_deref(),
        Some(target.as_str())
    );
    // The role edge reconciles A to its observed native current. A follow
    // send to the abandoned, unshown target still refuses without moving.
    let mut edge = command_report_at(
        &base,
        3,
        WorldCommand::Send {
            window: WindowSubject::Window(WindowId("win-a".to_owned())),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: WorkspaceId(target),
            follow: true,
        },
    );
    edge.primary_output = Some(OutputId("out-b".to_owned()));
    let reply = expect_rejected(&mut engine, &edge, 3, CommandRejectKind::ViewOutputUnknown);
    assert_eq!(window_home(&reply, "win-a"), window_home(&first, "win-a"));
    assert_eq!(view_of(&reply, "out-a"), view_of(&first, "out-a"));
    assert!(reply.transfers.is_empty());
    assert!(reply.native_creations.is_empty());
}

#[test]
fn all_outputs_inflight_follow_keeps_view_authority() {
    let (mut engine, generation) = all_outputs_engine();
    let base = shared_report(&generation);
    accepted(&mut engine, &base);
    let send = command_report_at(
        &base,
        2,
        WorldCommand::SendDirectional {
            window: WindowSubject::Window(WindowId("win-a".to_owned())),
            direction: Direction::Right,
            follow: true,
        },
    );
    let issued = accepted(&mut engine, &send);
    let pending = accepted(&mut engine, &report_at(&base, 3));
    for reply in [&issued, &pending] {
        assert_eq!(reply.transfers.len(), 1);
        assert!(matches!(
            &reply.transfers[0].kind,
            TransferKind::Window(window) if window.0 == "win-a"
        ));
        assert_eq!(reply.transfers[0].target_output.0, "out-b");
        assert!(reply.transfers[0].follow);
    }
    assert_eq!(
        pending.focus_request, issued.focus_request,
        "in-flight capture adds no focus write"
    );
    let mut arrived = report_at(&base, 4);
    report_follow_arrival(
        &mut arrived,
        &issued,
        pending.state_revision,
        0,
        pending.focus_request.as_ref(),
    );
    assert_follow_focus_completed(&accepted(&mut engine, &arrived), "out-b");
}
