#![forbid(unsafe_code)]
//! Composed select-back/stay, re-hide cycle, unknown-baseline hold,
//! cross-output sends, and two-way switch-view composition over the
//! production actuator.
//!
//! Split from the composition module at the file-size review;
//! composition-local helpers come from the composition module via
//! `use super::*;`.

use super::*;

/// Live leg1 prefix as a production-seam regression: bootstrap two source
/// tiles plus a sticky anchor, fresh-trailing FOLLOW, observed convergence,
/// select-back, then STAY to trailing. The stay mover must hide through the
/// per-member `move_membership` path (stay retains no view flight by design)
/// while the followed-away tile stays hidden with its homing retained, and
/// the source view never moves. Receipts prove only through the scripted
/// desktop (`S_VISIBLE` flips on hide, frames move on write): the assertions
/// below read those independent readbacks, never setter echoes.
#[test]
fn composed_follow_selectback_stay_hides_and_settles() {
    let mut env = env_with(203_101);
    let out = env.state.output_token(DEV1);
    let n1 = win_key(203_101, 2311, "proc-311");
    let n2 = win_key(203_102, 2312, "proc-312");
    let anchor = win_key(203_103, 2313, "proc-313");
    for (key, token) in [(&n1, "w1"), (&n2, "w2"), (&anchor, "w0")] {
        admit_bare(&mut env, key, token);
        script_live(key, token, rect(0, 0, 800, 600), plain_facts());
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
    crate::product_hide::sys::fake::register_marks(anchor.hwnd);
    env.state.seed_sticky(anchor.clone(), false);
    let mut owner = WorldOwner::bootstrap_ids(ADAPTER, GENERATION).expect("owner");
    let areas = one_area();
    let fulls = env.fulls.clone();
    // Bootstrap: all three prove homing; the anchor never leaves.
    let observed = live_visible_observed();
    live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        None,
    );
    let current = owner.engine().logical_view(&out).expect("current view");
    // Fresh trailing FOLLOW of n1 (leg1 `send0-fresh-o0`): mover visible on
    // the trailing view, sibling hidden, anchor held.
    let observed = live_visible_observed();
    let follow = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        n1.hwnd,
        Some(WorldCommand::SendNumbered {
            window: tiler_core::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            source: SendSource::Explicit(OutputId(out.clone())),
            index: 0,
            follow: true,
        }),
    );
    let follow_op = window_op(&follow.reply, "w1");
    let trail1 = owner
        .engine()
        .logical_view(&out)
        .expect("follow commits the trailing view");
    assert_ne!(trail1, current, "follow moves the view: {trail1:?}");
    assert!(
        S_VISIBLE.with(|m| m.borrow().contains(&n1.hwnd)),
        "mover visible"
    );
    assert!(
        !S_VISIBLE.with(|m| m.borrow().contains(&n2.hwnd)),
        "sibling hidden: {:?} {:?}",
        follow.members,
        follow.views
    );
    assert!(
        S_VISIBLE.with(|m| m.borrow().contains(&anchor.hwnd)),
        "sticky anchor holds"
    );
    // Observed convergence: the follow settles with no replay.
    let observed = live_visible_observed();
    assert_eq!(observed.len(), 2, "mover plus anchor read visible");
    let converged = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        None,
    );
    assert!(
        converged.reply.transfers.is_empty(),
        "follow settles: {:?}",
        converged.reply.transfers
    );
    assert!(
        !has_any_attempt(&converged, &follow_op),
        "no replay: {:?} {:?}",
        converged.members,
        converged.views
    );
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&(out.clone(), trail1.clone())),
        "followed-away tile retains its hidden-target homing"
    );
    // Select back to the source view (leg1 `sel1-o0`): n1 hidden, n2 back.
    let ring = owner.engine().logical_ring(&out);
    let back_index = ring
        .iter()
        .position(|id| id == &current)
        .expect("source in ring") as u8
        + 1;
    let observed = live_visible_observed();
    let select = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        n1.hwnd,
        Some(WorldCommand::SelectNumbered {
            output: Some(OutputId(out.clone())),
            index: back_index,
        }),
    );
    assert!(
        !S_VISIBLE.with(|m| m.borrow().contains(&n1.hwnd)),
        "followed-away tile hidden after select-back: ready={} view={:?} transfers={:?} scopes={:?}",
        select.reply.ready,
        published_view(&select.reply, &out),
        select.reply.transfers,
        scope_summary(&select.reply)
    );
    assert!(
        S_VISIBLE.with(|m| m.borrow().contains(&n2.hwnd)),
        "sibling back"
    );
    let observed = live_visible_observed();
    let reseated = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        n2.hwnd,
        None,
    );
    assert!(
        reseated
            .reply
            .transfers
            .iter()
            .all(|t| t.kind == TransferKind::View),
        "select-back carries no member flight: transfers={:?} view={:?} scopes={:?}",
        reseated.reply.transfers,
        published_view(&reseated.reply, &out),
        scope_summary(&reseated.reply)
    );
    assert_eq!(
        env.state.applied_views.get(&out),
        Some(&current),
        "source view restored"
    );
    // STAY n2 to trailing (leg1 `stay0-o0`): the mover leaves the visible
    // set through the per-member hide path; the view never follows and the
    // hidden n1 keeps its homing.
    let observed = live_visible_observed();
    let stay = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        n2.hwnd,
        Some(WorldCommand::SendNumbered {
            window: tiler_core::directional::WindowSubject::Window(WindowId("w2".to_owned())),
            source: SendSource::Explicit(OutputId(out.clone())),
            index: 0,
            follow: false,
        }),
    );
    let stay_op = window_op(&stay.reply, "w2");
    assert!(
        applied_of_members(&stay.members, &stay.views, &stay_op),
        "stay transfer applies: {:?} {:?}",
        stay.members,
        stay.views
    );
    assert!(
        !S_VISIBLE.with(|m| m.borrow().contains(&n2.hwnd)),
        "stayed window reads invisible"
    );
    assert!(
        !S_VISIBLE.with(|m| m.borrow().contains(&n1.hwnd)),
        "followed-away tile stays hidden"
    );
    assert!(
        S_VISIBLE.with(|m| m.borrow().contains(&anchor.hwnd)),
        "anchor holds through stay"
    );
    let stay_home = env
        .state
        .applied_homing
        .get("w2")
        .expect("stay homing proves through the hide")
        .clone();
    assert_ne!(stay_home.1, current, "stay leaves the source view");
    assert_eq!(
        env.state.applied_views.get(&out),
        Some(&current),
        "stay never moves the view"
    );
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&(out.clone(), trail1.clone())),
        "hidden target member retains its homing"
    );
    // Next report settles on the hidden receipts.
    let observed = live_visible_observed();
    assert_eq!(observed.len(), 1, "only the anchor reads visible");
    assert_eq!(observed[0].hwnd, anchor.hwnd);
    let settled = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        None,
    );
    assert!(
        settled
            .reply
            .transfers
            .iter()
            .all(|t| t.kind == TransferKind::View),
        "stay settles: {:?}",
        settled.reply.transfers
    );
    assert_eq!(
        env.state.applied_homing.get("w2"),
        Some(&stay_home),
        "stay homing retained"
    );
}

