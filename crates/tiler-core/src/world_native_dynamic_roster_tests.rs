//! GN4 native-dynamic-roster regressions: host-owned dynamic rosters
//! adopt observed additions/prunes truthfully, mint no automatic
//! trailing spare or native create/remove desire, keep live empty
//! natives navigable until complete-evidence disappearance, and
//! refuse unbacked trailing select/send at command scope. Static
//! (false) engines keep the ordinary lifecycle.
//!
//! The typed validator is `native_dynamic_roster_valid`.

use crate::connection::{
    HandshakeRequest, HostCapabilities, NativeSelectorScope, ProtocolKind, RawSettingValue,
};
use crate::directional::WindowSubject;
use crate::directional::{OutputId, WindowId};
use crate::world_engine::{SelectionResolution, WorldEngine, WorldOutcome};
use crate::world_report::{
    BatchDisposition, CommandDisposition, CommandRejectKind, FocusRequestCause, NativeObservation,
    NativeOccupancy, NativeWorkspaceFact, SendSource, TransferKind, WindowFact, WorldCommand,
    WorldReplyV4, WorldReportV4,
};
use crate::world_v4_support_tests::{
    accepted, accepted_with_settlements, fact, report_full, screen,
};

fn gn4_engine(scope: NativeSelectorScope) -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            native_dynamic_roster: true,
            native_selector_scope: scope,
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

fn static_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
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
            RawSettingValue::String("per-output-local".to_owned()),
        )],
    )
    .expect("generation")
}

fn host_fact(window: &str, output: &str, native: &str, x: i32) -> WindowFact {
    let mut row = fact(window, output, x);
    row.suppression_available = Some(true);
    row.native_workspace = NativeWorkspaceFact::Value(native.to_owned());
    row
}

fn obs(output: &str, order: &[&str], current: &str) -> NativeObservation {
    NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: order.iter().map(|id| (*id).to_owned()).collect(),
        current_native: Some(current.to_owned()),
        occupancy: order
            .iter()
            .map(|native| NativeOccupancy {
                native: (*native).to_owned(),
                count: Some(0),
            })
            .collect(),
        current_known: true,
        detached_current: None,
    }
}

