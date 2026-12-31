//! GN5 host-neutral retention/rebind regressions over the real engine:
//! handshake, reports, commands, and the typed suspend/resume/proof
//! lifecycle. No fake native cleanup: every native fact below is a
//! report row the engine itself settles.

use crate::connection::{
    ApplicationIdentity, HandshakeRequest, HostCapabilities, NativeSelectorScope, RawSettingValue,
    SettingsRequest, SettingsStatus,
};
use crate::directional::{OutputId, WindowId, WindowSubject, WorkspaceId};
use crate::intent_data::{IntentData, encode_intent_data};
use crate::world_diagnostics::{DiagnosticKind, DiagnosticLevel, DiagnosticSink, VecSink};
use crate::world_engine::{WorldEngine, WorldOutcome};
use crate::world_report::{
    BatchDisposition, BatchedCommand, CommandDisposition, FrameSetter, HeldWindowRow, IntentRecord,
    NativeObservation, NativeOccupancy, NativeWorkspaceFact, RowDiagnosticKind, StateAttempt,
    StateProperty, TilingMode, TransferKind, WindowFact, WorldCommand, WorldReportV4,
};
use crate::world_retention::{ResumeGrant, ResumeRequest, RetentionPhase, SuspendRequest};
use crate::world_v4_support_tests::{
    accepted, accepted_with_dispositions, fact, float_fact, report_full, screen,
};

fn caps(above: bool) -> HostCapabilities {
    HostCapabilities {
        host_owned: true,
        equal_count: true,
        shared_native_roster: false,
        birth_clear: true,
        native_selector_scope: NativeSelectorScope::AllOutputs,
        window_suppression: true,
        state_neutral_suppression: false,
        level_triggered_visibility: false,
        maximize: true,
        fullscreen: true,
        native_sticky: true,
        above,
        warp: false,
        tiled_float_transfer: true,
        unavailable_facts: Vec::new(),
        detached_fullscreen_view: false,
        native_dynamic_roster: false,
        non_overlay_pager: false,
        clear_focus: false,
        attached_modal_dialogs: false,
    }
}

fn handshake(adapter: &str, capabilities: HostCapabilities) -> HandshakeRequest {
    HandshakeRequest {
        adapter: adapter.to_owned(),
        request: "handshake-1".to_owned(),
        application_identity: ApplicationIdentity {
            app_id: Some("example.app".to_owned()),
            executable: Some("example".to_owned()),
            process_id: Some("pid-own-1".to_owned()),
        },
        capabilities,
    }
}

fn bound_engine(capabilities: HostCapabilities) -> WorldEngine {
    bound_engine_with_settings(capabilities, Vec::new())
}

fn bound_engine_with_settings(
    capabilities: HostCapabilities,
    values: Vec<(String, RawSettingValue)>,
) -> WorldEngine {
    let mut engine = WorldEngine::new("gen-1").expect("generation");
    let reply = engine.handshake(&handshake("adapter-1", capabilities));
    assert_eq!(reply.kind, None);
    let generation = reply.generation.expect("bound generation");
    let settings = engine
        .handle_settings(&SettingsRequest {
            adapter: "adapter-1".to_owned(),
            generation,
            request: "settings-1".to_owned(),
            revision: 1,
            values,
        })
        .expect("bound settings");
    assert_eq!(settings.status, SettingsStatus::Accepted);
    // Retention opt-in for this authenticated lifetime, before any
    // active fact is admitted (mirrors the broker calling
    // `enable_retention` after a successful GN5 handshake).
    engine.enable_retention();
    assert!(engine.retention_enabled());
    engine
}

fn settings(
    engine: &mut WorldEngine,
    adapter: &str,
    generation: &str,
    revision: u64,
    request: &str,
    values: Vec<(String, RawSettingValue)>,
) -> crate::connection::SettingsReply {
    engine
        .handle_settings(&SettingsRequest {
            adapter: adapter.to_owned(),
            generation: generation.to_owned(),
            request: request.to_owned(),
            revision,
            values,
        })
        .expect("bound settings")
}

fn host_fact(window: &str, native: &str, x: i32) -> WindowFact {
    let mut row = fact(window, "out-a", x);
    row.suppression_available = Some(true);
    row.native_workspace = NativeWorkspaceFact::Value(native.to_owned());
    row
}

fn host_float(window: &str, native: &str, x: i32) -> WindowFact {
    let mut row = float_fact(window, "out-a", x, 100);
    row.suppression_available = Some(true);
    row.native_workspace = NativeWorkspaceFact::Value(native.to_owned());
    row
}

fn native_report(
    seq: u64,
    adapter: &str,
    generation: &str,
    windows: Vec<WindowFact>,
    order: &[&str],
    current: &str,
    focused: &str,
) -> WorldReportV4 {
    let mut report = report_full(
        seq,
        seq,
        vec![screen("out-a", 0)],
        windows,
        vec![],
        focused,
        None,
        None,
    );
    report.adapter_incarnation = adapter.to_owned();
    report.core_generation = generation.to_owned();
    report.native = vec![NativeObservation {
        output: OutputId("out-a".to_owned()),
        native_order: order.iter().map(|id| (*id).to_owned()).collect(),
        current_native: Some(current.to_owned()),
        occupancy: order
            .iter()
            .map(|native| NativeOccupancy {
                native: (*native).to_owned(),
                count: Some(1),
            })
            .collect(),
        current_known: true,
        detached_current: None,
    }];
    report
}

fn rejected_kind(outcome: &WorldOutcome) -> &'static str {
    match outcome {
        WorldOutcome::Rejected { kind, .. } => kind,
        other => panic!("expected rejection, got {other:?}"),
    }
}

fn report_rejected(engine: &mut WorldEngine, report: &WorldReportV4) -> &'static str {
    let (outcome, dispositions) = engine.handle_report(report, &[]);
    assert!(dispositions.is_empty());
    rejected_kind(&outcome)
}

fn suspended_engine(engine: &mut WorldEngine) {
    let reply = engine.suspend(&SuspendRequest {
        adapter: "adapter-1".to_owned(),
        generation: "gen-1".to_owned(),
    });
    assert!(reply.suspended, "suspend refused: {reply:?}");
    assert_eq!(engine.retention_phase(), RetentionPhase::Suspended);
}

fn resumed(engine: &mut WorldEngine, capabilities: &HostCapabilities, count: u64) -> ResumeGrant {
    let grant = engine
        .resume(&ResumeRequest::from_handshake(
            &handshake("adapter-2", capabilities.clone()),
            count,
        ))
        .expect("resume granted");
    assert_eq!(engine.retention_phase(), RetentionPhase::AwaitingProof);
    assert!(!grant.ready);
    let reply = settings(
        engine,
        "adapter-2",
        &grant.generation,
        grant.settings_rev + 1,
        "settings-fresh",
        Vec::new(),
    );
    assert_eq!(reply.status, SettingsStatus::Accepted);
    assert!(engine.retention_status().proof_settings_fresh);
    grant
}

/// One-window boot on native-1 of two, native-1 current: the second
/// workspace is a pristine empty (never homed, unselected, default).
fn boot_two_native(capabilities: HostCapabilities) -> WorldEngine {
    let mut engine = bound_engine(capabilities);
    accepted(
        &mut engine,
        &native_report(
            1,
            "adapter-1",
            "gen-1",
            vec![host_fact("win-a", "native-1", 8)],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );
    engine
}

#[test]
fn retention_stable_pass_pristine_empty_and_gates() {
    let capabilities = caps(false);
    let mut engine = boot_two_native(capabilities.clone());
    let ring_before = engine.logical_ring("out-a");
    assert_eq!(ring_before.len(), 2, "ring: {ring_before:?}");
    assert_eq!(
        engine.retention_status().native_roster,
        Some(vec!["native-1".to_owned(), "native-2".to_owned()])
    );

    // Wrong binding refuses as generation mismatch; correct suspends.
    let refused = engine.suspend(&SuspendRequest {
        adapter: "adapter-1".to_owned(),
        generation: "gen-9".to_owned(),
    });
    assert!(!refused.suspended);
    assert_eq!(refused.kind, Some("generation-mismatch"));
    suspended_engine(&mut engine);

    // Suspended reports refuse in phase (current binding)...
    let suspended_report = native_report(
        2,
        "adapter-1",
        "gen-1",
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    assert_eq!(
        report_rejected(&mut engine, &suspended_report),
        "lifecycle-unavailable"
    );
    // ...and a stale generation keeps the generation fence.
    let stale_report = native_report(
        2,
        "adapter-1",
        "gen-0",
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    assert_eq!(
        report_rejected(&mut engine, &stale_report),
        "generation-mismatch"
    );

    // Count comparison refuses without mutation.
    let wrong_count = engine.resume(&ResumeRequest::from_handshake(
        &handshake("adapter-2", capabilities.clone()),
        3,
    ));
    assert_eq!(wrong_count, Err("resume-unavailable"));
    assert_eq!(engine.retention_phase(), RetentionPhase::Suspended);
    assert_eq!(engine.retention_status().generation, "gen-1");

    let grant = engine
        .resume(&ResumeRequest::from_handshake(
            &handshake("adapter-2", capabilities.clone()),
            2,
        ))
        .expect("resume granted");
    assert_ne!(grant.generation, "gen-1");
    assert_eq!(grant.settings_rev, 1);
    assert_eq!(
        grant.native_roster,
        vec!["native-1".to_owned(), "native-2".to_owned()]
    );

    let proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );

    // Queued commands block with NotRun before fresh settings; the slot
    // stays open.
    let (outcome, dispositions) = engine.handle_report(
        &proof,
        &[BatchedCommand::new(
            7,
            WorldCommand::Focus {
                window: WindowSubject::Window(WindowId("win-a".to_owned())),
            },
        )],
    );
    assert_eq!(rejected_kind(&outcome), "lifecycle-unavailable");
    assert_eq!(dispositions.len(), 1);
    assert_eq!(dispositions[0].seq, 7);
    assert!(matches!(
        dispositions[0].disposition,
        CommandDisposition::NotRun
    ));

    // Proof before fresh settings is phase-blocked, not consumed.
    assert_eq!(
        report_rejected(&mut engine, &proof),
        "lifecycle-unavailable"
    );
    // Same revision, different content: reused refusal, still not fresh.
    let reused = settings(
        &mut engine,
        "adapter-2",
        &grant.generation,
        1,
        "settings-reused",
        vec![("gap".to_owned(), RawSettingValue::Number(9.0))],
    );
    assert_eq!(
        reused.status,
        crate::connection::SettingsStatus::RevisionReused
    );
    assert!(!engine.retention_status().proof_settings_fresh);
    // Same revision, same content: idempotent accepted, still not fresh.
    let duplicate = settings(
        &mut engine,
        "adapter-2",
        &grant.generation,
        1,
        "settings-duplicate",
        Vec::new(),
    );
    assert_eq!(duplicate.status, SettingsStatus::Accepted);
    assert!(!engine.retention_status().proof_settings_fresh);
    // Fresh higher revision releases the gate (an acknowledgement alone
    // does not: the accepted transition above is what counts).
    let fresh = settings(
        &mut engine,
        "adapter-2",
        &grant.generation,
        2,
        "settings-fresh",
        Vec::new(),
    );
    assert_eq!(fresh.status, SettingsStatus::Accepted);
    assert!(engine.retention_status().proof_settings_fresh);

    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
    assert_eq!(engine.logical_ring("out-a"), ring_before);
    // Pristine handle replacement uses the provisional inherited wire
    // token: the unanchored empty binds the granted `native-2` token
    // echoed by the proof, exactly as retained.
    assert_eq!(
        engine
            .world
            .settlement
            .native_map
            .get(&("out-a".to_owned(), "native-2".to_owned())),
        Some(&ring_before[1])
    );
    assert_eq!(
        engine.logical_members_all(),
        vec![WindowId("win-a".to_owned())]
    );

    // Normal commands run again after the proof.
    let mut command_report = native_report(
        2,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    command_report.command_seq = Some(7);
    command_report.command = Some(WorldCommand::Focus {
        window: WindowSubject::Window(WindowId("win-a".to_owned())),
    });
    let (_, dispositions) = accepted_with_dispositions(&mut engine, &command_report);
    assert_eq!(dispositions.len(), 1);
    assert!(!matches!(
        dispositions[0].disposition,
        CommandDisposition::NotRun | CommandDisposition::Refused(_)
    ));
}

#[test]
fn retention_syntax_and_busy_refusals_leave_proof_slot_open() {
    let capabilities = caps(false);
    let mut engine = boot_two_native(capabilities.clone());
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);

    // Syntactically refused capture (screen without its FULL rect):
    // refused before the proof gate, slot unconsumed.
    let mut broken = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    broken.screens[0].full_rect = None;
    assert_eq!(report_rejected(&mut engine, &broken), "snapshot-invalid");
    assert_eq!(engine.retention_phase(), RetentionPhase::AwaitingProof);

    let proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );

    // Caller-busy at bounded publication: prepare fails, nothing is
    // adopted, and the same slot still accepts the proof afterwards.
    let busy = engine.handle_report_with_gate_and_prepare(
        &proof,
        &[],
        &crate::world_admit_v4::StructuralCoreAdmissionGate,
        |_| Err::<(), &'static str>("busy"),
    );
    assert_eq!(busy, Err("busy"));
    assert_eq!(engine.retention_phase(), RetentionPhase::AwaitingProof);
    assert_eq!(engine.retention_status().generation, grant.generation);

    accepted(&mut engine, &proof);
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
}

#[test]
fn retention_bypass_typed_entry_blocked_until_proof() {
    let capabilities = caps(false);
    let mut engine = boot_two_native(capabilities.clone());
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);

    // A command-bearing capture through the internal typed entry is
    // phase-blocked exactly like the public route; the slot survives.
    let mut commanding = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    commanding.command_seq = Some(1);
    commanding.command = Some(WorldCommand::Focus {
        window: WindowSubject::Window(WindowId("win-a".to_owned())),
    });
    let refused = engine
        .handle_report_v4_for_test(&commanding)
        .expect_err("commanding proof must refuse");
    assert_eq!(refused.0, "lifecycle-unavailable");
    assert_eq!(engine.retention_phase(), RetentionPhase::AwaitingProof);

    let proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    accepted(&mut engine, &proof);
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
}

#[test]
fn retention_sole_member_close_during_lock_rebinds_by_ordinal_and_clears() {
    let capabilities = caps(false);
    for listed in [true, false] {
        let mut engine = bound_engine(capabilities.clone());
        accepted(
            &mut engine,
            &native_report(
                1,
                "adapter-1",
                "gen-1",
                vec![
                    host_fact("win-a", "native-1", 8),
                    host_fact("win-b", "native-2", 60),
                ],
                &["native-1", "native-2"],
                "native-1",
                "win-a",
            ),
        );
        let ring_before = engine.logical_ring("out-a");
        suspended_engine(&mut engine);
        let grant = resumed(&mut engine, &capabilities, 2);

        // win-b closed during suspension (explicitly listed, or
        // simply omitted): in a coherent complete proof inventory
        // its absence is a complete departure. Its workspace is
        // stateful and now unanchored, but the exact granted roster
        // echo rebinds it by ordinal, and ordinary adoption prunes
        // the departed lifetime.
        let mut proof = native_report(
            1,
            "adapter-2",
            &grant.generation.clone(),
            vec![host_fact("win-a", "native-1", 8)],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        );
        if listed {
            proof.closed = vec![WindowId("win-b".to_owned())];
        }
        let reply = accepted(&mut engine, &proof);
        assert!(reply.ready, "listed={listed}");
        assert_eq!(engine.retention_phase(), RetentionPhase::Active);
        // Ordinary dynamic-roster adoption prunes the emptied
        // workspace (and its native binding), keeping the trailing
        // spare: exactly what a live sole-member close does.
        assert_eq!(
            engine.logical_ring("out-a"),
            vec![ring_before[0].clone(), ring_before[2].clone()]
        );
        assert_eq!(
            engine.logical_members_all(),
            vec![WindowId("win-a".to_owned())]
        );
        assert!(
            !reply
                .windows
                .iter()
                .any(|row| row.lifetime == WindowId("win-b".to_owned()))
        );
        assert_eq!(
            engine
                .world
                .workspace
                .core_homing(&WindowId("win-b".to_owned())),
            None
        );
        assert!(
            !engine
                .world
                .settlement
                .native_map
                .contains_key(&("out-a".to_owned(), "native-2".to_owned()))
        );
    }
}

#[test]
fn retention_later_occupied_shift_after_departure_seals_then_handshake_recovers() {
    let capabilities = caps(false);

    // Positive counterpart: the middle workspace empties by a
    // lock-time close, the later occupied workspace still reads
    // its retained ordinal, and the proof passes.
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &native_report(
            1,
            "adapter-1",
            "gen-1",
            vec![
                host_fact("win-a", "native-1", 8),
                host_fact("win-b", "native-2", 60),
                host_fact("win-c", "native-3", 120),
            ],
            &["native-1", "native-2", "native-3"],
            "native-1",
            "win-a",
        ),
    );
    let ring_before = engine.logical_ring("out-a");
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 3);
    let proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![
            host_fact("win-a", "native-1", 8),
            host_fact("win-c", "native-3", 120),
        ],
        &["native-1", "native-2", "native-3"],
        "native-1",
        "win-a",
    );
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    // Ordinary adoption prunes the emptied middle workspace; the
    // later occupied workspace keeps its ordinal binding.
    assert_eq!(
        engine.logical_ring("out-a"),
        vec![
            ring_before[0].clone(),
            ring_before[2].clone(),
            ring_before[3].clone()
        ]
    );
    assert_eq!(
        engine.logical_members_all(),
        vec![WindowId("win-a".to_owned()), WindowId("win-c".to_owned())]
    );

    // Shifted later occupant: win-c now reads the departed middle
    // workspace's ordinal (prune+add shift). No later occupied
    // workspace may pass on the emptied workspace's rebind.
    let mut shifted = bound_engine(capabilities.clone());
    accepted(
        &mut shifted,
        &native_report(
            1,
            "adapter-1",
            "gen-1",
            vec![
                host_fact("win-a", "native-1", 8),
                host_fact("win-b", "native-2", 60),
                host_fact("win-c", "native-3", 120),
            ],
            &["native-1", "native-2", "native-3"],
            "native-1",
            "win-a",
        ),
    );
    suspended_engine(&mut shifted);
    let grant = resumed(&mut shifted, &capabilities, 3);
    let mut proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![
            host_fact("win-a", "native-1", 8),
            host_fact("win-c", "native-2", 120),
        ],
        &["native-1", "native-2", "native-3"],
        "native-1",
        "win-a",
    );
    proof.closed = vec![WindowId("win-b".to_owned())];
    assert_eq!(report_rejected(&mut shifted, &proof), "resume-proof-failed");
    assert_eq!(shifted.retention_phase(), RetentionPhase::ProofSealed);

    // Sealed: even a now-correct capture cannot reopen the slot.
    let retry = native_report(
        2,
        "adapter-2",
        &grant.generation.clone(),
        vec![
            host_fact("win-a", "native-1", 8),
            host_fact("win-c", "native-3", 120),
        ],
        &["native-1", "native-2", "native-3"],
        "native-1",
        "win-a",
    );
    assert_eq!(report_rejected(&mut shifted, &retry), "resume-proof-failed");

    // Recovery is the ordinary fresh handshake.
    let reply = shifted.handshake(&handshake("adapter-3", capabilities));
    assert_eq!(reply.kind, None);
    assert_eq!(shifted.retention_phase(), RetentionPhase::Active);
    assert!(!shifted.retention_status().ready_latched);
}

#[test]
fn retention_proof_rejection_diagnostic_carries_exact_reason() {
    let capabilities = caps(false);
    let mut born = boot_two_native(capabilities.clone());
    suspended_engine(&mut born);
    let grant = resumed(&mut born, &capabilities, 2);
    let birth = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![
            host_fact("win-a", "native-1", 8),
            host_fact("win-new", "native-2", 60),
        ],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    let mut sink = VecSink::new(false);
    let (outcome, _) = born.handle_report_with_diagnostics(&birth, &[], &mut sink);
    assert_eq!(rejected_kind(&outcome), "resume-proof-failed");
    assert_eq!(born.retention_phase(), RetentionPhase::ProofSealed);
    let lines = sink.lines(DiagnosticKind::ResumeProofRefused);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains("reason=birth-window"),
        "exact proof reason: {}",
        lines[0]
    );
    assert!(
        !lines[0].contains("win-new") && !lines[0].contains("native-1"),
        "proof diagnostic must not carry window/native ids: {}",
        lines[0]
    );
    assert_eq!(
        sink.records[0].0,
        DiagnosticLevel::Warn,
        "proof refusal is Warn and ungated by debug: {:?}",
        sink.records
    );
    let _: &dyn DiagnosticSink = &sink;
}

#[test]
fn retention_birth_and_home_and_count_mismatch_seal() {
    let capabilities = caps(false);

    // Birth during suspension seals.
    let mut born = boot_two_native(capabilities.clone());
    suspended_engine(&mut born);
    let grant = resumed(&mut born, &capabilities, 2);
    let birth = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![
            host_fact("win-a", "native-1", 8),
            host_fact("win-new", "native-2", 60),
        ],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    assert_eq!(report_rejected(&mut born, &birth), "resume-proof-failed");
    assert_eq!(born.retention_phase(), RetentionPhase::ProofSealed);
    assert!(born.reset_session());
    assert_eq!(born.retention_phase(), RetentionPhase::Active);
    assert_eq!(born.retention_status().adapter, None);

    // Home mismatch (window read on the other workspace) seals.
    let mut swapped = boot_two_native(capabilities.clone());
    suspended_engine(&mut swapped);
    let grant = resumed(&mut swapped, &capabilities, 2);
    let home_mismatch = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-a", "native-2", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    assert_eq!(
        report_rejected(&mut swapped, &home_mismatch),
        "resume-proof-failed"
    );

    // Physical count mismatch at proof seals.
    let mut shrunk = boot_two_native(capabilities.clone());
    suspended_engine(&mut shrunk);
    let grant = resumed(&mut shrunk, &capabilities, 2);
    let count_mismatch = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1"],
        "native-1",
        "win-a",
    );
    assert_eq!(
        report_rejected(&mut shrunk, &count_mismatch),
        "resume-proof-failed"
    );
}

#[test]
fn retention_held_member_seals_proof() {
    let capabilities = caps(false);
    let mut engine = boot_two_native(capabilities.clone());
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);

    let mut proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![],
        &["native-1", "native-2"],
        "native-1",
        "",
    );
    proof.held_windows = vec![HeldWindowRow {
        window: WindowId("win-a".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: true,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    }];
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
}

/// One-window mutable-roster boot (`boot_two_native` shape) with the
/// window's observed pin set to `boot_sticky`.
fn boot_sticky_window(capabilities: HostCapabilities, boot_sticky: bool) -> WorldEngine {
    let mut engine = bound_engine(capabilities);
    let mut win = host_fact("win-a", "native-1", 8);
    win.sticky = Some(boot_sticky);
    accepted(
        &mut engine,
        &native_report(
            1,
            "adapter-1",
            "gen-1",
            vec![win],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );
    engine
}

/// Suspend and resume a `boot_sticky_window` engine, then present a
/// proof whose window carries `proof_sticky` at its retained home.
fn sticky_proof(
    engine: &mut WorldEngine,
    capabilities: &HostCapabilities,
    proof_sticky: Option<bool>,
) -> WorldReportV4 {
    suspended_engine(engine);
    let grant = resumed(engine, capabilities, 2);
    let mut win = host_fact("win-a", "native-1", 8);
    win.sticky = proof_sticky;
    native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![win],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    )
}

/// Pinned `win-a` beside ordinary anchor `win-b` on `native-1`:
/// the pinned fact's native spelling is the active workspace
/// proxy, never home evidence, so the anchor carries `native-1`.
fn boot_pinned_beside_anchor(capabilities: HostCapabilities) -> WorldEngine {
    let mut engine = bound_engine(capabilities);
    let mut pin = host_fact("win-a", "native-1", 8);
    pin.sticky = Some(true);
    accepted(
        &mut engine,
        &native_report(
            1,
            "adapter-1",
            "gen-1",
            vec![pin, host_fact("win-b", "native-1", 60)],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );
    engine
}

/// Proof for `boot_pinned_beside_anchor` after the active workspace
/// moved to `native-2` across lock: the pinned proxy spelling
/// changed with it, the anchor did not move.
fn pinned_beside_anchor_proof(
    engine: &mut WorldEngine,
    capabilities: &HostCapabilities,
) -> WorldReportV4 {
    suspended_engine(engine);
    let grant = resumed(engine, capabilities, 2);
    let mut pin = host_fact("win-a", "native-2", 8);
    pin.sticky = Some(true);
    native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![pin, host_fact("win-b", "native-1", 60)],
        &["native-1", "native-2"],
        "native-2",
        "win-a",
    )
}

#[test]
fn retention_proof_unchanged_pinned_beside_anchor_accepted() {
    let capabilities = caps(false);
    let mut engine = boot_pinned_beside_anchor(capabilities.clone());
    let proof = pinned_beside_anchor_proof(&mut engine, &capabilities);
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
    // A raw pinned lifetime publishes beside its anchor without
    // ever becoming an ordinary member.
    assert!(
        reply
            .windows
            .iter()
            .any(|row| row.lifetime == WindowId("win-a".to_owned()))
    );
}

#[test]
fn retention_proof_pin_only_protected_workspace_rebinds_by_ordinal() {
    // The pinned window is the only lifetime on the selected
    // workspace: a pin never anchors, but that is no reason to
    // refuse it - the workspace rebinds by ordinal under the exact
    // granted roster echo, and the pin proves by stable id/output.
    let capabilities = caps(false);
    let mut engine = boot_sticky_window(capabilities.clone(), true);
    let proof = sticky_proof(&mut engine, &capabilities, Some(true));
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
}

#[test]
fn retention_proof_pinned_member_preserves_retained_home() {
    // `win-a` is admitted as an ordinary member, then pinned
    // before capture: its model home (`native-1`'s logical
    // workspace) is retained truth and is never rewritten from
    // the active-workspace proxy the pin reports after lock.
    let capabilities = caps(false);
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &native_report(
            1,
            "adapter-1",
            "gen-1",
            vec![
                host_fact("win-a", "native-1", 8),
                host_fact("win-b", "native-1", 60),
            ],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );
    let mut pin = host_fact("win-a", "native-1", 8);
    pin.sticky = Some(true);
    accepted(
        &mut engine,
        &native_report(
            2,
            "adapter-1",
            "gen-1",
            vec![pin, host_fact("win-b", "native-1", 60)],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );
    assert!(
        engine
            .logical_members_all()
            .contains(&WindowId("win-a".to_owned())),
        "pinned-after-admission member lost membership"
    );
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    // Active workspace moved across lock: proxy now `native-2`,
    // retained home still `native-1`, anchored by `win-b`.
    let mut pin = host_fact("win-a", "native-2", 8);
    pin.sticky = Some(true);
    let proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![pin, host_fact("win-b", "native-1", 60)],
        &["native-1", "native-2"],
        "native-2",
        "win-a",
    );
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
    // The retained model home survives the proxy change verbatim.
    // (The published row follows ordinary pinned publication; the
    // model home is the retained truth the proof preserved.)
    let home = engine
        .world
        .workspace
        .core_homing(&WindowId("win-a".to_owned()))
        .expect("pinned member homed");
    assert_eq!(
        home.workspace.0, "ws-1",
        "retained home rewritten from proxy"
    );
}

#[test]
fn retention_proof_pinned_roster_replacement_seals() {
    // Same-count roster replacement: the pinned proxy sits on the
    // replaced slot (active), but the granted roster no longer
    // echoes, so the proof seals.
    let capabilities = caps(false);
    let mut engine = boot_pinned_beside_anchor(capabilities.clone());
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let mut pin = host_fact("win-a", "native-9", 8);
    pin.sticky = Some(true);
    let proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![pin, host_fact("win-b", "native-9", 60)],
        &["native-9", "native-2"],
        "native-9",
        "win-a",
    );
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
}

