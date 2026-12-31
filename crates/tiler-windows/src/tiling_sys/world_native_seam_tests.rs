#![forbid(unsafe_code)]
//! Production-seam, focus, and receipt regressions over the scripted
//! `LiveNative` actuator.
//!
//! Split from the parent module at the file-size review; shared rig
//! helpers and the scripted natives come from the parent via `use super::*;`.

use super::*;

#[test]
fn production_setter_lie_reports_raw_attempt_without_verdict() {
    let mut env = env_with(101_001);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(101_001, 2001, "proc-1");
    admit_member(&mut env, &key, &ws, "w1", false);
    let frozen = rect(0, 0, 800, 600);
    let observed = vec![observed_for(&key, "w1", frozen, plain_facts())];
    script_live(&key, "w1", frozen, plain_facts());
    // Setter accepts but the frame never moves: the app held its size.
    // The seam reports the mechanical attempt with exact operation
    // correlation and no outcome verdict; the core settles it.
    S_SET_OK.with(|m| m.borrow_mut().insert(key.hwnd, true));
    let (mut diff, fresh) = convert(&env, &observed);
    let mut reply = reply_shell(7, 1, &[(out.as_str(), ws.as_str())]);
    reply
        .windows
        .push(float_row(&out, &ws, "w1", rect(100, 100, 400, 300), "op-1"));
    let mut native = assemble(&mut env, scripted());
    let mut attempts = Vec::new();
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut native,
        &mut attempts,
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    let attempt = &attempts[0];
    assert_eq!(attempt.window.0, "w1");
    assert_eq!(attempt.target, rect(100, 100, 400, 300));
    assert_eq!(
        attempt.disposition,
        tiler_core::world_report::FrameSetter::Accepted
    );
    assert!(matches!(
        &attempt.purpose,
        tiler_core::world_report::FramePurpose::FloatPlacement { operation_id, prewrite: Some(p) }
            if operation_id == "op-1" && *p == frozen
    ));
    assert_eq!(attempt.readback, Some(frozen));
    assert_eq!(stats.geometry_writes, 1);
    assert!(stats.held > 0);
    assert_eq!(S_SET_CALLS.with(|m| m.borrow().len()), 1);
}

#[test]
fn production_explicit_refusal_reports_raw_attempt_without_verdict() {
    let mut env = env_with(102_001);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(102_001, 2002, "proc-2");
    admit_member(&mut env, &key, &ws, "w1", false);
    let frozen = rect(0, 0, 800, 600);
    let observed = vec![observed_for(&key, "w1", frozen, plain_facts())];
    script_live(&key, "w1", frozen, plain_facts());
    // Explicit refusal with an unchanged readable preimage: the seam
    // reports setter, preimage, and readback with no verdict; the core
    // derives the proven refusal from that evidence.
    S_SET_OK.with(|m| m.borrow_mut().insert(key.hwnd, false));
    let (mut diff, fresh) = convert(&env, &observed);
    let mut reply = reply_shell(7, 1, &[(out.as_str(), ws.as_str())]);
    reply
        .windows
        .push(float_row(&out, &ws, "w1", rect(100, 100, 400, 300), "op-1"));
    let mut native = assemble(&mut env, scripted());
    let mut attempts = Vec::new();
    let _stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut native,
        &mut attempts,
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    let attempt = &attempts[0];
    assert_eq!(
        attempt.disposition,
        tiler_core::world_report::FrameSetter::Refused
    );
    assert!(matches!(
        &attempt.purpose,
        tiler_core::world_report::FramePurpose::FloatPlacement { operation_id, prewrite: Some(p) }
            if operation_id == "op-1" && *p == frozen
    ));
    assert_eq!(attempt.readback, Some(frozen));
}

#[test]
fn production_identity_drift_holds_without_receipt() {
    let mut env = env_with(103_001);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(103_001, 2003, "proc-3");
    admit_member(&mut env, &key, &ws, "w1", false);
    let frozen = rect(0, 0, 800, 600);
    let observed = vec![observed_for(&key, "w1", frozen, plain_facts())];
    script_live(&key, "w1", frozen, plain_facts());
    // The HWND recycled under the same number: fresh reads name another pid.
    S_PID.with(|m| m.borrow_mut().insert(key.hwnd, 9999));
    let drifted = {
        let mut w = observed_for(&key, "w1", frozen, plain_facts());
        w.identity.pid = 9999;
        w
    };
    S_OBSERVE.with(|m| m.borrow_mut().insert(key.hwnd, drifted));
    let (mut diff, fresh) = convert(&env, &observed);
    let mut reply = reply_shell(7, 1, &[(out.as_str(), ws.as_str())]);
    reply
        .windows
        .push(float_row(&out, &ws, "w1", rect(100, 100, 400, 300), "op-1"));
    let mut native = assemble(&mut env, scripted());
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut native,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    // The recycled HWND fails the fresh frame read first: narrow hold with
    // no writes and no receipt, never a fabricated frame proof.
    assert!(stats.held > 0, "{stats:?}");
    assert_eq!(stats.geometry_writes, 0);
    assert_eq!(S_SET_CALLS.with(|m| m.borrow().len()), 0);
}

#[test]
fn production_racing_invalidation_stops_before_any_setter() {
    let mut env = env_with(104_001);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(104_001, 2004, "proc-4");
    admit_member(&mut env, &key, &ws, "w1", false);
    let frozen = rect(0, 0, 800, 600);
    let observed = vec![observed_for(&key, "w1", frozen, plain_facts())];
    script_live(&key, "w1", frozen, plain_facts());
    S_HOOK.with(|m| *m.borrow_mut() = true);
    let (mut diff, fresh) = convert(&env, &observed);
    let mut reply = reply_shell(7, 1, &[(out.as_str(), ws.as_str())]);
    reply
        .windows
        .push(float_row(&out, &ws, "w1", rect(100, 100, 400, 300), "op-1"));
    let mut native = assemble(&mut env, scripted());
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut native,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    // Racing input stops the pass before the first setter: no writes and
    // no receipt.
    assert!(stats.stopped_mid_apply, "{stats:?}");
    assert_eq!(stats.geometry_writes, 0);
    assert_eq!(S_SET_CALLS.with(|m| m.borrow().len()), 0);
}

#[test]
fn production_ambiguous_view_arms_at_most_once() {
    let mut env = env_with(105_001);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let ws2 = "ws2".to_owned();
    let key = win_key(105_001, 2005, "proc-5");
    admit_member(&mut env, &key, &ws, "w1", false);
    let frozen = rect(0, 0, 800, 600);
    let observed = vec![observed_for(&key, "w1", frozen, plain_facts())];
    script_live(&key, "w1", frozen, plain_facts());
    let (mut diff, fresh) = convert(&env, &observed);
    let mut reply = reply_shell(
        7,
        1,
        &[(out.as_str(), ws.as_str()), (out.as_str(), ws2.as_str())],
    );
    reply
        .transfers
        .push(tiler_core::world_report::TransferTargetV4 {
            operation_id: "op-view-1".to_owned(),
            kind: TransferKind::View,
            target_output: OutputId(out.clone()),
            target_workspace: ws2.clone(),
            follow: false,
            held: false,
            command_seq: None,
            parent: None,
            detached_destination: None,
        });
    // Uncertain hide leg: the first attempt is ambiguous ...
    S_ADMIT.with(|m| {
        m.borrow_mut()
            .insert(key.hwnd, Err(AdmitOutcome::Uncertain))
    });
    let mut native = assemble(&mut env, scripted());
    // The engine committed ring (production `core_projections`) always
    // contains the commanded target: the synthetic reply bypasses the
    // engine, so the test stages the ring it would have projected.
    native
        .core_rings
        .entry(out.clone())
        .or_default()
        .push(ws2.clone());
    let mut first_members = Vec::new();
    let mut first_views = Vec::new();
    let first_stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut native,
        &mut Vec::new(),
        &mut first_members,
        &mut first_views,
        0,
    );
    assert_eq!(first_stats.held, 1);
    // The uncertain hide leg reports one ambiguous view attempt (never a
    // verdict): the core holds from the raw setter plus unreadable proof.
    assert!(first_members.is_empty());
    assert_eq!(first_views.len(), 1);
    assert_eq!(first_views[0].operation_id, "op-view-1");
    assert_eq!(
        first_views[0].disposition,
        tiler_core::world_report::FrameSetter::Threw
    );
    assert_eq!(S_ADMIT_CALLS.with(|m| m.borrow().len()), 1);
    // ... and the retry never re-dispatches: the spent phase holds
    // silently (no new admit, no new attempt) because no fresh proof
    // retires the ambiguous flight. The live source view cannot prove
    // itself against the desired target here: `read_view` only ever proves
    // the desired view or nothing, so the flight persists until a later
    // pass proves arrival. No proof row is fabricated either way; the
    // admit call count is frozen.
    let mut second_members = Vec::new();
    let mut second_views = Vec::new();
    let second_stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut native,
        &mut Vec::new(),
        &mut second_members,
        &mut second_views,
        0,
    );
    assert!(second_stats.held > 0);
    assert!(second_members.is_empty() && second_views.is_empty());
    assert_eq!(S_ADMIT_CALLS.with(|m| m.borrow().len()), 1);
}

#[test]
fn production_memberless_active_proves_view_by_batch_completion() {
    let mut env = env_with(106_001);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    // Second workspace holds no members; nothing is visible anywhere.
    // Proven prior view exists so the empty batch can complete explicitly.
    let ws2 = "ws2".to_owned();
    env.state.applied_views.insert(out.clone(), ws.clone());
    env.state.applied_views.insert(out.clone(), ws2.clone());
    drop(ws);
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.read_view(&out).as_deref(), Some(ws2.as_str()));
}

#[test]
fn production_drifted_visibility_withholds_homing() {
    let mut env = env_with(107_001);
    let ws = "ws1".to_owned();
    let key = win_key(107_001, 2007, "proc-7");
    admit_member(&mut env, &key, &ws, "w1", true);
    let identity = identity_of(&key);
    env.state.hidden_claims.insert(
        key.clone(),
        super::super::super::HiddenRecord {
            claim: script_claim(key.hwnd, &identity),
            iconic: false,
        },
    );
    let mut native = assemble(&mut env, scripted());
    // Hidden windows still carry live identity plus the lifetime tag.
    S_TAG.with(|m| m.borrow_mut().insert(key.hwnd, "member-tag-1".to_owned()));
    S_IDENT.with(|m| m.borrow_mut().insert(key.hwnd, identity_of(&key)));
    // Cache says hidden but the window reads visible: external reveal drift
    // proves nothing, so homing stays unknown instead of echoing the cache.
    S_VISIBLE.with(|m| m.borrow_mut().insert(key.hwnd));
    assert_eq!(native.read_homing("w1"), None);
    // Genuinely invisible: the claim-backed homing proves.
    S_VISIBLE.with(|m| m.borrow_mut().remove(&key.hwnd));
    drop(native);
    let out = env.state.output_token(DEV1);
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.read_homing("w1"), Some((out, ws.clone())));
}

