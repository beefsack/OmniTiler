//! Sequencer send and close reconciliation, float seams, focus diagnostics, and floating-scope views.

use super::*;

// --- sequencer ordering, attempts, closes ---

fn send_rig() -> Rig {
    rig()
}

#[test]
fn send_roundtrip_actuates_attempts_and_converges_without_remove() {
    let mut rig = send_rig();
    let mut seq = WorldSequencer::bootstrap(ADAPTER, GENERATION).expect("bootstrap");
    let report = seq
        .try_dispatch(
            &rig.state.inputs(),
            Some(&rig.observed),
            &rig.retained,
            &rig.areas,
            1001,
            0,
            None,
            None,
        )
        .expect("dispatch");
    let reply = match seq.deliver(&report) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    match seq.ack(&reply) {
        AckOutcome::Applied(_) => {}
        other => panic!("expected applied, got {other:?}"),
    }
    seq.invalidate();
    // Logical authority: the send target is a core-minted workspace id
    // from the accepted reply (same output, not the source home), never
    // an adapter-invented name.
    let source_ws = reply
        .windows
        .iter()
        .find(|w| w.lifetime.0 == "w1")
        .map(|w| w.workspace.clone())
        .expect("w1 homed");
    let ws2 = reply
        .workspaces
        .iter()
        .find(|row| row.output.0 == rig.out && row.id != source_ws)
        .map(|row| row.id.clone())
        .expect("second workspace");
    let send = WorldCommand::Send {
        window: WindowSubject::Window(WindowId("w1".to_owned())),
        target_output: OutputId(rig.out.clone()),
        target_workspace: WorkspaceId(ws2.clone()),
        follow: false,
    };
    let report = seq
        .try_dispatch(
            &rig.state.inputs(),
            Some(&rig.observed),
            &rig.retained,
            &rig.areas,
            1001,
            0,
            Some(send),
            None,
        )
        .expect("send dispatch");
    let reply = match seq.deliver(&report) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted send, got {other:?}"),
    };
    assert_eq!(
        reply.transfers.len(),
        1,
        "result={:?} transfers={:?} diag={:?}",
        seq.last_command_result(),
        reply.transfers,
        reply.diagnostics
    );
    let op = reply.transfers[0].operation_id.clone();
    match seq.ack(&reply) {
        AckOutcome::Applied(_) => {}
        other => panic!("expected applied, got {other:?}"),
    }

    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    let fresh =
        FreshHost::from_sources(&rig.state.inputs(), &rig.observed, &rig.retained, &captured);
    let mut native = FakeNative::seeded(&fresh);
    let mut diff = HostDiff::new(ADAPTER, GENERATION);
    diff.gate.current_obs = seq.current_obs();
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.membership_writes, 1);
    // The dispatch reports one raw membership attempt (never a verdict):
    // accepted setter with post proof at the target.
    assert_eq!(members.len(), 1);
    let attempt = &members[0];
    assert_eq!(attempt.operation_id, op);
    assert_eq!(attempt.window.0, "w1");
    assert_eq!(
        attempt.disposition,
        MemberDisposition::Called(FrameSetter::Accepted)
    );
    assert_eq!(attempt.post, Some(workspace_ref(&rig.out, &ws2)));
    assert!(views.is_empty());
    diff.gate.note_applied(&reply);
    // The send-stay focus request targets the source survivor after the
    // exact live view is shown: model that native view proof before the
    // second pass so the focus lane validates instead of holding.
    native.views.insert(rig.out.clone(), rig.ws.clone());
    let writes = native.membership_writes;
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(stats.stopped_mid_apply);
    assert_eq!(native.membership_writes, writes);
    // Model the native effect end-to-end: the next capture receipts the
    // arrival and the core can settle on evidence instead of holding
    // against a stale observation.
    rig.state
        .applied_homing
        .insert("w1".to_owned(), (rig.out.clone(), ws2.clone()));
    let before = fingerprint(&rig.state);
    seq.invalidate();
    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    assert!(seq.is_dirty(&captured));
    for item in &members {
        seq.note_member_attempt(item.clone());
    }
    let report = seq
        .try_dispatch(
            &rig.state.inputs(),
            Some(&rig.observed),
            &rig.retained,
            &rig.areas,
            1001,
            0,
            None,
            None,
        )
        .expect("attempt dispatch");
    assert!(report.member_attempts.iter().any(|f| f.operation_id == op));
    let reply2 = match seq.deliver(&report) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    match seq.ack(&reply2) {
        AckOutcome::Applied(receipt) => {
            assert!(
                receipt
                    .members_acked
                    .contains(&(op.clone(), "w1".to_owned()))
            );
        }
        other => panic!("expected applied, got {other:?}"),
    }
    diff.gate.current_obs = seq.current_obs();
    let (stats, members, views) = apply(&mut diff, &reply2, &fresh, &mut native);
    // The arrival receipt settled the transfer: w1 rides homed at the
    // target with no retained transfer. w2 converged in the first pass, and
    // w1 is now on the inactive target workspace, so its hidden frame is
    // not rewritten. Nothing outstanding means no re-proof and no verdict.
    assert!(reply2.transfers.iter().all(|t| t.operation_id != op));
    assert_eq!(stats.membership_writes, 0);
    assert_eq!(stats.view_writes, 0);
    assert_eq!(stats.geometry_writes, 0);
    assert!(!stats.stopped_mid_apply);
    assert!(
        members.is_empty() && views.is_empty(),
        "settled flight re-proves nothing"
    );
    assert!(
        !stats.partial,
        "held={} stopped={} writes={} effects={} focus_req={:?} focus={:?} rows={:?} diag={:?}",
        stats.held,
        stats.stopped_mid_apply,
        stats.geometry_writes + stats.membership_writes + stats.view_writes,
        stats.effects,
        reply2.focus_request,
        stats.focus_dispatch,
        reply2
            .windows
            .iter()
            .map(|row| (
                row.lifetime.0.as_str(),
                row.output.0.as_str(),
                row.workspace.as_str(),
                row.frame_authority,
                row.membership_authority,
                row.effective_frame,
            ))
            .collect::<Vec<_>>(),
        reply2.diagnostics
    );
    assert_eq!(fingerprint(&rig.state), before);
}