#[test]
fn retention_proof_pinned_lock_time_changes_seal() {
    let capabilities = caps(false);

    // Unpinned during lock.
    let mut unpinned = boot_pinned_beside_anchor(capabilities.clone());
    suspended_engine(&mut unpinned);
    let grant = resumed(&mut unpinned, &capabilities, 2);
    let proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![
            host_fact("win-a", "native-2", 8),
            host_fact("win-b", "native-1", 60),
        ],
        &["native-1", "native-2"],
        "native-2",
        "win-a",
    );
    assert_eq!(
        report_rejected(&mut unpinned, &proof),
        "resume-proof-failed",
        "unpinned during lock"
    );

    // Output change during lock.
    let mut moved = boot_pinned_beside_anchor(capabilities.clone());
    suspended_engine(&mut moved);
    let grant = resumed(&mut moved, &capabilities, 2);
    let mut pin = host_fact("win-a", "native-2", 8);
    pin.output = Some(OutputId("out-b".to_owned()));
    pin.sticky = Some(true);
    let proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![pin, host_fact("win-b", "native-1", 60)],
        &["native-1", "native-2"],
        "native-2",
        "win-a",
    );
    assert_eq!(
        report_rejected(&mut moved, &proof),
        "resume-proof-failed",
        "output change during lock"
    );

    // Native workspace unreadable at proof: the readable-token
    // guard holds even though a pin's token is never home proof.
    let mut unreadable = boot_pinned_beside_anchor(capabilities.clone());
    suspended_engine(&mut unreadable);
    let grant = resumed(&mut unreadable, &capabilities, 2);
    let mut pin = host_fact("win-a", "native-2", 8);
    pin.native_workspace = NativeWorkspaceFact::Null;
    pin.sticky = Some(true);
    let proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![pin, host_fact("win-b", "native-1", 60)],
        &["native-1", "native-2"],
        "native-2",
        "win-a",
    );
    assert_eq!(
        report_rejected(&mut unreadable, &proof),
        "resume-proof-failed",
        "native unreadable at proof"
    );

    // Pinned birth during lock.
    let mut born = boot_pinned_beside_anchor(capabilities.clone());
    suspended_engine(&mut born);
    let grant = resumed(&mut born, &capabilities, 2);
    let mut pin = host_fact("win-a", "native-2", 8);
    pin.sticky = Some(true);
    let mut newborn = host_fact("win-new", "native-2", 120);
    newborn.sticky = Some(true);
    let proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![pin, host_fact("win-b", "native-1", 60), newborn],
        &["native-1", "native-2"],
        "native-2",
        "win-a",
    );
    assert_eq!(
        report_rejected(&mut born, &proof),
        "resume-proof-failed",
        "pinned birth during lock"
    );
}

#[test]
fn retention_proof_pin_change_during_lock_seals() {
    let capabilities = caps(false);

    // Pinned during lock: unpinned at capture, pinned at proof.
    let mut pinned = boot_sticky_window(capabilities.clone(), false);
    let proof = sticky_proof(&mut pinned, &capabilities, Some(true));
    assert_eq!(report_rejected(&mut pinned, &proof), "resume-proof-failed");
    assert_eq!(pinned.retention_phase(), RetentionPhase::ProofSealed);

    // Unpinned during lock: pinned at capture, unpinned at proof.
    let mut unpinned = boot_sticky_window(capabilities.clone(), true);
    let proof = sticky_proof(&mut unpinned, &capabilities, Some(false));
    assert_eq!(
        report_rejected(&mut unpinned, &proof),
        "resume-proof-failed"
    );
    assert_eq!(unpinned.retention_phase(), RetentionPhase::ProofSealed);
}

#[test]
fn retention_proof_unreadable_sticky_seals_on_mutable_roster() {
    let capabilities = caps(false);
    for boot_sticky in [false, true] {
        let mut engine = boot_sticky_window(capabilities.clone(), boot_sticky);
        let proof = sticky_proof(&mut engine, &capabilities, None);
        assert_eq!(
            report_rejected(&mut engine, &proof),
            "resume-proof-failed",
            "boot_sticky={boot_sticky}"
        );
        assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
    }
}

/// Boot `win-a` homed on `native-1`, then present one last
/// pre-lock report in which the member is held (unreadable):
/// it rides `held_windows`, is absent from the staged facts,
/// and a partial inventory never recaptures, so the
/// suspend-time rebind keeps the home but records no `sticky`
/// entry for the lifetime (`snapshot_sticky` only maps staged
/// facts).
fn boot_held_before_lock(capabilities: HostCapabilities) -> WorldEngine {
    let mut engine = boot_two_native(capabilities);
    let mut held = native_report(
        2,
        "adapter-1",
        "gen-1",
        vec![],
        &["native-1", "native-2"],
        "native-1",
        "",
    );
    held.inventory_complete = false;
    held.held_windows = vec![HeldWindowRow {
        window: WindowId("win-a".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: true,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    }];
    accepted(&mut engine, &held);
    engine
}

/// Suspend and resume a `boot_held_before_lock` engine, then
/// present a proof carrying the single given window fact.
fn held_member_proof(
    engine: &mut WorldEngine,
    capabilities: &HostCapabilities,
    window: WindowFact,
) -> WorldReportV4 {
    suspended_engine(engine);
    let grant = resumed(engine, capabilities, 2);
    native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![window],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    )
}

#[test]
fn retention_proof_held_before_lock_unpinned_resumes() {
    // No recorded `sticky` entry (held at the last report before
    // lock) plus a readable unpinned proof fact at the retained
    // home: the absence proves nothing either way, so the proof
    // resumes through the ordinary ordinal check and the layout
    // is kept.
    let capabilities = caps(false);
    let mut engine = boot_held_before_lock(capabilities.clone());
    let proof = held_member_proof(
        &mut engine,
        &capabilities,
        host_fact("win-a", "native-1", 8),
    );
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
    assert!(
        reply
            .windows
            .iter()
            .any(|row| row.lifetime == WindowId("win-a".to_owned())),
        "resumed layout lost the held member"
    );
    let home = engine
        .world
        .workspace
        .core_homing(&WindowId("win-a".to_owned()))
        .expect("held member homed after resume");
    assert_eq!(home.workspace.0, engine.logical_ring("out-a")[0]);
}

#[test]
fn retention_proof_held_before_lock_pinned_seals() {
    // No recorded entry, but the member returns pinned: a pin
    // gained during suspension is contradictory evidence.
    let capabilities = caps(false);
    let mut engine = boot_held_before_lock(capabilities.clone());
    let mut pin = host_fact("win-a", "native-1", 8);
    pin.sticky = Some(true);
    let proof = held_member_proof(&mut engine, &capabilities, pin);
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);

    // No recorded entry and still unreadable at proof refuses too.
    let mut engine = boot_held_before_lock(capabilities.clone());
    let mut unreadable = host_fact("win-a", "native-1", 8);
    unreadable.sticky = None;
    let proof = held_member_proof(&mut engine, &capabilities, unreadable);
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
}

#[test]
fn retention_proof_held_before_lock_wrong_ordinal_seals() {
    // No recorded entry and readable unpinned, but on the wrong
    // native workspace: the fall-through ordinal check refuses.
    let capabilities = caps(false);
    let mut engine = boot_held_before_lock(capabilities.clone());
    let proof = held_member_proof(
        &mut engine,
        &capabilities,
        host_fact("win-a", "native-2", 8),
    );
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
}

#[test]
fn retention_proof_recorded_unreadable_sticky_seals() {
    // Recorded `sticky: null` at capture (the member staged but
    // its pin unreadable) still refuses on a mutable roster,
    // even when the proof fact is readable and unpinned. The
    // existing unreadable-sticky test covers the converse
    // direction (recorded readable, proof `null`), not this one.
    let capabilities = caps(false);
    let mut engine = bound_engine(capabilities.clone());
    let mut unreadable = host_fact("win-a", "native-1", 8);
    unreadable.sticky = None;
    accepted(
        &mut engine,
        &native_report(
            1,
            "adapter-1",
            "gen-1",
            vec![unreadable],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
}

#[test]
fn retention_proof_birth_seals_but_departure_closes_on_mutable_roster() {
    let capabilities = caps(false);

    // Birth during suspension seals.
    let mut born = boot_two_native(capabilities.clone());
    suspended_engine(&mut born);
    let grant = resumed(&mut born, &capabilities, 2);
    let birth = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![
            host_fact("win-a", "native-1", 8),
            host_fact("win-new", "native-2", 60),
        ],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    assert_eq!(report_rejected(&mut born, &birth), "resume-proof-failed");
    assert_eq!(born.retention_phase(), RetentionPhase::ProofSealed);

    // Departure without an explicit close row: a retained member
    // missing from the coherent complete proof inventory departed
    // during suspension and goes through ordinary close.
    let mut vanished = bound_engine(capabilities.clone());
    accepted(
        &mut vanished,
        &native_report(
            1,
            "adapter-1",
            "gen-1",
            vec![
                host_fact("win-a", "native-1", 8),
                host_fact("win-b", "native-2", 60),
            ],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );
    suspended_engine(&mut vanished);
    let grant = resumed(&mut vanished, &capabilities, 2);
    let missing = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    let reply = accepted(&mut vanished, &missing);
    assert!(reply.ready);
    assert_eq!(vanished.retention_phase(), RetentionPhase::Active);
    assert_eq!(
        vanished.logical_members_all(),
        vec![WindowId("win-a".to_owned())]
    );
}

/// Lock-time closes of every retained flavour - tiled, floating,
/// pinned (homeless and homed) and focused - are ordinary closes in
/// a coherent complete proof: the proof passes, adoption clears
/// every reference to the departed lifetime, and surviving
/// float/pin/layout state is preserved.
#[test]
fn retention_proof_closes_tiled_floating_pinned_and_focused() {
    let capabilities = caps(false);

    // Floating member closes beside tiled siblings on one workspace.
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &native_report(
            1,
            "adapter-1",
            "gen-1",
            vec![
                host_fact("win-a", "native-1", 8),
                host_float("win-f", "native-1", 100),
                host_fact("win-b", "native-1", 60),
            ],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );
    assert!(
        engine
            .logical_members_all()
            .contains(&WindowId("win-f".to_owned())),
        "floating boot member not admitted: {:?}",
        engine.logical_members_all()
    );
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let mut proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![
            host_fact("win-a", "native-1", 8),
            host_fact("win-b", "native-1", 60),
        ],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    proof.closed = vec![WindowId("win-f".to_owned())];
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    assert_eq!(
        engine.logical_members_all(),
        vec![WindowId("win-a".to_owned()), WindowId("win-b".to_owned())]
    );
    assert!(
        !reply
            .windows
            .iter()
            .any(|row| row.lifetime == WindowId("win-f".to_owned()))
    );
    assert_eq!(
        engine
            .world
            .workspace
            .core_homing(&WindowId("win-f".to_owned())),
        None
    );

    // Focused tiled sole member closes; focus lands on the survivor.
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &native_report(
            1,
            "adapter-1",
            "gen-1",
            vec![
                host_fact("win-a", "native-1", 8),
                host_fact("win-b", "native-2", 60),
            ],
            &["native-1", "native-2"],
            "native-2",
            "win-b",
        ),
    );
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    assert_eq!(
        engine.logical_members_all(),
        vec![WindowId("win-a".to_owned())]
    );
    assert!(
        reply
            .windows
            .iter()
            .any(|row| row.lifetime == WindowId("win-a".to_owned()))
    );

    // Homeless pinned lifetime departs beside its anchor, listed
    // or absent-only: proof passes and no slot or row survives.
    for listed in [true, false] {
        let mut engine = boot_pinned_beside_anchor(capabilities.clone());
        suspended_engine(&mut engine);
        let grant = resumed(&mut engine, &capabilities, 2);
        let mut proof = native_report(
            1,
            "adapter-2",
            &grant.generation.clone(),
            vec![host_fact("win-b", "native-1", 60)],
            &["native-1", "native-2"],
            "native-1",
            "win-b",
        );
        if listed {
            proof.closed = vec![WindowId("win-a".to_owned())];
        }
        let reply = accepted(&mut engine, &proof);
        assert!(reply.ready, "listed={listed}");
        assert_eq!(engine.retention_phase(), RetentionPhase::Active);
        let dom = crate::session::DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId("ws-1".to_owned()),
        };
        assert!(
            !engine
                .world
                .layout
                .has_minimized_slot(&dom, &WindowId("win-a".to_owned())),
            "listed={listed}: departed pin keeps a restore slot"
        );
        assert!(
            !reply
                .windows
                .iter()
                .any(|row| row.lifetime == WindowId("win-a".to_owned())),
            "listed={listed}: departed pin still publishes a row"
        );
        assert_eq!(
            engine.logical_members_all(),
            vec![WindowId("win-b".to_owned())]
        );
        assert_eq!(
            engine
                .world
                .workspace
                .core_homing(&WindowId("win-a".to_owned())),
            None
        );
    }
}

#[test]
fn retention_proof_minimized_at_lock_absent_clears_slots() {
    // A lifetime already minimized when locked (homed pin and
    // homeless pin alike) that is absent-only in the proof: every
    // existing minimized slot for that exact lifetime must go -
    // proof-verified absence becomes an ordinary close at adoption.
    let capabilities = caps(false);
    let dom = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId("ws-1".to_owned()),
    };
    let win_a = WindowId("win-a".to_owned());

    // Homed: ordinary member pinned and minimized before lock.
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &native_report(
            1,
            "adapter-1",
            "gen-1",
            vec![
                host_fact("win-a", "native-1", 8),
                host_fact("win-b", "native-1", 60),
            ],
            &["native-1", "native-2"],
            "native-1",
            "win-b",
        ),
    );
    let mut pinned_min = host_fact("win-a", "native-1", 8);
    pinned_min.sticky = Some(true);
    pinned_min.minimized = Some(true);
    accepted(
        &mut engine,
        &native_report(
            2,
            "adapter-1",
            "gen-1",
            vec![pinned_min, host_fact("win-b", "native-1", 60)],
            &["native-1", "native-2"],
            "native-1",
            "win-b",
        ),
    );
    assert!(
        engine.world.layout.has_minimized_slot(&dom, &win_a),
        "homed minimized pin boot slot missing"
    );
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-b", "native-1", 60)],
        &["native-1", "native-2"],
        "native-1",
        "win-b",
    );
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    assert!(
        !engine.world.layout.has_minimized_slot(&dom, &win_a),
        "homed minimized pin keeps its slot after absent proof"
    );
    assert!(
        !reply.windows.iter().any(|row| row.lifetime == win_a),
        "homed minimized pin still publishes after absent proof"
    );

    // Homeless: raw pinned lifetime minimized before lock.
    let mut engine = boot_pinned_beside_anchor(capabilities.clone());
    let mut pinned_min = host_fact("win-a", "native-1", 8);
    pinned_min.sticky = Some(true);
    pinned_min.minimized = Some(true);
    accepted(
        &mut engine,
        &native_report(
            2,
            "adapter-1",
            "gen-1",
            vec![pinned_min, host_fact("win-b", "native-1", 60)],
            &["native-1", "native-2"],
            "native-1",
            "win-b",
        ),
    );
    assert!(
        engine.world.layout.has_minimized_slot(&dom, &win_a),
        "homeless minimized pin boot slot missing"
    );
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-b", "native-1", 60)],
        &["native-1", "native-2"],
        "native-1",
        "win-b",
    );
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    assert!(
        !engine.world.layout.has_minimized_slot(&dom, &win_a),
        "homeless minimized pin keeps its slot after absent proof"
    );
    assert!(
        !reply.windows.iter().any(|row| row.lifetime == win_a),
        "homeless minimized pin still publishes after absent proof"
    );
}

#[test]
fn retention_proof_absent_only_close_matches_explicit_close() {
    // A proof-inferred close (retained lifetime absent from the
    // coherent complete proof inventory, not listed in `closed`)
    // must behave exactly like an explicit close row: the staged
    // observation carries it, so every observation.closed-keyed
    // cleanup (intent ingest, learned mins/frames, state bindings)
    // fires, and no stale state or reply intent survives. Twin
    // engines per flavour: absent-only proof vs explicit close.
    #[derive(Debug, PartialEq)]
    struct Snapshot {
        observation_closed: bool,
        members: Vec<WindowId>,
        homing: Option<crate::session::DomainKey>,
        intent_desired: Vec<WindowId>,
        learned_mins: Vec<WindowId>,
        frames: Vec<WindowId>,
        reply_windows: Vec<WindowId>,
        reply_intent: Vec<WindowId>,
        minimized_slot: bool,
    }
    fn run_case(flavour: &str, listed: bool) -> (Snapshot, WindowId) {
        let capabilities = caps(false);
        let departed = if flavour == "floating" {
            WindowId("win-f".to_owned())
        } else {
            WindowId("win-a".to_owned())
        };
        let mut engine = match flavour {
            "floating" => {
                let mut engine = bound_engine(capabilities.clone());
                accepted(
                    &mut engine,
                    &native_report(
                        1,
                        "adapter-1",
                        "gen-1",
                        vec![
                            host_fact("win-a", "native-1", 8),
                            host_float("win-f", "native-1", 100),
                            host_fact("win-b", "native-1", 60),
                        ],
                        &["native-1", "native-2"],
                        "native-1",
                        "win-a",
                    ),
                );
                assert!(
                    engine.logical_members_all().contains(&departed),
                    "floating boot member not admitted"
                );
                engine
            }
            "sticky_homed" | "sticky_homed_minimized" => {
                let mut engine = bound_engine(capabilities.clone());
                accepted(
                    &mut engine,
                    &native_report(
                        1,
                        "adapter-1",
                        "gen-1",
                        vec![
                            host_fact("win-a", "native-1", 8),
                            host_fact("win-b", "native-1", 60),
                        ],
                        &["native-1", "native-2"],
                        "native-1",
                        "win-a",
                    ),
                );
                let mut pin = host_fact("win-a", "native-1", 8);
                pin.sticky = Some(true);
                if flavour == "sticky_homed_minimized" {
                    pin.minimized = Some(true);
                }
                accepted(
                    &mut engine,
                    &native_report(
                        2,
                        "adapter-1",
                        "gen-1",
                        vec![pin, host_fact("win-b", "native-1", 60)],
                        &["native-1", "native-2"],
                        "native-1",
                        "win-b",
                    ),
                );
                assert!(
                    engine.world.workspace.core_homing(&departed).is_some(),
                    "{flavour}: sticky member not homed"
                );
                engine
            }
            "homeless_pin" | "homeless_pin_minimized" => {
                let mut engine = boot_pinned_beside_anchor(capabilities.clone());
                if flavour == "homeless_pin_minimized" {
                    let mut pin = host_fact("win-a", "native-1", 8);
                    pin.sticky = Some(true);
                    pin.minimized = Some(true);
                    accepted(
                        &mut engine,
                        &native_report(
                            2,
                            "adapter-1",
                            "gen-1",
                            vec![pin, host_fact("win-b", "native-1", 60)],
                            &["native-1", "native-2"],
                            "native-1",
                            "win-b",
                        ),
                    );
                }
                assert_eq!(
                    engine.world.workspace.core_homing(&departed),
                    None,
                    "{flavour}: pin unexpectedly homed"
                );
                engine
            }
            other => panic!("unknown flavour {other}"),
        };
        // Seed by-lifetime state the close lanes must clear.
        engine
            .world
            .intent
            .intent_desired
            .insert(departed.clone(), Some(IntentData::new(Some(true), None)));
        engine.world.settlement.learned_mins.insert(
            departed.clone(),
            crate::world_frames::LearnedMin {
                min_w: Some(320),
                min_h: Some(240),
            },
        );
        suspended_engine(&mut engine);
        let grant = resumed(&mut engine, &capabilities, 2);
        let survivors = if flavour == "floating" {
            vec![
                host_fact("win-a", "native-1", 8),
                host_fact("win-b", "native-1", 60),
            ]
        } else {
            vec![host_fact("win-b", "native-1", 60)]
        };
        let survivor_focus = if flavour == "floating" {
            "win-a"
        } else {
            "win-b"
        };
        let mut proof = native_report(
            1,
            "adapter-2",
            &grant.generation.clone(),
            survivors,
            &["native-1", "native-2"],
            "native-1",
            survivor_focus,
        );
        if listed {
            proof.closed = vec![departed.clone()];
        }
        let reply = accepted(&mut engine, &proof);
        assert!(reply.ready, "{flavour} listed={listed}");
        let dom = crate::session::DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId("ws-1".to_owned()),
        };
        let snapshot = Snapshot {
            observation_closed: engine.world.staged.observation.closed.contains(&departed),
            members: engine.logical_members_all(),
            homing: engine.world.workspace.core_homing(&departed),
            intent_desired: engine.world.intent.intent_desired.keys().cloned().collect(),
            learned_mins: engine
                .world
                .settlement
                .learned_mins
                .keys()
                .cloned()
                .collect(),
            frames: engine.world.settlement.frames.keys().cloned().collect(),
            reply_windows: reply
                .windows
                .iter()
                .map(|row| row.lifetime.clone())
                .collect(),
            reply_intent: reply
                .intent_desired
                .iter()
                .map(|row| row.win.clone())
                .collect(),
            minimized_slot: engine.world.layout.has_minimized_slot(&dom, &departed),
        };
        (snapshot, departed)
    }
    for flavour in [
        "floating",
        "sticky_homed",
        "sticky_homed_minimized",
        "homeless_pin",
        "homeless_pin_minimized",
    ] {
        let (absent, departed) = run_case(flavour, false);
        let (explicit, _) = run_case(flavour, true);
        assert!(
            absent.observation_closed,
            "{flavour}: proof-inferred close absent from staged observation"
        );
        assert!(
            !absent.intent_desired.contains(&departed),
            "{flavour}: stale intent_desired survives absent-only proof"
        );
        assert!(
            !absent.learned_mins.contains(&departed),
            "{flavour}: stale learned mins survive absent-only proof"
        );
        assert!(
            !absent.reply_intent.contains(&departed),
            "{flavour}: reply intent survives absent-only proof"
        );
        assert!(
            !absent.reply_windows.contains(&departed),
            "{flavour}: departed lifetime still publishes"
        );
        assert!(
            !absent.members.contains(&departed),
            "{flavour}: departed lifetime still a member"
        );
        assert_eq!(absent.homing, None, "{flavour}: departed home survives");
        assert!(
            !absent.minimized_slot,
            "{flavour}: departed lifetime keeps a minimized slot"
        );
        assert_eq!(
            absent, explicit,
            "{flavour}: absent-only proof close differs from explicit close"
        );
    }
}

#[test]
fn retention_live_homeless_pin_close_clears_slot_and_row() {
    // Ordinary (live) close of a homeless pinned lifetime, listed
    // or simply absent from a complete inventory: no restore slot
    // or published row may survive it.
    let capabilities = caps(false);
    for listed in [true, false] {
        let mut engine = boot_pinned_beside_anchor(capabilities.clone());
        let win_a = WindowId("win-a".to_owned());
        let dom = crate::session::DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId("ws-1".to_owned()),
        };
        let mut close = native_report(
            2,
            "adapter-1",
            "gen-1",
            vec![host_fact("win-b", "native-1", 60)],
            &["native-1", "native-2"],
            "native-1",
            "win-b",
        );
        if listed {
            close.closed = vec![win_a.clone()];
        }
        let reply = accepted(&mut engine, &close);
        assert!(
            !engine.world.layout.has_minimized_slot(&dom, &win_a),
            "listed={listed}: departed pin keeps a restore slot"
        );
        assert!(
            !reply.windows.iter().any(|row| row.lifetime == win_a),
            "listed={listed}: departed pin still publishes a row"
        );
        assert_eq!(
            engine.logical_members_all(),
            vec![WindowId("win-b".to_owned())]
        );
    }
}

#[test]
fn retention_proof_pinned_member_close_clears_home() {
    let capabilities = caps(false);
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &native_report(
            1,
            "adapter-1",
            "gen-1",
            vec![
                host_fact("win-a", "native-1", 8),
                host_fact("win-b", "native-1", 60),
            ],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );
    let mut pin = host_fact("win-a", "native-1", 8);
    pin.sticky = Some(true);
    accepted(
        &mut engine,
        &native_report(
            2,
            "adapter-1",
            "gen-1",
            vec![pin, host_fact("win-b", "native-1", 60)],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-b", "native-1", 60)],
        &["native-1", "native-2"],
        "native-1",
        "win-b",
    );
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    assert_eq!(
        engine
            .world
            .workspace
            .core_homing(&WindowId("win-a".to_owned())),
        None
    );
    assert_eq!(
        engine.logical_members_all(),
        vec![WindowId("win-b".to_owned())]
    );
}

/// Completeness semantics: only a coherent complete inventory
/// licenses reading an absence as departure. An incomplete
/// inventory, an absence contradicted by a live fact, or a held
/// row for the absent lifetime seals fail-closed.
#[test]
fn retention_proof_absent_requires_coherent_complete_inventory() {
    let capabilities = caps(false);

    // Incomplete inventory: absence is ignorance, never a close.
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &native_report(
            1,
            "adapter-1",
            "gen-1",
            vec![
                host_fact("win-a", "native-1", 8),
                host_fact("win-b", "native-2", 60),
            ],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let mut proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    proof.inventory_complete = false;
    proof.closed = vec![WindowId("win-b".to_owned())];
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);

    // Contradictory: the lifetime is both live and closed.
    let mut engine = boot_two_native(capabilities.clone());
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let mut proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    proof.closed = vec![WindowId("win-a".to_owned())];
    // Contradictory live+closed facts never reach the proof gate:
    // the syntax gate refuses snapshot-invalid and the slot stays
    // open for a coherent capture.
    assert_eq!(report_rejected(&mut engine, &proof), "snapshot-invalid");
    assert_eq!(engine.retention_phase(), RetentionPhase::AwaitingProof);

    // Held row for the absent lifetime: unreadable, not departed.
    let mut engine = boot_two_native(capabilities.clone());
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let mut proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![],
        &["native-1", "native-2"],
        "native-1",
        "",
    );
    proof.held_windows = vec![HeldWindowRow {
        window: WindowId("win-a".to_owned()),
        ordinal: 0,
        output: Some(OutputId("out-a".to_owned())),
        has_native_workspace: true,
        diagnostic: None,
        kind: RowDiagnosticKind::InvalidFact,
    }];
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
}

fn primary_only_caps() -> HostCapabilities {
    HostCapabilities {
        native_selector_scope: NativeSelectorScope::PrimaryOnly,
        ..caps(false)
    }
}

fn primary_fact(window: &str, output: &str, native: &str, x: i32) -> WindowFact {
    let mut row = fact(window, output, x);
    row.suppression_available = Some(true);
    row.native_workspace = NativeWorkspaceFact::Value(native.to_owned());
    row
}

fn primary_obs(output: &str, order: &[&str], current: &str) -> NativeObservation {
    // Real wire shape: an empty current rides as `null` with
    // `current_known: false` (the TS encoder's read-gap spelling),
    // never an empty-string current.
    NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: order.iter().map(|id| (*id).to_owned()).collect(),
        current_native: if current.is_empty() {
            None
        } else {
            Some(current.to_owned())
        },
        occupancy: order
            .iter()
            .map(|native| NativeOccupancy {
                native: (*native).to_owned(),
                count: None,
            })
            .collect(),
        current_known: !current.is_empty(),
        detached_current: None,
    }
}

/// Two-output primary-only capture mirroring the GNOME wire shape:
/// out-a is the designated primary with the mutable roster
/// `[native-a1, native-a2]`; out-b is a static secondary whose
/// native row is the occupancy-derived projection of its windows'
/// native spellings (the primary's active-workspace proxy), empty
/// when it holds none.
fn primary_only_report(
    seq: u64,
    adapter: &str,
    generation: &str,
    windows: Vec<WindowFact>,
    a_current: &str,
    b_order: &[&str],
    focused: &str,
) -> WorldReportV4 {
    let mut report = report_full(
        seq,
        seq,
        vec![screen("out-a", 0), screen("out-b", 1920)],
        windows,
        vec![],
        focused,
        None,
        None,
    );
    report.adapter_incarnation = adapter.to_owned();
    report.core_generation = generation.to_owned();
    report.primary_output = Some(OutputId("out-a".to_owned()));
    report.action_foreground = Some(OutputId("out-a".to_owned()));
    report.action_outputs = vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())];
    report.native = vec![
        primary_obs("out-a", &["native-a1", "native-a2"], a_current),
        primary_obs("out-b", b_order, b_order.first().copied().unwrap_or("")),
    ];
    report
}

