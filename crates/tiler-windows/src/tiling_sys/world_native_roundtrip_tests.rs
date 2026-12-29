// Whole-workspace migration roundtrip regressions over the production seam.
//
// A->B and B->A migration with occupied workspaces on both outputs, then a
// select into the occupied hidden workspace, then a close of a
// twice-migrated member. Split from the composition suite (line-count
// bound); no semantic change. Shared rig helpers (env_with,
// dmit_bare, script_live, live_tick, 	wo_output_areas, ...) come
// from the parent module via use super::*;.

use super::*;

#[test]
fn source_refill_migration_arrival_and_views_settle() {
    let mut env = env_with(208_001);
    env.state.ensure_device(DEV2);
    let o1 = env.state.output_token(DEV1);
    let o2 = env.state.output_token(DEV2);
    let (areas, fulls) = two_output_areas();
    let a1 = win_key(208_001, 2211, "proc-121");
    let a2 = win_key(208_002, 2212, "proc-122");
    admit_bare(&mut env, &a1, "w1");
    admit_bare(&mut env, &a2, "w2");
    script_live(&a1, "w1", rect(0, 0, 800, 600), plain_facts());
    script_live(&a2, "w2", rect(0, 610, 800, 400), plain_facts());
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
    let ws_m = owner
        .engine()
        .logical_view(&o1)
        .expect("migrated workspace");
    // Migrate the whole workspace o1 -> o2 through the real command.
    let observed = live_visible_observed();
    let moved = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        Some(WorldCommand::MigrateWorkspace {
            source_output: OutputId(o1.clone()),
            target_output: OutputId(o2.clone()),
            workspace: tiler_core::directional::WorkspaceId(ws_m.clone()),
        }),
    );
    let migration_op = moved
        .reply
        .transfers
        .iter()
        .find(|t| matches!(t.kind, TransferKind::Migration))
        .expect("migration retained")
        .operation_id
        .clone();
    // Tick 1 actuates member arrival; the source refill view cannot prove
    // until every member arrival is proven, so the migration holds.
    let arrivals: Vec<_> = moved
        .members
        .iter()
        .filter(|a| a.operation_id == migration_op)
        .collect();
    assert!(
        !arrivals.is_empty(),
        "member attempts ride: {:?}",
        moved.members
    );
    assert!(
        arrivals.iter().all(|a| a.post.as_ref()
            == Some(&tiler_core::world_report::WorkspaceRef::Logical {
                output: OutputId(o2.clone()),
                workspace: tiler_core::directional::WorkspaceId(ws_m.clone()),
            })),
        "arrival proves: {:?}",
        moved.members
    );
    assert!(
        moved
            .reply
            .transfers
            .iter()
            .any(|t| t.operation_id == migration_op),
        "migration holds for the refill: {:?}",
        moved.reply.transfers
    );
    for token in ["w1", "w2"] {
        assert_eq!(
            env.state.applied_homing.get(token),
            Some(&(o2.clone(), ws_m.clone())),
            "{token} arrival proves"
        );
    }
    // Tick 2 proves the refill view behind the arrived members.
    let observed = live_visible_observed();
    let proved = live_tick(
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
    // Tick 2: members and the target view already prove, so the seam
    // dispatches nothing. The refill echo may already ride this
    // observation (direct delivery settles the parent immediately);
    // otherwise it settles on the next tick below.
    assert!(proved.members.is_empty() && proved.views.is_empty());
    let _ = migration_op;
    // Tick 3 settles: no migration flight survives proven arrival.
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
            .all(|t| !matches!(t.kind, TransferKind::Migration)),
        "migration settles: {:?}",
        settled.reply.transfers
    );
}

