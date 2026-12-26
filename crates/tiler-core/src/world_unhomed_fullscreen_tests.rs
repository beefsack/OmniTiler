//! Capability-gated unhomed detached fullscreen: the pager carries each
//! proven surface as a detached slot, and a stamped `SelectDetached`
//! click reclassifies the fresh observation before reusing the detached
//! View transfer. No Home is ever invented for an unhomed surface.

use crate::connection::{HostCapabilities, RawSettingValue};
use crate::directional::{OutputId, WindowId};
use crate::session::DomainKey;
use crate::world_engine::WorldEngine;
use crate::world_members::MemberState;
use crate::world_presentation::PagerDetachedSlot;
use crate::world_report::{
    BatchDisposition, CommandDisposition, CommandRejectKind, DetachedDestination, DetachedRef,
    FrameSetter, NativeObservation, NativeOccupancy, NativeWorkspaceFact, ScreenReport,
    SwitchOutcome, TransferKind, ViewAttempt, ViewRef, WindowFact, WorldCommand, WorldReplyV4,
    WorldReportV4,
};
use crate::world_v4_support_tests::{accepted, accepted_with_dispositions, fact, report, screen};

fn detached_caps(detached: bool) -> HostCapabilities {
    HostCapabilities {
        host_owned: true,
        native_sticky: true,
        maximize: true,
        fullscreen: true,
        detached_fullscreen_view: detached,
        ..HostCapabilities::default()
    }
}

fn make_engine(detached: bool) -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        detached_caps(detached),
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("global-unique".to_owned()),
        )],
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

fn ring(engine: &mut WorldEngine, output: &str, ids: &[&str]) {
    engine.world.workspace.mapping.insert(
        output.to_owned(),
        ids.iter().map(|id| (*id).to_owned()).collect(),
    );
}

fn view(engine: &mut WorldEngine, output: &str, workspace: &str) {
    engine
        .world
        .workspace
        .views
        .insert(output.to_owned(), workspace.to_owned());
}

fn native_binding(engine: &mut WorldEngine, output: &str, native: &str, workspace: &str) {
    engine
        .world
        .settlement
        .native_map
        .insert((output.to_owned(), native.to_owned()), workspace.to_owned());
}

fn detached_ref(output: &str, surface: &str) -> DetachedRef {
    DetachedRef {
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

fn native_row(output: &str, order: &[&str], current: &str) -> NativeObservation {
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

fn obs_report(
    seq: u64,
    screens: Vec<ScreenReport>,
    windows: Vec<WindowFact>,
    native: Vec<NativeObservation>,
) -> WorldReportV4 {
    let mut report = report(seq, seq, screens, windows, None, None);
    report.native = native;
    report
}

/// Seeds the retained anchor joins every click scene needs: one logical
/// workspace shown on `out-a` with a bound native desktop.
fn seed_anchor(engine: &mut WorldEngine) {
    ring(engine, "out-a", &["ws-home"]);
    view(engine, "out-a", "ws-home");
    native_binding(engine, "out-a", "n-home", "ws-home");
}

fn stamp_of(reply: &WorldReplyV4) -> (String, u64, u64) {
    (
        reply.core_generation.clone(),
        reply.state_revision,
        reply.based_on_observation_seq,
    )
}

fn click_report(
    seq: u64,
    windows: Vec<WindowFact>,
    native: Vec<NativeObservation>,
    surface: DetachedRef,
    stamp: &(String, u64, u64),
    screens: Vec<ScreenReport>,
) -> WorldReportV4 {
    let mut report = report(
        seq,
        seq,
        screens,
        windows,
        Some(seq),
        Some(WorldCommand::SelectDetached {
            surface,
            rendered_generation: stamp.0.clone(),
            rendered_revision: stamp.1,
            rendered_observation_seq: stamp.2,
        }),
    );
    report.native = native;
    report
}

fn pager_detached(reply: &WorldReplyV4, output: &str) -> Vec<PagerDetachedSlot> {
    reply
        .presentation
        .pager
        .iter()
        .find(|screen| screen.output == output)
        .map(|screen| screen.detached.clone())
        .unwrap_or_default()
}

/// One proven unhomed detached fullscreen (`out-a`/`surf-fs`, window
/// `win-fs`) born current with a stamped pager slot.
fn born_unhomed(engine: &mut WorldEngine) -> WorldReplyV4 {
    seed_anchor(engine);
    let (reply, _) = accepted_with_dispositions(
        engine,
        &obs_report(
            1,
            vec![screen("out-a", 0)],
            vec![detached_fact("win-fs", "out-a", "surf-fs", 100)],
            vec![detached_row("out-a", &[], "surf-fs")],
        ),
    );
    reply
}

fn view_flights(engine: &WorldEngine) -> Vec<&crate::world_engine::RetainedTransfer> {
    engine
        .world
        .settlement
        .retained
        .iter()
        .filter(|retained| matches!(retained.target.kind, TransferKind::View))
        .collect()
}

fn disposition_for(dispositions: &[BatchDisposition], seq: u64) -> &CommandDisposition {
    &dispositions
        .iter()
        .find(|entry| entry.seq == seq)
        .expect("the command carries a disposition")
        .disposition
}

fn destination() -> DetachedDestination {
    DetachedDestination {
        surface: detached_ref("out-a", "surf-fs"),
        member: WindowId("win-fs".to_owned()),
    }
}

#[test]
fn born_unhomed_detached_fullscreen_shows_pager_slot_without_home_or_window_row() {
    let mut engine = make_engine(true);
    let reply = born_unhomed(&mut engine);
    let slots = pager_detached(&reply, "out-a");
    assert_eq!(slots.len(), 1, "one proven detached slot: {slots:?}");
    assert_eq!(slots[0].surface, destination().surface);
    assert!(slots[0].current, "born detached current");
    assert!(
        reply.windows.iter().all(|row| row.lifetime.0 != "win-fs"),
        "an unhomed fullscreen window carries no window row: {:?}",
        reply.windows
    );
    assert!(
        reply.workspaces.iter().all(|row| row.id != "unhomed"),
        "no synthetic Home workspace is invented: {:?}",
        reply.workspaces
    );
    assert!(
        engine.world.detached_stamp.is_some(),
        "the proven publication stamp is retained for click comparison"
    );
    assert_eq!(
        engine.world.detached_witnesses.get(&destination().surface),
        Some(&WindowId("win-fs".to_owned())),
        "the exact published lifetime witness is retained internally"
    );
    assert_eq!(
        engine.world.detached_sources.get(&out("out-a")),
        Some(&ViewRef::Detached(destination().surface)),
        "the publication's typed physical source is retained per output"
    );
}

#[test]
fn shared_mode_advertises_no_detached_select_action() {
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            non_overlay_pager: true,
            ..detached_caps(true)
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("shared".to_owned()),
        )],
    )
    .expect("generation");
    let born = born_unhomed(&mut engine);
    let pager = born
        .presentation
        .pager
        .iter()
        .find(|screen| screen.output == "out-a")
        .expect("the Shared Desktop ring remains available");
    assert!(pager.detached.is_empty());

    let (reply, dispositions) = accepted_with_dispositions(
        &mut engine,
        &click_report(
            2,
            vec![detached_fact("win-fs", "out-a", "surf-fs", 100)],
            vec![detached_row("out-a", &[], "surf-fs")],
            destination().surface,
            &stamp_of(&born),
            vec![screen("out-a", 0)],
        ),
    );
    assert_eq!(
        disposition_for(&dispositions, 2),
        &CommandDisposition::Refused(CommandRejectKind::ViewTargetUnknown)
    );
    assert!(
        reply
            .transfers
            .iter()
            .all(|row| row.kind != TransferKind::View)
    );
}

