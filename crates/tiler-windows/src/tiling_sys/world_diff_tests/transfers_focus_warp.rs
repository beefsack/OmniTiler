//! Partial-write reporting, generation pruning, transfers, focus requests, and cursor warp.

use super::*;

#[test]
fn write_plus_hold_reports_partial_truthfully() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.windows.get_mut("w2").unwrap().hidden = true;
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.outputs.push(output_row(&rig.out, &rig.ws, None));
    reply
        .windows
        .push(tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300)));
    reply
        .windows
        .push(tiled_row(&rig.out, &rig.ws, "w2", rect(0, 610, 700, 300)));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.geometry_writes, 1);
    assert_eq!(stats.held, 1);
    assert!(stats.partial);
}

// --- diff tables ---

#[test]
fn prune_bounds_generation_scoped_tables() {
    let rig = rig();
    let ws_target = "ws2".to_owned();
    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    assert!(captured.inventory_complete);
    let mut fresh =
        FreshHost::from_sources(&rig.state.inputs(), &rig.observed, &rig.retained, &captured);
    fresh.views.insert(rig.out.clone(), rig.ws.clone());
    let mut native = FakeNative::seeded(&fresh);
    let mut diff = diff_at(7);
    diff.effects
        .attempted_members
        .insert(("op-stale".to_owned(), "w-stale".to_owned()));
    diff.effects.mark_member_attempted("op-1", "w1");
    diff.effects.mark_focus_spent("fx-stale");
    diff.effects.mark_float_spent("op-stale-float");
    diff.effects.mark_float_spent("op-float-live");
    diff.effects.mark_view_spent("op-stale-view");
    native.throw_membership.insert("w1".to_owned());
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws_target.as_str()),
        ],
    );
    reply.windows.push(member_row(&rig.out, &rig.ws, "w1"));
    let mut float_holder = tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300));
    float_holder.frame_authority = Auth::Untouched;
    float_holder.frame_operation = Some("op-float-live".to_owned());
    float_holder.effective_frame = None;
    reply.windows.push(float_holder);
    reply.transfers.push(window_transfer(
        "op-1", "w1", &rig.out, &ws_target, false, false,
    ));
    reply
        .transfers
        .push(view_transfer("op-view-live", &rig.out, &rig.ws));
    let _ = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(diff.effects.is_member_attempted("op-1", "w1"));
    assert!(!diff.effects.is_member_attempted("op-stale", "w-stale"));
    assert!(diff.effects.mark_float_spent("op-stale-float"));
    assert!(!diff.effects.mark_float_spent("op-float-live"));
    assert!(diff.effects.mark_view_spent("op-stale-view"));
    assert!(diff.effects.mark_focus_spent("fx-stale"));
}

#[test]
fn generation_reset_clears_scoped_state() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    diff.effects.mark_member_attempted("op-1", "w1");
    assert!(diff.effects.is_member_attempted("op-1", "w1"));
    diff.effects.mark_focus_spent("fx-1");
    diff.gate
        .note_applied(&reply_shell(7, 5, &[(rig.out.as_str(), rig.ws.as_str())]));
    diff.reset_generation("gen-2");
    assert!(!diff.effects.is_member_attempted("op-1", "w1"));
    assert!(diff.effects.mark_focus_spent("fx-1"));
    assert_eq!(diff.gate.current_obs, 0);
    assert!(!diff.gate.has_accepted);
    let mut reply = reply_shell(0, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.core_generation = "gen-2".to_owned();
    reply
        .windows
        .push(tiled_row(&rig.out, &rig.ws, "w1", rect(10, 10, 400, 300)));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(!stats.stopped_mid_apply);
}

// --- transfers, follow, effects, migration ---

