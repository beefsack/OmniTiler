#![forbid(unsafe_code)]
//! Bound hidden-claim retirement on destroyed and recycled HWNDs.
//!
//! A destroyed or recycled bound claim retires through the real sampler
//! in reconcile order (verified close with known homing queued before
//! the admission preamble, then workspace cleanup), clearing the ledger
//! note and leaving capture complete with no visibility post. A
//! still-live exact claim is untouched (never sampled, never opened),
//! and an ambiguous read holds claim and membership. Shared harness
//! (`env_with`, `admit_member`, `observed_for`, the scripted fakes)
//! stays single-owned by the parent module and arrives via
//! `use super::*`; suite-local rigs live here with the tests.

use super::*;

// ---------------------------------------------------------------------------
// Bound unmarked hidden claim on a non-viewed workspace: a destroyed or
// recycled HWND must retire through the real sampler in reconcile order
// (its verified close queues with known homing before the admission
// preamble, then workspace cleanup is a no-op for the key), clear the
// ledger note, and leave capture complete - with no visibility post.
// A still-live exact claim is untouched (never even sampled, never
// opened), and an ambiguous read holds the claim and membership.
// ---------------------------------------------------------------------------

const BOUND_CLAIM_TAG: &str = "abcdef0123456789";

fn bound_unmarked_rig(env: &mut Env, key: &WindowKey, token: &str) -> crate::model::WindowIdentity {
    // Seed engine homing through one real observation tick, exactly as
    // `timed_out_hide_retains_claim_until_late_landing_then_reveals`
    // does, so `member_home` is genuinely satisfiable. The Engine homes
    // the seeded row on its first logical workspace (`ws-1`); a real
    // trailing-select command then moves the view to a fresh workspace,
    // so the authoritative `member_home` sits on a non-viewed workspace
    // (the legacy `admit_member` applied homing is never consulted here).
    let areas = one_area();
    let seed_row = observed_for(key, token, rect(0, 0, 800, 600), plain_facts());
    super::super::super::world_tick::run_observation_tick(
        &mut env.state,
        &env.me,
        &env.store,
        &env.dir,
        &[seed_row],
        &[],
        &areas,
        0,
        &env.fulls.clone(),
        None,
    )
    .expect("seed tick converges");
    let seeded_home = env
        .state
        .member_home(key)
        .expect("seeded tick establishes engine homing for the cleanup fences");
    let seeded_view = env.state.active_view(DEV1).expect("seeded view");
    assert_eq!(
        seeded_home.workspace, "ws-1",
        "seed homes on the first workspace: {seeded_home:?} view {seeded_view}"
    );
    assert_eq!(seeded_home.output, DEV1, "seed domain: {seeded_home:?}");
    assert_eq!(seeded_home.workspace, seeded_view, "seed starts viewed");
    let wire = env.state.output_token(DEV1);
    let view_row = observed_for(key, token, rect(0, 0, 800, 600), plain_facts());
    super::super::super::world_tick::run_world_command(
        &mut env.state,
        &env.me,
        &env.store,
        &env.dir,
        &[view_row],
        &[],
        &areas,
        0,
        &env.fulls.clone(),
        WorldCommand::SelectTrailing {
            output: Some(OutputId(wire)),
        },
        None,
    )
    .expect("trailing select settles");
    let home = env.state.member_home(key).expect("home survives view move");
    let view = env
        .state
        .active_view(DEV1)
        .expect("view after trailing select");
    assert_eq!(home.output, DEV1, "non-viewed home domain: {home:?}");
    assert_eq!(
        home.workspace, "ws-1",
        "window stays on its seeded workspace: {home:?} view {view}"
    );
    assert_eq!(view, "ws-2", "trailing select mints and views ws-2");
    assert_ne!(home.workspace, view, "member home is non-viewed");
    let claim = WindowIdentity {
        hwnd: key.hwnd,
        process: identity_of(key),
        tag: BOUND_CLAIM_TAG.to_owned(),
        kind: WindowClaimKind::Product,
        show: WindowShowState {
            minimized: false,
            maximized: false,
        },
        hide_uncertain: false,
    };
    env.state.hidden_claims.insert(
        key.clone(),
        super::super::super::HiddenRecord {
            claim: claim.clone(),
            iconic: false,
        },
    );
    env.state
        .member_rects
        .insert(token.to_owned(), rect(5, 5, 400, 300));
    env.state.hint_logged.insert(
        token.to_owned(),
        tiler_core::size_hints::WindowSizeHints::none(),
    );
    env.store
        .commit(&RecoveryLedger {
            v: LEDGER_SCHEMA_VERSION,
            owner: env.me.clone(),
            windows: vec![claim.clone()],
            mouse_snap: None,
        })
        .expect("durable claim commits");
    claim
}

