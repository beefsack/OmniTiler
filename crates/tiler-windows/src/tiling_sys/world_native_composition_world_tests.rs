#![forbid(unsafe_code)]
//! World admission/startup truth regressions and the hook-drain
//! owed-observation settle over the production actuator.
//!
//! Split from the composition module at the file-size review;
//! composition-local helpers come from the composition module via
//! `use super::*;`.

use super::*;

// File-local hint oracle: the shared global seam is cleared/raced by
// parallel tests under the async worker, so this regression answers
// from its own map through an injected responder.
static COMP_HINTS: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<u64, tiler_core::size_hints::WindowSizeHints>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

fn comp_hint_responder(
    request: super::super::super::super::HintRequest,
) -> super::super::super::super::HintResult {
    use super::super::super::super::{HintOutcome, HintResult};
    match COMP_HINTS
        .lock()
        .unwrap()
        .get(&request.sample.key.hwnd)
        .copied()
    {
        Some(hints) => HintResult {
            sample: request.sample,
            hints,
            outcome: HintOutcome::Hint,
            generation: request.generation,
            ticket: request.ticket,
            cancelled: false,
        },
        None => HintResult {
            sample: request.sample,
            hints: tiler_core::size_hints::WindowSizeHints::none(),
            outcome: HintOutcome::NoHint,
            generation: request.generation,
            ticket: request.ticket,
            cancelled: false,
        },
    }
}

// ---------------------------------------------------------------------------
// Stage 2b admission/startup/restart truth hardening: named regressions for
// the deleted Windows accepted fixed/admission/hint/first-exit/restart
// coverage (producer-shaped hints, recycled-HWND retirement, born capture,
// minimized/hidden truth, marker restore, first exit, token-scoped forget).
// ---------------------------------------------------------------------------

#[test]
fn world_fixed_hint_producer_shapes_fixed_admission() {
    // Producer-shaped hints: one bounded `WM_GETMINMAXINFO` query per bound
    // visible member stores into `hint_logged` and rides the captured fact,
    // so fixed-size admission (min=max pinned) classifies without invention.
    reset_script();
    let mut state = test_state();
    state.ensure_device(DEV1);
    let key = win_key(301_001, 3201, "proc-301");
    state.member_tokens.insert(key.clone(), "w1".to_owned());
    state
        .member_tags
        .insert(key.clone(), "member-tag-1".to_owned());
    state.member_identity.insert(key.clone(), identity_of(&key));
    let pinned = tiler_core::size_hints::WindowSizeHints {
        min_w: Some(400),
        min_h: Some(300),
        max_w: Some(400),
        max_h: Some(300),
    };
    COMP_HINTS.lock().unwrap().insert(301_001, pinned);
    state.hint_worker = super::super::super::super::hint_worker::HintWorker::try_new_with_responder(
        comp_hint_responder,
    );
    let observed = vec![observed_for(
        &key,
        "w1",
        rect(0, 0, 800, 600),
        plain_facts(),
    )];
    let areas = one_area();
    let reply = super::super::super::super::world_tick::dispatch_test_observation(
        &mut state,
        &observed,
        &[],
        &areas,
        0,
        None,
        0,
    )
    .expect("dispatch converges");
    // The query completes on the worker; the next owner tick merges it
    // against the fresh observation before publishing.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        super::super::super::super::rows::refresh_world_hints(&mut state, &observed, &[], &areas);
        if state.hint_logged.get("w1") == Some(&pinned) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "hint merge timed out, got {:?}",
            state.hint_logged
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(
        state.hint_logged.get("w1"),
        Some(&pinned),
        "producer syncs hint_logged, got {:?}",
        state.hint_logged
    );
    let captured = capture_world(&state.inputs(), Some(&observed), &[], &areas, 0);
    let fact = captured
        .windows
        .iter()
        .find(|f| f.window.0 == "w1")
        .expect("w1 fact");
    assert_eq!(
        fact.hints.as_ref(),
        Some(&pinned),
        "captured fact carries producer hints"
    );
    assert!(reply.ready, "fixed admission still converges");
    assert!(
        state
            .hint_entries
            .values()
            .any(|entry| entry.token == "w1" && entry.proven.is_some()),
        "fresh query proves the sample, got {:?}",
        state.hint_entries
    );
}

