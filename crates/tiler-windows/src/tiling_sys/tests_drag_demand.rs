//! Drag-demand regressions (offline, native-free): production START
//! drain plus refresh arming and retirement of drag demand, over the
//! pending-drop fixture in `super::pending_drop_tests`.
#![forbid(unsafe_code)]

use super::pending_drop_tests::{
    DEV_A, Fx, MOVER_CREATION, MOVER_HWND, MOVER_PID, MOVER_TOKEN, SIB_HWND, SIB_PID, SIB_TOKEN,
    mover_identity, mover_key, occ_key, pd_fixture, pd_observed, pd_restage_seed_frames,
    pd_seed_observed, pd_sib_edge_drop, sib_identity,
};
use super::{
    RenderCarrier, inject_pending_elevated, inject_pending_observe, inject_pending_suspend,
};
use tiler_core::geometry::Rect;

/// Script the identity seams `window_identity` consumes for the mover,
/// so a production START drain can prove its fresh key exactly as a
/// live member would.
fn pd_drag_identity_seams(fx: &mut Fx) -> super::observe::TestObservedProcess {
    // Passive wake: the refresh arm lands on a thread-less seam service,
    // never the real process-global side thread (its registration proof
    // stays in the serial lifecycle test).
    fx.state.cursor_wake = super::cursor_wake::CursorWake::test_passive();
    super::observe::clear_observed_process_cache();
    super::observe::inject_observed_window_pid(MOVER_HWND, MOVER_PID);
    super::observe::inject_observed_process(MOVER_PID, mover_identity(&fx.me), true, Ok(0x2000))
}

fn pd_drain_drag_event(fx: &mut Fx, event: super::observe::HookEvent) {
    {
        let queue_arc = super::observe::hook_queue();
        let mut queue = queue_arc.lock().expect("hook queue");
        queue.clear();
        queue.push(event);
    }
    let log = crate::owner_log::OwnerLog::disabled();
    super::run_loop_wait::drain_hook_edges(&mut fx.state, &fx.me, &log);
}

fn pd_mover_frame(fx: &Fx) -> Rect {
    fx.seed
        .windows
        .iter()
        .find(|row| row.lifetime.0 == MOVER_TOKEN)
        .and_then(|row| row.effective_frame)
        .expect("seed frames the mover")
}

/// Run the production refresh (the single drag arm point) with empty
/// injected observation and non-suspended seams re-armed per call. Sets
/// the real live-settings fixture the production arm requires (proof
/// paths without live settings never arm).
fn pd_refresh_drag(fx: &mut Fx) {
    if fx.state.settings_live.is_none() {
        fx.state.settings_live = Some(crate::settings::LiveSettings::fresh(
            crate::settings::Settings::default(),
            None,
        ));
    }
    inject_pending_observe(Vec::new(), Vec::new(), false);
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    super::refresh_drag_preview(
        &mut fx.state,
        &fx.me,
        &fx.store,
        &fx.dir,
        &fx.fulls,
        &fx.areas,
    );
}

/// Production refresh with a scripted cursor sample and the caller's
/// staged observation left intact (the no-target regression drives
/// the core bind/update sequence deterministically offline).
fn pd_refresh_drag_at(fx: &mut Fx, cursor: Option<(i32, i32)>) {
    if fx.state.settings_live.is_none() {
        fx.state.settings_live = Some(crate::settings::LiveSettings::fresh(
            crate::settings::Settings::default(),
            None,
        ));
    }
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    super::drag_preview::refresh_drag_preview_with_cursor(
        &mut fx.state,
        &fx.me,
        &fx.store,
        &fx.dir,
        &fx.fulls,
        &fx.areas,
        || cursor,
    );
}