#[test]
fn transfer_throw_holds_ambiguous_without_repeat() {
    let rig = rig();
    let ws_target = "ws2".to_owned();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.throw_membership.insert("w1".to_owned());
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws_target.as_str()),
        ],
    );
    reply.windows.push(member_row(&rig.out, &rig.ws, "w1"));
    reply.transfers.push(window_transfer(
        "op-1", "w1", &rig.out, &ws_target, false, false,
    ));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.membership_writes, 0);
    assert_eq!(members.len(), 1);
    let attempt = &members[0];
    assert_eq!(attempt.operation_id, "op-1");
    assert_eq!(attempt.window.0, "w1");
    assert_eq!(attempt.target_output.0, rig.out);
    assert_eq!(
        attempt.disposition,
        MemberDisposition::Called(FrameSetter::Threw)
    );
    assert!(views.is_empty());
    assert!(diff.effects.is_member_attempted("op-1", "w1"));
    let before = native.membership_writes;
    let (stats2, members2, views2) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(native.membership_writes, before);
    assert_eq!(stats2.membership_writes, 0);
    assert!(members2.is_empty() && views2.is_empty());
}

#[test]
fn transfer_refused_proven_and_third_location_supersedes() {
    let rig = rig();
    let ws_target = "ws2".to_owned();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.fail_membership.insert("w1".to_owned());
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws_target.as_str()),
        ],
    );
    reply.windows.push(member_row(&rig.out, &rig.ws, "w1"));
    reply.transfers.push(window_transfer(
        "op-2", "w1", &rig.out, &ws_target, false, false,
    ));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.membership_writes, 0);
    assert_eq!(stats.held, 1);
    assert_eq!(members.len(), 1);
    let attempt = &members[0];
    assert_eq!(attempt.operation_id, "op-2");
    assert_eq!(
        attempt.disposition,
        MemberDisposition::Called(FrameSetter::Refused)
    );
    assert_eq!(attempt.pre, Some(workspace_ref(&rig.out, &rig.ws)));
    assert_eq!(attempt.pre, attempt.post);
    assert!(views.is_empty());

    let (mut diff, fresh, mut native) = converted(&rig);
    native.windows.get_mut("w1").unwrap().output = "o9".to_owned();
    native.windows.get_mut("w1").unwrap().workspace = "ws9".to_owned();
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws_target.as_str()),
        ],
    );
    reply.windows.push(member_row(&rig.out, &rig.ws, "w1"));
    reply.transfers.push(window_transfer(
        "op-3", "w1", &rig.out, &ws_target, false, false,
    ));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.membership_writes, 0);
    assert_eq!(stats.held, 1);
    // Third-location homing reports nothing: the core derives external
    // supersession from staged observation, never from a verdict here.
    assert!(members.is_empty() && views.is_empty());
}

#[test]
fn follow_success_applies_follow_failure_holds_without_view_claim() {
    let rig = rig();
    let ws_target = "ws2".to_owned();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.windows.get_mut("w1").unwrap().workspace = ws_target.clone();
    native.views.insert(rig.out.clone(), ws_target.clone());
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws_target.as_str()),
        ],
    );
    reply.windows.push(member_row(&rig.out, &rig.ws, "w1"));
    reply.transfers.push(window_transfer(
        "op-4", "w1", &rig.out, &ws_target, false, true,
    ));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.membership_writes, 0);
    // Pre-proven arrival still reports one no-call receipt (host-owned
    // workspaces have no native workspace property to prove the same-output
    // send), and the already-shown follow view needs no dispatch.
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].disposition, MemberDisposition::AlreadyAtTarget);
    assert_eq!(members[0].pre, members[0].post);
    assert!(views.is_empty());
    assert_eq!(
        native.views.get(&rig.out).map(String::as_str),
        Some(ws_target.as_str())
    );
    assert_eq!(stats.view_writes, 0);

    let (mut diff, fresh, mut native) = converted(&rig);
    native.windows.get_mut("w1").unwrap().workspace = ws_target.clone();
    native.views.insert(rig.out.clone(), rig.ws.clone());
    native
        .fail_view
        .insert(format!("{}/{}", rig.out, ws_target));
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws_target.as_str()),
        ],
    );
    reply.windows.push(member_row(&rig.out, &rig.ws, "w1"));
    reply.transfers.push(window_transfer(
        "op-5", "w1", &rig.out, &ws_target, false, true,
    ));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.membership_writes, 0);
    // Membership is pre-proven: one no-call receipt rides, and the missed
    // follow view reports one raw attempt under the parent id (never a view
    // outcome on the window id, never a refused window).
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].disposition, MemberDisposition::AlreadyAtTarget);
    assert_eq!(views.len(), 1);
    let follow = &views[0];
    assert_eq!(follow.operation_id, "op-5");
    assert_eq!(follow.disposition, FrameSetter::Refused);
    assert_eq!(follow.post.as_deref(), Some(rig.ws.as_str()));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.membership_writes, 0);
    // The spent follow-view phase never repeats.
    assert!(members.is_empty() && views.is_empty());
}