#[test]
fn production_fullscreen_foreground_vetoes_frame_write() {
    let mut env = env_with(108_001);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(108_001, 2008, "proc-8");
    admit_member(&mut env, &key, &ws, "w1", false);
    let frozen = rect(0, 0, 800, 600);
    let observed = vec![observed_for(&key, "w1", frozen, plain_facts())];
    script_live(&key, "w1", frozen, plain_facts());
    // A live fullscreen foreground arrives after the observation.
    let fg_key = win_key(108_002, 2009, "proc-9");
    let mut fg_facts = plain_facts();
    fg_facts.captionless_fullscreen = true;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            fg_key.hwnd,
            observed_for(&fg_key, "fg", rect(0, 0, 1920, 1080), fg_facts),
        )
    });
    S_FG.with(|m| *m.borrow_mut() = fg_key.hwnd);
    S_PID.with(|m| m.borrow_mut().insert(fg_key.hwnd, fg_key.pid));
    let (mut diff, fresh) = convert(&env, &observed);
    let mut reply = reply_shell(7, 1, &[(out.as_str(), ws.as_str())]);
    reply
        .windows
        .push(float_row(&out, &ws, "w1", rect(100, 100, 400, 300), "op-1"));
    let mut native = assemble(&mut env, scripted());
    let mut members = Vec::new();
    let mut views = Vec::new();
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut native,
        &mut Vec::new(),
        &mut members,
        &mut views,
        0,
    );
    assert!(members.is_empty() && views.is_empty());
    assert_eq!(S_SET_CALLS.with(|m| m.borrow().len()), 0);
    assert!(stats.held > 0, "{stats:?}");
}

#[test]
fn fallback_hide_gate_resamples_foreground_before_write() {
    let mut env = env_with(108_003);
    let key = win_key(108_003, 2008, "proc-8");
    let game = win_key(108_004, 2009, "proc-9");
    let ordinary = win_key(108_005, 2010, "proc-10");
    admit_member(&mut env, &key, "ws1", "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    script_live(&ordinary, "ordinary", rect(0, 0, 800, 600), plain_facts());
    let mut game_facts = plain_facts();
    game_facts.captionless_fullscreen = true;
    script_live(&game, "game", rect(0, 0, 1920, 1080), game_facts);

    let mut native = assemble(&mut env, scripted());
    S_FG_SEQ.with(|seq| *seq.borrow_mut() = vec![ordinary.hwnd, game.hwnd, 108_006]);
    assert!(native.fallback_hide_allowed("w1"));
    assert!(!native.fallback_hide_allowed("w1"), "late fullscreen veto");
    assert!(
        !native.fallback_hide_allowed("w1"),
        "unreadable foreground veto"
    );
}

#[test]
fn memberless_migration_actuates_views_without_members() {
    reset_script();
    let mut state = test_state();
    state.ensure_device(DEV1);
    let ws2 = "ws2".to_owned();
    let out = state.output_token(DEV1);
    // No members anywhere: the migration carries no membership phase, so the
    // target view must still actuate instead of holding forever.
    let fresh = FreshHost {
        baseline: HashMap::new(),
        stored_tags: HashMap::new(),
        views: HashMap::new(),
    };
    let mut native = FakeNative::seeded(&fresh);
    let mut diff = HostDiff::new(ADAPTER, GENERATION);
    diff.gate.current_obs = 7;
    let mut reply = reply_shell(7, 1, &[(out.as_str(), ws2.as_str())]);
    reply
        .transfers
        .push(tiler_core::world_report::TransferTargetV4 {
            operation_id: "op-m1".to_owned(),
            kind: TransferKind::Migration,
            target_output: OutputId(out.clone()),
            target_workspace: ws2.clone(),
            follow: false,
            held: false,
            command_seq: None,
            parent: None,
            detached_destination: None,
        });
    let mut members = Vec::new();
    let mut views = Vec::new();
    let stats = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut native,
        &mut Vec::new(),
        &mut members,
        &mut views,
        0,
    );
    // A memberless migration has no membership phase and actuates one
    // target-view transition, traced with the observed post view.
    assert!(members.is_empty());
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].operation_id, "op-m1");
    assert_eq!(views[0].post.as_deref(), Some(ws2.as_str()));
    assert_eq!(stats.view_writes, 1, "{stats:?}");
    assert!(!stats.stopped_mid_apply);
}

#[test]
fn switch_view_preserves_source_homing_and_activates() {
    let mut env = env_with(110_001);
    let ws1 = "ws1".to_owned();
    let ws2 = "ws2".to_owned();
    let out = env.state.output_token(DEV1);
    let leaving = win_key(110_001, 2101, "proc-21");
    let entering = win_key(110_002, 2102, "proc-22");
    admit_member(&mut env, &leaving, &ws1, "w1", false);
    admit_member(&mut env, &entering, &ws2, "w2", true);
    let identity = identity_of(&entering);
    env.state.hidden_claims.insert(
        entering.clone(),
        super::super::super::HiddenRecord {
            claim: script_claim(entering.hwnd, &identity),
            iconic: false,
        },
    );
    for key in [&leaving, &entering] {
        S_TAG.with(|m| m.borrow_mut().insert(key.hwnd, "member-tag-1".to_owned()));
        S_IDENT.with(|m| m.borrow_mut().insert(key.hwnd, identity_of(key)));
        S_ADMIT.with(|m| {
            m.borrow_mut()
                .insert(key.hwnd, Ok(script_claim(key.hwnd, &identity_of(key))))
        });
        S_HIDE.with(|m| {
            m.borrow_mut()
                .insert(key.hwnd, Ok(script_claim(key.hwnd, &identity_of(key))))
        });
        S_REVEAL.with(|m| m.borrow_mut().insert(key.hwnd, Ok(Revealed::Shown)));
    }
    S_VISIBLE.with(|m| m.borrow_mut().insert(leaving.hwnd));
    // Proven view starts on the source; the core already desires the target.
    env.state.applied_views.insert(out.clone(), ws1.clone());
    let mut native = assemble_with_views(&mut env, scripted(), Some((out.clone(), ws2.clone())));
    assert!(native.switch_view(&out, &ws2).expect("switch"));
    assert!(
        native.hidden_claims.contains_key(&leaving),
        "leaving hides in place"
    );
    assert!(
        !native.hidden_claims.contains_key(&entering),
        "entering reveals"
    );
    S_VISIBLE.with(|m| {
        m.borrow_mut().remove(&leaving.hwnd);
        m.borrow_mut().insert(entering.hwnd);
    });
    assert_eq!(native.read_view(&out).as_deref(), Some(ws2.as_str()));
}

#[test]
fn switch_view_nonactivating_uses_na_claim_lanes() {
    let mut env = env_with(110_021);
    let ws1 = "ws1".to_owned();
    let ws2 = "ws2".to_owned();
    let out = env.state.output_token(DEV1);
    let leaving = win_key(110_021, 2121, "proc-41");
    let entering = win_key(110_022, 2122, "proc-42");
    admit_member(&mut env, &leaving, &ws1, "w1", false);
    admit_member(&mut env, &entering, &ws2, "w2", true);
    let identity = identity_of(&entering);
    env.state.hidden_claims.insert(
        entering.clone(),
        super::super::super::HiddenRecord {
            claim: script_claim(entering.hwnd, &identity),
            iconic: false,
        },
    );
    for key in [&leaving, &entering] {
        S_TAG.with(|m| m.borrow_mut().insert(key.hwnd, "member-tag-1".to_owned()));
        S_IDENT.with(|m| m.borrow_mut().insert(key.hwnd, identity_of(key)));
        S_ADMIT.with(|m| {
            m.borrow_mut()
                .insert(key.hwnd, Ok(script_claim(key.hwnd, &identity_of(key))))
        });
        S_HIDE.with(|m| {
            m.borrow_mut()
                .insert(key.hwnd, Ok(script_claim(key.hwnd, &identity_of(key))))
        });
        S_REVEAL.with(|m| m.borrow_mut().insert(key.hwnd, Ok(Revealed::Shown)));
    }
    S_VISIBLE.with(|m| m.borrow_mut().insert(leaving.hwnd));
    env.state.applied_views.insert(out.clone(), ws1.clone());
    let mut prims = scripted();
    prims.batch_hide_claims = |_, _, requests, _ctx| {
        requests
            .iter()
            .map(|req| {
                if req.mode == VisibilityMode::PumpedShowAsync {
                    BatchHideOutcome::PostFailed
                } else {
                    S_VISIBLE.with(|m| m.borrow_mut().remove(&req.claim.hwnd));
                    BatchHideOutcome::Confirmed(req.claim.clone())
                }
            })
            .collect()
    };
    let mut native = assemble_with_views(&mut env, prims, Some((out.clone(), ws2.clone())));
    assert_eq!(native.switch_view(&out, &ws2), Ok(false));
    assert!(!native.hidden_claims.contains_key(&leaving));
    assert_eq!(native.switch_view_nonactivating(&out, &ws2), Ok(true));
    assert!(native.hidden_claims.contains_key(&leaving));
    assert!(!native.hidden_claims.contains_key(&entering));
}

#[test]
fn focus_window_refuses_during_move_size() {
    let mut env = env_with(110_031);
    let ws1 = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_031, 2131, "proc-51");
    admit_member(&mut env, &key, &ws1, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out.clone(), ws1.clone());
    S_MOVE_SIZE.with(|m| m.borrow_mut().insert(key.hwnd, Some(true)));
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.focus_window("w1"), Ok(false));
    S_MOVE_SIZE.with(|m| m.borrow_mut().insert(key.hwnd, None));
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.focus_window("w1"), Ok(false));
    S_MOVE_SIZE.with(|m| m.borrow_mut().insert(key.hwnd, Some(false)));
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(key.hwnd, true));
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.focus_window("w1"), Ok(true));
}

