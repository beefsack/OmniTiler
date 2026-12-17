#![forbid(unsafe_code)]
//! Bootstrap and same-output follow/send composition over the
//! production actuator.
//!
//! Split from the composition module at the file-size review;
//! composition-local helpers come from the composition module via
//! `use super::*;`.

use super::*;

#[test]
fn bootstrap_first_binding_proves_homing_and_views_then_settles() {
    let mut env = env_with(201_001);
    let out = env.state.output_token(DEV1);
    let key = win_key(201_001, 2201, "proc-101");
    admit_bare(&mut env, &key, "w1");
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    let mut owner = WorldOwner::bootstrap_ids(ADAPTER, GENERATION).expect("owner");
    let areas = one_area();
    let fulls = env.fulls.clone();
    // Tick 1: bootstrap. Geometry places the core slot; the exact
    // post-write frame plus visibility proves the first homing and view
    // with no prior receipt to re-prove.
    let observed = live_visible_observed();
    let tick1 = live_tick(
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
    assert!(tick1.reply.ready);
    let home = env
        .state
        .applied_homing
        .get("w1")
        .expect("first homing proves")
        .clone();
    assert_eq!(home.0, out, "homed on the live output: {home:?}");
    let view = env
        .state
        .applied_views
        .get(&out)
        .expect("first view proves")
        .clone();
    assert_eq!(home.1, view, "homing names the proven view");
    // The placed frame is the reply slot, not the pre-move rectangle.
    let slot = tick1
        .reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "w1")
        .and_then(|row| row.effective_frame)
        .expect("tiled slot");
    let live = live_visible_observed();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].visible, slot, "slot physically placed");
    // Tick 2: the next report carries the receipts and settles with no
    // retained flights.
    let observed = live_visible_observed();
    let tick2 = live_tick(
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
    assert!(tick2.reply.ready);
    assert!(
        tick2.reply.transfers.is_empty(),
        "no flights survive proof: {:?}",
        tick2.reply.transfers
    );
    assert_eq!(env.state.applied_homing.get("w1"), Some(&home));
    assert_eq!(env.state.applied_views.get(&out), Some(&view));
}

/// Sole member following onto the empty trailing spare: v4 deliberately
/// turns this into a no-op (the spare rotates, no logical move is needed),
/// so no transfer, attempt, receipt, or view change appears and the next
/// report stays quiet.
#[test]
fn singleton_follow_trailing_spare_noops_without_attempts() {
    let mut env = env_with(202_901);
    let out = env.state.output_token(DEV1);
    let mover = win_key(202_901, 2391, "proc-291");
    admit_bare(&mut env, &mover, "w1");
    script_live(&mover, "w1", rect(0, 0, 800, 600), plain_facts());
    S_ADMIT.with(|m| {
        m.borrow_mut().insert(
            mover.hwnd,
            Ok(script_claim(mover.hwnd, &identity_of(&mover))),
        )
    });
    S_HIDE.with(|m| {
        m.borrow_mut().insert(
            mover.hwnd,
            Ok(valid_claim(mover.hwnd, &identity_of(&mover))),
        )
    });
    S_REVEAL.with(|m| m.borrow_mut().insert(mover.hwnd, Ok(Revealed::Shown)));
    let mut owner = WorldOwner::bootstrap_ids(ADAPTER, GENERATION).expect("owner");
    let areas = one_area();
    let fulls = env.fulls.clone();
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
    let (current, target, index) = follow_target(&mut env, &mut owner, &out, &areas, &fulls);
    // Force the live frame to already equal the published target slot: the
    // singleton already shows full-frame, so no geometry write is required.
    // The bootstrap placed the slot; the trailing target reuses the same full
    // slot shape, so the pre-move frame already proves.
    let observed = live_visible_observed();
    let tick = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        mover.hwnd,
        Some(WorldCommand::SendNumbered {
            window: tiler_core::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            source: SendSource::Explicit(OutputId(out.clone())),
            index,
            follow: true,
        }),
    );
    assert!(tick.reply.ready, "no-op follow accepted");
    assert_ne!(current, target);
    // No flight targets the spare: the command is a deliberate no-op.
    assert!(
        !tick
            .reply
            .transfers
            .iter()
            .any(|t| t.target_workspace == target),
        "spare follow mints no transfer: {:?}",
        tick.reply.transfers
    );
    assert!(
        tick.members.is_empty() && tick.views.is_empty(),
        "spare follow emits no attempts: {:?} {:?}",
        tick.members,
        tick.views
    );
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&(out.clone(), current.clone())),
        "home stays at the source"
    );
    assert_eq!(
        env.state.applied_views.get(&out),
        Some(&current),
        "view stays at the source"
    );
    // Next observation stays quiet with no replay.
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
        !settled.reply.transfers.iter().any(|t| t.follow),
        "spare follow settles: {:?}",
        settled.reply.transfers
    );
    assert!(
        settled.members.is_empty() && settled.views.is_empty(),
        "no replay: {:?} {:?}",
        settled.members,
        settled.views
    );
    assert_eq!(
        env.state.applied_views.get(&out),
        Some(&current),
        "view never moves"
    );
}