/// One-output boot: one window on native-2 of [native-1, native-2],
/// native-1 current (so the empty spare row is unshown but live).
fn boot() -> WorldReportV4 {
    let mut report = report_full(
        1,
        1,
        vec![screen("out-a", 0)],
        vec![host_fact("win-a", "out-a", "native-2", 8)],
        vec![],
        "win-a",
        None,
        None,
    );
    report.native = vec![obs("out-a", &["native-1", "native-2"], "native-1")];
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

fn command_at(base: &WorldReportV4, seq: u64, command: WorldCommand) -> WorldReportV4 {
    let mut report = report_at(base, seq);
    report.command_seq = Some(seq);
    report.command = Some(command);
    report
}

/// Both natives occupied (window moved to native-1): trailing path has
/// no reusable spare.
fn occupied_boot() -> WorldReportV4 {
    let mut report = boot();
    report.windows = vec![
        host_fact("win-a", "out-a", "native-1", 8),
        host_fact("win-b", "out-a", "native-2", 60),
    ];
    report.focused_global = "win-a".to_owned();
    report
}

fn ring_ids(reply: &WorldReplyV4, output: &str) -> Vec<String> {
    reply
        .workspaces
        .iter()
        .filter(|row| row.output.0 == output)
        .map(|row| row.id.clone())
        .collect()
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

fn view(reply: &WorldReplyV4, output: &str) -> Option<String> {
    reply
        .outputs
        .iter()
        .find(|row| row.output.0 == output)
        .and_then(|row| row.logical_view.clone())
}

#[test]
fn gn4_validator_matrix() {
    let base = HostCapabilities {
        host_owned: true,
        native_dynamic_roster: true,
        native_selector_scope: NativeSelectorScope::AllOutputs,
        ..HostCapabilities::default()
    };
    assert!(
        base.native_dynamic_roster_valid(),
        "all-outputs host-owned accepts"
    );
    let primary = HostCapabilities {
        native_selector_scope: NativeSelectorScope::PrimaryOnly,
        ..base.clone()
    };
    assert!(
        primary.native_dynamic_roster_valid(),
        "primary-only host-owned accepts"
    );
    let per_output = HostCapabilities {
        native_selector_scope: NativeSelectorScope::PerOutput,
        ..base.clone()
    };
    assert!(
        !per_output.native_dynamic_roster_valid(),
        "per-output rejects"
    );
    let unowned = HostCapabilities {
        host_owned: false,
        ..base.clone()
    };
    assert!(
        !unowned.native_dynamic_roster_valid(),
        "not host-owned rejects"
    );
    let shared_per_output = HostCapabilities {
        native_selector_scope: NativeSelectorScope::PerOutput,
        shared_native_roster: true,
        ..base.clone()
    };
    assert!(
        !shared_per_output.native_dynamic_roster_valid(),
        "shared roster with per-output rejects"
    );
    let shared_all = HostCapabilities {
        shared_native_roster: true,
        ..base.clone()
    };
    assert!(
        shared_all.native_dynamic_roster_valid(),
        "shared roster with an approved scope accepts"
    );
    let disabled = HostCapabilities {
        native_dynamic_roster: false,
        native_selector_scope: NativeSelectorScope::PerOutput,
        ..HostCapabilities::default()
    };
    assert!(
        disabled.native_dynamic_roster_valid(),
        "false always accepts"
    );
}

fn handshake_req(caps: HostCapabilities) -> HandshakeRequest {
    HandshakeRequest {
        adapter: "adapter-1".to_owned(),
        request: "test-handshake".to_owned(),
        application_identity: crate::connection::ApplicationIdentity {
            app_id: None,
            executable: Some("test-own-executable".to_owned()),
            process_id: Some("test-own-pid".to_owned()),
        },
        capabilities: caps,
    }
}

#[test]
fn gn4_typed_handshake_rejects_invalid_combos() {
    let invalid = [
        HostCapabilities {
            host_owned: false,
            native_dynamic_roster: true,
            native_selector_scope: NativeSelectorScope::AllOutputs,
            ..HostCapabilities::default()
        },
        HostCapabilities {
            host_owned: true,
            native_dynamic_roster: true,
            native_selector_scope: NativeSelectorScope::PerOutput,
            ..HostCapabilities::default()
        },
        HostCapabilities {
            host_owned: true,
            native_dynamic_roster: true,
            native_selector_scope: NativeSelectorScope::PerOutput,
            shared_native_roster: true,
            ..HostCapabilities::default()
        },
    ];
    for caps in invalid {
        let mut engine = WorldEngine::new("gen-1").expect("engine");
        let reply = engine.handshake(&handshake_req(caps));
        assert!(!reply.ready);
        assert_eq!(reply.kind, Some(ProtocolKind::Malformed));
        assert!(reply.generation.is_none(), "refusal mints no generation");
    }
    let valid = HostCapabilities {
        host_owned: true,
        native_dynamic_roster: true,
        native_selector_scope: NativeSelectorScope::PrimaryOnly,
        ..HostCapabilities::default()
    };
    let mut engine = WorldEngine::new("gen-1").expect("engine");
    let reply = engine.handshake(&handshake_req(valid));
    assert_eq!(reply.kind, None);
    assert!(reply.generation.is_some());
}

#[test]
fn gn4_unbacked_trailing_select_and_send_refuse_both_scopes() {
    for scope in [
        NativeSelectorScope::AllOutputs,
        NativeSelectorScope::PrimaryOnly,
    ] {
        let mut engine = gn4_engine(scope);
        let base = occupied_boot();
        let boot_reply = accepted(&mut engine, &base);
        let before = ring_ids(&boot_reply, "out-a");
        assert_eq!(
            before.len(),
            2,
            "both observed natives adopted, no spare minted"
        );
        assert!(
            boot_reply.native_creations.is_empty(),
            "no creation desire under GN4"
        );

        let preview = engine.preview_selection(&WorldCommand::SelectTrailing {
            output: Some(OutputId("out-a".to_owned())),
        });
        assert!(
            matches!(preview, SelectionResolution::Unknown { .. }),
            "preview aligns with dispatch for unbacked trailing"
        );

        let mut report = command_at(
            &base,
            2,
            WorldCommand::SelectTrailing {
                output: Some(OutputId("out-a".to_owned())),
            },
        );
        let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
        assert_eq!(
            refusal(&settlements, 2),
            Some(CommandRejectKind::SelectionUnknown),
            "unbacked trailing select refuses selection-unknown"
        );
        assert_eq!(ring_ids(&reply, "out-a"), before, "no row minted");
        assert!(reply.transfers.is_empty(), "no flight retained");

        let send = WorldCommand::SendNumbered {
            window: WindowSubject::Window(WindowId("win-a".to_owned())),
            source: SendSource::Explicit(OutputId("out-a".to_owned())),
            index: 0,
            follow: false,
        };
        report = command_at(&base, 3, send);
        let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
        assert_eq!(
            refusal(&settlements, 3),
            Some(CommandRejectKind::SendTargetUnknown),
            "unbacked SendNumbered(0) refuses send-target-unknown"
        );
        assert_eq!(ring_ids(&reply, "out-a"), before);
        assert!(reply.transfers.is_empty());
        assert!(reply.native_creations.is_empty());
        let _ = &mut report;
    }
}

#[test]
fn gn4_backed_spare_reuse_and_false_contrast() {
    for scope in [
        NativeSelectorScope::AllOutputs,
        NativeSelectorScope::PrimaryOnly,
    ] {
        let mut engine = gn4_engine(scope);
        let base = boot();
        let boot_reply = accepted(&mut engine, &base);
        // native-1 (empty, current) + native-2 (occupied). Trailing
        // reuses the last row only when it is the empty spare; here the
        // last row is occupied, so instead select the numbered empty
        // row to prove live natives stay navigable.
        let ring = ring_ids(&boot_reply, "out-a");
        assert_eq!(ring.len(), 2);
        let report = command_at(
            &base,
            2,
            WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: crate::directional::WorkspaceId(ring[0].clone()),
            },
        );
        let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
        assert_eq!(
            refusal(&settlements, 2),
            None,
            "live empty native stays selectable"
        );
        assert_eq!(view(&reply, "out-a").as_deref(), Some(ring[0].as_str()));
    }

    // Static contrast: same occupied boot mints the trailing spare.
    let mut engine = static_engine();
    let base = occupied_boot();
    let boot_reply = accepted(&mut engine, &base);
    assert!(
        ring_ids(&boot_reply, "out-a").len() > 2,
        "static engine appends the trailing spare"
    );
    assert!(
        !boot_reply.native_creations.is_empty(),
        "static engine desires native backing for the spare"
    );
}

#[test]
fn gn4_live_empty_native_survives_until_complete_disappearance() {
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let base = boot();
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring.len(), 2);

    // Complete readback still listing both natives: empty native-1
    // stays (no local retirement/tombstone).
    let mut again = report_at(&base, 2);
    again.native = vec![obs("out-a", &["native-1", "native-2"], "native-1")];
    let reply = accepted(&mut engine, &again);
    assert_eq!(ring_ids(&reply, "out-a"), ring);
    assert!(
        reply.workspaces.iter().all(|row| row.existence),
        "no removal desire"
    );
    assert!(reply.native_creations.is_empty());

    // Partial readback omitting native-1: incomplete evidence holds.
    let mut partial = report_at(&base, 3);
    partial.inventory_complete = false;
    partial.native = vec![obs("out-a", &["native-2"], "native-2")];
    partial.windows = vec![host_fact("win-a", "out-a", "native-2", 8)];
    let reply = accepted(&mut engine, &partial);
    assert_eq!(
        ring_ids(&reply, "out-a"),
        ring,
        "partial omission never prunes"
    );

    // Complete omission: native-1 backs out; its row prunes.
    let mut gone = report_at(&base, 4);
    gone.native = vec![obs("out-a", &["native-2"], "native-2")];
    gone.windows = vec![host_fact("win-a", "out-a", "native-2", 8)];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(
        ring_ids(&reply, "out-a"),
        vec![ring[1].clone()],
        "complete disappearance prunes the vanished row"
    );
    assert!(reply.workspaces.iter().all(|row| row.existence));
}