fn register_bound_fake(
    key: &WindowKey,
    process: ProcessIdentity,
    nonce: Option<String>,
    member_tag: Option<String>,
    alive: bool,
) {
    crate::product_hide::sys::fake::register(
        key.hwnd,
        crate::product_hide::sys::fake::FakeWindow {
            pid: process.pid,
            process,
            nonce,
            member_tag,
            visible: false,
            iconic: false,
            maximized: false,
            alive,
            post_ok: true,
            defer: false,
        },
    );
}

/// Destroyed bound unmarked claim: sampler retires and queues the
/// verified close, capture carries the close row with complete
/// inventory, and the ledger product note is gone - no post, no open.
#[test]
fn bound_unmarked_dead_claim_retires_queues_close_and_completes() {
    let mut env = env_with(110_701);
    let key = win_key(110_701, 2701, "proc-701");
    admit_member(&mut env, &key, "ws2", "w-dead", false);
    let claim = bound_unmarked_rig(&mut env, &key, "w-dead");
    assert_eq!(claim.tag, BOUND_CLAIM_TAG);
    let dead_home = env.state.member_home(&key).expect("non-viewed home");
    let dead_home_output = dead_home.output.clone();
    let dead_home_workspace = dead_home.workspace.clone();
    assert_ne!(
        dead_home_workspace,
        env.state.active_view(DEV1).expect("viewed workspace"),
        "the claim's home is non-viewed (domain {DEV1}, wire {})",
        env.state.output_token(DEV1)
    );
    // The dead lifetime is absent from the raw enumeration inventory.
    env.state.last_hwnds.clear();
    register_bound_fake(
        &key,
        identity_of(&key),
        Some(BOUND_CLAIM_TAG.to_owned()),
        Some("member-tag-1".to_owned()),
        false,
    );
    super::super::super::inject_pending_tag(key.hwnd, None);
    crate::native::reset_open_attempts();

    // Pre-sampler hold (the pre-fix stall): the dead bound claim still
    // sits in membership with no live read, so capture holds its domain
    // unreadable and incomplete - never a fabricated close row.
    {
        let mut inputs = env.state.inputs();
        let empty_reads = BTreeMap::new();
        inputs.hidden_reads = Some(&empty_reads);
        let held = capture_world(&inputs, Some(&[]), &[], &one_area(), 0);
        assert!(
            !held.inventory_complete,
            "pre-sampler capture holds incomplete for the dead claim"
        );
        assert!(
            held.held_members.iter().any(|t| t == "w-dead"),
            "pre-sampler capture holds the dead member unreadable: {:?}",
            held.held_members
        );
        assert!(
            held.closed.iter().all(|c| c.0 != "w-dead"),
            "no close row rides before retirement"
        );
    }

    super::super::super::reconcile::sample_marked_hidden_claims(
        &mut env.state,
        &env.me,
        &env.store,
        &mut [],
        &mut [],
    );
    super::super::super::workspace_close_cleanup(&mut env.state);

    assert!(
        crate::product_hide::sys::fake::snapshot_reads().is_empty(),
        "absent claim retires without a recovery snapshot read"
    );
    assert!(
        !env.state.hidden_claims.contains_key(&key),
        "destroyed bound unmarked claim retires in-session"
    );
    assert!(
        !env.state.member_tokens.contains_key(&key),
        "verified close retires the dead membership"
    );
    assert!(
        env.state.pending_closed.contains_key("w-dead"),
        "verified close queues for the destroyed lifetime"
    );
    assert_eq!(
        env.state.pending_closed.get("w-dead"),
        Some(&super::super::super::PendingClosed {
            output: dead_home_output.clone(),
            workspace: dead_home_workspace.clone(),
        }),
        "the queued close carries its known live-time home"
    );
    let committed = env
        .store
        .committed()
        .expect("ledger reads")
        .expect("ledger");
    assert!(
        committed.windows.iter().all(|w| w.hwnd != key.hwnd),
        "ledger product note removed on retirement"
    );
    assert!(
        crate::product_hide::sys::fake::post_modes().is_empty(),
        "retirement posts no visibility change"
    );
    assert_eq!(
        crate::native::open_attempts(),
        0,
        "retirement opens no target process"
    );
    let mut inputs = env.state.inputs();
    let empty_reads = BTreeMap::new();
    inputs.hidden_reads = Some(&empty_reads);
    let captured = capture_world(&inputs, Some(&[]), &[], &one_area(), 0);
    assert!(
        captured.closed.iter().any(|c| c.0 == "w-dead"),
        "capture carries the close row: {:?}",
        captured.closed
    );
    assert!(
        captured.inventory_complete,
        "inventory completes once the dead claim retires"
    );
    assert!(captured.held_members.is_empty(), "no held members remain");
    assert!(
        captured.windows.iter().all(|f| f.window.0 != "w-dead"),
        "the closed token is not also a window row"
    );

    // Core delivery: one real observation tick with a live sibling row
    // emits the queued close in the report; the Engine forgets the old
    // slot and the ack prunes the pending obligation.
    let sibling = win_key(110_711, 2711, "proc-711");
    admit_member(&mut env, &sibling, "ws2", "w-sibling", false);
    let sibling_row = observed_for(&sibling, "w-sibling", rect(0, 0, 800, 600), plain_facts());
    let wire = env.state.output_token(DEV1);
    let reply = super::super::super::world_tick::run_observation_tick(
        &mut env.state,
        &env.me,
        &env.store,
        &env.dir,
        &[sibling_row],
        &[],
        &one_area(),
        0,
        &env.fulls.clone(),
        None,
    )
    .expect("closed delivery tick accepted");
    assert!(
        reply.windows.iter().all(|w| w.lifetime.0 != "w-dead"),
        "delivered reply carries no window row for the closed token"
    );
    assert!(
        !env.state.pending_closed.contains_key("w-dead"),
        "ack prunes the delivered close obligation"
    );
    let engine = env.state.world.engine();
    assert!(
        !engine
            .logical_members(&wire, &dead_home_workspace)
            .iter()
            .any(|m| m.0 == "w-dead"),
        "engine forgets the closed slot on its home workspace"
    );
    assert!(
        !engine.logical_ring(&wire).iter().any(|t| t == "w-dead"),
        "engine ring no longer holds the closed token"
    );
    assert!(
        env.state.member_tokens.contains_key(&sibling),
        "sibling membership survives the delivery tick"
    );
    crate::product_hide::sys::fake::unregister_all();
    super::super::super::clear_pending_seams();
}