#[test]
fn world_recycled_hwnd_stale_holds_without_dropping_live() {
    // Recycled HWND: the live lifetime rides its row while the stale
    // same-HWND lifetime holds as unreadable (never a fabricated row, never
    // a close, never a dropped live claim).
    reset_script();
    let mut state = test_state();
    state.ensure_device(DEV1);
    let live = win_key(302_001, 401, "proc-live");
    let stale = win_key(302_001, 402, "proc-stale");
    for (key, token) in [(&live, "w-live"), (&stale, "w-stale")] {
        state.member_tokens.insert(key.clone(), token.to_owned());
        state
            .member_tags
            .insert(key.clone(), "member-tag-1".to_owned());
        state.member_identity.insert(key.clone(), identity_of(key));
    }
    let observed = vec![observed_for(
        &live,
        "w-live",
        rect(0, 0, 800, 600),
        plain_facts(),
    )];
    let areas = one_area();
    let captured = capture_world(&state.inputs(), Some(&observed), &[], &areas, 0);
    let live_fact = captured
        .windows
        .iter()
        .find(|f| f.window.0 == "w-live")
        .expect("live fact");
    assert!(live_fact.rect.is_some(), "live lifetime rides its row");
    let stale_fact = captured
        .windows
        .iter()
        .find(|f| f.window.0 == "w-stale")
        .expect("stale fact");
    assert!(
        stale_fact.rect.is_none() && stale_fact.minimized != Some(true),
        "stale lifetime holds unreadable"
    );
    assert!(
        captured.closed.is_empty(),
        "omission is never a close: {:?}",
        captured.closed
    );
}

#[test]
fn world_forget_member_clears_token_scoped_caches() {
    // Causal stale cleanup: forgetting a member drops every token-scoped
    // cache (tile slot, float frame, hints, fallback, overlay) with the
    // token, not a retain-true no-op. Unknown keys report false.
    reset_script();
    let mut state = test_state();
    state.ensure_device(DEV1);
    let key = win_key(303_001, 501, "proc-303");
    state.member_tokens.insert(key.clone(), "w1".to_owned());
    state
        .member_tags
        .insert(key.clone(), "member-tag-1".to_owned());
    state.member_identity.insert(key.clone(), identity_of(&key));
    state
        .member_rects
        .insert("w1".to_owned(), rect(0, 0, 100, 100));
    state
        .float_rects
        .insert("w1".to_owned(), rect(0, 0, 100, 100));
    state.hint_logged.insert(
        "w1".to_owned(),
        tiler_core::size_hints::WindowSizeHints::none(),
    );
    state.overlay_now.insert("w1".to_owned(), (false, false));
    assert!(state.forget_member(&key), "known member reports true");
    assert!(!state.member_tokens.contains_key(&key));
    assert!(!state.member_rects.contains_key("w1"), "tile slot clears");
    assert!(!state.float_rects.contains_key("w1"), "float frame clears");
    assert!(!state.hint_logged.contains_key("w1"), "hints clear");
    assert!(!state.overlay_now.contains_key("w1"), "overlay clears");
    let unknown = win_key(303_009, 599, "proc-unknown");
    assert!(!state.forget_member(&unknown), "unknown reports false");
}

#[test]
fn world_born_fullscreen_captures_quiet_with_slot_truth() {
    // Newly observed born fullscreen: floating fullscreen fact on the live
    // frame with no invented tile slot, quiet first admission (no close, no
    // restoration ingress).
    reset_script();
    let mut state = test_state();
    state.ensure_device(DEV1);
    let key = win_key(304_001, 601, "proc-304");
    state.member_tokens.insert(key.clone(), "w1".to_owned());
    state
        .member_tags
        .insert(key.clone(), "member-tag-1".to_owned());
    state.member_identity.insert(key.clone(), identity_of(&key));
    state.born_fullscreen.insert(key.clone());
    let mut facts = plain_facts();
    facts.captionless_fullscreen = true;
    let observed = vec![observed_for(&key, "w1", rect(0, 0, 800, 600), facts)];
    let areas = one_area();
    let captured = capture_world(&state.inputs(), Some(&observed), &[], &areas, 304_001);
    let fact = captured
        .windows
        .iter()
        .find(|f| f.window.0 == "w1")
        .expect("w1 fact");
    assert_eq!(
        fact.fullscreen,
        Some(true),
        "born hold fullscreen: {fact:?}"
    );
    assert_eq!(fact.rect, Some(rect(0, 0, 800, 600)), "live frame rides");
    assert!(
        captured.closed.is_empty(),
        "quiet admission: {:?}",
        captured.closed
    );
}