/// Fresh armed drag fixture: production START drain + refresh arms
/// demand under the gesture identity (asserted), with the passive wake
/// seam. Every loss leg builds its own fixture through here so each
/// retirement assert runs from a genuinely armed state, never from an
/// already-retired identity left over by an earlier leg.
fn pd_armed_drag_fixture() -> (Fx, u64, super::observe::TestObservedProcess) {
    let mut fx = pd_fixture(true);
    let frame = pd_mover_frame(&fx);
    fx.state.stable.insert(MOVER_HWND, frame);
    fx.state.managed.insert(MOVER_HWND);
    let live = pd_drag_identity_seams(&mut fx);
    pd_drain_drag_event(
        &mut fx,
        super::observe::HookEvent::MoveSizeStart(MOVER_HWND as isize, 7),
    );
    assert!(fx.state.active.contains(&MOVER_HWND));
    assert!(fx.state.gesture_preview_start.contains_key(&MOVER_HWND));
    let gid = *fx
        .state
        .gesture_seq
        .get(&MOVER_HWND)
        .expect("START allocates the gesture identity");
    assert_eq!(super::drag_candidate_gid(&fx.state), gid);
    assert_eq!(fx.state.cursor_wake.armed_drag_gid(), 0);
    pd_refresh_drag(&mut fx);
    assert_eq!(
        fx.state.cursor_wake.armed_drag_gid(),
        gid,
        "proved START arms demand under the gesture identity"
    );
    (fx, gid, live)
}

#[test]
fn drag_demand_registers_on_proved_start_and_retires_on_loss() {
    // Production START drain + refresh: capture proves the fresh key,
    // binds the scoped member, and the refresh arms demand under the
    // gesture identity. The cheap candidate alone never arms. Each
    // loss leg below runs from its own freshly armed fixture: token
    // drift, member-tag drift, scope loss, and identity death each
    // retire demand on the same refresh, and restoring the lost proof
    // never rearms the retired identity for that gesture (only a
    // fresh START's new identity may). Esc retirement from armed and
    // END-then-fresh-START rearm are pinned in
    // `drag_demand_retires_on_topology_loss_esc_and_multi_mover`.
    // Token drift under the frozen key fences demand. A second entry
    // keeps the mover token present in the member table overall, so
    // only the frozen-key lookup (`token_ok`) can fence this leg: the
    // refresh's later any-token scope check passes by construction.
    {
        let (mut fx, _gid, _live) = pd_armed_drag_fixture();
        let key = mover_key();
        fx.state
            .member_tokens
            .insert(key.clone(), "w-other".to_owned());
        fx.state
            .member_tokens
            .insert(occ_key(), MOVER_TOKEN.to_owned());
        pd_refresh_drag(&mut fx);
        assert_eq!(fx.state.cursor_wake.armed_drag_gid(), 0);
        fx.state.member_tokens.insert(key, MOVER_TOKEN.to_owned());
        pd_refresh_drag(&mut fx);
        assert_eq!(
            fx.state.cursor_wake.armed_drag_gid(),
            0,
            "retired identity never rearms on restored token"
        );
    }
    // Member-tag drift likewise, from a fresh armed fixture. The
    // restore uses the tag START actually captured (the native read
    // on the synthetic HWND), never a scripted member tag the live
    // read cannot reproduce: restoring a non-captured value would
    // keep failing `tag_ok` and mask a missing retirement fence.
    {
        let (mut fx, _gid, _live) = pd_armed_drag_fixture();
        let captured_tag = fx
            .state
            .gesture_start_tag
            .get(&MOVER_HWND)
            .cloned()
            .expect("START captures the member tag");
        fx.state
            .gesture_start_tag
            .insert(MOVER_HWND, Some("stale-tag".to_owned()));
        pd_refresh_drag(&mut fx);
        assert_eq!(fx.state.cursor_wake.armed_drag_gid(), 0);
        fx.state.gesture_start_tag.insert(MOVER_HWND, captured_tag);
        let start = fx
            .state
            .gesture_preview_start
            .get(&MOVER_HWND)
            .cloned()
            .expect("START binds the preview source");
        assert!(
            super::drag_preview::preview_lifetime_ok(&fx.state, &fx.me, MOVER_HWND, &start),
            "restored tag proves the START lifetime again"
        );
        pd_refresh_drag(&mut fx);
        assert_eq!(
            fx.state.cursor_wake.armed_drag_gid(),
            0,
            "retired identity never rearms on restored tag"
        );
    }
    // Scope loss retires demand durably, from a fresh armed fixture.
    {
        let (mut fx, _gid, _live) = pd_armed_drag_fixture();
        fx.state.managed.remove(&MOVER_HWND);
        pd_refresh_drag(&mut fx);
        assert_eq!(fx.state.cursor_wake.armed_drag_gid(), 0);
        fx.state.managed.insert(MOVER_HWND);
        pd_refresh_drag(&mut fx);
        assert_eq!(
            fx.state.cursor_wake.armed_drag_gid(),
            0,
            "retired identity never rearms on restored scope"
        );
    }
    // Identity death (recycled process), from a fresh armed fixture.
    {
        let (mut fx, _gid, live) = pd_armed_drag_fixture();
        live.kill();
        pd_refresh_drag(&mut fx);
        assert_eq!(fx.state.cursor_wake.armed_drag_gid(), 0);
    }
    super::observe::clear_observed_process_cache();
}