#[test]
fn suspended_output_detached_witness_not_retained_when_pager_screen_omitted() {
    // `detached_caps` leaves `non_overlay_pager: false`: the focused
    // fullscreen window on `out-a` suspends that output and its pager
    // screen is omitted entirely, so the captured `out-a` detached slot
    // is never projected and its witness must not be retained. The
    // visible `out-b` slot and witness are preserved.
    let mut engine = make_engine(true);
    seed_anchor(&mut engine);
    ring(&mut engine, "out-b", &["ws-other"]);
    view(&mut engine, "out-b", "ws-other");
    native_binding(&mut engine, "out-b", "n-other", "ws-other");
    let mut report = obs_report(
        1,
        vec![screen("out-a", 0), screen("out-b", 800)],
        vec![
            detached_fact("win-fs", "out-a", "surf-fs", 100),
            detached_fact("win-other", "out-b", "surf-other", 900),
        ],
        vec![
            detached_row("out-a", &[], "surf-fs"),
            detached_row("out-b", &[], "surf-other"),
        ],
    );
    report.focused_global = "win-fs".to_owned();
    report.foreground_known = true;
    if let crate::world_report::PresentationRowV4::Valid(ingress) = &mut report.presentation {
        ingress.foreground = "win-fs".to_owned();
        ingress.foreground_out = Some(out("out-a"));
        ingress.foreground_fullscreen = Some(true);
    }
    let (reply, _) = accepted_with_dispositions(&mut engine, &report);
    assert_eq!(
        reply.presentation.suspended_output,
        Some(out("out-a")),
        "the focused detached fullscreen suspends out-a"
    );
    assert!(
        reply
            .presentation
            .pager
            .iter()
            .all(|screen| screen.output != "out-a"),
        "the suspended screen is omitted under non_overlay_pager: false: {:?}",
        reply
            .presentation
            .pager
            .iter()
            .map(|s| &s.output)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        pager_detached(&reply, "out-b").len(),
        1,
        "the visible out-b detached slot is still projected"
    );
    assert!(
        !engine
            .world
            .detached_witnesses
            .contains_key(&detached_ref("out-a", "surf-fs")),
        "an unprojected suspended output retains no witness: {:?}",
        engine.world.detached_witnesses.keys().collect::<Vec<_>>()
    );
    assert_eq!(
        engine
            .world
            .detached_witnesses
            .get(&detached_ref("out-b", "surf-other")),
        Some(&WindowId("win-other".to_owned())),
        "the projected out-b witness is retained"
    );
}

#[test]
fn slot_cap_keeps_exact_current_and_only_projected_surfaces_clickable() {
    let mut engine = make_engine(true);
    seed_anchor(&mut engine);
    let facts: Vec<WindowFact> = (0..260)
        .map(|i| detached_fact(&format!("win-{i:03}"), "out-a", &format!("surf-{i:03}"), i))
        .collect();
    let row = || vec![detached_row("out-a", &[], "surf-259")];
    let (reply, _) = accepted_with_dispositions(
        &mut engine,
        &obs_report(1, vec![screen("out-a", 0)], facts.clone(), row()),
    );
    let slots = pager_detached(&reply, "out-a");
    assert_eq!(
        slots.len(),
        crate::world_report::MAX_NATIVE_PER_OUTPUT,
        "the reply is delivered with at most the per-output slot cap: {slots:?}"
    );
    let current: Vec<_> = slots.iter().filter(|slot| slot.current).collect();
    assert_eq!(current.len(), 1, "exactly one current slot");
    assert_eq!(
        current[0].surface,
        detached_ref("out-a", "surf-259"),
        "the exact current surface survives the cap even past the limit"
    );
    assert_eq!(
        engine.world.detached_witnesses.len(),
        crate::world_report::MAX_NATIVE_PER_OUTPUT,
        "witnesses are retained only for projected slots"
    );
    assert!(
        engine
            .world
            .detached_witnesses
            .contains_key(&detached_ref("out-a", "surf-259"))
            && engine
                .world
                .detached_witnesses
                .contains_key(&detached_ref("out-a", "surf-000"))
            && !engine
                .world
                .detached_witnesses
                .contains_key(&detached_ref("out-a", "surf-255")),
        "current and earliest surfaces projected; surf-255 dropped by the cap"
    );

    // A dropped surface is unclickable even though it would prove fresh.
    let stamp = stamp_of(&reply);
    let (reply2, dispositions) = accepted_with_dispositions(
        &mut engine,
        &click_report(
            2,
            facts.clone(),
            row(),
            detached_ref("out-a", "surf-255"),
            &stamp,
            vec![screen("out-a", 0)],
        ),
    );
    assert_eq!(
        disposition_for(&dispositions, 2),
        &CommandDisposition::Refused(CommandRejectKind::StaleRenderTarget),
        "a cap-dropped surface retains no witness: {dispositions:?}"
    );
    assert!(view_flights(&engine).is_empty());

    // The retained exact-current slot stays clickable (redundant click).
    let stamp = stamp_of(&reply2);
    let (_, dispositions) = accepted_with_dispositions(
        &mut engine,
        &click_report(
            3,
            facts,
            row(),
            detached_ref("out-a", "surf-259"),
            &stamp,
            vec![screen("out-a", 0)],
        ),
    );
    assert_eq!(
        disposition_for(&dispositions, 3),
        &CommandDisposition::RedundantDetached(DetachedDestination {
            surface: detached_ref("out-a", "surf-259"),
            member: WindowId("win-259".to_owned()),
        }),
        "the projected exact-current slot stays selectable: {dispositions:?}"
    );
    assert!(view_flights(&engine).is_empty());
}

#[test]
fn redundant_click_on_current_unhomed_slot_is_disposition_without_flight_focus_or_binding() {
    let mut engine = make_engine(true);
    let born = born_unhomed(&mut engine);
    let stamp = stamp_of(&born);
    let (reply, dispositions) = accepted_with_dispositions(
        &mut engine,
        &click_report(
            2,
            vec![detached_fact("win-fs", "out-a", "surf-fs", 100)],
            vec![detached_row("out-a", &[], "surf-fs")],
            destination().surface,
            &stamp,
            vec![screen("out-a", 0)],
        ),
    );
    assert_eq!(
        disposition_for(&dispositions, 2),
        &CommandDisposition::RedundantDetached(destination()),
        "a current-slot click is the normal redundant disposition"
    );
    assert!(
        view_flights(&engine).is_empty(),
        "already current mints no View"
    );
    assert!(
        reply
            .transfers
            .iter()
            .all(|row| row.kind != TransferKind::View),
        "no View transfer row: {:?}",
        reply.transfers
    );
    assert!(reply.focus_request.is_none(), "no focus is invented");
    assert!(
        engine.world.settlement.retained_selection.is_empty(),
        "no binding freezes for a redundant click"
    );
    assert!(
        !engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("win-fs".to_owned())),
        "no Home membership is invented for the unhomed window"
    );
}