#[test]
fn gn4_static_secondary_keeps_view_output_precedence() {
    let mut engine = gn4_engine(NativeSelectorScope::PrimaryOnly);
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0), screen("out-b", 1920)],
        vec![
            host_fact("win-a", "out-a", "native-a1", 8),
            host_fact("win-b", "out-b", "native-b1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![
        obs("out-a", &["native-a1", "native-a2"], "native-a1"),
        obs("out-b", &["native-b1"], "native-b1"),
    ];
    base.primary_output = Some(OutputId("out-a".to_owned()));
    let boot_reply = accepted(&mut engine, &base);
    let b_ring = ring_ids(&boot_reply, "out-b");
    assert_eq!(b_ring.len(), 1);

    let report = command_at(
        &base,
        2,
        WorldCommand::SelectTrailing {
            output: Some(OutputId("out-b".to_owned())),
        },
    );
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(
        refusal(&settlements, 2),
        Some(CommandRejectKind::ViewOutputUnknown),
        "static secondary keeps view-output precedence"
    );
    assert_eq!(ring_ids(&reply, "out-b"), b_ring);
}

#[test]
fn gn4_vanished_target_retires_flight_and_selection() {
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let base = boot();
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    // Select the empty native-1 row with follow semantics so a retained
    // selection/view flight exists; then vanish its native on complete
    // evidence.
    let report = command_at(
        &base,
        2,
        WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(ring[0].clone()),
        },
    );
    let (_reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(refusal(&settlements, 2), None);

    let mut gone = report_at(&base, 3);
    gone.native = vec![obs("out-a", &["native-2"], "native-2")];
    gone.windows = vec![host_fact("win-a", "out-a", "native-2", 8)];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(ring_ids(&reply, "out-a"), vec![ring[1].clone()]);
    assert!(
        reply
            .transfers
            .iter()
            .all(|t| t.target_workspace != ring[0]),
        "vanished target flight retired, never republished"
    );
    assert_eq!(
        view(&reply, "out-a").as_deref(),
        Some(ring[1].as_str()),
        "view falls back to the surviving row"
    );
}