/// Live stage2b return leg as a production-seam regression (stay-fix
/// follow-up): after follow/select-back/stay settles, select back to the
/// follow domain (reveals n1), follow-send n1 home, then select into the
/// stay domain whose sole member is still hidden. The select must reveal
/// n2 through the batch path and settle with no unreadable hold and no
/// manual rescue. Drives the real owner plus the real actuator with a
/// scripted desktop; assertions read independent readbacks only.
#[test]
fn composed_stay_return_select_reveals_hidden_and_settles() {
    let mut env = env_with(203_201);
    let out = env.state.output_token(DEV1);
    let n1 = win_key(203_201, 2321, "proc-321");
    let n2 = win_key(203_202, 2322, "proc-322");
    let anchor = win_key(203_203, 2323, "proc-323");
    for (key, token) in [(&n1, "w1"), (&n2, "w2"), (&anchor, "w0")] {
        admit_bare(&mut env, key, token);
        script_live(key, token, rect(0, 0, 800, 600), plain_facts());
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
    crate::product_hide::sys::fake::register_marks(anchor.hwnd);
    env.state.seed_sticky(anchor.clone(), false);
    let mut owner = WorldOwner::bootstrap_ids(ADAPTER, GENERATION).expect("owner");
    let areas = one_area();
    let fulls = env.fulls.clone();
    let index_of = |owner: &WorldOwner, id: &str| {
        owner
            .engine()
            .logical_ring(&out)
            .iter()
            .position(|w| w == id)
            .expect("in ring") as u8
            + 1
    };
    // Bootstrap.
    let observed = live_visible_observed();
    live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        None,
    );
    let current = owner.engine().logical_view(&out).expect("current view");
    // Follow n1 to trailing.
    let observed = live_visible_observed();
    let follow = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        n1.hwnd,
        Some(WorldCommand::SendNumbered {
            window: tiler_core::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            source: SendSource::Explicit(OutputId(out.clone())),
            index: 0,
            follow: true,
        }),
    );
    let trail1 = owner.engine().logical_view(&out).expect("trailing view");
    assert_ne!(trail1, current);
    let follow_op = window_op(&follow.reply, "w1");
    let observed = live_visible_observed();
    let converged = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        None,
    );
    assert!(
        converged.reply.transfers.is_empty(),
        "follow settles: {:?}",
        converged.reply.transfers
    );
    assert!(
        !has_any_attempt(&converged, &follow_op),
        "no replay: {:?} {:?}",
        converged.members,
        converged.views
    );
    assert_all_controlled("follow-settle", &converged.reply);
    // Select back to source: n1 hidden, n2 back.
    let observed = live_visible_observed();
    let back_index = index_of(&owner, &current);
    let back = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        n1.hwnd,
        Some(WorldCommand::SelectNumbered {
            output: Some(OutputId(out.clone())),
            index: back_index,
        }),
    );
    assert!(
        !S_VISIBLE.with(|m| m.borrow().contains(&n1.hwnd)),
        "n1 hidden: focus={:?} members={:?} views={:?}",
        back.reply.focus_request,
        back.members,
        back.views
    );
    assert!(S_VISIBLE.with(|m| m.borrow().contains(&n2.hwnd)), "n2 back");
    let observed = live_visible_observed();
    let reseated = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        None,
    );
    assert!(
        reseated
            .reply
            .transfers
            .iter()
            .all(|t| t.kind == TransferKind::View),
        "select-back settles: {:?}",
        reseated.reply.transfers
    );
    assert_all_controlled("select-back-settle", &reseated.reply);
    // Stay n2 to trailing: hides, applies, view stays.
    let observed = live_visible_observed();
    let stay = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        n2.hwnd,
        Some(WorldCommand::SendNumbered {
            window: tiler_core::directional::WindowSubject::Window(WindowId("w2".to_owned())),
            source: SendSource::Explicit(OutputId(out.clone())),
            index: 0,
            follow: false,
        }),
    );
    let stay_op = window_op(&stay.reply, "w2");
    assert!(
        applied_of_members(&stay.members, &stay.views, &stay_op),
        "stay applies: {:?} {:?}",
        stay.members,
        stay.views
    );
    assert!(
        !S_VISIBLE.with(|m| m.borrow().contains(&n2.hwnd)),
        "n2 hidden by stay"
    );
    let stay_home = env
        .state
        .applied_homing
        .get("w2")
        .expect("stay homing proves")
        .clone();
    assert_ne!(stay_home.1, current);
    let observed = live_visible_observed();
    let settled = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        None,
    );
    assert!(
        settled
            .reply
            .transfers
            .iter()
            .all(|t| t.kind == TransferKind::View),
        "stay settles: {:?}",
        settled.reply.transfers
    );
    assert_all_controlled("stay-settle", &settled.reply);
    // Return leg 1: select back to the follow domain (reveals n1).
    let observed = live_visible_observed();
    let trail_index = index_of(&owner, &trail1);
    let back = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        n1.hwnd,
        Some(WorldCommand::SelectNumbered {
            output: Some(OutputId(out.clone())),
            index: trail_index,
        }),
    );
    assert_eq!(
        owner.engine().logical_view(&out).as_deref(),
        Some(trail1.as_str())
    );
    assert!(
        S_VISIBLE.with(|m| m.borrow().contains(&n1.hwnd)),
        "n1 revealed: {:?} {:?}",
        back.members,
        back.views
    );
    assert!(
        !S_VISIBLE.with(|m| m.borrow().contains(&n2.hwnd)),
        "n2 stays hidden"
    );
    let observed = live_visible_observed();
    let reseated = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        None,
    );
    assert!(
        reseated
            .reply
            .transfers
            .iter()
            .all(|t| t.kind == TransferKind::View),
        "return select settles: {:?}",
        reseated.reply.transfers
    );
    assert_all_controlled("return-select-settle", &reseated.reply);
    // Sendback: follow-send n1 home to the source view.
    let observed = live_visible_observed();
    let home_index = index_of(&owner, &current);
    let sendback = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        n1.hwnd,
        Some(WorldCommand::SendNumbered {
            window: tiler_core::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            source: SendSource::Explicit(OutputId(out.clone())),
            index: home_index,
            follow: true,
        }),
    );
    let sendback_op = window_op(&sendback.reply, "w1");
    // Pre-proven hidden arrival: no member or view setter runs, so no raw
    // attempt rides. Settlement happens on the next report from the staged
    // hidden receipt; the transfer is retained meanwhile.
    assert!(
        has_any_attempt(&sendback, &sendback_op),
        "sendback dispatches the direct member move: {:?}",
        sendback.members
    );
    assert!(
        applied_of_members(&sendback.members, &sendback.views, &sendback_op),
        "sendback proves the target: {:?} {:?}",
        sendback.members,
        sendback.views
    );
    assert!(
        sendback
            .reply
            .transfers
            .iter()
            .any(|t| t.operation_id == sendback_op),
        "sendback retained for settlement: {:?}",
        sendback.reply.transfers
    );
    assert!(
        S_VISIBLE.with(|m| m.borrow().contains(&n1.hwnd)),
        "n1 visible after sendback"
    );
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&(out.clone(), current.clone())),
        "n1 homing home"
    );
    let observed = live_visible_observed();
    let reseated = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        None,
    );
    assert!(
        reseated.reply.transfers.is_empty(),
        "sendback settles: {:?}",
        reseated.reply.transfers
    );
    assert_all_controlled("sendback-settle", &reseated.reply);
    // Select into the stay domain: sole hidden n2 must reveal and settle.
    let observed = live_visible_observed();
    let stay_index = index_of(&owner, &stay_home.1);
    let select = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        n1.hwnd,
        Some(WorldCommand::SelectNumbered {
            output: Some(OutputId(out.clone())),
            index: stay_index,
        }),
    );
    let scope = tiler_core::world_report::AuthorityScope::Workspace {
        output: OutputId(stay_home.0.clone()),
        workspace: tiler_core::directional::WorkspaceId(stay_home.1.clone()),
    };
    assert!(
        select
            .reply
            .scopes
            .iter()
            .all(|s| s.scope != scope || s.authority == Auth::Controlled),
        "stay domain stays controlled, got {:?}",
        select.reply.scopes
    );
    assert!(
        S_VISIBLE.with(|m| m.borrow().contains(&n2.hwnd)),
        "n2 revealed by select into stay domain: scopes {:?} members {:?} views {:?}",
        select.reply.scopes,
        select.members,
        select.views
    );
    assert_eq!(
        owner.engine().logical_view(&out).as_deref(),
        Some(stay_home.1.as_str())
    );
    let observed = live_visible_observed();
    let reseated = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        None,
    );
    assert!(
        reseated
            .reply
            .transfers
            .iter()
            .all(|t| t.kind == TransferKind::View),
        "stay select settles: {:?}",
        reseated.reply.transfers
    );
}