#[test]
fn held_pre_proven_transfer_never_emits_already_at_target() {
    // Possibly-executed evidence must not be settled by a no-call row: a
    // held transfer whose homing already proves emits no AlreadyAtTarget
    // receipt and actuates no follow view.
    let rig = rig();
    let ws_target = "ws2".to_owned();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.windows.get_mut("w1").unwrap().workspace = ws_target.clone();
    // The target view is not shown, so a follow dispatch would be visible.
    native.views.insert(rig.out.clone(), rig.ws.clone());
    let mut reply = reply_shell(
        7,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws_target.as_str()),
        ],
    );
    reply.windows.push(member_row(&rig.out, &rig.ws, "w1"));
    reply.transfers.push(window_transfer(
        "op-6", "w1", &rig.out, &ws_target, true, true,
    ));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(stats.held >= 1);
    assert_eq!(stats.membership_writes, 0);
    assert_eq!(stats.view_writes, 0);
    assert!(
        members.is_empty(),
        "held evidence emits no receipt: {members:?}"
    );
    assert!(
        views.is_empty(),
        "held evidence dispatches no follow: {views:?}"
    );
}

#[test]
fn stale_reply_never_emits_already_at_target() {
    // A reply based on a stale observation stops the pass before the
    // pre-proven no-call receipt is emitted: the receipt is proof of this
    // tick's facts, never of an older observation.
    let rig = rig();
    let ws_target = "ws2".to_owned();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.windows.get_mut("w1").unwrap().workspace = ws_target.clone();
    native.views.insert(rig.out.clone(), ws_target.clone());
    let mut reply = reply_shell(
        6,
        1,
        &[
            (rig.out.as_str(), rig.ws.as_str()),
            (rig.out.as_str(), ws_target.as_str()),
        ],
    );
    reply.windows.push(member_row(&rig.out, &rig.ws, "w1"));
    reply.transfers.push(window_transfer(
        "op-7", "w1", &rig.out, &ws_target, false, true,
    ));
    let (stats, members, views) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(stats.stopped_mid_apply);
    assert!(
        members.is_empty(),
        "stale reply emits no receipt: {members:?}"
    );
    assert!(
        views.is_empty(),
        "stale reply dispatches no follow: {views:?}"
    );
}

#[test]
fn focus_request_needs_exact_live_view_and_spends_once() {
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.windows.get_mut("w1").unwrap().workspace = rig.ws.clone();
    native.views.insert(rig.out.clone(), "ws-other".to_owned());
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.focus_request = Some(focus_request("fx-1", "w1"));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
    assert!(!native.is_foreground("w1"));

    native.views.insert(rig.out.clone(), rig.ws.clone());
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 1);
    assert!(native.is_foreground("w1"));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);

    let (mut diff, fresh, mut native) = converted(&rig);
    native.windows.get_mut("w1").unwrap().workspace = rig.ws.clone();
    native.views.insert(rig.out.clone(), rig.ws.clone());
    diff.gate.current_obs = 9;
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
    assert!(!native.is_foreground("w1"));
    assert!(stats.stopped_mid_apply);
}