/// Async activation without any barrier: the accepted setter only posts
/// (no foreground flip), so the immediate proof honestly stays unproven
/// with exactly one setter call. No blocking, timeout, or retry: the
/// diff-level in-flight tracking owns any later landing, and only a fresh
/// independent foreground read proves arrival.
#[test]
fn focus_window_accepted_posts_without_landing_or_wait() {
    let mut env = env_with(110_032);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let old = win_key(110_032, 2132, "proc-52");
    let target = win_key(110_033, 2133, "proc-53");
    admit_member(&mut env, &old, &ws, "w1", false);
    admit_member(&mut env, &target, &ws, "w2", false);
    script_live(&old, "w1", rect(0, 0, 800, 600), plain_facts());
    script_live(&target, "w2", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_FG.with(|m| *m.borrow_mut() = old.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    let mut prims = scripted();
    // Accepted setter posts only: records without flipping foreground.
    prims.focus = |hwnd| {
        S_FOCUS_CALLS.with(|m| m.borrow_mut().push(hwnd));
        S_FOCUS_OK.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(true))
    };
    let mut native = assemble(&mut env, prims);
    assert_eq!(native.focus_window("w2"), Ok(true));
    assert_eq!(
        S_FOCUS_CALLS.with(|m| m.borrow().clone()),
        vec![target.hwnd]
    );
    assert!(!native.is_foreground("w2"));
    assert!(native.is_foreground("w1"));
}

/// Post-setter identity drift stays ambiguous: a same-HWND recycle across
/// the setter call reads `Err`, never accepted on the stale identity.
#[test]
fn focus_window_post_setter_recycle_is_ambiguous() {
    let mut env = env_with(110_051);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let old = win_key(110_051, 2151, "proc-71");
    let target = win_key(110_052, 2152, "proc-72");
    admit_member(&mut env, &old, &ws, "w1", false);
    admit_member(&mut env, &target, &ws, "w2", false);
    script_live(&old, "w1", rect(0, 0, 800, 600), plain_facts());
    script_live(&target, "w2", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_FG.with(|m| *m.borrow_mut() = old.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    let mut prims = scripted();
    prims.focus = |hwnd| {
        S_FOCUS_CALLS.with(|m| m.borrow_mut().push(hwnd));
        S_PID.with(|m| m.borrow_mut().insert(hwnd, 9999));
        S_FOCUS_OK.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(true))
    };
    let mut native = assemble(&mut env, prims);
    assert_eq!(native.focus_window("w2"), Err(()));
    assert_eq!(S_FOCUS_CALLS.with(|m| m.borrow().len()), 1);
    assert!(!native.is_foreground("w2"));
}

/// Raw primitive return stays visible past post-setter fences: an accepted
/// primitive followed by same-HWND identity drift reports wrapper `Err`
/// with `native_return: Some(true)`, so the trace distinguishes native
/// acceptance from the wrapper fence. An early veto reports
/// `native_return: None`.
#[test]
fn focus_diag_native_return_survives_post_setter_fence() {
    let mut env = env_with(110_111);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let old = win_key(110_111, 2211, "proc-91");
    let target = win_key(110_112, 2212, "proc-92");
    admit_member(&mut env, &old, &ws, "w1", false);
    admit_member(&mut env, &target, &ws, "w2", false);
    script_live(&old, "w1", rect(0, 0, 800, 600), plain_facts());
    script_live(&target, "w2", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_FG.with(|m| *m.borrow_mut() = old.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    let mut prims = scripted();
    prims.focus = |hwnd| {
        S_FOCUS_CALLS.with(|m| m.borrow_mut().push(hwnd));
        S_PID.with(|m| m.borrow_mut().insert(hwnd, 9999));
        S_FOCUS_OK.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(true))
    };
    let mut native = assemble(&mut env, prims);
    let (outcome, diag) = native.focus_window_traced("w2");
    assert_eq!(outcome, Err(()));
    assert!(diag.primitive_called);
    assert_eq!(diag.native_return, Some(true));
    assert!(
        diag.call_mono_ms
            .is_some_and(|call| diag.ret_mono_ms.is_some_and(|ret| call <= ret))
    );
    // Early veto never runs the primitive: no raw return exists.
    let mut env = env_with(110_113);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_113, 2213, "proc-93");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_MOVE_SIZE.with(|m| m.borrow_mut().insert(key.hwnd, Some(true)));
    let mut native = assemble(&mut env, scripted());
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.native_return, None);
    S_MOVE_SIZE.with(|m| m.borrow_mut().remove(&key.hwnd));
}

/// D4.1: ordinary focus is one `SetForegroundWindow` attempt settled only
/// by the fresh foreground read-back. `NativePrimitives` carries no input
/// lane at all (the E8 last-input prime was deleted), so nothing
/// synthesizes input before or after the setter, and a setter that does
/// not land is never retried or repaired: the independent read stays
/// false and the raw return rides the trace only. Stamps still bracket
/// strictly the setter.
#[test]
fn focus_is_single_attempt_settled_by_exact_foreground_readback() {
    // Accepted and landed: the exact read proves arrival.
    let mut env = env_with(110_201);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let old = win_key(110_201, 2201, "proc-201");
    let target = win_key(110_202, 2202, "proc-202");
    admit_member(&mut env, &old, &ws, "w1", false);
    admit_member(&mut env, &target, &ws, "w2", false);
    script_live(&old, "w1", rect(0, 0, 800, 600), plain_facts());
    script_live(&target, "w2", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_FG.with(|m| *m.borrow_mut() = old.hwnd);
    let mut prims = scripted();
    prims.focus = |hwnd| {
        S_FOCUS_CALLS.with(|m| m.borrow_mut().push(hwnd));
        S_FG.with(|m| *m.borrow_mut() = hwnd);
        true
    };
    let mut native = assemble(&mut env, prims);
    let (outcome, diag) = native.focus_window_traced("w2");
    assert_eq!(outcome, Ok(true));
    assert_eq!(
        S_FOCUS_CALLS.with(|m| m.borrow().clone()),
        vec![target.hwnd]
    );
    assert!(native.is_foreground("w2"));
    assert!(diag.primitive_called);
    assert_eq!(diag.native_return, Some(true));
    assert!(
        diag.call_mono_ms
            .is_some_and(|call| diag.ret_mono_ms.is_some_and(|ret| call <= ret))
    );

    // Accepted but unlanded: the raw return stays reported, the exact
    // read-back stays false, and exactly one attempt ran (no retry and no
    // synthetic-input repair on the ordinary path).
    let mut env = env_with(110_207);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let old = win_key(110_207, 2207, "proc-207");
    let target = win_key(110_208, 2208, "proc-208");
    admit_member(&mut env, &old, &ws, "w1", false);
    admit_member(&mut env, &target, &ws, "w2", false);
    script_live(&old, "w1", rect(0, 0, 800, 600), plain_facts());
    script_live(&target, "w2", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_FG.with(|m| *m.borrow_mut() = old.hwnd);
    let mut prims = scripted();
    prims.focus = |hwnd| {
        S_FOCUS_CALLS.with(|m| m.borrow_mut().push(hwnd));
        true
    };
    let mut native = assemble(&mut env, prims);
    let (outcome, diag) = native.focus_window_traced("w2");
    assert_eq!(outcome, Ok(true));
    assert_eq!(S_FOCUS_CALLS.with(|m| m.borrow().len()), 1);
    assert!(!native.is_foreground("w2"));
    assert!(diag.primitive_called);
    assert_eq!(diag.native_return, Some(true));
}

/// Safety vetos never reach the setter: a move/size-gated target reports
/// the pre-primitive veto with no primitive detail, while a post-setter
/// identity recycle still reports the honest raw return.
#[test]
fn focus_veto_runs_no_setter_and_keeps_trace_honest() {
    let mut env = env_with(110_204);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_204, 2204, "proc-204");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_MOVE_SIZE.with(|m| m.borrow_mut().insert(key.hwnd, Some(true)));
    let mut native = assemble(&mut env, scripted());
    let (outcome, diag) = native.focus_window_traced("w1");
    assert_eq!(outcome, Ok(false));
    assert!(!diag.primitive_called);
    assert_eq!(diag.native_return, None);
    assert!(S_FOCUS_CALLS.with(|m| m.borrow().is_empty()));
    S_MOVE_SIZE.with(|m| m.borrow_mut().remove(&key.hwnd));

    let mut env = env_with(110_205);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let old = win_key(110_205, 2205, "proc-205");
    let target = win_key(110_206, 2206, "proc-206");
    admit_member(&mut env, &old, &ws, "w1", false);
    admit_member(&mut env, &target, &ws, "w2", false);
    script_live(&old, "w1", rect(0, 0, 800, 600), plain_facts());
    script_live(&target, "w2", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_FG.with(|m| *m.borrow_mut() = old.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    let mut prims = scripted();
    prims.focus = |hwnd| {
        S_FOCUS_CALLS.with(|m| m.borrow_mut().push(hwnd));
        S_PID.with(|m| m.borrow_mut().insert(hwnd, 9999));
        S_FOCUS_OK.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(true))
    };
    let mut native = assemble(&mut env, prims);
    let (outcome, diag) = native.focus_window_traced("w2");
    assert_eq!(outcome, Err(()));
    assert!(diag.primitive_called);
    assert_eq!(diag.native_return, Some(true));
    assert_eq!(S_FOCUS_CALLS.with(|m| m.borrow().len()), 1);
}

/// Refused setter reports an honest `Ok(false)`: nothing was posted and
/// the immediate proof stays false.
#[test]
fn focus_window_refused_setter_reports_refusal() {
    let mut env = env_with(110_034);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_034, 2134, "proc-54");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(key.hwnd, false));
    let mut prims = scripted();
    prims.focus = |hwnd| {
        S_FOCUS_CALLS.with(|m| m.borrow_mut().push(hwnd));
        S_FOCUS_OK.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(true))
    };
    let mut native = assemble(&mut env, prims);
    assert_eq!(native.focus_window("w1"), Ok(false));
    assert!(!native.is_foreground("w1"));
}

/// Accepted but unlanded: the async request may still land later, so the
/// accepted setter reports `Ok(true)` while the independent proof
/// honestly stays false. No convergence is claimed and nothing waits.
#[test]
fn focus_window_hung_target_keeps_accepted_without_proof() {
    let mut env = env_with(110_035);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let old = win_key(110_035, 2135, "proc-55");
    let target = win_key(110_036, 2136, "proc-56");
    admit_member(&mut env, &old, &ws, "w1", false);
    admit_member(&mut env, &target, &ws, "w2", false);
    script_live(&old, "w1", rect(0, 0, 800, 600), plain_facts());
    script_live(&target, "w2", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_FG.with(|m| *m.borrow_mut() = old.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    let mut prims = scripted();
    prims.focus = |hwnd| {
        S_FOCUS_CALLS.with(|m| m.borrow_mut().push(hwnd));
        S_FOCUS_OK.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(true))
    };
    let mut native = assemble(&mut env, prims);
    assert_eq!(native.focus_window("w2"), Ok(true));
    assert!(!native.is_foreground("w2"));
    assert!(native.is_foreground("w1"));
}

/// Competitor holds foreground: the accepted setter reports `Ok(true)`
/// with an honest unproven proof. Exactly one setter ran: no refire.
#[test]
fn focus_window_competitor_holds_foreground_without_refire() {
    let mut env = env_with(110_039);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let old = win_key(110_039, 2139, "proc-59");
    let target = win_key(110_040, 2140, "proc-60");
    let foreign_hwnd = 119_999;
    admit_member(&mut env, &old, &ws, "w1", false);
    admit_member(&mut env, &target, &ws, "w2", false);
    script_live(&old, "w1", rect(0, 0, 800, 600), plain_facts());
    script_live(&target, "w2", rect(0, 0, 800, 600), plain_facts());
    // Observable non-fullscreen competitor: the write gate reads a genuine
    // foreground holder (not an unknown veto), so the accepted setter
    // reports `Ok(true)` with an honest unproven proof.
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            foreign_hwnd,
            observed_for(
                &win_key(foreign_hwnd, 2199, "proc-99"),
                "foreign",
                rect(0, 0, 800, 600),
                plain_facts(),
            ),
        )
    });
    S_VISIBLE.with(|m| m.borrow_mut().insert(foreign_hwnd));
    env.state.applied_views.insert(out, ws);
    S_FG.with(|m| *m.borrow_mut() = foreign_hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    let mut prims = scripted();
    prims.focus = |hwnd| {
        S_FOCUS_CALLS.with(|m| m.borrow_mut().push(hwnd));
        S_FOCUS_OK.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(true))
    };
    let mut native = assemble(&mut env, prims);
    assert_eq!(native.focus_window("w2"), Ok(true));
    assert_eq!(S_FOCUS_CALLS.with(|m| m.borrow().len()), 1);
    assert!(!native.is_foreground("w2"));
}

