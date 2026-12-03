//! Unhomed detached-fullscreen classifier: exact accepted snapshot,
//! typed grant, homed-peer suppression, and the born-fullscreen → Away →
//! native-arrival lifecycle. Every report goes through the real v4 intake;
//! retained membership is seeded directly because the accepted-run domain
//! assembly is not a test seam.

use crate::connection::HostCapabilities;
use crate::directional::{OutputId, WindowId};
use crate::session::DomainKey;
use crate::world_engine::WorldEngine;
use crate::world_members::MemberState;
use crate::world_report::{
    NativeObservation, NativeOccupancy, NativeWorkspaceFact, ViewRef, WindowFact, WorldReportV4,
};
use crate::world_v4_support_tests::{accepted, fact, report, screen};

fn engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            host_owned: true,
            fullscreen: true,
            maximize: true,
            native_sticky: true,
            detached_fullscreen_view: true,
            ..HostCapabilities::default()
        },
        Vec::new(),
    )
    .expect("generation")
}

fn out(id: &str) -> OutputId {
    OutputId(id.to_owned())
}

fn key(output: &str, workspace: &str) -> DomainKey {
    DomainKey {
        output: out(output),
        workspace: crate::directional::WorkspaceId(workspace.to_owned()),
    }
}

fn member(engine: &mut WorldEngine, window: &str, output: &str, workspace: &str) {
    engine.world.workspace.members.insert(
        WindowId(window.to_owned()),
        MemberState {
            home: key(output, workspace),
            floating: false,
            minimized: false,
            geometry: None,
        },
    );
}

fn detached_ref(output: &str, surface: &str) -> crate::world_report::DetachedRef {
    crate::world_report::DetachedRef {
        output: out(output),
        surface: crate::ids::DetachedSurfaceId::parse(surface).expect("surface id"),
    }
}

fn detached_fact(window: &str, output: &str, surface: &str, x: i32) -> WindowFact {
    WindowFact {
        fullscreen: Some(true),
        native_workspace: NativeWorkspaceFact::Null,
        detached_surface: Some(detached_ref(output, surface)),
        ..fact(window, output, x)
    }
}

fn detached_row(output: &str, order: &[&str], surface: &str) -> NativeObservation {
    NativeObservation {
        output: out(output),
        native_order: order.iter().map(|id| (*id).to_owned()).collect(),
        current_native: None,
        occupancy: order
            .iter()
            .map(|id| NativeOccupancy {
                native: (*id).to_owned(),
                count: None,
            })
            .collect(),
        current_known: true,
        detached_current: Some(detached_ref(output, surface)),
    }
}

fn desktop_row(output: &str, order: &[&str], current: &str) -> NativeObservation {
    NativeObservation {
        output: out(output),
        native_order: order.iter().map(|id| (*id).to_owned()).collect(),
        current_native: Some(current.to_owned()),
        occupancy: order
            .iter()
            .map(|id| NativeOccupancy {
                native: (*id).to_owned(),
                count: None,
            })
            .collect(),
        current_known: true,
        detached_current: None,
    }
}

fn observation(
    seq: u64,
    windows: Vec<WindowFact>,
    native: Vec<NativeObservation>,
) -> WorldReportV4 {
    let mut report = report(seq, seq, vec![screen("out-a", 0)], windows, None, None);
    report.native = native;
    report
}

fn workspace_legs(reply: &crate::world_report::WorldReplyV4) -> Vec<(String, usize, bool, bool)> {
    reply
        .workspaces
        .iter()
        .map(|workspace| {
            (
                workspace.id.clone(),
                workspace.order,
                workspace.trailing,
                workspace.existence,
            )
        })
        .collect()
}