#[test]
fn drag_demand_disarms_on_post_arm_no_target() {
    // Post-arm no-target disarm: the bind sample arms demand with no
    // overlay yet, the update sample publishes a bound preview, and
    // the single-window probe then fails on the synthetic HWND, so
    // the same refresh hides as `no-target` and retires demand
    // instead of waking a dead target until a later tick. The
    // refused bind half proves the update leg took the intended
    // post-arm probe path, not another refusal.
    let mut fx = pd_fixture(true);
    pd_restage_seed_frames(&mut fx);
    let frame = pd_mover_frame(&fx);
    fx.state.stable.insert(MOVER_HWND, frame);
    fx.state.managed.insert(MOVER_HWND);
    let _live = pd_drag_identity_seams(&mut fx);
    pd_drain_drag_event(
        &mut fx,
        super::observe::HookEvent::MoveSizeStart(MOVER_HWND as isize, 7),
    );
    assert!(fx.state.active.contains(&MOVER_HWND));
    let gid = *fx
        .state
        .gesture_seq
        .get(&MOVER_HWND)
        .expect("START allocates the gesture identity");
    assert_eq!(
        fx.state.cursor_wake.armed_drag_gid(),
        0,
        "the cheap candidate alone never arms"
    );
    // Script the probe outcomes the production drain sampled from the
    // real cursor/window (title-bar Move kind, grab point away from
    // the drop): offline determinism cannot use either native read.
    fx.state
        .move_kind
        .insert(MOVER_HWND, crate::group_underlay::MoveSizeKind::Move);
    fx.state.gesture_start_cursor.insert(MOVER_HWND, (10, 10));
    let drop = pd_sib_edge_drop(&fx);
    let preview = RenderCarrier::Preview.index();
    pd_refresh_drag_at(&mut fx, Some(drop));
    assert_eq!(
        fx.state.cursor_wake.armed_drag_gid(),
        gid,
        "bind sample arms demand under the gesture identity"
    );
    assert_eq!(
        fx.state.render_bridge.as_ref().expect("bridge").hide_reason[preview].as_deref(),
        Some("refused"),
        "bind sample refuses without an overlay (no probe reached)"
    );
    pd_refresh_drag_at(&mut fx, Some(drop));
    assert_eq!(
        fx.state.render_bridge.as_ref().expect("bridge").hide_reason[preview].as_deref(),
        Some("no-target"),
        "published preview reaches the failed target probe"
    );
    assert_eq!(
        fx.state.cursor_wake.armed_drag_gid(),
        0,
        "failed target probe disarms post-arm demand in the same sample"
    );
    super::observe::clear_observed_process_cache();
}