#[test]
fn same_output_numbered_send_follow_selects_proves_and_settles() {
    let mut env = env_with(202_011);
    let out = env.state.output_token(DEV1);
    let (mover, sibling) = admit_follow_pair(&mut env, 202_011);
    let mut owner = WorldOwner::bootstrap_ids(ADAPTER, GENERATION).expect("owner");
    let areas = one_area();
    let fulls = env.fulls.clone();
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
    let (current, target, index) = follow_target(&mut env, &mut owner, &out, &areas, &fulls);
    // Follow with a source sibling and no external select: the reply
    // publishes the target view immediately with the commit.
    let observed = live_visible_observed();
    let tick = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        mover.hwnd,
        Some(WorldCommand::SendNumbered {
            window: tiler_core::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            source: SendSource::Explicit(OutputId(out.clone())),
            index,
            follow: true,
        }),
    );
    assert_eq!(
        published_view(&tick.reply, &out).as_deref(),
        Some(target.as_str())
    );
    let op = window_op(&tick.reply, "w1");
    // v4 follow moves the logical view immediately under logical authority
    // and mints no `{op}-follow` View flight; membership still proves from
    // its own window transfer.
    assert!(
        !tick
            .reply
            .transfers
            .iter()
            .any(|t| matches!(t.kind, TransferKind::View)),
        "follow mints no view flight: {:?}",
        tick.reply.transfers
    );
    assert!(
        has_member_row(&tick, &op),
        "membership reports one member attempt: {:?} {:?}",
        tick.members,
        tick.views
    );
    assert!(
        applied_of_members(&tick.members, &tick.views, &op),
        "accepted member arrival proves at the command: {:?} {:?}",
        tick.members,
        tick.views
    );
    assert!(
        S_VISIBLE.with(|m| m.borrow().contains(&mover.hwnd)),
        "mover visible"
    );
    assert!(
        !S_VISIBLE.with(|m| m.borrow().contains(&sibling.hwnd)),
        "sibling hidden"
    );
    // Target/member prove independently: the mover rides the target, the
    // sibling stays homed at the source, the view names the target.
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&(out.clone(), target.clone()))
    );
    assert_eq!(
        env.state.applied_homing.get("w2"),
        Some(&(out.clone(), current.clone()))
    );
    assert_eq!(env.state.applied_views.get(&out), Some(&target));
    // Next observation settles with no replay.
    let observed = live_visible_observed();
    assert_eq!(observed.len(), 1, "only the mover reads visible");
    assert_eq!(observed[0].hwnd, mover.hwnd);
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
        "follow settles: {:?}",
        settled.reply.transfers
    );
    assert!(
        !has_any_attempt(&settled, &op),
        "no replay: {:?} {:?}",
        settled.members,
        settled.views
    );
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&(out.clone(), target.clone()))
    );
    assert_eq!(env.state.applied_views.get(&out), Some(&target));
    assert!(
        !S_VISIBLE.with(|m| m.borrow().contains(&sibling.hwnd)),
        "sibling stays hidden"
    );
}