/// Same-process HWND recycle rig: the old token is seeded in the real
/// `TokenMap`, the claim's home is non-viewed, and the successor
/// (identical `WindowKey`; nonce and member tag lost with the old
/// window object) sits behind the fake seams `observe` would stamp
/// through `token_for`. Returns env, key, old token, and home.
fn recycled_rig(
    base_hwnd: u64,
    pid: u32,
    creation: &str,
    marked: bool,
    born_fullscreen: bool,
) -> (Env, WindowKey, String, String, String) {
    let mut env = env_with(base_hwnd);
    let key = win_key(base_hwnd, pid, creation);
    let old_token = env.state.tokens.token_for(key.hwnd, &key.creation);
    admit_member(&mut env, &key, "ws2", &old_token, false);
    bound_unmarked_rig(&mut env, &key, &old_token);
    if marked {
        env.state
            .hidden_claims
            .get_mut(&key)
            .expect("rig claim")
            .claim
            .hide_uncertain = true;
    }
    if born_fullscreen {
        env.state.born_fullscreen.insert(key.clone());
    }
    let home = env.state.member_home(&key).expect("non-viewed home");
    assert_ne!(
        home.workspace,
        env.state.active_view(DEV1).expect("viewed workspace"),
        "the claim's home is non-viewed"
    );
    env.state.last_hwnds.insert(key.hwnd);
    register_bound_fake(
        &key,
        identity_of(&key),
        None,
        Some("successor-tag-1".to_owned()),
        true,
    );
    super::super::super::inject_pending_tag(key.hwnd, None);
    (env, key, old_token, home.output, home.workspace)
}

/// Stamp as `observe` would, through the real `TokenMap`: before
/// retirement it hands back the seeded old token for the recycled key.
fn stamp_via_token_map(env: &mut Env, key: &WindowKey, old_token: &str) -> String {
    let stamped = env.state.tokens.token_for(key.hwnd, &key.creation);
    assert_eq!(
        stamped, old_token,
        "pre-retirement TokenMap hands out the old token"
    );
    stamped
}

/// Production phase order after observation stamped the rows: sampler,
/// admission preamble, workspace cleanup.
fn recycled_phases(
    env: &mut Env,
    observed: &mut [super::super::super::ObservedWindow],
    retained: &mut [super::super::super::RetainedRow],
) {
    super::super::super::reconcile::sample_marked_hidden_claims(
        &mut env.state,
        &env.me,
        &env.store,
        observed,
        retained,
    );
    super::super::super::ensure_workspace_assignments(
        &mut env.state,
        &env.me,
        observed,
        retained,
        &one_area(),
    );
    super::super::super::workspace_close_cleanup(&mut env.state);
}