#[test]
fn positive_close_spends_on_untouched_but_never_on_hold_or_moved_foreground() {
    // Tiling-off (Untouched) scopes still take the close correction; a
    // Hold scope refuses it; and live managed foreground that moved
    // from the capture baseline (a click in flight) holds the request
    // unspent instead of stealing focus back.
    let rig = rig();
    let pc_request = {
        let mut request = focus_request("fx-pc", "w1");
        request.cause = FocusRequestCause::PositiveClose;
        request.output = OutputId(rig.out.clone());
        request.workspace = rig.ws.clone();
        request
    };
    let pc_reply = |authority: Auth| {
        let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
        reply.scopes[0].authority = authority;
        reply.focus_request = Some(pc_request.clone());
        reply
    };
    let setup = |authority: Auth| {
        let (mut diff, mut fresh, mut native) = converted(&rig);
        fresh.focused_global = "w2".to_owned();
        native.foreground = Some("w2".to_owned());
        native.windows.get_mut("w1").unwrap().workspace = rig.ws.clone();
        native.views.insert(rig.out.clone(), rig.ws.clone());
        (diff, fresh, native, pc_reply(authority))
    };

    // Untouched (tiling-off) scope spends.
    let (mut diff, fresh, mut native, reply) = setup(Auth::Untouched);
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 1, "positive-close spends on untouched scope");
    assert!(native.is_foreground("w1"));

    // Hold scope still refuses every cause.
    let (mut diff, fresh, mut native, reply) = setup(Auth::Hold(CoreHold::ConstraintClamp));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0, "positive-close refused on hold scope");
    assert!(!native.is_foreground("w1"));

    // Foreground moved off the capture baseline: held unspent, then a
    // later pass whose live foreground matches the baseline spends.
    // Baseline says w2 was focused at the cut; live focus on w1 is a
    // click in flight, so aim the correction at w2 and hold.
    let (mut diff, mut fresh, mut native, reply) = setup(Auth::Controlled);
    let mut moved_reply = reply;
    let mut moved_req = moved_reply.focus_request.clone().unwrap();
    moved_req.target = WindowId("w2".to_owned());
    moved_reply.focus_request = Some(moved_req);
    native.foreground = Some("w1".to_owned());
    let (stats, _, _) = apply(&mut diff, &moved_reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0, "moved foreground holds the correction");
    assert!(!native.is_foreground("w2"));
    native.foreground = Some("w2".to_owned());
    let (stats, _, _) = apply(&mut diff, &moved_reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0, "already-foreground w2 needs no call");
    native.foreground = Some("w1".to_owned());
    fresh.focused_global = "w1".to_owned();
    let (stats, _, _) = apply(&mut diff, &moved_reply, &fresh, &mut native);
    assert_eq!(
        stats.effects, 1,
        "unspent correction spends once live foreground matches the cut baseline"
    );
    assert!(native.is_foreground("w2"));
}

#[test]
fn focus_dispatches_after_same_pass_view_reveal() {
    // View-return race: the observation preimage still hides the target
    // (the view switch has not been observed yet), but section 3 reveals
    // entering members synchronously, so the live re-read is visible
    // with the exact view shown. The effect must dispatch in the same
    // pass; a still-hidden live target must hold without dispatch.
    let rig = rig();
    let (mut diff, mut fresh, mut native) = converted(&rig);
    if let Some(base) = fresh.baseline.get_mut("w1") {
        base.hidden = true;
        base.frame = None;
    }
    if let Some(live) = native.windows.get_mut("w1") {
        live.hidden = false;
        live.iconic = false;
        live.frame = Some(rect(0, 0, 800, 600));
    }
    native.views.insert(rig.out.clone(), rig.ws.clone());
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.focus_request = Some(focus_request("fx-9", "w1"));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 1);
    assert!(native.is_foreground("w1"));
    assert!(!stats.stopped_mid_apply);

    // Still-hidden live target holds without dispatch.
    let (mut diff, mut fresh, mut native) = converted(&rig);
    if let Some(base) = fresh.baseline.get_mut("w1") {
        base.hidden = true;
        base.frame = None;
    }
    if let Some(live) = native.windows.get_mut("w1") {
        live.hidden = true;
        live.frame = None;
    }
    native.views.insert(rig.out.clone(), rig.ws.clone());
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.focus_request = Some(focus_request("fx-9", "w1"));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
    assert!(!native.is_foreground("w1"));
    assert!(stats.held >= 1);
}