/// Lying frame setter: the write reports success but the frame never lands.
/// The follow's direct placement is attempted at send time; the read-back
/// still names the source frame, so membership holds ambiguous and the
/// logical view publishes the target while the applied view stays source.
/// Later ticks take no reflow write (the mover is a source-departing row the
/// output no longer shows) and keep the retained flight clamp-held from that
/// same unapplied placement. Never Applied.
#[test]
fn same_output_follow_lying_frame_setter_holds_without_applied() {
    fn lying_prims() -> NativePrimitives {
        let mut prims = moving_prims();
        prims.set_outer = |hwnd, outer| {
            S_SET_CALLS.with(|m| m.borrow_mut().push((hwnd, outer)));
            S_SET_OK.with(|m| m.borrow().get(&hwnd).copied().unwrap_or(true))
        };
        prims
    }
    let mut env = env_with(202_021);
    let out = env.state.output_token(DEV1);
    let (mover, sibling) = admit_follow_pair(&mut env, 202_021);
    let mut owner = WorldOwner::bootstrap_ids(ADAPTER, GENERATION).expect("owner");
    let areas = one_area();
    let fulls = env.fulls.clone();
    // Honest bootstrap places both windows so later proofs start truthful;
    // only the send and its aftermath run under the lying setter.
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
    let (_current, target, index) = follow_target(&mut env, &mut owner, &out, &areas, &fulls);
    let calls_before = set_calls();
    let observed = live_visible_observed();
    let tick = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        lying_prims(),
        mover.hwnd,
        Some(WorldCommand::SendNumbered {
            window: tiler_core::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            source: SendSource::Explicit(OutputId(out.clone())),
            index,
            follow: true,
        }),
    );
    // The reply still publishes the follow target view under logical
    // authority and mints no View flight. The direct placement is attempted
    // now but its read-back never lands, so membership holds ambiguous and
    // the lie is already engaged at send time.
    assert_eq!(
        published_view(&tick.reply, &out).as_deref(),
        Some(target.as_str())
    );
    let op = window_op(&tick.reply, "w1");
    assert!(
        !tick
            .reply
            .transfers
            .iter()
            .any(|t| matches!(t.kind, TransferKind::View)),
        "follow mints no view flight: {:?}",
        tick.reply.transfers
    );
    assert!(
        has_ambiguous_member(&tick, &op, &out, &target),
        "membership unproven pre-switch: {:?} {:?}",
        tick.members,
        tick.views
    );
    assert!(!applied_of_members(&tick.members, &tick.views, &op));
    assert_eq!(
        set_calls(),
        calls_before + 1,
        "hidden source sibling takes no write; only the direct mover placement: calls={:?}",
        S_SET_CALLS.with(|m| m.borrow().clone())
    );
    assert!(S_VISIBLE.with(|m| m.borrow().contains(&mover.hwnd)));
    assert!(
        S_VISIBLE.with(|m| m.borrow().contains(&sibling.hwnd)),
        "ambiguous membership holds the view switch: {:?} {:?}",
        tick.members,
        tick.views
    );
    // The unproven direct move never switches the view or merges homing:
    // the mover remains on its source home until the lie resolves.
    assert_eq!(env.state.applied_views.get(&out), Some(&_current));
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&(out.clone(), _current.clone()))
    );
    // The next observation takes no new write: the mover is still logically
    // on the source workspace the output no longer shows, so the hidden row
    // is never reflowed. The retained flight keeps the clamp hold from the
    // send-time placement. Still never Applied.
    let observed = live_visible_observed();
    let held = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        lying_prims(),
        0,
        None,
    );
    assert!(
        held.reply
            .transfers
            .iter()
            .any(|t| matches!(&t.kind, TransferKind::Window(w) if w.0 == "w1") && t.held),
        "the lying frame keeps the direct flight held: {:?}",
        held.reply.transfers
    );
    assert!(
        held.members.is_empty() && held.views.is_empty(),
        "clamp holds without attempts: {:?} {:?}",
        held.members,
        held.views
    );
    assert_eq!(
        set_calls(),
        calls_before + 1,
        "no reflow of the hidden source mover; only the send-time direct placement: calls={:?}",
        S_SET_CALLS.with(|m| m.borrow().clone())
    );
    let live_frame = S_OBSERVE.with(|m| m.borrow().get(&mover.hwnd).map(|w| w.visible));
    let published = held
        .reply
        .windows
        .iter()
        .find(|w| w.lifetime.0 == "w1")
        .and_then(|w| w.effective_frame);
    assert_ne!(
        live_frame, published,
        "held size keeps the live frame off the published slot"
    );
    // A third tick attempts nothing further: the clamp is recorded once
    // and later identical mismatches skip silently.
    let observed = live_visible_observed();
    let quiet = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        lying_prims(),
        0,
        None,
    );
    assert!(
        quiet
            .reply
            .transfers
            .iter()
            .any(|t| matches!(&t.kind, TransferKind::Window(w) if w.0 == "w1") && t.held),
        "the unproven flight stays retained: {:?}",
        quiet.reply.transfers
    );
    assert!(
        quiet.members.is_empty() && quiet.views.is_empty(),
        "clamp recorded once: {:?} {:?}",
        quiet.members,
        quiet.views
    );
    assert_eq!(set_calls(), calls_before + 1);
}