#[test]
fn drag_demand_retained_across_observe_failure_then_presents() {
    // Option 2 at the observe-failed edge: a post-arm enumeration
    // failure hides the preview but retains the same armed identity
    // while live settings hold and the open gesture is still the
    // armed one, so the next good sample re-proves and presents
    // instead of losing Raw Input wakes for the rest of the drag
    // (a retired identity could never rearm for this gesture).
    // Pre-arm, wrong-gid, and no-live-settings failures still clear.
    // Every leg drives the production refresh seam with the staged
    // observation; the single-window probe is scripted because the
    // native read cannot succeed on the synthetic HWND.
    use crate::render_handoff::{DesiredFrame, RenderCarrier as HandoffCarrier};
    super::observe::clear_observed_process_cache();
    let mut fx = pd_fixture(true);
    pd_restage_seed_frames(&mut fx);
    let frame = pd_mover_frame(&fx);
    fx.state.stable.insert(MOVER_HWND, frame);
    fx.state.managed.insert(MOVER_HWND);
    let _live = pd_drag_identity_seams(&mut fx);
    pd_drain_drag_event(
        &mut fx,
        super::observe::HookEvent::MoveSizeStart(MOVER_HWND as isize, 7),
    );
    assert!(fx.state.active.contains(&MOVER_HWND));
    let gid = *fx
        .state
        .gesture_seq
        .get(&MOVER_HWND)
        .expect("START allocates the gesture identity");
    fx.state
        .move_kind
        .insert(MOVER_HWND, crate::group_underlay::MoveSizeKind::Move);
    fx.state.gesture_start_cursor.insert(MOVER_HWND, (10, 10));
    let drop = pd_sib_edge_drop(&fx);
    let preview = RenderCarrier::Preview.index();
    // Bind sample arms demand under the gesture identity.
    pd_refresh_drag_at(&mut fx, Some(drop));
    assert_eq!(
        fx.state.cursor_wake.armed_drag_gid(),
        gid,
        "bind sample arms demand under the gesture identity"
    );
    assert_eq!(
        fx.state.render_bridge.as_ref().expect("bridge").hide_reason[preview].as_deref(),
        Some("refused"),
        "bind sample refuses without an overlay (no probe reached)"
    );
    // Script a successful probe so the next good sample can present
    // through the production post path.
    let probe = pd_observed(
        MOVER_HWND,
        MOVER_TOKEN,
        MOVER_PID,
        MOVER_CREATION,
        &fx.me,
        frame,
    );
    super::observe::inject_drag_preview_probe(MOVER_HWND, Ok(probe));
    // Post-arm enumeration failure: preview hides, demand retains
    // the same armed identity (not retired, not rearmed).
    inject_pending_observe(Vec::new(), Vec::new(), true);
    inject_pending_suspend(Some(false));
    inject_pending_elevated(Some(false));
    super::drag_preview::refresh_drag_preview_with_cursor(
        &mut fx.state,
        &fx.me,
        &fx.store,
        &fx.dir,
        &fx.fulls,
        &fx.areas,
        || Some(drop),
    );
    assert_eq!(
        fx.state.render_bridge.as_ref().expect("bridge").hide_reason[preview].as_deref(),
        Some("observe-failed"),
        "failed enumeration hides the preview as today"
    );
    assert_eq!(
        fx.state.cursor_wake.armed_drag_gid(),
        gid,
        "post-arm failure retains the same armed gesture identity"
    );
    // Next good sample: same identity, preview presents through the
    // bridged post (desired frame queued, no hide posted).
    pd_restage_seed_frames(&mut fx);
    let gens_before = fx.state.render_bridge.as_ref().expect("bridge").gens[preview];
    pd_refresh_drag_at(&mut fx, Some(drop));
    assert_eq!(
        fx.state.cursor_wake.armed_drag_gid(),
        gid,
        "good sample keeps the same armed identity"
    );
    let bridge = fx.state.render_bridge.as_ref().expect("bridge");
    assert!(
        bridge.gens[preview] > gens_before,
        "good sample posts a new preview generation"
    );
    assert!(
        !bridge.hide_posted[preview],
        "presented sample posts no hide"
    );
    let channels = bridge.channels.clone();
    match channels.take_desired(HandoffCarrier::Preview) {
        Some(DesiredFrame::Preview(frame)) => {
            assert_eq!(frame.anchor_token, MOVER_TOKEN, "preview names the mover");
            assert_eq!(frame.anchor_hwnd, MOVER_HWND, "preview anchors the mover");
            assert!(frame.outer.w > 0 && frame.outer.h > 0, "core-derived rect");
            assert_eq!(frame.lifetime.pid, MOVER_PID);
            assert_eq!(frame.lifetime.creation, MOVER_CREATION);
        }
        other => panic!("expected a posted preview desired frame, got {other:?}"),
    }
    // Pre-arm failure: never armed, so the failed enumeration clears
    // (stays 0) and does not poison the identity; the next good
    // sample still arms the same gesture.
    {
        let mut fx = pd_fixture(true);
        pd_restage_seed_frames(&mut fx);
        let frame = pd_mover_frame(&fx);
        fx.state.stable.insert(MOVER_HWND, frame);
        fx.state.managed.insert(MOVER_HWND);
        let _live = pd_drag_identity_seams(&mut fx);
        pd_drain_drag_event(
            &mut fx,
            super::observe::HookEvent::MoveSizeStart(MOVER_HWND as isize, 7),
        );
        let gid = *fx
            .state
            .gesture_seq
            .get(&MOVER_HWND)
            .expect("START allocates the gesture identity");
        assert_eq!(fx.state.cursor_wake.armed_drag_gid(), 0, "never armed");
        fx.state
            .move_kind
            .insert(MOVER_HWND, crate::group_underlay::MoveSizeKind::Move);
        fx.state.gesture_start_cursor.insert(MOVER_HWND, (10, 10));
        let drop = pd_sib_edge_drop(&fx);
        inject_pending_observe(Vec::new(), Vec::new(), true);
        inject_pending_suspend(Some(false));
        inject_pending_elevated(Some(false));
        super::drag_preview::refresh_drag_preview_with_cursor(
            &mut fx.state,
            &fx.me,
            &fx.store,
            &fx.dir,
            &fx.fulls,
            &fx.areas,
            || Some(drop),
        );
        assert_eq!(
            fx.state.cursor_wake.armed_drag_gid(),
            0,
            "pre-arm failure clears (stays unarmed)"
        );
        pd_restage_seed_frames(&mut fx);
        pd_refresh_drag_at(&mut fx, Some(drop));
        assert_eq!(
            fx.state.cursor_wake.armed_drag_gid(),
            gid,
            "good sample still arms the same gesture after a pre-arm failure"
        );
    }
    // Wrong-gid failure: the armed identity no longer names the open
    // gesture (superseded in the table), so the failure clears and
    // retires it; the next good sample cannot rearm the retired gid.
    {
        let (mut fx, gid, _live) = pd_armed_drag_fixture();
        fx.state.gesture_seq.insert(MOVER_HWND, gid + 1);
        inject_pending_observe(Vec::new(), Vec::new(), true);
        inject_pending_suspend(Some(false));
        inject_pending_elevated(Some(false));
        super::drag_preview::refresh_drag_preview_with_cursor(
            &mut fx.state,
            &fx.me,
            &fx.store,
            &fx.dir,
            &fx.fulls,
            &fx.areas,
            || Some((10, 10)),
        );
        assert_eq!(
            fx.state.cursor_wake.armed_drag_gid(),
            0,
            "wrong-gid failure clears armed demand"
        );
        fx.state.gesture_seq.insert(MOVER_HWND, gid);
        pd_refresh_drag(&mut fx);
        assert_eq!(
            fx.state.cursor_wake.armed_drag_gid(),
            0,
            "retired identity never rearms on the next good sample"
        );
    }
    // Unset-settings failure: proof paths never retain demand.
    {
        let (mut fx, _gid, _live) = pd_armed_drag_fixture();
        fx.state.settings_live = None;
        inject_pending_observe(Vec::new(), Vec::new(), true);
        inject_pending_suspend(Some(false));
        inject_pending_elevated(Some(false));
        super::drag_preview::refresh_drag_preview_with_cursor(
            &mut fx.state,
            &fx.me,
            &fx.store,
            &fx.dir,
            &fx.fulls,
            &fx.areas,
            || Some((10, 10)),
        );
        assert_eq!(
            fx.state.cursor_wake.armed_drag_gid(),
            0,
            "unset-settings failure clears armed demand"
        );
    }
    super::observe::clear_observed_process_cache();
}