/// Born current, then a desktop takes the output: the slot flips to
/// not-current while the stamp re-issues.
fn away_unhomed(engine: &mut WorldEngine) -> WorldReplyV4 {
    drop(born_unhomed(engine));
    let (reply, _) = accepted_with_dispositions(
        engine,
        &obs_report(
            2,
            vec![screen("out-a", 0)],
            vec![
                fact("win-home", "out-a", 0),
                detached_fact("win-fs", "out-a", "surf-fs", 100),
            ],
            vec![native_row("out-a", &["n-home"], "n-home")],
        ),
    );
    reply
}

#[test]
fn away_click_mints_nonfollow_view_then_branch_a_settles_focusless() {
    let mut engine = make_engine(true);
    let away = away_unhomed(&mut engine);
    let slots = pager_detached(&away, "out-a");
    assert_eq!(slots.len(), 1, "the away slot persists: {slots:?}");
    assert!(
        !slots[0].current,
        "a desktop is current, so the slot is away"
    );
    let stamp = stamp_of(&away);
    let click_anchor = engine
        .logical_view("out-a")
        .expect("the click output shows a logical workspace");
    let (reply, dispositions) = accepted_with_dispositions(
        &mut engine,
        &click_report(
            3,
            vec![
                fact("win-home", "out-a", 0),
                detached_fact("win-fs", "out-a", "surf-fs", 100),
            ],
            vec![native_row("out-a", &["n-home"], "n-home")],
            destination().surface,
            &stamp,
            vec![screen("out-a", 0)],
        ),
    );
    assert_eq!(
        disposition_for(&dispositions, 3),
        &CommandDisposition::Executed(None),
        "an away click executes the detached View transfer"
    );
    let flights = view_flights(&engine);
    assert_eq!(flights.len(), 1, "exactly one View flight: {flights:?}");
    let flight = flights[0];
    assert_eq!(
        flight.detached_destination.as_ref(),
        Some(&destination()),
        "the frozen destination names the exact surface and witness member"
    );
    assert_eq!(
        flight.target.target_workspace, click_anchor,
        "the workspace field is only the correlation anchor, not a Home"
    );
    assert!(!flight.target.follow, "detached View never follows focus");
    let flight_operation_id = flight.target.operation_id.clone();
    assert!(reply.focus_request.is_none(), "the click is focusless");

    // Branch A: the next observation shows the surface detached current.
    let settled = accepted(
        &mut engine,
        &obs_report(
            4,
            vec![screen("out-a", 0)],
            vec![
                fact("win-home", "out-a", 0),
                detached_fact("win-fs", "out-a", "surf-fs", 100),
            ],
            vec![detached_row("out-a", &[], "surf-fs")],
        ),
    );
    assert!(
        settled
            .switch_settled
            .iter()
            .any(|row| row.operation_id == flight_operation_id
                && row.outcome == SwitchOutcome::Complete),
        "branch A settles the switch complete: {:?}",
        settled.switch_settled
    );
    assert!(view_flights(&engine).is_empty(), "the flight retires");
    assert!(
        engine.world.settlement.retained_selection.is_empty(),
        "the focusless binding is consumed"
    );
    assert!(
        settled.focus_request.is_none(),
        "settlement invents no focus"
    );
    assert!(
        !engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("win-fs".to_owned())),
        "settlement invents no Home membership"
    );
    let slots = pager_detached(&settled, "out-a");
    assert_eq!(slots.len(), 1, "the surface still projects its slot");
    assert!(slots[0].current, "and it is current again");
}

#[test]
fn away_click_attempt_branch_b_proves_with_unhomed_lifetime() {
    let mut engine = make_engine(true);
    let away = away_unhomed(&mut engine);
    let stamp = stamp_of(&away);
    let (_, dispositions) = accepted_with_dispositions(
        &mut engine,
        &click_report(
            3,
            vec![
                fact("win-home", "out-a", 0),
                detached_fact("win-fs", "out-a", "surf-fs", 100),
            ],
            vec![native_row("out-a", &["n-home"], "n-home")],
            destination().surface,
            &stamp,
            vec![screen("out-a", 0)],
        ),
    );
    assert_eq!(
        disposition_for(&dispositions, 3),
        &CommandDisposition::Executed(None)
    );
    let operation_id = view_flights(&engine)[0].target.operation_id.clone();
    // Branch B: the adapter reports the accepted attempt with a detached
    // post view and the frozen witness as post member.
    let mut arrival = obs_report(
        4,
        vec![screen("out-a", 0)],
        vec![
            fact("win-home", "out-a", 0),
            detached_fact("win-fs", "out-a", "surf-fs", 100),
        ],
        vec![detached_row("out-a", &[], "surf-fs")],
    );
    arrival.view_attempts.push(ViewAttempt {
        operation_id: operation_id.clone(),
        target_output: out("out-a"),
        target_workspace: "ws-home".to_owned(),
        disposition: FrameSetter::Accepted,
        pre: Some(ViewRef::Native {
            output: out("out-a"),
            workspace: crate::ids::NativeWorkspaceId::parse("n-home").expect("native id"),
        }),
        post: Some(ViewRef::Detached(destination().surface)),
        baseline: None,
        attempt_ms: 1,
        post_member: Some(WindowId("win-fs".to_owned())),
    });
    let settled = accepted(&mut engine, &arrival);
    assert!(
        settled
            .switch_settled
            .iter()
            .any(|row| row.operation_id == operation_id && row.outcome == SwitchOutcome::Complete),
        "branch B settles the switch complete: {:?}",
        settled.switch_settled
    );
    assert!(view_flights(&engine).is_empty(), "the flight retires");
    assert!(settled.focus_request.is_none(), "branch B is focusless");
    assert!(
        !engine
            .world
            .workspace
            .members
            .contains_key(&WindowId("win-fs".to_owned())),
        "branch B invents no Home membership"
    );
}