/// Late landing without any barrier: the accepted setter stays unproven,
/// the async activation lands later, and a later pass proves arrival by
/// fresh read only. Nothing refires: exactly one setter ran across both
/// passes and no causality is claimed from the first pass's setter.
#[test]
fn focus_window_late_landing_after_unproven_never_replays() {
    let mut env = env_with(110_045);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let old = win_key(110_045, 2145, "proc-65");
    let target = win_key(110_046, 2146, "proc-66");
    admit_member(&mut env, &old, &ws, "w1", false);
    admit_member(&mut env, &target, &ws, "w2", false);
    script_live(&old, "w1", rect(0, 0, 800, 600), plain_facts());
    script_live(&target, "w2", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_FG.with(|m| *m.borrow_mut() = old.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    let mut prims = scripted();
    prims.focus = |hwnd| {
        S_FOCUS_CALLS.with(|m| m.borrow_mut().push(hwnd));
        S_FOCUS_OK.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(true))
    };
    let entry_p1 = S_FG.with(|m| *m.borrow());
    {
        let mut native = assemble(&mut env, prims);
        assert_eq!(native.focus_window("w2"), Ok(true));
        assert!(!native.is_foreground("w2"));
    }
    // The async request lands later with no further setter.
    S_FG.with(|m| *m.borrow_mut() = target.hwnd);
    {
        let mut native = assemble(&mut env, prims);
        let entry_p2 = S_FG.with(|m| *m.borrow());
        assert_ne!(entry_p1, entry_p2);
        assert_eq!(entry_p2, target.hwnd);
        assert!(native.is_foreground("w2"));
        assert!(!native.is_foreground("w1"));
    }
    assert_eq!(S_FOCUS_CALLS.with(|m| m.borrow().len()), 1);
}

/// Same-pid creation drift across the setter call: the HWND is recycled by
/// a new process before the proof read. The full post-setter identity
/// fences fail ambiguous (`Err`) instead of crediting the setter.
#[test]
fn focus_window_same_pid_creation_drift_is_ambiguous() {
    let mut env = env_with(110_047);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let old = win_key(110_047, 2147, "proc-67");
    let target = win_key(110_048, 2148, "proc-68");
    admit_member(&mut env, &old, &ws, "w1", false);
    admit_member(&mut env, &target, &ws, "w2", false);
    script_live(&old, "w1", rect(0, 0, 800, 600), plain_facts());
    script_live(&target, "w2", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_FG.with(|m| *m.borrow_mut() = old.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    let mut prims = scripted();
    prims.focus = |hwnd| {
        S_FOCUS_CALLS.with(|m| m.borrow_mut().push(hwnd));
        S_IDENT.with(|m| {
            if let Some(ident) = m.borrow_mut().get_mut(&hwnd) {
                ident.process_creation = "proc-99".to_owned();
            }
        });
        S_FOCUS_OK.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(true))
    };
    let mut native = assemble(&mut env, prims);
    assert_eq!(native.focus_window("w2"), Err(()));
    assert!(!native.is_foreground("w2"));
}

/// Membership-tag swap across the setter call: the HWND keeps its pid but
/// the live tag no longer matches the stored lifetime. The post-setter
/// lifetime fence fails ambiguous (`Err`) instead of crediting the
/// setter.
#[test]
fn focus_window_member_tag_drift_is_ambiguous() {
    let mut env = env_with(110_049);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let old = win_key(110_049, 2149, "proc-69");
    let target = win_key(110_050, 2150, "proc-70");
    admit_member(&mut env, &old, &ws, "w1", false);
    admit_member(&mut env, &target, &ws, "w2", false);
    script_live(&old, "w1", rect(0, 0, 800, 600), plain_facts());
    script_live(&target, "w2", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    S_FG.with(|m| *m.borrow_mut() = old.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    let mut prims = scripted();
    prims.focus = |hwnd| {
        S_FOCUS_CALLS.with(|m| m.borrow_mut().push(hwnd));
        S_TAG.with(|m| m.borrow_mut().insert(hwnd, "member-tag-9".to_owned()));
        S_FOCUS_OK.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(true))
    };
    let mut native = assemble(&mut env, prims);
    assert_eq!(native.focus_window("w2"), Err(()));
    assert!(!native.is_foreground("w2"));
}

/// Drained foreground-edge resolution: a readable HWND reports its exact
/// live identity (HWND plus PID plus creation), a null HWND reports none,
/// and an unreadable HWND fails closed. Identity only, never causality.
#[test]
fn foreground_identity_of_known_unknown_and_null() {
    use super::super::super::world_diff::ForegroundState;
    let mut env = env_with(110_060);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(110_060, 2160, "proc-80");
    admit_member(&mut env, &key, &ws, "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state.applied_views.insert(out, ws);
    let mut native = assemble(&mut env, scripted());
    match native.foreground_identity_of(key.hwnd) {
        ForegroundState::Known(identity) => {
            assert_eq!(identity.hwnd, key.hwnd);
            assert_eq!(identity.pid, key.pid);
            assert_eq!(identity.creation, key.creation);
        }
        other => panic!("readable HWND must report its identity: {other:?}"),
    }
    assert_eq!(native.foreground_identity_of(0), ForegroundState::None);
    assert_eq!(
        native.foreground_identity_of(999_999),
        ForegroundState::Unknown
    );
}

/// A stale prior hidden claim never authorizes the hidden lane: without
/// a same-pass nonactivating hide of the entry foreground by this
/// actuator instance, even an exact committed claim with fresh
/// non-fullscreen hidden facts still vetoes.
#[test]
fn focus_vetoes_stale_prior_hidden_claim() {
    let mut env = env_with(110_041);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(110_041, 2141, "proc-61");
    let departed = win_key(110_042, 2142, "proc-62");
    admit_member(&mut env, &target, &ws, "w1", false);
    admit_member(&mut env, &departed, &ws, "w2", false);
    script_live(&target, "w1", rect(0, 0, 800, 600), plain_facts());
    // Departure reads hidden: no S_VISIBLE entry, so the visible reader
    // rejects it as Unknown while the hidden reader still sees facts.
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            departed.hwnd,
            observed_for(&departed, "w2", rect(0, 0, 800, 600), plain_facts()),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(departed.hwnd, departed.pid));
    S_IDENT.with(|m| m.borrow_mut().insert(departed.hwnd, identity_of(&departed)));
    S_TAG.with(|m| {
        m.borrow_mut()
            .insert(departed.hwnd, "member-tag-1".to_owned())
    });
    env.state.hidden_claims.insert(
        departed.clone(),
        super::super::super::HiddenRecord {
            claim: valid_claim(departed.hwnd, &identity_of(&departed)),
            iconic: false,
        },
    );
    S_FG.with(|m| *m.borrow_mut() = departed.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    env.state.applied_views.insert(out, ws);
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.focus_window("w1"), Ok(false));
}

/// Same-pass departure passes: the nonactivating switch hides the entry
/// foreground, and the trailing focus reads its fresh hidden facts
/// (positively non-fullscreen) through the same fullscreen plus
/// focus-eligibility predicate.
#[test]
fn focus_succeeds_with_same_pass_hidden_departure() {
    let mut env = env_with(110_045);
    let ws1 = "ws1".to_owned();
    let ws2 = "ws2".to_owned();
    let out = env.state.output_token(DEV1);
    let leaving = win_key(110_045, 2145, "proc-65");
    let entering = win_key(110_046, 2146, "proc-66");
    admit_member(&mut env, &leaving, &ws1, "w1", false);
    admit_member(&mut env, &entering, &ws2, "w2", false);
    env.state.hidden_claims.insert(
        entering.clone(),
        super::super::super::HiddenRecord {
            claim: script_claim(entering.hwnd, &identity_of(&entering)),
            iconic: false,
        },
    );
    script_live(&leaving, "w1", rect(0, 0, 800, 600), plain_facts());
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            entering.hwnd,
            observed_for(&entering, "w2", rect(0, 0, 800, 600), plain_facts()),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(entering.hwnd, entering.pid));
    for key in [&leaving, &entering] {
        S_TAG.with(|m| m.borrow_mut().insert(key.hwnd, "member-tag-1".to_owned()));
        S_IDENT.with(|m| m.borrow_mut().insert(key.hwnd, identity_of(key)));
        S_ADMIT.with(|m| {
            m.borrow_mut()
                .insert(key.hwnd, Ok(script_claim(key.hwnd, &identity_of(key))))
        });
        S_HIDE.with(|m| {
            m.borrow_mut()
                .insert(key.hwnd, Ok(valid_claim(key.hwnd, &identity_of(key))))
        });
        S_REVEAL.with(|m| m.borrow_mut().insert(key.hwnd, Ok(Revealed::Shown)));
    }
    S_FG.with(|m| *m.borrow_mut() = leaving.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(entering.hwnd, true));
    env.state.applied_views.insert(out.clone(), ws1.clone());
    let mut native =
        assemble_with_views(&mut env, moving_prims(), Some((out.clone(), ws2.clone())));
    assert_eq!(native.switch_view_nonactivating(&out, &ws2), Ok(true));
    assert!(native.hidden_claims.contains_key(&leaving));
    assert!(!S_VISIBLE.with(|m| m.borrow().contains(&leaving.hwnd)));
    assert_eq!(native.focus_window("w2"), Ok(true));
}

#[test]
fn staged_hide_releases_only_the_authorized_live_foreground() {
    for (may_release, foreground, releases) in [
        (true, 110_045, true),
        (true, 110_046, false),
        (false, 110_045, false),
    ] {
        let mut env = env_with(110_045);
        let leaving = win_key(110_045, 2145, "proc-65");
        admit_member(&mut env, &leaving, "ws1", "w1", false);
        script_live(&leaving, "w1", rect(0, 0, 800, 600), plain_facts());
        S_FG.with(|m| *m.borrow_mut() = foreground);
        S_ADMIT.with(|m| {
            m.borrow_mut().insert(
                leaving.hwnd,
                Ok(script_claim(leaving.hwnd, &identity_of(&leaving))),
            );
        });
        let mut prims = scripted();
        prims.batch_hide_claims = |_, _, requests, _ctx| {
            requests
                .iter()
                .map(|req| {
                    if req.mode == VisibilityMode::PumpedShowAsync {
                        S_FG.with(|m| *m.borrow_mut() = 0);
                    }
                    BatchHideOutcome::Confirmed(req.claim.clone())
                })
                .collect()
        };
        let mut native = assemble(&mut env, prims);
        assert_eq!(
            native.hide_windows_batch(&[HideBatchItem {
                token: "w1".to_owned(),
                release_foreground: may_release,
                fallback: false,
            }])[0],
            Ok(true)
        );
        assert_eq!(
            (native.prims.foreground)(),
            if releases { 0 } else { foreground }
        );
    }
}

/// Batch hide phase order: bystanders post nonactivating first and
/// the entry-foreground release posts pumped last, inside ONE phase,
/// even when the foreground item is first in input order. Results map
/// back to input order.
#[test]
fn batch_hide_posts_bystanders_before_entry_foreground() {
    let mut env = env_with(110_051);
    let fg_key = win_key(110_051, 2151, "proc-71");
    let bystander = win_key(110_052, 2152, "proc-72");
    let plain = win_key(110_053, 2153, "proc-73");
    for (key, token) in [(&fg_key, "w1"), (&bystander, "w2"), (&plain, "w3")] {
        admit_member(&mut env, key, "ws1", token, false);
        script_live(key, token, rect(0, 0, 800, 600), plain_facts());
        let claim = script_claim(key.hwnd, &identity_of(key));
        S_ADMIT.with(|m| m.borrow_mut().insert(key.hwnd, Ok(claim.clone())));
        S_HIDE.with(|m| m.borrow_mut().insert(key.hwnd, Ok(claim)));
    }
    S_FG.with(|m| *m.borrow_mut() = fg_key.hwnd);
    let mut native = assemble(&mut env, scripted());
    let results = native.hide_windows_batch(&[
        HideBatchItem {
            token: "w1".to_owned(),
            release_foreground: true,
            fallback: false,
        },
        HideBatchItem {
            token: "w2".to_owned(),
            release_foreground: true,
            fallback: false,
        },
        HideBatchItem {
            token: "w3".to_owned(),
            release_foreground: false,
            fallback: false,
        },
    ]);
    assert_eq!(results, vec![Ok(true), Ok(true), Ok(true),]);
    assert_eq!(
        S_BATCH_POSTS.with(|m| m.borrow().clone()),
        vec![
            (bystander.hwnd, VisibilityMode::NonactivatingPos),
            (plain.hwnd, VisibilityMode::NonactivatingPos),
            (fg_key.hwnd, VisibilityMode::PumpedShowAsync),
        ],
        "bystanders first (input order), entry foreground pumped last"
    );
    assert!(native.hidden_claims.contains_key(&fg_key));
    assert!(native.hidden_claims.contains_key(&bystander));
    assert!(native.hidden_claims.contains_key(&plain));
}

/// Fresh hook gate: hook edges pending at the second post settle that
/// item as a pre-post hook interruption without posting it, while the
/// first item (gated clean) already committed in the same phase.
#[test]
fn batch_hide_hook_pending_at_second_post_settles_hook_interrupted() {
    let mut env = env_with(110_061);
    let first = win_key(110_061, 2161, "proc-81");
    let second = win_key(110_062, 2162, "proc-82");
    let unreadable = win_key(110_063, 2163, "proc-83");
    for (key, token) in [(&first, "w1"), (&second, "w2"), (&unreadable, "w3")] {
        admit_member(&mut env, key, "ws1", token, false);
        script_live(key, token, rect(0, 0, 800, 600), plain_facts());
        let claim = script_claim(key.hwnd, &identity_of(key));
        S_ADMIT.with(|m| m.borrow_mut().insert(key.hwnd, Ok(claim.clone())));
        S_HIDE.with(|m| m.borrow_mut().insert(key.hwnd, Ok(claim.clone())));
        // The gate's product classify runs against the fake registry
        // in tests: both windows read admitted under their exact claim.
        crate::product_hide::sys::fake::register(
            key.hwnd,
            crate::product_hide::sys::fake::FakeWindow {
                pid: key.pid,
                process: identity_of(key),
                nonce: Some(claim.tag),
                member_tag: None,
                visible: true,
                iconic: false,
                maximized: false,
                alive: true,
                post_ok: true,
                defer: false,
            },
        );
    }
    S_HOOK_SEQ.with(|m| *m.borrow_mut() = vec![false, false, true, false]);
    let mut prims = scripted();
    prims.batch_hide_claims = s_batch_hide_gated_moving;
    prims.read_topmost = |hwnd| {
        // The third item passes preparation but has unreadable facts at its post gate.
        (hwnd != 110_063 || S_HOOK_SEQ.with(|seq| !seq.borrow().is_empty())).then_some(false)
    };
    let mut native = assemble(&mut env, prims);
    let results = native.hide_windows_batch(&[
        HideBatchItem {
            token: "w1".to_owned(),
            release_foreground: false,
            fallback: false,
        },
        HideBatchItem {
            token: "w2".to_owned(),
            release_foreground: false,
            fallback: false,
        },
        HideBatchItem {
            token: "w3".to_owned(),
            release_foreground: false,
            fallback: false,
        },
    ]);
    crate::product_hide::sys::fake::unregister_all();
    assert_eq!(
        results,
        vec![
            Ok(true),
            Err(BatchVisibilityError::Interrupted),
            Err(BatchVisibilityError::Failed),
        ]
    );
    assert_eq!(
        S_BATCH_POSTS.with(|m| m.borrow().clone()),
        vec![(first.hwnd, VisibilityMode::NonactivatingPos)],
        "only the cleanly gated post ran"
    );
    assert!(native.hidden_claims.contains_key(&first));
    assert!(
        !native.hidden_claims.contains_key(&second),
        "the hook-blocked item never posted or cached"
    );
}

/// Entry hook gate: pending edges at batch entry interrupt every item
/// before any post, cache, or gate evaluation - never ambiguous.
#[test]
fn batch_hide_hook_pending_at_entry_interrupts_all_items() {
    let mut env = env_with(110_063);
    let key = win_key(110_063, 2163, "proc-83");
    admit_member(&mut env, &key, "ws1", "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    let claim = script_claim(key.hwnd, &identity_of(&key));
    S_ADMIT.with(|m| m.borrow_mut().insert(key.hwnd, Ok(claim.clone())));
    S_HIDE.with(|m| m.borrow_mut().insert(key.hwnd, Ok(claim)));
    S_HOOK_SEQ.with(|m| *m.borrow_mut() = vec![true]);
    let mut prims = scripted();
    prims.batch_hide_claims = s_batch_hide_gated_moving;
    let mut native = assemble(&mut env, prims);
    let results = native.hide_windows_batch(&[HideBatchItem {
        token: "w1".to_owned(),
        release_foreground: false,
        fallback: false,
    }]);
    assert_eq!(results, vec![Err(BatchVisibilityError::Interrupted)]);
    assert!(
        S_BATCH_POSTS.with(|m| m.borrow().is_empty()),
        "no post ran behind the entry gate"
    );
    assert!(
        !native.hidden_claims.contains_key(&key),
        "the interrupted item cached nothing"
    );
}

/// Batch `Absent` (proven lifetime end; the durable row was retired
/// by the batch) retires the pre-existing in-session hidden claim
/// for the dead window instead of leaving it cached.
#[test]
fn batch_hide_absent_retires_existing_hidden_claim() {
    let mut env = env_with(110_091);
    let key = win_key(110_091, 2191, "proc-111");
    admit_member(&mut env, &key, "ws1", "w1", false);
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    let mut prims = scripted();
    prims.batch_hide_claims = |_, _, requests, _ctx| vec![BatchHideOutcome::Absent; requests.len()];
    let mut native = assemble(&mut env, prims);
    native.hidden_claims.insert(
        key.clone(),
        crate::tiling_sys::HiddenRecord {
            claim: script_claim(key.hwnd, &identity_of(&key)),
            iconic: false,
        },
    );
    let results = native.hide_windows_batch(&[HideBatchItem {
        token: "w1".to_owned(),
        release_foreground: false,
        fallback: false,
    }]);
    assert_eq!(results, vec![Ok(false)], "absent is a definite refusal");
    assert!(
        !native.hidden_claims.contains_key(&key),
        "dead window's in-session claim retired"
    );
}

/// Fallback veto timing: a fallback hide whose decision-time
/// fullscreen check passed still refuses at the live post gate when
/// a fullscreen foreground arrives before the post (after the bulk
/// ledger commit), while a non-fallback peer posts normally.
#[test]
fn batch_hide_fallback_veto_rechecked_at_post_gate() {
    let mut env = env_with(110_071);
    let first = win_key(110_071, 2171, "proc-91");
    let second = win_key(110_072, 2172, "proc-92");
    let ordinary = win_key(110_073, 2173, "proc-93");
    let game = win_key(110_074, 2174, "proc-94");
    for (key, token) in [(&first, "w1"), (&second, "w2")] {
        admit_member(&mut env, key, "ws1", token, false);
        script_live(key, token, rect(0, 0, 800, 600), plain_facts());
        let claim = script_claim(key.hwnd, &identity_of(key));
        S_ADMIT.with(|m| m.borrow_mut().insert(key.hwnd, Ok(claim.clone())));
        S_HIDE.with(|m| m.borrow_mut().insert(key.hwnd, Ok(claim.clone())));
        crate::product_hide::sys::fake::register(
            key.hwnd,
            crate::product_hide::sys::fake::FakeWindow {
                pid: key.pid,
                process: identity_of(key),
                nonce: Some(claim.tag),
                member_tag: None,
                visible: true,
                iconic: false,
                maximized: false,
                alive: true,
                post_ok: true,
                defer: false,
            },
        );
    }
    script_live(&ordinary, "ordinary", rect(0, 0, 800, 600), plain_facts());
    let mut game_facts = plain_facts();
    game_facts.captionless_fullscreen = true;
    script_live(&game, "game", rect(0, 0, 1920, 1080), game_facts);
    // Decision-time sample sees the ordinary foreground (allowed);
    // every later sample sees the fullscreen game.
    S_FG_SEQ.with(|seq| *seq.borrow_mut() = vec![ordinary.hwnd, game.hwnd, game.hwnd, game.hwnd]);
    let mut prims = scripted();
    prims.batch_hide_claims = s_batch_hide_gated_moving;
    let mut native = assemble(&mut env, prims);
    assert!(
        native.fallback_hide_allowed("w2"),
        "the decision-time veto sample passes"
    );
    let results = native.hide_windows_batch(&[
        HideBatchItem {
            token: "w1".to_owned(),
            release_foreground: false,
            fallback: false,
        },
        HideBatchItem {
            token: "w2".to_owned(),
            release_foreground: false,
            fallback: true,
        },
    ]);
    crate::product_hide::sys::fake::unregister_all();
    assert_eq!(
        results,
        vec![Ok(true), Ok(false),],
        "the late fullscreen foreground refuses the fallback post"
    );
    assert_eq!(
        S_BATCH_POSTS.with(|m| m.borrow().clone()),
        vec![(first.hwnd, VisibilityMode::NonactivatingPos)],
        "only the non-fallback peer posted"
    );
    assert!(native.hidden_claims.contains_key(&first));
    assert!(
        !native.hidden_claims.contains_key(&second),
        "the vetoed fallback item never posted or cached"
    );
}

/// Fresh hook gate on the reveal lane: hook edges pending at the
/// second post settle that item as a pre-post hook interruption
/// without posting it, while the first item revealed in the same
/// phase.
#[test]
fn batch_reveal_hook_pending_at_second_post_settles_hook_interrupted() {
    let mut env = env_with(110_081);
    let first = win_key(110_081, 2181, "proc-101");
    let second = win_key(110_082, 2182, "proc-102");
    for (key, token) in [(&first, "w1"), (&second, "w2")] {
        admit_member(&mut env, key, "ws1", token, false);
        script_live(key, token, rect(0, 0, 800, 600), plain_facts());
        let claim = script_claim(key.hwnd, &identity_of(key));
        S_ADMIT.with(|m| m.borrow_mut().insert(key.hwnd, Ok(claim.clone())));
        S_HIDE.with(|m| m.borrow_mut().insert(key.hwnd, Ok(claim)));
        S_REVEAL.with(|m| m.borrow_mut().insert(key.hwnd, Ok(Revealed::Shown)));
    }
    let mut prims = scripted();
    prims.batch_reveal_claims = s_batch_reveal_gated_moving;
    let mut native = assemble(&mut env, prims);
    let hides = native.hide_windows_batch(&[
        HideBatchItem {
            token: "w1".to_owned(),
            release_foreground: false,
            fallback: false,
        },
        HideBatchItem {
            token: "w2".to_owned(),
            release_foreground: false,
            fallback: false,
        },
    ]);
    assert_eq!(hides, vec![Ok(true), Ok(true),]);
    assert!(native.hidden_claims.contains_key(&first));
    assert!(native.hidden_claims.contains_key(&second));
    // The default hide sim does not flip visibility: model the landed
    // hides explicitly so only the gated reveal can flip a window back.
    S_VISIBLE.with(|m| {
        m.borrow_mut().remove(&first.hwnd);
        m.borrow_mut().remove(&second.hwnd);
    });
    // Armed only now so the hide phase cannot consume the sequence:
    // trait entry passes, gate for post 1 passes, gate for post 2
    // sees pending hook edges.
    S_HOOK_SEQ.with(|m| *m.borrow_mut() = vec![false, false, true]);
    let results = native.reveal_windows_batch(&["w1", "w2"]);
    assert_eq!(
        results,
        vec![Ok(true), Err(BatchVisibilityError::Interrupted),]
    );
    let records = native.take_reveals();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].token.as_deref(), Some("w1"));
    assert_eq!(records[0].outcome, "revealed");
    assert_eq!(records[1].token.as_deref(), Some("w2"));
    assert_eq!(records[1].outcome, "uncertain");
    assert_eq!(records[1].detail, Some("reveal-uncertain"));
    assert!(
        !native.hidden_claims.contains_key(&first),
        "the cleanly gated reveal retired its claim"
    );
    assert!(
        native.hidden_claims.contains_key(&second),
        "the hook-blocked reveal keeps its claim"
    );
    assert!(S_VISIBLE.with(|m| m.borrow().contains(&first.hwnd)));
    assert!(!S_VISIBLE.with(|m| m.borrow().contains(&second.hwnd)));
}

/// Same-pass departure with fullscreen hidden facts still vetoes.
#[test]
fn focus_vetoes_same_pass_hidden_fullscreen_departure() {
    let mut env = env_with(110_047);
    let ws1 = "ws1".to_owned();
    let ws2 = "ws2".to_owned();
    let out = env.state.output_token(DEV1);
    let leaving = win_key(110_047, 2147, "proc-67");
    let entering = win_key(110_048, 2148, "proc-68");
    admit_member(&mut env, &leaving, &ws1, "w1", false);
    admit_member(&mut env, &entering, &ws2, "w2", false);
    env.state.hidden_claims.insert(
        entering.clone(),
        super::super::super::HiddenRecord {
            claim: script_claim(entering.hwnd, &identity_of(&entering)),
            iconic: false,
        },
    );
    let mut fg_facts = plain_facts();
    fg_facts.captionless_fullscreen = true;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            leaving.hwnd,
            observed_for(&leaving, "w1", rect(0, 0, 1920, 1080), fg_facts),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(leaving.hwnd, leaving.pid));
    S_VISIBLE.with(|m| m.borrow_mut().insert(leaving.hwnd));
    S_TAG.with(|m| {
        m.borrow_mut()
            .insert(leaving.hwnd, "member-tag-1".to_owned())
    });
    S_IDENT.with(|m| m.borrow_mut().insert(leaving.hwnd, identity_of(&leaving)));
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            entering.hwnd,
            observed_for(&entering, "w2", rect(0, 0, 800, 600), plain_facts()),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(entering.hwnd, entering.pid));
    for key in [&leaving, &entering] {
        S_TAG.with(|m| m.borrow_mut().insert(key.hwnd, "member-tag-1".to_owned()));
        S_ADMIT.with(|m| {
            m.borrow_mut()
                .insert(key.hwnd, Ok(script_claim(key.hwnd, &identity_of(key))))
        });
        S_HIDE.with(|m| {
            m.borrow_mut()
                .insert(key.hwnd, Ok(valid_claim(key.hwnd, &identity_of(key))))
        });
        S_REVEAL.with(|m| m.borrow_mut().insert(key.hwnd, Ok(Revealed::Shown)));
    }
    S_IDENT.with(|m| m.borrow_mut().insert(entering.hwnd, identity_of(&entering)));
    S_FG.with(|m| *m.borrow_mut() = leaving.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(entering.hwnd, true));
    env.state.applied_views.insert(out.clone(), ws1.clone());
    let mut native =
        assemble_with_views(&mut env, moving_prims(), Some((out.clone(), ws2.clone())));
    assert_eq!(native.switch_view_nonactivating(&out, &ws2), Ok(true));
    assert_eq!(native.focus_window("w2"), Ok(false));
}