#[test]
fn drag_demand_retires_on_workspace_mode_cancel_from_armed() {
    // Armed-state workspace-mode cancellation: cancelling the gesture
    // effects for the armed window's workspace retires drag demand on
    // the same call, with no refresh run in between.
    let (mut fx, gid, _live) = pd_armed_drag_fixture();
    assert_eq!(fx.state.cursor_wake.armed_drag_gid(), gid);
    let ws_a = fx.ws_a.clone();
    super::workspace_mode::cancel_workspace_effects(&mut fx.state, DEV_A, &ws_a);
    assert_eq!(
        fx.state.cursor_wake.armed_drag_gid(),
        0,
        "workspace-mode cancel retires armed drag demand"
    );
    assert_eq!(super::drag_candidate_gid(&fx.state), 0);
    assert!(!fx.state.gesture_before.contains_key(&MOVER_HWND));
    super::observe::clear_observed_process_cache();
}

#[test]
fn same_turn_end_start_distinct_identity_fence() {
    // Same-turn END + coalesced new START on a DISTINCT HWND (a
    // repeated START for the same HWND retains its gesture identity
    // until settle, so it cannot exercise this fence): the old pending
    // bit, claimed under the ended gesture's identity, must not count
    // for the new identity, and the pre-refresh tick gate must retire
    // the old armed identity. Discriminated claim: the production
    // fence helpers the tick gates consult (`drag_wake_counts`,
    // `drag_demand_must_retire`), asserted pre-refresh. A tick-level
    // wake assertion would be masked by the gesture-sampling promotion
    // on the open new gesture, so no TickFlow claim is made here.
    let (mut fx, gid_a, _live_a) = pd_armed_drag_fixture();
    // Stage the sibling as a real distinct START: stable PRE frame,
    // managed scope, and scripted identity seams so production capture
    // proves its fresh key and binds it exactly like the mover's.
    let sib_frame = fx
        .seed
        .windows
        .iter()
        .find(|row| row.lifetime.0 == SIB_TOKEN)
        .and_then(|row| row.effective_frame)
        .expect("seed frames the sibling");
    fx.state.stable.insert(SIB_HWND, sib_frame);
    fx.state.managed.insert(SIB_HWND);
    super::observe::inject_observed_window_pid(SIB_HWND, SIB_PID);
    let _live_b =
        super::observe::inject_observed_process(SIB_PID, sib_identity(&fx.me), true, Ok(0x2000));
    // One drain batch: END the armed gesture, START the new one.
    {
        let queue_arc = super::observe::hook_queue();
        let mut queue = queue_arc.lock().expect("hook queue");
        queue.clear();
        queue.push(super::observe::HookEvent::MoveSizeEnd(
            MOVER_HWND as isize,
            Some((10, 10)),
            7,
        ));
        queue.push(super::observe::HookEvent::MoveSizeStart(
            SIB_HWND as isize,
            7,
        ));
    }
    let log = crate::owner_log::OwnerLog::disabled();
    super::run_loop_wait::drain_hook_edges(&mut fx.state, &fx.me, &log);
    assert!(!fx.state.active.contains(&MOVER_HWND));
    assert!(fx.state.active.contains(&SIB_HWND));
    assert!(
        fx.state.gesture_preview_start.contains_key(&SIB_HWND),
        "distinct START binds through real staged identity"
    );
    let gid_b = *fx
        .state
        .gesture_seq
        .get(&SIB_HWND)
        .expect("distinct START allocates its own gesture identity");
    assert_ne!(gid_b, gid_a);
    assert_eq!(super::drag_candidate_gid(&fx.state), gid_b);
    assert_eq!(
        fx.state.cursor_wake.armed_drag_gid(),
        gid_a,
        "the drain alone never disarms; the tick fence is the next step"
    );
    // The fence: old pending identity does not count for the new
    // gesture, the new identity counts for itself, and unarmed never
    // counts. Retirement: the old armed identity must retire this
    // turn; the new identity (not yet armed by any refresh) must not
    // be treated as armed.
    assert!(
        !super::run_loop_tick::drag_wake_counts(&fx.state, gid_a),
        "old pending cannot promote a wake for the distinct identity"
    );
    assert!(super::run_loop_tick::drag_wake_counts(&fx.state, gid_b));
    assert!(!super::run_loop_tick::drag_wake_counts(&fx.state, 0));
    assert!(super::run_loop_tick::drag_demand_must_retire(
        &fx.state, gid_a
    ));
    assert!(!super::run_loop_tick::drag_demand_must_retire(
        &fx.state, gid_b
    ));
    super::observe::clear_observed_process_cache();
}