#[test]
fn rejection_correlates_to_exact_flight_and_fences_catchup() {
    let rig = rig();
    let mut seq = WorldSequencer::bootstrap(ADAPTER, GENERATION).expect("bootstrap");
    // Rejection correlates to the exact flight: a stale id is a no-op.
    seq.invalidate();
    let report = seq
        .try_dispatch(
            &rig.state.inputs(),
            Some(&rig.observed),
            &rig.retained,
            &rig.areas,
            1001,
            0,
            None,
            None,
        )
        .expect("flight");
    let req = report.request_id.clone();
    assert!(!seq.note_rejected_or_lost(GENERATION, "req-nope"));
    assert!(seq.has_flight());
    assert!(seq.note_rejected_or_lost(GENERATION, &req));
    assert!(!seq.has_flight());
    assert!(seq.in_catchup());
    // While catch-up is pending a command is refused without consumption.
    let before = seq.next_request_seq();
    let send = WorldCommand::Send {
        window: WindowSubject::Window(WindowId("w1".to_owned())),
        target_output: OutputId(rig.out.clone()),
        target_workspace: WorkspaceId(rig.ws.clone()),
        follow: false,
    };
    assert!(matches!(
        seq.try_dispatch(
            &rig.state.inputs(),
            Some(&rig.observed),
            &rig.retained,
            &rig.areas,
            1001,
            0,
            Some(send),
            None,
        ),
        Err(DispatchError::CatchupRequired)
    ));
    assert_eq!(seq.next_request_seq(), before);
}

#[test]
fn close_receipt_prunes_exact_pairs_only() {
    let mut rig = rig();
    let homing = PendingClosed {
        output: DEV1.to_owned(),
        workspace: rig.ws.clone(),
    };
    rig.state
        .pending_closed
        .insert("w9".to_owned(), homing.clone());
    rig.state.pending_closed.insert(
        "w-orphan".to_owned(),
        PendingClosed {
            output: "NOPE".to_owned(),
            workspace: "ws-x".to_owned(),
        },
    );
    let mut seq = WorldSequencer::bootstrap(ADAPTER, GENERATION).expect("bootstrap");
    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    assert_eq!(
        seq.outstanding_closes(&captured).len(),
        2,
        "carried plus unhomed closes stay dirty"
    );
    assert!(seq.is_dirty(&captured));
    let report = seq
        .try_dispatch(
            &rig.state.inputs(),
            Some(&rig.observed),
            &rig.retained,
            &rig.areas,
            1001,
            0,
            None,
            None,
        )
        .expect("dispatch");
    assert!(report.closed.iter().any(|id| id.0 == "w9"));
    let reply = match seq.deliver(&report) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    let receipt = match seq.ack(&reply) {
        AckOutcome::Applied(receipt) => receipt,
        other => panic!("expected applied, got {other:?}"),
    };
    assert_eq!(
        receipt.closed_acked,
        vec![("w9".to_owned(), homing.clone())]
    );
    let mut pending: BTreeMap<String, PendingClosed> = rig.state.pending_closed.clone();
    assert_eq!(
        seq.apply_close_receipt(&mut pending, &receipt),
        vec!["w9".to_owned()]
    );
    // A re-homed entry under the same token no longer matches the receipt.
    pending.insert(
        "w9".to_owned(),
        PendingClosed {
            output: DEV1.to_owned(),
            workspace: "ws-elsewhere".to_owned(),
        },
    );
    assert!(seq.apply_close_receipt(&mut pending, &receipt).is_empty());
    assert!(pending.contains_key("w9"));
    // A receipt held across a generation reset prunes nothing.
    assert!(seq.reset_generation("gen-2"));
    let mut pending: BTreeMap<String, PendingClosed> = rig.state.pending_closed.clone();
    assert!(seq.apply_close_receipt(&mut pending, &receipt).is_empty());
    assert!(pending.contains_key("w9"));
}