/// Occupied-static-secondary boot: win-b rides out-b with the
/// primary's current native spelling as its proxy and the
/// unobservable secondary pin (`sticky: null`), exactly as the
/// primary-only adapter reports it; the proof capture re-presents
/// it under a changed proxy.
fn boot_primary_only_occupied(capabilities: HostCapabilities) -> WorldEngine {
    boot_primary_only_occupied_with_intent(capabilities, Vec::new())
}

fn boot_primary_only_occupied_with_intent(
    capabilities: HostCapabilities,
    intent_records: Vec<IntentRecord>,
) -> WorldEngine {
    let mut engine = bound_engine(capabilities);
    let mut secondary = primary_fact("win-b", "out-b", "native-a1", 1928);
    secondary.sticky = None;
    let mut boot = primary_only_report(
        1,
        "adapter-1",
        "gen-1",
        vec![primary_fact("win-a", "out-a", "native-a1", 8), secondary],
        "native-a1",
        &["native-a1"],
        "win-a",
    );
    boot.intent_records = intent_records;
    accepted(&mut engine, &boot);
    engine
}

/// The occupied-secondary proof shape: primary active workspace
/// moved to native-a2 across lock (win-a itself stays homed on
/// native-a1), so out-b's proxy spelling and native row changed,
/// and win-b's pin is unobservable (`sticky: null`).
fn occupied_secondary_proof(generation: &str) -> WorldReportV4 {
    let mut secondary = primary_fact("win-b", "out-b", "native-a2", 1928);
    secondary.sticky = None;
    primary_only_report(
        1,
        "adapter-2",
        generation,
        vec![primary_fact("win-a", "out-a", "native-a1", 8), secondary],
        "native-a2",
        &["native-a2"],
        "win-a",
    )
}

#[test]
fn retention_primary_only_occupied_secondary_proves_by_output_identity() {
    let capabilities = primary_only_caps();
    let mut engine = boot_primary_only_occupied(capabilities.clone());
    assert_eq!(engine.logical_ring("out-b").len(), 1);
    assert!(
        engine
            .logical_members_all()
            .contains(&WindowId("win-b".to_owned()))
    );
    // The granted physical roster is the primary's order only.
    assert_eq!(
        engine.retention_status().native_roster,
        Some(vec!["native-a1".to_owned(), "native-a2".to_owned()])
    );

    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    assert_eq!(
        grant.native_roster,
        vec!["native-a1".to_owned(), "native-a2".to_owned()]
    );

    let proof = occupied_secondary_proof(&grant.generation.clone());
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
    assert_eq!(engine.logical_ring("out-b").len(), 1);
    assert!(
        engine
            .logical_members_all()
            .contains(&WindowId("win-b".to_owned()))
    );
}

#[test]
fn retention_primary_only_empty_secondary_rebinds_by_output_identity() {
    let capabilities = primary_only_caps();
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &primary_only_report(
            1,
            "adapter-1",
            "gen-1",
            vec![primary_fact("win-a", "out-a", "native-a1", 8)],
            "native-a1",
            &[],
            "win-a",
        ),
    );
    assert_eq!(engine.logical_ring("out-b").len(), 1);

    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);

    // The secondary stays empty (native row still `[]`) while the
    // primary's active workspace moved across lock.
    let proof = primary_only_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![primary_fact("win-a", "out-a", "native-a1", 8)],
        "native-a2",
        &[],
        "win-a",
    );
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
    assert_eq!(engine.logical_ring("out-b").len(), 1);
}

#[test]
fn retention_primary_only_secondary_losing_all_members_rebinds_by_output() {
    let capabilities = primary_only_caps();
    for listed in [true, false] {
        let mut engine = boot_primary_only_occupied(capabilities.clone());
        let secondary_ring = engine.logical_ring("out-b");
        suspended_engine(&mut engine);
        let grant = resumed(&mut engine, &capabilities, 2);
        // win-b closed during lock: the static secondary's sole
        // workspace loses its only member, its native row goes
        // empty, and it rebinds by output identity while the
        // primary member and layout survive untouched.
        let mut proof = primary_only_report(
            1,
            "adapter-2",
            &grant.generation.clone(),
            vec![primary_fact("win-a", "out-a", "native-a1", 8)],
            "native-a2",
            &[],
            "win-a",
        );
        if listed {
            proof.closed = vec![WindowId("win-b".to_owned())];
        }
        let reply = accepted(&mut engine, &proof);
        assert!(reply.ready, "listed={listed}");
        assert_eq!(engine.retention_phase(), RetentionPhase::Active);
        assert_eq!(engine.logical_ring("out-b"), secondary_ring);
        assert_eq!(
            engine.logical_members_all(),
            vec![WindowId("win-a".to_owned())]
        );
        assert_eq!(
            engine
                .world
                .workspace
                .core_homing(&WindowId("win-b".to_owned())),
            None
        );
    }
}

/// Boot occupied, suspend, and resume; present the occupied proof
/// shape mutated by `mutate` and expect the sealed-slot refusal.
fn assert_primary_only_proof_seals(mutate: impl FnOnce(&mut WorldReportV4)) {
    let capabilities = primary_only_caps();
    let mut engine = boot_primary_only_occupied(capabilities.clone());
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let mut proof = occupied_secondary_proof(&grant.generation.clone());
    mutate(&mut proof);
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
}

#[test]
fn retention_primary_only_role_and_contradiction_failures_seal() {
    // Primary re-designated to the secondary across lock.
    assert_primary_only_proof_seals(|proof| {
        proof.primary_output = Some(OutputId("out-b".to_owned()));
    });
    // Primary undesignated across two live outputs.
    assert_primary_only_proof_seals(|proof| {
        proof.primary_output = None;
    });
    // `sticky: true` for a member with no retained semantic sticky
    // intent contradicts its retained home on the static secondary.
    assert_primary_only_proof_seals(|proof| {
        proof.windows[1].sticky = Some(true);
    });
    // A multi-workspace native row on the static secondary
    // contradicts the single static shape.
    assert_primary_only_proof_seals(|proof| {
        proof.native[1].native_order = vec!["native-a2".to_owned(), "native-a1".to_owned()];
        proof.native[1].occupancy = vec![
            NativeOccupancy {
                native: "native-a2".to_owned(),
                count: None,
            },
            NativeOccupancy {
                native: "native-a1".to_owned(),
                count: None,
            },
        ];
    });
    // The secondary member read on the primary output (role/output
    // move) is not its retained home.
    assert_primary_only_proof_seals(|proof| {
        let mut moved = primary_fact("win-b", "out-a", "native-a1", 8);
        moved.sticky = None;
        proof.windows[1] = moved;
    });
    // A genuinely unreadable native workspace on the secondary is
    // not proof by output identity: identity is ignored, readability
    // is not.
    assert_primary_only_proof_seals(|proof| {
        proof.windows[1].native_workspace = NativeWorkspaceFact::Null;
    });
    // A secondary member missing from an INCOMPLETE inventory is
    // ignorance, not departure: completeness is what licenses the
    // ordinary-close reading of an absence, so this seals.
    assert_primary_only_proof_seals(|proof| {
        proof.windows.retain(|fact| fact.window.0 != "win-b");
        proof.inventory_complete = false;
    });
}

#[test]
fn retention_primary_only_semantic_sticky_member_admits_true_on_secondary() {
    let capabilities = primary_only_caps();
    let mut engine = boot_primary_only_occupied_with_intent(
        capabilities.clone(),
        vec![IntentRecord {
            win: WindowId("win-b".to_owned()),
            data: encode_intent_data(&IntentData::new(Some(true), Some(false))),
        }],
    );
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let mut proof = occupied_secondary_proof(&grant.generation.clone());
    proof.windows[1].sticky = Some(true);
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
}

#[test]
fn retention_primary_only_latest_unproved_staged_primary_refuses_resume() {
    let capabilities = primary_only_caps();
    let mut engine = boot_primary_only_occupied(capabilities.clone());
    // An accepted incomplete, undesignated capture with bindings and
    // homes unchanged: it never recaptures (the verified snapshot
    // still names the older proved primary), so the suspend-time
    // rebind must refuse on the latest staged authority alone.
    let mut secondary = primary_fact("win-b", "out-b", "native-a1", 1928);
    secondary.sticky = None;
    let mut drift = primary_only_report(
        2,
        "adapter-1",
        "gen-1",
        vec![primary_fact("win-a", "out-a", "native-a1", 8), secondary],
        "native-a1",
        &["native-a1"],
        "win-a",
    );
    drift.primary_output = None;
    drift.inventory_complete = false;
    accepted(&mut engine, &drift);

    suspended_engine(&mut engine);
    assert!(!engine.retention_resume_eligible());
    let refused = engine.resume(&ResumeRequest::from_handshake(
        &handshake("adapter-2", capabilities),
        2,
    ));
    assert_eq!(refused, Err("resume-unavailable"));
    assert_eq!(engine.retention_phase(), RetentionPhase::Suspended);
}

#[test]
fn retention_primary_only_former_primary_ring_refuses_resume() {
    let capabilities = primary_only_caps();
    let mut engine = boot_primary_only_occupied(capabilities.clone());
    // Former-primary shape (D5.2(i)) on the real producer wire: boot
    // made out-a primary with a two-workspace ring; this
    // re-designation makes out-b primary emitting the physical
    // roster while now-static out-a emits only its occupied proxy.
    // The spare is deliberately ineligible (non-default tiling
    // mode), so the demotion collapse does not fire and out-a
    // keeps both logical workspaces: its retained binding to the
    // second native sits outside its proxy order (and the staged
    // primary no longer matches the frozen snapshot), so no usable
    // projection survives suspend: resume refuses fail-closed - a
    // fresh handshake recovers - before any proof.
    engine.world.workspace.tiling.insert(
        crate::session::DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(engine.logical_ring("out-a")[1].clone()),
        },
        TilingMode::Floating,
    );
    let role_change = former_primary_role_change_report("adapter-1", "gen-1", 2);
    accepted(&mut engine, &role_change);
    assert_eq!(engine.logical_ring("out-a").len(), 2);
    assert_eq!(
        engine.retention_status().native_roster,
        Some(vec!["native-a1".to_owned(), "native-a2".to_owned()])
    );
    suspended_engine(&mut engine);
    assert!(!engine.retention_resume_eligible());
    let refused = engine.resume(&ResumeRequest::from_handshake(
        &handshake("adapter-2", capabilities),
        2,
    ));
    assert_eq!(refused, Err("resume-unavailable"));
    assert_eq!(engine.retention_phase(), RetentionPhase::Suspended);
}

#[test]
fn retention_primary_only_former_primary_ring_seals_proof() {
    let capabilities = primary_only_caps();
    let mut engine = boot_primary_only_occupied(capabilities.clone());
    // Synthetic seeded ring: the producer-shaped setup cannot reach
    // `verify_proof` - its capture is rejected (out-a's retained
    // second-workspace binding sits outside its proxy order) and
    // suspend's rebind then refuses - so seed the extra logical row
    // directly to exercise the proof's former-primary ring guard.
    engine
        .world
        .workspace
        .mapping
        .get_mut("out-b")
        .expect("secondary ring")
        .push("logical-b2".to_owned());
    suspended_engine(&mut engine);
    assert!(engine.retention_resume_eligible());
    let grant = resumed(&mut engine, &capabilities, 2);
    let proof = occupied_secondary_proof(&grant.generation.clone());
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
}

/// Role-changed capture for the producer-shaped former-primary
/// refusal: out-b is the designated primary carrying the physical
/// two-row roster; now-static out-a emits only its occupied proxy
/// row and its window's pin is unobservable (`sticky: null`).
fn former_primary_role_change_report(adapter: &str, generation: &str, seq: u64) -> WorldReportV4 {
    let mut former = primary_fact("win-a", "out-a", "native-a1", 8);
    former.sticky = None;
    let mut report = primary_only_report(
        seq,
        adapter,
        generation,
        vec![former, primary_fact("win-b", "out-b", "native-a1", 1928)],
        "native-a1",
        &["native-a1"],
        "win-a",
    );
    report.primary_output = Some(OutputId("out-b".to_owned()));
    report.action_foreground = Some(OutputId("out-b".to_owned()));
    report.native = vec![
        primary_obs("out-a", &["native-a1"], "native-a1"),
        primary_obs("out-b", &["native-a1", "native-a2"], "native-a1"),
    ];
    report
}

#[test]
fn retention_suspend_requires_ready_session() {
    let mut engine = bound_engine(caps(false));
    let refused = engine.suspend(&SuspendRequest {
        adapter: "adapter-1".to_owned(),
        generation: "gen-1".to_owned(),
    });
    assert!(!refused.suspended);
    assert_eq!(refused.kind, Some("lifecycle-unavailable"));
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
}

#[test]
fn retention_inflight_send_home_is_not_optimistic() {
    let capabilities = caps(false);
    let mut engine = boot_two_native(capabilities.clone());
    let ring = engine.logical_ring("out-a");
    let target = WorkspaceId(ring[1].clone());

    let mut send_report = native_report(
        2,
        "adapter-1",
        "gen-1",
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    send_report.command_seq = Some(2);
    send_report.command = Some(WorldCommand::Send {
        window: WindowSubject::Window(WindowId("win-a".to_owned())),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: target.clone(),
        follow: false,
    });
    let (reply, dispositions) = accepted_with_dispositions(&mut engine, &send_report);
    assert!(
        !matches!(
            dispositions[0].disposition,
            CommandDisposition::Refused(_) | CommandDisposition::NotRun
        ),
        "send must execute: {dispositions:?}"
    );
    assert!(
        reply
            .transfers
            .iter()
            .any(|t| t.operation_id.contains("win-a") || t.target_workspace == ring[1]),
        "send transfer published: {:?}",
        reply.transfers
    );
    // The committed member home already names the target (optimistic);
    // retirement must not let that home pass proof unconfirmed.
    let home = engine
        .world
        .workspace
        .core_homing(&WindowId("win-a".to_owned()))
        .expect("homed");
    assert_eq!(home.workspace, target);

    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    // The send never executed before suspension: the fresh fact still
    // reads the source workspace, so the proof must fail closed.
    let proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
}

#[test]
fn retention_pending_selection_visibility_refuses_resume() {
    let capabilities = caps(false);
    let mut engine = boot_two_native(capabilities.clone());
    let ring = engine.logical_ring("out-a");

    let mut select_report = native_report(
        2,
        "adapter-1",
        "gen-1",
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    select_report.command_seq = Some(2);
    select_report.command = Some(WorldCommand::SelectWorkspace {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(ring[1].clone()),
    });
    let (_, dispositions) = accepted_with_dispositions(&mut engine, &select_report);
    assert!(
        !matches!(
            dispositions[0].disposition,
            CommandDisposition::Refused(_) | CommandDisposition::NotRun
        ),
        "select must execute: {dispositions:?}"
    );
    let pending = engine
        .world
        .settlement
        .retained_selection
        .values()
        .any(|sel| {
            sel.view_targets.values().any(|target| target.is_pending())
                || sel
                    .switch_members
                    .iter()
                    .any(|m| !sel.switch_evidence.contains_key(&m.window))
        })
        || engine
            .world
            .settlement
            .retained
            .iter()
            .any(|t| matches!(t.target.kind, crate::world_report::TransferKind::View));
    assert!(pending, "selection flight must be pending pre-suspend");

    suspended_engine(&mut engine);
    // Deep work retired at suspend, not deferred to resume.
    assert!(engine.world.settlement.retained_selection.is_empty());
    assert!(engine.world.settlement.retained.is_empty());
    assert!(!engine.retention_resume_eligible());
    let refused = engine.resume(&ResumeRequest::from_handshake(
        &handshake("adapter-2", capabilities),
        2,
    ));
    assert_eq!(refused, Err("resume-unavailable"));
    assert_eq!(engine.retention_phase(), RetentionPhase::Suspended);
}

fn above_binding(
    engine: &WorldEngine,
    window: &str,
) -> Option<crate::world_state::RetainedStateBinding> {
    engine
        .world
        .settlement
        .retained_states
        .get(&(WindowId(window.to_owned()), StateProperty::Above))
        .cloned()
}

fn above_row(reply: &crate::world_report::WorldReplyV4, window: &str) {
    let row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .and_then(|row| {
            row.state
                .iter()
                .find(|target| target.property == StateProperty::Above)
                .copied()
        });
    assert!(row.is_some(), "above row expected for {window}");
    let _ = row;
}

fn above_settled_engine() -> WorldEngine {
    let mut engine = bound_engine(caps(true));
    let acquire = host_float("win-a", "native-1", 100);
    let reply = accepted(
        &mut engine,
        &native_report(
            1,
            "adapter-1",
            "gen-1",
            vec![acquire],
            &["native-1"],
            "native-1",
            "win-a",
        ),
    );
    let binding = above_binding(&engine, "win-a").expect("acquire minted");
    assert!(binding.target.value);
    assert!(!binding.spent);

    let mut proven = host_float("win-a", "native-1", 100);
    proven.above = Some(true);
    let mut report = native_report(
        2,
        "adapter-1",
        "gen-1",
        vec![proven],
        &["native-1"],
        "native-1",
        "win-a",
    );
    report.state_attempts.push(StateAttempt {
        window: WindowId("win-a".to_owned()),
        property: StateProperty::Above,
        target: true,
        revision: reply.state_revision,
        disposition: FrameSetter::Accepted,
        pre: Some(false),
        post: Some(true),
        attempt_ms: 2,
    });
    accepted(&mut engine, &report);
    let binding = above_binding(&engine, "win-a").expect("binding retained");
    assert_eq!(
        binding.disposition,
        crate::world_report::AttemptOutcome::Applied
    );
    engine
}

#[test]
fn retention_settled_above_policy_survives_and_latches_on_clear() {
    let capabilities = caps(true);
    let mut engine = above_settled_engine();
    suspended_engine(&mut engine);

    // Guarded cut: a failing bounded prepare leaves the suspended
    // session byte-identical (binding, generation, phase).
    let failed = engine.try_resume(
        &ResumeRequest::from_handshake(&handshake("adapter-2", capabilities.clone()), 1),
        |_grant| Err::<(), &'static str>("busy"),
    );
    assert_eq!(failed, Err("busy"));
    assert_eq!(engine.retention_phase(), RetentionPhase::Suspended);
    assert_eq!(engine.retention_status().generation, "gen-1");
    // Deep work retired at suspend: the binding is already gone and only
    // the settled policy inventory remains for the failed prepare to
    // preserve untouched.
    assert!(above_binding(&engine, "win-a").is_none());
    assert!(
        engine
            .world
            .settlement
            .above_policy
            .get(&WindowId("win-a".to_owned()))
            .is_some_and(|policy| policy.owned && !policy.latched)
    );

    let grant = resumed(&mut engine, &capabilities, 1);
    let mut proven = host_float("win-a", "native-1", 100);
    proven.above = Some(true);
    let proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![proven.clone()],
        &["native-1"],
        "native-1",
        "win-a",
    );
    accepted(&mut engine, &proof);
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
    // Settled policy only: no stale target or binding remains...
    assert!(above_binding(&engine, "win-a").is_none());
    let policy = engine
        .world
        .settlement
        .above_policy
        .get(&WindowId("win-a".to_owned()))
        .expect("above policy retained");
    assert!(policy.owned);
    assert!(!policy.latched);

    // ...and ordinary policy lanes resume without any old target: an
    // externally cleared stacking fact on the still-floating owned
    // window latches the policy instead of minting an unasked
    // reacquire. No binding and no Above row publish.
    let mut cleared = host_float("win-a", "native-1", 100);
    cleared.above = Some(false);
    let reply = accepted(
        &mut engine,
        &native_report(
            2,
            "adapter-2",
            &grant.generation.clone(),
            vec![cleared],
            &["native-1"],
            "native-1",
            "win-a",
        ),
    );
    assert!(above_binding(&engine, "win-a").is_none());
    let policy = engine
        .world
        .settlement
        .above_policy
        .get(&WindowId("win-a".to_owned()))
        .expect("latched policy retained");
    assert!(policy.latched);
    assert!(!policy.owned);
    assert!(
        reply
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-a")
            .and_then(|row| row
                .state
                .iter()
                .find(|target| target.property == StateProperty::Above))
            .is_none()
    );
}

#[test]
fn retention_owned_above_policy_mints_fresh_release_on_tile() {
    let capabilities = caps(true);
    let mut engine = above_settled_engine();
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 1);

    // Proof with the window still floating above: ownership survives as
    // policy only — no stale proof target or receipt is resurrected.
    let mut proven = host_float("win-a", "native-1", 100);
    proven.above = Some(true);
    accepted(
        &mut engine,
        &native_report(
            1,
            "adapter-2",
            &grant.generation.clone(),
            vec![proven],
            &["native-1"],
            "native-1",
            "win-a",
        ),
    );
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
    assert!(above_binding(&engine, "win-a").is_none());
    assert!(
        engine
            .world
            .settlement
            .above_policy
            .get(&WindowId("win-a".to_owned()))
            .is_some_and(|policy| policy.owned && !policy.latched)
    );

    // Float->tile through the ordinary lane: the owned policy mints a
    // NEW false cleanup binding (fresh, unattempted, no pending receipt)
    // and is consumed by that mint.
    let mut tiled = host_fact("win-a", "native-1", 100);
    tiled.above = Some(true);
    let reply = accepted(
        &mut engine,
        &native_report(
            2,
            "adapter-2",
            &grant.generation.clone(),
            vec![tiled],
            &["native-1"],
            "native-1",
            "win-a",
        ),
    );
    let binding = above_binding(&engine, "win-a").expect("fresh cleanup binding");
    assert!(!binding.target.value);
    assert!(!binding.spent);
    assert_eq!(
        binding.disposition,
        crate::world_report::AttemptOutcome::Unattempted
    );
    assert!(binding.pending.is_none());
    assert!(
        !engine
            .world
            .settlement
            .above_policy
            .contains_key(&WindowId("win-a".to_owned()))
    );
    above_row(&reply, "win-a");
}

#[test]
fn retention_latched_above_policy_blocks_reacquire_after_proof() {
    let capabilities = caps(true);
    let mut engine = above_settled_engine();

    // External clear latches the proven binding in place.
    let cleared = host_float("win-a", "native-1", 100);
    accepted(
        &mut engine,
        &native_report(
            3,
            "adapter-1",
            "gen-1",
            vec![cleared],
            &["native-1"],
            "native-1",
            "win-a",
        ),
    );
    let binding = above_binding(&engine, "win-a").expect("latched binding");
    assert!(binding.above_meta().expect("above meta").latched);

    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 1);
    let proof_fact = host_float("win-a", "native-1", 100);
    let reply = accepted(
        &mut engine,
        &native_report(
            1,
            "adapter-2",
            &grant.generation.clone(),
            vec![proof_fact],
            &["native-1"],
            "native-1",
            "win-a",
        ),
    );
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
    let policy = engine
        .world
        .settlement
        .above_policy
        .get(&WindowId("win-a".to_owned()))
        .expect("latched policy retained");
    assert!(policy.latched);
    assert!(!policy.owned);
    // No reacquisition write publishes under the retained latch.
    assert!(
        reply
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-a")
            .and_then(|row| row
                .state
                .iter()
                .find(|target| target.property == StateProperty::Above))
            .is_none()
    );
    assert!(above_binding(&engine, "win-a").is_none());
}

#[test]
fn retention_pending_above_acquire_and_release_refuse_resume() {
    let capabilities = caps(true);

    // Pending acquire: minted true, never attempted.
    let mut acquiring = bound_engine(capabilities.clone());
    accepted(
        &mut acquiring,
        &native_report(
            1,
            "adapter-1",
            "gen-1",
            vec![host_float("win-a", "native-1", 100)],
            &["native-1"],
            "native-1",
            "win-a",
        ),
    );
    let binding = above_binding(&acquiring, "win-a").expect("acquire minted");
    assert!(!binding.spent);
    suspended_engine(&mut acquiring);
    let refused = acquiring.resume(&ResumeRequest::from_handshake(
        &handshake("adapter-2", capabilities.clone()),
        1,
    ));
    assert_eq!(refused, Err("resume-unavailable"));
    assert_eq!(acquiring.retention_phase(), RetentionPhase::Suspended);
    // Reset drops the session; a fresh handshake rebinds cleanly.
    assert!(acquiring.reset_session());
    let reply = acquiring.handshake(&handshake("adapter-9", capabilities.clone()));
    assert_eq!(reply.kind, None);

    // Pending release: settled acquire, then the window tiles and the
    // false release mints unattempted.
    let mut releasing = above_settled_engine();
    let mut tiled = host_fact("win-a", "native-1", 100);
    tiled.above = Some(true);
    accepted(
        &mut releasing,
        &native_report(
            3,
            "adapter-1",
            "gen-1",
            vec![tiled],
            &["native-1"],
            "native-1",
            "win-a",
        ),
    );
    let binding = above_binding(&releasing, "win-a").expect("release binding");
    assert!(!binding.target.value);
    assert!(!binding.spent);
    suspended_engine(&mut releasing);
    let refused = releasing.resume(&ResumeRequest::from_handshake(
        &handshake("adapter-2", capabilities),
        1,
    ));
    assert_eq!(refused, Err("resume-unavailable"));
    assert_eq!(releasing.retention_phase(), RetentionPhase::Suspended);
}

#[test]
fn retention_resume_requires_suspended_phase_and_matching_fixed() {
    let capabilities = caps(false);
    let mut engine = boot_two_native(capabilities.clone());

    // Active (never suspended): resume unavailable.
    let refused = engine.resume(&ResumeRequest::from_handshake(
        &handshake("adapter-2", capabilities.clone()),
        2,
    ));
    assert_eq!(refused, Err("resume-unavailable"));

    suspended_engine(&mut engine);
    // Fixed-declaration mismatch (capability flip) refuses.
    let mut flipped = caps(false);
    flipped.warp = true;
    let refused = engine.resume(&ResumeRequest::from_handshake(
        &handshake("adapter-2", flipped),
        2,
    ));
    assert_eq!(refused, Err("resume-unavailable"));
    assert_eq!(engine.retention_phase(), RetentionPhase::Suspended);
    assert_eq!(engine.retention_status().generation, "gen-1");
}

#[test]
fn retention_reordered_equal_count_roster_seals_proof() {
    let capabilities = caps(false);
    let mut engine = boot_two_native(capabilities.clone());
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);

    // Equal count, reordered granted tokens: a positional zip over
    // reminted ids would have accepted this (win-a read at ordinal 0);
    // the exact granted echo must seal instead.
    let proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-a", "native-2", 8)],
        &["native-2", "native-1"],
        "native-2",
        "win-a",
    );
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
}