#[test]
fn stale_stamp_and_unknown_surface_clicks_are_refused_without_flight() {
    // Revision drift.
    let mut engine = make_engine(true);
    let born = born_unhomed(&mut engine);
    let mut stamp = stamp_of(&born);
    stamp.1 += 1;
    let (_, dispositions) = accepted_with_dispositions(
        &mut engine,
        &click_report(
            2,
            vec![detached_fact("win-fs", "out-a", "surf-fs", 100)],
            vec![detached_row("out-a", &[], "surf-fs")],
            destination().surface,
            &stamp,
            vec![screen("out-a", 0)],
        ),
    );
    assert_eq!(
        disposition_for(&dispositions, 2),
        &CommandDisposition::Refused(CommandRejectKind::StaleRenderTarget),
        "a revision-drifted stamp is stale: {dispositions:?}"
    );
    assert!(view_flights(&engine).is_empty());

    // Generation drift.
    let mut engine = make_engine(true);
    let born = born_unhomed(&mut engine);
    let mut stamp = stamp_of(&born);
    stamp.0 = "other-generation".to_owned();
    let (_, dispositions) = accepted_with_dispositions(
        &mut engine,
        &click_report(
            2,
            vec![detached_fact("win-fs", "out-a", "surf-fs", 100)],
            vec![detached_row("out-a", &[], "surf-fs")],
            destination().surface,
            &stamp,
            vec![screen("out-a", 0)],
        ),
    );
    assert_eq!(
        disposition_for(&dispositions, 2),
        &CommandDisposition::Refused(CommandRejectKind::StaleRenderTarget),
        "a generation-drifted stamp is stale: {dispositions:?}"
    );
    assert!(view_flights(&engine).is_empty());

    // Unknown surface under an exact stamp.
    let mut engine = make_engine(true);
    let born = born_unhomed(&mut engine);
    let stamp = stamp_of(&born);
    let (_, dispositions) = accepted_with_dispositions(
        &mut engine,
        &click_report(
            2,
            vec![detached_fact("win-fs", "out-a", "surf-fs", 100)],
            vec![detached_row("out-a", &[], "surf-fs")],
            detached_ref("out-a", "surf-nope"),
            &stamp,
            vec![screen("out-a", 0)],
        ),
    );
    assert_eq!(
        disposition_for(&dispositions, 2),
        &CommandDisposition::Refused(CommandRejectKind::StaleRenderTarget),
        "a surface never projected under the stamp is stale even under an exact stamp: {dispositions:?}"
    );
    assert!(view_flights(&engine).is_empty());
}

#[test]
fn homed_peer_on_same_surface_suppresses_slot_and_click() {
    let mut engine = make_engine(true);
    seed_anchor(&mut engine);
    member(&mut engine, "win-home", "out-a", "ws-home");
    let (reply, _) = accepted_with_dispositions(
        &mut engine,
        &obs_report(
            1,
            vec![screen("out-a", 0)],
            vec![
                fact("win-home", "out-a", 0),
                detached_fact("win-fs", "out-a", "surf-fs", 100),
            ],
            vec![native_row("out-a", &["n-home"], "n-home")],
        ),
    );
    assert!(
        pager_detached(&reply, "out-a").is_empty(),
        "a homed peer on the exact surface suppresses the unhomed slot"
    );
    assert!(
        engine.world.detached_stamp.is_none() && engine.world.detached_witnesses.is_empty(),
        "the held output withholds the whole capture: no stamp, no published witness"
    );
    let stamp = stamp_of(&reply);
    let (_, dispositions) = accepted_with_dispositions(
        &mut engine,
        &click_report(
            2,
            vec![
                fact("win-home", "out-a", 0),
                detached_fact("win-fs", "out-a", "surf-fs", 100),
            ],
            vec![native_row("out-a", &["n-home"], "n-home")],
            destination().surface,
            &stamp,
            vec![screen("out-a", 0)],
        ),
    );
    assert_eq!(
        disposition_for(&dispositions, 2),
        &CommandDisposition::Refused(CommandRejectKind::StaleRenderTarget),
        "no published stamp or witness covers the suppressed surface, so its click is stale: {dispositions:?}"
    );
    assert!(view_flights(&engine).is_empty());
}

#[test]
fn native_exit_of_last_peer_removes_slot_and_old_stamp_click_refuses() {
    let mut engine = make_engine(true);
    let born = born_unhomed(&mut engine);
    let born_stamp = stamp_of(&born);
    let (away, _) = accepted_with_dispositions(
        &mut engine,
        &obs_report(
            2,
            vec![screen("out-a", 0)],
            vec![fact("win-home", "out-a", 0), fact("win-fs", "out-a", 100)],
            vec![native_row("out-a", &["n-home"], "n-home")],
        ),
    );
    assert!(
        pager_detached(&away, "out-a").is_empty(),
        "the slot retires with the last detached peer"
    );
    let (_, dispositions) = accepted_with_dispositions(
        &mut engine,
        &click_report(
            3,
            vec![fact("win-home", "out-a", 0), fact("win-fs", "out-a", 100)],
            vec![native_row("out-a", &["n-home"], "n-home")],
            destination().surface,
            &born_stamp,
            vec![screen("out-a", 0)],
        ),
    );
    assert_eq!(
        disposition_for(&dispositions, 3),
        &CommandDisposition::Refused(CommandRejectKind::StaleRenderTarget),
        "the retired stamp no longer matches the retained publication: {dispositions:?}"
    );
    assert!(view_flights(&engine).is_empty());
}

#[test]
fn ineligible_surface_on_sibling_output_does_not_suppress_valid_slot() {
    let mut engine = make_engine(true);
    seed_anchor(&mut engine);
    ring(&mut engine, "out-b", &["ws-b"]);
    view(&mut engine, "out-b", "ws-b");
    native_binding(&mut engine, "out-b", "n-b", "ws-b");
    let mut held_b = detached_fact("win-fs-b", "out-b", "surf-b", 100);
    held_b.minimized = Some(true);
    let held_b_click = held_b.clone();
    let (reply, _) = accepted_with_dispositions(
        &mut engine,
        &obs_report(
            1,
            vec![screen("out-a", 0), screen("out-b", 0)],
            vec![detached_fact("win-fs", "out-a", "surf-fs", 100), held_b],
            vec![
                detached_row("out-a", &[], "surf-fs"),
                native_row("out-b", &["n-b"], "n-b"),
            ],
        ),
    );
    let valid = pager_detached(&reply, "out-a");
    assert_eq!(
        valid.len(),
        1,
        "the proven sibling slot survives: {valid:?}"
    );
    assert!(valid[0].current);
    assert!(
        pager_detached(&reply, "out-b").is_empty(),
        "the ineligible surface on the sibling output is known-empty"
    );
    assert!(
        engine.world.detached_stamp.is_some()
            && engine
                .world
                .detached_witnesses
                .contains_key(&destination().surface)
            && !engine
                .world
                .detached_witnesses
                .contains_key(&detached_ref("out-b", "surf-b")),
        "stamp and sibling witness retained; no witness for the ineligible surface"
    );
    let stamp = stamp_of(&reply);
    let (_, dispositions) = accepted_with_dispositions(
        &mut engine,
        &click_report(
            2,
            vec![
                detached_fact("win-fs", "out-a", "surf-fs", 100),
                held_b_click,
            ],
            vec![
                detached_row("out-a", &[], "surf-fs"),
                native_row("out-b", &["n-b"], "n-b"),
            ],
            destination().surface,
            &stamp,
            vec![screen("out-a", 0), screen("out-b", 0)],
        ),
    );
    assert_eq!(
        disposition_for(&dispositions, 2),
        &CommandDisposition::RedundantDetached(destination()),
        "the surviving sibling slot stays clickable: {dispositions:?}"
    );
    assert!(view_flights(&engine).is_empty());
}