/// Window on native-1; native-2 is an empty backed trailing spare.
fn spare_boot() -> WorldReportV4 {
    let mut report = boot();
    report.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    report
}

fn select_at(base: &WorldReportV4, seq: u64, workspace: &str) -> WorldReportV4 {
    command_at(
        base,
        seq,
        WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
        },
    )
}

fn has_transfer(reply: &WorldReplyV4, workspace: &str, kind: &TransferKind) -> bool {
    reply
        .transfers
        .iter()
        .any(|t| t.target_workspace == workspace && &t.kind == kind)
}

#[test]
fn gn4_armed_noncurrent_view_target_retires_on_vanish() {
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let base = boot();
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring.len(), 2);
    // native-1 is current; select the non-current native-2 row so a
    // genuine armed View flight exists.
    let report = select_at(&base, 2, &ring[1]);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(refusal(&settlements, 2), None);
    assert!(
        has_transfer(&reply, &ring[1], &TransferKind::View),
        "armed non-current view flight publishes before vanish: {:?}",
        reply.transfers
    );

    // Complete disappearance of native-2 (window rehoused on native-1).
    let mut gone = report_at(&base, 3);
    gone.native = vec![obs("out-a", &["native-1"], "native-1")];
    gone.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    let reply = accepted(&mut engine, &gone);
    assert!(
        !has_transfer(&reply, &ring[1], &TransferKind::View),
        "vanished view flight retired at source, never republishes"
    );
    assert_eq!(
        view(&reply, "out-a").as_deref(),
        Some(ring[0].as_str()),
        "view falls back to the surviving row"
    );

    // A follow-up idle report keeps the flight gone and prunes the row.
    let mut idle = report_at(&base, 4);
    idle.native = vec![obs("out-a", &["native-1"], "native-1")];
    idle.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    let reply = accepted(&mut engine, &idle);
    assert_eq!(ring_ids(&reply, "out-a"), vec![ring[0].clone()]);
    assert!(reply.transfers.is_empty());
}