/// Live leg1 stay shape at the real claim seam: hide, reveal, then hide the
/// same window again through the production admit plus ledger claim. The
/// second hide must re-admit cleanly (no already-claimed refusal, no
/// duplicate ledger note) with receipts proving through fresh readbacks.
#[test]
fn second_hide_after_reveal_readmits_through_real_claims() {
    use crate::model::LEDGER_SCHEMA_VERSION;
    use crate::product_hide::sys::fake::{self, FakeWindow};
    let mut env = env_with(203_301);
    let out = env.state.output_token(DEV1);
    let ws1 = "ws-1".to_owned();
    let ws2 = "ws-2".to_owned();
    let key = win_key(203_201, 2321, "proc-321");
    admit_bare(&mut env, &key, "w1");
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    env.state
        .applied_homing
        .insert("w1".to_owned(), (out.clone(), ws1.clone()));
    env.state.applied_views.insert(out.clone(), ws1.clone());
    env.store
        .commit(&crate::model::RecoveryLedger {
            v: LEDGER_SCHEMA_VERSION,
            owner: env.me.clone(),
            windows: Vec::new(),
            mouse_snap: None,
        })
        .expect("seed owner ledger");
    fake::register(
        key.hwnd,
        FakeWindow {
            pid: key.pid,
            process: identity_of(&key),
            nonce: None,
            member_tag: Some("member-tag-1".to_owned()),
            visible: true,
            iconic: false,
            maximized: false,
            alive: true,
            post_ok: true,
            defer: false,
        },
    );
    let mut native = assemble(&mut env, cycle_prims());
    // Stay target names a ring workspace, like the core projection would.
    native
        .core_rings
        .entry(out.clone())
        .or_default()
        .push(ws2.clone());
    native
        .core_homing
        .insert("w1".to_owned(), (out.clone(), ws2.clone()));
    // First hide through the real admit plus ledger claim.
    assert_eq!(native.move_membership("w1", &out, &ws2, None), Ok(true));
    assert!(!fake_backed_visible(key.hwnd), "first hide conceals");
    assert_eq!(
        native.read_homing("w1"),
        Some((out.clone(), ws2.clone())),
        "first hide proves through the ledger plus invisibility"
    );
    assert!(native.hidden_claims.contains_key(&key));
    native
        .proven_homing
        .insert("w1".to_owned(), (out.clone(), ws2.clone()));
    // Reveal back through the real claim teardown.
    native
        .core_homing
        .insert("w1".to_owned(), (out.clone(), ws1.clone()));
    assert_eq!(native.move_membership("w1", &out, &ws1, None), Ok(true));
    assert!(fake_backed_visible(key.hwnd), "reveal shows");
    assert!(!native.hidden_claims.contains_key(&key));
    assert_eq!(
        native.read_homing("w1"),
        Some((out.clone(), ws1.clone())),
        "reveal re-proves the source home"
    );
    native
        .proven_homing
        .insert("w1".to_owned(), (out.clone(), ws1.clone()));
    // Second hide must re-admit cleanly: no already-claimed refusal, no
    // duplicate ledger note, receipts from fresh readbacks only.
    native
        .core_homing
        .insert("w1".to_owned(), (out.clone(), ws2.clone()));
    assert_eq!(
        native.move_membership("w1", &out, &ws2, None),
        Ok(true),
        "second hide re-admits: nonce={:?}",
        fake::with(key.hwnd, |w| w.nonce.clone())
    );
    assert!(!fake_backed_visible(key.hwnd), "second hide conceals");
    assert_eq!(
        native.read_homing("w1"),
        Some((out.clone(), ws2.clone())),
        "second hide proves through the fresh claim"
    );
    fake::unregister_all();
}