#[test]
fn published_witness_and_source_fences_reject_closed_reused_new_and_drifted_surfaces() {
    // Closed published witness: capture froze win-a (smallest of win-a/win-b);
    // a click observation where win-a is gone and only win-b remains must
    // not retarget the same surface id to the surviving lifetime.
    let mut engine = make_engine(true);
    seed_anchor(&mut engine);
    let (born, _) = accepted_with_dispositions(
        &mut engine,
        &obs_report(
            1,
            vec![screen("out-a", 0)],
            vec![
                detached_fact("win-b", "out-a", "surf-fs", 100),
                detached_fact("win-a", "out-a", "surf-fs", 200),
            ],
            vec![detached_row("out-a", &[], "surf-fs")],
        ),
    );
    let stamp = stamp_of(&born);
    let (_, dispositions) = accepted_with_dispositions(
        &mut engine,
        &click_report(
            2,
            vec![detached_fact("win-b", "out-a", "surf-fs", 100)],
            vec![detached_row("out-a", &[], "surf-fs")],
            destination().surface,
            &stamp,
            vec![screen("out-a", 0)],
        ),
    );
    assert_eq!(
        disposition_for(&dispositions, 2),
        &CommandDisposition::Refused(CommandRejectKind::StaleRenderTarget),
        "a closed published witness refuses stale: {dispositions:?}"
    );
    assert!(view_flights(&engine).is_empty());

    // Reused surface id under a new lifetime: the published witness is
    // gone and a different lifetime now owns the exact opaque surface.
    let mut engine = make_engine(true);
    let born = born_unhomed(&mut engine);
    let stamp = stamp_of(&born);
    let (_, dispositions) = accepted_with_dispositions(
        &mut engine,
        &click_report(
            2,
            vec![detached_fact("win-new", "out-a", "surf-fs", 100)],
            vec![detached_row("out-a", &[], "surf-fs")],
            destination().surface,
            &stamp,
            vec![screen("out-a", 0)],
        ),
    );
    assert_eq!(
        disposition_for(&dispositions, 2),
        &CommandDisposition::Refused(CommandRejectKind::StaleRenderTarget),
        "a reused surface id under a new lifetime refuses stale: {dispositions:?}"
    );
    assert!(view_flights(&engine).is_empty());

    // Newly appeared surface: proven fresh, but never projected under
    // the clicked stamp, so it retains no published witness.
    let mut engine = make_engine(true);
    let born = born_unhomed(&mut engine);
    let stamp = stamp_of(&born);
    let (_, dispositions) = accepted_with_dispositions(
        &mut engine,
        &click_report(
            2,
            vec![
                detached_fact("win-fs", "out-a", "surf-fs", 100),
                detached_fact("win-new", "out-a", "surf-new", 200),
            ],
            vec![detached_row("out-a", &[], "surf-fs")],
            detached_ref("out-a", "surf-new"),
            &stamp,
            vec![screen("out-a", 0)],
        ),
    );
    assert_eq!(
        disposition_for(&dispositions, 2),
        &CommandDisposition::Refused(CommandRejectKind::StaleRenderTarget),
        "a newly appeared surface refuses stale: {dispositions:?}"
    );
    assert!(view_flights(&engine).is_empty());

    // Source drift away-to-current: published while the desktop was the
    // physical source; the fresh capture already switched to the
    // detached surface. The exact-source fence refuses stale.
    let mut engine = make_engine(true);
    let away = away_unhomed(&mut engine);
    let stamp = stamp_of(&away);
    let (_, dispositions) = accepted_with_dispositions(
        &mut engine,
        &click_report(
            3,
            vec![
                fact("win-home", "out-a", 0),
                detached_fact("win-fs", "out-a", "surf-fs", 100),
            ],
            vec![detached_row("out-a", &[], "surf-fs")],
            destination().surface,
            &stamp,
            vec![screen("out-a", 0)],
        ),
    );
    assert_eq!(
        disposition_for(&dispositions, 3),
        &CommandDisposition::Refused(CommandRejectKind::StaleRenderTarget),
        "a native switch during fresh capture refuses stale: {dispositions:?}"
    );
    assert!(view_flights(&engine).is_empty());

    // Source drift current-to-away: published while detached current;
    // the fresh capture shows a desktop current instead.
    let mut engine = make_engine(true);
    let born = born_unhomed(&mut engine);
    let stamp = stamp_of(&born);
    let (_, dispositions) = accepted_with_dispositions(
        &mut engine,
        &click_report(
            2,
            vec![
                fact("win-home", "out-a", 0),
                detached_fact("win-fs", "out-a", "surf-fs", 100),
            ],
            vec![native_row("out-a", &["n-home"], "n-home")],
            destination().surface,
            &stamp,
            vec![screen("out-a", 0)],
        ),
    );
    assert_eq!(
        disposition_for(&dispositions, 2),
        &CommandDisposition::Refused(CommandRejectKind::StaleRenderTarget),
        "a desktop takeover during fresh capture refuses stale: {dispositions:?}"
    );
    assert!(view_flights(&engine).is_empty());
}

#[test]
fn closed_or_held_peer_suppresses_the_pager_slot() {
    let mut engine = make_engine(true);
    drop(born_unhomed(&mut engine));
    let mut closed_report = obs_report(
        2,
        vec![screen("out-a", 0)],
        Vec::new(),
        vec![detached_row("out-a", &[], "surf-fs")],
    );
    closed_report.closed.push(WindowId("win-fs".to_owned()));
    let (reply, _) = accepted_with_dispositions(&mut engine, &closed_report);
    assert!(
        pager_detached(&reply, "out-a").is_empty(),
        "a closed peer suppresses its slot"
    );

    let mut engine = make_engine(true);
    drop(born_unhomed(&mut engine));
    let mut held = detached_fact("win-fs", "out-a", "surf-fs", 100);
    held.minimized = Some(true);
    let (reply, _) = accepted_with_dispositions(
        &mut engine,
        &obs_report(
            2,
            vec![screen("out-a", 0)],
            vec![held],
            vec![detached_row("out-a", &[], "surf-fs")],
        ),
    );
    assert!(
        pager_detached(&reply, "out-a").is_empty(),
        "a held (minimized) peer suppresses its slot"
    );
}