#[test]
fn retention_without_opt_in_never_captures_or_suspends() {
    let capabilities = caps(false);
    let mut engine = WorldEngine::new("gen-1").expect("generation");
    let reply = engine.handshake(&handshake("adapter-1", capabilities.clone()));
    assert_eq!(reply.kind, None);
    let generation = reply.generation.expect("bound generation");
    let settings_reply = settings(
        &mut engine,
        "adapter-1",
        &generation,
        1,
        "settings-1",
        Vec::new(),
    );
    assert_eq!(settings_reply.status, SettingsStatus::Accepted);
    assert!(!engine.retention_enabled());

    // Ordinary lifetime: reports serve normally but nothing is captured
    // (preserved normal-report cost) and suspend refuses.
    accepted(
        &mut engine,
        &native_report(
            1,
            "adapter-1",
            "gen-1",
            vec![host_fact("win-a", "native-1", 8)],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );
    assert_eq!(engine.retention_status().native_roster, None);
    let refused = engine.suspend(&SuspendRequest {
        adapter: "adapter-1".to_owned(),
        generation: "gen-1".to_owned(),
    });
    assert!(!refused.suspended);
    assert_eq!(refused.kind, Some("lifecycle-unavailable"));

    // Opting in starts capture from subsequent adopted reports.
    engine.enable_retention();
    accepted(
        &mut engine,
        &native_report(
            2,
            "adapter-1",
            "gen-1",
            vec![host_fact("win-a", "native-1", 8)],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );
    assert_eq!(
        engine.retention_status().native_roster,
        Some(vec!["native-1".to_owned(), "native-2".to_owned()])
    );
    suspended_engine(&mut engine);
}

#[test]
fn retention_pending_sticky_followup_retires_at_suspend_and_refuses_resume() {
    let capabilities = caps(false);
    let mut engine = boot_two_native(capabilities.clone());

    let mut command_report = native_report(
        2,
        "adapter-1",
        "gen-1",
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    command_report.command_seq = Some(2);
    command_report.command = Some(WorldCommand::SetSticky {
        window: WindowSubject::Window(WindowId("win-a".to_owned())),
        value: true,
    });
    let (_, dispositions) = accepted_with_dispositions(&mut engine, &command_report);
    assert!(
        !matches!(
            dispositions[0].disposition,
            CommandDisposition::Refused(_) | CommandDisposition::NotRun
        ),
        "sticky-on must execute: {dispositions:?}"
    );
    let key = (WindowId("win-a".to_owned()), StateProperty::Sticky);
    let binding = engine
        .world
        .settlement
        .retained_states
        .get(&key)
        .expect("sticky binding minted");
    assert!(
        !binding.sticky_meta().expect("sticky meta").followup_done,
        "follow-up must be unfinished pre-suspend"
    );
    assert!(!binding.spent);

    // The authenticated hint retires the unfinished flight immediately;
    // resume then refuses fail-closed on the frozen ineligibility.
    suspended_engine(&mut engine);
    assert!(!engine.world.settlement.retained_states.contains_key(&key));
    assert!(!engine.retention_resume_eligible());
    let refused = engine.resume(&ResumeRequest::from_handshake(
        &handshake("adapter-2", capabilities),
        2,
    ));
    assert_eq!(refused, Err("resume-unavailable"));
    assert_eq!(engine.retention_phase(), RetentionPhase::Suspended);
}

#[test]
fn retention_pending_paired_maximize_retires_at_suspend_and_refuses_resume() {
    let capabilities = caps(false);
    let mut engine = bound_engine(capabilities.clone());
    let mut fs_fact = host_fact("win-a", "native-1", 8);
    fs_fact.fullscreen = Some(true);
    fs_fact.fullscreen_exitable = Some(true);
    accepted(
        &mut engine,
        &native_report(
            1,
            "adapter-1",
            "gen-1",
            vec![fs_fact.clone()],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );

    // Maximizing a fullscreen window mints the paired legs (clear
    // fullscreen + maximize entry) under one command identity.
    let mut command_report = native_report(
        2,
        "adapter-1",
        "gen-1",
        vec![fs_fact],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    command_report.command_seq = Some(2);
    command_report.command = Some(WorldCommand::ToggleMaximize {
        window: WindowSubject::Window(WindowId("win-a".to_owned())),
    });
    let (_, dispositions) = accepted_with_dispositions(&mut engine, &command_report);
    assert!(
        !matches!(
            dispositions[0].disposition,
            CommandDisposition::Refused(_) | CommandDisposition::NotRun
        ),
        "maximize must execute: {dispositions:?}"
    );
    let maximize_key = (WindowId("win-a".to_owned()), StateProperty::Maximized);
    let fullscreen_key = (WindowId("win-a".to_owned()), StateProperty::Fullscreen);
    assert!(
        engine
            .world
            .settlement
            .retained_states
            .contains_key(&maximize_key),
        "maximize leg minted: {:?}",
        engine
            .world
            .settlement
            .retained_states
            .keys()
            .collect::<Vec<_>>()
    );

    suspended_engine(&mut engine);
    assert!(engine.world.settlement.retained_states.is_empty());
    assert!(!engine.retention_resume_eligible());
    let refused = engine.resume(&ResumeRequest::from_handshake(
        &handshake("adapter-2", capabilities),
        2,
    ));
    assert_eq!(refused, Err("resume-unavailable"));
    assert_eq!(engine.retention_phase(), RetentionPhase::Suspended);
    let _ = fullscreen_key;
}

#[test]
fn retention_resume_requires_fresh_adapter_canonical_request_and_frozen_floor() {
    let capabilities = caps(false);
    let mut engine = boot_two_native(capabilities.clone());
    suspended_engine(&mut engine);

    // Suspended-phase settings refuse at the direct boundary (`None`,
    // like unbound) and cannot advance the resume grant floor.
    let suspended_settings = engine.handle_settings(&SettingsRequest {
        adapter: "adapter-1".to_owned(),
        generation: "gen-1".to_owned(),
        request: "settings-suspended".to_owned(),
        revision: 2,
        values: Vec::new(),
    });
    assert!(suspended_settings.is_none());
    assert_eq!(engine.retention_status().settings_rev, Some(1));

    // The suspended adapter lifetime itself refuses, without mutation.
    let same_adapter =
        ResumeRequest::from_handshake(&handshake("adapter-1", capabilities.clone()), 2);
    assert_eq!(engine.resume(&same_adapter), Err("resume-unavailable"));
    assert_eq!(engine.retention_phase(), RetentionPhase::Suspended);
    assert_eq!(engine.retention_status().generation, "gen-1");

    // A non-canonical resume correlation refuses identically.
    let mut bad_request =
        ResumeRequest::from_handshake(&handshake("adapter-2", capabilities.clone()), 2);
    bad_request.request = "bad request".to_owned();
    assert_eq!(engine.resume(&bad_request), Err("resume-unavailable"));
    assert_eq!(engine.retention_phase(), RetentionPhase::Suspended);
    assert_eq!(engine.retention_status().generation, "gen-1");

    // The valid grant still floors at the pre-suspend accepted revision.
    let grant = engine
        .resume(&ResumeRequest::from_handshake(
            &handshake("adapter-2", capabilities),
            2,
        ))
        .expect("resume granted");
    assert_eq!(grant.settings_rev, 1);
    assert_eq!(grant.adapter, "adapter-2");
}

#[test]
fn retention_proof_rejects_old_warp_focus_and_intent_delivery() {
    let capabilities = caps(false);

    // Old spent warp: seals the slot, never consumes a retired warp.
    let mut warped = boot_two_native(capabilities.clone());
    suspended_engine(&mut warped);
    let grant = resumed(&mut warped, &capabilities, 2);
    let mut warp_proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    warp_proof.warp_spent = Some("warp-old-1".to_owned());
    assert_eq!(
        report_rejected(&mut warped, &warp_proof),
        "resume-proof-failed"
    );
    assert_eq!(warped.retention_phase(), RetentionPhase::ProofSealed);
    // Sealed-phase settings refuse at the direct boundary as well.
    assert!(
        warped
            .handle_settings(&SettingsRequest {
                adapter: "adapter-2".to_owned(),
                generation: grant.generation.clone(),
                request: "settings-sealed".to_owned(),
                revision: 99,
                values: Vec::new(),
            })
            .is_none()
    );

    // Old focus interval: seals instead of adjudicating close-focus.
    let mut focused = boot_two_native(capabilities.clone());
    suspended_engine(&mut focused);
    let grant = resumed(&mut focused, &capabilities, 2);
    let mut focus_proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    focus_proof.focus_changes = Some(crate::world_report::FocusChanges {
        after: Some(1),
        events: Some(vec![crate::world_report::FocusChange::Foreground {
            win: Some(WindowId("win-a".to_owned())),
        }]),
    });
    assert_eq!(
        report_rejected(&mut focused, &focus_proof),
        "resume-proof-failed"
    );
    assert_eq!(focused.retention_phase(), RetentionPhase::ProofSealed);

    // Old intent delivery: seals instead of ingesting into the model.
    let mut intended = boot_two_native(capabilities.clone());
    suspended_engine(&mut intended);
    let grant = resumed(&mut intended, &capabilities, 2);
    let mut intent_proof = native_report(
        1,
        "adapter-2",
        &grant.generation.clone(),
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    intent_proof.intent_records = vec![crate::world_report::IntentRecord {
        win: WindowId("win-a".to_owned()),
        data: String::new(),
    }];
    assert_eq!(
        report_rejected(&mut intended, &intent_proof),
        "resume-proof-failed"
    );
    assert_eq!(intended.retention_phase(), RetentionPhase::ProofSealed);
}

#[test]
fn retention_partial_report_drift_rebinds_stateful_empty_and_seals() {
    let capabilities = caps(false);
    let mut engine = boot_two_native(capabilities.clone());
    let ring = engine.logical_ring("out-a");

    // A partial (incomplete-inventory) admitted report selects the
    // previously pristine empty. It never recaptures the verified
    // snapshot, so the frozen projection still calls that workspace
    // pristine — suspend must rebind provenance to the actual
    // pre-suspend model (view/history moved to the empty).
    let mut partial = native_report(
        2,
        "adapter-1",
        "gen-1",
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-2",
        "win-a",
    );
    partial.inventory_complete = false;
    partial.command_seq = Some(2);
    partial.command = Some(WorldCommand::SelectWorkspace {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(ring[1].clone()),
    });
    let (_, dispositions) = accepted_with_dispositions(&mut engine, &partial);
    assert!(
        !matches!(
            dispositions[0].disposition,
            CommandDisposition::Refused(_) | CommandDisposition::NotRun
        ),
        "select must execute: {dispositions:?}"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&ring[1]),
        "view drifted to the formerly pristine empty"
    );
    // View drift alone marks the empty stateful at rebind time: the
    // stale projection still calls it pristine (capture-time view was
    // ring[0]), so only suspend-time rebinding sees the truth.
    suspended_engine(&mut engine);
    // The rebind must observe the drifted provenance AND the pending
    // selection flight: resume refuses fail-closed (no ordinal rebind
    // of a now-stateful empty through the stale pristine flag).
    assert!(!engine.retention_resume_eligible());
    let refused = engine.resume(&ResumeRequest::from_handshake(
        &handshake("adapter-2", capabilities),
        2,
    ));
    assert_eq!(refused, Err("resume-unavailable"));
    assert_eq!(engine.retention_phase(), RetentionPhase::Suspended);
}

#[test]
fn retention_ready_without_roster_suspends_retires_and_cannot_grant() {
    let capabilities = caps(false);
    let mut engine = bound_engine(capabilities.clone());

    // Ready-latching usable report with no native order rows: no
    // verified projection can form, but readiness latches.
    let mut report = native_report(
        1,
        "adapter-1",
        "gen-1",
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    report.native.clear();
    accepted(&mut engine, &report);
    assert!(engine.retention_status().ready_latched);
    assert_eq!(engine.retention_status().native_roster, None);

    // Readiness (not a verified roster) gates suspend: the hint still
    // retires the session into Suspended, resume-ineligible.
    suspended_engine(&mut engine);
    assert!(!engine.retention_resume_eligible());
    assert!(engine.replay.is_none());
    let refused = engine.resume(&ResumeRequest::from_handshake(
        &handshake("adapter-2", capabilities),
        2,
    ));
    assert_eq!(refused, Err("resume-unavailable"));
    assert_eq!(engine.retention_phase(), RetentionPhase::Suspended);
}

#[test]
fn retention_unresolvable_projection_still_suspends_retires_and_refuses_resume() {
    let capabilities = caps(false);
    let mut engine = boot_two_native(capabilities.clone());

    // Drift the live binding off the verified order (simulating an
    // admitted sequence the frozen projection can no longer resolve):
    // the rebind at suspend must fail closed on RESUME eligibility,
    // not refuse the authenticated hint itself.
    let logical = engine.logical_ring("out-a")[0].clone();
    engine
        .world
        .settlement
        .native_map
        .insert(("out-a".to_owned(), "native-ghost".to_owned()), logical);
    assert_eq!(engine.retention_status().settings_rev, Some(1));

    suspended_engine(&mut engine);
    assert_eq!(engine.retention_phase(), RetentionPhase::Suspended);
    assert!(!engine.retention_resume_eligible());
    assert!(engine.replay.is_none());
    assert!(engine.world.settlement.retained.is_empty());
    // Settings floor frozen: suspended settings refuse and cannot move it.
    assert!(
        engine
            .handle_settings(&SettingsRequest {
                adapter: "adapter-1".to_owned(),
                generation: "gen-1".to_owned(),
                request: "settings-drift".to_owned(),
                revision: 2,
                values: Vec::new(),
            })
            .is_none()
    );
    assert_eq!(engine.retention_status().settings_rev, Some(1));

    let refused = engine.resume(&ResumeRequest::from_handshake(
        &handshake("adapter-2", capabilities),
        2,
    ));
    assert_eq!(refused, Err("resume-unavailable"));
    assert_eq!(engine.retention_phase(), RetentionPhase::Suspended);
    assert_eq!(engine.retention_status().generation, "gen-1");
}

/// Proof helper shared by the stateful-empty regressions: suspend,
/// resume under a fresh adapter, then present `proof` and expect the
/// ordinal rebind to pass (a visited/selected/history-bearing empty
/// needs no live anchor).
fn assert_proof_passes(
    engine: &mut WorldEngine,
    capabilities: &HostCapabilities,
    proof: &WorldReportV4,
) {
    suspended_engine(engine);
    let grant = resumed(engine, capabilities, 2);
    let mut proof = proof.clone();
    proof.core_generation = grant.generation.clone();
    let reply = accepted(engine, &proof);
    assert!(reply.ready);
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
}

#[test]
fn retention_no_anchor_equal_count_prune_add_rebinds_by_ordinal() {
    // Never-occupied stateful empty: ws-2 was the selected view at
    // capture (visited, history-bearing) and holds no member. An
    // equal-count prune+add of its native object during lock is
    // indistinguishable at the wire-token level and needs no
    // departure to pass: ordinal rebind carries it, while the later
    // occupied workspace still proves at its own ordinal.
    let mut capabilities = caps(false);
    capabilities.native_selector_scope = NativeSelectorScope::PrimaryOnly;
    let mut engine = boot_two_native(capabilities.clone());
    let ring = engine.logical_ring("out-a");
    assert_eq!(ring.len(), 2);
    // Visit the never-occupied empty and return (executing selects,
    // then a confirming echo settling the flights): the empty is
    // history-bearing and unanchored at capture.
    for (seq, target) in [(2_u64, ring[1].clone()), (3_u64, ring[0].clone())] {
        let mut report = native_report(
            seq,
            "adapter-1",
            "gen-1",
            vec![host_fact("win-a", "native-1", 8)],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        );
        report.command_seq = Some(seq);
        report.command = Some(WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(target),
        });
        let (_, dispositions) = accepted_with_dispositions(&mut engine, &report);
        assert!(
            !matches!(
                dispositions[0].disposition,
                CommandDisposition::Refused(_) | CommandDisposition::NotRun
            ),
            "select must execute: {dispositions:?}"
        );
    }
    accepted(
        &mut engine,
        &native_report(
            4,
            "adapter-1",
            "gen-1",
            vec![host_fact("win-a", "native-1", 8)],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );
    assert!(engine.world.settlement.retained.is_empty());
    assert_eq!(engine.world.workspace.views.get("out-a"), Some(&ring[0]));
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    // Equal-count prune+add of the empty's native object during
    // lock: same roster tokens, no departure, and the occupied
    // workspace proves at its own ordinal.
    let proof = proof_report(&grant.generation.clone());
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
    assert_eq!(
        engine.logical_members_all(),
        vec![WindowId("win-a".to_owned())]
    );
}

fn proof_report(generation: &str) -> WorldReportV4 {
    native_report(
        1,
        "adapter-2",
        generation,
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    )
}

#[test]
fn retention_logical_history_empty_rebinds_by_ordinal() {
    // A primary-only selector keeps the per-output mode (an
    // all-outputs selector forces shared mode at settings time, whose
    // select path rotates only the shared logical pair) while the
    // single output still captures a retention snapshot.
    let mut capabilities = caps(false);
    capabilities.native_selector_scope = NativeSelectorScope::PrimaryOnly;
    let mut engine = boot_two_native(capabilities.clone());
    let ring = engine.logical_ring("out-a");
    assert_eq!(ring.len(), 2);
    // Logical-only provenance: an executed select away from the empty
    // rotated the per-output logical pair to name it, while no observed
    // pair does (the production recording entry point for that rotation).
    let mut select_report = native_report(
        2,
        "adapter-1",
        "gen-1",
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    select_report.command_seq = Some(2);
    select_report.command = Some(WorldCommand::SelectWorkspace {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(ring[1].clone()),
    });
    let (_, dispositions) = accepted_with_dispositions(&mut engine, &select_report);
    assert!(
        !matches!(
            dispositions[0].disposition,
            CommandDisposition::Refused(_) | CommandDisposition::NotRun
        ),
        "select to the empty must execute: {dispositions:?}"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&ring[1]),
        "logical view entered the empty"
    );
    let mut back_report = native_report(
        3,
        "adapter-1",
        "gen-1",
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    back_report.command_seq = Some(3);
    back_report.command = Some(WorldCommand::SelectWorkspace {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(ring[0].clone()),
    });
    let (_, dispositions) = accepted_with_dispositions(&mut engine, &back_report);
    assert!(
        !matches!(
            dispositions[0].disposition,
            CommandDisposition::Refused(_) | CommandDisposition::NotRun
        ),
        "select back must execute: {dispositions:?}"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&ring[0]),
        "logical view returned to the first workspace"
    );
    accepted(
        &mut engine,
        &native_report(
            4,
            "adapter-1",
            "gen-1",
            vec![host_fact("win-a", "native-1", 8)],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );
    // The confirming echo settles the back-select flight, so suspend
    // sees no pending view transfer over the logical rotation.
    assert!(
        engine.world.settlement.retained.is_empty(),
        "back-select flight settled by the confirming echo"
    );
    assert_eq!(
        engine
            .world
            .workspace
            .history
            .logical_previous("out-a")
            .as_deref(),
        Some(ring[1].as_str())
    );
    assert_ne!(
        engine.world.workspace.history.previous("out-a").as_deref(),
        Some(ring[1].as_str())
    );
    assert_ne!(
        engine.world.workspace.history.baseline("out-a").as_deref(),
        Some(ring[1].as_str())
    );

    assert_proof_passes(&mut engine, &capabilities, &proof_report("gen-1"));
}

#[test]
fn retention_shared_observed_history_empty_rebinds_by_ordinal() {
    let capabilities = caps(false);
    let mut engine = bound_engine_with_settings(
        capabilities.clone(),
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("shared".to_owned()),
        )],
    );
    accepted(
        &mut engine,
        &native_report(
            1,
            "adapter-1",
            "gen-1",
            vec![host_fact("win-a", "native-1", 8)],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );
    let ring = engine.logical_ring("out-a");
    assert_eq!(ring.len(), 2);
    // The shared observed pair alone names the empty: departing it was
    // proved observed, then the view returned to the first workspace.
    // A redundant select to the first workspace mints a view flight
    // that shields idle adoption, and an unknown-current report drops
    // the last-view baseline so settlement holds that flight instead
    // of adopting the observed departure: the two observed reports
    // below rotate only the shared observed pair in convergence, out
    // to the empty and back, with no logical rotation.
    let mut select_report = native_report(
        2,
        "adapter-1",
        "gen-1",
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    select_report.command_seq = Some(2);
    select_report.command = Some(WorldCommand::SelectWorkspace {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(ring[0].clone()),
    });
    let (_, dispositions) = accepted_with_dispositions(&mut engine, &select_report);
    assert!(
        !matches!(
            dispositions[0].disposition,
            CommandDisposition::Refused(_) | CommandDisposition::NotRun
        ),
        "redundant select must execute: {dispositions:?}"
    );
    assert!(
        engine.world.settlement.retained.iter().any(|transfer| {
            matches!(transfer.target.kind, TransferKind::View)
                && transfer.target.target_workspace == ring[0]
        }),
        "redundant select mints the shielding view flight"
    );
    let mut unknown_report = native_report(
        3,
        "adapter-1",
        "gen-1",
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    unknown_report.native[0].current_native = None;
    unknown_report.native[0].current_known = false;
    accepted(&mut engine, &unknown_report);
    assert!(
        engine.world.settlement.last_views.is_empty(),
        "unknown current drops the last-view baseline"
    );
    accepted(
        &mut engine,
        &native_report(
            4,
            "adapter-1",
            "gen-1",
            vec![host_fact("win-a", "native-1", 8)],
            &["native-1", "native-2"],
            "native-2",
            "win-a",
        ),
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&ring[0]),
        "shielded flight holds the retained view at the first workspace"
    );
    assert_eq!(
        engine.world.workspace.history.shared_previous().as_deref(),
        Some(ring[0].as_str()),
        "observed departure recorded the first workspace as previous"
    );
    accepted(
        &mut engine,
        &native_report(
            5,
            "adapter-1",
            "gen-1",
            vec![host_fact("win-a", "native-1", 8)],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );
    assert!(
        engine.world.settlement.retained.is_empty(),
        "returning echo confirms the shielding flight"
    );
    assert_eq!(
        engine.world.workspace.history.shared_previous().as_deref(),
        Some(ring[1].as_str()),
        "shared observed previous names the empty"
    );
    assert_ne!(
        engine.world.workspace.history.previous("out-a").as_deref(),
        Some(ring[1].as_str())
    );
    assert_ne!(
        engine.world.workspace.history.baseline("out-a").as_deref(),
        Some(ring[1].as_str())
    );
    assert_ne!(
        engine
            .world
            .workspace
            .history
            .logical_previous("out-a")
            .as_deref(),
        Some(ring[1].as_str())
    );
    assert_ne!(
        engine
            .world
            .workspace
            .history
            .shared_logical_previous()
            .as_deref(),
        Some(ring[1].as_str())
    );

    assert_proof_passes(&mut engine, &capabilities, &proof_report("gen-1"));
}

fn floating_default_engine(capabilities: HostCapabilities) -> (WorldEngine, Vec<String>) {
    let mut engine = bound_engine_with_settings(
        capabilities,
        vec![("defaultTiled".to_owned(), RawSettingValue::Bool(false))],
    );
    accepted(
        &mut engine,
        &native_report(
            1,
            "adapter-1",
            "gen-1",
            vec![host_fact("win-a", "native-1", 8)],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );
    let ring = engine.logical_ring("out-a");
    assert_eq!(ring.len(), 2);
    (engine, ring)
}

fn tiling_of(engine: &WorldEngine, workspace: &str) -> Option<TilingMode> {
    engine
        .world
        .workspace
        .tiling
        .get(&crate::session::DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(workspace.to_owned()),
        })
        .copied()
}

#[test]
fn retention_default_floating_empty_rebinds_by_ordinal() {
    let capabilities = caps(false);
    let (mut engine, ring) = floating_default_engine(capabilities.clone());
    assert_eq!(
        tiling_of(&engine, &ring[1]),
        Some(TilingMode::Floating),
        "configured default seeds the empty floating"
    );

    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let proof = proof_report(&grant.generation.clone());
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready, "default-floating pristine empty passes proof");
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
}

#[test]
fn retention_toggled_tiled_empty_rebinds_by_ordinal_under_floating_default() {
    let capabilities = caps(false);
    let (mut engine, ring) = floating_default_engine(capabilities.clone());
    assert_eq!(
        tiling_of(&engine, &ring[1]),
        Some(TilingMode::Floating),
        "configured default seeds the empty floating"
    );
    // A per-workspace toggle away from the configured default is
    // write-affecting provenance even though the workspace is empty.
    let mut toggle_report = native_report(
        2,
        "adapter-1",
        "gen-1",
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    toggle_report.command_seq = Some(2);
    toggle_report.command = Some(WorldCommand::ToggleWorkspaceTiling {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(ring[1].clone()),
    });
    let (_, dispositions) = accepted_with_dispositions(&mut engine, &toggle_report);
    assert!(
        !matches!(
            dispositions[0].disposition,
            CommandDisposition::Refused(_) | CommandDisposition::NotRun
        ),
        "tiling toggle must execute: {dispositions:?}"
    );
    assert_eq!(
        tiling_of(&engine, &ring[1]),
        Some(TilingMode::Tiled),
        "empty toggled tiled under the floating default"
    );

    assert_proof_passes(&mut engine, &capabilities, &proof_report("gen-1"));
}

#[test]
fn retention_floating_follow_send_refuses_resume() {
    let capabilities = caps(false);
    let mut engine = boot_two_native(capabilities.clone());
    let ring = engine.logical_ring("out-a");

    // Toggle the destination workspace floating first: a follow-send
    // into a floating scope mints only the Window follow flight, with
    // no retained-selection binding (the eligible-gated part is skipped
    // for floating boundary transfers).
    let mut toggle_report = native_report(
        2,
        "adapter-1",
        "gen-1",
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    toggle_report.command_seq = Some(2);
    toggle_report.command = Some(WorldCommand::ToggleWorkspaceTiling {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(ring[1].clone()),
    });
    let (_, dispositions) = accepted_with_dispositions(&mut engine, &toggle_report);
    assert!(
        !matches!(
            dispositions[0].disposition,
            CommandDisposition::Refused(_) | CommandDisposition::NotRun
        ),
        "tiling toggle must execute: {dispositions:?}"
    );
    assert_eq!(
        tiling_of(&engine, &ring[1]),
        Some(TilingMode::Floating),
        "destination toggled floating pre-send"
    );

    let mut send_report = native_report(
        3,
        "adapter-1",
        "gen-1",
        vec![host_fact("win-a", "native-1", 8)],
        &["native-1", "native-2"],
        "native-1",
        "win-a",
    );
    send_report.command_seq = Some(3);
    send_report.command = Some(WorldCommand::Send {
        window: WindowSubject::Window(WindowId("win-a".to_owned())),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: WorkspaceId(ring[1].clone()),
        follow: true,
    });
    let (_, dispositions) = accepted_with_dispositions(&mut engine, &send_report);
    assert!(
        !matches!(
            dispositions[0].disposition,
            CommandDisposition::Refused(_) | CommandDisposition::NotRun
        ),
        "floating follow send must execute: {dispositions:?}"
    );
    let settlement = &engine.world.settlement;
    assert!(
        settlement.retained.iter().any(|transfer| {
            transfer.target.follow
                && matches!(transfer.target.kind, TransferKind::Window(_))
                && transfer.target.target_workspace == ring[1]
        }),
        "pending floating follow Window flight must be retained pre-suspend"
    );
    assert!(
        settlement.retained_selection.is_empty(),
        "floating follow binds no retained selection"
    );

    suspended_engine(&mut engine);
    assert!(
        !engine.retention_resume_eligible(),
        "unbound follow flight must refuse retained resume at suspend"
    );
    let refused = engine.resume(&ResumeRequest::from_handshake(
        &handshake("adapter-2", capabilities),
        2,
    ));
    assert_eq!(refused, Err("resume-unavailable"));
    assert_eq!(engine.retention_phase(), RetentionPhase::Suspended);
}

#[test]
fn retention_retire_clears_last_views() {
    let capabilities = caps(false);
    let mut engine = boot_two_native(capabilities.clone());
    assert!(
        !engine.world.settlement.last_views.is_empty(),
        "boot retains a pre-lock last-view baseline"
    );

    suspended_engine(&mut engine);
    assert!(
        engine.world.settlement.last_views.is_empty(),
        "suspend retirement clears pre-lock last views"
    );
}
#[test]
fn retention_retire_clears_skipped_close_fallback() {
    let mut engine = boot_two_native(caps(false));
    engine.world.focus.skipped_close_fallback = Some(WindowId("win-a".to_owned()));

    suspended_engine(&mut engine);
    assert_eq!(
        engine.world.focus.skipped_close_fallback, None,
        "suspend retirement clears the skipped close fallback"
    );
}

// --- Locked dock/undock changed-roster proof (GN5 display-change) ---

fn flex_report(
    seq: u64,
    binding: (&str, &str),
    screens: &[&str],
    windows: Vec<WindowFact>,
    natives: Vec<(&str, Vec<&str>, &str)>,
    primary: Option<&str>,
    focused: &str,
) -> WorldReportV4 {
    let mut report = report_full(
        seq,
        seq,
        screens
            .iter()
            .enumerate()
            .map(|(index, out)| screen(out, (index * 1920) as i32))
            .collect(),
        windows,
        vec![],
        focused,
        None,
        None,
    );
    report.adapter_incarnation = binding.0.to_owned();
    report.core_generation = binding.1.to_owned();
    report.primary_output = primary.map(|out| OutputId(out.to_owned()));
    report.action_foreground = primary.map(|out| OutputId(out.to_owned()));
    report.action_outputs = screens
        .iter()
        .map(|out| OutputId((*out).to_owned()))
        .collect();
    report.native = natives
        .into_iter()
        .map(|(out, order, current)| primary_obs(out, &order, current))
        .collect();
    report
}

fn po_fact(window: &str, output: &str, native: &str, x: i32, sticky: Option<bool>) -> WindowFact {
    let mut row = primary_fact(window, output, native, x);
    row.sticky = sticky;
    row
}

/// Minimal exact singleton setup for demotion fixtures: the
/// production boot always appends an unbound trailing spare to the
/// old primary's ring, which a locked added-primary dock now
/// refuses; pop it so the retained ring is exactly the one bound
/// workspace.
fn pop_unbound_trailing_spare(engine: &mut WorldEngine, output: &str) {
    let ring = engine
        .world
        .workspace
        .mapping
        .get_mut(output)
        .expect("output ring");
    let popped = ring.pop().expect("unbound trailing spare");
    assert_eq!(
        ring.len(),
        1,
        "singleton ring after popping {output} spare {popped}"
    );
}

/// Primary-only boot: out-a primary `[native-a1, native-a2]` holding
/// win-a (a1), win-a2 (a2) and pinned win-p; out-b static with win-b
/// (masked pin). Physical roster count 2.
fn boot_po_undock_primary() -> WorldEngine {
    let capabilities = primary_only_caps();
    let mut engine = bound_engine(capabilities);
    let mut pinned = po_fact("win-p", "out-a", "native-a1", 48, Some(true));
    pinned.sticky = Some(true);
    let boot = flex_report(
        1,
        ("adapter-1", "gen-1"),
        &["out-a", "out-b"],
        vec![
            po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
            po_fact("win-a2", "out-a", "native-a2", 24, Some(false)),
            pinned,
            po_fact("win-b", "out-b", "native-a1", 1928, None),
        ],
        vec![
            ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
            ("out-b", vec!["native-a1"], "native-a1"),
        ],
        Some("out-a"),
        "win-a",
    );
    accepted(&mut engine, &boot);
    engine
}

/// Sole-survivor undock proof: out-a removed, static secondary out-b
/// is the only display and the new primary carrying the physical
/// roster verbatim. Displaced windows report retained native tokens
/// and pins; the promoted masked member now reports a readable pin.
fn undock_primary_sole_proof(generation: &str) -> WorldReportV4 {
    flex_report(
        1,
        ("adapter-2", generation),
        &["out-b"],
        vec![
            po_fact("win-a", "out-b", "native-a1", 8, Some(false)),
            po_fact("win-a2", "out-b", "native-a2", 24, Some(false)),
            po_fact("win-p", "out-b", "native-a2", 40, Some(true)),
            po_fact("win-b", "out-b", "native-a1", 1928, Some(false)),
        ],
        vec![("out-b", vec!["native-a1", "native-a2"], "native-a1")],
        Some("out-b"),
        "win-a",
    )
}

/// Boot, suspend, resume (physical count 2), then present `proof`
/// built from the grant generation and expect a sealed refusal.
fn assert_po_proof_seals(
    mut engine: WorldEngine,
    capabilities: HostCapabilities,
    build: impl FnOnce(&str) -> WorldReportV4,
) {
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let proof = build(&grant.generation.clone());
    let before_members = engine.logical_members_all();
    let before_rev = engine.world.state_revision;
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
    assert_eq!(engine.logical_members_all(), before_members);
    assert_eq!(engine.world.state_revision, before_rev);
}

#[test]
fn retention_po_undock_primary_sole_survivor_retains_and_holds_once() {
    let capabilities = primary_only_caps();
    let mut engine = boot_po_undock_primary();
    let winb_home = engine
        .world
        .workspace
        .core_homing(&WindowId("win-b".to_owned()));
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let proof = undock_primary_sole_proof(&grant.generation.clone());
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
    // One-capture hold: no automatic native workspace creation on the
    // proof capture itself.
    assert!(
        reply.native_creations.is_empty(),
        "role-change proof capture must hold automatic workspace writes: {:?}",
        reply.native_creations
    );
    for window in ["win-a", "win-a2", "win-b"] {
        assert!(
            engine
                .logical_members_all()
                .contains(&WindowId(window.to_owned())),
            "{window} survives undock: {:?}",
            engine.logical_members_all()
        );
    }
    assert_eq!(engine.logical_ring("out-b").len(), 2);
    let home_a = engine
        .world
        .workspace
        .core_homing(&WindowId("win-a".to_owned()))
        .expect("win-a homed");
    let home_a2 = engine
        .world
        .workspace
        .core_homing(&WindowId("win-a2".to_owned()))
        .expect("win-a2 homed");
    assert_ne!(
        home_a.workspace, home_a2.workspace,
        "displaced ordinals stay distinct"
    );
    assert_eq!(home_a.output.0, "out-b");
    assert_eq!(home_a2.output.0, "out-b");
    // Surviving promoted member keeps its logical home; the displaced
    // pinned lifetime keeps its readable pin.
    assert_eq!(
        engine
            .world
            .workspace
            .core_homing(&WindowId("win-b".to_owned())),
        winb_home
    );
    assert_eq!(
        engine
            .world
            .staged
            .facts
            .get(&WindowId("win-p".to_owned()))
            .map(|fact| fact.sticky),
        Some(Some(true))
    );
    // Writes resume on the next capture: no command is sent, so the
    // automatic workspace creation the proof capture held must be
    // emitted by this ordinary follow-up capture itself.
    let next = flex_report(
        2,
        ("adapter-2", &grant.generation),
        &["out-b"],
        vec![
            po_fact("win-a", "out-b", "native-a1", 8, Some(false)),
            po_fact("win-a2", "out-b", "native-a2", 24, Some(false)),
            po_fact("win-p", "out-b", "native-a2", 40, Some(true)),
            po_fact("win-b", "out-b", "native-a1", 1928, Some(false)),
        ],
        vec![("out-b", vec!["native-a1", "native-a2"], "native-a2")],
        Some("out-b"),
        "win-a2",
    );
    let reply2 = accepted(&mut engine, &next);
    assert!(
        !reply2.native_creations.is_empty(),
        "automatic writes resume on the capture after the proof: {:?}",
        reply2.native_creations
    );
}

#[test]
fn retention_po_undock_primary_multiple_survivors_retains() {
    let capabilities = primary_only_caps();
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-a2", "out-a", "native-a2", 24, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
                po_fact("win-c", "out-c", "native-a1", 3848, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    let winc_home = engine
        .world
        .workspace
        .core_homing(&WindowId("win-c".to_owned()));
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    // out-a removed; out-b promoted primary, out-c stays static.
    let proof = flex_report(
        1,
        ("adapter-2", &grant.generation),
        &["out-b", "out-c"],
        vec![
            po_fact("win-a", "out-b", "native-a1", 8, Some(false)),
            po_fact("win-a2", "out-b", "native-a2", 24, Some(false)),
            po_fact("win-b", "out-b", "native-a1", 1928, Some(false)),
            po_fact("win-c", "out-c", "native-a1", 3848, None),
        ],
        vec![
            ("out-b", vec!["native-a1", "native-a2"], "native-a1"),
            ("out-c", vec!["native-a1"], "native-a1"),
        ],
        Some("out-b"),
        "win-a",
    );
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    for window in ["win-a", "win-a2", "win-b", "win-c"] {
        assert!(
            engine
                .logical_members_all()
                .contains(&WindowId(window.to_owned())),
            "{window} survives"
        );
    }
    assert_eq!(engine.logical_ring("out-b").len(), 2);
    assert_eq!(engine.logical_ring("out-c").len(), 1);
    assert_eq!(
        engine
            .world
            .workspace
            .core_homing(&WindowId("win-c".to_owned())),
        winc_home,
        "unaffected static survivor keeps its home"
    );
}

#[test]
fn retention_po_dock_new_secondary_retains_and_history() {
    // Planner workspace history on the surviving primary (primed by
    // real selects, as in the logical-history test) must survive a
    // changed-roster proof verbatim.
    let mut capabilities = caps(false);
    capabilities.native_selector_scope = NativeSelectorScope::PrimaryOnly;
    let mut engine = boot_two_native(capabilities.clone());
    let ring = engine.logical_ring("out-a");
    assert_eq!(ring.len(), 2);
    for (seq, target) in [(2u64, ring[1].clone()), (3, ring[0].clone())] {
        let mut select = native_report(
            seq,
            "adapter-1",
            "gen-1",
            vec![host_fact("win-a", "native-1", 8)],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        );
        select.command_seq = Some(seq);
        select.command = Some(WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(target),
        });
        let (_, dispositions) = accepted_with_dispositions(&mut engine, &select);
        assert!(
            !matches!(
                dispositions[0].disposition,
                CommandDisposition::Refused(_) | CommandDisposition::NotRun
            ),
            "select must execute: {dispositions:?}"
        );
    }
    accepted(
        &mut engine,
        &native_report(
            4,
            "adapter-1",
            "gen-1",
            vec![host_fact("win-a", "native-1", 8)],
            &["native-1", "native-2"],
            "native-1",
            "win-a",
        ),
    );
    assert!(engine.world.settlement.retained.is_empty());
    let history_before = (
        engine.world.workspace.history.logical_previous("out-a"),
        engine.world.workspace.history.previous("out-a"),
        engine.world.workspace.history.baseline("out-a"),
    );
    assert_eq!(history_before.0.as_deref(), Some(ring[1].as_str()));
    let home_before = engine
        .world
        .workspace
        .core_homing(&WindowId("win-a".to_owned()));
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    // Dock a brand-new static secondary out-b while locked.
    let proof = flex_report(
        1,
        ("adapter-2", &grant.generation),
        &["out-a", "out-b"],
        vec![po_fact("win-a", "out-a", "native-1", 8, Some(false))],
        vec![
            ("out-a", vec!["native-1", "native-2"], "native-1"),
            ("out-b", vec![], ""),
        ],
        Some("out-a"),
        "win-a",
    );
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    assert_eq!(engine.logical_ring("out-a").len(), 2);
    assert_eq!(engine.logical_ring("out-b").len(), 1);
    assert_eq!(
        engine
            .world
            .workspace
            .core_homing(&WindowId("win-a".to_owned())),
        home_before
    );
    assert_eq!(
        (
            engine.world.workspace.history.logical_previous("out-a"),
            engine.world.workspace.history.previous("out-a"),
            engine.world.workspace.history.baseline("out-a"),
        ),
        history_before,
        "planner workspace history survives the changed roster verbatim"
    );

    // Undock that secondary again on a fresh proof cycle is covered by
    // the undock tests; here a second dock of another new secondary
    // with a multi-row static roster must seal (see refusal test).
}

#[test]
fn retention_po_dock_new_primary_single_workspace_old_retains() {
    let capabilities = primary_only_caps();
    let boot = |engine: &mut WorldEngine| {
        accepted(
            engine,
            &flex_report(
                1,
                ("adapter-1", "gen-1"),
                &["out-a", "out-b"],
                vec![
                    po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                    po_fact("win-b", "out-b", "native-a1", 1928, None),
                ],
                vec![
                    ("out-a", vec!["native-a1"], "native-a1"),
                    ("out-b", vec!["native-a1"], "native-a1"),
                ],
                Some("out-a"),
                "win-a",
            ),
        )
    };
    let proof_for = |generation: &str| {
        flex_report(
            1,
            ("adapter-2", generation),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, None),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1"], "native-a1"),
            ],
            Some("out-c"),
            "win-a",
        )
    };
    // With an ineligible trailing spare (here: a non-default tiling
    // mode) still on the old primary's retained ring, the locked
    // added-primary dock seals (primary-mismatch): only a clean
    // [used, spare] ring collapses on demotion, so any other ring
    // must fall back to a fresh session rather than strand the
    // demoted display on a stale proxy binding.
    let mut engine = bound_engine(capabilities.clone());
    boot(&mut engine);
    assert_eq!(engine.logical_ring("out-a").len(), 2);
    engine.world.workspace.tiling.insert(
        crate::session::DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(engine.logical_ring("out-a")[1].clone()),
        },
        TilingMode::Floating,
    );
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 1);
    let mut sink = VecSink::new(false);
    let (outcome, _) = engine.handle_report_with_diagnostics(
        &proof_for(&grant.generation.clone()),
        &[],
        &mut sink,
    );
    assert_eq!(rejected_kind(&outcome), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
    let lines = sink.lines(DiagnosticKind::ResumeProofRefused);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains("reason=primary-mismatch"),
        "exact proof reason: {}",
        lines[0]
    );

    // True singleton: exactly one retained ring row under its one
    // native binding. The boot's trailing spare is popped here only
    // to isolate the singleton leg from the clean-spare collapse
    // leg covered by the locked-dock collapse tests.
    let mut engine = bound_engine(capabilities.clone());
    boot(&mut engine);
    let home_a = engine
        .world
        .workspace
        .core_homing(&WindowId("win-a".to_owned()));
    assert_eq!(engine.logical_ring("out-a").len(), 2);
    engine
        .world
        .workspace
        .mapping
        .get_mut("out-a")
        .expect("out-a ring")
        .pop()
        .expect("unbound trailing spare");
    assert_eq!(engine.logical_ring("out-a").len(), 1);
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 1);
    // New primary out-c added; old primary out-a (single workspace)
    // demoted to a static secondary, its pin now masked.
    let reply = accepted(&mut engine, &proof_for(&grant.generation.clone()));
    assert!(reply.ready);
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
    assert_eq!(
        engine.logical_ring("out-a").len(),
        1,
        "post-adoption singleton ring on the demoted display"
    );
    assert_eq!(
        engine
            .world
            .workspace
            .core_homing(&WindowId("win-a".to_owned())),
        home_a,
        "demoted single-workspace primary keeps its home"
    );
    assert!(
        engine
            .logical_members_all()
            .contains(&WindowId("win-b".to_owned()))
    );
    // Switch the new primary to its second native workspace: the
    // demoted display's window still reports there (proxy
    // spelling) and stays homed and tiled.
    let switch = flex_report(
        2,
        ("adapter-2", &grant.generation),
        &["out-a", "out-b", "out-c"],
        vec![
            po_fact("win-a", "out-a", "native-a2", 8, None),
            po_fact("win-b", "out-b", "native-a1", 1928, None),
        ],
        vec![
            ("out-a", vec!["native-a2"], "native-a2"),
            ("out-b", vec!["native-a1"], "native-a1"),
            ("out-c", vec!["native-a1", "native-a2"], "native-a2"),
        ],
        Some("out-c"),
        "win-a",
    );
    let reply2 = accepted(&mut engine, &switch);
    assert!(reply2.ready);
    assert_eq!(
        engine
            .world
            .workspace
            .core_homing(&WindowId("win-a".to_owned())),
        home_a,
        "win-a still homed after the new primary switches"
    );
    assert_eq!(
        tiling_of(
            &engine,
            &home_a.clone().expect("win-a homed at boot").workspace.0
        ),
        Some(TilingMode::Tiled),
        "win-a's workspace stays tiled after the switch"
    );
    // A NEW window born on the demoted display while the primary
    // is on its second workspace must home on the singleton
    // workspace and tile there (a stale binding that merely keeps
    // existing windows homed does not prove this).
    let mut born = flex_report(
        3,
        ("adapter-2", &grant.generation),
        &["out-a", "out-b", "out-c"],
        vec![
            po_fact("win-a", "out-a", "native-a2", 8, None),
            po_fact("win-b", "out-b", "native-a1", 1928, None),
            po_fact("win-new", "out-a", "native-a2", 3000, None),
        ],
        vec![
            ("out-a", vec!["native-a2"], "native-a2"),
            ("out-b", vec!["native-a1"], "native-a1"),
            ("out-c", vec!["native-a1", "native-a2"], "native-a2"),
        ],
        Some("out-c"),
        "win-a",
    );
    born.focused_global = "win-new".to_owned();
    let reply3 = accepted(&mut engine, &born);
    assert!(reply3.ready);
    let new_home = engine
        .world
        .workspace
        .members
        .get(&WindowId("win-new".to_owned()))
        .map(|state| state.home.clone());
    assert_eq!(
        new_home, home_a,
        "new window on the demoted display homes on the singleton workspace"
    );
    let home_a_ws = home_a.expect("win-a homed at boot").workspace.0;
    assert_eq!(
        tiling_of(&engine, &home_a_ws),
        Some(TilingMode::Tiled),
        "new window's workspace is tiled"
    );
    let new_row = reply3
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-new")
        .expect("new window reply row");
    assert_eq!(new_row.output.0, "out-a");
    assert_eq!(new_row.workspace, home_a_ws);
    let allocation = new_row
        .allocation
        .expect("the new window itself is tiled with an allocation");
    assert!(
        allocation.w > 0 && allocation.h > 0,
        "new window allocation is positive: {allocation:?}"
    );
    assert!(!new_row.floating, "new window is not a float row");
}

#[test]
fn live_dock_new_primary_collapses_clean_spare_both_rosters() {
    for dynamic in [false, true] {
        let mut capabilities = primary_only_caps();
        capabilities.native_dynamic_roster = dynamic;
        let mut engine = bound_engine(capabilities);
        // Both rosters boot with the spare's native row present and
        // bound: no creation is pending for the spare at dock time.
        let a_order: Vec<&str> = vec!["native-a1", "native-a2"];
        accepted(
            &mut engine,
            &flex_report(
                1,
                ("adapter-1", "gen-1"),
                &["out-a", "out-b"],
                vec![
                    po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                    po_fact("win-b", "out-b", "native-a1", 1928, None),
                ],
                vec![
                    ("out-a", a_order.clone(), "native-a1"),
                    ("out-b", vec!["native-a1"], "native-a1"),
                ],
                Some("out-a"),
                "win-a",
            ),
        );
        let ring = engine.logical_ring("out-a");
        assert_eq!(ring.len(), 2, "dynamic={dynamic} boot ring");
        let (used, spare) = (ring[0].clone(), ring[1].clone());
        let home_a = engine
            .world
            .workspace
            .core_homing(&WindowId("win-a".to_owned()))
            .expect("win-a homed");
        assert_eq!(home_a.workspace.0, used);
        assert!(
            engine
                .world
                .settlement
                .native_map
                .values()
                .any(|logical| logical == &spare),
            "dynamic={dynamic} boot binds the spare native row"
        );
        assert!(
            engine.world.settlement.retained_creations.is_empty(),
            "no pending creation names the spare at dock time"
        );
        // Live dock: out-c arrives as primary already showing the
        // spare's native row (dynamic). The demoted out-a must drop
        // only [used, spare] before static adoption, never trusting
        // that proxy spelling as out-a showing the spare.
        let dock = flex_report(
            2,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a2", 8, None),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a2"], "native-a2"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1", "native-a2"], "native-a2"),
            ],
            Some("out-c"),
            "win-a",
        );
        let dock_reply = accepted(&mut engine, &dock);
        assert_eq!(
            engine.logical_ring("out-a"),
            vec![used.clone()],
            "dynamic={dynamic} demoted ring collapses to the used row"
        );
        assert!(
            !engine
                .world
                .workspace
                .tiling
                .contains_key(&crate::session::DomainKey {
                    output: OutputId("out-a".to_owned()),
                    workspace: WorkspaceId(spare.clone()),
                }),
            "spare tiling entry dropped"
        );
        assert!(
            !engine
                .world
                .settlement
                .native_map
                .values()
                .any(|logical| logical == &spare),
            "spare binding on the old output dropped, none retired"
        );
        assert_eq!(
            engine
                .world
                .settlement
                .native_map
                .get(&("out-a".to_owned(), "native-a2".to_owned())),
            Some(&used),
            "spare native rebinds to the used row on the demoted output (new primary on spare native)"
        );
        assert_eq!(
            engine
                .world
                .workspace
                .core_homing(&WindowId("win-a".to_owned())),
            Some(home_a.clone()),
            "win-a keeps its home through the collapse"
        );
        assert!(
            dock_reply
                .native_creations
                .iter()
                .all(|creation| creation.target_output.0 != "out-a"),
            "dynamic={dynamic} demotion itself writes nothing for out-a: {:?}",
            dock_reply.native_creations
        );
        assert!(
            engine
                .world
                .settlement
                .native_map
                .contains_key(&("out-c".to_owned(), "native-a1".to_owned()))
                && engine
                    .world
                    .settlement
                    .native_map
                    .contains_key(&("out-c".to_owned(), "native-a2".to_owned())),
            "dynamic={dynamic} new primary holds the full physical roster bound"
        );
        // New primary switches workspace; the demoted display's
        // window still reports under the proxy spelling and stays.
        let switch_current = "native-a1";
        accepted(
            &mut engine,
            &flex_report(
                3,
                ("adapter-1", "gen-1"),
                &["out-a", "out-b", "out-c"],
                vec![
                    po_fact("win-a", "out-a", switch_current, 8, None),
                    po_fact("win-b", "out-b", "native-a1", 1928, None),
                ],
                vec![
                    ("out-a", vec![switch_current], switch_current),
                    ("out-b", vec!["native-a1"], "native-a1"),
                    ("out-c", vec!["native-a1", "native-a2"], switch_current),
                ],
                Some("out-c"),
                "win-a",
            ),
        );
        assert_eq!(
            engine
                .world
                .workspace
                .core_homing(&WindowId("win-a".to_owned())),
            Some(home_a.clone())
        );
        assert_eq!(
            engine
                .world
                .workspace
                .views
                .get("out-c")
                .map(String::as_str),
            engine
                .world
                .settlement
                .native_map
                .get(&("out-c".to_owned(), switch_current.to_owned()))
                .map(String::as_str),
            "new primary's shown logical follows its native switch"
        );
        // A new window born on the demoted display is itself tiled.
        let mut born = flex_report(
            4,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", switch_current, 8, None),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
                po_fact("win-new", "out-a", switch_current, 3000, None),
            ],
            vec![
                ("out-a", vec![switch_current], switch_current),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1", "native-a2"], switch_current),
            ],
            Some("out-c"),
            "win-new",
        );
        born.focused_global = "win-new".to_owned();
        let reply = accepted(&mut engine, &born);
        let new_row = reply
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-new")
            .expect("new window row");
        assert_eq!(
            new_row.workspace, used,
            "dynamic={dynamic} new window homed"
        );
        assert!(
            new_row
                .allocation
                .is_some_and(|rect| rect.w > 0 && rect.h > 0),
            "new window itself tiled with allocation: {new_row:?}"
        );
        assert!(!new_row.floating);
    }
}

#[test]
fn retention_po_locked_dock_collapses_clean_spare_both_rosters() {
    for dynamic in [false, true] {
        let mut capabilities = primary_only_caps();
        capabilities.native_dynamic_roster = dynamic;
        let mut engine = bound_engine(capabilities.clone());
        let a_order: Vec<&str> = vec!["native-a1", "native-a2"];
        let mut win_f = float_fact("win-f", "out-a", 400, 100);
        win_f.suppression_available = Some(true);
        win_f.native_workspace = NativeWorkspaceFact::Value("native-a1".to_owned());
        win_f.sticky = Some(false);
        accepted(
            &mut engine,
            &flex_report(
                1,
                ("adapter-1", "gen-1"),
                &["out-a", "out-b"],
                vec![
                    po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                    win_f.clone(),
                    po_fact("win-p", "out-a", "native-a1", 600, Some(true)),
                    po_fact("win-b", "out-b", "native-a1", 1928, None),
                ],
                vec![
                    ("out-a", a_order.clone(), "native-a1"),
                    ("out-b", vec!["native-a1"], "native-a1"),
                ],
                Some("out-a"),
                "win-a",
            ),
        );
        let ring = engine.logical_ring("out-a");
        assert_eq!(ring.len(), 2, "dynamic={dynamic}");
        let (used, spare) = (ring[0].clone(), ring[1].clone());
        let home_a = engine
            .world
            .workspace
            .core_homing(&WindowId("win-a".to_owned()))
            .expect("win-a homed");
        assert!(
            engine
                .world
                .layout
                .contains_domain(&crate::session::DomainKey {
                    output: OutputId("out-a".to_owned()),
                    workspace: WorkspaceId(used.clone()),
                }),
            "used workspace layout retained pre-lock"
        );
        // Record history naming the spare (select it, select back):
        // demotion drops those entries but keeps the used baseline.
        for (seq, target) in [(2u64, spare.clone()), (3, used.clone())] {
            let mut select = flex_report(
                seq,
                ("adapter-1", "gen-1"),
                &["out-a", "out-b"],
                vec![
                    po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                    win_f.clone(),
                    po_fact("win-p", "out-a", "native-a1", 600, Some(true)),
                    po_fact("win-b", "out-b", "native-a1", 1928, None),
                ],
                vec![
                    ("out-a", a_order.clone(), "native-a1"),
                    ("out-b", vec!["native-a1"], "native-a1"),
                ],
                Some("out-a"),
                "win-a",
            );
            select.command_seq = Some(seq);
            select.command = Some(WorldCommand::SelectWorkspace {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(target),
            });
            let (_, dispositions) = accepted_with_dispositions(&mut engine, &select);
            assert!(
                !matches!(
                    dispositions[0].disposition,
                    CommandDisposition::Refused(_) | CommandDisposition::NotRun
                ),
                "pre-lock select must execute: {dispositions:?}"
            );
        }
        assert_eq!(
            engine.world.workspace.history.baseline("out-a").as_deref(),
            Some(used.as_str()),
            "baseline names the used row pre-lock"
        );
        // Ordinary settle capture: both selects confirm before lock.
        accepted(
            &mut engine,
            &flex_report(
                4,
                ("adapter-1", "gen-1"),
                &["out-a", "out-b"],
                vec![
                    po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                    win_f.clone(),
                    po_fact("win-p", "out-a", "native-a1", 600, Some(true)),
                    po_fact("win-b", "out-b", "native-a1", 1928, None),
                ],
                vec![
                    ("out-a", a_order.clone(), "native-a1"),
                    ("out-b", vec!["native-a1"], "native-a1"),
                ],
                Some("out-a"),
                "win-a",
            ),
        );
        assert!(
            engine.world.settlement.retained_creations.is_empty(),
            "no pending creation names the spare at lock time"
        );
        suspended_engine(&mut engine);
        let physical = 2;
        let grant = resumed(&mut engine, &capabilities, physical);
        let mut win_f_proof = win_f.clone();
        win_f_proof.sticky = None;
        // New primary stays on the spare native at unlock: every
        // demoted-output window reports that proxy spelling.
        win_f_proof.native_workspace = NativeWorkspaceFact::Value("native-a2".to_owned());
        let proof = flex_report(
            1,
            ("adapter-2", &grant.generation),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a2", 8, None),
                win_f_proof,
                po_fact("win-p", "out-a", "native-a2", 600, Some(true)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a2"], "native-a2"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", a_order.clone(), "native-a2"),
            ],
            Some("out-c"),
            "win-a",
        );
        let mut proof_sink = VecSink::new(false);
        let (proof_outcome, _) =
            engine.handle_report_with_diagnostics(&proof, &[], &mut proof_sink);
        let reply = match proof_outcome {
            WorldOutcome::Accepted(reply) => reply,
            other => panic!(
                "dynamic={dynamic} locked dock proof must accept, got {other:?}, diagnostics {:?}",
                proof_sink.lines(DiagnosticKind::ResumeProofRefused)
            ),
        };
        assert!(reply.ready, "dynamic={dynamic} locked dock retains");
        assert_eq!(engine.retention_phase(), RetentionPhase::Active);
        assert!(
            reply.native_creations.is_empty(),
            "one-capture write hold on the proof capture"
        );
        assert_eq!(
            engine.logical_ring("out-a"),
            vec![used.clone()],
            "locked demotion collapses [used, spare]"
        );
        assert_eq!(
            engine
                .world
                .settlement
                .native_map
                .get(&("out-a".to_owned(), "native-a2".to_owned())),
            Some(&used),
            "spare native rebinds to the used row at unlock"
        );
        assert_eq!(
            engine
                .world
                .workspace
                .core_homing(&WindowId("win-a".to_owned())),
            Some(home_a.clone()),
            "home preserved across locked collapse"
        );
        assert!(
            !engine
                .world
                .settlement
                .native_map
                .values()
                .any(|logical| logical == &spare),
            "spare binding dropped without retirement"
        );
        assert_eq!(
            engine.world.workspace.history.baseline("out-a").as_deref(),
            Some(used.as_str()),
            "used-row history baseline preserved"
        );
        assert_ne!(
            engine.world.workspace.history.previous("out-a").as_deref(),
            Some(spare.as_str()),
            "history entries naming the spare dropped"
        );
        assert_ne!(
            engine
                .world
                .workspace
                .history
                .logical_previous("out-a")
                .as_deref(),
            Some(spare.as_str())
        );
        let float_row = reply
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-f")
            .expect("float row preserved");
        assert!(float_row.floating, "intentional float preserved");
        assert_eq!(float_row.workspace, used);
        let pin_fact = engine
            .world
            .staged
            .facts
            .get(&WindowId("win-p".to_owned()))
            .map(|fact| fact.sticky);
        assert_eq!(pin_fact, Some(Some(true)), "pin preserved");
        let a_row = reply
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-a")
            .expect("win-a row");
        assert!(
            a_row
                .allocation
                .is_some_and(|rect| rect.w > 0 && rect.h > 0),
            "saved layout allocation preserved for win-a: {a_row:?}"
        );
        // Next lock resumes: a second suspend/resume cycle under a
        // third adapter binding proves against the collapsed ring.
        let reply2 = engine.suspend(&SuspendRequest {
            adapter: "adapter-2".to_owned(),
            generation: grant.generation.clone(),
        });
        assert!(reply2.suspended, "second suspend: {reply2:?}");
        let grant2 = engine
            .resume(&ResumeRequest::from_handshake(
                &handshake("adapter-3", capabilities.clone()),
                physical,
            ))
            .expect("second resume granted");
        let settings_reply = settings(
            &mut engine,
            "adapter-3",
            &grant2.generation,
            grant2.settings_rev + 1,
            "settings-fresh-2",
            Vec::new(),
        );
        assert_eq!(settings_reply.status, SettingsStatus::Accepted);
        let mut win_f2 = win_f.clone();
        win_f2.sticky = None;
        let proof2 = flex_report(
            1,
            ("adapter-3", &grant2.generation),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, None),
                win_f2,
                po_fact("win-p", "out-a", "native-a1", 600, Some(true)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", a_order.clone(), "native-a1"),
            ],
            Some("out-c"),
            "win-a",
        );
        let reply3 = accepted(&mut engine, &proof2);
        assert!(reply3.ready, "dynamic={dynamic} next lock resumes");
        assert_eq!(engine.logical_ring("out-a"), vec![used]);
    }
}