/// Unknown observation preimages never prove third-location supersession:
/// a missing receipt holds the transfer retained (and retries on the next
/// proven observation), while a known preimage that genuinely moved still
/// supersedes. The stay defect was a false supersede off an empty baseline.
#[test]
fn unknown_baseline_holds_transfer_without_supersession() {
    use super::super::super::super::world_diff::{FreshHost, FreshWindow};
    use std::collections::HashMap;
    reset_script();
    let mut state = test_state();
    state.ensure_device(DEV1);
    let out = state.output_token(DEV1);
    let key = win_key(203_301, 2331, "proc-331");
    let frame = rect(0, 0, 800, 600);
    fn host_for(key: &WindowKey, out: &str, workspace: &str, frame: Rect) -> FreshHost {
        let mut baseline = HashMap::new();
        baseline.insert(
            "w1".to_owned(),
            FreshWindow {
                key: key.clone(),
                token: "w1".to_owned(),
                frame: Some(frame),
                facts: Some(plain_facts()),
                output: out.to_owned(),
                workspace: workspace.to_owned(),
                iconic: false,
                hidden: false,
                sticky: false,
                floating: false,
                live_tag: Some("member-tag-1".to_owned()),
            },
        );
        let mut stored_tags = HashMap::new();
        stored_tags.insert("w1".to_owned(), "member-tag-1".to_owned());
        FreshHost {
            baseline,
            focused_global: String::new(),
            stored_tags,
            views: HashMap::new(),
        }
    }
    fn reply_for(out: &str) -> tiler_core::world_report::WorldReplyV4 {
        let mut reply = reply_shell(7, 1, &[(out, "ws-1"), (out, "ws-2")]);
        reply.windows.push(WindowDesire {
            lifetime: WindowId("w1".to_owned()),
            output: OutputId(out.to_owned()),
            workspace: "ws-2".to_owned(),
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
        reply
            .transfers
            .push(tiler_core::world_report::TransferTargetV4 {
                operation_id: "op-9".to_owned(),
                kind: TransferKind::Window(WindowId("w1".to_owned())),
                target_output: OutputId(out.to_owned()),
                target_workspace: "ws-2".to_owned(),
                follow: false,
                held: false,
                command_seq: None,
                parent: None,
                detached_destination: None,
            });
        reply
    }
    // Unknown baseline ("") with live homing anywhere else: hold, never
    // report, and never settle the transfer. The core derives any genuine
    // supersession from staged observation; the transport reports nothing
    // off an unknown preimage.
    let mut diff = HostDiff::new(ADAPTER, GENERATION);
    diff.gate.current_obs = 7;
    let reply = reply_for(&out);
    let fresh = host_for(&key, &out, "", frame);
    let mut native = FakeNative::seeded(&fresh);
    native
        .windows
        .get_mut("w1")
        .expect("seeded mover")
        .workspace = "ws-X".to_owned();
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
    assert!(
        members.is_empty() && views.is_empty(),
        "unknown preimage reports nothing"
    );
    assert!(stats.held > 0, "{stats:?}");
    // The retained transfer retries once the preimage proves: home at the
    // source actuates and reports one raw attempt.
    let fresh = host_for(&key, &out, "ws-X", frame);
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
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].operation_id, "op-9");
    assert_eq!(members[0].disposition, FrameSetter::Accepted.into());
    assert_eq!(stats.membership_writes, 1, "{stats:?}");
    // A prior dispatch plus an unknown baseline still holds: the empty
    // preimage cannot contradict anything either.
    let mut diff = HostDiff::new(ADAPTER, GENERATION);
    diff.gate.current_obs = 7;
    diff.effects.mark_member_attempted("op-9", "w1");
    let fresh = host_for(&key, &out, "", frame);
    let mut native = FakeNative::seeded(&fresh);
    native
        .windows
        .get_mut("w1")
        .expect("seeded mover")
        .workspace = "ws-X".to_owned();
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
    assert!(stats.held > 0, "{stats:?}");
    // Genuine third location with a known preimage still holds without
    // dispatch: the core derives the supersession from staged
    // observation, never from a verdict here.
    let mut diff = HostDiff::new(ADAPTER, GENERATION);
    diff.gate.current_obs = 7;
    let fresh = host_for(&key, &out, "ws-1", frame);
    let mut native = FakeNative::seeded(&fresh);
    native
        .windows
        .get_mut("w1")
        .expect("seeded mover")
        .workspace = "ws-X".to_owned();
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
    assert!(stats.held > 0, "{stats:?}");
}