#[test]
fn same_pass_reveal_recycled_key_stops_focus_without_trusting_new_baseline() {
    // Identity-gate regression: the observation preimage hides the target
    // while the live reveal reads visible with the SAME HWND but a
    // recycled lifetime (changed PID/creation) and a matching/spoofed old
    // tag. The pre-setter identity check must keep the original pre-pass
    // baseline: trusting the fresh reveal as the baseline would compare
    // the recycled read against itself and dispatch focus. The pass must
    // stop with no dispatch and the effect unspent.
    let rig = rig();
    let (mut diff, mut fresh, mut native) = converted(&rig);
    if let Some(base) = fresh.baseline.get_mut("w1") {
        base.hidden = true;
        base.frame = None;
    }
    if let Some(live) = native.windows.get_mut("w1") {
        live.hidden = false;
        live.iconic = false;
        live.frame = Some(rect(0, 0, 800, 600));
        // Recycled HWND: same handle, new lifetime, spoofed old tag.
        live.key = win_key(1001, 9999, "proc-recycled");
        live.live_tag = Some("member-tag-1".to_owned());
    }
    native.views.insert(rig.out.clone(), rig.ws.clone());
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.focus_request = Some(focus_request("fx-9", "w1"));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
    assert!(!native.is_foreground("w1"));
    assert!(stats.stopped_mid_apply);
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert_eq!(row.id, "fx-9");
    assert!(!row.dispatched);
    assert_eq!(row.setter, "skipped");
    assert!(!row.foreground);
    assert_eq!(row.hold, Some("pre-setter-stop"));
    assert!(diff.effects.mark_focus_spent("fx-9"));
}

// --- C3 cursor warp: exact-once retained-request application ---
//
// The adapter acts only on `reply.warp_request`: the exact target must hold
// the live managed foreground, the pointer generation is re-read right
// before the move, and the request id is spent exactly once (before the
// setter, or on an already-there satisfaction). Failed gates hold with no
// spend so the core may re-publish the same request.

/// Coherent v4 retained-warp request for the C3 lane: the exact frozen
/// tuple the adapter acts on (never a point-only shape). `output`/
/// `workspace` are the `rig()` wire tokens; `pointer_baseline` matches the
/// scripted [`FakeNative`] witness default.
fn warp_request(reply: &WorldReplyV4, point: (i32, i32)) -> tiler_core::world_report::WarpRequest {
    tiler_core::world_report::WarpRequest {
        id: "warp-windows-test".to_owned(),
        target: reply
            .focus_request
            .as_ref()
            .map(|request| request.target.clone())
            .unwrap_or_else(|| WindowId("w1".to_owned())),
        revision: reply.state_revision,
        output: OutputId("o1".to_owned()),
        workspace: WorkspaceId("ws1".to_owned()),
        point,
        pointer_baseline: Some(1),
    }
}

fn warp_reply(rig: &Rig, focus: Option<FocusRequest>, point: (i32, i32)) -> WorldReplyV4 {
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.focus_request = focus;
    reply.warp_request = Some(warp_request(&reply, point));
    reply
}

#[test]
fn warp_applies_once_per_observation() {
    let rig = rig();
    let (mut diff, fresh, mut native) = warp_rig(&rig);
    let reply = warp_reply(&rig, Some(focus_request("fx-1", "w1")), (900, 300));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 1);
    assert!(native.is_foreground("w1"));
    assert_eq!(stats.cursor_warps, 1);
    assert_eq!(native.warp_calls, vec![(900, 300)]);
    assert_eq!(native.cursor, Some((900, 300)));
    // Duplicate delivery of the same observation never moves twice.
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.cursor_warps, 0);
    assert_eq!(native.warp_calls, vec![(900, 300)]);
    assert!(!stats.stopped_mid_apply);
}