#[test]
fn occupied_target_migration_arrival_proves_without_deferred_view() {
    // Live-proportionate migration: three members move onto an occupied
    // target output while the deferred target view still names the old
    // workspace. Member arrival must prove through the core-published
    // actuation frame's screen affinity (never the deferred view, never
    // the setter boolean): the pre-fix seam held here with zero membership
    // writes because the physical proof demanded the not-yet-flipped view.
    // Two occupants ride the target's other workspace with working
    // hide legs so the target-view batch can complete after arrival.
    let mut env = env_with(208_101);
    env.state.ensure_device(DEV2);
    let o1 = env.state.output_token(DEV1);
    let o2 = env.state.output_token(DEV2);
    let (areas, fulls) = two_output_areas();
    let a1 = win_key(208_101, 2211, "proc-121");
    let a2 = win_key(208_102, 2212, "proc-122");
    let a3 = win_key(208_103, 2213, "proc-123");
    let v1 = win_key(208_111, 2231, "proc-131");
    let v2 = win_key(208_112, 2232, "proc-132");
    for (key, token) in [
        (&a1, "w1"),
        (&a2, "w2"),
        (&a3, "w3"),
        (&v1, "v1"),
        (&v2, "v2"),
    ] {
        admit_bare(&mut env, key, token);
    }
    script_live(&a1, "w1", rect(10, 10, 600, 400), plain_facts());
    script_live(&a2, "w2", rect(10, 420, 600, 400), plain_facts());
    script_live(&a3, "w3", rect(620, 10, 600, 400), plain_facts());
    script_live(&v1, "v1", rect(2000, 10, 700, 500), plain_facts());
    script_live(&v2, "v2", rect(2800, 10, 700, 500), plain_facts());
    for key in [&v1, &v2] {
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
    let ws_m = owner
        .engine()
        .logical_view(&o1)
        .expect("migrated workspace");
    // Production route: direction-only command; the staged DEV1 cursor
    // resolves the live source output with its current view, exactly
    // like the chord and CLI dispatches.
    let observed = live_visible_observed();
    let moved = live_tick_cursor(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        Some(WorldCommand::MigrateDirectional {
            direction: tiler_core::directional::Direction::Right,
        }),
        Some((10, 10)),
    );
    let migration_op = moved
        .reply
        .transfers
        .iter()
        .find(|t| matches!(t.kind, TransferKind::Migration))
        .expect("migration retained")
        .operation_id
        .clone();
    // All three members prove arrival in the command tick even though the
    // target view still names the occupants' workspace natively: the
    // core-published frames land on the target output. The migration itself
    // holds only for the deferred source refill.
    let arrivals: Vec<_> = moved
        .members
        .iter()
        .filter(|a| a.operation_id == migration_op)
        .collect();
    assert_eq!(
        arrivals.len(),
        3,
        "member attempts ride: {:?}",
        moved.members
    );
    assert!(
        arrivals.iter().all(|a| a.post.as_ref()
            == Some(&tiler_core::world_report::WorkspaceRef::Logical {
                output: OutputId(o2.clone()),
                workspace: tiler_core::directional::WorkspaceId(ws_m.clone()),
            })),
        "arrival proves: {:?}",
        moved.members
    );
    assert!(
        moved
            .reply
            .transfers
            .iter()
            .any(|t| t.operation_id == migration_op),
        "migration holds only for the refill: {:?}",
        moved.reply.transfers
    );
    for token in ["w1", "w2", "w3"] {
        assert_eq!(
            env.state.applied_homing.get(token),
            Some(&(o2.clone(), ws_m.clone())),
            "{token} arrival proves without the deferred view"
        );
    }
    let live = live_visible_observed();
    for token in ["w1", "w2", "w3"] {
        let frame = live
            .iter()
            .find(|w| w.token == token)
            .expect("mover stays visible")
            .visible;
        assert!(
            frame.x >= 1920,
            "{token} physically lands on the target output: {frame:?}"
        );
    }
    // Tick 2 proves the refill view behind the arrived members.
    let observed = live_visible_observed();
    assert_eq!(
        observed.len(),
        3,
        "occupants hide, movers stay: {observed:?}"
    );
    let proved = live_tick(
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
    // Tick 2: members and the target view already prove, so the seam
    // dispatches nothing. The refill echo may already ride this
    // observation (direct delivery settles the parent immediately);
    // otherwise it settles on the next tick below.
    assert!(proved.members.is_empty() && proved.views.is_empty());
    let _ = migration_op;
    // Tick 3 settles: no migration flight survives proven arrival.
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
            .all(|t| !matches!(t.kind, TransferKind::Migration)),
        "migration settles: {:?}",
        settled.reply.transfers
    );
}

/// Asymmetric migration topology: a large negative-origin source and a
/// small y-offset target. A blind FULL-delta translation of a source-edge
/// member lands past the target's exclusive edge with zero overlap, so
/// only the core-published target slot can place and prove arrival.
fn asymmetric_migration_areas() -> (Vec<super::super::MonitorArea>, Vec<Rect>) {
    let areas = vec![
        super::super::MonitorArea {
            device: DEV1.to_owned(),
            work: rect(-2560, 0, 2560, 1380),
            full: rect(-2560, 0, 2560, 1440),
            dpi: 96,
        },
        super::super::MonitorArea {
            device: DEV2.to_owned(),
            work: rect(0, 100, 640, 320),
            full: rect(0, 100, 640, 360),
            dpi: 96,
        },
    ];
    let fulls = vec![rect(-2560, 0, 2560, 1440), rect(0, 100, 640, 360)];
    (areas, fulls)
}

/// The published migration slot must sit fully inside the target work
/// area: the live defect class stranded translated members beyond it.
fn assert_migration_slot(
    reply: &tiler_core::world_report::WorldReplyV4,
    window: &str,
    work: Rect,
) -> Rect {
    let row = reply
        .windows
        .iter()
        .find(|w| w.lifetime.0 == window)
        .expect("member row");
    assert_eq!(
        row.membership_authority,
        Auth::Controlled,
        "{window} membership desired"
    );
    assert_eq!(
        row.frame_authority,
        Auth::Controlled,
        "{window} core owns the target geometry, never a native remap guess"
    );
    let slot = row
        .effective_frame
        .expect("{window} core publishes the actionable target slot pre-arrival");
    assert!(
        slot.x >= work.x
            && slot.y >= work.y
            && slot.x + slot.w <= work.x + work.w
            && slot.y + slot.h <= work.y + work.h,
        "{window} slot {slot:?} inside work {work:?}"
    );
    slot
}

#[test]
fn asymmetric_migration_members_land_on_published_slots_both_prove() {
    // Producer-shaped migration hazard: two members move from a large
    // negative-origin source onto a small offset target whose other
    // workspace stays occupied (hidden batch after arrival). Pre-fix the
    // edge member's blind FULL-delta translation would land past the
    // target exclusive edge with zero overlap: no affinity, no proof,
    // PossiblyExecuted while the window walks further each retry. With
    // core-owned slots both members place exactly and prove in the
    // command tick.
    let mut env = env_with(208_201);
    env.state.ensure_device(DEV2);
    let o1 = env.state.output_token(DEV1);
    let o2 = env.state.output_token(DEV2);
    let (areas, fulls) = asymmetric_migration_areas();
    let a1 = win_key(208_201, 2241, "proc-141");
    let a2 = win_key(208_202, 2242, "proc-142");
    let v1 = win_key(208_211, 2251, "proc-151");
    let v2 = win_key(208_212, 2252, "proc-152");
    for (key, token) in [(&a1, "w1"), (&a2, "w2"), (&v1, "v1"), (&v2, "v2")] {
        admit_bare(&mut env, key, token);
    }
    script_live(&a1, "w1", rect(-2500, 10, 400, 300), plain_facts());
    script_live(&a2, "w2", rect(-2500, 400, 400, 300), plain_facts());
    script_live(&v1, "v1", rect(10, 110, 200, 100), plain_facts());
    script_live(&v2, "v2", rect(220, 110, 200, 100), plain_facts());
    for key in [&v1, &v2] {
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
    // Sanity: negative-origin source homed both members on o1.
    for token in ["w1", "w2"] {
        let home = env.state.applied_homing.get(token).expect("homed");
        assert_eq!(home.0, o1, "{token} starts on the source output");
    }
    let ws_m = owner
        .engine()
        .logical_view(&o1)
        .expect("migrated workspace");
    let observed = live_visible_observed();
    let moved = live_tick_cursor(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        Some(WorldCommand::MigrateDirectional {
            direction: tiler_core::directional::Direction::Right,
        }),
        Some((10, 10)),
    );
    let migration_op = moved
        .reply
        .transfers
        .iter()
        .find(|t| matches!(t.kind, TransferKind::Migration))
        .expect("migration retained")
        .operation_id
        .clone();
    // Both members carry actionable slots inside the small target work
    // area and prove arrival in the command tick; the migration itself
    // holds only for the deferred source refill.
    let work2 = areas[1].work;
    let mut slots = Vec::new();
    for token in ["w1", "w2"] {
        slots.push(assert_migration_slot(&moved.reply, token, work2));
    }
    let arrivals: Vec<_> = moved
        .members
        .iter()
        .filter(|a| a.operation_id == migration_op)
        .collect();
    assert_eq!(
        arrivals.len(),
        2,
        "member attempts ride: {:?}",
        moved.members
    );
    assert!(
        arrivals.iter().all(|a| a.post.as_ref()
            == Some(&tiler_core::world_report::WorkspaceRef::Logical {
                output: OutputId(o2.clone()),
                workspace: tiler_core::directional::WorkspaceId(ws_m.clone()),
            })),
        "arrival proves: {:?}",
        moved.members
    );
    assert!(
        moved
            .reply
            .transfers
            .iter()
            .any(|t| t.operation_id == migration_op),
        "migration holds only for the refill: {:?}",
        moved.reply.transfers
    );
    for token in ["w1", "w2"] {
        assert_eq!(
            env.state.applied_homing.get(token),
            Some(&(o2.clone(), ws_m.clone())),
            "{token} arrival proves without the deferred view"
        );
    }
    let live = live_visible_observed();
    for (token, slot) in ["w1", "w2"].iter().zip(slots.iter()) {
        let frame = live
            .iter()
            .find(|w| &w.token == token)
            .expect("mover stays visible")
            .visible;
        assert_eq!(frame, *slot, "{token} physically lands on the slot");
    }
    // Tick 2 proves the refill view behind the arrived members.
    let observed = live_visible_observed();
    let proved = live_tick(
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
    // Tick 2: members and the target view already prove, so the seam
    // dispatches nothing. The refill echo may already ride this
    // observation (direct delivery settles the parent immediately);
    // otherwise it settles on the next tick below.
    assert!(proved.members.is_empty() && proved.views.is_empty());
    let _ = migration_op;
    // Tick 3 settles: no migration flight survives proven arrival.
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
            .all(|t| !matches!(t.kind, TransferKind::Migration)),
        "migration settles: {:?}",
        settled.reply.transfers
    );
}
/// Live-leg roundtrip regression (migrate-ws-roundtrip7 findings): two-way
/// migration with occupied workspaces on both outputs, then a select into
/// the occupied hidden workspace, then a close of a twice-migrated member.
/// The one-way occupied-target test above settles in three ticks and never
/// covers either finding, so this test drives the full composition:
///
/// 1. post-roundtrip select into the occupied hidden workspace must reveal
///    it natively (never an accepted model-only advance with the old unit
///    still visible and the hidden member re-tiled in place);
/// 2. closing a twice-migrated member must reflow the survivors with real
///    geometry writes and settle every migration flight (never a
///    held:true/possibly-executed parent with zero writes pinning later
///    ticks).
///
/// Assertions read independent readbacks only (`S_VISIBLE`, observed
/// frames, `S_SET_CALLS` writes, applied receipts): never setter echoes.
#[test]
fn roundtrip_migration_select_occupied_then_close_reflows_and_settles() {
    let mut env = env_with(208_301);
    env.state.ensure_device(DEV2);
    let o1 = env.state.output_token(DEV1);
    let o2 = env.state.output_token(DEV2);
    let (areas, fulls) = two_output_areas();
    let m1 = win_key(208_301, 2311, "proc-231");
    let m2 = win_key(208_302, 2312, "proc-232");
    let m3 = win_key(208_303, 2313, "proc-233");
    let r1 = win_key(208_304, 2314, "proc-234");
    let n1 = win_key(208_311, 2321, "proc-241");
    let n2 = win_key(208_312, 2322, "proc-242");
    for (key, token) in [
        (&m1, "w1"),
        (&m2, "w2"),
        (&m3, "w3"),
        (&r1, "w4"),
        (&n1, "v1"),
        (&n2, "v2"),
    ] {
        admit_bare(&mut env, key, token);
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
    script_live(&m1, "w1", rect(10, 10, 600, 400), plain_facts());
    script_live(&m2, "w2", rect(10, 420, 600, 400), plain_facts());
    script_live(&m3, "w3", rect(620, 10, 600, 400), plain_facts());
    script_live(&r1, "w4", rect(620, 420, 600, 400), plain_facts());
    script_live(&n1, "v1", rect(1930, 10, 700, 500), plain_facts());
    script_live(&n2, "v2", rect(2730, 10, 700, 500), plain_facts());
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
    let ws_m = owner
        .engine()
        .logical_view(&o1)
        .expect("migrated workspace");
    let index_of = |owner: &WorldOwner, out: &str, id: &str| {
        owner
            .engine()
            .logical_ring(out)
            .iter()
            .position(|w| w == id)
            .expect("in ring") as u8
            + 1
    };
    fn settle_until_clean(
        env: &mut super::Env,
        owner: &mut super::WorldOwner,
        areas: &[super::super::super::MonitorArea],
        fulls: &[Rect],
        label: &str,
    ) {
        for _ in 0..8 {
            let observed = live_visible_observed();
            let tick = live_tick(
                env,
                owner,
                &observed,
                &[],
                areas,
                fulls,
                moving_prims(),
                0,
                None,
            );
            let clean = tick
                .reply
                .transfers
                .iter()
                .all(|t| !matches!(t.kind, TransferKind::Migration))
                && tick.members.is_empty()
                && tick.views.is_empty();
            if clean {
                return;
            }
        }
        let observed = live_visible_observed();
        let tick = live_tick(
            env,
            owner,
            &observed,
            &[],
            areas,
            fulls,
            moving_prims(),
            0,
            None,
        );
        assert!(
            tick.reply
                .transfers
                .iter()
                .all(|t| !matches!(t.kind, TransferKind::Migration)),
            "{label}: migration flight survives: {:?} members {:?} views {:?}",
            tick.reply.transfers,
            tick.members,
            tick.views
        );
        assert!(
            tick.members.is_empty() && tick.views.is_empty(),
            "{label}: held attempts survive: {:?} {:?}",
            tick.members,
            tick.views
        );
    }
    // Stay-send r1 to trailing: the occupied hidden second workspace on o1.
    let observed = live_visible_observed();
    let stay = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        r1.hwnd,
        Some(WorldCommand::SendNumbered {
            window: tiler_core::directional::WindowSubject::Window(WindowId("w4".to_owned())),
            source: tiler_core::world_report::SendSource::Explicit(OutputId(o1.clone())),
            index: 0,
            follow: false,
        }),
    );
    let stay_op = window_op(&stay.reply, "w4");
    assert!(
        applied_of_members(&stay.members, &stay.views, &stay_op),
        "stay applies: {:?} {:?}",
        stay.members,
        stay.views
    );
    assert!(
        !S_VISIBLE.with(|m| m.borrow().contains(&r1.hwnd)),
        "r1 hidden by stay"
    );
    let ws_r = env
        .state
        .applied_homing
        .get("w4")
        .expect("stay homing proves")
        .1
        .clone();
    assert_ne!(ws_r, ws_m, "stay leaves the source view");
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
        "stay settles: {:?}",
        settled.reply.transfers
    );
    // A->B with the source-side occupied workspace retained hidden.
    // The staged DEV1 cursor resolves the source with its current view.
    let observed = live_visible_observed();
    live_tick_cursor(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        Some(WorldCommand::MigrateDirectional {
            direction: tiler_core::directional::Direction::Right,
        }),
        Some((10, 10)),
    );
    settle_until_clean(&mut env, &mut owner, &areas, &fulls, "A->B");
    for token in ["w1", "w2", "w3"] {
        assert_eq!(
            env.state.applied_homing.get(token),
            Some(&(o2.clone(), ws_m.clone())),
            "{token} arrives on o2"
        );
    }
    assert_eq!(
        owner.engine().logical_view(&o2).as_deref(),
        Some(ws_m.as_str()),
        "o2 shows the migrated unit"
    );
    let refill_a = owner.engine().logical_view(&o1).expect("source refill");
    assert_ne!(refill_a, ws_m, "source refills away from the unit");
    assert_ne!(refill_a, ws_r, "source refill is the fresh empty, not r1's");
    assert!(
        S_VISIBLE.with(|m| m.borrow().contains(&m1.hwnd)),
        "m-unit visible on o2 after A->B"
    );
    assert!(
        !S_VISIBLE.with(|m| m.borrow().contains(&r1.hwnd)),
        "r1 stays hidden through A->B"
    );
    // B->A back onto the occupied source output. The staged DEV2
    // cursor resolves the source with its current view.
    let observed = live_visible_observed();
    live_tick_cursor(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        Some(WorldCommand::MigrateDirectional {
            direction: tiler_core::directional::Direction::Left,
        }),
        Some((2000, 10)),
    );
    settle_until_clean(&mut env, &mut owner, &areas, &fulls, "B->A");
    for token in ["w1", "w2", "w3"] {
        assert_eq!(
            env.state.applied_homing.get(token),
            Some(&(o1.clone(), ws_m.clone())),
            "{token} arrives back on o1"
        );
    }
    assert_eq!(
        owner.engine().logical_view(&o1).as_deref(),
        Some(ws_m.as_str()),
        "o1 shows the migrated unit again"
    );
    assert!(
        !S_VISIBLE.with(|m| m.borrow().contains(&r1.hwnd)),
        "r1 still hidden after B->A"
    );
    // Post-roundtrip select into the occupied hidden workspace: the native
    // flip must follow the accepted model advance (finding 1).
    let r_index = index_of(&owner, &o1, &ws_r);
    let observed = live_visible_observed();
    let select = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        m1.hwnd,
        Some(WorldCommand::SelectNumbered {
            output: Some(OutputId(o1.clone())),
            index: r_index,
        }),
    );
    assert_eq!(
        owner.engine().logical_view(&o1).as_deref(),
        Some(ws_r.as_str()),
        "model advances to the occupied workspace"
    );
    assert!(
        select
            .reply
            .transfers
            .iter()
            .all(|t| !matches!(t.kind, TransferKind::Migration)),
        "select carries no migration flight: {:?}",
        select.reply.transfers
    );
    assert!(
        S_VISIBLE.with(|m| m.borrow().contains(&r1.hwnd)),
        "select reveals r1 natively: members {:?} views {:?}",
        select.members,
        select.views
    );
    for (key, token) in [(&m1, "w1"), (&m2, "w2"), (&m3, "w3")] {
        assert!(
            !S_VISIBLE.with(|m| m.borrow().contains(&key.hwnd)),
            "select hides {token} natively"
        );
    }
    // Select back: the unit returns whole.
    let m_index = index_of(&owner, &o1, &ws_m);
    let observed = live_visible_observed();
    live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        r1.hwnd,
        Some(WorldCommand::SelectNumbered {
            output: Some(OutputId(o1.clone())),
            index: m_index,
        }),
    );
    settle_until_clean(&mut env, &mut owner, &areas, &fulls, "select-back");
    assert_eq!(
        owner.engine().logical_view(&o1).as_deref(),
        Some(ws_m.as_str()),
        "model back on the unit"
    );
    for key in [&m1, &m2, &m3] {
        assert!(
            S_VISIBLE.with(|m| m.borrow().contains(&key.hwnd)),
            "unit visible after select-back"
        );
    }
    assert!(
        !S_VISIBLE.with(|m| m.borrow().contains(&r1.hwnd)),
        "r1 hidden after select-back"
    );
    // Close a twice-migrated member: the survivors must reflow with real
    // geometry writes and every flight must settle (finding 2).
    let pre: std::collections::HashMap<u64, Rect> = live_visible_observed()
        .into_iter()
        .map(|w| (w.hwnd, w.visible))
        .collect();
    let pre_m1 = pre.get(&m1.hwnd).copied().expect("m1 visible pre-close");
    let pre_m2 = pre.get(&m2.hwnd).copied().expect("m2 visible pre-close");
    S_OBSERVE.with(|m| m.borrow_mut().remove(&m3.hwnd));
    S_VISIBLE.with(|m| m.borrow_mut().remove(&m3.hwnd));
    S_TAG.with(|m| m.borrow_mut().remove(&m3.hwnd));
    S_IDENT.with(|m| m.borrow_mut().remove(&m3.hwnd));
    S_PID.with(|m| m.borrow_mut().remove(&m3.hwnd));
    // Verified-retirement mirror (production drops the dead member tables
    // before dispatch; a queued close with live tables never rides): the
    // HWND is gone, so the member rows retire and the close lane carries.
    if let Some(token) = env.state.member_tokens.remove(&m3) {
        env.state.member_rects.remove(&token);
        env.state.float_rects.remove(&token);
    }
    env.state.member_identity.remove(&m3);
    env.state.member_tags.remove(&m3);
    env.state.pending_closed.insert(
        "w3".to_owned(),
        super::super::super::retained::PendingClosed {
            output: DEV1.to_owned(),
            workspace: ws_m.clone(),
        },
    );
    let calls_before = set_calls();
    let observed = live_visible_observed();
    assert_eq!(observed.len(), 2, "only the survivors read visible");
    // The forget plus reflow may pipeline across ticks (close report,
    // then re-tile); the live stall held zero writes across sixteen.
    // Bound the wait tightly so a genuine stall still fails.
    let mut reflowed = false;
    let mut last_members = Vec::new();
    let mut last_views = Vec::new();
    for _ in 0..5 {
        let observed = live_visible_observed();
        let tick = live_tick(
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
        last_members = tick.members;
        last_views = tick.views;
        let forgotten = !env.state.applied_homing.contains_key("w3");
        let post: std::collections::HashMap<u64, Rect> = live_visible_observed()
            .into_iter()
            .map(|w| (w.hwnd, w.visible))
            .collect();
        if forgotten && post.get(&m1.hwnd) != Some(&pre_m1) && post.get(&m2.hwnd) != Some(&pre_m2) {
            reflowed = true;
            break;
        }
    }
    assert!(
        !env.state.applied_homing.contains_key("w3"),
        "closed member forgotten: {:?}",
        env.state.applied_homing.get("w3")
    );
    let post: std::collections::HashMap<u64, Rect> = live_visible_observed()
        .into_iter()
        .map(|w| (w.hwnd, w.visible))
        .collect();
    assert!(
        reflowed,
        "survivors reflow after close (no zero-write stall): pre_m1 {pre_m1:?} post {:?} members {last_members:?} views {last_views:?}",
        post.get(&m1.hwnd)
    );
    assert_ne!(
        post.get(&m1.hwnd),
        Some(&pre_m1),
        "m1 reflows after close (no zero-write stall): {:?} {:?}",
        last_members,
        last_views
    );
    assert_ne!(
        post.get(&m2.hwnd),
        Some(&pre_m2),
        "m2 reflows after close (no zero-write stall): {:?} {:?}",
        last_members,
        last_views
    );
    assert!(
        S_SET_CALLS.with(|m| m
            .borrow()
            .iter()
            .any(|(hwnd, _)| *hwnd == m1.hwnd || *hwnd == m2.hwnd)),
        "geometry writes name the survivors: calls {}",
        set_calls() - calls_before
    );
    settle_until_clean(&mut env, &mut owner, &areas, &fulls, "close");
    assert!(
        !S_VISIBLE.with(|m| m.borrow().contains(&m3.hwnd)),
        "closed member stays gone"
    );
}