#[test]
fn consumed_command_reconciles_without_replay() {
    let rig = send_rig();
    let mut seq = WorldSequencer::bootstrap(ADAPTER, GENERATION).expect("bootstrap");
    let report = seq
        .try_dispatch(
            &rig.state.inputs(),
            Some(&rig.observed),
            &rig.retained,
            &rig.areas,
            1001,
            0,
            None,
            None,
        )
        .expect("dispatch");
    let reply = match seq.deliver(&report) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    match seq.ack(&reply) {
        AckOutcome::Applied(_) => {}
        other => panic!("expected applied, got {other:?}"),
    }
    seq.invalidate();
    // Logical authority: switch to a core-minted workspace id from the
    // accepted reply (same output, not the current view), never an
    // adapter-invented name.
    let current = reply
        .outputs
        .iter()
        .find(|o| o.output.0 == rig.out)
        .and_then(|o| o.logical_view.clone())
        .expect("current view");
    let ws2 = reply
        .workspaces
        .iter()
        .find(|row| row.output.0 == rig.out && row.id != current)
        .map(|row| row.id.clone())
        .expect("second workspace");
    let switch = WorldCommand::SelectWorkspace {
        output: OutputId(rig.out.clone()),
        workspace: WorkspaceId(ws2.clone()),
    };
    let report = seq
        .try_dispatch(
            &rig.state.inputs(),
            Some(&rig.observed),
            &rig.retained,
            &rig.areas,
            1001,
            0,
            Some(switch.clone()),
            None,
        )
        .expect("view dispatch");
    assert_eq!(report.command_seq, Some(1));
    let reply = match seq.deliver(&report) {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted view, got {other:?}"),
    };
    assert!(
        reply
            .transfers
            .iter()
            .any(|t| matches!(t.kind, TransferKind::View)),
        "core retains the view transfer"
    );
    match seq.ack(&reply) {
        AckOutcome::Applied(_) => {}
        other => panic!("expected applied, got {other:?}"),
    }
    // The same consumed command under a fresh request reconciles the
    // observation without re-executing: no new transfer, no replay.
    seq.invalidate();
    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    let resent = seq.assemble(
        &captured,
        seq.next_request_seq(),
        Some(1),
        Some(switch),
        0,
        None,
    );
    match seq.deliver(&resent) {
        WorldOutcome::CommandConsumed(_) => {}
        other => panic!("expected consumed, got {other:?}"),
    }
}

// REQ-FLT-01 through the real sequencer/producer path: a rect-less first
// float of a tiled subject adopts its execution-time frame in place with no
// subject frame write and no jump to the centered fallback; unfloat is a
// fresh admission (never old-slot restoration).
#[test]
fn first_float_in_place_then_fresh_admission_unfloat() {
    use tiler_core::boundary::CoreCommand;
    let rig = rig();
    let mut seq = WorldSequencer::bootstrap(ADAPTER, GENERATION).expect("bootstrap");
    let report = dispatch_obs(&mut seq, &rig, 1001, 1000);
    let booted = seq_deliver(&mut seq, &report);
    seq_ack(&mut seq, &booted);
    // Centered 60% of the 1920x1040 work area: the stale first-float oracle.
    let centered = rect(384, 208, 1152, 624);
    assert_ne!(
        rig.observed[0].visible, centered,
        "capture is not the fallback"
    );

    // Production rect-less ToggleFloat (dispatch.rs float_toggle_command
    // sends None for a tiled subject): core owns placement.
    seq.invalidate();
    let command = WorldCommand::Operation(CoreCommand::ToggleFloat {
        window: WindowSubject::Window(WindowId("w1".to_owned())),
        float_rect: None,
    });
    let report = seq
        .try_dispatch_with_command(
            &rig.state.inputs(),
            Some(&rig.observed),
            &rig.retained,
            &rig.areas,
            1001,
            2000,
            command,
            None,
        )
        .expect("float dispatch");
    assert_eq!(report.command_seq, Some(1));
    let reply = seq_deliver(&mut seq, &report);
    let subject = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "w1")
        .expect("floated row");
    assert!(subject.floating, "subject floats: {subject:?}");
    assert_eq!(
        subject.effective_frame,
        Some(rig.observed[0].visible),
        "first float lands in place at the execution-time capture"
    );
    assert_ne!(
        subject.effective_frame,
        Some(centered),
        "never the centered 60% fallback with a truthful frame"
    );
    assert_eq!(
        subject.frame_authority,
        Auth::Untouched,
        "in-place placement needs no subject frame write: {subject:?}"
    );
    seq_ack(&mut seq, &reply);

    // Unfloat: fresh admission through a rect-less toggle. The subject
    // re-enters tiling at a fresh controlled slot; siblings reflow but the
    // pre-float slot is not restored by construction.
    seq.invalidate();
    let unfloat = WorldCommand::Operation(CoreCommand::ToggleFloat {
        window: WindowSubject::Window(WindowId("w1".to_owned())),
        float_rect: None,
    });
    let report = seq
        .try_dispatch_with_command(
            &rig.state.inputs(),
            Some(&rig.observed),
            &rig.retained,
            &rig.areas,
            1001,
            3000,
            unfloat,
            None,
        )
        .expect("unfloat dispatch");
    assert_eq!(report.command_seq, Some(2));
    let reply = seq_deliver(&mut seq, &report);
    let readmitted = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "w1")
        .expect("readmitted row");
    assert!(!readmitted.floating, "subject re-tiles: {readmitted:?}");
    assert_eq!(
        readmitted.frame_authority,
        Auth::Controlled,
        "fresh admission carries a controlled tile slot: {readmitted:?}"
    );
    let fresh_slot = readmitted.effective_frame.expect("fresh tile slot");
    let sibling_after = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "w2")
        .and_then(|row| row.effective_frame)
        .expect("sibling after unfloat");
    assert_ne!(
        fresh_slot, sibling_after,
        "fresh admission tiles beside the sibling, never overlapping it"
    );
    assert!(
        fresh_slot.x >= 0
            && fresh_slot.y >= 0
            && fresh_slot.x + fresh_slot.w <= 1920
            && fresh_slot.y + fresh_slot.h <= 1040,
        "fresh slot inside the work area: {fresh_slot:?}"
    );
    seq_ack(&mut seq, &reply);
}