fn assert_recycled_retired(
    env: &Env,
    key: &WindowKey,
    old_token: &str,
    output: &str,
    workspace: &str,
) {
    assert!(
        !env.state.hidden_claims.contains_key(key),
        "recycled HWND retires the old claim"
    );
    assert!(
        !env.state.member_tokens.contains_key(key),
        "old membership key drops in the sampler"
    );
    assert_eq!(
        env.state.pending_closed.get(old_token),
        Some(&super::super::super::PendingClosed {
            output: output.to_owned(),
            workspace: workspace.to_owned(),
        }),
        "verified close queues with the known live-time home"
    );
    assert_eq!(
        crate::product_hide::sys::fake::snapshot_reads(),
        vec![key.hwnd],
        "the candidate is sampled exactly once through the exact observer"
    );
    assert!(
        !env.state.born_fullscreen.contains(key),
        "no born-fullscreen residue survives on the recycled key"
    );
    let committed = env
        .store
        .committed()
        .expect("ledger reads")
        .expect("ledger");
    assert!(
        committed.windows.iter().all(|w| w.hwnd != key.hwnd),
        "ledger product note removed on retirement"
    );
    assert!(
        crate::product_hide::sys::fake::post_modes().is_empty(),
        "retirement posts no visibility change"
    );
}

fn capture_recycled(
    env: &Env,
    observed: &[super::super::super::ObservedWindow],
    retained: &[super::super::super::RetainedRow],
    old_token: &str,
) -> super::super::super::world_capture::CapturedWorld {
    let mut inputs = env.state.inputs();
    let empty_reads = BTreeMap::new();
    inputs.hidden_reads = Some(&empty_reads);
    let captured = capture_world(&inputs, Some(observed), retained, &one_area(), 0);
    assert!(
        captured.closed.iter().any(|c| c.0 == old_token),
        "old token reaches closed: {:?}",
        captured.closed
    );
    assert!(
        captured.windows.iter().all(|f| f.window.0 != old_token),
        "old token is no window fact"
    );
    assert!(
        captured.held_members.iter().all(|t| t != old_token),
        "old token is not held"
    );
    assert!(
        captured.dropped_stale_closed.iter().all(|t| t != old_token),
        "old token is not in capture's live set (no stale-close drop)"
    );
    captured
}

fn maximized_facts() -> WindowFacts {
    WindowFacts {
        maximized: true,
        ..plain_facts()
    }
}

/// Recycled successor retained as born-maximized: the sampler must
/// patch the row to a fresh token (and clear any born-fullscreen
/// residue) before admission binds it, so the old token closes and
/// never steals the successor's slot. Offline, `holdable_key` needs a
/// real foreign window the fake cannot supply, so after the real
/// phases this copies the slotless lane's token binding (`row.token`
/// verbatim - see `restart.rs`) for capture.
#[test]
fn bound_unmarked_recycled_retained_born_max_closes_old_token() {
    let (mut env, key, old_token, home_out, home_ws) =
        recycled_rig(110_712, 2712, "proc-712", false, true);
    let stamped = stamp_via_token_map(&mut env, &key, &old_token);
    let mut retained = vec![super::super::super::RetainedRow {
        key: key.clone(),
        token: stamped,
        rect: Some(rect(0, 0, 800, 600)),
        maximized: true,
        fullscreen: false,
        facts: Some(maximized_facts()),
    }];
    let mut observed: Vec<super::super::super::ObservedWindow> = Vec::new();
    recycled_phases(&mut env, &mut observed, &mut retained);
    assert_recycled_retired(&env, &key, &old_token, &home_out, &home_ws);
    let fresh_token = retained[0].token.clone();
    assert_ne!(fresh_token, old_token, "row patched to a fresh token");
    assert_eq!(
        fresh_token,
        env.state.tokens.token_for(key.hwnd, &key.creation),
        "TokenMap now hands out the fresh token"
    );
    assert!(
        tiler_core::window_policy::should_admit_slotless_maximized(
            retained[0].maximized,
            retained[0].fullscreen,
            env.state.member_tokens.contains_key(&key),
            env.state.member_rects.contains_key(&fresh_token),
        ),
        "patched row stays eligible for slotless admission"
    );
    env.state
        .member_tokens
        .insert(key.clone(), fresh_token.clone());
    env.state
        .member_identity
        .insert(key.clone(), identity_of(&key));
    env.state
        .member_tags
        .insert(key.clone(), "successor-tag-1".to_owned());
    let captured = capture_recycled(&env, &observed, &retained, &old_token);
    assert!(
        captured.windows.iter().any(|f| f.window.0 == fresh_token),
        "fresh born-max fact rides, never the old token"
    );
    crate::product_hide::sys::fake::unregister_all();
    super::super::super::clear_pending_seams();
}