#[test]
fn born_fullscreen_away_authorize_and_arrival_never_home_the_surface() {
    let mut engine = engine();
    let born = accepted(
        &mut engine,
        &observation(
            1,
            vec![detached_fact("win-fs", "out-a", "surf-a", 100)],
            vec![detached_row("out-a", &["n-one", "n-two"], "surf-a")],
        ),
    );
    assert!(
        born.windows
            .iter()
            .all(|window| window.lifetime.0 != "win-fs"),
        "a born-fullscreen lifetime gets no invented Home: {:?}",
        born.windows
    );
    assert!(
        born.windows.is_empty(),
        "no Desktop carries the fullscreen lifetime: {:?}",
        born.windows
    );

    let snapshot = engine
        .unhomed_fullscreen_snapshot()
        .expect("complete accepted snapshot");
    assert_eq!(snapshot.revision, born.state_revision);
    assert_eq!(snapshot.observation_seq, born.based_on_observation_seq);
    assert_eq!(snapshot.outputs.len(), 1, "{snapshot:?}");
    let group = &snapshot.outputs[0];
    assert_eq!(group.output, out("out-a"));
    assert_eq!(
        group.current,
        ViewRef::Detached(detached_ref("out-a", "surf-a"))
    );
    assert_eq!(group.slots.len(), 1, "{group:?}");
    assert!(group.slots[0].current, "the born surface is current");
    assert!(
        engine
            .authorize_unhomed_fullscreen_select(
                "gen-1",
                snapshot.revision,
                snapshot.observation_seq,
                &detached_ref("out-a", "surf-a"),
            )
            .is_none(),
        "a current target is redundant and never authorized"
    );

    let away = accepted(
        &mut engine,
        &observation(
            2,
            vec![detached_fact("win-fs", "out-a", "surf-a", 100)],
            vec![desktop_row("out-a", &["n-one", "n-two"], "n-one")],
        ),
    );
    let away_snapshot = engine
        .unhomed_fullscreen_snapshot()
        .expect("complete accepted snapshot");
    assert_eq!(away_snapshot.revision, away.state_revision);
    let away_group = &away_snapshot.outputs[0];
    assert!(
        !away_group.slots[0].current,
        "off-current surface is a slot"
    );
    assert_eq!(
        away_group.current,
        ViewRef::Native {
            output: out("out-a"),
            workspace: crate::ids::NativeWorkspaceId::parse("n-one").expect("native id"),
        }
    );

    let grant = engine
        .authorize_unhomed_fullscreen_select(
            "gen-1",
            away_snapshot.revision,
            away_snapshot.observation_seq,
            &detached_ref("out-a", "surf-a"),
        )
        .expect("unhomed off-current target is authorized");
    assert_eq!(grant.core_generation, "gen-1");
    assert_eq!(grant.destination, detached_ref("out-a", "surf-a"));
    assert_eq!(grant.source, away_group.current);
    assert_ne!(
        grant.source,
        ViewRef::Detached(grant.destination.clone()),
        "the grant never names the redundant target as its source"
    );

    assert!(
        engine
            .authorize_unhomed_fullscreen_select(
                "gen-1",
                grant.revision.saturating_sub(1),
                grant.observation_seq,
                &grant.destination,
            )
            .is_none(),
        "a stale revision never authorizes"
    );
    assert!(
        engine
            .authorize_unhomed_fullscreen_select(
                "gen-1",
                grant.revision,
                grant.observation_seq.saturating_sub(1),
                &grant.destination,
            )
            .is_none(),
        "a stale observation sequence never authorizes"
    );
    assert!(
        engine
            .authorize_unhomed_fullscreen_select(
                "gen-1",
                grant.revision,
                grant.observation_seq,
                &detached_ref("out-a", "surf-other"),
            )
            .is_none(),
        "a wrong surface never authorizes"
    );
    assert!(
        engine
            .authorize_unhomed_fullscreen_select(
                "gen-other",
                grant.revision,
                grant.observation_seq,
                &grant.destination,
            )
            .is_none(),
        "a different core custody generation never authorizes"
    );

    assert!(engine.world.settlement.retained_selection.is_empty());
    let logical_views = engine.world.workspace.views.clone();
    let baseline = workspace_legs(&away);
    let arrival = accepted(
        &mut engine,
        &observation(
            3,
            vec![detached_fact("win-fs", "out-a", "surf-a", 100)],
            vec![detached_row("out-a", &["n-one", "n-two"], "surf-a")],
        ),
    );
    assert!(
        arrival.focus_request.is_none(),
        "arrival grants no focus: {:?}",
        arrival.focus_request
    );
    assert!(
        arrival.native_creations.is_empty(),
        "arrival requests no native creation: {:?}",
        arrival.native_creations
    );
    assert!(
        arrival.transfers.is_empty(),
        "authorization is not a pending selection: {:?}",
        arrival.transfers
    );
    assert!(engine.world.settlement.retained_selection.is_empty());
    assert!(
        arrival.windows.is_empty(),
        "arrival adds no Desktop currency: {:?}",
        arrival.windows
    );
    assert_eq!(
        workspace_legs(&arrival),
        baseline,
        "arrival changes no logical view"
    );
    assert_eq!(engine.world.workspace.views, logical_views);
    assert!(
        arrival
            .presentation
            .pager
            .iter()
            .flat_map(|screen| &screen.workspaces)
            .all(|workspace| !workspace.current),
        "no Desktop is physically current at fullscreen arrival"
    );
    assert!(
        !engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("win-fs".to_owned())),
        "the core never retains a Home for the fullscreen lifetime"
    );
}