// Production float path: the correlated setter receipt spends the write
// token, but an ambiguous placement remains outstanding until native proof.
#[test]
fn float_production_seam_spends_write_token_and_retains_ambiguous_target() {
    use tiler_core::boundary::CoreCommand;
    let mut rig = rig();
    let mut seq = WorldSequencer::bootstrap(ADAPTER, GENERATION).expect("bootstrap");
    let report = dispatch_obs(&mut seq, &rig, 1001, 1000);
    let reply = seq_deliver(&mut seq, &report);
    seq_ack(&mut seq, &reply);
    // Real command: explicit float placement for w1 under a clamping setter.
    let target = rect(10, 10, 400, 300);
    let baseline = rect(0, 0, 800, 600);
    seq.invalidate();
    let command = WorldCommand::Operation(CoreCommand::ToggleFloat {
        window: WindowSubject::Window(WindowId("w1".to_owned())),
        float_rect: Some(target),
    });
    let report = seq
        .try_dispatch_with_command(
            &rig.state.inputs(),
            Some(&rig.observed),
            &rig.retained,
            &rig.areas,
            1001,
            2000,
            command,
            None,
        )
        .expect("float dispatch");
    assert_eq!(report.command_seq, Some(1));
    let reply = seq_deliver(&mut seq, &report);
    let token = reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "w1")
        .and_then(|row| row.frame_operation.clone())
        .expect("core mints the placement token");
    assert_eq!(token, "op-1");
    seq_ack(&mut seq, &reply);
    // Real actuation under a throwing setter: the write may have executed,
    // so the seam reports the ambiguous attempt with the readable preimage
    // and readback but no verdict.
    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    let fresh =
        FreshHost::from_sources(&rig.state.inputs(), &rig.observed, &rig.retained, &captured);
    let mut native = FakeNative::seeded(&fresh);
    native.throw_frame.insert("w1".to_owned());
    let mut diff = HostDiff::new(ADAPTER, GENERATION);
    diff.gate.current_obs = seq.current_obs();
    let mut attempts = Vec::new();
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut native,
        &mut attempts,
        &mut Vec::new(),
        &mut Vec::new(),
        3000,
    );
    // One write: the floated sibling reflows; the throwing placement writes
    // nothing itself.
    assert_eq!(stats.geometry_writes, 1);
    let attempt = attempts
        .iter()
        .find(|attempt| attempt.window.0 == "w1")
        .expect("raw float attempt rides: {attempts:?}");
    assert_eq!(attempt.target, target);
    assert_eq!(attempt.disposition, FrameSetter::Threw);
    assert_eq!(attempt.purpose.operation_id(), Some(token.as_str()));
    assert_eq!(attempt.purpose.prewrite(), Some(baseline));
    assert_eq!(attempt.readback, Some(baseline));
    assert_eq!(attempt.attempt_ms, Some(3000));
    for attempt in &attempts {
        seq.note_frame_attempt(attempt.clone());
    }
    diff.gate.note_applied(&reply);
    sync_observed_from_native(&mut rig, &native);
    // The correlated attempt rides the next report. Core retains the target
    // without a verdict but withholds further write authority.
    seq.invalidate();
    let report2 = dispatch_obs(&mut seq, &rig, 1001, 4000);
    let carried = report2
        .frames
        .iter()
        .find(|attempt| attempt.window.0 == "w1")
        .expect("correlated attempt rides");
    assert_eq!(carried.target, target);
    assert_eq!(carried.purpose.operation_id(), Some(token.as_str()));
    assert_eq!(carried.purpose.prewrite(), Some(baseline));
    let reply2 = seq_deliver(&mut seq, &report2);
    let row = reply2
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "w1")
        .expect("second row");
    assert_eq!(row.effective_frame, Some(target));
    assert_eq!(
        row.frame_operation, None,
        "correlated attempt spends the token"
    );
    assert!(
        reply2.operation_settled.is_empty(),
        "throw proves no outcome"
    );
    seq_ack(&mut seq, &reply2);
    // After acknowledgement, the hold survives without attempt redelivery
    // or fresh write authority.
    seq.invalidate();
    let report3 = dispatch_obs(&mut seq, &rig, 1001, 5000);
    assert!(
        report3.frames.is_empty(),
        "consumed attempt never redelivers: {:?}",
        report3.frames
    );
    let reply3 = seq_deliver(&mut seq, &report3);
    let row = reply3
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "w1")
        .expect("third row");
    assert_eq!(row.effective_frame, Some(target), "hold survives the ack");
    assert_eq!(row.frame_operation, None, "spent token stays withheld");
    assert!(reply3.operation_settled.is_empty());
    seq_ack(&mut seq, &reply3);

    // A later native observation can confirm the original operation even
    // though its write token was withheld across intervening replies.
    native.windows.get_mut("w1").unwrap().frame = Some(target);
    sync_observed_from_native(&mut rig, &native);
    seq.invalidate();
    let report4 = dispatch_obs(&mut seq, &rig, 1001, 6000);
    let reply4 = seq_deliver(&mut seq, &report4);
    assert!(reply4.operation_settled.iter().any(|settled| {
        settled.operation_id == token
            && settled.outcome == tiler_core::world_report::OperationOutcome::FloatFrameProven
    }));
}