/// Recycled successor retained but ineligible (dialog): no lane
/// admits it, yet the old token must still close beside the fresh
/// row token - capture's live set carries retained tokens verbatim.
#[test]
fn bound_unmarked_recycled_retained_ineligible_closes_old_token() {
    let (mut env, key, old_token, home_out, home_ws) =
        recycled_rig(110_713, 2713, "proc-713", false, false);
    let stamped = stamp_via_token_map(&mut env, &key, &old_token);
    let mut retained = vec![super::super::super::RetainedRow {
        key: key.clone(),
        token: stamped,
        rect: Some(rect(0, 0, 800, 600)),
        maximized: false,
        fullscreen: false,
        facts: Some(WindowFacts {
            dialog: true,
            ..plain_facts()
        }),
    }];
    let mut observed: Vec<super::super::super::ObservedWindow> = Vec::new();
    recycled_phases(&mut env, &mut observed, &mut retained);
    assert_recycled_retired(&env, &key, &old_token, &home_out, &home_ws);
    let fresh_token = retained[0].token.clone();
    assert_ne!(fresh_token, old_token, "row patched to a fresh token");
    assert!(
        !env.state.member_tokens.contains_key(&key),
        "ineligible successor stays unadmitted"
    );
    let captured = capture_recycled(&env, &observed, &retained, &old_token);
    assert!(
        captured.closed.iter().all(|c| c.0 != fresh_token),
        "fresh token never rides closed"
    );
    crate::product_hide::sys::fake::unregister_all();
    super::super::super::clear_pending_seams();
}

/// Recycled successor observed but admission refuses it this tick
/// (the fake successor is not visible, so `classify_candidate`
/// refuses): the observed row must still be patched before capture,
/// or the old token suppresses its own close and rides as a fact.
#[test]
fn bound_unmarked_recycled_observed_skipped_closes_old_token() {
    let (mut env, key, old_token, home_out, home_ws) =
        recycled_rig(110_714, 2714, "proc-714", false, false);
    let stamped = stamp_via_token_map(&mut env, &key, &old_token);
    let mut observed = vec![observed_for(
        &key,
        &stamped,
        rect(0, 0, 800, 600),
        plain_facts(),
    )];
    let mut retained: Vec<super::super::super::RetainedRow> = Vec::new();
    recycled_phases(&mut env, &mut observed, &mut retained);
    assert_recycled_retired(&env, &key, &old_token, &home_out, &home_ws);
    let fresh_token = observed[0].token.clone();
    assert_ne!(fresh_token, old_token, "row patched to a fresh token");
    assert!(
        !env.state.member_tokens.contains_key(&key),
        "refused successor stays unadmitted this tick"
    );
    let captured = capture_recycled(&env, &observed, &retained, &old_token);
    assert!(
        captured.windows.iter().any(|f| f.window.0 == fresh_token),
        "fresh observed fact rides, never the old token"
    );
    crate::product_hide::sys::fake::unregister_all();
    super::super::super::clear_pending_seams();
}

/// Successor invisible on the retirement tick (no row exists for the
/// sampler to patch), then retained on tick 2: tick 2 stamps through
/// the real `token_for`, so the reissue must already have happened on
/// tick 1 - otherwise `token_for` hands the closed token out again.
#[test]
fn bound_unmarked_recycled_invisible_then_retained_tick2_fresh() {
    let (mut env, key, old_token, home_out, home_ws) =
        recycled_rig(110_715, 2715, "proc-715", false, false);
    let mut observed: Vec<super::super::super::ObservedWindow> = Vec::new();
    let mut retained: Vec<super::super::super::RetainedRow> = Vec::new();
    recycled_phases(&mut env, &mut observed, &mut retained);
    assert_recycled_retired(&env, &key, &old_token, &home_out, &home_ws);
    capture_recycled(&env, &observed, &retained, &old_token);

    let tick2_token = env.state.tokens.token_for(key.hwnd, &key.creation);
    assert_ne!(
        tick2_token, old_token,
        "tick-2 token_for must not resurrect the closed token"
    );
    let mut retained = vec![super::super::super::RetainedRow {
        key: key.clone(),
        token: tick2_token.clone(),
        rect: Some(rect(0, 0, 800, 600)),
        maximized: false,
        fullscreen: false,
        facts: Some(WindowFacts {
            dialog: true,
            ..plain_facts()
        }),
    }];
    recycled_phases(&mut env, &mut observed, &mut retained);
    assert_eq!(retained[0].token, tick2_token, "tick-2 row keeps its token");
    capture_recycled(&env, &observed, &retained, &old_token);
    crate::product_hide::sys::fake::unregister_all();
    super::super::super::clear_pending_seams();
}