#[test]
fn retention_po_locked_dock_unbound_spare_collapses() {
    // One bound native row plus an unbound trailing spare (its boot
    // creation settled without materialising): the proof accepts the
    // exact one-row physical roster and the spare collapses.
    let capabilities = primary_only_caps();
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    let ring = engine.logical_ring("out-a");
    assert_eq!(ring.len(), 2);
    let (used, spare) = (ring[0].clone(), ring[1].clone());
    assert!(
        !engine
            .world
            .settlement
            .native_map
            .values()
            .any(|logical| logical == &spare),
        "spare starts unbound"
    );
    assert_eq!(
        engine.world.settlement.retained_creations.len(),
        1,
        "boot creation desire for the spare is pending"
    );
    // Settle that creation desire without it materialising a row.
    engine.world.settlement.retained_creations.clear();
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 1);
    let proof = flex_report(
        1,
        ("adapter-2", &grant.generation),
        &["out-a", "out-b", "out-c"],
        vec![
            po_fact("win-a", "out-a", "native-a1", 8, None),
            po_fact("win-b", "out-b", "native-a1", 1928, None),
        ],
        vec![
            ("out-a", vec!["native-a1"], "native-a1"),
            ("out-b", vec!["native-a1"], "native-a1"),
            ("out-c", vec!["native-a1"], "native-a1"),
        ],
        Some("out-c"),
        "win-a",
    );
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    assert_eq!(engine.logical_ring("out-a"), vec![used]);
}