#[test]
fn drag_demand_retires_on_topology_loss_esc_and_multi_mover() {
    // Scope/topology loss: the START output leaves the wire topology,
    // so the refresh's `wire_of` proof fails and demand retires on the
    // same refresh instead of waking turns indefinitely.
    let mut fx = pd_fixture(true);
    let frame = pd_mover_frame(&fx);
    fx.state.stable.insert(MOVER_HWND, frame);
    fx.state.managed.insert(MOVER_HWND);
    let _live = pd_drag_identity_seams(&mut fx);
    pd_drain_drag_event(
        &mut fx,
        super::observe::HookEvent::MoveSizeStart(MOVER_HWND as isize, 7),
    );
    let gid = *fx
        .state
        .gesture_seq
        .get(&MOVER_HWND)
        .expect("START allocates the gesture identity");
    pd_refresh_drag(&mut fx);
    assert_eq!(fx.state.cursor_wake.armed_drag_gid(), gid);
    let wire = fx.state.output_tokens.remove(DEV_A).expect("seeded wire");
    pd_refresh_drag(&mut fx);
    assert_eq!(fx.state.cursor_wake.armed_drag_gid(), 0);
    // Restoring the topology still cannot rearm the retired identity;
    // only a fresh START (new identity, after END settle) arms again.
    fx.state.output_tokens.insert(DEV_A.to_owned(), wire);
    pd_refresh_drag(&mut fx);
    assert_eq!(fx.state.cursor_wake.armed_drag_gid(), 0);
    pd_drain_drag_event(
        &mut fx,
        super::observe::HookEvent::MoveSizeEnd(MOVER_HWND as isize, Some((10, 10)), 7),
    );
    let _restaged = pd_seed_observed(&mut fx);
    super::gesture_tick::gesture_tick(
        &mut fx.state,
        &fx.me,
        &fx.store,
        &fx.dir,
        &fx.fulls,
        &fx.areas,
        &[MOVER_HWND],
    );
    assert!(!fx.state.gesture_seq.contains_key(&MOVER_HWND));
    let _live2 = pd_drag_identity_seams(&mut fx);
    pd_drain_drag_event(
        &mut fx,
        super::observe::HookEvent::MoveSizeStart(MOVER_HWND as isize, 7),
    );
    let gid2 = *fx
        .state
        .gesture_seq
        .get(&MOVER_HWND)
        .expect("fresh START allocates a new gesture identity");
    assert_ne!(gid2, gid);
    assert_eq!(super::drag_candidate_gid(&fx.state), gid2);
    pd_refresh_drag(&mut fx);
    assert_eq!(fx.state.cursor_wake.armed_drag_gid(), gid2);
    // Esc latch from the armed state retires demand (fresh fixture:
    // the Esc refresh consumes the binding permanently).
    let mut fx = pd_fixture(true);
    let frame = pd_mover_frame(&fx);
    fx.state.stable.insert(MOVER_HWND, frame);
    fx.state.managed.insert(MOVER_HWND);
    let _live = pd_drag_identity_seams(&mut fx);
    pd_drain_drag_event(
        &mut fx,
        super::observe::HookEvent::MoveSizeStart(MOVER_HWND as isize, 7),
    );
    let gid = *fx
        .state
        .gesture_seq
        .get(&MOVER_HWND)
        .expect("START allocates the gesture identity");
    pd_refresh_drag(&mut fx);
    assert_eq!(fx.state.cursor_wake.armed_drag_gid(), gid);
    fx.state.esc_latched.insert(MOVER_HWND);
    pd_refresh_drag(&mut fx);
    assert_eq!(fx.state.cursor_wake.armed_drag_gid(), 0);
    // Multi-mover: a second managed candidate (unbound, no fresh key)
    // joins. The cheap candidate counts movers before any binding
    // filter, so it yields none, and the refresh refuses both.
    let mut fx = pd_fixture(true);
    let frame = pd_mover_frame(&fx);
    fx.state.stable.insert(MOVER_HWND, frame);
    fx.state.managed.insert(MOVER_HWND);
    let _live = pd_drag_identity_seams(&mut fx);
    pd_drain_drag_event(
        &mut fx,
        super::observe::HookEvent::MoveSizeStart(MOVER_HWND as isize, 7),
    );
    let gid = *fx
        .state
        .gesture_seq
        .get(&MOVER_HWND)
        .expect("START allocates the gesture identity");
    pd_refresh_drag(&mut fx);
    assert_eq!(fx.state.cursor_wake.armed_drag_gid(), gid);
    let sib_frame = fx
        .seed
        .windows
        .iter()
        .find(|row| row.lifetime.0 == SIB_TOKEN)
        .and_then(|row| row.effective_frame)
        .expect("seed frames the sibling");
    fx.state.stable.insert(SIB_HWND, sib_frame);
    fx.state.managed.insert(SIB_HWND);
    pd_drain_drag_event(
        &mut fx,
        super::observe::HookEvent::MoveSizeStart(SIB_HWND as isize, 7),
    );
    assert!(fx.state.active.contains(&SIB_HWND));
    assert!(!fx.state.gesture_preview_start.contains_key(&SIB_HWND));
    assert_eq!(super::drag_candidate_gid(&fx.state), 0);
    pd_refresh_drag(&mut fx);
    assert_eq!(fx.state.cursor_wake.armed_drag_gid(), 0);
    super::observe::clear_observed_process_cache();
}