/// Bound marked claim retiring on a recycled HWND shares the verified
/// close queue: with born-fullscreen initially set on the old key, the
/// successor retained as born-maximized still patches fresh, clears
/// the born residue, and the old token closes.
#[test]
fn bound_marked_recycled_retained_born_max_closes_old_token() {
    let (mut env, key, old_token, home_out, home_ws) =
        recycled_rig(110_716, 2716, "proc-716", true, true);
    let stamped = stamp_via_token_map(&mut env, &key, &old_token);
    let mut retained = vec![super::super::super::RetainedRow {
        key: key.clone(),
        token: stamped,
        rect: Some(rect(0, 0, 800, 600)),
        maximized: true,
        fullscreen: false,
        facts: Some(maximized_facts()),
    }];
    let mut observed: Vec<super::super::super::ObservedWindow> = Vec::new();
    recycled_phases(&mut env, &mut observed, &mut retained);
    assert_recycled_retired(&env, &key, &old_token, &home_out, &home_ws);
    let fresh_token = retained[0].token.clone();
    assert_ne!(fresh_token, old_token, "row patched to a fresh token");
    assert!(
        tiler_core::window_policy::should_admit_slotless_maximized(
            retained[0].maximized,
            retained[0].fullscreen,
            env.state.member_tokens.contains_key(&key),
            env.state.member_rects.contains_key(&fresh_token),
        ),
        "patched row stays eligible for slotless admission"
    );
    env.state
        .member_tokens
        .insert(key.clone(), fresh_token.clone());
    env.state
        .member_identity
        .insert(key.clone(), identity_of(&key));
    env.state
        .member_tags
        .insert(key.clone(), "successor-tag-1".to_owned());
    let captured = capture_recycled(&env, &observed, &retained, &old_token);
    assert!(
        captured.windows.iter().any(|f| f.window.0 == fresh_token),
        "fresh born-max fact rides, never the old token"
    );
    crate::product_hide::sys::fake::unregister_all();
    super::super::super::clear_pending_seams();
}

/// Still-live exact bound unmarked claim: untouched by sampler and
/// cleanup - never sampled, never posted, never opened - and capture
/// rides its snapshot completely.
#[test]
fn bound_unmarked_alive_claim_untouched_unposted_unopened() {
    let mut env = env_with(110_703);
    let key = win_key(110_703, 2703, "proc-703");
    admit_member(&mut env, &key, "ws2", "w-alive", false);
    bound_unmarked_rig(&mut env, &key, "w-alive");
    env.state.last_hwnds.insert(key.hwnd);
    // Born hold on the live claim: sampler and cleanup must leave it
    // untouched (asserted below alongside the claim itself).
    env.state.born_fullscreen.insert(key.clone());
    register_bound_fake(
        &key,
        identity_of(&key),
        Some(BOUND_CLAIM_TAG.to_owned()),
        Some("member-tag-1".to_owned()),
        true,
    );
    super::super::super::inject_pending_tag(key.hwnd, Some("member-tag-1".to_owned()));
    crate::native::reset_open_attempts();

    super::super::super::reconcile::sample_marked_hidden_claims(
        &mut env.state,
        &env.me,
        &env.store,
        &mut [],
        &mut [],
    );
    super::super::super::workspace_close_cleanup(&mut env.state);

    assert!(
        env.state.born_fullscreen.contains(&key),
        "live exact claim keeps its born hold untouched"
    );
    assert!(
        env.state.hidden_claims.contains_key(&key),
        "live exact claim retained"
    );
    assert!(
        env.state.member_tokens.contains_key(&key),
        "live membership retained"
    );
    assert!(
        env.state.pending_closed.is_empty(),
        "no close queues for a live claim"
    );
    assert!(
        crate::product_hide::sys::fake::post_modes().is_empty(),
        "live claim posts nothing"
    );
    assert_eq!(
        crate::native::open_attempts(),
        0,
        "live claim opens no process"
    );
    assert!(
        crate::product_hide::sys::fake::snapshot_reads().is_empty(),
        "live bound unmarked claim is never sampled"
    );
    let committed = env
        .store
        .committed()
        .expect("ledger reads")
        .expect("ledger");
    assert!(
        committed.windows.iter().any(|w| w.hwnd == key.hwnd),
        "ledger product note retained for the live claim"
    );
    let reads = BTreeMap::from([(
        key.clone(),
        HiddenClaimRead {
            visible: false,
            cloaked: false,
            owned: false,
            tool_window: false,
            topmost: false,
            dialog: false,
        },
    )]);
    let mut inputs = env.state.inputs();
    inputs.hidden_reads = Some(&reads);
    let captured = capture_world(&inputs, Some(&[]), &[], &one_area(), 0);
    let fact = captured
        .windows
        .iter()
        .find(|f| f.window.0 == "w-alive")
        .expect("alive fact rides");
    assert_eq!(
        fact.rect,
        Some(rect(5, 5, 400, 300)),
        "hidden snapshot rides from the member rect slot"
    );
    assert!(captured.inventory_complete, "live claim inventory complete");
    assert!(captured.held_members.is_empty(), "no held members");
    crate::product_hide::sys::fake::unregister_all();
    super::super::super::clear_pending_seams();
}