/// Partial batch: the sibling hide leg refuses mid-batch while the mover's
/// direct placement lands. The member proof reaches the target but the
/// refused hide leaves the view unproven at the source; later ticks take no
/// reflow write and hold silently with the member flight settled and no
/// flight left for the refused view.
#[test]
fn same_output_follow_partial_sibling_hide_holds_view_unproven() {
    let mut env = env_with(202_031);
    let out = env.state.output_token(DEV1);
    let (mover, sibling) = admit_follow_pair(&mut env, 202_031);
    S_HIDE.with(|m| {
        m.borrow_mut()
            .insert(sibling.hwnd, Err("refused: scripted-partial".to_owned()))
    });
    let mut owner = WorldOwner::bootstrap_ids(ADAPTER, GENERATION).expect("owner");
    let areas = one_area();
    let fulls = env.fulls.clone();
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
    let (current, target, index) = follow_target(&mut env, &mut owner, &out, &areas, &fulls);
    let calls_before = set_calls();
    let observed = live_visible_observed();
    let tick = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        mover.hwnd,
        Some(WorldCommand::SendNumbered {
            window: tiler_core::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            source: SendSource::Explicit(OutputId(out.clone())),
            index,
            follow: true,
        }),
    );
    let op = window_op(&tick.reply, "w1");
    // v4 mints no View flight: the refused hide leg proves nothing, so the
    // window transfer alone reports its member attempt once. That attempt
    // proves target homing even while the view stays unproven.
    assert!(
        !tick
            .reply
            .transfers
            .iter()
            .any(|t| matches!(t.kind, TransferKind::View)),
        "follow mints no view flight: {:?}",
        tick.reply.transfers
    );
    assert!(
        tick.members.iter().any(|a| a.operation_id == op
            && matches!(
                a.disposition,
                tiler_core::world_report::MemberDisposition::Called(_)
            )
            && ref_workspace(a.post.as_ref()) == Some(target.as_str())),
        "the direct member move proves target while the hide refuses: {:?} {:?}",
        tick.members,
        tick.views
    );
    assert!(
        tick.views
            .iter()
            .any(|a| a.operation_id == op && a.disposition == FrameSetter::Refused),
        "the refused hide leaves the view unproven: {:?}",
        tick.views
    );
    assert!(
        applied_of_members(&tick.members, &tick.views, &op),
        "the direct member move reports its target proof: {:?}",
        tick.members
    );
    assert!(S_VISIBLE.with(|m| m.borrow().contains(&mover.hwnd)));
    assert!(
        S_VISIBLE.with(|m| m.borrow().contains(&sibling.hwnd)),
        "refused hide leaves the sibling visible"
    );
    // Truthful split: the direct member move proves its target homing, while
    // the refused sibling hide leaves the view unproven and the sibling
    // visible on the source screen.
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&(out.clone(), target.clone()))
    );
    assert_eq!(env.state.applied_views.get(&out), Some(&current));
    assert_eq!(
        set_calls(),
        calls_before + 1,
        "hidden source sibling takes no write; only the direct mover placement: calls={:?}",
        S_SET_CALLS.with(|m| m.borrow().clone())
    );
    // The member proof settles its flight; the refused view leaves none.
    // Later ticks stay silent: no re-attempt, no replay, no proof, and no
    // reflow write while the source sibling is logically hidden behind the
    // published target view. Everything stays static.
    for _ in 0..2 {
        let observed = live_visible_observed();
        let held = live_tick(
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
            held.members.is_empty() && held.views.is_empty(),
            "held flights stay silent: {:?} {:?}",
            held.members,
            held.views
        );
        assert_eq!(
            held.reply
                .transfers
                .iter()
                .filter(|t| t.operation_id == op)
                .count(),
            0,
            "the direct member proof settles; the refused view leaves no flight: {:?}",
            held.reply.transfers
        );
        assert_eq!(
            env.state.applied_homing.get("w1"),
            Some(&(out.clone(), target.clone()))
        );
        assert_eq!(env.state.applied_views.get(&out), Some(&current));
        assert!(S_VISIBLE.with(|m| m.borrow().contains(&mover.hwnd)));
        assert!(S_VISIBLE.with(|m| m.borrow().contains(&sibling.hwnd)));
        assert_eq!(
            set_calls(),
            calls_before + 1,
            "no reflow after the send; only the send-time direct placement: calls={:?}",
            S_SET_CALLS.with(|m| m.borrow().clone())
        );
    }
}