#[test]
fn tiled_cross_output_send_writes_target_frame_both_ways() {
    let mut env = env_with(204_001);
    env.state.ensure_device(DEV2);
    let o1 = env.state.output_token(DEV1);
    let o2 = env.state.output_token(DEV2);
    let (areas, fulls) = asymmetric_send_areas();
    let key = win_key(204_001, 2204, "proc-104");
    // Residents keep both outputs' engine domains live: the mover never
    // targets an empty domain the session cannot plan.
    let stay1 = win_key(204_011, 2214, "proc-114");
    let stay2 = win_key(204_012, 2215, "proc-115");
    admit_bare(&mut env, &key, "w1");
    admit_bare(&mut env, &stay1, "w0");
    admit_bare(&mut env, &stay2, "w2");
    script_live(&key, "w1", rect(100, 100, 400, 300), plain_facts());
    script_live(&stay1, "w0", rect(200, 200, 300, 200), plain_facts());
    script_live(&stay2, "w2", rect(2700, 400, 400, 300), plain_facts());
    let mut owner = WorldOwner::bootstrap_ids(ADAPTER, GENERATION).expect("owner");
    let observed = live_visible_observed();
    live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        None,
    );
    // Forward: o1 -> o2 active view with follow. The core publishes the
    // exact target slot with the desire (never a FULL-delta remap of the
    // source position); the seam writes it as part of the move and the
    // sweep converges around the same slot after arrival proves.
    let target_b = cross_output_target(&owner, &o2);
    let observed = live_visible_observed();
    let before_writes = S_SET_CALLS.with(|m| m.borrow().len());
    let forward = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        key.hwnd,
        Some(WorldCommand::SendDirectional {
            window: tiler_core::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            direction: tiler_core::directional::Direction::Right,
            follow: true,
        }),
    );
    let op = window_op(&forward.reply, "w1");
    let slot = mover_slot(&forward.reply, "w1");
    assert_slot_in_work(slot, areas[1].work);
    assert!(
        applied_of_members(&forward.members, &forward.views, &op),
        "{:?} {:?}",
        forward.members,
        forward.views
    );
    let expected_outer = Rect {
        x: slot.x - 8,
        y: slot.y - 8,
        w: slot.w + 16,
        h: slot.h + 16,
    };
    let writes: Vec<(u64, Rect)> = S_SET_CALLS.with(|m| m.borrow().clone());
    assert!(
        writes.len() > before_writes,
        "cross-output physically writes: {writes:?}"
    );
    assert!(
        writes
            .iter()
            .any(|(hwnd, outer)| *hwnd == key.hwnd && *outer == expected_outer),
        "DWM-inset outer write for the published slot: {writes:?} vs {expected_outer:?}"
    );
    assert_eq!(mover_live("w1"), slot, "frame lands exactly on target");
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&(o2.clone(), target_b.clone()))
    );
    let observed = live_visible_observed();
    let settled = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        None,
    );
    assert!(
        settled.reply.transfers.is_empty(),
        "forward crossing settles: {:?}",
        settled.reply.transfers
    );
    // Back: o2 -> o1 active view with follow (same slot-owned proof).
    let target_a = cross_output_target(&owner, &o1);
    let observed = live_visible_observed();
    let back = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        key.hwnd,
        Some(WorldCommand::SendDirectional {
            window: tiler_core::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            direction: tiler_core::directional::Direction::Left,
            follow: true,
        }),
    );
    let back_op = window_op(&back.reply, "w1");
    let slot_back = mover_slot(&back.reply, "w1");
    assert_slot_in_work(slot_back, areas[0].work);
    assert!(
        applied_of_members(&back.members, &back.views, &back_op),
        "{:?} {:?}",
        back.members,
        back.views
    );
    assert_eq!(mover_live("w1"), slot_back, "return frame lands exactly");
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&(o1.clone(), target_a.clone()))
    );
    let observed = live_visible_observed();
    let resettled = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        None,
    );
    assert!(
        resettled.reply.transfers.is_empty(),
        "return crossing settles: {:?}",
        resettled.reply.transfers
    );
}