/// Ambiguous observation of a bound unmarked claim holds everything:
/// the candidate (raw-inventory omission) is sampled, the injected
/// `Err` keeps claim and membership with no close and no reveal post,
/// the durable note stays, and capture holds the member unreadable.
#[test]
fn bound_unmarked_ambiguous_observation_holds_claim_and_membership() {
    let mut env = env_with(110_704);
    let key = win_key(110_704, 2704, "proc-704");
    admit_member(&mut env, &key, "ws2", "w-ambiguous", false);
    bound_unmarked_rig(&mut env, &key, "w-ambiguous");
    // Raw omission is the true candidate: the HWND never enters the
    // inventory, so the gate opens even though the live tag matches.
    register_bound_fake(
        &key,
        identity_of(&key),
        Some(BOUND_CLAIM_TAG.to_owned()),
        Some("member-tag-1".to_owned()),
        true,
    );
    super::super::super::inject_pending_tag(key.hwnd, Some("member-tag-1".to_owned()));
    let reveals: RefCell<Vec<u64>> = RefCell::new(Vec::new());
    let observed: RefCell<Vec<u64>> = RefCell::new(Vec::new());
    let mut observe = |claim: &WindowIdentity| -> Result<
        crate::product_hide::sys::UncertainHideObservation,
        String,
    > {
        observed.borrow_mut().push(claim.hwnd);
        Err("uncertain: observe hide pre-read synthetic".to_owned())
    };
    let mut reveal = |claim: &WindowIdentity, _minimized: bool| {
        reveals.borrow_mut().push(claim.hwnd);
        Ok(crate::product_hide::ProductTeardown::Revealed)
    };
    super::super::super::reconcile::sample_marked_hidden_claims_with(
        &mut env.state,
        &mut observe,
        &mut reveal,
        &mut [],
        &mut [],
    );
    super::super::super::workspace_close_cleanup(&mut env.state);

    assert_eq!(
        *observed.borrow(),
        vec![key.hwnd],
        "the candidate gate opened and the observer was queried"
    );
    assert!(
        reveals.borrow().is_empty(),
        "ambiguous observation never posts a reveal"
    );
    assert!(
        env.state.hidden_claims.contains_key(&key),
        "ambiguous claim retained for the next tick"
    );
    assert!(
        env.state.member_tokens.contains_key(&key),
        "membership retained under ambiguity"
    );
    assert!(
        env.state.pending_closed.is_empty(),
        "no close queues under ambiguity"
    );
    assert!(
        crate::product_hide::sys::fake::post_modes().is_empty(),
        "ambiguity posts nothing"
    );
    let committed = env
        .store
        .committed()
        .expect("ledger reads")
        .expect("ledger");
    assert!(
        committed.windows.iter().any(|w| w.hwnd == key.hwnd),
        "durable product note retained under ambiguity"
    );
    let mut inputs = env.state.inputs();
    let empty_reads = BTreeMap::new();
    inputs.hidden_reads = Some(&empty_reads);
    let captured = capture_world(&inputs, Some(&[]), &[], &one_area(), 0);
    assert!(
        !captured.inventory_complete,
        "capture holds incomplete while the observation is ambiguous"
    );
    assert!(
        captured.held_members.iter().any(|t| t == "w-ambiguous"),
        "the ambiguous member holds unreadable: {:?}",
        captured.held_members
    );
    assert!(
        captured.closed.iter().all(|c| c.0 != "w-ambiguous"),
        "no close row rides under ambiguity"
    );
    crate::product_hide::sys::fake::unregister_all();
    super::super::super::clear_pending_seams();
}