/// Sessionless floating-source migration on asymmetric outputs: the
/// non-float member's source rect FULL-delta translates off the small
/// destination, so only the core-owned constrained placement can land and
/// prove arrival. The seam must write the published slot as part of the
/// membership move (never a native origin-delta guess), while the float
/// member preserves its frame with no placement and still reports its
/// membership attempt.
#[test]
fn floating_source_migration_writes_core_slot_and_preserves_float() {
    let mut env = env_with(208_501);
    env.state.ensure_device(DEV2);
    let o1 = env.state.output_token(DEV1);
    let o2 = env.state.output_token(DEV2);
    let (areas, fulls) = asymmetric_migration_areas();
    let a1 = win_key(208_501, 2261, "proc-161");
    let f1 = win_key(208_502, 2262, "proc-162");
    admit_bare(&mut env, &a1, "w1");
    admit_bare(&mut env, &f1, "wf");
    env.state.seed_float(f1.clone());
    // Production ticks re-read the durable slot; script the same intent on
    // the marker-only fixture handle so the refresh keeps the float lane.
    crate::product_hide::sys::fake::register_marks(f1.hwnd);
    crate::product_hide::sys::fake::store_float_mark(f1.hwnd, 1);
    let float_rect = rect(-2000, 100, 300, 200);
    script_live(&a1, "w1", rect(-300, 1000, 400, 300), plain_facts());
    script_live(&f1, "wf", float_rect, plain_facts());
    // v4 carries no explicit float intent: fixed-size hints are the fact
    // the core can prove as an automatic float origin.
    env.state.hint_logged.insert(
        "wf".to_owned(),
        tiler_core::size_hints::WindowSizeHints {
            min_w: Some(300),
            min_h: Some(200),
            max_w: Some(300),
            max_h: Some(200),
        },
    );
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
    let ws = owner.engine().logical_view(&o1).expect("source view");
    // Toggle the source workspace to floating: the layout session releases,
    // so the later migration carries by sessionless core membership.
    // Intentional native floating mode must not jump to centered geometry:
    // every member keeps its truthful capture with no frame writes.
    let mode_writes_before = S_SET_CALLS.with(|m| m.borrow().len());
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
        Some(WorldCommand::SetWorkspaceTiling {
            output: OutputId(o1.clone()),
            workspace: tiler_core::directional::WorkspaceId(ws.clone()),
            tiled: false,
        }),
    );
    assert_eq!(
        S_SET_CALLS.with(|m| m.borrow().len()),
        mode_writes_before,
        "workspace floating-mode release writes no frames"
    );
    assert_eq!(
        live_visible_observed()
            .iter()
            .find(|w| w.token == "wf")
            .expect("float member stays visible")
            .visible,
        float_rect,
        "intentional float keeps its truthful frame through the mode toggle"
    );
    // The bootstrap tick tiles w1 into the roomy source slot; reposition
    // it like an external app move so the migrate tick places from a
    // source-edge rect whose blind FULL-delta translation lands off the
    // small destination.
    script_live(&a1, "w1", rect(-300, 1000, 400, 300), plain_facts());
    // Migrate the floating workspace onto the small offset target.
    let observed = live_visible_observed();
    let writes_before = S_SET_CALLS.with(|m| m.borrow().len());
    let moved = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        Some(WorldCommand::MigrateWorkspace {
            source_output: OutputId(o1.clone()),
            target_output: OutputId(o2.clone()),
            workspace: tiler_core::directional::WorkspaceId(ws.clone()),
        }),
    );
    let migration_op = moved
        .reply
        .transfers
        .iter()
        .find(|t| matches!(t.kind, TransferKind::Migration))
        .expect("migration retained")
        .operation_id
        .clone();
    // The sessionless member carries a core-owned placement constrained
    // into the destination work area (the blind FULL-delta translation
    // lands off-screen); the float member carries none.
    let work2 = areas[1].work;
    let row_w1 = moved
        .reply
        .windows
        .iter()
        .find(|w| w.lifetime.0 == "w1")
        .expect("sessionless member row");
    assert_eq!(
        row_w1.membership_authority,
        Auth::Controlled,
        "w1 membership desired"
    );
    assert_eq!(
        row_w1.frame_authority,
        Auth::Untouched,
        "w1 placement rides the membership move, never a sweep write"
    );
    let slot = row_w1
        .effective_frame
        .expect("core publishes the sessionless placement pre-arrival");
    assert_eq!((slot.w, slot.h), (400, 300), "size preserved: {slot:?}");
    assert_eq!(
        slot,
        Rect {
            x: 240,
            y: 120,
            w: 400,
            h: 300,
        },
        "FULL-delta translation constrained into the destination work area"
    );
    assert!(
        slot.x >= work2.x
            && slot.y >= work2.y
            && slot.x + slot.w <= work2.x + work2.w
            && slot.y + slot.h <= work2.y + work2.h,
        "slot {slot:?} constrained into work {work2:?}"
    );
    let row_wf = moved
        .reply
        .windows
        .iter()
        .find(|w| w.lifetime.0 == "wf")
        .expect("float member row");
    assert!(
        row_wf.effective_frame.is_none(),
        "float member carries no placement: {row_wf:?}"
    );
    // The seam writes the published slot for w1 exactly once and never
    // touches the float's frame.
    let calls = S_SET_CALLS.with(|m| m.borrow().clone());
    let fresh: Vec<(u64, Rect)> = calls.into_iter().skip(writes_before).collect();
    let w1_calls: Vec<Rect> = fresh
        .iter()
        .filter(|(hwnd, _)| *hwnd == a1.hwnd)
        .map(|(_, frame)| *frame)
        .collect();
    assert_eq!(
        w1_calls,
        vec![Rect {
            x: slot.x - 8,
            y: slot.y - 8,
            w: slot.w + 16,
            h: slot.h + 16,
        }],
        "one placement write at the published slot, never a remap guess"
    );
    assert!(
        fresh.iter().all(|(hwnd, _)| *hwnd != f1.hwnd),
        "float takes no frame writes: {fresh:?}"
    );
    let live = live_visible_observed();
    assert_eq!(
        live.iter()
            .find(|w| w.token == "w1")
            .expect("mover stays visible")
            .visible,
        slot,
        "w1 physically lands on the published slot"
    );
    assert_eq!(
        live.iter()
            .find(|w| w.token == "wf")
            .expect("float stays visible")
            .visible,
        float_rect,
        "float rectangle preserved across the migration"
    );
    // w1 reports its arrival attempt through the exact slot plus
    // affinity; wf proves by preservation alone (no dispatch, no write).
    // The migration holds only for the deferred source refill.
    let arrivals: Vec<_> = moved
        .members
        .iter()
        .filter(|a| a.operation_id == migration_op)
        .collect();
    assert_eq!(
        arrivals.len(),
        1,
        "only the placed member dispatches: {:?}",
        moved.members
    );
    assert_eq!(
        arrivals[0].post.as_ref(),
        Some(&tiler_core::world_report::WorkspaceRef::Logical {
            output: OutputId(o2.clone()),
            workspace: tiler_core::directional::WorkspaceId(ws.clone()),
        }),
        "arrival proves: {:?}",
        moved.members
    );
    assert!(
        moved
            .reply
            .transfers
            .iter()
            .any(|t| t.operation_id == migration_op),
        "migration holds only for the refill: {:?}",
        moved.reply.transfers
    );
    assert_eq!(
        env.state.applied_homing.get("w1"),
        Some(&(o2.clone(), ws.clone())),
        "w1 arrival proves on the published slot"
    );
}
/// D1 stages m1 as the full-left column with m2/m3 stacked in the right
/// column, the live helper foregrounds m3, then closes focused m3. The
/// sibling absorbs the right column while the left column keeps its slot,
/// so only m2 grows: the live harness's both-survivors-strictly-greater
/// predicate is unsatisfiable for this (correct) absorption and must never
/// be read as a reflow stall. Survivor focus rides the close tick exactly
/// like the native auto-activate plus helper wake toggles, so the scope
/// stays controlled throughout.
#[test]
fn native_arrangement_close_focused_bottom_right_absorbs_right_column() {
    let mut env = env_with(208_401);
    env.state.ensure_device(DEV2);
    let o1 = env.state.output_token(DEV1);
    let (areas, fulls) = two_output_areas();
    let m1 = win_key(208_401, 2411, "proc-241");
    let m2 = win_key(208_402, 2412, "proc-242");
    let m3 = win_key(208_403, 2413, "proc-243");
    for (key, token) in [(&m1, "w1"), (&m2, "w2"), (&m3, "w3")] {
        admit_bare(&mut env, key, token);
    }
    // Native-shape seed: m1 left column, m2/m3 stacked right column.
    script_live(&m1, "w1", rect(0, 0, 950, 1040), plain_facts());
    script_live(&m2, "w2", rect(960, 0, 960, 510), plain_facts());
    script_live(&m3, "w3", rect(960, 530, 960, 510), plain_facts());
    let mut owner = WorldOwner::bootstrap_ids(ADAPTER, GENERATION).expect("owner");
    for _ in 0..3 {
        let observed = live_visible_observed();
        live_tick(
            &mut env,
            &mut owner,
            &observed,
            &[],
            &areas,
            &fulls,
            moving_prims(),
            m1.hwnd,
            None,
        );
    }
    let ws_m = owner.engine().logical_view(&o1).expect("single workspace");
    // Native topology class (not token labels): one full-height singleton
    // column plus a two-stacked column. Admission transients may rotate
    // which token lands where versus the live staging, so discover roles
    // geometrically: the singleton keeps its slot, the stacked sibling of
    // the focused bottom victim absorbs. (The live leg stages m1 left with
    // m2/m3 right; the seam settles the same shape with rotated labels.)
    let frame_of = |hwnd: u64| {
        live_visible_observed()
            .into_iter()
            .find(|w| w.hwnd == hwnd)
            .expect("member visible")
            .visible
    };
    let f1 = frame_of(m1.hwnd);
    let f2 = frame_of(m2.hwnd);
    let f3 = frame_of(m3.hwnd);
    let by_x: std::collections::BTreeMap<i32, Vec<(u64, Rect)>> = {
        let mut map: std::collections::BTreeMap<i32, Vec<(u64, Rect)>> =
            std::collections::BTreeMap::new();
        for (hwnd, fr) in [(m1.hwnd, f1), (m2.hwnd, f2), (m3.hwnd, f3)] {
            map.entry(fr.x).or_default().push((hwnd, fr));
        }
        map
    };
    assert_eq!(
        by_x.len(),
        2,
        "two columns (singleton plus stacked): {by_x:?}"
    );
    let mut cols: Vec<Vec<(u64, Rect)>> = by_x.into_values().collect();
    for col in &mut cols {
        col.sort_by_key(|(_, fr)| fr.y);
    }
    let (singleton, stacked) = if cols[0].len() == 1 {
        (&cols[0], &cols[1])
    } else {
        (&cols[1], &cols[0])
    };
    assert_eq!(singleton.len(), 1, "one singleton column");
    assert_eq!(stacked.len(), 2, "one two-stacked column");
    let (singleton_hwnd, singleton_pre) = singleton[0];
    let (top_hwnd, _) = stacked[0];
    let (victim_hwnd, victim_pre) = stacked[1];
    let area = |r: Rect| (r.w as i64) * (r.h as i64);
    assert!(
        area(singleton_pre) > area(victim_pre),
        "singleton column larger than each stacked cell"
    );
    // Foreground the bottom stacked victim like the live helper, so the
    // close lands on the focused window; the close ticks below recover
    // focus onto the stacked survivor like the native auto-activate.
    let observed = live_visible_observed();
    live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        victim_hwnd,
        None,
    );
    // Verified-retirement mirror (production drops the dead member tables
    // before dispatch; a queued close with live tables never rides).
    let victim_key = env
        .state
        .member_tokens
        .keys()
        .find(|k| k.hwnd == victim_hwnd)
        .cloned()
        .expect("victim member key");
    let victim_token = env
        .state
        .member_tokens
        .get(&victim_key)
        .cloned()
        .expect("victim token");
    S_OBSERVE.with(|m| m.borrow_mut().remove(&victim_hwnd));
    S_VISIBLE.with(|m| m.borrow_mut().remove(&victim_hwnd));
    S_TAG.with(|m| m.borrow_mut().remove(&victim_hwnd));
    S_IDENT.with(|m| m.borrow_mut().remove(&victim_hwnd));
    S_PID.with(|m| m.borrow_mut().remove(&victim_hwnd));
    if let Some(token) = env.state.member_tokens.remove(&victim_key) {
        env.state.member_rects.remove(&token);
        env.state.float_rects.remove(&token);
    }
    env.state.member_identity.remove(&victim_key);
    env.state.member_tags.remove(&victim_key);
    env.state.pending_closed.insert(
        victim_token.clone(),
        super::super::super::retained::PendingClosed {
            output: DEV1.to_owned(),
            workspace: ws_m.clone(),
        },
    );
    let observed = live_visible_observed();
    assert_eq!(observed.len(), 2, "only the survivors read visible");
    let sibling_pre = frame_of(top_hwnd);
    let _ = victim_pre;
    let mut reflowed = false;
    for _ in 0..5 {
        let observed = live_visible_observed();
        let tick = live_tick(
            &mut env,
            &mut owner,
            &observed,
            &[],
            &areas,
            &fulls,
            moving_prims(),
            top_hwnd,
            None,
        );
        assert!(
            tick.reply
                .transfers
                .iter()
                .all(|t| !matches!(t.kind, TransferKind::Migration)),
            "close carries no migration flight: {:?}",
            tick.reply.transfers
        );
        let forgotten = !env.state.applied_homing.contains_key(&victim_token);
        let post_singleton = frame_of(singleton_hwnd);
        let post_sibling = frame_of(top_hwnd);
        if forgotten && post_singleton == singleton_pre && area(post_sibling) > area(sibling_pre) {
            reflowed = true;
            break;
        }
    }
    assert!(
        !env.state.applied_homing.contains_key(&victim_token),
        "closed member forgotten"
    );
    let post_singleton = frame_of(singleton_hwnd);
    let post_sibling = frame_of(top_hwnd);
    assert!(
        reflowed,
        "sibling absorbs the stacked column while the singleton column keeps its slot (no both-grow stall): singleton {singleton_pre:?} -> {post_singleton:?} sibling {sibling_pre:?} -> {post_sibling:?}"
    );
    assert_eq!(
        post_singleton, singleton_pre,
        "singleton column keeps its slot after the stacked-leaf close"
    );
    assert!(
        area(post_sibling) > area(sibling_pre),
        "stacked sibling grows after the stacked-leaf close"
    );
    assert!(
        !S_VISIBLE.with(|m| m.borrow().contains(&victim_hwnd)),
        "closed member stays gone"
    );
}