#[test]
fn lying_setter_keeps_no_receipt_and_flight_pending() {
    let mut env = env_with(205_001);
    env.state.ensure_device(DEV2);
    let (areas, fulls) = two_output_areas();
    let key = win_key(205_001, 2205, "proc-105");
    let stay2 = win_key(205_012, 2215, "proc-115");
    admit_bare(&mut env, &key, "w1");
    admit_bare(&mut env, &stay2, "w2");
    script_live(&key, "w1", rect(100, 100, 400, 300), plain_facts());
    script_live(&stay2, "w2", rect(2000, 100, 400, 300), plain_facts());
    let mut owner = WorldOwner::bootstrap_ids(ADAPTER, GENERATION).expect("owner");
    let observed = live_visible_observed();
    live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        None,
    );
    let home_before = env.state.applied_homing.get("w1").cloned().unwrap();
    // Lying desktop: the setter reports success but the frame never moves
    // (base scripted seam records the call without moving). Directional
    // send owns the crossing; explicit Send stays same-output only.
    S_SET_OK.with(|m| m.borrow_mut().insert(key.hwnd, true));
    let observed = live_visible_observed();
    let before_mover =
        S_SET_CALLS.with(|m| m.borrow().iter().filter(|(h, _)| *h == key.hwnd).count());
    let tick = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        scripted(),
        key.hwnd,
        Some(WorldCommand::SendDirectional {
            window: tiler_core::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            direction: tiler_core::directional::Direction::Right,
            follow: true,
        }),
    );
    let op = window_op(&tick.reply, "w1");
    // The lie reports one raw accepted attempt whose post proof never
    // reaches the target: ambiguous, never an arrival.
    assert!(
        tick.members.iter().any(|a| a.operation_id == op
            && a.disposition == tiler_core::world_report::FrameSetter::Accepted.into()),
        "lie holds ambiguous: {:?}",
        tick.members
    );
    assert!(
        !applied_of_members(&tick.members, &tick.views, &op),
        "no fabricated arrival: {:?} {:?}",
        tick.members,
        tick.views
    );
    assert_eq!(
        S_SET_CALLS.with(|m| m.borrow().iter().filter(|(h, _)| *h == key.hwnd).count()),
        before_mover + 1,
        "one attempted mover write, never repeated: {:?}",
        S_SET_CALLS.with(|m| m.borrow().clone())
    );
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&home_before),
        "no receipt merges on a lie"
    );
    // The flight stays pending: the next report retains the transfer.
    let observed = live_visible_observed();
    let pending = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        None,
    );
    assert!(
        pending.reply.transfers.iter().any(|t| t.operation_id == op),
        "flight pending after lie: {:?}",
        pending.reply.transfers
    );
}