/// Same-pass departure with a lifetime tag drift before the setter still
/// vetoes.
#[test]
fn focus_vetoes_same_pass_hidden_tag_drift() {
    let mut env = env_with(110_049);
    let ws1 = "ws1".to_owned();
    let ws2 = "ws2".to_owned();
    let out = env.state.output_token(DEV1);
    let leaving = win_key(110_049, 2149, "proc-69");
    let entering = win_key(110_050, 2150, "proc-70");
    admit_member(&mut env, &leaving, &ws1, "w1", false);
    admit_member(&mut env, &entering, &ws2, "w2", false);
    env.state.hidden_claims.insert(
        entering.clone(),
        super::super::super::HiddenRecord {
            claim: script_claim(entering.hwnd, &identity_of(&entering)),
            iconic: false,
        },
    );
    script_live(&leaving, "w1", rect(0, 0, 800, 600), plain_facts());
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            entering.hwnd,
            observed_for(&entering, "w2", rect(0, 0, 800, 600), plain_facts()),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(entering.hwnd, entering.pid));
    for key in [&leaving, &entering] {
        S_TAG.with(|m| m.borrow_mut().insert(key.hwnd, "member-tag-1".to_owned()));
        S_IDENT.with(|m| m.borrow_mut().insert(key.hwnd, identity_of(key)));
        S_ADMIT.with(|m| {
            m.borrow_mut()
                .insert(key.hwnd, Ok(script_claim(key.hwnd, &identity_of(key))))
        });
        S_HIDE.with(|m| {
            m.borrow_mut()
                .insert(key.hwnd, Ok(valid_claim(key.hwnd, &identity_of(key))))
        });
        S_REVEAL.with(|m| m.borrow_mut().insert(key.hwnd, Ok(Revealed::Shown)));
    }
    S_FG.with(|m| *m.borrow_mut() = leaving.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(entering.hwnd, true));
    env.state.applied_views.insert(out.clone(), ws1.clone());
    let mut native =
        assemble_with_views(&mut env, moving_prims(), Some((out.clone(), ws2.clone())));
    assert_eq!(native.switch_view_nonactivating(&out, &ws2), Ok(true));
    S_TAG.with(|m| m.borrow_mut().insert(leaving.hwnd, "stale-tag".to_owned()));
    assert_eq!(native.focus_window("w2"), Ok(false));
}