/// Gap refusal: a busy native hook stops the pass before any setter runs.
/// No attempt is made, so no phase is spent and no attempt rows ride; the
/// commit still stands. Clearing the gap lets the next tick run the full
/// attempt cleanly, prove both flights, and settle with no replay.
#[test]
fn same_output_follow_hook_busy_stops_then_recovers_without_replay() {
    let mut env = env_with(202_041);
    let out = env.state.output_token(DEV1);
    let (mover, sibling) = admit_follow_pair(&mut env, 202_041);
    let mut owner = WorldOwner::bootstrap_ids(ADAPTER, GENERATION).expect("owner");
    let areas = one_area();
    let fulls = env.fulls.clone();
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
    let (current, target, index) = follow_target(&mut env, &mut owner, &out, &areas, &fulls);
    S_HOOK.with(|m| *m.borrow_mut() = true);
    let observed = live_visible_observed();
    let tick = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        mover.hwnd,
        Some(WorldCommand::SendNumbered {
            window: tiler_core::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            source: SendSource::Explicit(OutputId(out.clone())),
            index,
            follow: true,
        }),
    );
    let op = window_op(&tick.reply, "w1");
    // The busy hook stops the pass before any setter: no attempt runs, so
    // nothing is spent and the attempt rows are empty. The commit still
    // stands (window flight retained, target view published; v4 mints no
    // View flight).
    assert!(
        tick.members.is_empty() && tick.views.is_empty(),
        "busy native stops the pass: {:?} {:?}",
        tick.members,
        tick.views
    );
    assert!(
        !applied_of_members(&tick.members, &tick.views, &op),
        "nothing proves on refusal: {:?} {:?}",
        tick.members,
        tick.views
    );
    assert!(S_VISIBLE.with(|m| m.borrow().contains(&mover.hwnd)));
    assert!(S_VISIBLE.with(|m| m.borrow().contains(&sibling.hwnd)));
    assert_eq!(env.state.applied_views.get(&out), Some(&current));
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&(out.clone(), current.clone()))
    );
    // Gap cleared: nothing was spent, so the next tick runs the direct
    // delivery cleanly (member move plus view switch both prove), then the
    // following observation settles with no replay.
    S_HOOK.with(|m| *m.borrow_mut() = false);
    let observed = live_visible_observed();
    let recovered = live_tick(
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
        applied_of_members(&recovered.members, &recovered.views, &op),
        "clean direct proof: {:?} {:?}",
        recovered.members,
        recovered.views
    );
    assert!(
        recovered.members.iter().any(
            |a| a.operation_id == op && ref_workspace(a.post.as_ref()) == Some(target.as_str())
        ) && recovered
            .views
            .iter()
            .any(|a| a.operation_id == op && a.post.as_deref() == Some(target.as_str())),
        "member and view both prove the target: {:?} {:?}",
        recovered.members,
        recovered.views
    );
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&(out.clone(), target.clone()))
    );
    assert_eq!(env.state.applied_views.get(&out), Some(&target));
    assert!(
        !S_VISIBLE.with(|m| m.borrow().contains(&sibling.hwnd)),
        "sibling hides on recovery"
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
        "recovery settles: {:?}",
        settled.reply.transfers
    );
    assert!(
        settled.members.is_empty() && settled.views.is_empty(),
        "no replay: {:?} {:?}",
        settled.members,
        settled.views
    );
}