#[test]
fn floating_cross_output_send_preserves_rectangle_and_settles() {
    let mut env = env_with(206_001);
    env.state.ensure_device(DEV2);
    let o1 = env.state.output_token(DEV1);
    let o2 = env.state.output_token(DEV2);
    let (areas, fulls) = two_output_areas();
    let key = win_key(206_001, 2206, "proc-106");
    // Tiled resident keeps the target output's engine domain plannable.
    let stay2 = win_key(206_012, 2216, "proc-116");
    admit_bare(&mut env, &key, "w1");
    admit_bare(&mut env, &stay2, "w2");
    let float_rect = rect(120, 120, 400, 300);
    script_live(&key, "w1", float_rect, plain_facts());
    script_live(&stay2, "w2", rect(2000, 100, 400, 300), plain_facts());
    let mut owner = WorldOwner::bootstrap_ids(ADAPTER, GENERATION).expect("owner");
    let observed = live_visible_observed();
    let booted = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        None,
    );
    let booted_slot = booted
        .reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "w1")
        .and_then(|row| row.effective_frame)
        .expect("bootstrapped tile slot");
    // Real core-owned float: the adapter's `floated` cache is never the
    // source of truth, so toggle through the production rect-less command.
    // REQ-FLT-01: the first float adopts the execution-time tile frame in
    // place, so the retained placement equals the bootstrapped slot.
    let observed = live_visible_observed();
    let floated = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        key.hwnd,
        Some(WorldCommand::Operation(
            tiler_core::boundary::CoreCommand::ToggleFloat {
                window: tiler_core::directional::WindowSubject::Window(WindowId("w1".to_owned())),
                float_rect: None,
            },
        )),
    );
    assert!(floated.reply.ready, "float toggle accepted");
    let floated_row = floated
        .reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "w1")
        .expect("floated row");
    assert!(floated_row.floating, "subject floats: {floated_row:?}");
    // REQ-FLT-01: the rect-less first float adopts the executed tiled slot
    // (the bootstrap reply's allocation), never the centered fallback.
    assert_eq!(
        floated_row.effective_frame,
        Some(booted_slot),
        "first float lands in place at the executed tile slot"
    );
    let target_b = cross_output_target(&owner, &o2);
    let mover_writes_before =
        S_SET_CALLS.with(|m| m.borrow().iter().filter(|(h, _)| *h == key.hwnd).count());
    let observed = live_visible_observed();
    let tick = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        key.hwnd,
        Some(WorldCommand::SendDirectional {
            window: tiler_core::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            direction: tiler_core::directional::Direction::Right,
            follow: true,
        }),
    );
    let op = window_op(&tick.reply, "w1");
    // Membership-only crossing: the retained transfer names the target
    // while the physical frame stays untouched. v4 emits no member attempt
    // for a floating boundary (there is no frame write to attempt).
    let transfer = tick
        .reply
        .transfers
        .iter()
        .find(|t| t.operation_id == op)
        .expect("float crossing retains its transfer");
    assert!(matches!(&transfer.kind, TransferKind::Window(w) if w.0 == "w1"));
    assert_eq!(
        transfer.target_output,
        tiler_core::directional::OutputId(o2.clone())
    );
    assert_eq!(transfer.target_workspace, target_b);
    let attempt = tick
        .members
        .iter()
        .find(|a| a.operation_id == op)
        .unwrap_or_else(|| {
            panic!(
                "float crossing reports one member attempt for {op}: {:?} {:?}",
                tick.members, tick.views
            )
        });
    assert_eq!(
        attempt.disposition,
        tiler_core::world_report::FrameSetter::Accepted.into()
    );
    assert_eq!(
        ref_target(attempt.pre.as_ref()).map(|(out, _)| out),
        Some(o1.as_str()),
        "pre names the source output"
    );
    assert_eq!(
        ref_target(attempt.post.as_ref()),
        Some((o2.as_str(), target_b.as_str())),
        "post proves the logical target with no frame move"
    );
    assert_eq!(
        S_SET_CALLS.with(|m| m.borrow().iter().filter(|(h, _)| *h == key.hwnd).count()),
        mover_writes_before,
        "membership-only crossing writes no mover frame"
    );
    let live = live_visible_observed();
    let w1live = live
        .iter()
        .find(|w| w.token == "w1")
        .expect("floater stays visible");
    assert_eq!(
        w1live.visible, booted_slot,
        "physical rectangle preserved across the logical crossing"
    );
    // The untouched fresh frame proves the no-effect crossing, so the
    // adapter records the logical home without a frame write.
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&(o2.clone(), target_b.clone())),
        "no-effect float receipt merges"
    );
    // Next report settles the retained logical transfer even though the
    // frame physically stays on the source output.
    let observed = live_visible_observed();
    let settled = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        None,
    );
    assert!(
        settled.reply.transfers.is_empty(),
        "float crossing settles: {:?}",
        settled.reply.transfers
    );
}