#[test]
fn live_primary_flip_back_restores_full_roster_and_selects_empty_last() {
    let mut capabilities = primary_only_caps();
    capabilities.native_dynamic_roster = true;
    let mut engine = bound_engine(capabilities);
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    let ring = engine.logical_ring("out-a");
    let (used, spare) = (ring[0].clone(), ring[1].clone());
    // Dock out-c as primary: [used, spare] collapses on out-a.
    accepted(
        &mut engine,
        &flex_report(
            2,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, None),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1", "native-a2"], "native-a1"),
            ],
            Some("out-c"),
            "win-a",
        ),
    );
    assert_eq!(engine.logical_ring("out-a"), vec![used.clone()]);
    // No-unplug flip-back: designate out-a primary again in a live
    // capture with every display still connected.
    let flip_back = |seq: u64| {
        flex_report(
            seq,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        )
    };
    accepted(&mut engine, &flip_back(3));
    // The role-change capture itself holds lifecycle; the next
    // ordinary capture restores the full trailing roster.
    accepted(&mut engine, &flip_back(4));
    assert_eq!(
        engine.logical_ring("out-a").len(),
        2,
        "flip-back restores the full roster"
    );
    assert_eq!(engine.logical_ring("out-a")[0], used);
    let restored_spare = engine.logical_ring("out-a")[1].clone();
    assert_ne!(
        restored_spare, spare,
        "restored spare is a fresh logical row"
    );
    // Selecting the empty last workspace executes as primary again.
    let mut select = flip_back(5);
    select.command_seq = Some(5);
    select.command = Some(WorldCommand::SelectWorkspace {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(restored_spare.clone()),
    });
    let (_, dispositions) = accepted_with_dispositions(&mut engine, &select);
    assert!(
        !matches!(
            dispositions[0].disposition,
            CommandDisposition::Refused(_) | CommandDisposition::NotRun
        ),
        "selecting the restored empty last workspace must execute: {dispositions:?}"
    );
    accepted(&mut engine, &flip_back(6));
    assert_eq!(
        engine
            .world
            .workspace
            .views
            .get("out-a")
            .map(String::as_str),
        Some(restored_spare.as_str()),
        "empty last workspace is shown after flip-back select"
    );
    // Undock out-c entirely: out-a stays primary with its full ring.
    accepted(
        &mut engine,
        &flex_report(
            7,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    assert_eq!(engine.logical_ring("out-a").len(), 2);
}

#[test]
fn live_undesignated_capture_keeps_former_primary_spare() {
    // Some -> None must not collapse: when the incoming capture
    // proves no primary, every output reads static, but no output
    // was demoted by a proved successor, so the former primary's
    // clean spare stays until a proved designation replaces it.
    let mut capabilities = primary_only_caps();
    capabilities.native_dynamic_roster = true;
    let mut engine = bound_engine(capabilities);
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    let ring = engine.logical_ring("out-a");
    assert_eq!(ring.len(), 2);
    accepted(
        &mut engine,
        &flex_report(
            2,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            None,
            "win-a",
        ),
    );
    assert_eq!(
        engine.logical_ring("out-a"),
        ring,
        "Some->None keeps the former primary's spare"
    );
}

#[test]
fn live_none_gap_then_proved_successor_collapses_spare() {
    // Some(A) -> None -> Some(B): the None capture proves no
    // successor and keeps the spare; the later proved successor
    // collapses it even though the immediately prior capture
    // proved no primary.
    let mut capabilities = primary_only_caps();
    capabilities.native_dynamic_roster = true;
    let mut engine = bound_engine(capabilities);
    let boot = |seq: u64, primary: Option<&str>| {
        flex_report(
            seq,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            primary,
            "win-a",
        )
    };
    accepted(&mut engine, &boot(1, Some("out-a")));
    let ring = engine.logical_ring("out-a");
    assert_eq!(ring.len(), 2);
    accepted(&mut engine, &boot(2, None));
    assert_eq!(
        engine.logical_ring("out-a"),
        ring,
        "None authority keeps spare"
    );
    let successor = flex_report(
        3,
        ("adapter-1", "gen-1"),
        &["out-a", "out-b"],
        vec![
            po_fact("win-a", "out-a", "native-a1", 8, None),
            po_fact("win-b", "out-b", "native-a1", 1928, Some(false)),
        ],
        vec![
            ("out-a", vec!["native-a1"], "native-a1"),
            ("out-b", vec!["native-a1", "native-a2"], "native-a1"),
        ],
        Some("out-b"),
        "win-b",
    );
    accepted(&mut engine, &successor);
    assert_eq!(
        engine.logical_ring("out-a"),
        vec![ring[0].clone()],
        "proved successor after the None gap collapses the spare"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .native_map
            .get(&("out-a".to_owned(), "native-a1".to_owned())),
        Some(&ring[0]),
        "static singleton rebinds to the used row"
    );
}

#[test]
fn live_held_then_valid_demoted_spare_collapses() {
    // A held on the role-change capture, valid on the next: the
    // later proved capture collapses the spare (no one-shot edge).
    let mut capabilities = primary_only_caps();
    capabilities.native_dynamic_roster = true;
    let mut engine = bound_engine(capabilities);
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    let ring = engine.logical_ring("out-a");
    let mut held_change = flex_report(
        2,
        ("adapter-1", "gen-1"),
        &["out-b", "out-c"],
        vec![po_fact("win-b", "out-b", "native-a1", 1928, None)],
        vec![
            ("out-b", vec!["native-a1"], "native-a1"),
            ("out-c", vec!["native-a1", "native-a2"], "native-a1"),
        ],
        Some("out-c"),
        "win-b",
    );
    held_change
        .held_screens
        .push(crate::world_report::HeldScreenRow {
            output: OutputId("out-a".to_owned()),
            ordinal: 0,
            diagnostic: crate::world_report::RowDiagnostic {
                scope: crate::world_report::AuthorityScope::Output(OutputId("out-a".to_owned())),
                row: crate::world_report::RowDiagnosticLane::Screen,
                id: Some("out-a".to_owned()),
                kind: crate::world_report::RowDiagnosticKind::Unreadable,
            },
        });
    accepted(&mut engine, &held_change);
    assert_eq!(
        engine.logical_ring("out-a").len(),
        2,
        "held output not collapsed yet"
    );
    let valid = flex_report(
        3,
        ("adapter-1", "gen-1"),
        &["out-a", "out-b", "out-c"],
        vec![
            po_fact("win-a", "out-a", "native-a1", 8, None),
            po_fact("win-b", "out-b", "native-a1", 1928, None),
        ],
        vec![
            ("out-a", vec!["native-a1"], "native-a1"),
            ("out-b", vec!["native-a1"], "native-a1"),
            ("out-c", vec!["native-a1", "native-a2"], "native-a1"),
        ],
        Some("out-c"),
        "win-a",
    );
    accepted(&mut engine, &valid);
    assert_eq!(
        engine.logical_ring("out-a"),
        vec![ring[0].clone()],
        "held-then-valid demoted spare collapses"
    );
}

#[test]
fn live_default_floating_demotion_collapses_and_pending_then_settled() {
    // default_tiled=false: the clean spare is Floating-mode and in
    // floating_scopes; mode already equals the default, so the
    // scope alone must not fence. A pending creation naming the
    // spare fences only until it settles.
    let mut capabilities = primary_only_caps();
    capabilities.native_dynamic_roster = true;
    let mut engine = bound_engine_with_settings(
        capabilities,
        vec![("defaultTiled".to_owned(), RawSettingValue::Bool(false))],
    );
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    let ring = engine.logical_ring("out-a");
    let (used, spare) = (ring[0].clone(), ring[1].clone());
    let spare_key = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(spare.clone()),
    };
    assert_eq!(
        engine.world.workspace.tiling.get(&spare_key),
        Some(&TilingMode::Floating),
        "spare seeds at the floating default"
    );
    engine.world.settlement.retained_creations.push(
        crate::world_settlement_state::RetainedNativeCreation {
            operation_id: "op-pending-spare".to_owned(),
            logical_workspace: spare.clone(),
            target_output: OutputId("out-a".to_owned()),
            order_before: vec!["native-a1".to_owned()],
            minted_ms: 0,
            pending: None,
            ambiguous: false,
        },
    );
    // The pending phase keeps the new primary on the used native:
    // a delaying capture on the spare native would let static
    // adoption home the demoted window onto the spare itself.
    let dock = |seq: u64| {
        flex_report(
            seq,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, None),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1", "native-a2"], "native-a1"),
            ],
            Some("out-c"),
            "win-a",
        )
    };
    accepted(&mut engine, &dock(2));
    assert_eq!(
        engine.logical_ring("out-a").len(),
        2,
        "pending creation delays collapse"
    );
    engine.world.settlement.retained_creations.clear();
    accepted(&mut engine, &dock(3));
    assert_eq!(
        engine.logical_ring("out-a"),
        vec![used.clone()],
        "settled pending plus floating default collapses"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .native_map
            .get(&("out-a".to_owned(), "native-a1".to_owned())),
        Some(&used),
        "singleton proxy stays bound to the used row on the demoted output"
    );
    assert!(
        !engine
            .world
            .focus
            .last_active_window
            .contains_key(&spare_key),
        "no stale last_active_window entry for the spare"
    );
}

#[test]
fn live_displaced_hosted_on_old_primary_fences_spare() {
    // Displaced entry keyed by its origin (out-x) but hosted on
    // dest=out-a naming the spare: scans every entry, so the
    // hosted entry fences until it clears.
    let mut capabilities = primary_only_caps();
    capabilities.native_dynamic_roster = true;
    let mut engine = bound_engine(capabilities);
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    let ring = engine.logical_ring("out-a");
    let spare = ring[1].clone();
    engine.world.workspace.displaced.insert(
        "out-x".to_owned(),
        crate::workspace_scope::DisplacedEntry {
            workspaces: vec![spare.clone()],
            owned: vec![spare.clone()],
            dest: "out-a".to_owned(),
            origin_identity: crate::world_report::OutputIdentity::unknown(),
            origin_tuple_contested: false,
            origin_connector_contested: false,
            active_view: Some(spare.clone()),
        },
    );
    let dock = |seq: u64| {
        flex_report(
            seq,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, None),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1", "native-a2"], "native-a1"),
            ],
            Some("out-c"),
            "win-a",
        )
    };
    accepted(&mut engine, &dock(2));
    assert_eq!(
        engine.logical_ring("out-a").len(),
        2,
        "hosted displaced entry fences the spare"
    );
    engine.world.workspace.displaced.clear();
    accepted(&mut engine, &dock(3));
    assert_eq!(
        engine.logical_ring("out-a"),
        vec![ring[0].clone()],
        "cleared displaced entry lets the spare collapse"
    );
}

#[test]
fn locked_default_floating_dock_collapses_on_spare_native() {
    // Locked twin of the live floating-default case: freeze sees
    // the Floating spare clean, proof carries the demoted output
    // as the singleton proxy on the spare native, and the spare
    // native rebinds to the used row.
    let mut capabilities = primary_only_caps();
    capabilities.native_dynamic_roster = true;
    let mut engine = bound_engine_with_settings(
        capabilities.clone(),
        vec![("defaultTiled".to_owned(), RawSettingValue::Bool(false))],
    );
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    let ring = engine.logical_ring("out-a");
    let (used, spare) = (ring[0].clone(), ring[1].clone());
    assert_eq!(
        engine
            .world
            .workspace
            .tiling
            .get(&crate::session::DomainKey {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(spare.clone()),
            }),
        Some(&TilingMode::Floating)
    );
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let proof = flex_report(
        1,
        ("adapter-2", &grant.generation),
        &["out-a", "out-b", "out-c"],
        vec![
            po_fact("win-a", "out-a", "native-a2", 8, None),
            po_fact("win-b", "out-b", "native-a1", 1928, None),
        ],
        vec![
            ("out-a", vec!["native-a2"], "native-a2"),
            ("out-b", vec!["native-a1"], "native-a1"),
            ("out-c", vec!["native-a1", "native-a2"], "native-a2"),
        ],
        Some("out-c"),
        "win-a",
    );
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready, "locked floating-default dock retains");
    assert_eq!(engine.logical_ring("out-a"), vec![used.clone()]);
    assert_eq!(
        engine
            .world
            .settlement
            .native_map
            .get(&("out-a".to_owned(), "native-a2".to_owned())),
        Some(&used),
        "spare native rebinds to the used row at unlock"
    );
    // A new window on the demoted display homes on the used row
    // and tiles.
    let mut born = flex_report(
        2,
        ("adapter-2", &grant.generation),
        &["out-a", "out-b", "out-c"],
        vec![
            po_fact("win-a", "out-a", "native-a2", 8, None),
            po_fact("win-b", "out-b", "native-a1", 1928, None),
            po_fact("win-new", "out-a", "native-a2", 3000, None),
        ],
        vec![
            ("out-a", vec!["native-a2"], "native-a2"),
            ("out-b", vec!["native-a1"], "native-a1"),
            ("out-c", vec!["native-a1", "native-a2"], "native-a2"),
        ],
        Some("out-c"),
        "win-new",
    );
    born.focused_global = "win-new".to_owned();
    let reply = accepted(&mut engine, &born);
    let home_new = engine
        .world
        .workspace
        .core_homing(&WindowId("win-new".to_owned()))
        .expect("new window homed");
    assert_eq!(
        home_new.workspace.0, used,
        "new window homes on the used row"
    );
    let new_row = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "win-new")
        .expect("new window row");
    assert!(
        new_row.floating,
        "new window floats under the floating default, homed on the used row"
    );
}

#[test]
fn locked_multiproxy_static_order_refuses_proof() {
    // A demoted old primary reporting a multi-row static order is
    // a malformed proxy: the proof must refuse with no collapse.
    let mut capabilities = primary_only_caps();
    capabilities.native_dynamic_roster = true;
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    let ring = engine.logical_ring("out-a");
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let proof = flex_report(
        1,
        ("adapter-2", &grant.generation),
        &["out-a", "out-b", "out-c"],
        vec![
            po_fact("win-a", "out-a", "native-a2", 8, None),
            po_fact("win-b", "out-b", "native-a1", 1928, None),
        ],
        vec![
            ("out-a", vec!["native-a1", "native-a2"], "native-a2"),
            ("out-b", vec!["native-a1"], "native-a1"),
            ("out-c", vec!["native-a1", "native-a2"], "native-a2"),
        ],
        Some("out-c"),
        "win-a",
    );
    let mut sink = VecSink::new(false);
    let (outcome, _) = engine.handle_report_with_diagnostics(&proof, &[], &mut sink);
    assert_eq!(rejected_kind(&outcome), "resume-proof-failed");
    let lines = sink.lines(DiagnosticKind::ResumeProofRefused);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains("reason=static-secondary-roster"),
        "exact multiproxy refusal: {}",
        lines[0]
    );
    assert_eq!(
        engine.logical_ring("out-a"),
        ring,
        "refusal collapses nothing"
    );
}

#[test]
fn live_stale_hold_ignored_spare_collapses_same_capture_on_spare_native() {
    // A hold recorded on the spare by the preceding capture is
    // stale by collapse time (the current run recomputes holds
    // only after converge_logical_pre) and fences nothing: with
    // the successor already showing the bound spare native, the
    // demotion capture itself collapses and rebinds.
    let mut capabilities = primary_only_caps();
    capabilities.native_dynamic_roster = true;
    let mut engine = bound_engine(capabilities);
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    let ring = engine.logical_ring("out-a");
    engine.world.hold_reasons.insert(
        crate::session::DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(ring[1].clone()),
        },
        crate::world_report::HoldReason::IncompleteInventory,
    );
    let dock = |seq: u64| {
        flex_report(
            seq,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a2", 8, None),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a2"], "native-a2"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1", "native-a2"], "native-a2"),
            ],
            Some("out-c"),
            "win-a",
        )
    };
    accepted(&mut engine, &dock(2));
    assert_eq!(
        engine.logical_ring("out-a"),
        vec![ring[0].clone()],
        "stale hold does not delay the same-capture collapse on the spare native"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .native_map
            .get(&("out-a".to_owned(), "native-a2".to_owned())),
        Some(&ring[0]),
        "spare native rebinds to the used row"
    );
}

#[test]
fn live_pending_work_on_spare_native_preserves_ring_then_spare_is_homed() {
    // Known limit: genuine pending work (a creation naming the
    // spare) fences the demotion capture even when the successor
    // already shows the bound spare native. Static adoption skips
    // 2-row rings, so it does not home the demoted window there;
    // the surviving spare native binding instead feeds the idle
    // echo and member reconciliation, which home/show it on the
    // spare itself. Once the pending work settles the spare
    // therefore persists as shown and homed rather than collapsing
    // belatedly. This pins that effect; it is not a collapse.
    let mut capabilities = primary_only_caps();
    capabilities.native_dynamic_roster = true;
    let mut engine = bound_engine(capabilities);
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    let ring = engine.logical_ring("out-a");
    let (used, spare) = (ring[0].clone(), ring[1].clone());
    engine.world.settlement.retained_creations.push(
        crate::world_settlement_state::RetainedNativeCreation {
            operation_id: "op-pending-spare-native".to_owned(),
            logical_workspace: spare.clone(),
            target_output: OutputId("out-a".to_owned()),
            order_before: vec!["native-a1".to_owned()],
            minted_ms: 0,
            pending: None,
            ambiguous: false,
        },
    );
    let dock = |seq: u64| {
        flex_report(
            seq,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a2", 8, None),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a2"], "native-a2"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1", "native-a2"], "native-a2"),
            ],
            Some("out-c"),
            "win-a",
        )
    };
    accepted(&mut engine, &dock(2));
    assert_eq!(
        engine.logical_ring("out-a"),
        ring,
        "genuine pending work preserves the ring at demotion"
    );
    // Effect of the delay: the surviving spare native binding,
    // via the idle echo and member reconciliation (static
    // adoption skips this 2-row ring), has made the spare the
    // demoted output's shown row and win-a's home.
    assert_eq!(
        engine
            .world
            .workspace
            .views
            .get("out-a")
            .map(String::as_str),
        Some(spare.as_str()),
        "delaying capture shows the spare on the demoted output"
    );
    assert_eq!(
        engine
            .world
            .workspace
            .core_homing(&WindowId("win-a".to_owned()))
            .map(|key| key.workspace.0),
        Some(spare.clone()),
        "delaying capture homes win-a on the spare"
    );
    engine.world.settlement.retained_creations.clear();
    accepted(&mut engine, &dock(3));
    assert_eq!(
        engine.logical_ring("out-a"),
        ring,
        "settled pending no longer collapses: the spare is now shown and homed"
    );
    assert_eq!(engine.logical_ring("out-a")[0], used);
}

#[test]
fn live_designate_static_primary_removes_old_primary_spare_row235() {
    // Reference row 235, narrowly: A primary, B proved static;
    // designate B primary in a fresh live capture (no dock, no
    // unplug). Rings are not merged, A's clean empty trailing
    // spare is removed, B adopts the full roster, and the role
    // change itself issues no native write for A.
    let mut capabilities = primary_only_caps();
    capabilities.native_dynamic_roster = true;
    let mut engine = bound_engine(capabilities);
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    let ring_a = engine.logical_ring("out-a");
    assert_eq!(ring_a.len(), 2);
    let (used_a, spare_a) = (ring_a[0].clone(), ring_a[1].clone());
    let home_a = engine
        .world
        .workspace
        .core_homing(&WindowId("win-a".to_owned()))
        .expect("win-a homed");
    let designate = |seq: u64| {
        flex_report(
            seq,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a2", 8, None),
                po_fact("win-b", "out-b", "native-a2", 1928, Some(false)),
            ],
            vec![
                ("out-a", vec!["native-a2"], "native-a2"),
                ("out-b", vec!["native-a1", "native-a2"], "native-a2"),
            ],
            Some("out-b"),
            "win-b",
        )
    };
    let reply = accepted(&mut engine, &designate(2));
    assert_eq!(
        engine.logical_ring("out-a"),
        vec![used_a.clone()],
        "row 235: demoted A's empty trailing spare is removed"
    );
    assert!(
        !engine
            .world
            .workspace
            .tiling
            .contains_key(&crate::session::DomainKey {
                output: OutputId("out-a".to_owned()),
                workspace: WorkspaceId(spare_a.clone()),
            }),
        "spare tiling entry dropped"
    );
    assert!(
        !engine
            .world
            .settlement
            .native_map
            .values()
            .any(|logical| logical == &spare_a),
        "spare binding on A dropped, not retired"
    );
    assert!(
        reply
            .native_creations
            .iter()
            .all(|creation| creation.target_output.0 != "out-a"),
        "role change itself issues no native write for A: {:?}",
        reply.native_creations
    );
    assert_eq!(
        engine
            .world
            .workspace
            .core_homing(&WindowId("win-a".to_owned())),
        Some(home_a),
        "win-a keeps its home on the demoted display"
    );
    assert!(
        engine.logical_ring("out-b").len() >= 2,
        "B as primary adopts the full native roster: {:?}",
        engine.logical_ring("out-b")
    );
    accepted(&mut engine, &designate(3));
    assert_eq!(engine.logical_ring("out-a"), vec![used_a]);
}

#[test]
fn live_undock_new_primary_restores_roster_on_old_output() {
    // Actual undock: remove the docked new primary entirely. The
    // old output must come back with its full native roster bound
    // (both rows), and a real switch to its empty final workspace
    // must execute there.
    let mut capabilities = primary_only_caps();
    capabilities.native_dynamic_roster = true;
    let mut engine = bound_engine(capabilities);
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    let ring = engine.logical_ring("out-a");
    let used = ring[0].clone();
    accepted(
        &mut engine,
        &flex_report(
            2,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, None),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1", "native-a2"], "native-a1"),
            ],
            Some("out-c"),
            "win-a",
        ),
    );
    assert_eq!(engine.logical_ring("out-a"), vec![used.clone()]);
    let back = |seq: u64| {
        flex_report(
            seq,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        )
    };
    accepted(&mut engine, &back(3));
    accepted(&mut engine, &back(4));
    let restored = engine.logical_ring("out-a");
    assert_eq!(restored.len(), 2, "undock restores the full ring on out-a");
    assert_eq!(restored[0], used);
    assert_eq!(
        engine
            .world
            .settlement
            .native_map
            .get(&("out-a".to_owned(), "native-a1".to_owned())),
        Some(&restored[0]),
        "full native roster: native-a1 bound to the used row"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .native_map
            .get(&("out-a".to_owned(), "native-a2".to_owned())),
        Some(&restored[1]),
        "full native roster: native-a2 bound to the restored final row"
    );
    let mut select = back(5);
    select.command_seq = Some(5);
    select.command = Some(WorldCommand::SelectWorkspace {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(restored[1].clone()),
    });
    let (_, dispositions) = accepted_with_dispositions(&mut engine, &select);
    assert!(
        !matches!(
            dispositions[0].disposition,
            CommandDisposition::Refused(_) | CommandDisposition::NotRun
        ),
        "real empty-final switch on out-a must execute: {dispositions:?}"
    );
    accepted(&mut engine, &back(6));
    assert_eq!(
        engine
            .world
            .workspace
            .views
            .get("out-a")
            .map(String::as_str),
        Some(restored[1].as_str()),
        "empty final workspace shown after undock select"
    );
}