/// Iconic-visible mover follow (minimize/restore race: the native iconic
/// flag reads while the window still enumerates visible). The logical view
/// still switches and the pre-proven arrival emits one no-call
/// `AlreadyAtTarget` receipt that merges homing truthfully and settles the
/// transfer on the next report; no frame is ever written to the iconic
/// mover, and the mover focus effect never dispatches (held for the
/// unproven view, and the foreground gate could never prove an iconic
/// subject). The view stays applied-source while iconic membership vetoes
/// its proof.
#[test]
fn same_output_follow_iconic_mover_proves_homing_without_writes_or_focus() {
    fn focus_seeded(hwnd: u64) -> bool {
        S_FOCUS_OK.with(|m| m.borrow().contains_key(&hwnd))
    }
    fn set_calls_for(hwnd: u64) -> usize {
        S_SET_CALLS.with(|m| m.borrow().iter().filter(|(h, _)| *h == hwnd).count())
    }
    let mut env = env_with(202_051);
    let out = env.state.output_token(DEV1);
    let (mover, sibling) = admit_follow_pair(&mut env, 202_051);
    let mut owner = WorldOwner::bootstrap_ids(ADAPTER, GENERATION).expect("owner");
    let areas = one_area();
    let fulls = env.fulls.clone();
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
    let (current, target, index) = follow_target(&mut env, &mut owner, &out, &areas, &fulls);
    // Native iconic flag lands while the mover still enumerates visible.
    S_ICONIC.with(|m| m.borrow_mut().insert(mover.hwnd));
    let mover_calls_before = set_calls_for(mover.hwnd);
    let observed = live_visible_observed();
    assert_eq!(observed.len(), 2, "iconic mover still enumerates");
    let tick = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        mover.hwnd,
        Some(WorldCommand::SendNumbered {
            window: tiler_core::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            source: SendSource::Explicit(OutputId(out.clone())),
            index,
            follow: true,
        }),
    );
    // Logical view switches with the commit, and the reply names mover
    // focus honestly (never a fallback); nativeness proves separately.
    assert_eq!(
        published_view(&tick.reply, &out).as_deref(),
        Some(target.as_str())
    );
    let op = window_op(&tick.reply, "w1");
    // The iconic mover takes no native writes, but the transfer's logical
    // homing is already proven at the target: one no-call receipt settles
    // core membership. The follow view still reports the missed switch as
    // unproven. v4 mints no separate View flight.
    let member = tick
        .members
        .iter()
        .find(|a| a.operation_id == op)
        .expect("pre-proven no-call member receipt");
    assert_eq!(
        member.disposition,
        tiler_core::world_report::MemberDisposition::AlreadyAtTarget
    );
    assert_eq!(member.pre, member.post);
    assert!(
        tick.views
            .iter()
            .any(|a| a.operation_id == op && a.post.as_deref() != Some(target.as_str())),
        "unproven follow view: {:?}",
        tick.views
    );
    // The switch still runs (sibling hides, mover stays visible), the
    // pre-proven receipt merges homing truthfully, and the view stays
    // applied-source under the iconic veto.
    assert!(S_VISIBLE.with(|m| m.borrow().contains(&mover.hwnd)));
    assert!(!S_VISIBLE.with(|m| m.borrow().contains(&sibling.hwnd)));
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&(out.clone(), target.clone()))
    );
    assert_eq!(
        env.state.applied_homing.get("w2"),
        Some(&(out.clone(), current.clone()))
    );
    assert_eq!(env.state.applied_views.get(&out), Some(&current));
    // No frame write ever names the iconic mover (reveal short-circuits,
    // frameless rows take no writes); the hidden source sibling is not
    // reflowed either. Focus never dispatches for the unproven view, so the
    // foreground gate sees nothing to fake.
    assert_eq!(
        set_calls_for(mover.hwnd),
        mover_calls_before,
        "no iconic frame write"
    );
    assert!(!focus_seeded(mover.hwnd), "focus never dispatched");
    // The mover minimizes for real: omitted, invisible, still iconic. The
    // minimized fact retains homing with no geometry lane, so still no
    // writes name it; the consumed no-call receipt settles the transfer on
    // this report, leaving nothing to replay.
    S_VISIBLE.with(|m| m.borrow_mut().remove(&mover.hwnd));
    env.state.minimized_omitted.insert(mover.clone());
    let observed = live_visible_observed();
    assert!(observed.is_empty(), "mover omitted, sibling hidden");
    let held = live_tick(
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
        held.members.is_empty() && held.views.is_empty(),
        "held flights stay silent: {:?} {:?}",
        held.members,
        held.views
    );
    assert_eq!(
        held.reply
            .transfers
            .iter()
            .filter(|t| t.operation_id == op)
            .count(),
        0,
        "the no-call receipt settles the transfer; nothing replays: {:?}",
        held.reply.transfers
    );
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&(out.clone(), target.clone()))
    );
    assert_eq!(env.state.applied_views.get(&out), Some(&current));
    assert_eq!(
        set_calls_for(mover.hwnd),
        mover_calls_before,
        "still no iconic frame write"
    );
    assert!(!focus_seeded(mover.hwnd), "still no focus dispatch");
    assert!(!S_VISIBLE.with(|m| m.borrow().contains(&sibling.hwnd)));
}