#[test]
fn multi_peer_surface_freezes_the_smallest_member_as_witness() {
    let mut engine = make_engine(true);
    seed_anchor(&mut engine);
    let (born, _) = accepted_with_dispositions(
        &mut engine,
        &obs_report(
            1,
            vec![screen("out-a", 0)],
            vec![
                detached_fact("win-b", "out-a", "surf-fs", 100),
                detached_fact("win-a", "out-a", "surf-fs", 200),
            ],
            vec![detached_row("out-a", &[], "surf-fs")],
        ),
    );
    assert_eq!(
        pager_detached(&born, "out-a").len(),
        1,
        "both peers are proven, so the slot projects"
    );
    let stamp = stamp_of(&born);
    let (_, dispositions) = accepted_with_dispositions(
        &mut engine,
        &click_report(
            2,
            vec![
                detached_fact("win-b", "out-a", "surf-fs", 100),
                detached_fact("win-a", "out-a", "surf-fs", 200),
            ],
            vec![detached_row("out-a", &[], "surf-fs")],
            destination().surface,
            &stamp,
            vec![screen("out-a", 0)],
        ),
    );
    match disposition_for(&dispositions, 2) {
        CommandDisposition::RedundantDetached(dest) => {
            assert_eq!(
                dest.member,
                WindowId("win-a".to_owned()),
                "the smallest member is the stable settlement witness"
            );
        }
        other => panic!("expected redundant detached, got {other:?}"),
    }

    // Away click freezes the same witness into the View flight.
    let mut engine = make_engine(true);
    seed_anchor(&mut engine);
    drop(accepted_with_dispositions(
        &mut engine,
        &obs_report(
            1,
            vec![screen("out-a", 0)],
            vec![
                detached_fact("win-b", "out-a", "surf-fs", 100),
                detached_fact("win-a", "out-a", "surf-fs", 200),
            ],
            vec![detached_row("out-a", &[], "surf-fs")],
        ),
    ));
    let (away, _) = accepted_with_dispositions(
        &mut engine,
        &obs_report(
            2,
            vec![screen("out-a", 0)],
            vec![
                fact("win-home", "out-a", 0),
                detached_fact("win-b", "out-a", "surf-fs", 100),
                detached_fact("win-a", "out-a", "surf-fs", 200),
            ],
            vec![native_row("out-a", &["n-home"], "n-home")],
        ),
    );
    let stamp = stamp_of(&away);
    drop(accepted_with_dispositions(
        &mut engine,
        &click_report(
            3,
            vec![
                fact("win-home", "out-a", 0),
                detached_fact("win-b", "out-a", "surf-fs", 100),
                detached_fact("win-a", "out-a", "surf-fs", 200),
            ],
            vec![native_row("out-a", &["n-home"], "n-home")],
            destination().surface,
            &stamp,
            vec![screen("out-a", 0)],
        ),
    ));
    let flights = view_flights(&engine);
    assert_eq!(flights.len(), 1, "one away flight: {flights:?}");
    assert_eq!(
        flights[0]
            .detached_destination
            .as_ref()
            .map(|dest| dest.member.clone()),
        Some(WindowId("win-a".to_owned())),
        "the flight freezes the smallest member witness"
    );
}

#[test]
fn proves_bound_desktop_return_proves_unhomed_source_beside_bound_desktop() {
    let mut engine = make_engine(true);
    seed_anchor(&mut engine);
    accepted(
        &mut engine,
        &obs_report(
            1,
            vec![screen("out-a", 0)],
            vec![detached_fact("win-fs", "out-a", "surf-fs", 100)],
            vec![detached_row("out-a", &["n-home"], "surf-fs")],
        ),
    );
    let staged = engine.world.staged.clone();
    assert!(
        crate::world_unhomed_fullscreen::proves_bound_desktop_return(
            &staged,
            &engine.world.workspace,
            &destination().surface,
            "n-home",
        ),
        "a detached-current unhomed source beside a bound desktop proves"
    );
    accepted(
        &mut engine,
        &obs_report(
            2,
            vec![screen("out-a", 0)],
            vec![detached_fact("win-fs", "out-a", "surf-fs", 100)],
            vec![detached_row("out-a", &[], "surf-fs")],
        ),
    );
    let staged = engine.world.staged.clone();
    assert!(
        !crate::world_unhomed_fullscreen::proves_bound_desktop_return(
            &staged,
            &engine.world.workspace,
            &destination().surface,
            "n-home",
        ),
        "without the bound desktop in native order nothing proves"
    );
}

#[test]
fn capability_false_engine_never_projects_slots_or_stamp() {
    let mut engine = make_engine(false);
    let reply = born_unhomed(&mut engine);
    assert!(
        pager_detached(&reply, "out-a").is_empty(),
        "without the detached capability no slot projects"
    );
    assert!(engine.world.detached_stamp.is_none());
    let stamp = stamp_of(&reply);
    let (_, dispositions) = accepted_with_dispositions(
        &mut engine,
        &click_report(
            2,
            vec![detached_fact("win-fs", "out-a", "surf-fs", 100)],
            vec![detached_row("out-a", &[], "surf-fs")],
            destination().surface,
            &stamp,
            vec![screen("out-a", 0)],
        ),
    );
    assert_eq!(
        disposition_for(&dispositions, 2),
        &CommandDisposition::Refused(CommandRejectKind::ViewTargetUnknown),
        "without the capability the detached target is unknown: {dispositions:?}"
    );
    assert!(view_flights(&engine).is_empty());
}

fn panel_screen(output: &str, x: i32, serial: &str) -> ScreenReport {
    ScreenReport {
        output: out(output),
        full_rect: Some(crate::world_v4_support_tests::rect(x, 0, 800, 600)),
        work_area: Some(crate::world_v4_support_tests::rect(x, 0, 800, 560)),
        complete: true,
        scale: 1.0,
        identity: crate::world_report::OutputIdentity {
            manufacturer: Some("Acme".to_owned()),
            model: Some("Panel".to_owned()),
            serial: Some(serial.to_owned()),
            connector: Some(format!("DP-{serial}")),
        },
    }
}

fn bound_fact(window: &str, output: &str, native: &str, x: i32) -> WindowFact {
    WindowFact {
        native_workspace: NativeWorkspaceFact::Value(native.to_owned()),
        ..fact(window, output, x)
    }
}

fn seed_two_displays(engine: &mut WorldEngine) {
    ring(engine, "out-a", &["ws-home"]);
    view(engine, "out-a", "ws-home");
    native_binding(engine, "out-a", "n-home", "ws-home");
    ring(engine, "out-b", &["ws-b"]);
    view(engine, "out-b", "ws-b");
    native_binding(engine, "out-b", "n-b", "ws-b");
    member(engine, "win-a1", "out-a", "ws-home");
    member(engine, "win-b1", "out-b", "ws-b");
}

fn detached_view_ops(engine: &WorldEngine) -> Vec<String> {
    engine
        .world
        .settlement
        .retained
        .iter()
        .filter(|retained| {
            matches!(retained.target.kind, TransferKind::View)
                && retained.detached_destination.is_some()
        })
        .map(|retained| retained.target.operation_id.clone())
        .collect()
}