fn maximized_facts() -> WindowFacts {
    WindowFacts {
        maximized: true,
        ..plain_facts()
    }
}

#[test]
fn capture_projects_retained_maximized_float_after_observed() {
    // Retained maximized floats (never eligible-observed) still ride
    // capture with their maximized flag and last-known slot, AFTER the
    // observed facts: float-focus candidates keep encounter order
    // (observed then retained), so axis ties break deterministically.
    let mut rig = rig();
    let slot = rect(300, 100, 200, 200);
    rig.state.member_rects.insert("w2".to_owned(), slot);
    rig.state.seed_float(win_key(1002, 2002, "proc-2"));
    rig.observed.retain(|window| window.token == "w1");
    let retained = vec![RetainedRow {
        key: win_key(1002, 2002, "proc-2"),
        token: "w2".to_owned(),
        rect: None,
        maximized: true,
        fullscreen: false,
        facts: Some(maximized_facts()),
    }];
    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &retained,
        &rig.areas,
        1001,
    );
    let order: Vec<&str> = captured
        .windows
        .iter()
        .map(|fact| fact.window.0.as_str())
        .collect();
    assert_eq!(
        order,
        vec!["w1", "w2"],
        "encounter order: observed then retained, got {order:?}"
    );
    let retained_fact = captured
        .windows
        .iter()
        .find(|fact| fact.window.0 == "w2")
        .expect("retained maximized float rides");
    assert!(retained_fact.maximized == Some(true), "{retained_fact:?}");
    assert_eq!(retained_fact.rect, Some(slot), "{retained_fact:?}");
}

#[test]
fn attempted_members_survive_observation_gaps() {
    // At-most-once dispatch fences survive absence/readability gaps and ack
    // loss: pruning retains attempted membership on the live operation
    // alone, never erasing the fence when the fresh baseline misses the
    // lifetime. A possibly-executed write never repeats.
    let rig = rig();
    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    let mut fresh =
        FreshHost::from_sources(&rig.state.inputs(), &rig.observed, &rig.retained, &captured);
    let mut diff = diff_at(7);
    diff.effects.mark_member_attempted("op-1", "w1");
    assert!(diff.effects.is_member_attempted("op-1", "w1"));
    // Gap: fresh baseline misses the lifetime (unreadable/incomplete), but
    // the reply still carries the live operation.
    fresh.baseline.remove("w1");
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.transfers.push(window_transfer(
        "op-1",
        "w1",
        &rig.out,
        "ws-target",
        false,
        false,
    ));
    let mut native = FakeNative::seeded(&fresh);
    let _ = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(
        diff.effects.is_member_attempted("op-1", "w1"),
        "fence survives baseline gap"
    );
}

#[test]
fn hover_trace_changed_tracks_emission_cursor() {
    // Trace-only hover-change oracle: no row has been emitted yet, so the
    // first observation always counts as changed. Recording an emission
    // quiets repeats of the same triple; any hit/focused/FFC transition
    // re-arms. Pure comparison over already-captured values: no native
    // reads, no policy input.
    let mut tracker = super::super::world_diff::DispatchFences::default();
    assert!(tracker.hover_trace_changed(Some("w1"), "w1", true));
    tracker.note_hover_traced(Some("w1".to_owned()), "w1".to_owned(), true);
    assert!(!tracker.hover_trace_changed(Some("w1"), "w1", true));
    // Cursor moved off managed pixels: absent hit is a change, so the
    // no-effect observation still emits and stays distinguishable from
    // idle quiet.
    assert!(tracker.hover_trace_changed(None, "w1", true));
    tracker.note_hover_traced(None, "w1".to_owned(), true);
    assert!(!tracker.hover_trace_changed(None, "w1", true));
    // Focus moved without a hit change, and FFC toggled without either:
    // both re-arm the row.
    assert!(tracker.hover_trace_changed(None, "w2", true));
    assert!(tracker.hover_trace_changed(None, "w1", false));
}

// --- stage 4b FFC focus oracle: dispatched-but-unproven vs no setter ---
//
// The trace oracle must distinguish a focus setter that ran without
// immediate foreground proof from a focus that never dispatched. Both
// read as `effects == 0` with `held > 0`; only the per-effect dispatch
// row separates them. These are offline predicate tests: the FakeNative
// setter dispositions stand in for programmatic refusal, never for live
// foreground behavior.

fn focus_reply(rig: &Rig, id: &str, target: &str) -> WorldReplyV4 {
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.focus_request = Some(focus_request(id, target));
    reply
}

#[test]
fn focus_diag_records_dispatched_but_unproven_with_foreground_false() {
    // Setter refuses yet the immediate foreground read still runs: the row
    // records dispatched=true, setter=refused, foreground=false, so the
    // trace proves the setter ran without proof. Static-hover retry policy
    // is unchanged: at-most-once still holds the effect.
    let rig = rig();
    let (mut diff, fresh, mut native) = warp_rig(&rig);
    native.fail_focus.insert("w1".to_owned());
    let reply = focus_reply(&rig, "ffc-w1", "w1");
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
    assert!(!native.is_foreground("w1"));
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert_eq!(row.id, "ffc-w1");
    assert_eq!(row.target, "w1");
    assert_eq!(row.kind, "explicit-command");
    assert!(row.dispatched);
    assert_eq!(row.setter, "refused");
    // Immediate foreground proof rides even when false: absence of proof
    // is explicit, never an omitted field.
    assert!(!row.foreground);
    assert_eq!(row.hold, Some("foreground-unproven"));
}