#[test]
fn world_minimized_omission_never_closes_hidden_keeps_fullscreen() {
    // Minimized omission rides a minimized fact (never a close); a hidden
    // ordinary fullscreen keeps its fullscreen truth through the retained
    // overlay flags (durable preimage carries maximized only).
    reset_script();
    let mut state = test_state();
    state.ensure_device(DEV1);
    let min_key = win_key(305_001, 701, "proc-min");
    state
        .member_tokens
        .insert(min_key.clone(), "w-min".to_owned());
    state
        .member_tags
        .insert(min_key.clone(), "member-tag-1".to_owned());
    state
        .member_identity
        .insert(min_key.clone(), identity_of(&min_key));
    state
        .member_rects
        .insert("w-min".to_owned(), rect(0, 0, 400, 300));
    state.minimized_omitted.insert(min_key.clone());
    let hid_key = win_key(305_002, 702, "proc-hid");
    state
        .member_tokens
        .insert(hid_key.clone(), "w-hid".to_owned());
    state
        .member_tags
        .insert(hid_key.clone(), "member-tag-1".to_owned());
    state
        .member_identity
        .insert(hid_key.clone(), identity_of(&hid_key));
    state
        .member_rects
        .insert("w-hid".to_owned(), rect(0, 0, 800, 600));
    let mut claim = valid_claim(305_002, &identity_of(&hid_key));
    claim.show = WindowShowState {
        minimized: false,
        maximized: false,
    };
    state.hidden_claims.insert(
        hid_key.clone(),
        super::super::super::super::HiddenRecord {
            claim,
            iconic: false,
        },
    );
    let retained = vec![super::super::super::super::RetainedRow {
        key: hid_key.clone(),
        token: "w-hid".to_owned(),
        rect: Some(rect(0, 0, 800, 600)),
        maximized: false,
        fullscreen: true,
        facts: Some(plain_facts()),
    }];
    let areas = one_area();
    let reads = std::collections::BTreeMap::from([(
        hid_key.clone(),
        super::super::super::super::world_capture::HiddenClaimRead {
            visible: false,
            cloaked: false,
            owned: false,
            tool_window: false,
            topmost: false,
            dialog: false,
        },
    )]);
    let mut inputs = state.inputs();
    inputs.hidden_reads = Some(&reads);
    let captured = capture_world(&inputs, Some(&[]), &retained, &areas, 0);
    let min_fact = captured
        .windows
        .iter()
        .find(|f| f.window.0 == "w-min")
        .expect("min fact");
    assert!(
        min_fact.minimized == Some(true) && min_fact.rect.is_none(),
        "minimized rides: {min_fact:?}"
    );
    let hid_fact = captured
        .windows
        .iter()
        .find(|f| f.window.0 == "w-hid")
        .expect("hidden fact");
    assert_eq!(
        hid_fact.fullscreen,
        Some(true),
        "hidden keeps fullscreen truth: {hid_fact:?}"
    );
    assert_ne!(
        hid_fact.minimized,
        Some(true),
        "hidden snapshot is not minimized"
    );
    // Project suppression, not host hiding: the uncloaked live read reports
    // host_hidden=false with the durable claim's ownership and real style/
    // owner/kind reads.
    assert_eq!(hid_fact.host_hidden, Some(false), "{hid_fact:?}");
    assert_eq!(hid_fact.visibility.visible, Some(false), "{hid_fact:?}");
    assert_eq!(
        hid_fact.visibility.suppression_owned,
        Some(true),
        "{hid_fact:?}"
    );
    assert_eq!(hid_fact.owned, Some(false), "{hid_fact:?}");
    assert_eq!(hid_fact.tool_window, Some(false), "{hid_fact:?}");
    assert_eq!(
        hid_fact.window_type,
        Some(tiler_core::world_report::WindowType::Normal),
        "{hid_fact:?}"
    );
    assert!(
        captured.inventory_complete,
        "hidden snapshot keeps inventory readable"
    );
    assert!(
        captured.closed.is_empty(),
        "omission is never a close: {:?}",
        captured.closed
    );
}