/// Standalone selection into a nonempty floating workspace through the
/// production seam: the arriving member is revealed through the per-window
/// visibility lane, v4 app-owned logical views report no native view
/// attempts, and the core settles the retained flight on the next echo with
/// the logical view preserved.
#[test]
fn floating_select_actuates_hide_reveal_and_settles() {
    let mut env = env_with(208_601);
    env.state.ensure_device(DEV2);
    let o1 = env.state.output_token(DEV1);
    let o2 = env.state.output_token(DEV2);
    let (areas, fulls) = two_output_areas();
    let a1 = win_key(208_601, 2511, "proc-251");
    admit_bare(&mut env, &a1, "w1");
    script_live(&a1, "w1", rect(0, 0, 800, 600), plain_facts());
    S_ADMIT.with(|m| {
        m.borrow_mut()
            .insert(a1.hwnd, Ok(script_claim(a1.hwnd, &identity_of(&a1))))
    });
    S_HIDE.with(|m| {
        m.borrow_mut()
            .insert(a1.hwnd, Ok(valid_claim(a1.hwnd, &identity_of(&a1))))
    });
    S_REVEAL.with(|m| m.borrow_mut().insert(a1.hwnd, Ok(Revealed::Shown)));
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
    let head = owner.engine().logical_view(&o1).expect("head view");
    let other = second_workspace(&owner, &o1, &head);
    // Float the occupied head: w1 stays homed there with no frame writes.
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
        Some(WorldCommand::SetWorkspaceTiling {
            output: OutputId(o1.clone()),
            workspace: tiler_core::directional::WorkspaceId(head.clone()),
            tiled: false,
        }),
    );
    // Select away to the tiled trailing: w1 hides and the flight settles
    // on the next echo.
    let observed = live_visible_observed();
    let away = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        Some(WorldCommand::SelectWorkspace {
            output: OutputId(o1.clone()),
            workspace: tiler_core::directional::WorkspaceId(other.clone()),
        }),
    );
    assert!(
        away.reply
            .transfers
            .iter()
            .any(|t| matches!(t.kind, TransferKind::View)),
        "away selection retains its flight: {:?}",
        away.reply.transfers
    );
    assert!(
        live_visible_observed().iter().all(|w| w.token != "w1"),
        "away switch hides w1"
    );
    let observed = live_visible_observed();
    let calmed = live_tick(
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
        calmed.reply.transfers.is_empty(),
        "away flight settles on echo: {:?}",
        calmed.reply.transfers
    );
    // Select back into the nonempty floating head: the switch reveals w1
    // and reports its raw attempt under the retained operation.
    let observed = live_visible_observed();
    let back = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        Some(WorldCommand::SelectWorkspace {
            output: OutputId(o1.clone()),
            workspace: tiler_core::directional::WorkspaceId(head.clone()),
        }),
    );
    let flight = back
        .reply
        .transfers
        .iter()
        .find(|t| matches!(t.kind, TransferKind::View))
        .expect("back selection retains its flight")
        .operation_id
        .clone();
    // The floating target publishes Untouched on the commit reply itself,
    // never tiled-scope frame authority.
    let back_scope = back
        .reply
        .scopes
        .iter()
        .find(|status| {
            status.scope
                == tiler_core::world_report::AuthorityScope::Workspace {
                    output: OutputId(o1.clone()),
                    workspace: tiler_core::directional::WorkspaceId(head.clone()),
                }
        })
        .expect("floating scope row");
    assert_eq!(back_scope.authority, Auth::Untouched);
    // v4 app-owned logical views settle from the frozen selection binding
    // and visibility/focus facts; a native-free switch reports no raw
    // `ViewAttempt` (the lane is unsupported evidence without host-owned
    // domains).
    assert!(
        back.views.is_empty(),
        "app-owned logical views report no native view attempts: {:?}",
        back.views
    );
    // The member is revealed by the per-window visibility lane, not a
    // combined switch: w1 is really visible again in the live fixture.
    assert!(
        live_visible_observed().iter().any(|w| w.token == "w1"),
        "back selection reveals w1 through the visibility lane"
    );
    assert_eq!(
        env.state.applied_views.get(&o1).map(String::as_str),
        Some(head.as_str())
    );
    // The next echo settles the flight with the logical view preserved;
    // the peer output never moves.
    let peer = owner.engine().logical_view(&o2).expect("peer view");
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
        "floating flight settles on echo: {:?}",
        settled.reply.transfers
    );
    // The frozen selection binding owns the view and reports its terminal
    // accounting once the visibility lane's reveal evidence is correlated:
    // a focusless switch with no failed members and no fallback hides.
    let event = settled
        .reply
        .switch_settled
        .iter()
        .find(|event| event.operation_id == flight)
        .expect("floating view selection emits its correlated switch event");
    assert_eq!(event.output, OutputId(o1.clone()));
    assert_eq!(
        event.outcome,
        tiler_core::world_report::SwitchOutcome::Complete,
        "full reveal: {event:?}"
    );
    assert!(event.failed.is_empty(), "no failed targets: {event:?}");
    assert_eq!(
        event.focus,
        tiler_core::world_report::SwitchFocus::Unproven,
        "focusless floating selection: {event:?}"
    );
    assert!(!event.fallback, "no fallback hides ran: {event:?}");
    assert_eq!(
        owner.engine().logical_view(&o1).as_deref(),
        Some(head.as_str())
    );
    assert_eq!(
        owner.engine().logical_view(&o2).as_deref(),
        Some(peer.as_str())
    );
}