#[test]
fn focus_diag_records_throwing_setter_without_foreground_proof() {
    // A throwing setter may still have executed: the row records the throw
    // with foreground=false, never a fabricated refusal or success.
    let rig = rig();
    let (mut diff, fresh, mut native) = warp_rig(&rig);
    native.throw_focus.insert("w1".to_owned());
    let reply = focus_reply(&rig, "ffc-w1", "w1");
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(row.dispatched);
    assert_eq!(row.setter, "threw");
    assert!(!row.foreground);
    assert_eq!(row.hold, Some("foreground-unproven"));
}

#[test]
fn focus_diag_distinguishes_no_setter_hold_from_dispatched() {
    // Held scope never dispatches: dispatched=false with the individual
    // hold reason, so the oracle separates it from the dispatched rows
    // above despite identical aggregate counts.
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    // No live view proof for the target output: switch-before-focus holds
    // before any setter runs.
    let reply = focus_reply(&rig, "ffc-w1", "w1");
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
    assert!(!native.is_foreground("w1"));
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(!row.dispatched);
    assert_eq!(row.setter, "skipped");
    assert!(!row.foreground);
    assert_eq!(row.hold, Some("view-not-shown"));
}

#[test]
fn focus_diag_proven_arrival_carries_no_hold() {
    // The control: a proven focus records dispatched=true, setter=accepted,
    // foreground=true and no hold, so all three oracle states differ.
    let rig = rig();
    let (mut diff, fresh, mut native) = warp_rig(&rig);
    let reply = focus_reply(&rig, "ffc-w1", "w1");
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 1);
    assert!(native.is_foreground("w1"));
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert!(row.dispatched);
    assert_eq!(row.setter, "accepted");
    assert!(row.foreground);
    assert_eq!(row.hold, None);
}

// --- floating-scope standalone views: actuation into Untouched targets ---

/// Standalone view switches into a floating (Untouched) target must still
/// actuate: the core publishes Untouched scope authority for floating
/// workspaces (never frame writes), but the output view still needs the
/// native hide/reveal with truthful read-back proof. The core owns
/// completion over the reported raw attempt plus the staged echo; the seam
/// reports mechanical facts only, never a verdict.
#[test]
fn standalone_view_actuates_into_untouched_floating_target() {
    let rig = rig();
    let ws_float = "ws-float".to_owned();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.views.insert(rig.out.clone(), rig.ws.clone());
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws_float.as_str()),
        ],
    );
    // Core publishes the floating target scope Untouched (never Controlled).
    for status in &mut reply.scopes {
        if status
            .scope
            .covers_workspace(&OutputId(rig.out.clone()), ws_float.as_str())
        {
            status.authority = Auth::Untouched;
        }
    }
    reply.outputs.push(output_row(&rig.out, &ws_float, None));
    reply
        .transfers
        .push(view_transfer("op-float-view", &rig.out, &ws_float));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.view_writes, 1);
    assert!(members.is_empty());
    assert_eq!(views.len(), 1, "one raw attempt rides: {views:?}");
    let attempt = &views[0];
    assert_eq!(attempt.operation_id, "op-float-view");
    assert_eq!(attempt.target_output.0, rig.out);
    assert_eq!(attempt.target_workspace, ws_float);
    assert_eq!(attempt.disposition, FrameSetter::Accepted);
    assert_eq!(attempt.pre.as_deref(), Some(rig.ws.as_str()));
    assert_eq!(attempt.post.as_deref(), Some(ws_float.as_str()));
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(ws_float.as_str())
    );
    // Already shown: no write, no attempt. The core settles from the echo.
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.view_writes, 0);
    assert!(members.is_empty() && views.is_empty());
}