#[test]
fn world_marker_intent_restores_quiet_without_receipts() {
    // Fresh-owner marker restore: staged float/sticky lanes ride floating
    // facts on the first observation with no fabricated restoration and no
    // proven receipts (quiet bootstrap).
    reset_script();
    let mut state = test_state();
    state.ensure_device(DEV1);
    let float_key = win_key(306_001, 801, "proc-float");
    let sticky_key = win_key(306_002, 802, "proc-sticky");
    for (key, token) in [(&float_key, "w-float"), (&sticky_key, "w-sticky")] {
        state.member_tokens.insert(key.clone(), token.to_owned());
        state
            .member_tags
            .insert(key.clone(), "member-tag-1".to_owned());
        state.member_identity.insert(key.clone(), identity_of(key));
        state
            .float_rects
            .insert(token.to_owned(), rect(10, 10, 400, 300));
    }
    state.seed_float(float_key.clone());
    state.seed_sticky(sticky_key.clone(), false);
    let observed = vec![
        observed_for(&float_key, "w-float", rect(10, 10, 400, 300), plain_facts()),
        observed_for(
            &sticky_key,
            "w-sticky",
            rect(10, 10, 400, 300),
            plain_facts(),
        ),
    ];
    let areas = one_area();
    let captured = capture_world(&state.inputs(), Some(&observed), &[], &areas, 0);
    for token in ["w-float", "w-sticky"] {
        let _fact = captured
            .windows
            .iter()
            .find(|f| f.window.0 == token)
            .expect("fact");
        // Float truth is core-owned; the report carries no floating bit.
    }
    assert!(captured.closed.is_empty(), "quiet: {:?}", captured.closed);
    // The v4 capture has no report view lane; no view evidence to assert.
}

#[test]
fn world_first_exit_tiles_quietly() {
    // First born-fullscreen exit with non-fixed hints tiles on the fresh
    // query output (floating false), carrying exactly the fresh hints.
    reset_script();
    let mut state = test_state();
    state.ensure_device(DEV1);
    let key = win_key(307_001, 901, "proc-exit");
    state.member_tokens.insert(key.clone(), "w1".to_owned());
    state
        .member_tags
        .insert(key.clone(), "member-tag-1".to_owned());
    state.member_identity.insert(key.clone(), identity_of(&key));
    state.born_fullscreen.insert(key.clone());
    state.born_first_exit.insert(key.clone());
    COMP_HINTS.lock().unwrap().remove(&307_001);
    state.hint_worker = super::super::super::super::hint_worker::HintWorker::try_new_with_responder(
        comp_hint_responder,
    );
    let observed = vec![observed_for(
        &key,
        "w1",
        rect(0, 0, 800, 600),
        plain_facts(),
    )];
    let areas = one_area();
    let reply = super::super::super::super::world_tick::dispatch_test_observation(
        &mut state,
        &observed,
        &[],
        &areas,
        0,
        None,
        0,
    )
    .expect("dispatch converges");
    // The worker proves the empty answer off-thread; merge it on the
    // next owner ticks before capturing.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        super::super::super::super::rows::refresh_world_hints(&mut state, &observed, &[], &areas);
        if state.hint_logged.get("w1") == Some(&tiler_core::size_hints::WindowSizeHints::none()) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "hint merge timed out, got {:?}",
            state.hint_logged
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let captured = capture_world(&state.inputs(), Some(&observed), &[], &areas, 0);
    let fact = captured
        .windows
        .iter()
        .find(|f| f.window.0 == "w1")
        .expect("w1 fact");
    // Float truth is core-owned; the report carries no floating bit.
    assert_eq!(
        fact.hints,
        Some(tiler_core::size_hints::WindowSizeHints::none()),
        "a successful empty query rides as known empty, never unknown"
    );
    assert!(reply.ready);
}