/// Same-pass departure lost to a foreign foreground reappearance before
/// the setter still vetoes.
#[test]
fn focus_vetoes_same_pass_hidden_foreground_moved() {
    let mut env = env_with(110_052);
    let ws1 = "ws1".to_owned();
    let ws2 = "ws2".to_owned();
    let out = env.state.output_token(DEV1);
    let leaving = win_key(110_052, 2152, "proc-72");
    let entering = win_key(110_053, 2153, "proc-73");
    admit_member(&mut env, &leaving, &ws1, "w1", false);
    admit_member(&mut env, &entering, &ws2, "w2", false);
    env.state.hidden_claims.insert(
        entering.clone(),
        super::super::super::HiddenRecord {
            claim: script_claim(entering.hwnd, &identity_of(&entering)),
            iconic: false,
        },
    );
    script_live(&leaving, "w1", rect(0, 0, 800, 600), plain_facts());
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            entering.hwnd,
            observed_for(&entering, "w2", rect(0, 0, 800, 600), plain_facts()),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(entering.hwnd, entering.pid));
    for key in [&leaving, &entering] {
        S_TAG.with(|m| m.borrow_mut().insert(key.hwnd, "member-tag-1".to_owned()));
        S_IDENT.with(|m| m.borrow_mut().insert(key.hwnd, identity_of(key)));
        S_ADMIT.with(|m| {
            m.borrow_mut()
                .insert(key.hwnd, Ok(script_claim(key.hwnd, &identity_of(key))))
        });
        S_HIDE.with(|m| {
            m.borrow_mut()
                .insert(key.hwnd, Ok(valid_claim(key.hwnd, &identity_of(key))))
        });
        S_REVEAL.with(|m| m.borrow_mut().insert(key.hwnd, Ok(Revealed::Shown)));
    }
    S_FG.with(|m| *m.borrow_mut() = leaving.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(entering.hwnd, true));
    env.state.applied_views.insert(out.clone(), ws1.clone());
    let mut native =
        assemble_with_views(&mut env, moving_prims(), Some((out.clone(), ws2.clone())));
    assert_eq!(native.switch_view_nonactivating(&out, &ws2), Ok(true));
    let foreign = win_key(110_054, 2154, "proc-74");
    S_VISIBLE.with(|m| m.borrow_mut().insert(foreign.hwnd));
    S_PID.with(|m| m.borrow_mut().insert(foreign.hwnd, foreign.pid));
    S_FG.with(|m| *m.borrow_mut() = foreign.hwnd);
    assert_eq!(native.focus_window("w2"), Ok(false));
}

/// Hidden fullscreen departure still vetoes: fresh hidden facts show a
/// captionless covering frame.
#[test]
fn focus_vetoes_hidden_fullscreen_departure() {
    let mut env = env_with(110_051);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(110_051, 2151, "proc-63");
    let departed = win_key(110_052, 2152, "proc-64");
    admit_member(&mut env, &target, &ws, "w1", false);
    admit_member(&mut env, &departed, &ws, "w2", false);
    script_live(&target, "w1", rect(0, 0, 800, 600), plain_facts());
    let mut fg_facts = plain_facts();
    fg_facts.captionless_fullscreen = true;
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            departed.hwnd,
            observed_for(&departed, "w2", rect(0, 0, 1920, 1080), fg_facts),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(departed.hwnd, departed.pid));
    S_IDENT.with(|m| m.borrow_mut().insert(departed.hwnd, identity_of(&departed)));
    S_TAG.with(|m| {
        m.borrow_mut()
            .insert(departed.hwnd, "member-tag-1".to_owned())
    });
    env.state.hidden_claims.insert(
        departed.clone(),
        super::super::super::HiddenRecord {
            claim: valid_claim(departed.hwnd, &identity_of(&departed)),
            iconic: false,
        },
    );
    S_FG.with(|m| *m.borrow_mut() = departed.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    env.state.applied_views.insert(out, ws);
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.focus_window("w1"), Ok(false));
}