#[test]
fn warp_same_id_on_a_new_observation_never_acts_again() {
    let rig = rig();
    let (mut diff, fresh, mut native) = warp_rig(&rig);
    let reply = warp_reply(&rig, Some(focus_request("fx-1", "w1")), (900, 300));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.cursor_warps, 1);
    assert_eq!(native.warp_calls, vec![(900, 300)]);
    // The core re-emits the same retained id under a NEWER observation
    // watermark: this is a fresh reply, not a duplicate delivery, so only
    // the exact-id spend fence can stop a second native move.
    let mut reissued = warp_reply(&rig, Some(focus_request("fx-1", "w1")), (900, 300));
    reissued.based_on_observation_seq = 8;
    reissued.state_revision = 2;
    diff.gate.current_obs = 8;
    let (stats, _, _) = apply(&mut diff, &reissued, &fresh, &mut native);
    assert_eq!(stats.cursor_warps, 0);
    assert_eq!(native.warp_calls, vec![(900, 300)]);
    assert_eq!(diff.warp_spent().as_deref(), Some("warp-windows-test"));
}

#[test]
fn warp_new_id_after_a_spent_id_acts_once() {
    let rig = rig();
    let (mut diff, fresh, mut native) = warp_rig(&rig);
    let reply = warp_reply(&rig, Some(focus_request("fx-1", "w1")), (900, 300));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.cursor_warps, 1);
    // A distinct generation-scoped id is not blocked by the earlier spend.
    let mut next = warp_reply(&rig, Some(focus_request("fx-2", "w1")), (910, 310));
    next.based_on_observation_seq = 8;
    next.state_revision = 2;
    next.warp_request.as_mut().unwrap().id = "warp-windows-test-2".to_owned();
    diff.gate.current_obs = 8;
    let (stats, _, _) = apply(&mut diff, &next, &fresh, &mut native);
    assert_eq!(stats.cursor_warps, 1);
    assert_eq!(native.warp_calls, vec![(900, 300), (910, 310)]);
    assert_eq!(diff.warp_spent().as_deref(), Some("warp-windows-test-2"));
}

#[test]
fn warp_skips_write_when_already_there_but_spends_the_id() {
    let rig = rig();
    let (mut diff, fresh, mut native) = warp_rig(&rig);
    native.cursor = Some((900, 300));
    let reply = warp_reply(&rig, Some(focus_request("fx-1", "w1")), (900, 300));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 1);
    assert_eq!(stats.cursor_warps, 0);
    assert!(native.warp_calls.is_empty());
    assert!(!stats.stopped_mid_apply);
    // Contract: an already-there satisfaction makes no native call but does
    // spend the exact id, so the core retires the request instead of
    // retaining it forever.
    assert_eq!(diff.warp_spent().as_deref(), Some("warp-windows-test"));
    // Duplicate delivery: already spent, still no call.
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.cursor_warps, 0);
    assert!(native.warp_calls.is_empty());
}

#[test]
fn warp_acts_without_a_focus_request_when_foreground_proves() {
    // The retained request is independent of the focus row: a satisfied
    // focus may have cleared it while the warp still awaits its spend.
    let rig = rig();
    let (mut diff, fresh, mut native) = warp_rig(&rig);
    native.foreground = Some("w1".to_owned());
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.warp_request = Some(warp_request(&reply, (900, 300)));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
    assert_eq!(stats.cursor_warps, 1);
    assert_eq!(native.warp_calls, vec![(900, 300)]);
    assert_eq!(diff.warp_spent().as_deref(), Some("warp-windows-test"));
}

#[test]
fn warp_holds_when_target_is_not_foreground_then_acts_later() {
    let rig = rig();
    let (mut diff, fresh, mut native) = warp_rig(&rig);
    native.foreground = Some("w2".to_owned());
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.warp_request = Some(warp_request(&reply, (900, 300)));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(stats.held >= 1);
    assert!(native.warp_calls.is_empty());
    assert_eq!(diff.warp_spent(), None);
    // The same retained request acts once the exact target holds the live
    // managed foreground.
    native.foreground = Some("w1".to_owned());
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.cursor_warps, 1);
    assert_eq!(native.warp_calls, vec![(900, 300)]);
    assert_eq!(diff.warp_spent().as_deref(), Some("warp-windows-test"));
}