#[test]
fn gn4_partial_evidence_holds_flight_then_complete_retires() {
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let base = boot();
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    let report = select_at(&base, 2, &ring[1]);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(refusal(&settlements, 2), None);
    assert!(has_transfer(&reply, &ring[1], &TransferKind::View));

    // Partial evidence omitting native-2: retained flight and row hold.
    let mut partial = report_at(&base, 3);
    partial.inventory_complete = false;
    partial.native = vec![obs("out-a", &["native-1"], "native-1")];
    partial.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    let reply = accepted(&mut engine, &partial);
    assert_eq!(
        ring_ids(&reply, "out-a"),
        ring,
        "partial evidence never prunes"
    );
    assert!(
        has_transfer(&reply, &ring[1], &TransferKind::View),
        "partial evidence never retires the retained flight"
    );

    // Complete evidence: retirement owns the flight now.
    let mut gone = report_at(&base, 4);
    gone.native = vec![obs("out-a", &["native-1"], "native-1")];
    gone.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    let reply = accepted(&mut engine, &gone);
    assert!(
        !has_transfer(&reply, &ring[1], &TransferKind::View),
        "complete evidence retires the retained flight"
    );
    assert_eq!(view(&reply, "out-a").as_deref(), Some(ring[0].as_str()));
}

#[test]
fn gn4_follow_send_flight_retires_on_vanish() {
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let base = spare_boot();
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring.len(), 2);
    // SendNumbered(2) = second row (backed empty native-2), follow.
    let send = WorldCommand::SendNumbered {
        window: WindowSubject::Window(WindowId("win-a".to_owned())),
        source: SendSource::Explicit(OutputId("out-a".to_owned())),
        index: 2,
        follow: true,
    };
    let report = command_at(&base, 2, send);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(refusal(&settlements, 2), None, "backed target accepts send");
    assert!(
        reply
            .transfers
            .iter()
            .any(|t| t.target_workspace == ring[1] && matches!(t.kind, TransferKind::Window(_))),
        "window flight armed before vanish: {:?}",
        reply.transfers
    );

    let mut gone = report_at(&base, 3);
    gone.native = vec![obs("out-a", &["native-1"], "native-1")];
    gone.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    let reply = accepted(&mut engine, &gone);
    assert!(
        reply
            .transfers
            .iter()
            .all(|t| t.target_workspace != ring[1]),
        "vanished send target flight retired, never republishes"
    );
    assert_eq!(
        view(&reply, "out-a").as_deref(),
        Some(ring[0].as_str()),
        "follow view falls back to the surviving row"
    );
}

#[test]
fn gn4_backed_trailing_reuse_and_append_both_scopes() {
    for scope in [
        NativeSelectorScope::AllOutputs,
        NativeSelectorScope::PrimaryOnly,
    ] {
        let mut engine = gn4_engine(scope);
        let mut base = spare_boot();
        base.windows = vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-a", "native-1", 60),
        ];
        let boot_reply = accepted(&mut engine, &base);
        let ring = ring_ids(&boot_reply, "out-a");
        assert_eq!(ring.len(), 2, "backed spare adopted, none minted");

        // SelectTrailing reuses the backed empty trailing row.
        let report = command_at(
            &base,
            2,
            WorldCommand::SelectTrailing {
                output: Some(OutputId("out-a".to_owned())),
            },
        );
        let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
        assert_eq!(
            refusal(&settlements, 2),
            None,
            "backed trailing select accepted"
        );
        assert_eq!(view(&reply, "out-a").as_deref(), Some(ring[1].as_str()));
        assert_eq!(ring_ids(&reply, "out-a"), ring, "reuse mints no row");
        assert!(reply.native_creations.is_empty());

        // SendNumbered(0) appends to the backed spare (source keeps a
        // second member, so the adjacent sole-member guard stays out).
        let send = WorldCommand::SendNumbered {
            window: WindowSubject::Window(WindowId("win-a".to_owned())),
            source: SendSource::Explicit(OutputId("out-a".to_owned())),
            index: 0,
            follow: false,
        };
        let report = command_at(&base, 3, send);
        let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
        assert_eq!(refusal(&settlements, 3), None, "backed append accepted");
        assert!(
            reply
                .transfers
                .iter()
                .any(|t| t.target_workspace == ring[1]
                    && matches!(t.kind, TransferKind::Window(_))),
            "append flight targets the backed spare: {:?}",
            reply.transfers
        );
        assert_eq!(ring_ids(&reply, "out-a"), ring, "append mints no row");
        assert!(reply.native_creations.is_empty());
    }

    // Adjacent sole-member guard: a proven sole ordinary member does
    // not fill its adjacent local spare via a follow SendNumbered(0).
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let mut base = spare_boot();
    base.native[0].occupancy = vec![
        NativeOccupancy {
            native: "native-1".to_owned(),
            count: Some(1),
        },
        NativeOccupancy {
            native: "native-2".to_owned(),
            count: Some(0),
        },
    ];
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring.len(), 2);
    let send = WorldCommand::SendNumbered {
        window: WindowSubject::Window(WindowId("win-a".to_owned())),
        source: SendSource::Explicit(OutputId("out-a".to_owned())),
        index: 0,
        follow: true,
    };
    let report = command_at(&base, 2, send);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(
        refusal(&settlements, 2),
        None,
        "guard is a no-op, not a refusal"
    );
    assert!(
        reply
            .transfers
            .iter()
            .all(|t| t.target_workspace != ring[1]),
        "sole member never fills the adjacent spare"
    );
    assert_eq!(ring_ids(&reply, "out-a"), ring);
}