/// Reports 1-5 of the anchor-leave scene: a live unhomed detached
/// flight anchored on displaced ws-b, returning its op ids.
fn seed_unhomed_detached_flight() -> (WorldEngine, Vec<String>) {
    let mut engine = make_engine(true);
    seed_two_displays(&mut engine);
    // Report 1: boot both displays so the disconnect snapshot records
    // out-b's panel identity for the physical return.
    accepted(
        &mut engine,
        &obs_report(
            1,
            vec![
                panel_screen("out-a", 0, "serial-a"),
                panel_screen("out-b", 800, "serial-b"),
            ],
            vec![
                bound_fact("win-a1", "out-a", "n-home", 8),
                bound_fact("win-b1", "out-b", "n-b", 60),
            ],
            vec![
                native_row("out-a", &["n-home"], "n-home"),
                native_row("out-b", &["n-b"], "n-b"),
            ],
        ),
    );
    // Report 2: out-b disconnects; ws-b is displaced onto out-a.
    accepted(
        &mut engine,
        &obs_report(
            2,
            vec![panel_screen("out-a", 0, "serial-a")],
            vec![
                bound_fact("win-a1", "out-a", "n-home", 8),
                bound_fact("win-b1", "out-a", "n-home", 60),
            ],
            vec![native_row("out-a", &["n-home"], "n-home")],
        ),
    );
    assert!(
        engine.world.workspace.displaced.contains_key("out-b"),
        "setup: out-b is displaced after the disconnect"
    );
    // Report 3: select the displaced ws-b on the survivor, so the
    // detached click anchors on ws-b.
    let mut select = report(
        3,
        3,
        vec![panel_screen("out-a", 0, "serial-a")],
        vec![
            bound_fact("win-a1", "out-a", "n-home", 8),
            bound_fact("win-b1", "out-a", "n-home", 60),
            detached_fact("win-fs", "out-a", "surf-fs", 116),
        ],
        Some(3),
        Some(WorldCommand::SelectWorkspace {
            output: out("out-a"),
            workspace: crate::directional::WorkspaceId("ws-b".to_owned()),
        }),
    );
    select.native = vec![detached_row("out-a", &["n-home"], "surf-fs")];
    let _reply = accepted(&mut engine, &select);
    // Report 4: the surface goes away (a desktop is current), rendering
    // the away slot the click stamps against.
    let away_reply = accepted(
        &mut engine,
        &obs_report(
            4,
            vec![panel_screen("out-a", 0, "serial-a")],
            vec![
                bound_fact("win-a1", "out-a", "n-home", 8),
                bound_fact("win-b1", "out-a", "n-home", 60),
                detached_fact("win-fs", "out-a", "surf-fs", 116),
            ],
            vec![native_row("out-a", &["n-home"], "n-home")],
        ),
    );
    let slots = pager_detached(&away_reply, "out-a");
    assert_eq!(slots.len(), 1, "setup: the away slot renders: {slots:?}");
    assert!(!slots[0].current, "setup: the slot is away");
    assert_eq!(
        engine.logical_view("out-a"),
        Some("ws-b".to_owned()),
        "setup: the click anchor is the displaced ws-b"
    );
    // Report 5: click the unhomed detached fullscreen.
    let stamp = stamp_of(&away_reply);
    let mut click = click_report(
        5,
        vec![
            bound_fact("win-a1", "out-a", "n-home", 8),
            bound_fact("win-b1", "out-a", "n-home", 60),
            detached_fact("win-fs", "out-a", "surf-fs", 116),
        ],
        vec![native_row("out-a", &["n-home"], "n-home")],
        detached_ref("out-a", "surf-fs"),
        &stamp,
        vec![panel_screen("out-a", 0, "serial-a")],
    );
    click.native = vec![native_row("out-a", &["n-home"], "n-home")];
    let (_click_reply, click_dispositions) = accepted_with_dispositions(&mut engine, &click);
    assert_eq!(
        disposition_for(&click_dispositions, 5),
        &CommandDisposition::Executed(None),
        "setup: the away click executes: {click_dispositions:?}"
    );
    let ops = detached_view_ops(&engine);
    assert_eq!(ops.len(), 1, "setup: the click retains one detached View");
    (engine, ops)
}

#[test]
fn reclaimed_prune_keeps_unhomed_detached_view_when_anchor_leaves_display() {
    let (mut engine, ops) = seed_unhomed_detached_flight();
    // Report 6: out-b returns; ws-b leaves out-a's ring.
    accepted(
        &mut engine,
        &obs_report(
            6,
            vec![
                panel_screen("out-a", 0, "serial-a"),
                panel_screen("out-b", 800, "serial-b"),
            ],
            vec![
                bound_fact("win-a1", "out-a", "n-home", 8),
                bound_fact("win-b1", "out-b", "n-b", 60),
                detached_fact("win-fs", "out-a", "surf-fs", 116),
            ],
            vec![
                native_row("out-a", &["n-home"], "n-home"),
                native_row("out-b", &["n-b"], "n-b"),
            ],
        ),
    );
    assert_eq!(
        detached_view_ops(&engine),
        ops,
        "the unhomed detached View survives its anchor leaving the display"
    );
}

#[test]
fn reclaimed_prune_drops_homed_detached_view_when_anchor_leaves_display() {
    let mut engine = make_engine(true);
    seed_two_displays(&mut engine);
    // Report 1: boot both displays so the disconnect snapshot records
    // out-b's panel identity for the physical return.
    let mut report1 = obs_report(
        1,
        vec![
            panel_screen("out-a", 0, "serial-a"),
            panel_screen("out-b", 800, "serial-b"),
        ],
        vec![
            bound_fact("win-a1", "out-a", "n-home", 8),
            bound_fact("win-b1", "out-b", "n-b", 60),
            bound_fact("win-fs", "out-b", "n-b", 116),
        ],
        vec![
            native_row("out-a", &["n-home"], "n-home"),
            native_row("out-b", &["n-b"], "n-b"),
        ],
    );
    report1.focused_global = "win-fs".to_owned();
    report1.foreground_known = true;
    accepted(&mut engine, &report1);
    // Report 2: out-b disconnects; ws-b is displaced onto out-a.
    accepted(
        &mut engine,
        &obs_report(
            2,
            vec![panel_screen("out-a", 0, "serial-a")],
            vec![
                bound_fact("win-a1", "out-a", "n-home", 8),
                bound_fact("win-b1", "out-a", "n-home", 60),
                detached_fact("win-fs", "out-a", "surf-fs", 116),
            ],
            vec![native_row("out-a", &["n-home"], "n-home")],
        ),
    );
    // Report 3: focus win-fs in the displaced scene (its surface is
    // away, ws-home shown); the focus records the displaced home as
    // the remembered selection member for ws-b.
    let mut focus_report = report(
        3,
        3,
        vec![panel_screen("out-a", 0, "serial-a")],
        vec![
            bound_fact("win-a1", "out-a", "n-home", 8),
            bound_fact("win-b1", "out-a", "n-home", 60),
            detached_fact("win-fs", "out-a", "surf-fs", 116),
        ],
        Some(3),
        Some(WorldCommand::Focus {
            window: crate::directional::WindowSubject::Window(WindowId("win-fs".to_owned())),
        }),
    );
    focus_report.native = vec![native_row("out-a", &["n-home"], "n-home")];
    let _focus_reply = accepted(&mut engine, &focus_report);
    assert!(
        engine
            .world
            .workspace
            .core_homing(&WindowId("win-fs".to_owned()))
            .is_some(),
        "setup: win-fs is a homed member of displaced ws-b"
    );
    // Report 4: select ws-b while its homed member's detached
    // surface is away; production freezes the homed detached
    // destination for the remembered member and retains the flight.
    let mut select = report(
        4,
        4,
        vec![panel_screen("out-a", 0, "serial-a")],
        vec![
            bound_fact("win-a1", "out-a", "n-home", 8),
            bound_fact("win-b1", "out-a", "n-home", 60),
            detached_fact("win-fs", "out-a", "surf-fs", 116),
        ],
        Some(4),
        Some(WorldCommand::SelectWorkspace {
            output: out("out-a"),
            workspace: crate::directional::WorkspaceId("ws-b".to_owned()),
        }),
    );
    select.native = vec![native_row("out-a", &["n-home"], "n-home")];
    let (_reply, dispositions) = accepted_with_dispositions(&mut engine, &select);
    assert_eq!(
        disposition_for(&dispositions, 4),
        &CommandDisposition::Executed(None),
        "setup: the homed detached select executes: {dispositions:?}"
    );
    assert_eq!(
        detached_view_ops(&engine).len(),
        1,
        "setup: the select retains one detached View"
    );
    assert!(
        engine.world.settlement.retained.iter().any(|retained| {
            retained
                .detached_destination
                .as_ref()
                .is_some_and(|destination| {
                    destination.member == WindowId("win-fs".to_owned())
                        && destination.surface == detached_ref("out-a", "surf-fs")
                })
        }),
        "setup: the retained flight targets the homed detached surface"
    );
    // Report 5: win-fs closes while ws-b is still anchored on out-a.
    let mut close_report = obs_report(
        5,
        vec![panel_screen("out-a", 0, "serial-a")],
        vec![
            bound_fact("win-a1", "out-a", "n-home", 8),
            bound_fact("win-b1", "out-a", "n-home", 60),
        ],
        vec![native_row("out-a", &["n-home"], "n-home")],
    );
    close_report.closed.push(WindowId("win-fs".to_owned()));
    accepted(&mut engine, &close_report);
    // Report 6: out-b returns; ws-b leaves out-a's ring. The dead
    // homed flight drops in this same report, with no extra report.
    accepted(
        &mut engine,
        &obs_report(
            6,
            vec![
                panel_screen("out-a", 0, "serial-a"),
                panel_screen("out-b", 800, "serial-b"),
            ],
            vec![
                bound_fact("win-a1", "out-a", "n-home", 8),
                bound_fact("win-b1", "out-b", "n-b", 60),
            ],
            vec![
                native_row("out-a", &["n-home"], "n-home"),
                native_row("out-b", &["n-b"], "n-b"),
            ],
        ),
    );
    assert!(
        detached_view_ops(&engine).is_empty(),
        "the homed detached View drops in the same report its anchor leaves"
    );
}