#[test]
fn live_dock_keeps_ineligible_spare_rings() {
    // Homes on the spare (dynamic roster): keep the whole ring.
    let mut capabilities = primary_only_caps();
    capabilities.native_dynamic_roster = true;
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-s", "out-a", "native-a2", 400, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    assert_eq!(engine.logical_ring("out-a").len(), 2);
    let spare_homed = engine.logical_ring("out-a")[1].clone();
    accepted(
        &mut engine,
        &flex_report(
            2,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, None),
                po_fact("win-s", "out-a", "native-a1", 400, None),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1", "native-a2"], "native-a1"),
            ],
            Some("out-c"),
            "win-a",
        ),
    );
    assert_eq!(
        engine.logical_ring("out-a").len(),
        2,
        "spare with a home is kept"
    );
    assert!(engine.logical_ring("out-a").contains(&spare_homed));

    // Shown spare: selecting it before the dock keeps the ring.
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    let spare_shown = engine.logical_ring("out-a")[1].clone();
    let mut select = flex_report(
        2,
        ("adapter-1", "gen-1"),
        &["out-a", "out-b"],
        vec![
            po_fact("win-a", "out-a", "native-a2", 8, Some(false)),
            po_fact("win-b", "out-b", "native-a1", 1928, None),
        ],
        vec![
            ("out-a", vec!["native-a1", "native-a2"], "native-a2"),
            ("out-b", vec!["native-a1"], "native-a1"),
        ],
        Some("out-a"),
        "win-a",
    );
    select.command_seq = Some(2);
    select.command = Some(WorldCommand::SelectWorkspace {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(spare_shown.clone()),
    });
    accepted_with_dispositions(&mut engine, &select);
    accepted(
        &mut engine,
        &flex_report(
            3,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a2", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a2"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    assert_eq!(
        engine
            .world
            .workspace
            .views
            .get("out-a")
            .map(String::as_str),
        Some(spare_shown.as_str()),
        "spare is the shown row pre-dock"
    );
    accepted(
        &mut engine,
        &flex_report(
            4,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a2", 8, None),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a2"], "native-a2"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1", "native-a2"], "native-a2"),
            ],
            Some("out-c"),
            "win-a",
        ),
    );
    assert_eq!(engine.logical_ring("out-a").len(), 2, "shown spare is kept");

    // Pending creation naming the spare keeps the ring.
    let mut engine = bound_engine(primary_only_caps());
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    let spare_pending = engine.logical_ring("out-a")[1].clone();
    engine.world.settlement.retained_creations.push(
        crate::world_settlement_state::RetainedNativeCreation {
            operation_id: "op-pending".to_owned(),
            logical_workspace: spare_pending.clone(),
            target_output: OutputId("out-a".to_owned()),
            order_before: vec!["native-a1".to_owned()],
            minted_ms: 0,
            pending: None,
            ambiguous: false,
        },
    );
    accepted(
        &mut engine,
        &flex_report(
            2,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, None),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1"], "native-a1"),
            ],
            Some("out-c"),
            "win-a",
        ),
    );
    assert_eq!(
        engine.logical_ring("out-a").len(),
        2,
        "spare with a pending creation is kept"
    );

    // A third row keeps the whole ring (only exactly [used, spare]
    // collapses).
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-a3", "out-a", "native-a3", 700, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                (
                    "out-a",
                    vec!["native-a1", "native-a2", "native-a3"],
                    "native-a1",
                ),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    assert_eq!(engine.logical_ring("out-a").len(), 3);
    accepted(
        &mut engine,
        &flex_report(
            2,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, None),
                po_fact("win-a3", "out-a", "native-a1", 700, None),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
                (
                    "out-c",
                    vec!["native-a1", "native-a2", "native-a3"],
                    "native-a1",
                ),
            ],
            Some("out-c"),
            "win-a",
        ),
    );
    assert_eq!(
        engine.logical_ring("out-a").len(),
        3,
        "a third row keeps the ring"
    );

    // A clean [used, spare] ring on any static output collapses
    // under a proved primary: a production static ring is a single
    // row, so an exact clean two-row ring is a demoted leftover.
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    let b_used = engine.logical_ring("out-b")[0].clone();
    engine
        .world
        .workspace
        .mapping
        .get_mut("out-b")
        .expect("out-b ring")
        .push("ws-b-spare".to_owned());
    engine.world.workspace.tiling.insert(
        crate::session::DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId("ws-b-spare".to_owned()),
        },
        TilingMode::Tiled,
    );
    engine.world.settlement.native_map.insert(
        ("out-b".to_owned(), "native-a2".to_owned()),
        "ws-b-spare".to_owned(),
    );
    accepted(
        &mut engine,
        &flex_report(
            2,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    assert_eq!(
        engine.logical_ring("out-b"),
        vec![b_used],
        "exact eligible static ring collapses under a proved primary elsewhere"
    );
    assert!(
        !engine
            .world
            .workspace
            .tiling
            .contains_key(&crate::session::DomainKey {
                output: OutputId("out-b".to_owned()),
                workspace: WorkspaceId("ws-b-spare".to_owned()),
            }),
        "collapsed static spare tiling entry dropped"
    );

    // Delayed collapse: a spare ineligible at demotion
    // (non-default mode here) is kept, and once the ineligibility
    // clears a later proved static capture collapses it.
    let mut engine = bound_engine(capabilities);
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    let spare_belated = engine.logical_ring("out-a")[1].clone();
    let spare_key = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(spare_belated.clone()),
    };
    engine
        .world
        .workspace
        .tiling
        .insert(spare_key.clone(), TilingMode::Floating);
    let docked_c = |seq: u64| {
        flex_report(
            seq,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, None),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1", "native-a2"], "native-a1"),
            ],
            Some("out-c"),
            "win-a",
        )
    };
    accepted(&mut engine, &docked_c(2));
    assert_eq!(
        engine.logical_ring("out-a").len(),
        2,
        "non-default spare kept at demotion"
    );
    engine
        .world
        .workspace
        .tiling
        .insert(spare_key.clone(), TilingMode::Tiled);
    accepted(&mut engine, &docked_c(3));
    assert_eq!(
        engine.logical_ring("out-a").len(),
        1,
        "cleared ineligibility collapses on the next proved capture"
    );
    assert!(!engine.logical_ring("out-a").contains(&spare_belated));
    assert!(
        !engine
            .world
            .focus
            .last_active_window
            .contains_key(&spare_key),
        "no stale last_active_window entry for the collapsed spare"
    );
}

#[test]
fn retention_po_locked_dock_spare_with_home_seals_atomically() {
    let mut capabilities = primary_only_caps();
    capabilities.native_dynamic_roster = true;
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-s", "out-a", "native-a2", 400, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    assert_eq!(engine.logical_ring("out-a").len(), 2);
    assert_po_proof_seals(engine, capabilities, |generation| {
        flex_report(
            1,
            ("adapter-2", generation),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, None),
                po_fact("win-s", "out-a", "native-a1", 400, None),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1", "native-a2"], "native-a1"),
            ],
            Some("out-c"),
            "win-a",
        )
    });
}

#[test]
fn retention_all_outputs_dock_and_undock_secondary_retains() {
    let capabilities = caps(false);
    // Dock: boot on out-a only, proof adds out-b with the shared row.
    let mut engine = boot_two_native(capabilities.clone());
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let dock = flex_report(
        1,
        ("adapter-2", &grant.generation),
        &["out-a", "out-b"],
        vec![po_fact("win-a", "out-a", "native-1", 8, Some(false))],
        vec![
            ("out-a", vec!["native-1", "native-2"], "native-1"),
            ("out-b", vec!["native-1", "native-2"], "native-1"),
        ],
        None,
        "win-a",
    );
    let reply = accepted(&mut engine, &dock);
    assert!(reply.ready);

    // Undock: boot with out-b holding floating win-b and pinned
    // win-p on native-2, proof drops out-b and both land on out-a
    // at their retained ordinals.
    let mut engine2 = bound_engine(capabilities.clone());
    let mut float_b = float_fact("win-b", "out-b", 1928, 100);
    float_b.suppression_available = Some(true);
    float_b.native_workspace = NativeWorkspaceFact::Value("native-2".to_owned());
    float_b.sticky = Some(false);
    accepted(
        &mut engine2,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-1", 8, Some(false)),
                float_b,
                po_fact("win-p", "out-b", "native-2", 40, Some(true)),
            ],
            vec![
                ("out-a", vec!["native-1", "native-2"], "native-1"),
                ("out-b", vec!["native-1", "native-2"], "native-1"),
            ],
            None,
            "win-a",
        ),
    );
    let winb_original_home = engine2
        .world
        .workspace
        .core_homing(&WindowId("win-b".to_owned()))
        .expect("win-b homed at boot");
    let winb_frame = engine2
        .world
        .staged
        .facts
        .get(&WindowId("win-b".to_owned()))
        .map(|fact| fact.rect)
        .expect("win-b staged fact");
    suspended_engine(&mut engine2);
    let grant2 = resumed(&mut engine2, &capabilities, 2);
    let mut float_b = float_fact("win-b", "out-a", 1928, 100);
    float_b.suppression_available = Some(true);
    float_b.native_workspace = NativeWorkspaceFact::Value("native-2".to_owned());
    float_b.sticky = Some(false);
    let undock = flex_report(
        1,
        ("adapter-2", &grant2.generation),
        &["out-a"],
        vec![
            po_fact("win-a", "out-a", "native-1", 8, Some(false)),
            float_b,
            po_fact("win-p", "out-a", "native-2", 40, Some(true)),
        ],
        vec![("out-a", vec!["native-1", "native-2"], "native-1")],
        None,
        "win-a",
    );
    let reply2 = accepted(&mut engine2, &undock);
    assert!(reply2.ready);
    assert!(
        engine2
            .logical_members_all()
            .contains(&WindowId("win-b".to_owned())),
        "displaced win-b survives AllOutputs undock"
    );
    let home_a = engine2
        .world
        .workspace
        .core_homing(&WindowId("win-a".to_owned()))
        .expect("win-a homed");
    let home_b = engine2
        .world
        .workspace
        .core_homing(&WindowId("win-b".to_owned()))
        .expect("win-b homed");
    assert_ne!(home_a.workspace, home_b.workspace);
    assert_eq!(
        engine2
            .world
            .staged
            .facts
            .get(&WindowId("win-p".to_owned()))
            .map(|fact| fact.sticky),
        Some(Some(true)),
        "pinned win-p survives AllOutputs undock still pinned"
    );
    assert_eq!(
        engine2
            .world
            .staged
            .facts
            .get(&WindowId("win-b".to_owned()))
            .map(|fact| fact.rect),
        Some(winb_frame),
        "floating frame preserved across undock"
    );

    // Replug: out-b returns live; win-b reclaims its original
    // workspace and frame, win-p keeps its pin.
    let mut float_b = float_fact("win-b", "out-b", 1928, 100);
    float_b.suppression_available = Some(true);
    float_b.native_workspace = NativeWorkspaceFact::Value("native-2".to_owned());
    float_b.sticky = Some(false);
    let replug = flex_report(
        2,
        ("adapter-2", &grant2.generation),
        &["out-a", "out-b"],
        vec![
            po_fact("win-a", "out-a", "native-1", 8, Some(false)),
            float_b,
            po_fact("win-p", "out-b", "native-2", 40, Some(true)),
        ],
        vec![
            ("out-a", vec!["native-1", "native-2"], "native-1"),
            ("out-b", vec!["native-1", "native-2"], "native-1"),
        ],
        None,
        "win-a",
    );
    let reply3 = accepted(&mut engine2, &replug);
    assert!(reply3.ready);
    assert_eq!(
        engine2
            .world
            .workspace
            .core_homing(&WindowId("win-b".to_owned())),
        Some(winb_original_home),
        "win-b reclaims its original workspace on replug"
    );
    assert_eq!(
        engine2
            .world
            .staged
            .facts
            .get(&WindowId("win-b".to_owned()))
            .map(|fact| fact.rect),
        Some(winb_frame),
        "floating frame preserved across replug"
    );
    assert_eq!(
        engine2
            .world
            .staged
            .facts
            .get(&WindowId("win-p".to_owned()))
            .map(|fact| fact.sticky),
        Some(Some(true)),
        "pin preserved across undock and replug"
    );
}

#[test]
fn retention_changed_roster_wrong_proofs_seal_atomically() {
    let caps_po = primary_only_caps();
    // Zero surviving outputs (complete swap), windows otherwise exact.
    assert_po_proof_seals(boot_po_undock_primary(), caps_po.clone(), |generation_| {
        flex_report(
            1,
            ("adapter-2", generation_),
            &["out-x", "out-y"],
            vec![
                po_fact("win-a", "out-x", "native-a1", 8, Some(false)),
                po_fact("win-a2", "out-x", "native-a2", 24, Some(false)),
                po_fact("win-p", "out-x", "native-a2", 40, Some(true)),
                po_fact("win-b", "out-x", "native-a1", 1928, Some(false)),
            ],
            vec![
                ("out-x", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-y", vec!["native-a1"], "native-a1"),
            ],
            Some("out-x"),
            "win-a",
        )
    });
    // Displaced window at the wrong workspace ordinal.
    assert_po_proof_seals(boot_po_undock_primary(), caps_po.clone(), |generation_| {
        let mut proof = undock_primary_sole_proof(generation_);
        proof.windows[1].native_workspace = NativeWorkspaceFact::Value("native-a1".to_owned());
        proof
    });
    // Pin gained on a displaced mutable-home window.
    assert_po_proof_seals(boot_po_undock_primary(), caps_po.clone(), |generation_| {
        let mut proof = undock_primary_sole_proof(generation_);
        proof.windows[1].sticky = Some(true);
        proof
    });
    // Pin lost on a displaced pinned lifetime.
    assert_po_proof_seals(boot_po_undock_primary(), caps_po.clone(), |generation_| {
        let mut proof = undock_primary_sole_proof(generation_);
        proof.windows[2].sticky = Some(false);
        proof
    });
    // Pin gained on the masked-static promoted member (no semantic pin).
    assert_po_proof_seals(boot_po_undock_primary(), caps_po.clone(), |generation_| {
        let mut proof = undock_primary_sole_proof(generation_);
        proof.windows[3].sticky = Some(true);
        proof
    });
    // Unreadable pin on the new primary (promoted masked member).
    assert_po_proof_seals(boot_po_undock_primary(), caps_po.clone(), |generation_| {
        let mut proof = undock_primary_sole_proof(generation_);
        proof.windows[3].sticky = None;
        proof
    });
    // Unreadable native workspace on a displaced window.
    assert_po_proof_seals(boot_po_undock_primary(), caps_po.clone(), |generation_| {
        let mut proof = undock_primary_sole_proof(generation_);
        proof.windows[0].native_workspace = NativeWorkspaceFact::Null;
        proof
    });
    // Birth on the sole surviving output.
    assert_po_proof_seals(boot_po_undock_primary(), caps_po.clone(), |generation_| {
        let mut proof = undock_primary_sole_proof(generation_);
        proof
            .windows
            .push(po_fact("win-new", "out-b", "native-a1", 60, Some(false)));
        proof
    });
    // Old multi-row primary surviving a swap to an added primary.
    assert_po_proof_seals(boot_po_undock_primary(), caps_po.clone(), |generation_| {
        flex_report(
            1,
            ("adapter-2", generation_),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, None),
                po_fact("win-a2", "out-a", "native-a2", 24, None),
                po_fact("win-p", "out-a", "native-a1", 40, None),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1", "native-a2"], "native-a1"),
            ],
            Some("out-c"),
            "win-a",
        )
    });
}

#[test]
fn retention_changed_roster_survivor_drift_birth_and_added_rows_seal() {
    let capabilities = primary_only_caps();
    // Boot occupied (out-a primary ring2, out-b static win-b), then
    // dock out-c while depending on which wrong proof is presented.
    let seal_with = |mutate: &dyn Fn(&mut WorldReportV4)| {
        let mut engine = boot_primary_only_occupied(capabilities.clone());
        suspended_engine(&mut engine);
        let grant = resumed(&mut engine, &capabilities, 2);
        let mut proof = flex_report(
            1,
            ("adapter-2", &grant.generation),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a2", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a2"], "native-a2"),
                ("out-c", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        );
        mutate(&mut proof);
        assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
        assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
    };
    // Survivor drift: win-b homed on surviving out-b moves to added out-c.
    seal_with(&|proof| {
        proof.windows[1] = po_fact("win-b", "out-c", "native-a1", 1928, None);
    });
    // Birth on the added secondary.
    seal_with(&|proof| {
        proof
            .windows
            .push(po_fact("win-new", "out-c", "native-a1", 2000, None));
    });
    // Added static secondary with multiple native rows.
    seal_with(&|proof| {
        proof.native[2].native_order = vec!["native-a1".to_owned(), "native-a2".to_owned()];
        proof.native[2].occupancy = vec![
            NativeOccupancy {
                native: "native-a1".to_owned(),
                count: None,
            },
            NativeOccupancy {
                native: "native-a2".to_owned(),
                count: None,
            },
        ];
    });
    // Survivor static secondary with multiple native rows (unchanged primary).
    seal_with(&|proof| {
        proof.native[1].native_order = vec!["native-a2".to_owned(), "native-a1".to_owned()];
        proof.native[1].occupancy = vec![
            NativeOccupancy {
                native: "native-a2".to_owned(),
                count: None,
            },
            NativeOccupancy {
                native: "native-a1".to_owned(),
                count: None,
            },
        ];
    });
    // Unchanged static survivor with an unreadable native token: the
    // static read-back still demands a readable spelling.
    seal_with(&|proof| {
        proof.windows[1].native_workspace = NativeWorkspaceFact::Null;
    });
}

#[test]
fn retention_changed_roster_all_outputs_wrong_ordinal_seals() {
    let capabilities = caps(false);
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-2", 1928, Some(false)),
            ],
            vec![
                ("out-a", vec!["native-1", "native-2"], "native-1"),
                ("out-b", vec!["native-1", "native-2"], "native-1"),
            ],
            None,
            "win-a",
        ),
    );
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    // win-b displaced to out-a but at native-1 instead of its ordinal 1.
    let proof = flex_report(
        1,
        ("adapter-2", &grant.generation),
        &["out-a"],
        vec![
            po_fact("win-a", "out-a", "native-1", 8, Some(false)),
            po_fact("win-b", "out-a", "native-1", 1928, Some(false)),
        ],
        vec![("out-a", vec!["native-1", "native-2"], "native-1")],
        None,
        "win-a",
    );
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);

    // Zero surviving outputs under AllOutputs (no primary rule to
    // catch it): every window displaced with exact ordinal and pin,
    // yet nothing corroborates the proof, so it must still seal.
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-2", 1928, Some(false)),
            ],
            vec![
                ("out-a", vec!["native-1", "native-2"], "native-1"),
                ("out-b", vec!["native-1", "native-2"], "native-1"),
            ],
            None,
            "win-a",
        ),
    );
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let swap = flex_report(
        1,
        ("adapter-2", &grant.generation),
        &["out-x", "out-y"],
        vec![
            po_fact("win-a", "out-x", "native-1", 8, Some(false)),
            po_fact("win-b", "out-x", "native-2", 1928, Some(false)),
        ],
        vec![
            ("out-x", vec!["native-1", "native-2"], "native-1"),
            ("out-y", vec!["native-1", "native-2"], "native-1"),
        ],
        None,
        "win-a",
    );
    assert_eq!(report_rejected(&mut engine, &swap), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
}

#[test]
fn retention_changed_roster_try_resume_prepare_failure_is_atomic() {
    let capabilities = primary_only_caps();
    let mut engine = boot_po_undock_primary();
    suspended_engine(&mut engine);
    let status_before = engine.retention_status();
    let members_before = engine.logical_members_all();
    let failed = engine.try_resume(
        &ResumeRequest::from_handshake(&handshake("adapter-2", capabilities.clone()), 2),
        |_grant| Err::<(), &'static str>("busy"),
    );
    assert_eq!(failed, Err("busy"));
    assert_eq!(engine.retention_phase(), RetentionPhase::Suspended);
    let status_after = engine.retention_status();
    assert_eq!(status_after.generation, status_before.generation);
    assert_eq!(status_after.adapter, status_before.adapter);
    assert_eq!(engine.logical_members_all(), members_before);
    // The suspended session still resumes and proves cleanly afterwards.
    let grant = resumed(&mut engine, &capabilities, 2);
    let proof = undock_primary_sole_proof(&grant.generation.clone());
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready);
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);
}

#[test]
fn retention_changed_roster_displaced_pinned_token_must_be_in_dest_row() {
    let caps_po = primary_only_caps();
    // Externally pinned lifetime (win-p) displaced from removed out-a:
    // a readable token named nowhere in the destination row seals.
    assert_po_proof_seals(boot_po_undock_primary(), caps_po.clone(), |generation_| {
        let mut proof = undock_primary_sole_proof(generation_);
        proof.windows[2].native_workspace = NativeWorkspaceFact::Value("native-zzz".to_owned());
        proof
    });
    // Homed member pinned after homing, then displaced: same rule on
    // the homed-pinned path.
    let mut engine = bound_engine(caps_po.clone());
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-p", "out-a", "native-a2", 24, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    accepted(
        &mut engine,
        &flex_report(
            2,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-p", "out-a", "native-a1", 24, Some(true)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &caps_po, 2);
    let mut proof = flex_report(
        1,
        ("adapter-2", &grant.generation),
        &["out-b"],
        vec![
            po_fact("win-a", "out-b", "native-a1", 8, Some(false)),
            po_fact("win-p", "out-b", "native-zzz", 24, Some(true)),
            po_fact("win-b", "out-b", "native-a1", 1928, Some(false)),
        ],
        vec![("out-b", vec!["native-a1", "native-a2"], "native-a1")],
        Some("out-b"),
        "win-a",
    );
    proof.windows[1].native_workspace = NativeWorkspaceFact::Value("native-zzz".to_owned());
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
}

#[test]
fn retention_readable_recorded_pin_overrides_semantic_on_promotion() {
    // win-b0s lock-time pin was readable (`false` on the secondary):
    // semantic intent must not override it when it emerges on the
    // promoted primary, in either direction.
    let boot = |fresh_sticky: Option<bool>| {
        let capabilities = primary_only_caps();
        let mut engine = bound_engine(capabilities.clone());
        let boot = flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, Some(false)),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        );
        accepted(&mut engine, &boot);
        // Seed semantic intent directly: an intent record against a
        // readable `false` fact would leave a pending sticky flight
        // and make the session resume-ineligible.
        engine
            .world
            .intent
            .restored_sticky
            .insert(WindowId("win-b".to_owned()), true);
        suspended_engine(&mut engine);
        let grant = resumed(&mut engine, &capabilities, 2);
        let mut proof = flex_report(
            1,
            ("adapter-2", &grant.generation),
            &["out-b"],
            vec![
                po_fact("win-a", "out-b", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, fresh_sticky),
            ],
            vec![("out-b", vec!["native-a1", "native-a2"], "native-a1")],
            Some("out-b"),
            "win-a",
        );
        proof.windows[1].sticky = fresh_sticky;
        (engine, proof)
    };
    let (mut engine, proof) = boot(Some(true));
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
    let (mut engine, proof) = boot(Some(false));
    let reply = accepted(&mut engine, &proof);
    assert!(
        reply.ready,
        "recorded readable false decides over semantic true"
    );
}

#[test]
fn retention_unchanged_static_survivor_keeps_baseline_pin_rule() {
    // win-b homed on the static secondary, then pinned readable-true
    // with no semantic intent. Unchanged primary: baseline applies
    // (`true` only with semantic), so fresh `true` seals despite the
    // recorded pin, while fresh `false` still proves.
    let capabilities = primary_only_caps();
    let mut engine = boot_primary_only_occupied(capabilities.clone());
    let mut pinned = primary_fact("win-b", "out-b", "native-a1", 1928);
    pinned.sticky = Some(true);
    accepted(
        &mut engine,
        &primary_only_report(
            2,
            "adapter-1",
            "gen-1",
            vec![primary_fact("win-a", "out-a", "native-a1", 8), pinned],
            "native-a1",
            &["native-a1"],
            "win-a",
        ),
    );
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let mut proof = occupied_secondary_proof(&grant.generation.clone());
    proof.windows[1].sticky = Some(true);
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);

    let mut engine = boot_primary_only_occupied(capabilities.clone());
    let mut pinned = primary_fact("win-b", "out-b", "native-a1", 1928);
    pinned.sticky = Some(true);
    accepted(
        &mut engine,
        &primary_only_report(
            2,
            "adapter-1",
            "gen-1",
            vec![primary_fact("win-a", "out-a", "native-a1", 8), pinned],
            "native-a1",
            &["native-a1"],
            "win-a",
        ),
    );
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let mut proof = occupied_secondary_proof(&grant.generation.clone());
    proof.windows[1].sticky = Some(false);
    let reply = accepted(&mut engine, &proof);
    assert!(
        reply.ready,
        "baseline unchanged-static rule admits readable false"
    );
}

#[test]
fn retention_demoted_static_false_decides_over_semantic_pin() {
    let capabilities = primary_only_caps();
    let mut engine = bound_engine(capabilities.clone());
    let boot = flex_report(
        1,
        ("adapter-1", "gen-1"),
        &["out-a", "out-b"],
        vec![
            po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
            po_fact("win-b", "out-b", "native-a1", 1928, None),
        ],
        vec![
            ("out-a", vec!["native-a1"], "native-a1"),
            ("out-b", vec!["native-a1"], "native-a1"),
        ],
        Some("out-a"),
        "win-a",
    );
    accepted(&mut engine, &boot);
    engine
        .world
        .intent
        .restored_sticky
        .insert(WindowId("win-a".to_owned()), true);
    pop_unbound_trailing_spare(&mut engine, "out-a");
    // A readable recorded `false` decides alone at the demoted
    // static destination: the semantic pin injected above only
    // fills a masked or absent lock-time pin, so a fresh readable
    // `false` proves the demotion.
    let build_proof = |generation: &str, fresh_sticky: Option<bool>| {
        flex_report(
            1,
            ("adapter-2", generation),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, fresh_sticky),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1"], "native-a1"),
            ],
            Some("out-c"),
            "win-a",
        )
    };
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 1);
    let proof = build_proof(&grant.generation.clone(), Some(false));
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready, "recorded false decides over semantic pin");
    assert_eq!(engine.retention_phase(), RetentionPhase::Active);

    // The converse seals: a fresh readable `true` contradicts the
    // recorded `false` even though semantic intent would allow it.
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    engine
        .world
        .intent
        .restored_sticky
        .insert(WindowId("win-a".to_owned()), true);
    pop_unbound_trailing_spare(&mut engine, "out-a");
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 1);
    let proof = build_proof(&grant.generation.clone(), Some(true));
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
}

#[test]
fn retention_demoted_static_unreadable_lock_pin_seals() {
    // Mutable-source window whose lock-time pin was unreadable
    // (`sticky: null` recorded) demoted to a static secondary by an
    // added primary: no fresh pin proves it, sealed either way.
    let capabilities = primary_only_caps();
    let boot = |engine: &mut WorldEngine| {
        accepted(
            engine,
            &flex_report(
                1,
                ("adapter-1", "gen-1"),
                &["out-a", "out-b"],
                vec![
                    po_fact("win-a", "out-a", "native-a1", 8, None),
                    po_fact("win-b", "out-b", "native-a1", 1928, None),
                ],
                vec![
                    ("out-a", vec!["native-a1"], "native-a1"),
                    ("out-b", vec!["native-a1"], "native-a1"),
                ],
                Some("out-a"),
                "win-a",
            ),
        );
        pop_unbound_trailing_spare(engine, "out-a");
    };
    for fresh in [Some(false), None] {
        let mut engine = bound_engine(capabilities.clone());
        boot(&mut engine);
        suspended_engine(&mut engine);
        let grant = resumed(&mut engine, &capabilities, 1);
        let proof = flex_report(
            1,
            ("adapter-2", &grant.generation),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, fresh),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1"], "native-a1"),
            ],
            Some("out-c"),
            "win-a",
        );
        assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
        assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
    }
}

#[test]
fn retention_demoted_static_absent_lock_pin_needs_fresh_false() {
    // No recorded pin entry (held before lock) on a mutable source
    // demoted to static: only a fresh readable `false` proves it.
    let capabilities = primary_only_caps();
    let boot = |engine: &mut WorldEngine| {
        accepted(
            engine,
            &flex_report(
                1,
                ("adapter-1", "gen-1"),
                &["out-a", "out-b"],
                vec![
                    po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                    po_fact("win-b", "out-b", "native-a1", 1928, None),
                ],
                vec![
                    ("out-a", vec!["native-a1"], "native-a1"),
                    ("out-b", vec!["native-a1"], "native-a1"),
                ],
                Some("out-a"),
                "win-a",
            ),
        );
        let mut held = flex_report(
            2,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![po_fact("win-b", "out-b", "native-a1", 1928, None)],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-b",
        );
        held.inventory_complete = false;
        held.held_windows = vec![HeldWindowRow {
            window: WindowId("win-a".to_owned()),
            ordinal: 0,
            output: Some(OutputId("out-a".to_owned())),
            has_native_workspace: true,
            diagnostic: None,
            kind: RowDiagnosticKind::InvalidFact,
        }];
        accepted(engine, &held);
        pop_unbound_trailing_spare(engine, "out-a");
    };
    let proof_for = |generation: &str, fresh: Option<bool>| {
        flex_report(
            1,
            ("adapter-2", generation),
            &["out-a", "out-b", "out-c"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, fresh),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
                ("out-c", vec!["native-a1"], "native-a1"),
            ],
            Some("out-c"),
            "win-a",
        )
    };
    let mut engine = bound_engine(capabilities.clone());
    boot(&mut engine);
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 1);
    let reply = accepted(
        &mut engine,
        &proof_for(&grant.generation.clone(), Some(false)),
    );
    assert!(reply.ready, "absent entry plus fresh false proves demotion");

    let mut engine = bound_engine(capabilities.clone());
    boot(&mut engine);
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 1);
    assert_eq!(
        report_rejected(
            &mut engine,
            &proof_for(&grant.generation.clone(), Some(true))
        ),
        "resume-proof-failed"
    );
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);

    // A fresh unreadable pin proves nothing either: absent entry
    // passes only through a fresh readable `false`.
    let mut engine = bound_engine(capabilities.clone());
    boot(&mut engine);
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 1);
    assert_eq!(
        report_rejected(&mut engine, &proof_for(&grant.generation.clone(), None)),
        "resume-proof-failed"
    );
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
}