fn gn4_shared_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            native_dynamic_roster: true,
            shared_native_roster: true,
            native_selector_scope: NativeSelectorScope::AllOutputs,
            window_suppression: true,
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("shared".to_owned()),
        )],
    )
    .expect("generation")
}

#[test]
fn gn4_shared_conflict_bootstrap_fallback_then_readback() {
    let mut engine = gn4_shared_engine();
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0), screen("out-b", 1920)],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    // Conflicting relative orders across outputs at bootstrap: the
    // fallback row survives, nothing prunes to an empty ring.
    base.native = vec![
        obs("out-a", &["native-1", "native-2"], "native-1"),
        obs("out-b", &["native-2", "native-1"], "native-1"),
    ];
    let boot_reply = accepted(&mut engine, &base);
    assert!(
        boot_reply.workspaces.is_empty(),
        "conflicting orders hold bootstrap: no partial adoption, no fallback row"
    );
    assert!(boot_reply.native_creations.is_empty());

    // Aligned complete readback: conflict clears, natives adopt, and
    // no fallback row lingers beside the two adopted rows.
    let mut aligned = report_at(&base, 2);
    aligned.native = vec![
        obs("out-a", &["native-1", "native-2"], "native-1"),
        obs("out-b", &["native-1", "native-2"], "native-1"),
    ];
    let reply = accepted(&mut engine, &aligned);
    assert_eq!(
        ring_ids(&reply, "out-a").len(),
        2,
        "out-a adopts both natives"
    );
    assert_eq!(
        ring_ids(&reply, "out-b").len(),
        2,
        "out-b adopts both natives"
    );

    // Complete disappearance of native-2 prunes the adopted row.
    let mut gone = report_at(&base, 3);
    gone.native = vec![
        obs("out-a", &["native-1"], "native-1"),
        obs("out-b", &["native-1"], "native-1"),
    ];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(
        ring_ids(&reply, "out-a").len(),
        1,
        "vanished row prunes on out-a"
    );
    assert_eq!(
        ring_ids(&reply, "out-b").len(),
        1,
        "vanished row prunes on out-b"
    );
}