#[test]
fn drag_demand_never_registers_without_fresh_key_proof() {
    // No identity proof at START: capture stores no key and no binding,
    // so demand never registers even though the gesture is active and
    // managed.
    let mut fx = pd_fixture(true);
    let frame = pd_mover_frame(&fx);
    fx.state.stable.insert(MOVER_HWND, frame);
    fx.state.managed.insert(MOVER_HWND);
    super::observe::clear_observed_process_cache();
    pd_drain_drag_event(
        &mut fx,
        super::observe::HookEvent::MoveSizeStart(MOVER_HWND as isize, 7),
    );
    assert!(fx.state.active.contains(&MOVER_HWND));
    assert!(!fx.state.gesture_start_key.contains_key(&MOVER_HWND));
    assert!(!fx.state.gesture_preview_start.contains_key(&MOVER_HWND));
    assert_eq!(fx.state.cursor_wake.armed_drag_gid(), 0);
    pd_refresh_drag(&mut fx);
    assert_eq!(fx.state.cursor_wake.armed_drag_gid(), 0);
    // Recycled member: the fresh key proves a different creation than
    // the scoped member key, so binding selection refuses it and demand
    // never registers on the stale scoped row.
    let mut fx = pd_fixture(true);
    let frame = pd_mover_frame(&fx);
    fx.state.stable.insert(MOVER_HWND, frame);
    fx.state.managed.insert(MOVER_HWND);
    super::observe::clear_observed_process_cache();
    super::observe::inject_observed_window_pid(MOVER_HWND, MOVER_PID);
    let mut recycled = mover_identity(&fx.me);
    recycled.process_creation = "creation-recycled".to_owned();
    let _live = super::observe::inject_observed_process(MOVER_PID, recycled, true, Ok(0x2000));
    pd_drain_drag_event(
        &mut fx,
        super::observe::HookEvent::MoveSizeStart(MOVER_HWND as isize, 7),
    );
    assert!(fx.state.gesture_start_key.contains_key(&MOVER_HWND));
    assert!(!fx.state.gesture_preview_start.contains_key(&MOVER_HWND));
    // The cheap candidate names the gesture, but the refresh's
    // no-start refusal keeps demand disarmed: candidate alone never arms.
    let gid = *fx
        .state
        .gesture_seq
        .get(&MOVER_HWND)
        .expect("START allocates the gesture identity");
    assert_eq!(super::drag_candidate_gid(&fx.state), gid);
    pd_refresh_drag(&mut fx);
    assert_eq!(fx.state.cursor_wake.armed_drag_gid(), 0);
    super::observe::clear_observed_process_cache();
}