#[test]
fn retention_displaced_to_static_survivor_pin_rules() {
    // The removed primary's win-a lands on the surviving static
    // secondary out-c while out-b is promoted: the readable
    // recorded pin decides at that static destination, and an
    // unreadable lock-time pin on the mutable source seals.
    let capabilities = primary_only_caps();
    let boot = |engine: &mut WorldEngine, win_a_sticky: Option<bool>| {
        accepted(
            engine,
            &flex_report(
                1,
                ("adapter-1", "gen-1"),
                &["out-a", "out-b", "out-c"],
                vec![
                    po_fact("win-a", "out-a", "native-a1", 8, win_a_sticky),
                    po_fact("win-a2", "out-a", "native-a2", 24, Some(false)),
                    po_fact("win-b", "out-b", "native-b1", 1928, None),
                    po_fact("win-c", "out-c", "native-c1", 3848, None),
                ],
                vec![
                    ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                    ("out-b", vec!["native-b1"], "native-b1"),
                    ("out-c", vec!["native-c1"], "native-c1"),
                ],
                Some("out-a"),
                "win-a",
            ),
        );
    };
    let proof_for = |generation: &str, fresh: Option<bool>| {
        flex_report(
            1,
            ("adapter-2", generation),
            &["out-b", "out-c"],
            vec![
                po_fact("win-a", "out-c", "native-c1", 8, fresh),
                po_fact("win-a2", "out-b", "native-a2", 24, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, Some(false)),
                po_fact("win-c", "out-c", "native-c1", 3848, None),
            ],
            vec![
                ("out-b", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-c", vec!["native-c1"], "native-c1"),
            ],
            Some("out-b"),
            "win-a2",
        )
    };
    // Readable recorded false plus fresh false proves.
    let mut engine = bound_engine(capabilities.clone());
    boot(&mut engine, Some(false));
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let reply = accepted(
        &mut engine,
        &proof_for(&grant.generation.clone(), Some(false)),
    );
    assert!(reply.ready, "displaced-to-static readable false proves");
    assert_eq!(
        engine
            .world
            .workspace
            .core_homing(&WindowId("win-a".to_owned()))
            .expect("win-a homed")
            .output
            .0,
        "out-c"
    );
    // Fresh true contradicts the readable recorded false: seals.
    let mut engine = bound_engine(capabilities.clone());
    boot(&mut engine, Some(false));
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    assert_eq!(
        report_rejected(
            &mut engine,
            &proof_for(&grant.generation.clone(), Some(true))
        ),
        "resume-proof-failed"
    );
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
    // Unreadable lock-time pin on the mutable source: seals even
    // with a fresh readable false.
    let mut engine = bound_engine(capabilities.clone());
    boot(&mut engine, None);
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    assert_eq!(
        report_rejected(
            &mut engine,
            &proof_for(&grant.generation.clone(), Some(false))
        ),
        "resume-proof-failed"
    );
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
}

#[test]
fn retention_po_sole_survivor_multiworkspace_ring_seals() {
    // Sole survivor promoted to primary with a retained ring above
    // one workspace: ordinal verification is bypassed for a
    // non-mutable source, so the transition must seal outright.
    let capabilities = primary_only_caps();
    let mut engine = boot_po_undock_primary();
    engine
        .world
        .workspace
        .mapping
        .get_mut("out-b")
        .expect("out-b ring")
        .push("ws-extra".to_owned());
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let proof = undock_primary_sole_proof(&grant.generation.clone());
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
}

#[test]
fn retention_all_outputs_locked_return_reclaims_disconnected_output() {
    // AllOutputs uses Shared mode: the disconnected output's ring stays
    // in the mapping rather than entering displacement. Win-b proves on
    // its hosted survivor and reclaims its home when observed back.
    let capabilities = caps(false);
    let identified = |report: &mut WorldReportV4| {
        for screen in &mut report.screens {
            screen.identity.manufacturer = Some("Acme".to_owned());
            screen.identity.model = Some("PanelOne".to_owned());
            screen.identity.serial = Some(format!("serial-{}", screen.output.0));
            screen.identity.connector = Some(format!(
                "DP-{}",
                if screen.output.0 == "out-a" { 1 } else { 2 }
            ));
        }
    };
    let mut engine = bound_engine(capabilities.clone());
    let mut boot = flex_report(
        1,
        ("adapter-1", "gen-1"),
        &["out-a", "out-b"],
        vec![
            po_fact("win-a", "out-a", "native-1", 8, Some(false)),
            po_fact("win-b", "out-b", "native-2", 1928, Some(false)),
        ],
        vec![
            ("out-a", vec!["native-1", "native-2"], "native-1"),
            ("out-b", vec!["native-1", "native-2"], "native-1"),
        ],
        None,
        "win-a",
    );
    identified(&mut boot);
    accepted(&mut engine, &boot);
    let original_home = engine
        .world
        .workspace
        .core_homing(&WindowId("win-b".to_owned()))
        .expect("win-b homed at boot");
    assert_eq!(original_home.output.0, "out-b");
    let mut undock = flex_report(
        2,
        ("adapter-1", "gen-1"),
        &["out-a"],
        vec![
            po_fact("win-a", "out-a", "native-1", 8, Some(false)),
            po_fact("win-b", "out-a", "native-2", 1928, Some(false)),
        ],
        vec![("out-a", vec!["native-1", "native-2"], "native-1")],
        None,
        "win-a",
    );
    identified(&mut undock);
    accepted(&mut engine, &undock);
    assert!(
        engine.world.workspace.displaced.is_empty(),
        "Shared mode registers no DisplacedEntry even with proved identity: {:?}",
        engine.world.workspace.displaced.keys().collect::<Vec<_>>()
    );
    assert_eq!(
        engine
            .world
            .workspace
            .core_homing(&WindowId("win-b".to_owned()))
            .map(|home| (home.output.0, home.workspace.0)),
        Some(("out-a".to_owned(), original_home.workspace.0.clone())),
        "win-b hosted on the survivor at its retained workspace"
    );
    suspended_engine(&mut engine);
    let grant = resumed(&mut engine, &capabilities, 2);
    let mut proof = flex_report(
        1,
        ("adapter-2", &grant.generation),
        &["out-a", "out-b"],
        vec![
            po_fact("win-a", "out-a", "native-1", 8, Some(false)),
            po_fact("win-b", "out-a", "native-2", 1928, Some(false)),
        ],
        vec![
            ("out-a", vec!["native-1", "native-2"], "native-1"),
            ("out-b", vec!["native-1", "native-2"], "native-1"),
        ],
        None,
        "win-a",
    );
    identified(&mut proof);
    let reply = accepted(&mut engine, &proof);
    assert!(reply.ready, "locked return proves with the hosted home");
    let mut back = flex_report(
        2,
        ("adapter-2", &grant.generation),
        &["out-a", "out-b"],
        vec![
            po_fact("win-a", "out-a", "native-1", 8, Some(false)),
            po_fact("win-b", "out-b", "native-2", 1928, Some(false)),
        ],
        vec![
            ("out-a", vec!["native-1", "native-2"], "native-1"),
            ("out-b", vec!["native-1", "native-2"], "native-1"),
        ],
        None,
        "win-a",
    );
    identified(&mut back);
    accepted(&mut engine, &back);
    assert_eq!(
        engine
            .world
            .workspace
            .core_homing(&WindowId("win-b".to_owned())),
        Some(original_home),
        "win-b reclaimed onto its original workspace on the next live capture"
    );
}

#[test]
fn retention_dock_new_primary_rejects_extra_empty_retained_workspace() {
    let capabilities = primary_only_caps();
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &flex_report(
            1,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        ),
    );
    // A third logical row disqualifies the ring, even when both rows
    // after the used workspace are empty. Only [used, spare] can collapse.
    engine
        .world
        .workspace
        .mapping
        .get_mut("out-a")
        .expect("primary ring")
        .push("logical-extra-empty".to_owned());
    suspended_engine(&mut engine);
    assert!(engine.retention_resume_eligible());
    let grant = resumed(&mut engine, &capabilities, 1);
    let proof = flex_report(
        1,
        ("adapter-2", &grant.generation),
        &["out-a", "out-b", "out-c"],
        vec![
            po_fact("win-a", "out-a", "native-a1", 8, None),
            po_fact("win-b", "out-b", "native-a1", 1928, None),
        ],
        vec![
            ("out-a", vec!["native-a1"], "native-a1"),
            ("out-b", vec!["native-a1"], "native-a1"),
            ("out-c", vec!["native-a1"], "native-a1"),
        ],
        Some("out-c"),
        "win-a",
    );
    assert_eq!(report_rejected(&mut engine, &proof), "resume-proof-failed");
    assert_eq!(engine.retention_phase(), RetentionPhase::ProofSealed);
}

#[allow(dead_code)]
fn _unused(_disposition: &BatchDisposition) {}

#[test]
fn resume_refuses_host_owned_false_host() {
    // G5 is deferred for tiler-owned (hostOwned:false) hosts: no
    // snapshot is captured (there is no native roster to rebind), so
    // suspend leaves the engine resume-ineligible and resume refuses
    // outright. Level-triggered visibility does not change this.
    let mut capabilities = caps(false);
    capabilities.host_owned = false;
    capabilities.level_triggered_visibility = true;
    let mut engine = bound_engine(capabilities.clone());
    accepted(
        &mut engine,
        &report_full(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![fact("win-a", "out-a", 8)],
            vec![],
            "win-a",
            None,
            None,
        ),
    );
    assert_eq!(
        engine.retention_status().native_roster,
        None,
        "hostOwned:false captures no native roster snapshot"
    );
    suspended_engine(&mut engine);
    assert!(
        !engine.retention_resume_eligible(),
        "hostOwned:false suspend is not resume-eligible"
    );
    let refused = engine.resume(&ResumeRequest::from_handshake(
        &handshake("adapter-2", capabilities),
        1,
    ));
    assert_eq!(refused, Err("resume-unavailable"));
    assert_eq!(engine.retention_phase(), RetentionPhase::Suspended);
}

#[test]
fn live_row234_primary_removed_b_proved_then_a_returns_static() {
    // Reference row 234, narrowly: A primary [used, clean spare],
    // B static; a capture removes A while proving B primary, and
    // a later capture returns A as static with B still primary.
    // Trace (world_model.rs displacement filter
    // `!self.primary_only_static_output(output)` in `reconcile`):
    // while A is gone it is a primary-only static output (B is the
    // staged authority, or there is none), so the removal filter
    // excludes A from displacement: no DisplacedEntry is minted,
    // A's mapping/bindings/tiling/views stay dormant-preserved,
    // and only B's primary roster adoption happens. A's windows,
    // not presented anywhere while A is away, drop out of
    // membership but stay as Hold(IncompleteInventory) desires on
    // their dormant home. Nothing here issues a native write.
    // On return as static, the clean [used, spare] ring collapses
    // to [used] exactly as in row 235, with no native write for A.
    // Variants: (a) an intermediate capture with A gone and no
    // proved primary, then B proved while A is still gone;
    // (b) the host moves A's windows to B while A is away, then
    // back. Float/layout sentinels: win-fa floats on the used row
    // at rect (100,100,200,200); win-a's allocation and the used
    // row's Tiled mode are recorded at boot and required verbatim
    // after return. The float's effective frame is the boot value
    // (None, untouched) after a main/(a) return, where membership
    // was dropped while away, but is carried as Some(rect) after
    // a (b) return, where membership survived on B.
    let mut capabilities = primary_only_caps();
    capabilities.native_dynamic_roster = true;
    let float_on = |output: &str, x: i32| {
        let mut row = float_fact("win-fa", output, x, 100);
        row.suppression_available = Some(true);
        row.native_workspace = NativeWorkspaceFact::Value("native-a1".to_owned());
        row.sticky = Some(false);
        row
    };
    let boot_report = |seq: u64| {
        flex_report(
            seq,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                float_on("out-a", 100),
                po_fact("win-b", "out-b", "native-a1", 1928, None),
            ],
            vec![
                ("out-a", vec!["native-a1", "native-a2"], "native-a1"),
                ("out-b", vec!["native-a1"], "native-a1"),
            ],
            Some("out-a"),
            "win-a",
        )
    };
    let prove_b_report = |seq: u64, moved: bool| {
        let mut windows = vec![po_fact("win-b", "out-b", "native-a1", 1928, Some(false))];
        if moved {
            windows.insert(0, po_fact("win-a", "out-b", "native-a1", 2000, Some(false)));
            windows.insert(1, float_on("out-b", 2028));
        }
        flex_report(
            seq,
            ("adapter-1", "gen-1"),
            &["out-b"],
            windows,
            vec![("out-b", vec!["native-a1", "native-a2"], "native-a1")],
            Some("out-b"),
            "win-b",
        )
    };
    let return_report = |seq: u64| {
        flex_report(
            seq,
            ("adapter-1", "gen-1"),
            &["out-a", "out-b"],
            vec![
                po_fact("win-a", "out-a", "native-a1", 8, Some(false)),
                float_on("out-a", 100),
                po_fact("win-b", "out-b", "native-a1", 1928, Some(false)),
            ],
            vec![
                ("out-a", vec!["native-a1"], "native-a1"),
                ("out-b", vec!["native-a1", "native-a2"], "native-a1"),
            ],
            Some("out-b"),
            "win-b",
        )
    };
    // Boot sentinels, shared by every variant.
    let boot_engine = |capabilities: &HostCapabilities| {
        let mut engine = bound_engine(capabilities.clone());
        let reply = accepted(&mut engine, &boot_report(1));
        assert!(
            reply.native_creations.is_empty(),
            "boot creates: {:?}",
            reply.native_creations
        );
        let ring_a = engine.logical_ring("out-a");
        assert_eq!(ring_a.len(), 2, "A boots [used, clean spare]: {ring_a:?}");
        let ring_b = engine.logical_ring("out-b");
        assert_eq!(ring_b.len(), 1, "B boots static singleton: {ring_b:?}");
        let home = |engine: &WorldEngine, window: &str| {
            engine
                .world
                .workspace
                .core_homing(&WindowId(window.to_owned()))
        };
        assert_eq!(
            home(&engine, "win-a").map(|key| (key.output.0, key.workspace.0)),
            Some(("out-a".to_owned(), ring_a[0].clone()))
        );
        assert_eq!(
            home(&engine, "win-fa").map(|key| (key.output.0, key.workspace.0)),
            Some(("out-a".to_owned(), ring_a[0].clone()))
        );
        assert_eq!(
            home(&engine, "win-b").map(|key| (key.output.0, key.workspace.0)),
            Some(("out-b".to_owned(), ring_b[0].clone()))
        );
        assert_eq!(
            engine
                .world
                .settlement
                .native_map
                .get(&("out-a".to_owned(), "native-a1".to_owned())),
            Some(&ring_a[0])
        );
        assert_eq!(
            engine
                .world
                .settlement
                .native_map
                .get(&("out-a".to_owned(), "native-a2".to_owned())),
            Some(&ring_a[1])
        );
        assert_eq!(
            engine
                .world
                .workspace
                .tiling
                .get(&crate::session::DomainKey {
                    output: OutputId("out-a".to_owned()),
                    workspace: WorkspaceId(ring_a[0].clone()),
                }),
            Some(&TilingMode::Tiled),
            "used row tiling sentinel"
        );
        let float_desire = reply
            .windows
            .iter()
            .find(|desire| desire.lifetime.0 == "win-fa")
            .expect("win-fa desire at boot");
        assert!(float_desire.floating, "win-fa floats at boot");
        let float_effective = float_desire.effective_frame;
        let win_a_alloc = reply
            .windows
            .iter()
            .find(|desire| desire.lifetime.0 == "win-a")
            .expect("win-a desire at boot")
            .allocation;
        (engine, ring_a, ring_b, win_a_alloc, float_effective)
    };
    let assert_a_dormant = |engine: &WorldEngine, used: &str, spare: &str, label: &str| {
        assert_eq!(
            engine.logical_ring("out-a"),
            vec![used.to_owned(), spare.to_owned()],
            "{label}: A ring dormant-preserved while away"
        );
        assert!(
            engine.world.workspace.displaced.is_empty(),
            "{label}: no displaced entry while A away: {:?}",
            engine.world.workspace.displaced.keys().collect::<Vec<_>>()
        );
        assert_eq!(
            engine
                .world
                .settlement
                .native_map
                .get(&("out-a".to_owned(), "native-a1".to_owned())),
            Some(&used.to_owned()),
            "{label}: A native-a1 binding dormant"
        );
        assert_eq!(
            engine
                .world
                .settlement
                .native_map
                .get(&("out-a".to_owned(), "native-a2".to_owned())),
            Some(&spare.to_owned()),
            "{label}: A native-a2 spare binding dormant"
        );
        assert_eq!(
            engine
                .world
                .workspace
                .views
                .get("out-a")
                .map(String::as_str),
            Some(used),
            "{label}: A view dormant on the used row"
        );
        assert_eq!(
            engine
                .world
                .workspace
                .tiling
                .get(&crate::session::DomainKey {
                    output: OutputId("out-a".to_owned()),
                    workspace: WorkspaceId(spare.to_owned()),
                }),
            Some(&TilingMode::Tiled),
            "{label}: spare tiling dormant"
        );
    };
    let assert_returned =
        |engine: &WorldEngine,
         reply: &crate::world_report::WorldReplyV4,
         used: &str,
         spare: &str,
         b_ring: &[String],
         win_a_alloc: Option<crate::geometry::Rect>,
         expected_float_effective: Option<crate::geometry::Rect>| {
            assert_eq!(
                engine.logical_ring("out-a"),
                vec![used.to_owned()],
                "row 234: returned static A's clean spare collapses"
            );
            assert!(
                engine.world.workspace.displaced.is_empty(),
                "no displaced entry after return: {:?}",
                engine.world.workspace.displaced.keys().collect::<Vec<_>>()
            );
            assert_eq!(
                engine
                    .world
                    .settlement
                    .native_map
                    .get(&("out-a".to_owned(), "native-a1".to_owned())),
                Some(&used.to_owned()),
                "A native-a1 binding kept on return"
            );
            assert!(
                !engine
                    .world
                    .settlement
                    .native_map
                    .contains_key(&("out-a".to_owned(), "native-a2".to_owned())),
                "A native-a2 spare binding dropped on return"
            );
            assert!(
                !engine
                    .world
                    .workspace
                    .tiling
                    .contains_key(&crate::session::DomainKey {
                        output: OutputId("out-a".to_owned()),
                        workspace: WorkspaceId(spare.to_owned()),
                    }),
                "spare tiling entry dropped on return"
            );
            assert_eq!(
                engine
                    .world
                    .workspace
                    .tiling
                    .get(&crate::session::DomainKey {
                        output: OutputId("out-a".to_owned()),
                        workspace: WorkspaceId(used.to_owned()),
                    }),
                Some(&TilingMode::Tiled),
                "used row tiling sentinel survives return"
            );
            assert_eq!(
                engine.logical_ring("out-b"),
                b_ring,
                "B primary ring unchanged by A's return"
            );
            assert!(
                reply.native_creations.is_empty(),
                "collapse/return issues no native creation: {:?}",
                reply.native_creations
            );
            assert!(
                reply.transfers.is_empty(),
                "no transfer on return: {:?}",
                reply.transfers
            );
            assert!(
                reply
                    .transfers
                    .iter()
                    .all(|transfer| transfer.kind != TransferKind::View
                        || transfer.target_output.0 != "out-a"),
                "no native view write for A on return: {:?}",
                reply.transfers
            );
            assert!(
                reply
                    .native_creations
                    .iter()
                    .all(|creation| creation.target_output.0 != "out-a"),
                "no native creation for A on return: {:?}",
                reply.native_creations
            );
            let home = |window: &str| {
                engine
                    .world
                    .workspace
                    .core_homing(&WindowId(window.to_owned()))
                    .map(|key| (key.output.0, key.workspace.0))
            };
            assert_eq!(
                home("win-a"),
                Some(("out-a".to_owned(), used.to_owned())),
                "win-a rehomed on return"
            );
            assert_eq!(
                home("win-fa"),
                Some(("out-a".to_owned(), used.to_owned())),
                "win-fa rehomed on return"
            );
            assert_eq!(
                home("win-b"),
                Some(("out-b".to_owned(), b_ring[0].clone())),
                "win-b keeps its B home"
            );
            let float_desire = reply
                .windows
                .iter()
                .find(|desire| desire.lifetime.0 == "win-fa")
                .expect("win-fa desire after return");
            assert!(float_desire.floating, "win-fa still floats after return");
            assert_eq!(
                float_desire.effective_frame, expected_float_effective,
                "float sentinel frame after return"
            );
            assert_eq!(
                engine
                    .world
                    .staged
                    .facts
                    .get(&WindowId("win-fa".to_owned()))
                    .and_then(|fact| fact.rect),
                Some(crate::geometry::Rect {
                    x: 100,
                    y: 100,
                    w: 200,
                    h: 200
                }),
                "float fact rect survives return"
            );
            assert_eq!(
                reply
                    .windows
                    .iter()
                    .find(|desire| desire.lifetime.0 == "win-a")
                    .expect("win-a desire after return")
                    .allocation,
                win_a_alloc,
                "win-a allocation sentinel survives return"
            );
        };

    // Main: removal capture already proves B.
    let (mut engine, ring_a, ring_b, win_a_alloc, float_effective) = boot_engine(&capabilities);
    let (used, spare) = (ring_a[0].clone(), ring_a[1].clone());
    let reply = accepted(&mut engine, &prove_b_report(2, false));
    assert_a_dormant(&engine, &used, &spare, "main away");
    assert_eq!(
        engine.logical_ring("out-b").len(),
        2,
        "B as primary adopts the full roster while A away"
    );
    let b_ring = engine.logical_ring("out-b");
    assert_eq!(b_ring[0], ring_b[0], "B used row kept through adoption");
    assert!(
        reply.native_creations.is_empty() && reply.transfers.is_empty(),
        "removal/proof issues no native write: creates={:?} transfers={:?}",
        reply.native_creations,
        reply.transfers
    );
    assert!(
        engine
            .world
            .workspace
            .core_homing(&WindowId("win-a".to_owned()))
            .is_none()
            && !engine
                .logical_members_all()
                .contains(&WindowId("win-fa".to_owned())),
        "unpresented A windows leave membership while away"
    );
    let held = reply
        .windows
        .iter()
        .find(|desire| desire.lifetime.0 == "win-fa")
        .expect("win-fa held desire while A away");
    assert_eq!(
        (
            held.output.0.as_str(),
            held.workspace.as_str(),
            held.floating
        ),
        ("out-a", used.as_str(), false),
        "win-fa rides the dormant home as a held desire while away"
    );
    let reply = accepted(&mut engine, &return_report(3));
    assert_returned(
        &engine,
        &reply,
        &used,
        &spare,
        &b_ring,
        win_a_alloc,
        float_effective,
    );
    let reply = accepted(&mut engine, &return_report(4));
    assert_returned(
        &engine,
        &reply,
        &used,
        &spare,
        &b_ring,
        win_a_alloc,
        float_effective,
    );

    // (a) Intermediate: A gone, no proved primary; then B proved
    // while A is still gone; then A returns static.
    let (mut engine, ring_a, _, win_a_alloc, float_effective) = boot_engine(&capabilities);
    let (used, spare) = (ring_a[0].clone(), ring_a[1].clone());
    let reply = accepted(
        &mut engine,
        &flex_report(
            2,
            ("adapter-1", "gen-1"),
            &["out-b"],
            vec![po_fact("win-b", "out-b", "native-a1", 1928, None)],
            vec![("out-b", vec!["native-a1"], "native-a1")],
            None,
            "win-b",
        ),
    );
    assert_a_dormant(&engine, &used, &spare, "(a) intermediate");
    assert_eq!(
        engine.logical_ring("out-b").len(),
        1,
        "(a) no proved primary: B does not adopt the roster yet"
    );
    assert!(
        reply.native_creations.is_empty() && reply.transfers.is_empty(),
        "(a) intermediate issues no native write"
    );
    let reply = accepted(&mut engine, &prove_b_report(3, false));
    assert_a_dormant(&engine, &used, &spare, "(a) then B proved");
    assert_eq!(
        engine.logical_ring("out-b").len(),
        2,
        "(a) B adopts the roster once proved, A still gone"
    );
    let b_ring = engine.logical_ring("out-b");
    assert!(
        reply.native_creations.is_empty() && reply.transfers.is_empty(),
        "(a) proof capture issues no native write for A"
    );
    let reply = accepted(&mut engine, &return_report(4));
    assert_returned(
        &engine,
        &reply,
        &used,
        &spare,
        &b_ring,
        win_a_alloc,
        float_effective,
    );

    // (b) Host moves A's windows to B while A is away, then back.
    let (mut engine, ring_a, ring_b, win_a_alloc, _) = boot_engine(&capabilities);
    let (used, spare) = (ring_a[0].clone(), ring_a[1].clone());
    let reply = accepted(&mut engine, &prove_b_report(2, true));
    assert_a_dormant(&engine, &used, &spare, "(b) away moved");
    assert_eq!(
        engine.logical_ring("out-b").len(),
        2,
        "(b) B adopts the roster while hosting A's windows"
    );
    let b_ring = engine.logical_ring("out-b");
    assert!(
        reply.native_creations.is_empty() && reply.transfers.is_empty(),
        "(b) moved capture issues no native write: creates={:?} transfers={:?}",
        reply.native_creations,
        reply.transfers
    );
    let home = |engine: &WorldEngine, window: &str| {
        engine
            .world
            .workspace
            .core_homing(&WindowId(window.to_owned()))
            .map(|key| (key.output.0, key.workspace.0))
    };
    assert_eq!(
        home(&engine, "win-a"),
        Some(("out-b".to_owned(), ring_b[0].clone())),
        "(b) win-a hosted on B while away"
    );
    assert_eq!(
        home(&engine, "win-fa"),
        Some(("out-b".to_owned(), ring_b[0].clone())),
        "(b) win-fa hosted on B while away"
    );
    let moved_float = reply
        .windows
        .iter()
        .find(|desire| desire.lifetime.0 == "win-fa")
        .expect("win-fa desire while moved");
    assert!(
        moved_float.floating,
        "(b) win-fa still floats while hosted on B"
    );
    assert_eq!(
        moved_float.effective_frame,
        Some(crate::geometry::Rect {
            x: 2028,
            y: 100,
            w: 200,
            h: 200
        }),
        "(b) float frame follows the host move"
    );
    // (b) differs from main/(a) here: membership survived on B,
    // so the float's frame is carried back as an effective frame
    // instead of returning untouched (boot value None).
    let carried_float = Some(crate::geometry::Rect {
        x: 100,
        y: 100,
        w: 200,
        h: 200,
    });
    let reply = accepted(&mut engine, &return_report(3));
    assert_returned(
        &engine,
        &reply,
        &used,
        &spare,
        &b_ring,
        win_a_alloc,
        carried_float,
    );
    let reply = accepted(&mut engine, &return_report(4));
    assert_returned(
        &engine,
        &reply,
        &used,
        &spare,
        &b_ring,
        win_a_alloc,
        carried_float,
    );
}