/// Hidden departure with no fresh hidden facts still vetoes (unknown).
#[test]
fn focus_vetoes_hidden_unreadable_departure() {
    let mut env = env_with(110_061);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(110_061, 2161, "proc-65");
    let departed = win_key(110_062, 2162, "proc-66");
    admit_member(&mut env, &target, &ws, "w1", false);
    admit_member(&mut env, &departed, &ws, "w2", false);
    script_live(&target, "w1", rect(0, 0, 800, 600), plain_facts());
    // No S_OBSERVE entry for the departure: both readers stay Unknown.
    S_PID.with(|m| m.borrow_mut().insert(departed.hwnd, departed.pid));
    S_IDENT.with(|m| m.borrow_mut().insert(departed.hwnd, identity_of(&departed)));
    S_TAG.with(|m| {
        m.borrow_mut()
            .insert(departed.hwnd, "member-tag-1".to_owned())
    });
    env.state.hidden_claims.insert(
        departed.clone(),
        super::super::super::HiddenRecord {
            claim: valid_claim(departed.hwnd, &identity_of(&departed)),
            iconic: false,
        },
    );
    S_FG.with(|m| *m.borrow_mut() = departed.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    env.state.applied_views.insert(out, ws);
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.focus_window("w1"), Ok(false));
}

/// Hidden foreground without an exact committed claim still vetoes.
#[test]
fn focus_vetoes_hidden_unowned_foreground() {
    let mut env = env_with(110_071);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(110_071, 2171, "proc-67");
    let departed = win_key(110_072, 2172, "proc-68");
    admit_member(&mut env, &target, &ws, "w1", false);
    admit_member(&mut env, &departed, &ws, "w2", false);
    script_live(&target, "w1", rect(0, 0, 800, 600), plain_facts());
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            departed.hwnd,
            observed_for(&departed, "w2", rect(0, 0, 800, 600), plain_facts()),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(departed.hwnd, departed.pid));
    S_IDENT.with(|m| m.borrow_mut().insert(departed.hwnd, identity_of(&departed)));
    S_TAG.with(|m| {
        m.borrow_mut()
            .insert(departed.hwnd, "member-tag-1".to_owned())
    });
    // No hidden_claims entry: unowned hidden foreground.
    S_FG.with(|m| *m.borrow_mut() = departed.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    env.state.applied_views.insert(out, ws);
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.focus_window("w1"), Ok(false));
}

/// Recycled hidden departure (identity drift) still vetoes.
#[test]
fn focus_vetoes_hidden_recycled_departure() {
    let mut env = env_with(110_081);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(110_081, 2181, "proc-69");
    let departed = win_key(110_082, 2182, "proc-70");
    admit_member(&mut env, &target, &ws, "w1", false);
    admit_member(&mut env, &departed, &ws, "w2", false);
    script_live(&target, "w1", rect(0, 0, 800, 600), plain_facts());
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            departed.hwnd,
            observed_for(&departed, "w2", rect(0, 0, 800, 600), plain_facts()),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(departed.hwnd, departed.pid));
    S_IDENT.with(|m| {
        m.borrow_mut().insert(
            departed.hwnd,
            ProcessIdentity {
                process_creation: "proc-70-recycled".to_owned(),
                ..identity_of(&departed)
            },
        )
    });
    S_TAG.with(|m| {
        m.borrow_mut()
            .insert(departed.hwnd, "member-tag-1".to_owned())
    });
    env.state.hidden_claims.insert(
        departed.clone(),
        super::super::super::HiddenRecord {
            claim: valid_claim(departed.hwnd, &identity_of(&departed)),
            iconic: false,
        },
    );
    S_FG.with(|m| *m.borrow_mut() = departed.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    env.state.applied_views.insert(out, ws);
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.focus_window("w1"), Ok(false));
}

/// Lifetime tag drift on the hidden departure still vetoes.
#[test]
fn focus_vetoes_hidden_tag_drift_departure() {
    let mut env = env_with(110_091);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(110_091, 2191, "proc-71");
    let departed = win_key(110_092, 2192, "proc-72");
    admit_member(&mut env, &target, &ws, "w1", false);
    admit_member(&mut env, &departed, &ws, "w2", false);
    script_live(&target, "w1", rect(0, 0, 800, 600), plain_facts());
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            departed.hwnd,
            observed_for(&departed, "w2", rect(0, 0, 800, 600), plain_facts()),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(departed.hwnd, departed.pid));
    S_IDENT.with(|m| m.borrow_mut().insert(departed.hwnd, identity_of(&departed)));
    S_TAG.with(|m| m.borrow_mut().insert(departed.hwnd, "stale-tag".to_owned()));
    env.state.hidden_claims.insert(
        departed.clone(),
        super::super::super::HiddenRecord {
            claim: valid_claim(departed.hwnd, &identity_of(&departed)),
            iconic: false,
        },
    );
    S_FG.with(|m| *m.borrow_mut() = departed.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    env.state.applied_views.insert(out, ws);
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.focus_window("w1"), Ok(false));
}

/// A newly visible foreign foreground still vetoes: it reads visible,
/// so the hidden-verified lane never engages.
#[test]
fn focus_vetoes_newly_visible_foreign() {
    let mut env = env_with(110_101);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(110_101, 2201, "proc-73");
    admit_member(&mut env, &target, &ws, "w1", false);
    script_live(&target, "w1", rect(0, 0, 800, 600), plain_facts());
    let foreign = win_key(110_102, 2202, "proc-74");
    S_VISIBLE.with(|m| m.borrow_mut().insert(foreign.hwnd));
    // No observe entry and no hidden claim: visible yet unreadable.
    S_PID.with(|m| m.borrow_mut().insert(foreign.hwnd, foreign.pid));
    S_FG.with(|m| *m.borrow_mut() = foreign.hwnd);
    S_FOCUS_OK.with(|m| m.borrow_mut().insert(target.hwnd, true));
    env.state.applied_views.insert(out, ws);
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.focus_window("w1"), Ok(false));
}

/// Frame writes keep the strict unknown veto: a hidden departure with
/// no visible facts still holds the geometry write even though focus
/// would proceed through the hidden-verified lane.
#[test]
fn frame_write_vetoes_hidden_departure_unknown() {
    let mut env = env_with(110_111);
    let ws = "ws1".to_owned();
    let out = env.state.output_token(DEV1);
    let target = win_key(110_111, 2211, "proc-75");
    let departed = win_key(110_112, 2212, "proc-76");
    admit_member(&mut env, &target, &ws, "w1", false);
    admit_member(&mut env, &departed, &ws, "w2", false);
    script_live(&target, "w1", rect(0, 0, 800, 600), plain_facts());
    S_OBSERVE.with(|m| {
        m.borrow_mut().insert(
            departed.hwnd,
            observed_for(&departed, "w2", rect(0, 0, 800, 600), plain_facts()),
        )
    });
    S_PID.with(|m| m.borrow_mut().insert(departed.hwnd, departed.pid));
    S_IDENT.with(|m| m.borrow_mut().insert(departed.hwnd, identity_of(&departed)));
    S_TAG.with(|m| {
        m.borrow_mut()
            .insert(departed.hwnd, "member-tag-1".to_owned())
    });
    env.state.hidden_claims.insert(
        departed.clone(),
        super::super::super::HiddenRecord {
            claim: valid_claim(departed.hwnd, &identity_of(&departed)),
            iconic: false,
        },
    );
    S_FG.with(|m| *m.borrow_mut() = departed.hwnd);
    env.state.applied_views.insert(out, ws);
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.write_frame("w1", rect(10, 10, 400, 300)), Ok(false));
}

#[test]
fn partial_reveal_never_proves_entire_view() {
    let mut env = env_with(111_001);
    let ws2 = "ws2".to_owned();
    let out = env.state.output_token(DEV1);
    env.state.applied_views.insert(out.clone(), ws2.clone());
    let shown = win_key(111_001, 2111, "proc-31");
    let held = win_key(111_002, 2112, "proc-32");
    admit_member(&mut env, &shown, &ws2, "w1", false);
    admit_member(&mut env, &held, &ws2, "w2", true);
    for key in [&shown, &held] {
        S_TAG.with(|m| m.borrow_mut().insert(key.hwnd, "member-tag-1".to_owned()));
        S_IDENT.with(|m| m.borrow_mut().insert(key.hwnd, identity_of(key)));
    }
    S_VISIBLE.with(|m| m.borrow_mut().insert(shown.hwnd));
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.read_view(&out), None);
    S_VISIBLE.with(|m| m.borrow_mut().insert(held.hwnd));
    native.hidden_claims.remove(&held);
    assert_eq!(native.read_view(&out).as_deref(), Some(ws2.as_str()));
}

#[test]
fn same_pid_creation_drift_withholds_frame_and_foreground() {
    let mut env = env_with(112_001);
    let ws = "ws1".to_owned();
    let key = win_key(112_001, 2121, "proc-41");
    admit_member(&mut env, &key, &ws, "w1", false);
    let mut drifted = observed_for(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    drifted.identity.pid = key.pid;
    drifted.identity.process_creation = "proc-42".to_owned();
    S_OBSERVE.with(|m| m.borrow_mut().insert(key.hwnd, drifted));
    S_PID.with(|m| m.borrow_mut().insert(key.hwnd, key.pid));
    S_IDENT.with(|m| {
        m.borrow_mut().insert(
            key.hwnd,
            ProcessIdentity {
                process_creation: "proc-42".to_owned(),
                ..identity_of(&key)
            },
        )
    });
    S_TAG.with(|m| m.borrow_mut().insert(key.hwnd, "member-tag-1".to_owned()));
    S_FG.with(|m| *m.borrow_mut() = key.hwnd);
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.read_frame("w1"), None);
    assert!(!native.is_foreground("w1"));
}

#[test]
fn hidden_receipt_requires_live_lifetime_and_invisibility() {
    let mut env = env_with(113_001);
    let ws = "ws1".to_owned();
    let key = win_key(113_001, 2131, "proc-51");
    admit_member(&mut env, &key, &ws, "w1", true);
    let identity = identity_of(&key);
    env.state.hidden_claims.insert(
        key.clone(),
        super::super::super::HiddenRecord {
            claim: script_claim(key.hwnd, &identity),
            iconic: false,
        },
    );
    S_IDENT.with(|m| m.borrow_mut().insert(key.hwnd, identity_of(&key)));
    S_TAG.with(|m| m.borrow_mut().insert(key.hwnd, "stale-tag".to_owned()));
    let mut native = assemble(&mut env, scripted());
    assert!(native.read_window("w1").is_none());
    assert_eq!(native.read_homing("w1"), None);
    S_TAG.with(|m| m.borrow_mut().insert(key.hwnd, "member-tag-1".to_owned()));
    S_VISIBLE.with(|m| m.borrow_mut().insert(key.hwnd));
    assert_eq!(native.read_homing("w1"), None);
    S_VISIBLE.with(|m| m.borrow_mut().remove(&key.hwnd));
    drop(native);
    let out = env.state.output_token(DEV1);
    let mut native = assemble(&mut env, scripted());
    assert_eq!(native.read_homing("w1"), Some((out, ws.clone())));
}