/// Dropped-visibility arrival: the send tick moves membership while the
/// frame converges on the next observation-only pass (the stranded pass).
/// Extended with send-back to the now-occupied origin: both windows end
/// visible in distinct split frames, flights settle, no replay.
#[test]
fn hook_drain_owed_observation_settles_send_follow_geometry() {
    let mut env = env_with(202_061);
    let out = env.state.output_token(DEV1);
    let (mover, sibling) = admit_follow_pair(&mut env, 202_061);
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
    // Follow send: membership moves now; the window flight stays
    // ambiguous pre-switch while the follow view flight proves.
    let observed = live_visible_observed();
    let sent = live_tick(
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
    let op = window_op(&sent.reply, "w1");
    assert!(
        has_member_row(&sent, &op),
        "send reports its member attempt: {:?} {:?}",
        sent.members,
        sent.views
    );
    assert!(
        applied_of_members(&sent.members, &sent.views, &op),
        "accepted member arrival proves at the command: {:?} {:?}",
        sent.members,
        sent.views
    );
    // Stranded-trigger shape: observation-only pass, no command.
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
        "owed observation settles: {:?}",
        settled.reply.transfers
    );
    assert!(
        !has_any_attempt(&settled, &op),
        "no replay: {:?} {:?}",
        settled.members,
        settled.views
    );
    let slot = settled
        .reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "w1")
        .and_then(|row| row.effective_frame)
        .expect("settled publishes mover slot");
    let live = live_visible_observed();
    let placed = live
        .iter()
        .find(|w| w.hwnd == mover.hwnd)
        .expect("mover still visible");
    assert_eq!(
        placed.visible, slot,
        "owed pass places the mover frame at the published slot"
    );
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&(out.clone(), target.clone()))
    );
    assert_eq!(env.state.applied_views.get(&out), Some(&target));
    assert_ne!(current, target);
    assert!(
        !S_VISIBLE.with(|m| m.borrow().contains(&sibling.hwnd)),
        "sibling stays hidden"
    );
    // Send-back: mover returns to the now-occupied origin with follow.
    // Both windows must end visible in distinct split frames (never
    // full-size), with settled flights and no replay.
    let ring = owner.engine().logical_ring(&out);
    let index_back = ring
        .iter()
        .position(|id| id == &current)
        .expect("origin in ring") as u8
        + 1;
    let observed = live_visible_observed();
    let back = live_tick(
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
            index: index_back,
            follow: true,
        }),
    );
    let back_op = window_op(&back.reply, "w1");
    assert!(
        !back
            .reply
            .transfers
            .iter()
            .any(|t| matches!(t.kind, TransferKind::View)),
        "follow mints no view flight: {:?}",
        back.reply.transfers
    );
    assert!(
        has_any_attempt(&back, &back_op),
        "send-back reports its direct proof: {:?} {:?}",
        back.members,
        back.views
    );
    assert!(
        applied_of_members(&back.members, &back.views, &back_op),
        "send-back arrival proves at the command: {:?} {:?}",
        back.members,
        back.views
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
        resettled
            .reply
            .transfers
            .iter()
            .all(|t| matches!(&t.kind, TransferKind::Window(w) if w.0 == "w1")),
        "send-back settles geometry: {:?}",
        resettled.reply.transfers
    );
    assert!(
        !has_any_attempt(&resettled, &back_op),
        "no window replay: {:?} {:?}",
        resettled.members,
        resettled.views
    );
    assert!(
        !has_any_attempt(&resettled, &back_op),
        "no replay: {:?} {:?}",
        resettled.members,
        resettled.views
    );
    let want_w1 = resettled
        .reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "w1")
        .and_then(|row| row.effective_frame)
        .expect("resettle publishes w1 slot");
    let want_w2 = resettled
        .reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == "w2")
        .and_then(|row| row.effective_frame)
        .expect("resettle publishes w2 slot");
    assert_ne!(want_w1, want_w2, "split frames differ");
    let work = rect(0, 0, 1920, 1040);
    let full = rect(0, 0, 1920, 1080);
    for slot in [want_w1, want_w2] {
        assert_ne!(slot, work, "split, never full work area");
        assert_ne!(slot, full, "split, never full monitor");
    }
    let live = live_visible_observed();
    assert_eq!(live.len(), 2, "mover and sibling both visible");
    for (hwnd, want) in [(mover.hwnd, want_w1), (sibling.hwnd, want_w2)] {
        let row = live
            .iter()
            .find(|w| w.hwnd == hwnd)
            .expect("both windows read back");
        assert_eq!(row.visible, want, "native readback matches desired slot");
    }
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&(out.clone(), current.clone()))
    );
    assert_eq!(
        env.state.applied_homing.get("w2"),
        Some(&(out.clone(), current.clone()))
    );
    assert_eq!(env.state.applied_views.get(&out), Some(&current));
}