#[test]
fn same_output_send_stay_hides_and_settles() {
    let mut env = env_with(203_001);
    let out = env.state.output_token(DEV1);
    let key = win_key(203_001, 2203, "proc-103");
    admit_bare(&mut env, &key, "w1");
    script_live(&key, "w1", rect(0, 0, 800, 600), plain_facts());
    S_ADMIT.with(|m| {
        m.borrow_mut()
            .insert(key.hwnd, Ok(script_claim(key.hwnd, &identity_of(&key))))
    });
    S_HIDE.with(|m| {
        m.borrow_mut()
            .insert(key.hwnd, Ok(valid_claim(key.hwnd, &identity_of(&key))))
    });
    let mut owner = WorldOwner::bootstrap_ids(ADAPTER, GENERATION).expect("owner");
    let areas = one_area();
    let fulls = env.fulls.clone();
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
    let target = create_second_workspace(&mut env, &mut owner, &out, &areas, &fulls);
    let current = owner.engine().logical_view(&out).expect("current view");
    // Stay send: the mover leaves the visible set; the view never follows.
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
        Some(WorldCommand::Send {
            window: tiler_core::directional::WindowSubject::Window(WindowId("w1".to_owned())),
            target_output: OutputId(out.clone()),
            target_workspace: tiler_core::directional::WorkspaceId(target.clone()),
            follow: false,
        }),
    );
    let op = window_op(&tick.reply, "w1");
    assert!(
        applied_of_members(&tick.members, &tick.views, &op),
        "stay homing proves: {:?} {:?}",
        tick.members,
        tick.views
    );
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&(out.clone(), target.clone())),
        "stay homing proves through the hide"
    );
    assert!(
        !S_VISIBLE.with(|m| m.borrow().contains(&key.hwnd)),
        "stayed window reads invisible"
    );
    assert_eq!(
        env.state.applied_views.get(&out),
        Some(&current),
        "stay never moves the view"
    );
    // Next report settles on the hidden receipt.
    let observed = live_visible_observed();
    assert!(observed.is_empty(), "nothing visible while stayed away");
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
        !settled.reply.transfers.iter().any(|t| t.operation_id == op),
        "stay settles: {:?}",
        settled.reply.transfers
    );
}