#[test]
fn a_homed_peer_suppresses_the_whole_surface() {
    let mut engine = engine();
    // Seed the retained ring so the seeded home survives the accepted run's
    // finalized-membership filter (retained joins are not a test seam).
    engine
        .world
        .workspace
        .mapping
        .insert("out-a".to_owned(), vec!["ws-home".to_owned()]);
    engine
        .world
        .workspace
        .views
        .insert("out-a".to_owned(), "ws-home".to_owned());
    engine.world.settlement.native_map.insert(
        ("out-a".to_owned(), "n-one".to_owned()),
        "ws-home".to_owned(),
    );
    member(&mut engine, "win-peer", "out-a", "ws-home");
    accepted(
        &mut engine,
        &observation(
            1,
            vec![
                detached_fact("win-fs", "out-a", "surf-mixed", 100),
                detached_fact("win-peer", "out-a", "surf-mixed", 200),
            ],
            vec![detached_row("out-a", &["n-one"], "surf-mixed")],
        ),
    );
    let snapshot = engine
        .unhomed_fullscreen_snapshot()
        .expect("complete accepted snapshot");
    assert!(
        snapshot.outputs.is_empty(),
        "a member on the surface suppresses its slot: {snapshot:?}"
    );
    assert!(
        engine
            .authorize_unhomed_fullscreen_select(
                "gen-1",
                snapshot.revision,
                snapshot.observation_seq,
                &detached_ref("out-a", "surf-mixed"),
            )
            .is_none(),
        "a homed surface is never authorized"
    );
}

#[test]
fn native_exit_removes_the_slot_and_refuses_the_old_grant() {
    let mut engine = engine();
    accepted(
        &mut engine,
        &observation(
            1,
            vec![detached_fact("win-fs", "out-a", "surf-a", 100)],
            vec![detached_row("out-a", &["n-one"], "surf-a")],
        ),
    );
    let grant = {
        accepted(
            &mut engine,
            &observation(
                2,
                vec![detached_fact("win-fs", "out-a", "surf-a", 100)],
                vec![desktop_row("out-a", &["n-one"], "n-one")],
            ),
        );
        let snapshot = engine.unhomed_fullscreen_snapshot().expect("snapshot");
        engine
            .authorize_unhomed_fullscreen_select(
                "gen-1",
                snapshot.revision,
                snapshot.observation_seq,
                &detached_ref("out-a", "surf-a"),
            )
            .expect("off-current slot authorized")
    };

    let exited = WindowFact {
        fullscreen: Some(false),
        native_workspace: NativeWorkspaceFact::Value("n-one".to_owned()),
        ..fact("win-fs", "out-a", 100)
    };
    accepted(
        &mut engine,
        &observation(
            3,
            vec![exited],
            vec![desktop_row("out-a", &["n-one"], "n-one")],
        ),
    );
    let snapshot = engine
        .unhomed_fullscreen_snapshot()
        .expect("complete accepted snapshot");
    assert!(
        snapshot.outputs.is_empty(),
        "a native exit removes the unhomed surface: {snapshot:?}"
    );
    assert!(
        engine
            .authorize_unhomed_fullscreen_select(
                "gen-1",
                grant.revision,
                grant.observation_seq,
                &grant.destination,
            )
            .is_none(),
        "the old grant never survives the exit observation"
    );
}