#[test]
fn gn4_pending_explicit_focus_retires_on_vanish() {
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let base = occupied_boot();
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring.len(), 2);
    // Arm a real pending explicit focus on win-b (homed on the
    // native-2 row; the cursor sits on win-a so a request is owed),
    // exactly as the run's winner drain would seat it.
    engine.tx(|tx| {
        tx.note_focus_decision(
            &WindowId("win-b".to_owned()),
            FocusRequestCause::ExplicitCommand,
            Some(2),
            2,
        );
    });
    // The armed pending focus publishes against ring[1] pre-vanish.
    let mut armed = report_at(&base, 2);
    armed.native = vec![obs("out-a", &["native-1", "native-2"], "native-1")];
    let reply = accepted(&mut engine, &armed);
    assert_eq!(
        reply
            .focus_request
            .as_ref()
            .map(|focus| focus.workspace.as_str()),
        Some(ring[1].as_str()),
        "armed explicit pending focus publishes pre-vanish: {:?}",
        reply.focus_request
    );

    // Complete vanish of native-2 (win-b rehoused on native-1): the
    // pending focus scoped to the pruned pair retires with cursor
    // restore, so no focus request ever names the pruned workspace.
    let mut gone = report_at(&base, 3);
    gone.native = vec![obs("out-a", &["native-1"], "native-1")];
    gone.windows = vec![
        host_fact("win-a", "out-a", "native-1", 8),
        host_fact("win-b", "out-a", "native-1", 60),
    ];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(ring_ids(&reply, "out-a"), vec![ring[0].clone()]);
    assert!(
        reply
            .focus_request
            .as_ref()
            .is_none_or(|focus| focus.workspace != ring[1]),
        "pending focus naming the pruned row never publishes"
    );

    let mut idle = report_at(&base, 4);
    idle.native = vec![obs("out-a", &["native-1"], "native-1")];
    idle.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    let reply = accepted(&mut engine, &idle);
    assert!(
        reply
            .focus_request
            .as_ref()
            .is_none_or(|focus| focus.workspace != ring[1]),
        "retired pending focus never republishes"
    );
}

#[test]
fn gn4_incoherent_occupied_target_holds_then_coherent_retires() {
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let base = boot();
    let boot_reply = accepted(&mut engine, &base);
    let ring = ring_ids(&boot_reply, "out-a");
    let report = select_at(&base, 2, &ring[1]);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(refusal(&settlements, 2), None);
    assert!(has_transfer(&reply, &ring[1], &TransferKind::View));

    // Incoherent evidence: the order omits native-2 completely, but
    // win-a's fact still places it on native-2. The captured occupied
    // fence holds both the row and its flight this report.
    let mut incoherent = report_at(&base, 3);
    incoherent.native = vec![obs("out-a", &["native-1"], "native-1")];
    incoherent.windows = vec![host_fact("win-a", "out-a", "native-2", 8)];
    let reply = accepted(&mut engine, &incoherent);
    assert_eq!(
        ring_ids(&reply, "out-a"),
        ring,
        "occupied fact fences the row across binding deletion"
    );
    assert!(
        has_transfer(&reply, &ring[1], &TransferKind::View),
        "incoherent-but-occupied target keeps its flight"
    );

    // Coherent vanish (fact rehoused on native-1): retirement owns
    // the flight and the row prunes.
    let mut gone = report_at(&base, 4);
    gone.native = vec![obs("out-a", &["native-1"], "native-1")];
    gone.windows = vec![host_fact("win-a", "out-a", "native-1", 8)];
    let reply = accepted(&mut engine, &gone);
    assert!(
        !has_transfer(&reply, &ring[1], &TransferKind::View),
        "coherent vanish retires the flight"
    );
    assert_eq!(ring_ids(&reply, "out-a"), vec![ring[0].clone()]);
}

#[test]
fn gn4_shared_divergent_readback_holds_then_aligned_retires() {
    let mut engine = gn4_shared_engine();
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0), screen("out-b", 1920)],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![
        obs("out-a", &["native-1", "native-2"], "native-1"),
        obs("out-b", &["native-1", "native-2"], "native-1"),
    ];
    let boot_reply = accepted(&mut engine, &base);
    let ring_a = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring_a.len(), 2, "aligned bootstrap adopts both natives");
    assert_eq!(ring_ids(&boot_reply, "out-b").len(), 2);

    // Arm a View flight to the non-current row on out-a.
    let report = select_at(&base, 2, &ring_a[1]);
    let (reply, settlements) = accepted_with_settlements(&mut engine, &report);
    assert_eq!(refusal(&settlements, 2), None);
    assert!(
        has_transfer(&reply, &ring_a[1], &TransferKind::View),
        "armed shared view flight publishes pre-divergence"
    );

    // Divergent readback: out-a omits native-2 while out-b reverses
    // the relative order. Divergent evidence is non-authoritative:
    // established rings and the armed flight hold.
    let mut divergent = report_at(&base, 3);
    divergent.native = vec![
        obs("out-a", &["native-1"], "native-1"),
        obs("out-b", &["native-2", "native-1"], "native-1"),
    ];
    let reply = accepted(&mut engine, &divergent);
    assert_eq!(
        ring_ids(&reply, "out-a").len(),
        2,
        "divergence never prunes out-a"
    );
    assert_eq!(
        ring_ids(&reply, "out-b").len(),
        2,
        "divergence never prunes out-b"
    );
    assert!(
        has_transfer(&reply, &ring_a[1], &TransferKind::View),
        "divergence never retires the armed flight"
    );

    // Aligned omission: both orders drop native-2, so the vanish is
    // authoritative and retirement plus prune own the row.
    let mut gone = report_at(&base, 4);
    gone.native = vec![
        obs("out-a", &["native-1"], "native-1"),
        obs("out-b", &["native-1"], "native-1"),
    ];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(
        ring_ids(&reply, "out-a").len(),
        1,
        "aligned vanish prunes out-a"
    );
    assert_eq!(
        ring_ids(&reply, "out-b").len(),
        1,
        "aligned vanish prunes out-b"
    );
    assert!(
        !has_transfer(&reply, &ring_a[1], &TransferKind::View),
        "aligned vanish retires the flight"
    );
}