#[test]
fn warp_vetoed_when_focus_view_not_shown() {
    // The focus holds (live view not shown), so the warp must not ride
    // ahead of it: held focus means no cursor motion.
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.cursor = Some((10, 10));
    let reply = warp_reply(&rig, Some(focus_request("fx-1", "w1")), (900, 300));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
    assert!(!native.is_foreground("w1"));
    assert_eq!(stats.cursor_warps, 0);
    assert!(native.warp_calls.is_empty());
    assert!(stats.held >= 1);
}

#[test]
fn warp_vetoed_when_last_focus_failed() {
    // The focus setter refuses, so the point dies with it: no warp on a
    // failed focus, and the observation still consumes.
    let rig = rig();
    let (mut diff, fresh, mut native) = warp_rig(&rig);
    native.fail_focus.insert("w1".to_owned());
    let reply = warp_reply(&rig, Some(focus_request("fx-1", "w1")), (900, 300));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
    assert!(!native.is_foreground("w1"));
    assert_eq!(stats.cursor_warps, 0);
    assert!(native.warp_calls.is_empty());
    assert!(stats.held >= 1);
    assert_eq!(native.cursor, Some((10, 10)));
}

#[test]
fn warp_refusal_holds_without_retry() {
    let rig = rig();
    let (mut diff, fresh, mut native) = warp_rig(&rig);
    native.fail_warp = true;
    let reply = warp_reply(&rig, Some(focus_request("fx-1", "w1")), (900, 300));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    // Explicit refusal: honestly held, no cursor motion, and the
    // observation is consumed so a duplicate delivery never retries a
    // stale point.
    assert_eq!(stats.cursor_warps, 0);
    assert_eq!(stats.held, 1);
    assert!(native.warp_calls.is_empty());
    assert_eq!(native.cursor, Some((10, 10)));
    assert_eq!(diff.warp_spent().as_deref(), Some("warp-windows-test"));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(native.warp_calls.is_empty());
    assert_eq!(stats.held, 0);
    assert!(!stats.stopped_mid_apply);
}

#[test]
fn warp_throw_stops_the_pass() {
    let rig = rig();
    let (mut diff, fresh, mut native) = warp_rig(&rig);
    native.throw_warp = true;
    let reply = warp_reply(&rig, Some(focus_request("fx-1", "w1")), (900, 300));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.cursor_warps, 0);
    assert!(stats.stopped_mid_apply);
    // Spend is marked before the setter, so even a throw acknowledges the
    // exact id and never retries it.
    assert_eq!(diff.warp_spent().as_deref(), Some("warp-windows-test"));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.cursor_warps, 0);
    assert!(!stats.stopped_mid_apply);
    assert_eq!(native.warp_calls.len(), 0);
}

#[test]
fn warp_holds_on_newer_pointer_generation_without_spending() {
    let rig = rig();
    let (mut diff, fresh, mut native) = warp_rig(&rig);
    native.foreground = Some("w1".to_owned());
    native.pointer_activity = Some(2);
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.warp_request = Some(warp_request(&reply, (900, 300)));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(stats.held >= 1);
    assert!(native.warp_calls.is_empty());
    assert_eq!(diff.warp_spent(), None);
    // Unknown witness is equally a hold (never spend on an unreadable
    // generation).
    native.pointer_activity = None;
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(stats.held >= 1);
    assert!(native.warp_calls.is_empty());
    assert_eq!(diff.warp_spent(), None);
    // Back at the baseline, the retained request may finally act.
    native.pointer_activity = Some(1);
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.cursor_warps, 1);
    assert_eq!(native.warp_calls, vec![(900, 300)]);
}

#[test]
fn warp_refuses_an_overbound_point_without_a_call_or_spend() {
    let rig = rig();
    let (mut diff, fresh, mut native) = warp_rig(&rig);
    native.foreground = Some("w1".to_owned());
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.warp_request = Some(warp_request(&reply, (40_000, 0)));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(stats.held >= 1);
    assert!(native.warp_calls.is_empty());
    assert_eq!(native.cursor, Some((10, 10)));
    assert_eq!(diff.warp_spent(), None);
}