#[test]
fn unproven_second_output_withholds_the_capture_even_without_a_slot() {
    let mut engine = engine();
    let mut first = observation(
        1,
        vec![detached_fact("win-fs", "out-a", "surf-a", 100)],
        vec![
            detached_row("out-a", &["n-one"], "surf-a"),
            desktop_row("out-b", &["n-two"], "n-two"),
        ],
    );
    first.screens.push(screen("out-b", 800));
    accepted(&mut engine, &first);
    let snapshot = engine
        .unhomed_fullscreen_snapshot()
        .expect("both physical currents are proven");
    assert_eq!(snapshot.outputs.len(), 1);
    assert_eq!(snapshot.outputs[0].output, out("out-a"));

    let mut second = observation(2, first.windows, first.native);
    second.screens = first.screens;
    second.native[1].current_known = false;
    second.native[1].current_native = None;
    accepted(&mut engine, &second);
    assert!(engine.unhomed_fullscreen_snapshot().is_none());
}

#[test]
fn raw_fullscreen_rows_cannot_supply_slots_for_closed_or_held_lifetimes() {
    let mut engine = engine();
    let reply = accepted(
        &mut engine,
        &observation(
            1,
            vec![detached_fact("win-fs", "out-a", "surf-a", 100)],
            vec![detached_row("out-a", &["n-one"], "surf-a")],
        ),
    );
    let capture = |engine: &WorldEngine| {
        crate::world_unhomed_fullscreen::capture(
            &engine.world,
            &std::collections::BTreeSet::new(),
            true,
            &reply,
        )
        .snapshot()
        .expect("the capture and its physical current stay proven")
    };
    assert_eq!(capture(&engine).outputs[0].slots.len(), 1);

    // A positive close can coexist with a raw fullscreen fact.
    let window = WindowId("win-fs".to_owned());
    engine.world.staged.closes.insert(window.clone());
    assert!(capture(&engine).outputs.is_empty());
    engine.world.staged.closes.remove(&window);

    // An intrinsic fact hold cannot prove the surface even though the raw
    // fullscreen and native identity still match the complete output.
    let mut held = detached_fact("win-fs", "out-a", "surf-a", 100);
    held.minimized = None;
    accepted(
        &mut engine,
        &observation(
            2,
            vec![held],
            vec![detached_row("out-a", &["n-one"], "surf-a")],
        ),
    );
    let derived = engine.world.staged.derived[&window];
    assert!(derived.hold && !derived.hold_for_missing_detached_home);
    assert!(
        engine
            .unhomed_fullscreen_snapshot()
            .expect("physical current stays proven")
            .outputs
            .is_empty()
    );

    // A clean peer cannot supply a slot on the same surface as a held
    // lifetime. This intrinsic hold does not hold the whole output.
    let mut held = detached_fact("win-fs", "out-a", "surf-a", 100);
    held.minimized = None;
    accepted(
        &mut engine,
        &observation(
            3,
            vec![held, detached_fact("win-peer", "out-a", "surf-a", 100)],
            vec![detached_row("out-a", &["n-one"], "surf-a")],
        ),
    );
    assert!(
        engine
            .unhomed_fullscreen_snapshot()
            .expect("physical current stays proven")
            .outputs
            .is_empty(),
        "a held live peer suppresses the slot even when a clean peer matches"
    );
}

#[test]
fn desktop_return_requires_complete_inventory_for_bound_proof() {
    let mut engine = engine();
    accepted(
        &mut engine,
        &observation(
            1,
            vec![detached_fact("win-fs", "out-a", "surf-a", 100)],
            vec![detached_row("out-a", &["n-one"], "surf-a")],
        ),
    );
    let prove = |engine: &WorldEngine| {
        crate::world_unhomed_fullscreen::proves_bound_desktop_return(
            &engine.world.staged,
            &engine.world.workspace,
            &detached_ref("out-a", "surf-a"),
            "n-one",
        )
    };
    assert!(
        prove(&engine),
        "a complete observation proves the bound return"
    );
    // Grading drops native rows from an incomplete report, so flip the
    // accepted capture in place: the exact row survives but the inventory
    // is no longer proven.
    std::sync::Arc::make_mut(&mut engine.world.staged.observation).inventory_complete = false;
    assert!(
        !prove(&engine),
        "an incomplete inventory never proves the bound return"
    );
}