#[test]
fn standalone_view_into_floating_target_keeps_hold_and_refusal_evidence() {
    let rig = rig();
    let ws_float = "ws-float".to_owned();
    // Held scope still blocks: no setter, no attempt, truthful hold.
    let (mut diff, fresh, mut native) = converted(&rig);
    native.views.insert(rig.out.clone(), rig.ws.clone());
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws_float.as_str()),
        ],
    );
    for status in &mut reply.scopes {
        if status
            .scope
            .covers_workspace(&OutputId(rig.out.clone()), ws_float.as_str())
        {
            status.authority = Auth::Hold(CoreHold::Unreadable);
        }
    }
    reply
        .transfers
        .push(view_transfer("op-float-held", &rig.out, &ws_float));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.view_writes, 0);
    assert!(members.is_empty() && views.is_empty());
    assert!(stats.held >= 1);
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(rig.ws.as_str())
    );
    // Held output row still blocks an Untouched scope: incomplete screens
    // never take view switches.
    let (mut diff, fresh, mut native) = converted(&rig);
    native.views.insert(rig.out.clone(), rig.ws.clone());
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws_float.as_str()),
        ],
    );
    for status in &mut reply.scopes {
        if status
            .scope
            .covers_workspace(&OutputId(rig.out.clone()), ws_float.as_str())
        {
            status.authority = Auth::Untouched;
        }
    }
    reply.outputs.push(output_row(
        &rig.out,
        &ws_float,
        Some(CoreHold::IncompleteInventory),
    ));
    reply
        .transfers
        .push(view_transfer("op-float-outheld", &rig.out, &ws_float));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.view_writes, 0);
    assert!(members.is_empty() && views.is_empty());
    assert!(stats.held >= 1);
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(rig.ws.as_str())
    );
    // Gesture barrier still blocks an Untouched scope: no setter mid-gesture.
    let (mut diff, fresh, mut native) = converted(&rig);
    native.views.insert(rig.out.clone(), rig.ws.clone());
    native.gesture = true;
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws_float.as_str()),
        ],
    );
    for status in &mut reply.scopes {
        if status
            .scope
            .covers_workspace(&OutputId(rig.out.clone()), ws_float.as_str())
        {
            status.authority = Auth::Untouched;
        }
    }
    reply.outputs.push(output_row(&rig.out, &ws_float, None));
    reply
        .transfers
        .push(view_transfer("op-float-gesture", &rig.out, &ws_float));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.view_writes, 0);
    assert!(members.is_empty() && views.is_empty());
    assert!(stats.held >= 1);
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(rig.ws.as_str())
    );
    // Explicit refusal reports raw facts (never a verdict) and never
    // repeats: the core holds the parent ambiguous on the miss.
    let (mut diff, fresh, mut native) = converted(&rig);
    native.views.insert(rig.out.clone(), rig.ws.clone());
    native.fail_view.insert(format!("{}/{}", rig.out, ws_float));
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws_float.as_str()),
        ],
    );
    for status in &mut reply.scopes {
        if status
            .scope
            .covers_workspace(&OutputId(rig.out.clone()), ws_float.as_str())
        {
            status.authority = Auth::Untouched;
        }
    }
    reply.outputs.push(output_row(&rig.out, &ws_float, None));
    reply
        .transfers
        .push(view_transfer("op-float-refused", &rig.out, &ws_float));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.view_writes, 0);
    assert!(members.is_empty());
    assert_eq!(views.len(), 1);
    let attempt = &views[0];
    assert_eq!(attempt.operation_id, "op-float-refused");
    assert_eq!(attempt.disposition, FrameSetter::Refused);
    assert_eq!(attempt.pre.as_deref(), Some(rig.ws.as_str()));
    assert_eq!(attempt.post.as_deref(), Some(rig.ws.as_str()));
    assert!(stats.held >= 1);
    let writes = stats.view_writes;
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.view_writes, writes);
    assert!(members.is_empty() && views.is_empty());
}

// --- floating migration/refill views: actuation into Untouched targets ---

/// Migration member rows shared by the floating-target tests below:
/// membership-only desires at the target homing (never allocation, never
/// a frame write), exactly as the core publishes them.
fn migration_member_row(out: &str, ws: &str, token: &str) -> WindowDesire {
    WindowDesire {
        lifetime: WindowId(token.to_owned()),
        output: OutputId(out.to_owned()),
        workspace: ws.to_owned(),
        allocation: None,
        effective_frame: None,
        frame_authority: Auth::Untouched,
        membership_authority: Auth::Controlled,
        floating: false,
        float_origin: None,
        frame_operation: None,
        command_seq: None,
        visibility: None,
        visibility_authority: Auth::Untouched,
        state: Vec::new(),
    }
}

fn migration_reply(out: &str, ws: &str, refill_ws: &str, mig: &str) -> WorldReplyV4 {
    let mut reply = reply_shell(7, 1, &[(out, ws), (out, refill_ws)]);
    reply.transfers.push(TransferTargetV4 {
        operation_id: mig.to_owned(),
        kind: TransferKind::Migration,
        target_output: OutputId(out.to_owned()),
        target_workspace: ws.to_owned(),
        follow: false,
        held: false,
        command_seq: None,
        parent: None,
        detached_destination: None,
    });
    reply.transfers.push(TransferTargetV4 {
        operation_id: format!("{mig}-refill"),
        kind: TransferKind::View,
        target_output: OutputId(out.to_owned()),
        target_workspace: refill_ws.to_owned(),
        follow: false,
        held: false,
        command_seq: None,
        parent: Some(mig.to_owned()),
        detached_destination: None,
    });
    reply
}