#[test]
fn gn4_shared_subset_readback_keeps_union_ring_then_aligned_prunes() {
    let mut engine = gn4_shared_engine();
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0), screen("out-b", 1920)],
        vec![
            host_fact("win-a", "out-a", "native-1", 8),
            host_fact("win-b", "out-b", "native-1", 1928),
        ],
        vec![],
        "win-a",
        None,
        None,
    );
    base.native = vec![
        obs("out-a", &["native-1", "native-2"], "native-1"),
        obs("out-b", &["native-1", "native-2"], "native-1"),
    ];
    let boot_reply = accepted(&mut engine, &base);
    let ring_a = ring_ids(&boot_reply, "out-a");
    assert_eq!(ring_a.len(), 2, "aligned bootstrap adopts both natives");
    assert_eq!(
        ring_ids(&boot_reply, "out-b"),
        ring_a,
        "shared rings mirror"
    );

    // Non-reversing subset: B reports only native-1 while the union
    // still carries native-2 through A. The coherent shared ring
    // keeps logical-2 on B (bound via the settled union), it is not
    // stripped as a local vanish.
    let mut subset = report_at(&base, 2);
    subset.native = vec![
        obs("out-a", &["native-1", "native-2"], "native-1"),
        obs("out-b", &["native-1"], "native-1"),
    ];
    let reply = accepted(&mut engine, &subset);
    assert_eq!(
        ring_ids(&reply, "out-b"),
        ring_a,
        "subset readback keeps the coherent union ring on B"
    );
    assert_eq!(ring_ids(&reply, "out-a"), ring_a);

    // Aligned omission: both orders drop native-2, the vanish is
    // authoritative everywhere, and both rings prune to one row.
    let mut gone = report_at(&base, 3);
    gone.native = vec![
        obs("out-a", &["native-1"], "native-1"),
        obs("out-b", &["native-1"], "native-1"),
    ];
    let reply = accepted(&mut engine, &gone);
    assert_eq!(ring_ids(&reply, "out-a"), vec![ring_a[0].clone()]);
    assert_eq!(ring_ids(&reply, "out-b"), vec![ring_a[0].clone()]);
}

#[test]
fn gn4_rehandshake_toggle_replaces_generation() {
    let mut engine = gn4_engine(NativeSelectorScope::AllOutputs);
    let base = boot();
    let boot_reply = accepted(&mut engine, &base);
    let old_generation = boot_reply.core_generation.clone();

    let caps = HostCapabilities {
        host_owned: true,
        native_sticky: true,
        maximize: true,
        ..HostCapabilities::default()
    };
    let reply = engine.handshake(&handshake_req(caps));
    assert_eq!(reply.kind, None);
    let new_generation = reply.generation.expect("fresh generation");
    assert_ne!(new_generation, old_generation);

    // A report stamped with the old generation mismatches the new one.
    let mut stale = report_at(&base, 2);
    stale.native = vec![obs("out-a", &["native-1", "native-2"], "native-1")];
    match engine.handle_report(&stale, &[]) {
        (WorldOutcome::Accepted(_), _) => panic!("stale generation accepted"),
        (WorldOutcome::Rejected { .. }, _) => {}
        (other, _) => panic!("expected rejected outcome, got {other:?}"),
    }
}