#[test]
fn reclaimed_prune_drops_unhomed_detached_view_when_member_exits_fullscreen_on_returning_display() {
    let (mut engine, _ops) = seed_unhomed_detached_flight();
    // Report 6: out-b returns and win-fs exits fullscreen onto it.
    accepted(
        &mut engine,
        &obs_report(
            6,
            vec![
                panel_screen("out-a", 0, "serial-a"),
                panel_screen("out-b", 800, "serial-b"),
            ],
            vec![
                bound_fact("win-a1", "out-a", "n-home", 8),
                bound_fact("win-b1", "out-b", "n-b", 60),
                bound_fact("win-fs", "out-b", "n-b", 116),
            ],
            vec![
                native_row("out-a", &["n-home"], "n-home"),
                native_row("out-b", &["n-b"], "n-b"),
            ],
        ),
    );
    assert!(
        detached_view_ops(&engine).is_empty(),
        "unhomed flight drops in the same report its member exits fullscreen elsewhere"
    );
}

#[test]
fn reclaimed_prune_drops_unhomed_detached_view_when_member_closes_at_anchor_leave() {
    let (mut engine, _ops) = seed_unhomed_detached_flight();
    // Report 6: out-b returns; win-fs is absent on a complete
    // inventory (proven close) as its anchor leaves out-a.
    accepted(
        &mut engine,
        &obs_report(
            6,
            vec![
                panel_screen("out-a", 0, "serial-a"),
                panel_screen("out-b", 800, "serial-b"),
            ],
            vec![
                bound_fact("win-a1", "out-a", "n-home", 8),
                bound_fact("win-b1", "out-b", "n-b", 60),
            ],
            vec![
                native_row("out-a", &["n-home"], "n-home"),
                native_row("out-b", &["n-b"], "n-b"),
            ],
        ),
    );
    assert!(
        detached_view_ops(&engine).is_empty(),
        "unhomed flight drops when its member closes as the anchor leaves"
    );
}

#[test]
fn reclaimed_prune_drops_unhomed_detached_view_when_member_moves_surface() {
    let (mut engine, _ops) = seed_unhomed_detached_flight();
    // Report 6: out-b returns; win-fs now rides a different detached
    // surface on out-a, so the retained surface is gone.
    accepted(
        &mut engine,
        &obs_report(
            6,
            vec![
                panel_screen("out-a", 0, "serial-a"),
                panel_screen("out-b", 800, "serial-b"),
            ],
            vec![
                bound_fact("win-a1", "out-a", "n-home", 8),
                bound_fact("win-b1", "out-b", "n-b", 60),
                detached_fact("win-fs", "out-a", "surf-other", 116),
            ],
            vec![
                native_row("out-a", &["n-home"], "n-home"),
                native_row("out-b", &["n-b"], "n-b"),
            ],
        ),
    );
    assert!(
        detached_view_ops(&engine).is_empty(),
        "unhomed flight drops when its member moves to another surface"
    );
}

#[test]
fn reclaimed_prune_keeps_unhomed_detached_view_for_held_member_at_anchor_leave() {
    let (mut engine, ops) = seed_unhomed_detached_flight();
    // Report 6: out-b returns, but the inventory is incomplete and
    // win-fs has no fact: the member is held, not proven gone.
    let mut report6 = obs_report(
        6,
        vec![
            panel_screen("out-a", 0, "serial-a"),
            panel_screen("out-b", 800, "serial-b"),
        ],
        vec![
            bound_fact("win-a1", "out-a", "n-home", 8),
            bound_fact("win-b1", "out-b", "n-b", 60),
        ],
        vec![
            native_row("out-a", &["n-home"], "n-home"),
            native_row("out-b", &["n-b"], "n-b"),
        ],
    );
    report6.inventory_complete = false;
    accepted(&mut engine, &report6);
    assert_eq!(
        detached_view_ops(&engine),
        ops,
        "unhomed flight survives while its member is only held (unreadable inventory)"
    );
}

#[test]
fn reclaimed_prune_keeps_unhomed_detached_view_for_unreadable_member_fact() {
    let (mut engine, ops) = seed_unhomed_detached_flight();
    // Report 6: out-b returns; win-fs carries an unreadable fact (no
    // output, native workspace, or surface readable), so the flight
    // cannot be proven dead.
    let mut unreadable = fact("win-fs", "out-a", 116);
    unreadable.output = None;
    unreadable.fullscreen = None;
    unreadable.native_workspace = NativeWorkspaceFact::Omitted;
    accepted(
        &mut engine,
        &obs_report(
            6,
            vec![
                panel_screen("out-a", 0, "serial-a"),
                panel_screen("out-b", 800, "serial-b"),
            ],
            vec![
                bound_fact("win-a1", "out-a", "n-home", 8),
                bound_fact("win-b1", "out-b", "n-b", 60),
                unreadable,
            ],
            vec![
                native_row("out-a", &["n-home"], "n-home"),
                native_row("out-b", &["n-b"], "n-b"),
            ],
        ),
    );
    assert_eq!(
        detached_view_ops(&engine),
        ops,
        "unhomed flight survives while its member fact is unreadable"
    );
}