/// Authority regression through the real command path: an occupied ->
/// empty -> occupied select roundtrip mints the core's own remembered-focus
/// arrival effect on return, and only a fresh `accepted` delivery of that
/// exact select command arms the desktop exception for it. Duplicate
/// redelivery, redundant selects, directional focus, and observations never
/// arm. The return leg then actuates past a scripted exact desktop through
/// the production grant.
#[test]
fn selection_return_core_effect_binds_exact_grant() {
    let mut env = env_with(209_201);
    let o1 = env.state.output_token(DEV1);
    let areas = vec![super::super::super::MonitorArea {
        device: DEV1.to_owned(),
        work: rect(0, 0, 1920, 1040),
        full: rect(0, 0, 1920, 1080),
        dpi: 96,
    }];
    let fulls = vec![rect(0, 0, 1920, 1080)];
    let w6 = win_key(209_201, 2611, "proc-611");
    let w7 = win_key(209_202, 2612, "proc-612");
    for (key, token, vis) in [
        (&w6, "w6", rect(0, 0, 800, 600)),
        (&w7, "w7", rect(810, 0, 800, 600)),
    ] {
        admit_bare(&mut env, key, token);
        script_live(key, token, vis, plain_facts());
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
    let mut owner = WorldOwner::bootstrap_ids(ADAPTER, GENERATION).expect("owner");
    // Tick 1: ws1 occupied with w6 focused, so the core remembers it.
    let observed = live_visible_observed();
    let tick1 = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        w6.hwnd,
        None,
    );
    assert!(
        tick1.reply.windows.iter().any(|w| w.lifetime.0 == "w6"),
        "tick1 stages w6: {:?}",
        tick1.reply.windows
    );
    let ws1 = owner.engine().logical_view(&o1).expect("head view");
    let ws2 = second_workspace(&owner, &o1, &ws1);
    // Away to the empty workspace: no arrival focus is minted.
    let observed = live_visible_observed();
    let away = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        Some(WorldCommand::SelectWorkspace {
            output: OutputId(o1.clone()),
            workspace: tiler_core::directional::WorkspaceId(ws2.clone()),
        }),
    );
    assert_eq!(away.delivery, "accepted");
    assert!(
        away.reply.focus_request.is_none(),
        "empty arrival mints no focus request"
    );
    assert!(
        away.reply
            .transfers
            .iter()
            .any(|t| t.target_workspace == ws2),
        "away selection retains its flight: {:?}",
        away.reply.transfers
    );
    // Back to the occupied workspace through the real command path with a
    // production-like wall-clock stamp (see run_world_command): dispatch,
    // deliver, diff-apply, receipt, and acknowledgement, mirroring the
    // live_tick stages while retaining the outcome and report so duplicate
    // redelivery is provable below.
    let observed = live_visible_observed();
    super::super::super::world_tick::snapshot_frames(&mut env.state, &observed);
    // The hidden-workspace claims retain their last visible frames in
    // production; the scripted hide lane does not rewrite that snapshot,
    // so seed the same retained rects the capture would read.
    env.state
        .member_rects
        .insert("w6".to_owned(), rect(0, 0, 800, 600));
    env.state
        .member_rects
        .insert("w7".to_owned(), rect(810, 0, 800, 600));
    owner.invalidate();
    let back_command = WorldCommand::SelectWorkspace {
        output: OutputId(o1.clone()),
        workspace: tiler_core::directional::WorkspaceId(ws1.clone()),
    };
    const BACK_MS: u64 = 5_000_000;
    // Fresh lightweight live reads for the two project-suppressed members:
    // hidden by the project (`SW_HIDE`), uncloaked, unowned, ordinary. The
    // hidden target's own read is what makes its fact eligible for the
    // core's remembered-focus arrival.
    let reads = std::collections::BTreeMap::from([
        (
            w6.clone(),
            super::super::super::world_capture::HiddenClaimRead {
                visible: false,
                cloaked: false,
                owned: false,
                tool_window: false,
                topmost: false,
                dialog: false,
            },
        ),
        (
            w7.clone(),
            super::super::super::world_capture::HiddenClaimRead {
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
    let back_report = owner
        .try_dispatch_command(
            &inputs,
            Some(&observed),
            &[],
            &areas,
            0,
            BACK_MS,
            back_command.clone(),
            None,
        )
        .expect("back dispatch");
    let back_seq = back_report.command_seq.expect("command sequence");
    let (back_delivery, back_reply) = match owner.deliver_production(&back_report) {
        WorldOutcome::Accepted(reply) => ("accepted", reply),
        WorldOutcome::Duplicate(reply) => ("duplicate", reply),
        WorldOutcome::CommandConsumed(reply) => ("command-consumed", reply),
        WorldOutcome::Rejected { kind, message } => panic!("back rejected {kind}: {message}"),
    };
    assert_eq!(back_delivery, "accepted");
    // The owner derives the narrow desktop-exception authority from the
    // sequencer's actual latest accepted command: this exact explicit
    // selection with the core's frozen after-shown scope arms it.
    let back_authority = owner.selection_focus_authority(&back_reply);
    assert!(
        back_authority,
        "accepted explicit selection must arm the desktop exception"
    );
    let mut inputs = env.state.inputs();
    inputs.hidden_reads = Some(&reads);
    let captured = capture_world(&inputs, Some(&observed), &[], &areas, 0);
    let fresh = FreshHost::from_sources(&inputs, &observed, &[], &captured);
    let (homing, rings, views) = owner.core_projections();
    let mut desired_frames: HashMap<String, Rect> = HashMap::new();
    for row in &back_reply.windows {
        if !row.floating
            && let Some(target) = row.effective_frame
        {
            desired_frames.insert(row.lifetime.0.clone(), target);
        }
    }
    let mut native = LiveNative::assemble(
        &env.me,
        &fulls,
        &env.state.output_tokens,
        homing,
        rings,
        views,
        desired_frames,
        areas.to_vec(),
        env.state.applied_homing.clone(),
        env.state.applied_views.clone(),
        &env.state.member_tokens,
        &env.state.member_tags,
        &env.state.member_identity,
        &mut env.state.hidden_claims,
        &env.state.intent_snapshot,
        &env.state.scope,
        &env.state.scope_hosts,
        &env.store,
        &env.dir,
        &env.state.active,
        moving_prims(),
    );
    owner.sync_diff_gate();
    let mut frame_attempts = Vec::new();
    let mut member_attempts = Vec::new();
    let mut view_attempts = Vec::new();
    let _stats = owner.apply_accepted(
        &back_reply,
        &fresh,
        &mut native,
        &mut frame_attempts,
        &mut member_attempts,
        &mut view_attempts,
        BACK_MS,
    );
    let (mut proven_h, mut proven_v) = native.receipt_updates(&back_reply);
    merge_applied_transfers(
        &back_reply,
        &member_attempts,
        &view_attempts,
        &fresh,
        &mut native,
        &mut proven_h,
        &mut proven_v,
    );
    drop(native);
    for (token, home) in proven_h {
        env.state.applied_homing.insert(token, home);
    }
    for (output, view) in proven_v {
        env.state.applied_views.insert(output, view);
    }
    for attempt in &member_attempts {
        owner.note_member_attempt(attempt.clone());
    }
    for attempt in &frame_attempts {
        owner.note_frame_attempt(attempt.clone());
    }
    let mut pending = std::mem::take(&mut env.state.pending_closed);
    let (ack, pruned) = owner.ack(&back_reply, &mut pending);
    env.state.pending_closed = pending;
    for token in pruned {
        env.state.applied_homing.remove(&token);
    }
    match ack {
        AckOutcome::Applied(_) => owner.note_diff_applied(&back_reply),
        AckOutcome::Stale(_) => {}
        AckOutcome::Ignored { reason } => panic!("ack ignored: {reason}"),
    }
    // The core mints one explicit remembered-focus arrival request when the
    // hidden target's native facts prove eligible, and truthful hidden-claim
    // capture supplies exactly those facts: the return must mint it.
    let seq = back_seq;
    let fx = back_reply
        .focus_request
        .as_ref()
        .unwrap_or_else(|| panic!("return must mint the remembered-focus request"));
    assert_eq!(fx.target.window_id().expect("window focus target").0, "w6");
    assert_eq!(
        fx.cause,
        tiler_core::world_report::FocusRequestCause::ExplicitCommand
    );
    assert_eq!(
        fx.cmd_seq,
        Some(seq),
        "core-minted arrival outcome: {:?}",
        fx.id
    );
    assert!(
        fx.after_shown.is_some(),
        "accepted select freezes the after-shown arrival scope"
    );
    // Redelivering the exact same report is a duplicate: never re-arms.
    let duplicate = match owner.deliver_production(&back_report) {
        tiler_core::world_engine::WorldOutcome::Duplicate(reply) => reply,
        other => panic!("expected duplicate, got {other:?}"),
    };
    assert!(
        duplicate
            .focus_request
            .as_ref()
            .is_some_and(|r| r.id == fx.id)
    );
    assert!(
        !owner.selection_focus_authority(&duplicate),
        "duplicate delivery never arms"
    );
    // A redundant select (already showing) mints no arrival: nothing to arm.
    let observed = live_visible_observed();
    let repeat = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        0,
        Some(back_command.clone()),
    );
    assert_eq!(repeat.delivery, "accepted");
    // The retained explicit request re-publishes until focus feedback
    // proves it (Task 2), so a redundant select carries the same request
    // identity and mints no new decision.
    let repeat_focus = repeat
        .reply
        .focus_request
        .as_ref()
        .expect("the retained explicit request survives publication");
    assert_eq!(
        repeat_focus.id, fx.id,
        "redundant select mints no new request"
    );
    assert_eq!(
        repeat_focus.cmd_seq,
        Some(seq),
        "still the original return's request, never the redundant command"
    );
    assert!(
        !owner.selection_focus_authority(&repeat.reply),
        "effect-free select never arms"
    );
    // An explicit-window focus effect is real but never a selection
    // arrival: an explicit-window `Focus` executes as a one-shot effect,
    // never a selection arrival.
    let observed = live_visible_observed();
    let focus_command = WorldCommand::Focus {
        window: tiler_core::directional::WindowSubject::Window(tiler_core::directional::WindowId(
            "w7".to_owned(),
        )),
    };
    let directed = live_tick(
        &mut env,
        &mut owner,
        &observed,
        &[],
        &areas,
        &fulls,
        moving_prims(),
        w6.hwnd,
        Some(focus_command.clone()),
    );
    assert_eq!(directed.delivery, "accepted");
    assert!(
        directed.reply.focus_request.is_some(),
        "one-shot focus mints its request: {:?}",
        directed.reply.focus_request
    );
    assert!(
        directed
            .reply
            .focus_request
            .as_ref()
            .is_some_and(|r| r.after_shown.is_none()),
        "non-selection focus carries no after-shown provenance"
    );
    assert!(
        !owner.selection_focus_authority(&directed.reply),
        "non-selection focus never arms"
    );
    // An observation tick mints no arrival focus: nothing to arm, even
    // against a selection command value.
    let observed = live_visible_observed();
    let idle = live_tick(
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
        idle.reply.focus_request.is_none(),
        "observation mints no focus request"
    );
    assert!(
        !owner.selection_focus_authority(&idle.reply),
        "observation never arms"
    );
    // The core-minted return effect actuates past a scripted exact desktop
    // through the production after-shown provenance: fresh diff, scripted
    // natives, the exact accepted (command, sequence, reply) triple.
    let desktop = win_key(209_203, 2613, "proc-613");
    script_healthy_desktop(&desktop);
    // Members only: the scripted desktop foreground is not inventory.
    let observed: Vec<_> = live_visible_observed()
        .into_iter()
        .filter(|w| w.token != "fg")
        .collect();
    let mut inputs = env.state.inputs();
    inputs.hidden_reads = Some(&reads);
    let captured = capture_world(&inputs, Some(&observed), &[], &areas, desktop.hwnd);
    assert!(captured.inventory_complete);
    let fresh = FreshHost::from_sources(&inputs, &observed, &[], &captured);
    let mut diff = HostDiff::new(ADAPTER, GENERATION);
    diff.gate.current_obs = back_reply.based_on_observation_seq;
    // Accepted explicit selection reply: arm exactly this pass with the
    // authority the owner actually derived for the accepted delivery.
    diff.arm_selection_focus(back_authority);
    let mut native = assemble(&mut env, scripted());
    native.set_diagnostics_trace(true);
    let stats = apply_world_reply(
        &mut diff,
        &back_reply,
        &fresh,
        &mut native,
        &mut Vec::new(),
        &mut Vec::new(),
        &mut Vec::new(),
        0,
    );
    assert_eq!(stats.focus_dispatch.len(), 1);
    let row = &stats.focus_dispatch[0];
    assert_eq!(row.id, fx.id);
    assert_eq!(row.target, "w6");
    assert!(row.dispatched, "arrival focus must dispatch: {row:?}");
    assert!(
        row.primitive_called,
        "core-minted return arrival must reach the setter past the desktop"
    );
    assert!(row.desktop_exception);
}