/// A floating migration target must not stall the whole migration: with
/// an unheld output and no gesture barrier, members actuate their
/// membership-only moves (never frame writes: `frame_out` stays empty)
/// and the target view actuates, each reporting raw attempts for the
/// core to settle. A held migration still dispatches nothing.
#[test]
fn floating_migration_target_actuates_members_and_view() {
    let rig = rig();
    let ws_target = "ws-float".to_owned();
    let mig = "op-float-mig";
    let (mut diff, fresh, mut native) = converted(&rig);
    native.views.insert(rig.out.clone(), rig.ws.clone());
    let mut reply = migration_reply(&rig.out, &ws_target, &rig.ws, mig);
    for status in &mut reply.scopes {
        if status
            .scope
            .covers_workspace(&OutputId(rig.out.clone()), ws_target.as_str())
        {
            status.authority = Auth::Untouched;
        }
    }
    reply.outputs.push(output_row(&rig.out, &ws_target, None));
    for token in ["w1", "w2"] {
        reply
            .windows
            .push(migration_member_row(&rig.out, &ws_target, token));
    }
    let (_stats, frames, members, views) =
        apply_frames(&mut diff, &reply, &fresh, &mut native, 1000);
    assert!(frames.is_empty(), "no frame writes ride: {frames:?}");
    assert_eq!(members.len(), 2, "both members dispatch: {members:?}");
    for attempt in &members {
        assert_eq!(attempt.operation_id, mig);
        assert_eq!(
            attempt.disposition,
            MemberDisposition::Called(FrameSetter::Accepted)
        );
        assert_eq!(attempt.post, Some(workspace_ref(&rig.out, &ws_target)));
    }
    assert_eq!(
        views.len(),
        2,
        "target view actuates, then the refill follows: {views:?}"
    );
    let target_view = views
        .iter()
        .find(|v| v.operation_id == mig)
        .expect("target attempt");
    assert_eq!(target_view.target_workspace, ws_target);
    assert_eq!(target_view.disposition, FrameSetter::Accepted);
    assert_eq!(target_view.post.as_deref(), Some(ws_target.as_str()));
    assert!(
        views
            .iter()
            .any(|v| v.operation_id == format!("{mig}-refill")),
        "proven target releases the refill in the same pass: {views:?}"
    );
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(rig.ws.as_str()),
        "refill follows the proven target in the same pass"
    );
    // A held migration into the same Untouched target dispatches nothing
    // and reports nothing: the at-most-once fence holds before any setter.
    let (mut diff, fresh, mut native) = converted(&rig);
    native.views.insert(rig.out.clone(), rig.ws.clone());
    let mut reply = migration_reply(&rig.out, &ws_target, &rig.ws, mig);
    for status in &mut reply.scopes {
        if status
            .scope
            .covers_workspace(&OutputId(rig.out.clone()), ws_target.as_str())
        {
            status.authority = Auth::Untouched;
        }
    }
    reply.outputs.push(output_row(&rig.out, &ws_target, None));
    for transfer in &mut reply.transfers {
        if matches!(transfer.kind, TransferKind::Migration) {
            transfer.held = true;
        }
    }
    for token in ["w1", "w2"] {
        reply
            .windows
            .push(migration_member_row(&rig.out, &ws_target, token));
    }
    let (stats, frames, members, views) =
        apply_frames(&mut diff, &reply, &fresh, &mut native, 2000);
    assert!(frames.is_empty());
    assert!(members.is_empty() && views.is_empty());
    assert!(stats.held >= 1);
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(rig.ws.as_str())
    );
}

/// A floating source refill actuates only after the migration target view
/// proves: with the target already shown, the Untouched refill dispatches
/// and reports its raw attempt under its own refill id. While the target
/// view is still unproven (refused here), no refill attempt rides.
#[test]
fn floating_refill_actuates_after_target_view_proof() {
    let rig = rig();
    let ws_target = "ws-float-tgt".to_owned();
    let mig = "op-float-refill-mig";
    // Target already shown: the refill is the only remaining view work.
    let (mut diff, fresh, mut native) = converted(&rig);
    native.views.insert(rig.out.clone(), ws_target.clone());
    let mut reply = migration_reply(&rig.out, &ws_target, &rig.ws, mig);
    for status in &mut reply.scopes {
        if status
            .scope
            .covers_workspace(&OutputId(rig.out.clone()), rig.ws.as_str())
        {
            status.authority = Auth::Untouched;
        }
    }
    reply.outputs.push(output_row(&rig.out, &rig.ws, None));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(members.is_empty());
    assert_eq!(views.len(), 1, "refill attempt rides: {views:?}");
    let attempt = &views[0];
    assert_eq!(attempt.operation_id, format!("{mig}-refill"));
    assert_eq!(attempt.target_workspace, rig.ws);
    assert_eq!(attempt.disposition, FrameSetter::Accepted);
    assert_eq!(attempt.pre.as_deref(), Some(ws_target.as_str()));
    assert_eq!(attempt.post.as_deref(), Some(rig.ws.as_str()));
    assert_eq!(stats.view_writes, 1);
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(rig.ws.as_str())
    );
    // Target refused: the refill waits behind the unproven target view
    // and reports nothing under its own id. The live view names a third
    // workspace so the refill is genuinely unshown (not already-shown).
    let (mut diff, fresh, mut native) = converted(&rig);
    native
        .views
        .insert(rig.out.clone(), "ws-elsewhere".to_owned());
    native
        .fail_view
        .insert(format!("{}/{}", rig.out, ws_target));
    let mut reply = migration_reply(&rig.out, &ws_target, &rig.ws, mig);
    for status in &mut reply.scopes {
        if status
            .scope
            .covers_workspace(&OutputId(rig.out.clone()), rig.ws.as_str())
        {
            status.authority = Auth::Untouched;
        }
    }
    reply.outputs.push(output_row(&rig.out, &ws_target, None));
    reply.outputs.push(output_row(&rig.out, &rig.ws, None));
    for token in ["w1", "w2"] {
        reply
            .windows
            .push(migration_member_row(&rig.out, &ws_target, token));
    }
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(members.len(), 2);
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].operation_id, mig);
    assert_eq!(views[0].disposition, FrameSetter::Refused);
    assert!(
        views
            .iter()
            .all(|v| v.operation_id != format!("{mig}-refill")),
        "refill waits for target proof: {views:?}"
    );
    assert!(stats.held >= 1);
}