/// Recycled successor observed, visible, and admissible on the
/// retirement tick: the sampler patches the row to a fresh token and
/// queues the old token's verified close, then the real admission
/// preamble fresh-admits the successor under its own tag with another
/// fresh token - never the old token or the sampler patch - and
/// capture after admission carries the fresh fact beside the closed
/// old token. Successor visibility and tag arrive through the fake
/// and tag seams (no manual member binding), as production reads them.
#[test]
fn bound_unmarked_recycled_observed_visible_admitted_closes_old_token() {
    let (mut env, key, old_token, home_out, home_ws) =
        recycled_rig(110_717, 2717, "proc-717", false, false);
    let stamped = stamp_via_token_map(&mut env, &key, &old_token);
    let mut observed = vec![observed_for(
        &key,
        &stamped,
        rect(0, 0, 800, 600),
        plain_facts(),
    )];
    let mut retained: Vec<super::super::super::RetainedRow> = Vec::new();
    // The successor generation reads visible with its own live tag, so
    // `classify_candidate` admits it and the preamble adopts its tag.
    // The sampler still retires the bound claim first: its nonce is
    // lost and its tag differs from the stored lifetime tag.
    crate::product_hide::sys::fake::with_mut(key.hwnd, |w| w.visible = true);
    super::super::super::inject_pending_tag(key.hwnd, Some("successor-tag-1".to_owned()));

    super::super::super::reconcile::sample_marked_hidden_claims(
        &mut env.state,
        &env.me,
        &env.store,
        &mut observed,
        &mut retained,
    );
    assert_eq!(
        crate::product_hide::sys::fake::snapshot_reads(),
        vec![key.hwnd],
        "the candidate is sampled exactly once through the exact observer"
    );
    let post_sample_token = observed[0].token.clone();
    assert_ne!(
        post_sample_token, old_token,
        "sampler patches the row to a fresh token before admission"
    );
    assert_eq!(
        post_sample_token,
        env.state.tokens.token_for(key.hwnd, &key.creation),
        "TokenMap hands out the sampler token before admission"
    );

    super::super::super::ensure_workspace_assignments(
        &mut env.state,
        &env.me,
        &mut observed,
        &retained,
        &one_area(),
    );
    super::super::super::workspace_close_cleanup(&mut env.state);

    assert!(
        !env.state.hidden_claims.contains_key(&key),
        "recycled HWND retires the old claim"
    );
    assert_eq!(
        env.state.pending_closed.get(&old_token),
        Some(&super::super::super::PendingClosed {
            output: home_out.clone(),
            workspace: home_ws.clone(),
        }),
        "verified close queues with the known live-time home"
    );
    assert!(
        crate::product_hide::sys::fake::post_modes().is_empty(),
        "retirement and admission post no visibility change"
    );
    let admitted_token = observed[0].token.clone();
    assert_ne!(
        admitted_token, old_token,
        "admission never resurrects the closed token"
    );
    assert_ne!(
        admitted_token, post_sample_token,
        "admission reissues fresh, never inheriting the sampler patch"
    );
    assert_eq!(
        env.state.member_tokens.get(&key).cloned(),
        Some(admitted_token.clone()),
        "member token binds the admitted row token"
    );
    assert_eq!(
        admitted_token,
        env.state.tokens.token_for(key.hwnd, &key.creation),
        "TokenMap hands out the admitted token"
    );
    assert_eq!(
        env.state.member_tags.get(&key).map(String::as_str),
        Some("successor-tag-1"),
        "successor binds its own tag through the tag seam"
    );
    let committed = env
        .store
        .committed()
        .expect("ledger reads")
        .expect("ledger");
    assert!(
        committed.windows.iter().all(|w| w.hwnd != key.hwnd),
        "ledger product note removed on retirement"
    );

    let captured = capture_recycled(&env, &observed, &retained, &old_token);
    assert!(
        captured
            .windows
            .iter()
            .any(|f| f.window.0 == admitted_token),
        "fresh admitted fact rides capture beside the closed old token"
    );
    assert!(
        captured.closed.iter().all(|c| c.0 != admitted_token),
        "fresh token never rides closed"
    );
    assert!(
        captured
            .held_members
            .iter()
            .all(|t| t.as_str() != admitted_token.as_str()),
        "fresh token is never held"
    );
    crate::product_hide::sys::fake::unregister_all();
    super::super::super::clear_pending_seams();
}