#[test]
fn switch_view_two_entering_two_leaving_proves_only_when_complete() {
    let mut env = env_with(207_001);
    let out = env.state.output_token(DEV1);
    let ws1 = "ws1".to_owned();
    let ws2 = "ws2".to_owned();
    let leaving1 = win_key(207_001, 2211, "proc-111");
    let leaving2 = win_key(207_002, 2212, "proc-112");
    let entering1 = win_key(207_003, 2213, "proc-113");
    let entering2 = win_key(207_004, 2214, "proc-114");
    admit_bare(&mut env, &leaving1, "a1");
    admit_bare(&mut env, &leaving2, "a2");
    admit_bare(&mut env, &entering1, "b1");
    admit_bare(&mut env, &entering2, "b2");
    env.state
        .applied_homing
        .insert("a1".to_owned(), (out.clone(), ws1.clone()));
    env.state
        .applied_homing
        .insert("a2".to_owned(), (out.clone(), ws1.clone()));
    env.state
        .applied_homing
        .insert("b1".to_owned(), (out.clone(), ws2.clone()));
    env.state
        .applied_homing
        .insert("b2".to_owned(), (out.clone(), ws2.clone()));
    env.state.applied_views.insert(out.clone(), ws1.clone());
    let frozen = rect(0, 0, 800, 600);
    let observed = vec![
        observed_for(&leaving1, "a1", frozen, plain_facts()),
        observed_for(&leaving2, "a2", rect(0, 610, 800, 400), plain_facts()),
    ];
    for key in [&leaving1, &leaving2, &entering1, &entering2] {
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
    script_live(&leaving1, "a1", frozen, plain_facts());
    script_live(&leaving2, "a2", rect(0, 610, 800, 400), plain_facts());
    script_live(&entering1, "b1", frozen, plain_facts());
    script_live(&entering2, "b2", rect(0, 610, 800, 400), plain_facts());
    S_VISIBLE.with(|m| {
        m.borrow_mut().remove(&entering1.hwnd);
        m.borrow_mut().remove(&entering2.hwnd);
    });
    for key in [&entering1, &entering2] {
        env.state.hidden_claims.insert(
            key.clone(),
            super::super::super::super::HiddenRecord {
                claim: script_claim(key.hwnd, &identity_of(key)),
                iconic: false,
            },
        );
    }
    let reads = std::collections::BTreeMap::from([
        (
            entering1.clone(),
            super::super::super::super::world_capture::HiddenClaimRead {
                visible: false,
                cloaked: false,
                owned: false,
                tool_window: false,
                topmost: false,
                dialog: false,
            },
        ),
        (
            entering2.clone(),
            super::super::super::super::world_capture::HiddenClaimRead {
                visible: false,
                cloaked: false,
                owned: false,
                tool_window: false,
                topmost: false,
                dialog: false,
            },
        ),
    ]);
    let mut inputs = env.state.inputs();
    inputs.hidden_reads = Some(&reads);
    let captured = capture_world(&inputs, Some(&observed), &[], &one_area(), 207_001);
    let fresh = FreshHost::from_sources(&inputs, &observed, &[], &captured);
    let mut diff = HostDiff::new(ADAPTER, GENERATION);
    diff.gate.current_obs = 7;
    let mut reply = reply_shell(
        7,
        1,
        &[(out.as_str(), ws1.as_str()), (out.as_str(), ws2.as_str())],
    );
    reply.outputs.push(tiler_core::world_report::OutputDesire {
        output: OutputId(out.clone()),
        logical_view: Some(ws2.clone()),
        tiling_mode: tiler_core::world_report::TilingMode::Tiled,
        hold: None,
    });
    reply
        .transfers
        .push(tiler_core::world_report::TransferTargetV4 {
            operation_id: "op-view-2x2".to_owned(),
            kind: TransferKind::View,
            target_output: OutputId(out.clone()),
            target_workspace: ws2.clone(),
            follow: false,
            held: false,
            command_seq: None,
            parent: None,
            detached_destination: None,
        });
    let mut native =
        assemble_with_views(&mut env, moving_prims(), Some((out.clone(), ws2.clone())));
    native
        .core_rings
        .entry(out.clone())
        .or_default()
        .extend([ws1.clone(), ws2.clone()]);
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
    assert!(members.is_empty());
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].operation_id, "op-view-2x2");
    assert_eq!(views[0].post.as_deref(), Some(ws2.as_str()));
    assert_eq!(stats.view_writes, 1, "{stats:?}");
    drop(native);
    // Partial completion: the second reveal refuses, so nothing proves.
    reset_script();
    for key in [&leaving1, &leaving2, &entering1, &entering2] {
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
    }
    S_REVEAL.with(|m| m.borrow_mut().insert(entering1.hwnd, Ok(Revealed::Shown)));
    S_REVEAL.with(|m| {
        m.borrow_mut()
            .insert(entering2.hwnd, Err("refused: scripted".to_owned()))
    });
    let mut env2 = env_with(207_011);
    let out2 = env2.state.output_token(DEV1);
    for (key, token, ws) in [
        (&leaving1, "a1", ws1.clone()),
        (&leaving2, "a2", ws1.clone()),
        (&entering1, "b1", ws2.clone()),
        (&entering2, "b2", ws2.clone()),
    ] {
        admit_bare(&mut env2, key, token);
        env2.state
            .applied_homing
            .insert(token.to_owned(), (out2.clone(), ws));
    }
    env2.state.applied_views.insert(out2.clone(), ws1.clone());
    script_live(&leaving1, "a1", frozen, plain_facts());
    script_live(&leaving2, "a2", rect(0, 610, 800, 400), plain_facts());
    script_live(&entering1, "b1", frozen, plain_facts());
    script_live(&entering2, "b2", rect(0, 610, 800, 400), plain_facts());
    S_VISIBLE.with(|m| {
        m.borrow_mut().remove(&entering1.hwnd);
        m.borrow_mut().remove(&entering2.hwnd);
    });
    for key in [&entering1, &entering2] {
        env2.state.hidden_claims.insert(
            key.clone(),
            super::super::super::super::HiddenRecord {
                claim: script_claim(key.hwnd, &identity_of(key)),
                iconic: false,
            },
        );
    }
    let reads = std::collections::BTreeMap::from([
        (
            entering1.clone(),
            super::super::super::super::world_capture::HiddenClaimRead {
                visible: false,
                cloaked: false,
                owned: false,
                tool_window: false,
                topmost: false,
                dialog: false,
            },
        ),
        (
            entering2.clone(),
            super::super::super::super::world_capture::HiddenClaimRead {
                visible: false,
                cloaked: false,
                owned: false,
                tool_window: false,
                topmost: false,
                dialog: false,
            },
        ),
    ]);
    let mut inputs = env2.state.inputs();
    inputs.hidden_reads = Some(&reads);
    let captured = capture_world(&inputs, Some(&observed), &[], &one_area(), 207_001);
    let fresh = FreshHost::from_sources(&inputs, &observed, &[], &captured);
    let mut diff = HostDiff::new(ADAPTER, GENERATION);
    diff.gate.current_obs = 7;
    let mut reply = reply_shell(
        7,
        1,
        &[(out2.as_str(), ws1.as_str()), (out2.as_str(), ws2.as_str())],
    );
    reply.outputs.push(tiler_core::world_report::OutputDesire {
        output: OutputId(out2.clone()),
        logical_view: Some(ws2.clone()),
        tiling_mode: tiler_core::world_report::TilingMode::Tiled,
        hold: None,
    });
    reply
        .transfers
        .push(tiler_core::world_report::TransferTargetV4 {
            operation_id: "op-view-2x2-partial".to_owned(),
            kind: TransferKind::View,
            target_output: OutputId(out2.clone()),
            target_workspace: ws2.clone(),
            follow: false,
            held: false,
            command_seq: None,
            parent: None,
            detached_destination: None,
        });
    let mut native =
        assemble_with_views(&mut env2, moving_prims(), Some((out2.clone(), ws2.clone())));
    native
        .core_rings
        .entry(out2.clone())
        .or_default()
        .extend([ws1.clone(), ws2.clone()]);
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
    assert!(members.is_empty());
    // Partial batch proves nothing: the refused reveal leaves the view
    // off-target, so the raw attempt holds truthfully with no proof row
    // that names the target.
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].operation_id, "op-view-2x2-partial");
    assert_ne!(views[0].post.as_deref(), Some(ws2.as_str()));
    assert_eq!(stats.view_writes, 0, "{stats:?}");
}