#[test]
fn receipt_updates_never_echo_unproven_desire() {
    // Desired homing/view change with no native arrival: the window is still
    // visible on the source while the desire names an inactive workspace.
    // Receipt updates must stay empty; the caller retains prior receipts.
    let mut env = env_with(114_001);
    let ws1 = "ws1".to_owned();
    let ws2 = "ws2".to_owned();
    let out = env.state.output_token(DEV1);
    let key = win_key(114_001, 2141, "proc-61");
    admit_member(&mut env, &key, &ws1, "w1", false);
    env.state.applied_views.insert(out.clone(), ws1.clone());
    S_TAG.with(|m| m.borrow_mut().insert(key.hwnd, "member-tag-1".to_owned()));
    S_IDENT.with(|m| m.borrow_mut().insert(key.hwnd, identity_of(&key)));
    S_VISIBLE.with(|m| m.borrow_mut().insert(key.hwnd));
    let mut native = assemble_with_views(&mut env, scripted(), Some((out.clone(), ws2.clone())));
    let mut reply = reply_shell(
        7,
        1,
        &[(out.as_str(), ws1.as_str()), (out.as_str(), ws2.as_str())],
    );
    reply.windows.push(WindowDesire {
        lifetime: WindowId("w1".to_owned()),
        output: OutputId(out.clone()),
        workspace: ws2.clone(),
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
    });
    reply.outputs.push(tiler_core::world_report::OutputDesire {
        output: OutputId(out.clone()),
        logical_view: Some(ws2.clone()),
        tiling_mode: tiler_core::world_report::TilingMode::Tiled,
        hold: None,
    });
    let (homing, views) = native.receipt_updates(&reply);
    assert!(homing.is_empty(), "unproven desire echoed: {homing:?}");
    assert!(views.is_empty(), "unproven view echoed: {views:?}");
}

#[test]
fn receipt_updates_store_only_visibility_proven_arrival() {
    // Post-switch native state: leaving member hidden, entering member
    // visible, desired view active. All three receipts store.
    let mut env = env_with(115_001);
    let ws1 = "ws1".to_owned();
    let ws2 = "ws2".to_owned();
    let out = env.state.output_token(DEV1);
    let leaving = win_key(115_001, 2151, "proc-71");
    let entering = win_key(115_002, 2152, "proc-72");
    admit_member(&mut env, &leaving, &ws1, "w1", false);
    admit_member(&mut env, &entering, &ws2, "w2", false);
    env.state.applied_views.insert(out.clone(), ws1.clone());
    let identity = identity_of(&entering);
    env.state.hidden_claims.insert(
        leaving.clone(),
        super::super::super::HiddenRecord {
            claim: script_claim(leaving.hwnd, &identity_of(&leaving)),
            iconic: false,
        },
    );
    let _ = identity;
    for key in [&leaving, &entering] {
        S_TAG.with(|m| m.borrow_mut().insert(key.hwnd, "member-tag-1".to_owned()));
        S_IDENT.with(|m| m.borrow_mut().insert(key.hwnd, identity_of(key)));
    }
    S_VISIBLE.with(|m| m.borrow_mut().insert(entering.hwnd));
    let mut native = assemble_with_views(&mut env, scripted(), Some((out.clone(), ws2.clone())));
    let mut reply = reply_shell(
        7,
        1,
        &[(out.as_str(), ws1.as_str()), (out.as_str(), ws2.as_str())],
    );
    for (token, ws) in [("w1", ws1.clone()), ("w2", ws2.clone())] {
        reply.windows.push(WindowDesire {
            lifetime: WindowId(token.to_owned()),
            output: OutputId(out.clone()),
            workspace: ws,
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
        });
    }
    reply.outputs.push(tiler_core::world_report::OutputDesire {
        output: OutputId(out.clone()),
        logical_view: Some(ws2.clone()),
        tiling_mode: tiler_core::world_report::TilingMode::Tiled,
        hold: None,
    });
    let (homing, views) = native.receipt_updates(&reply);
    assert_eq!(
        homing.get("w1"),
        Some(&(out.clone(), ws1.clone())),
        "leaving hide proves: {homing:?}"
    );
    assert_eq!(
        homing.get("w2"),
        Some(&(out.clone(), ws2.clone())),
        "entering reveal proves: {homing:?}"
    );
    assert_eq!(views.get(&out), Some(&ws2), "proven view stores: {views:?}");
}

/// Focusless combined-View late reveal over the production actuator: a
/// `TransferKind::View` reply (no `focus_request`, no frozen arrival) to a
/// Controlled `ws2` whose entering floating member carries a marked
/// (unconfirmed) hide claim that still reads visible. The first pass must
/// hold before the combined switch spends: no reveal batch post, no view
/// row, and no focus attempt; the per-window lane must not reveal or
/// retire either (the floating row carries no visibility command and the
/// frame lane is membership-only, so only the combined switch owns this
/// reveal). Once the late hide lands and the same reply is redelivered,
/// the retained combined switch runs exactly once through
/// `LiveNative::switch_view_inner`, reveals the floating member, retires
/// the marked claim, and proves the target view - still with no staged
/// per-window reveal and no focus setter.
#[test]
fn combined_view_focusless_float_marked_owns_late_reveal() {
    let mut env = env_with(120_001);
    let ws1 = "ws1".to_owned();
    let ws2 = "ws2".to_owned();
    let out = env.state.output_token(DEV1);
    // The floating member `w1` is homed on the entering workspace `ws2` in
    // every projection the actuator reads: applied receipt, desired core
    // homing (via `assemble_with_views`' desired-homing mirror), and capture
    // baseline. Its float intent rides the intent snapshot exactly as the
    // capture/fresh/baseline lanes read it.
    let float_key = win_key(120_001, 2901, "proc-901");
    let frame = rect(0, 0, 800, 600);
    admit_member(&mut env, &float_key, &ws2, "w1", true);
    env.state.intent_snapshot.insert(
        float_key.clone(),
        crate::tiling_sys::IntentStorage::from_data(Some(
            tiler_core::intent_data::IntentData::new(Some(true), None),
        )),
    );
    env.state.float_rects.insert("w1".to_owned(), frame);
    env.state.hint_logged.insert(
        "w1".to_owned(),
        tiler_core::size_hints::WindowSizeHints::none(),
    );
    // Marked committed claim: well-formed tag (capture association proof
    // passes) with the outstanding-post mark set. The window still reads
    // visible through every scripted leaf, so the first pass holds.
    let mut marked = valid_claim(float_key.hwnd, &identity_of(&float_key));
    marked.hide_uncertain = true;
    env.state.hidden_claims.insert(
        float_key.clone(),
        super::super::HiddenRecord {
            claim: marked,
            iconic: false,
        },
    );
    script_live(&float_key, "w1", frame, plain_facts());
    S_REVEAL.with(|m| m.borrow_mut().insert(float_key.hwnd, Ok(Revealed::Shown)));
    // Proven view starts on the source; the reply's desired view is the
    // entering workspace. No focus request is published anywhere below.
    env.state.applied_views.insert(out.clone(), ws1.clone());
    let observed = vec![observed_for(&float_key, "w1", frame, plain_facts())];
    let (mut diff, fresh) = convert(&env, &observed);
    assert!(
        fresh.baseline["w1"].floating,
        "rig sanity: the capture baseline reads the member floating"
    );
    assert!(
        fresh.baseline["w1"].hidden,
        "rig sanity: the capture baseline reads the committed hide claim"
    );

    let mut reply = reply_shell(
        7,
        1,
        &[(out.as_str(), ws1.as_str()), (out.as_str(), ws2.as_str())],
    );
    reply.focus_request = None;
    reply.outputs.push(tiler_core::world_report::OutputDesire {
        output: OutputId(out.clone()),
        logical_view: Some(ws2.clone()),
        tiling_mode: tiler_core::world_report::TilingMode::Tiled,
        hold: None,
    });
    // Floating entering row with no visibility command: the per-window
    // show lane has nothing to actuate, so the combined switch is the only
    // possible reveal authority for this member.
    let mut row = float_row(&out, &ws2, "w1", frame, "op-float-frame");
    row.visibility = None;
    row.visibility_authority = Auth::Untouched;
    reply.windows.push(row);
    reply
        .transfers
        .push(tiler_core::world_report::TransferTargetV4 {
            operation_id: "op-view-float".to_owned(),
            kind: TransferKind::View,
            target_output: OutputId(out.clone()),
            target_workspace: ws2.clone(),
            follow: false,
            held: false,
            command_seq: None,
            parent: None,
            detached_destination: None,
        });

    let mut prims = moving_prims();
    prims.focus = |hwnd| {
        S_FOCUS_CALLS.with(|m| m.borrow_mut().push(hwnd));
        true
    };
    prims.batch_reveal_claims = s_batch_reveal_moving;

    let mut native = assemble_with_views(&mut env, prims, Some((out.clone(), ws2.clone())));
    let mut members = Vec::new();
    let mut views = Vec::new();
    let first = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut native,
        &mut Vec::new(),
        &mut members,
        &mut views,
        0,
    );
    assert!(
        views.is_empty() && members.is_empty(),
        "first pass holds before spending: members={members:?} views={views:?}"
    );
    assert_eq!(first.view_writes, 0, "no combined switch spends: {first:?}");
    assert_eq!(first.staged_reveals, 0, "no staged reveal: {first:?}");
    assert!(first.held > 0, "the combined view holds: {first:?}");
    assert!(
        S_FOCUS_CALLS.with(|m| m.borrow().is_empty()),
        "no focus setter on a focusless view"
    );
    assert!(
        native.hide_uncertain("w1"),
        "the marked claim is retained with its outstanding mark, not retired early"
    );
    assert_eq!(
        native.read_view(&out),
        None,
        "the marked still-visible member proves no shown view"
    );

    // The late hide lands: the window now reads hidden under the exact
    // marked claim, so the retained combined switch may spend.
    S_VISIBLE.with(|m| m.borrow_mut().remove(&float_key.hwnd));
    let mut members = Vec::new();
    let mut views = Vec::new();
    let second = apply_world_reply(
        &mut diff,
        &reply,
        &fresh,
        &mut native,
        &mut Vec::new(),
        &mut members,
        &mut views,
        0,
    );
    assert_eq!(views.len(), 1, "the retained switch runs once: {views:?}");
    assert_eq!(views[0].operation_id, "op-view-float");
    assert_eq!(
        views[0].post.as_deref(),
        Some(ws2.as_str()),
        "the switch proves the target view"
    );
    assert_eq!(second.view_writes, 1, "{second:?}");
    assert_eq!(
        second.staged_reveals, 0,
        "the combined switch, never the staged lane, revealed: {second:?}"
    );
    assert!(
        !native.hidden_claims.contains_key(&float_key),
        "the switch retires the marked claim"
    );
    assert!(
        S_VISIBLE.with(|m| m.borrow().contains(&float_key.hwnd)),
        "the switch reveals the floating member"
    );
    assert!(
        S_FOCUS_CALLS.with(|m| m.borrow().is_empty()),
        "a focusless view never calls the focus setter"
    );
    assert_eq!(
        native.read_view(&out).as_deref(),
        Some(ws2.as_str()),
        "the revealed view proves shown"
    );
}