#[test]
fn warp_capability_false_holds_without_a_call_or_spend() {
    let rig = rig();
    let (mut diff, fresh, mut native) = warp_rig(&rig);
    native.warp_capable = false;
    let reply = warp_reply(&rig, Some(focus_request("fx-1", "w1")), (900, 300));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert!(stats.held >= 1);
    assert!(native.warp_calls.is_empty());
    assert_eq!(diff.warp_spent(), None);
    // A capability flip without a fresh reply still cannot replay a spent
    // id: after the gate opens the same request acts exactly once.
    native.warp_capable = true;
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.cursor_warps, 1);
    assert_eq!(native.warp_calls, vec![(900, 300)]);
}

#[test]
fn warp_generation_reset_clears_dedup_and_spent_ack() {
    let rig = rig();
    let (mut diff, fresh, mut native) = warp_rig(&rig);
    let reply = warp_reply(&rig, Some(focus_request("fx-1", "w1")), (900, 300));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.cursor_warps, 1);
    assert_eq!(diff.warp_spent().as_deref(), Some("warp-windows-test"));
    assert!(diff.effects.spent_warps.contains("warp-windows-test"));
    diff.reset_generation("gen-2");
    assert_eq!(diff.warp_spent(), None);
    assert!(diff.effects.spent_warps.is_empty());
}

#[test]
fn report_carries_exact_scripted_witness_fields() {
    let rig = rig();
    let captured = capture_world(
        &rig.state.inputs(),
        Some(&rig.observed),
        &rig.retained,
        &rig.areas,
        1001,
    );
    let mut seq = WorldSequencer::bootstrap(ADAPTER, GENERATION).expect("bootstrap");
    // Default: the witness is not installed, so absence is reported as
    // `None`, never a synthesized zero.
    let report = seq.assemble(&captured, 7, None, None, 0, None);
    assert_eq!(report.pointer_activity, None);
    assert_eq!(report.warp_spent, None);
    // Scripted values ride the envelope unchanged.
    seq.note_report_witness(Some(9), Some("warp-3".to_owned()));
    let report = seq.assemble(&captured, 8, None, None, 0, None);
    assert_eq!(report.pointer_activity, Some(9));
    assert_eq!(report.warp_spent.as_deref(), Some("warp-3"));
    // A generation reset clears the retained spend acknowledgement.
    assert!(seq.reset_generation("gen-2"));
    let report = seq.assemble(&captured, 9, None, None, 0, None);
    assert_eq!(report.pointer_activity, None);
    assert_eq!(report.warp_spent, None);
}

#[test]
fn spent_warp_ack_comes_only_after_a_real_attempt() {
    let rig = rig();
    let (mut diff, fresh, mut native) = warp_rig(&rig);
    let reply = warp_reply(&rig, Some(focus_request("fx-1", "w1")), (900, 300));
    // Before any apply there is nothing spent.
    assert_eq!(diff.warp_spent(), None);
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.cursor_warps, 1);
    // The next report carries the exact spent id the core retires.
    assert_eq!(diff.warp_spent().as_deref(), Some("warp-windows-test"));
}

#[test]
fn ffc_request_focuses_hover_target_like_explicit_focus() {
    // The core's `ffc-<window>` hover id rides the standard one-shot
    // focus path: exact live view proves, the spent fence dedupes.
    let rig = rig();
    let (mut diff, fresh, mut native) = converted(&rig);
    native.views.insert(rig.out.clone(), rig.ws.clone());
    let mut reply = reply_shell(7, 1, &[(rig.out.as_str(), rig.ws.as_str())]);
    reply.focus_request = Some(focus_request("ffc-w1", "w1"));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 1);
    assert!(native.is_foreground("w1"));
    let (stats, _, _) = apply(&mut diff, &reply, &fresh, &mut native);
    assert_eq!(stats.effects, 0);
}
