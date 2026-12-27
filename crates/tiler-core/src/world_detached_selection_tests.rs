//! Detached fullscreen return: grant eligibility, exact/redundant
//! selection, per-output settlement, lost-output termination, and the
//! typed physical view sampler.
//!
//! Every report is staged through the real v4 intake. Retained joins
//! (mapping, views, membership, native bindings) are seeded directly
//! because the accepted-run domain assembly is not a test seam; the
//! classification, native and attempt lanes under test come from the real
//! capture.

use std::collections::BTreeMap;

use crate::connection::{HostCapabilities, NativeSelectorScope, RawSettingValue};
use crate::directional::{OutputId, WindowId};
use crate::session::DomainKey;
use crate::world_commands::SelectionTarget;
use crate::world_engine::{SelectionResolution, WorldEngine, WorldOutcome};
use crate::world_members::MemberState;
use crate::world_report::{
    AuthorityScope, BatchedCommand, CommandDisposition, DetachedDestination, DetachedRef,
    FrameSetter, HeldNativeRow, HeldScreenRow, HeldWindowRow, NativeObservation, NativeOccupancy,
    NativeWorkspaceFact, RowDiagnostic, RowDiagnosticKind, RowDiagnosticLane, TransferKind,
    ViewAttempt, ViewRef, WindowFact, WorldCommand, WorldReportV4,
};
use crate::world_v4_support_tests::{
    accepted, accepted_with_dispositions, accepted_with_scratch, fact, report, screen,
};

fn detached_caps() -> HostCapabilities {
    HostCapabilities {
        host_owned: true,
        native_sticky: true,
        maximize: true,
        fullscreen: true,
        detached_fullscreen_view: true,
        ..HostCapabilities::default()
    }
}

fn detached_engine(shared: bool) -> WorldEngine {
    let values = if shared {
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("shared".to_owned()),
        )]
    } else {
        Vec::new()
    };
    WorldEngine::new_test_bound_with_initial_settings("gen-1", "adapter-1", detached_caps(), values)
        .expect("generation")
}

/// Host-owned engine with the detached fullscreen view capability toggled
/// independently, for Desktop-only redundant-select parity.
fn desktop_engine(detached: bool, shared: bool) -> WorldEngine {
    let values = if shared {
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("shared".to_owned()),
        )]
    } else {
        Vec::new()
    };
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            detached_fullscreen_view: detached,
            ..detached_caps()
        },
        values,
    )
    .expect("generation")
}

fn select(output: &str, workspace: &str) -> WorldCommand {
    WorldCommand::SelectWorkspace {
        output: out(output),
        workspace: crate::directional::WorkspaceId(workspace.to_owned()),
    }
}

fn global_unique_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        detached_caps(),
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

fn gap_row(output: &str, order: &[&str]) -> NativeObservation {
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
        current_known: false,
        detached_current: None,
    }
}

fn command_report(
    seq: u64,
    screens: Vec<crate::world_report::ScreenReport>,
    windows: Vec<WindowFact>,
    native: Vec<NativeObservation>,
    output: &str,
    workspace: &str,
) -> WorldReportV4 {
    let mut report = report(
        seq,
        seq,
        screens,
        windows,
        Some(seq),
        Some(WorldCommand::SelectWorkspace {
            output: out(output),
            workspace: crate::directional::WorkspaceId(workspace.to_owned()),
        }),
    );
    report.native = native;
    report
}

fn observation_report(
    seq: u64,
    screens: Vec<crate::world_report::ScreenReport>,
    windows: Vec<WindowFact>,
    native: Vec<NativeObservation>,
) -> WorldReportV4 {
    let mut report = report(seq, seq, screens, windows, None, None);
    report.native = native;
    report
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

fn seed_home_scene(engine: &mut WorldEngine, current: &str) {
    ring(engine, "out-a", &["ws-home", "ws-away"]);
    view(engine, "out-a", current);
    native_binding(engine, "out-a", "n-home", "ws-home");
    native_binding(engine, "out-a", "n-away", "ws-away");
    member(engine, "win-home", "out-a", "ws-home");
    member(engine, "win-fs", "out-a", "ws-away");
    engine
        .world
        .focus
        .last_active_window
        .insert(key("out-a", "ws-away"), WindowId("win-fs".to_owned()));
}

fn home_windows() -> Vec<WindowFact> {
    vec![
        fact("win-home", "out-a", 0),
        detached_fact("win-fs", "out-a", "surf-away", 100),
    ]
}

#[test]
fn ordinary_select_emits_exact_detached_destination() {
    let mut engine = detached_engine(false);
    seed_home_scene(&mut engine, "ws-home");
    let reply = accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0)],
            home_windows(),
            vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
            "out-a",
            "ws-away",
        ),
    );
    let flights = view_flights(&engine);
    assert_eq!(flights.len(), 1, "one ordinary select flight: {flights:?}");
    let destination = flights[0]
        .detached_destination
        .clone()
        .expect("detached destination frozen");
    assert_eq!(destination.surface, detached_ref("out-a", "surf-away"));
    assert_eq!(destination.member, WindowId("win-fs".to_owned()));
    assert!(
        reply
            .transfers
            .iter()
            .any(|row| row.kind == TransferKind::View
                && row.detached_destination.as_ref() == Some(&destination)),
        "grant projects the frozen destination: {:?}",
        reply.transfers
    );
    assert!(
        reply.focus_request.is_none(),
        "a detached target is focusless: {:?}",
        reply.focus_request
    );
}

#[test]
fn exact_redundant_return_sends_no_view_and_no_focus() {
    let mut engine = detached_engine(false);
    seed_home_scene(&mut engine, "ws-away");
    let report = command_report(
        10,
        vec![screen("out-a", 0)],
        home_windows(),
        vec![detached_row("out-a", &["n-home", "n-away"], "surf-away")],
        "out-a",
        "ws-away",
    );
    let mut prepared_marker = None;
    let (outcome, _) = engine
        .handle_report_with_prepare(&report, &[], |candidate| {
            let exact = candidate
                .dispositions
                .iter()
                .find(|entry| entry.seq == 10)
                .expect("the exact redundant disposition is visible before adoption");
            match &exact.disposition {
                CommandDisposition::RedundantDetached(destination) => {
                    assert_eq!(destination.surface, detached_ref("out-a", "surf-away"));
                    assert_eq!(destination.member, WindowId("win-fs".to_owned()));
                    prepared_marker = Some(destination.clone());
                }
                other => panic!("expected redundant detached disposition, got {other:?}"),
            }
            assert!(
                candidate.dispositions.iter().all(|entry| entry.seq != 9),
                "only the command sequence with an exact no-op carries a redundant disposition"
            );
            Ok::<(), ()>(())
        })
        .expect("the exact redundant candidate prepares");
    let reply = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("expected accepted, got {other:?}"),
    };
    assert_eq!(
        prepared_marker,
        Some(DetachedDestination {
            surface: detached_ref("out-a", "surf-away"),
            member: WindowId("win-fs".to_owned()),
        }),
        "the pre-adoption marker names the exact frozen destination"
    );
    assert!(
        view_flights(&engine).is_empty(),
        "already exact detached current mints no View"
    );
    assert!(
        reply
            .transfers
            .iter()
            .all(|row| row.kind != TransferKind::View),
        "no view row: {:?}",
        reply.transfers
    );
    assert!(reply.focus_request.is_none(), "no focus is invented");
    assert!(
        engine.world.settlement.retained_selection.is_empty(),
        "no binding freezes for a proven redundant no-op"
    );
    let (_, next_dispositions) = accepted_with_dispositions(
        &mut engine,
        &observation_report(
            11,
            vec![screen("out-a", 0)],
            home_windows(),
            vec![detached_row("out-a", &["n-home", "n-away"], "surf-away")],
        ),
    );
    assert!(
        next_dispositions.iter().all(|entry| entry.seq != 10
            && !matches!(entry.disposition, CommandDisposition::RedundantDetached(_))),
        "a later observation-only report carries no redundant disposition: {next_dispositions:?}"
    );
}

#[test]
fn detached_exact_previous_keeps_published_desktop_predecessor() {
    for shared in [false, true] {
        let mut engine = detached_engine(shared);
        seed_home_scene(&mut engine, "ws-away");
        let screens = || vec![screen("out-a", 0)];
        let detached = || vec![detached_row("out-a", &["n-home", "n-away"], "surf-away")];
        let selected = accepted(
            &mut engine,
            &command_report(
                10,
                screens(),
                home_windows(),
                detached(),
                "out-a",
                "ws-home",
            ),
        );
        assert!(
            selected
                .transfers
                .iter()
                .any(|row| row.kind == TransferKind::View
                    && row.operation_id == "op-10"
                    && row.target_workspace == "ws-home"),
            "the Desktop select was published before Previous (shared={shared})"
        );

        let mut previous = report(
            11,
            11,
            screens(),
            home_windows(),
            Some(11),
            Some(WorldCommand::SelectPrevious {
                output: Some(out("out-a")),
            }),
        );
        previous.native = detached();
        let returned = accepted(&mut engine, &previous);
        let flight = returned
            .transfers
            .iter()
            .find(|row| row.kind == TransferKind::View && row.operation_id == "op-11")
            .expect("exact detached echo cannot discard a published predecessor");
        assert_eq!(flight.target_workspace, "ws-away");
        if shared {
            assert!(
                flight.detached_destination.is_none(),
                "Shared Previous selects ordinary Desktop, never a detached destination"
            );
        } else {
            assert_eq!(
                flight
                    .detached_destination
                    .as_ref()
                    .map(|dest| &dest.surface),
                Some(&detached_ref("out-a", "surf-away"))
            );
            assert!(returned.focus_request.is_none());
        }

        let mut late = observation_report(
            12,
            screens(),
            home_windows(),
            vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
        );
        let source = ViewRef::Detached(detached_ref("out-a", "surf-away"));
        late.view_attempts.push(ViewAttempt {
            operation_id: "op-10".to_owned(),
            target_output: out("out-a"),
            target_workspace: "ws-home".to_owned(),
            disposition: FrameSetter::Accepted,
            pre: Some(source.clone()),
            post: Some(ViewRef::Native {
                output: out("out-a"),
                workspace: crate::ids::NativeWorkspaceId::parse("n-home").expect("native home"),
            }),
            baseline: Some(source),
            attempt_ms: 10,
            post_member: None,
        });
        let after_late = accepted(&mut engine, &late);
        assert!(
            after_late
                .transfers
                .iter()
                .any(|row| row.kind == TransferKind::View
                    && row.operation_id == "op-11"
                    && row.target_workspace == "ws-away"
                    && !row.held),
            "the older arrival must reconcile without displacing the return (shared={shared})"
        );
        assert_eq!(
            engine
                .world
                .workspace
                .views
                .get("out-a")
                .map(String::as_str),
            Some("ws-away"),
            "the older Desktop arrival is not external selection"
        );
    }
}

#[test]
fn same_home_gap_never_becomes_a_desktop_fallback_write() {
    let mut engine = detached_engine(false);
    ring(&mut engine, "out-a", &["ws-home", "ws-away"]);
    view(&mut engine, "out-a", "ws-away");
    native_binding(&mut engine, "out-a", "n-home", "ws-home");
    native_binding(&mut engine, "out-a", "n-away", "ws-away");
    member(&mut engine, "win-home", "out-a", "ws-away");
    let (reply, dispositions) = accepted_with_dispositions(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0)],
            vec![fact("win-home", "out-a", 0)],
            vec![gap_row("out-a", &["n-home", "n-away"])],
            "out-a",
            "ws-away",
        ),
    );
    assert!(
        view_flights(&engine).is_empty(),
        "same-home read gap mints no Desktop fallback"
    );
    assert!(reply.focus_request.is_none());
    assert!(
        dispositions
            .iter()
            .all(|entry| !matches!(entry.disposition, CommandDisposition::RedundantDetached(_))),
        "a read gap is never a redundant detached disposition: {dispositions:?}"
    );
}

#[test]
fn settlement_branch_a_exact_current_proves_and_gap_holds() {
    // Exact fresh detached current plus the grounded member proves the
    // focusless binding (the flight is expected to still exist at proof).
    let mut engine = detached_engine(false);
    seed_home_scene(&mut engine, "ws-home");
    let _ = accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0)],
            home_windows(),
            vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
            "out-a",
            "ws-away",
        ),
    );
    let proof = accepted(
        &mut engine,
        &observation_report(
            11,
            vec![screen("out-a", 0)],
            home_windows(),
            vec![detached_row("out-a", &["n-home", "n-away"], "surf-away")],
        ),
    );
    assert_eq!(proof.switch_settled.len(), 1, "Branch A proves: {proof:?}");
    let event = &proof.switch_settled[0];
    assert_eq!(event.operation_id, "op-10");
    assert_eq!(event.outcome, crate::world_report::SwitchOutcome::Complete);
    assert_eq!(event.focus, crate::world_report::SwitchFocus::Unproven);
    assert!(
        view_flights(&engine).is_empty(),
        "terminal retires the flight"
    );

    // A read gap is never a departure and never proof.
    let mut gap = detached_engine(false);
    seed_home_scene(&mut gap, "ws-home");
    let _ = accepted(
        &mut gap,
        &command_report(
            10,
            vec![screen("out-a", 0)],
            home_windows(),
            vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
            "out-a",
            "ws-away",
        ),
    );
    let held = accepted(
        &mut gap,
        &observation_report(
            11,
            vec![screen("out-a", 0)],
            home_windows(),
            vec![gap_row("out-a", &["n-home", "n-away"])],
        ),
    );
    assert!(held.switch_settled.is_empty(), "gap holds");
    assert_eq!(view_flights(&gap).len(), 1, "flight survives the gap");
    let binding = gap
        .world
        .settlement
        .retained_selection
        .get(&out("out-a"))
        .expect("binding pends");
    assert!(
        binding
            .view_targets
            .get(&out("out-a"))
            .is_some_and(|target| target.is_pending()),
        "detached target stays pending"
    );

    // Wrong surface and wrong member are also not proof.
    for (window, native, label) in [
        (
            "win-fs",
            detached_row("out-a", &["n-home", "n-away"], "surf-other"),
            "wrong surface",
        ),
        (
            "win-fs",
            detached_row("out-a", &["n-home", "n-away"], "surf-away"),
            "wrong member",
        ),
    ] {
        let mut wrong = detached_engine(false);
        seed_home_scene(&mut wrong, "ws-home");
        let _ = accepted(
            &mut wrong,
            &command_report(
                10,
                vec![screen("out-a", 0)],
                home_windows(),
                vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
                "out-a",
                "ws-away",
            ),
        );
        let mut windows = home_windows();
        if label == "wrong surface" {
            // Current names another surface while the frozen target (and
            // its member) still name surf-away.
        }
        windows[1] = if label == "wrong member" {
            detached_fact(window, "out-a", "surf-other", 100)
        } else {
            detached_fact(window, "out-a", "surf-away", 100)
        };
        let held = accepted(
            &mut wrong,
            &observation_report(11, vec![screen("out-a", 0)], windows, vec![native]),
        );
        assert!(held.switch_settled.is_empty(), "{label} holds");
        assert_eq!(view_flights(&wrong).len(), 1, "{label} keeps the flight");
    }
}

#[test]
fn settlement_branch_b_correlated_post_and_member_proves_only_exactly() {
    let select = |engine: &mut WorldEngine| {
        seed_home_scene(engine, "ws-home");
        let _ = accepted(
            engine,
            &command_report(
                10,
                vec![screen("out-a", 0)],
                home_windows(),
                vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
                "out-a",
                "ws-away",
            ),
        );
    };
    let attempt = |post_member: Option<&str>| ViewAttempt {
        operation_id: "op-10".to_owned(),
        target_output: out("out-a"),
        target_workspace: "ws-away".to_owned(),
        disposition: FrameSetter::Accepted,
        pre: None,
        post: Some(ViewRef::Detached(detached_ref("out-a", "surf-away"))),
        baseline: None,
        attempt_ms: 7,
        post_member: post_member.map(|window| WindowId(window.to_owned())),
    };

    let mut engine = detached_engine(false);
    select(&mut engine);
    let mut proof = observation_report(
        11,
        vec![screen("out-a", 0)],
        home_windows(),
        // Branch A must be false here: the Desktop is current.
        vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
    );
    proof.view_attempts = vec![attempt(Some("win-fs"))];
    let reply = accepted(&mut engine, &proof);
    assert_eq!(reply.switch_settled.len(), 1, "Branch B proves: {reply:?}");
    assert_eq!(
        reply.switch_settled[0].outcome,
        crate::world_report::SwitchOutcome::Complete
    );

    // A null or different postMember withholds proof.
    for (post_member, label) in [
        (None, "null postMember"),
        (Some("win-other"), "wrong member"),
    ] {
        let mut held_engine = detached_engine(false);
        select(&mut held_engine);
        let mut held_report = observation_report(
            11,
            vec![screen("out-a", 0)],
            home_windows(),
            vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
        );
        held_report.view_attempts = vec![attempt(post_member)];
        let reply = accepted(&mut held_engine, &held_report);
        assert!(reply.switch_settled.is_empty(), "{label} holds");
        assert_eq!(
            view_flights(&held_engine).len(),
            1,
            "{label} keeps the flight"
        );
    }
}

#[test]
fn shared_select_without_detached_capability_global_selector_retains_only_the_command_output() {
    // Global (all-outputs) selector: the host switches once, so only the
    // command output mints a View flight even though every output keeps
    // its proof obligation.
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            detached_fullscreen_view: false,
            native_selector_scope: NativeSelectorScope::AllOutputs,
            ..detached_caps()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("shared".to_owned()),
        )],
    )
    .expect("generation");
    for output in ["out-a", "out-b"] {
        ring(&mut engine, output, &["ws-home", "ws-away"]);
        view(&mut engine, output, "ws-home");
        native_binding(&mut engine, output, "n-home", "ws-home");
        native_binding(&mut engine, output, "n-away", "ws-away");
    }
    let _ = accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0), screen("out-b", 800)],
            Vec::new(),
            vec![
                native_row("out-a", &["n-home", "n-away"], "n-home"),
                native_row("out-b", &["n-home", "n-away"], "n-home"),
            ],
            "out-a",
            "ws-away",
        ),
    );
    let flights = view_flights(&engine);
    assert_eq!(flights.len(), 1);
    assert_eq!(flights[0].target.target_output, out("out-a"));
    assert!(flights[0].detached_destination.is_none());
    let binding = engine
        .world
        .settlement
        .retained_selection
        .get(&out("out-a"))
        .expect("shared command output keeps the binding");
    assert_eq!(
        binding.view_targets.keys().cloned().collect::<Vec<_>>(),
        vec![out("out-a"), out("out-b")],
        "capability-off shared selection keeps every output's proof obligation"
    );
    for output in ["out-a", "out-b"] {
        let target = binding
            .view_targets
            .get(&out(output))
            .expect("per-output proof target");
        assert!(
            target.detached_destination.is_none(),
            "{output} keeps a Desktop proof target"
        );
    }
    for output in ["out-a", "out-b"] {
        assert_eq!(
            engine.world.workspace.views.get(output).map(String::as_str),
            Some("ws-away")
        );
    }
}

#[test]
fn shared_select_without_detached_capability_per_output_selector_fans_out_to_each_output() {
    // Independent (per-output) selector: the runtime consumes one View
    // row per affected output, so the same capability-off Shared select
    // mints a destination-free Desktop flight on each output. The fan-out
    // keys off the selector scope, not the detached capability.
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        HostCapabilities {
            detached_fullscreen_view: false,
            native_selector_scope: NativeSelectorScope::PerOutput,
            ..detached_caps()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("shared".to_owned()),
        )],
    )
    .expect("generation");
    for output in ["out-a", "out-b"] {
        ring(&mut engine, output, &["ws-home", "ws-away"]);
        view(&mut engine, output, "ws-home");
        native_binding(&mut engine, output, "n-home", "ws-home");
        native_binding(&mut engine, output, "n-away", "ws-away");
    }
    let _ = accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0), screen("out-b", 800)],
            Vec::new(),
            vec![
                native_row("out-a", &["n-home", "n-away"], "n-home"),
                native_row("out-b", &["n-home", "n-away"], "n-home"),
            ],
            "out-a",
            "ws-away",
        ),
    );
    let flights = view_flights(&engine);
    assert_eq!(flights.len(), 2, "one Desktop flight per affected output");
    let mut outputs: Vec<String> = flights
        .iter()
        .map(|flight| flight.target.target_output.0.clone())
        .collect();
    outputs.sort();
    assert_eq!(outputs, vec!["out-a".to_owned(), "out-b".to_owned()]);
    assert!(
        flights
            .iter()
            .all(|flight| flight.detached_destination.is_none()),
        "per-output Shared flights carry no detached destination"
    );
    let binding = engine
        .world
        .settlement
        .retained_selection
        .get(&out("out-a"))
        .expect("shared command output keeps the binding");
    assert_eq!(
        binding.view_targets.keys().cloned().collect::<Vec<_>>(),
        vec![out("out-a"), out("out-b")],
        "every output keeps its proof obligation"
    );
    for output in ["out-a", "out-b"] {
        assert_eq!(
            engine.world.workspace.views.get(output).map(String::as_str),
            Some("ws-away")
        );
    }
}

#[test]
fn shared_desktop_siblings_settle_independently() {
    let mut engine = detached_engine(true);
    for output in ["out-a", "out-b"] {
        ring(&mut engine, output, &["ws-home", "ws-away"]);
        view(&mut engine, output, "ws-home");
        native_binding(&mut engine, output, "n-home", "ws-home");
        native_binding(&mut engine, output, "n-away", "ws-away");
    }
    member(&mut engine, "win-home-a", "out-a", "ws-home");
    member(&mut engine, "win-home-b", "out-b", "ws-home");
    member(&mut engine, "win-fs-a", "out-a", "ws-away");
    member(&mut engine, "win-fs-b", "out-b", "ws-away");
    let windows = || {
        let mut home_a = fact("win-home-a", "out-a", 0);
        home_a.native_workspace = NativeWorkspaceFact::Value("n-home".to_owned());
        let mut home_b = fact("win-home-b", "out-b", 800);
        home_b.native_workspace = NativeWorkspaceFact::Value("n-home".to_owned());
        vec![
            home_a,
            home_b,
            detached_fact("win-fs-a", "out-a", "surf-a", 100),
            detached_fact("win-fs-b", "out-b", "surf-b", 900),
        ]
    };
    let _ = accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0), screen("out-b", 800)],
            windows(),
            vec![
                native_row("out-a", &["n-home", "n-away"], "n-home"),
                native_row("out-b", &["n-home", "n-away"], "n-home"),
            ],
            "out-a",
            "ws-away",
        ),
    );
    let flights = view_flights(&engine);
    assert_eq!(flights.len(), 2, "one flight per affected output");
    let mut outputs: Vec<String> = flights
        .iter()
        .map(|flight| flight.target.target_output.0.clone())
        .collect();
    outputs.sort();
    assert_eq!(outputs, vec!["out-a".to_owned(), "out-b".to_owned()]);
    assert!(
        flights
            .iter()
            .all(|flight| flight.detached_destination.is_none()),
        "Shared selects ordinary Desktop on every output: {flights:?}"
    );

    // One sibling proves; the other stays pending and the terminal waits.
    let partial = accepted(
        &mut engine,
        &observation_report(
            11,
            vec![screen("out-a", 0), screen("out-b", 800)],
            windows(),
            vec![
                native_row("out-a", &["n-home", "n-away"], "n-away"),
                native_row("out-b", &["n-home", "n-away"], "n-home"),
            ],
        ),
    );
    assert!(
        partial.switch_settled.is_empty(),
        "a settled sibling never completes the shared switch alone"
    );
    let binding = engine
        .world
        .settlement
        .retained_selection
        .get(&out("out-a"))
        .expect("binding pends");
    assert_eq!(
        binding.view_targets.get(&out("out-a")).map(|t| &t.verdict),
        Some(&crate::world_selection::ViewTargetVerdict::Settled)
    );
    assert!(
        binding
            .view_targets
            .get(&out("out-b"))
            .is_some_and(|target| target.is_pending()),
        "the sibling obligation survives"
    );

    let done = accepted(
        &mut engine,
        &observation_report(
            12,
            vec![screen("out-a", 0), screen("out-b", 800)],
            windows(),
            vec![
                native_row("out-a", &["n-home", "n-away"], "n-away"),
                native_row("out-b", &["n-home", "n-away"], "n-away"),
            ],
        ),
    );
    assert_eq!(
        done.switch_settled.len(),
        1,
        "both siblings prove: {done:?}"
    );
    assert_eq!(
        done.switch_settled[0].outcome,
        crate::world_report::SwitchOutcome::Complete
    );
    assert!(view_flights(&engine).is_empty(), "all flights retire");
}

#[test]
fn lost_output_retires_only_its_target_and_rekeys_to_a_live_sibling() {
    let (mut engine, _windows) = shared_pending_selection();
    // out-a (the issuing/focus output) is truly lost; out-b survives.
    let lost = accepted(
        &mut engine,
        &observation_report(
            11,
            vec![screen("out-b", 800)],
            vec![
                fact("win-home-b", "out-b", 800),
                detached_fact("win-fs-b", "out-b", "surf-b", 900),
            ],
            vec![native_row("out-b", &["n-home", "n-away"], "n-home")],
        ),
    );
    assert!(
        lost.switch_settled.is_empty(),
        "no terminal on the loss report"
    );
    assert!(
        !engine
            .world
            .settlement
            .retained_selection
            .contains_key(&out("out-a")),
        "the lost issuing key is retired"
    );
    let binding = engine
        .world
        .settlement
        .retained_selection
        .get(&out("out-b"))
        .expect("effectless binding rekeys to the live pending sibling");
    assert_eq!(
        binding.view_targets.keys().cloned().collect::<Vec<_>>(),
        vec![out("out-b")],
        "only the live sibling obligation remains"
    );
    assert!(
        binding
            .view_targets
            .get(&out("out-b"))
            .is_some_and(|target| target.is_pending()),
        "the rekeyed obligation is still pending"
    );

    // The live sibling proves and the terminal publishes on it.
    let done = accepted(
        &mut engine,
        &observation_report(
            12,
            vec![screen("out-b", 800)],
            vec![
                fact("win-home-b", "out-b", 800),
                detached_fact("win-fs-b", "out-b", "surf-b", 900),
            ],
            vec![native_row("out-b", &["n-home", "n-away"], "n-away")],
        ),
    );
    assert_eq!(done.switch_settled.len(), 1, "rekeyed terminal: {done:?}");
    assert_eq!(done.switch_settled[0].output, out("out-b"));
    assert_eq!(
        done.switch_settled[0].outcome,
        crate::world_report::SwitchOutcome::Complete
    );
}

fn shared_pending_selection() -> (WorldEngine, Vec<WindowFact>) {
    let mut engine = detached_engine(true);
    for output in ["out-a", "out-b"] {
        ring(&mut engine, output, &["ws-home", "ws-away"]);
        view(&mut engine, output, "ws-home");
        native_binding(&mut engine, output, "n-home", "ws-home");
        native_binding(&mut engine, output, "n-away", "ws-away");
    }
    member(&mut engine, "win-home-a", "out-a", "ws-home");
    member(&mut engine, "win-home-b", "out-b", "ws-home");
    member(&mut engine, "win-fs-a", "out-a", "ws-away");
    member(&mut engine, "win-fs-b", "out-b", "ws-away");
    let mut home_a = fact("win-home-a", "out-a", 0);
    home_a.native_workspace = NativeWorkspaceFact::Value("n-home".to_owned());
    let mut home_b = fact("win-home-b", "out-b", 800);
    home_b.native_workspace = NativeWorkspaceFact::Value("n-home".to_owned());
    let windows = vec![
        home_a,
        home_b,
        detached_fact("win-fs-a", "out-a", "surf-a", 100),
        detached_fact("win-fs-b", "out-b", "surf-b", 900),
    ];
    let _ = accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0), screen("out-b", 800)],
            windows.clone(),
            vec![
                native_row("out-a", &["n-home", "n-away"], "n-home"),
                native_row("out-b", &["n-home", "n-away"], "n-home"),
            ],
            "out-a",
            "ws-away",
        ),
    );
    assert_eq!(view_flights(&engine).len(), 2, "shared plan admitted both");
    assert!(
        view_flights(&engine)
            .iter()
            .all(|flight| flight.detached_destination.is_none()),
        "shared pending selection carries no detached destination"
    );
    (engine, windows)
}

#[test]
fn shared_unplug_retires_explicit_pending_for_the_missing_output_same_report() {
    // Shared mode: an explicit selection pending on out-b must not
    // survive the report that unplugs out-b. Converge does not
    // displace the unplugged output in Shared mode and membership
    // pruning waits for finish, so without the screens check the
    // frozen request is re-emitted for a display that is gone.
    let mut engine = detached_engine(true);
    for output in ["out-a", "out-b"] {
        ring(&mut engine, output, &["ws-home", "ws-away"]);
        view(&mut engine, output, "ws-home");
        native_binding(&mut engine, output, "n-home", "ws-home");
        native_binding(&mut engine, output, "n-away", "ws-away");
    }
    member(&mut engine, "win-home-a", "out-a", "ws-home");
    member(&mut engine, "win-home-b", "out-b", "ws-home");
    member(&mut engine, "win-away-a", "out-a", "ws-away");
    member(&mut engine, "win-away-b", "out-b", "ws-away");
    let mut home_a = fact("win-home-a", "out-a", 0);
    home_a.native_workspace = NativeWorkspaceFact::Value("n-home".to_owned());
    let mut home_b = fact("win-home-b", "out-b", 800);
    home_b.native_workspace = NativeWorkspaceFact::Value("n-home".to_owned());
    let mut away_a = fact("win-away-a", "out-a", 100);
    away_a.native_workspace = NativeWorkspaceFact::Value("n-away".to_owned());
    let mut away_b = fact("win-away-b", "out-b", 900);
    away_b.native_workspace = NativeWorkspaceFact::Value("n-away".to_owned());
    let all_windows = || {
        vec![
            home_a.clone(),
            home_b.clone(),
            away_a.clone(),
            away_b.clone(),
        ]
    };
    let both_native = || {
        vec![
            native_row("out-a", &["n-home", "n-away"], "n-home"),
            native_row("out-b", &["n-home", "n-away"], "n-home"),
        ]
    };
    // Calm report first so retained layout leaves name the members.
    let _ = accepted(
        &mut engine,
        &observation_report(
            9,
            vec![screen("out-a", 0), screen("out-b", 800)],
            all_windows(),
            both_native(),
        ),
    );
    // A real select on out-b publishes the explicit pending request.
    let _ = accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0), screen("out-b", 800)],
            all_windows(),
            both_native(),
            "out-b",
            "ws-away",
        ),
    );
    let pending = engine
        .world
        .focus
        .pending_focus
        .clone()
        .expect("real select publishes an explicit pending on out-b");
    assert_eq!(pending.output.0, "out-b");
    assert_eq!(
        pending.cause,
        crate::world_report::FocusRequestCause::ExplicitCommand
    );

    // Unplug out-b: retained membership still homes the pending
    // target on out-b until finish-time reconcile, so only the
    // screens check can retire it on this report.
    let reply = accepted(
        &mut engine,
        &observation_report(
            11,
            vec![screen("out-a", 0)],
            vec![home_a.clone(), away_a.clone()],
            vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
        ),
    );
    assert_eq!(
        reply.focus_request, None,
        "no focus request for the unplugged display"
    );
    assert!(
        engine.world.focus.pending_focus.is_none(),
        "pending retired on the unplug report itself"
    );
}

#[test]
fn shared_held_output_keeps_explicit_pending_until_valid_again() {
    // A held output (still connected, report unusable) is not an
    // unplug: its absence from the valid screens proves nothing, so
    // the explicit pending on it survives the held report and is
    // still there when a valid report shows the output again.
    let mut engine = detached_engine(true);
    for output in ["out-a", "out-b"] {
        ring(&mut engine, output, &["ws-home", "ws-away"]);
        view(&mut engine, output, "ws-home");
        native_binding(&mut engine, output, "n-home", "ws-home");
        native_binding(&mut engine, output, "n-away", "ws-away");
    }
    member(&mut engine, "win-home-a", "out-a", "ws-home");
    member(&mut engine, "win-home-b", "out-b", "ws-home");
    member(&mut engine, "win-away-a", "out-a", "ws-away");
    member(&mut engine, "win-away-b", "out-b", "ws-away");
    let mut home_a = fact("win-home-a", "out-a", 0);
    home_a.native_workspace = NativeWorkspaceFact::Value("n-home".to_owned());
    let mut home_b = fact("win-home-b", "out-b", 800);
    home_b.native_workspace = NativeWorkspaceFact::Value("n-home".to_owned());
    let mut away_a = fact("win-away-a", "out-a", 100);
    away_a.native_workspace = NativeWorkspaceFact::Value("n-away".to_owned());
    let mut away_b = fact("win-away-b", "out-b", 900);
    away_b.native_workspace = NativeWorkspaceFact::Value("n-away".to_owned());
    let all_windows = || {
        vec![
            home_a.clone(),
            home_b.clone(),
            away_a.clone(),
            away_b.clone(),
        ]
    };
    let both_native = || {
        vec![
            native_row("out-a", &["n-home", "n-away"], "n-home"),
            native_row("out-b", &["n-home", "n-away"], "n-home"),
        ]
    };
    let _ = accepted(
        &mut engine,
        &observation_report(
            9,
            vec![screen("out-a", 0), screen("out-b", 800)],
            all_windows(),
            both_native(),
        ),
    );
    let _ = accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0), screen("out-b", 800)],
            all_windows(),
            both_native(),
            "out-b",
            "ws-away",
        ),
    );
    assert_eq!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .map(|pending| pending.output.0.as_str()),
        Some("out-b"),
        "real select publishes the explicit pending on out-b"
    );

    // Held report: out-b missing from valid screens but held.
    let mut held_report = observation_report(
        11,
        vec![screen("out-a", 0)],
        vec![home_a.clone(), away_a.clone()],
        vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
    );
    held_report.held_screens.push(held_screen_row("out-b"));
    let _ = accepted(&mut engine, &held_report);
    assert_eq!(
        engine
            .world
            .focus
            .pending_focus
            .as_ref()
            .map(|pending| pending.output.0.as_str()),
        Some("out-b"),
        "held output must not retire the pending request"
    );

    // Valid again: the request is still live for out-b.
    let valid_again = accepted(
        &mut engine,
        &observation_report(
            12,
            vec![screen("out-a", 0), screen("out-b", 800)],
            all_windows(),
            both_native(),
        ),
    );
    assert_eq!(
        valid_again
            .focus_request
            .as_ref()
            .map(|request| request.output.0.as_str()),
        Some("out-b"),
        "pending request still publishes once the output is valid again"
    );
}

fn seed_swap_scene(
    engine: &mut WorldEngine,
    active_view: &str,
    other_view: &str,
    detached_output: Option<&str>,
) {
    for (output, current) in [("out-a", active_view), ("out-b", other_view)] {
        ring(engine, output, &["ws-a", "ws-b"]);
        view(engine, output, current);
        native_binding(engine, output, "n-a", "ws-a");
        native_binding(engine, output, "n-b", "ws-b");
    }
    // A detached target member homed on the requested output; the plan would
    // name it if a selection path ever computed one. The planned-swap scene
    // homes it on the source output so the swap target stays unoccupied, and
    // the empty scene omits membership entirely.
    if let Some(output) = detached_output {
        member(engine, "win-fs", output, "ws-b");
        engine
            .world
            .focus
            .last_active_window
            .insert(key(output, "ws-b"), WindowId("win-fs".to_owned()));
    }
}

fn swap_windows(detached_output: &str) -> Vec<WindowFact> {
    let mut win_a = fact("win-a", "out-a", 0);
    win_a.native_workspace = NativeWorkspaceFact::Value("n-a".to_owned());
    vec![
        win_a,
        detached_fact("win-fs", detached_output, "surf-swap", 100),
    ]
}

fn swap_report(
    seq: u64,
    windows: Vec<WindowFact>,
    active_native: &str,
    other_native: &str,
) -> WorldReportV4 {
    command_report(
        seq,
        vec![screen("out-a", 0), screen("out-b", 800)],
        windows,
        vec![
            native_row("out-a", &["n-a", "n-b"], active_native),
            native_row("out-b", &["n-a", "n-b"], other_native),
        ],
        "out-a",
        "ws-b",
    )
}

#[test]
fn global_unique_fallthrough_is_detached_eligible() {
    let mut engine = global_unique_engine();
    seed_swap_scene(&mut engine, "ws-a", "ws-a", Some("out-a"));
    member(&mut engine, "win-a", "out-a", "ws-a");
    let reply = accepted(
        &mut engine,
        &swap_report(11, swap_windows("out-a"), "n-a", "n-a"),
    );
    assert_eq!(
        reply
            .transfers
            .iter()
            .filter(|row| row.kind == TransferKind::View && row.detached_destination.is_some())
            .count(),
        1,
        "ordinary non-swapping fallthrough emits the detached destination: {:?}",
        reply.transfers
    );
}

#[test]
fn global_unique_planned_swaps_never_emit_a_detached_destination() {
    // Nonempty swap: a source member moves, so the stateful branch owns the
    // view flight and must never compute a detached plan.
    let mut engine = global_unique_engine();
    seed_swap_scene(&mut engine, "ws-a", "ws-b", Some("out-b"));
    member(&mut engine, "win-a", "out-a", "ws-a");
    let swapped = accepted(
        &mut engine,
        &swap_report(11, swap_windows("out-b"), "n-a", "n-b"),
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-b".to_owned()),
        "the stateful swap moved the target view"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-b"),
        Some(&"ws-a".to_owned()),
        "the stateful swap moved the prior view"
    );
    assert_eq!(
        view_flights(&engine).len(),
        1,
        "the swap retains one view flight"
    );
    assert!(
        swapped
            .transfers
            .iter()
            .filter(|row| row.kind == TransferKind::View)
            .all(|row| row.detached_destination.is_none()),
        "nonempty swap view flight carries no destination: {:?}",
        swapped.transfers
    );
    assert!(
        view_flights(&engine)
            .iter()
            .all(|flight| flight.detached_destination.is_none()),
        "retained swap view flight carries no destination"
    );

    // Empty swap: no source members/domains, still a planned swap, and the
    // mapping-only branch keeps the plain view flight.
    let mut empty = global_unique_engine();
    seed_swap_scene(&mut empty, "ws-a", "ws-b", None);
    let swapped = accepted(
        &mut empty,
        &swap_report(11, swap_windows("out-b"), "n-a", "n-b"),
    );
    assert_eq!(
        empty.world.workspace.views.get("out-a"),
        Some(&"ws-b".to_owned()),
        "the mapping-only swap still moves the target view"
    );
    assert_eq!(
        empty.world.workspace.views.get("out-b"),
        Some(&"ws-a".to_owned()),
        "the mapping-only swap still moves the prior view"
    );
    assert_eq!(
        view_flights(&empty).len(),
        1,
        "the empty swap retains one view flight"
    );
    assert!(
        swapped
            .transfers
            .iter()
            .filter(|row| row.kind == TransferKind::View)
            .all(|row| row.detached_destination.is_none()),
        "empty swap view flight carries no destination: {:?}",
        swapped.transfers
    );
    assert!(
        view_flights(&empty)
            .iter()
            .all(|flight| flight.detached_destination.is_none()),
        "empty swap retained flight carries no destination"
    );
}

/// A swap planned while a prior select on the active output is still
/// unconfirmed (native echo stale) must plan from the logical command
/// views - the same views the departing-history rotation reads - so
/// the swapped pair is the logical currents and both logical previous
/// entries clear as their departing ids leave scope.
#[test]
fn global_unique_swap_plans_from_logical_current_after_unconfirmed_select() {
    let mut engine = global_unique_engine();
    ring(&mut engine, "out-a", &["ws-a0", "ws-a1"]);
    view(&mut engine, "out-a", "ws-a0");
    native_binding(&mut engine, "out-a", "n-a0", "ws-a0");
    native_binding(&mut engine, "out-a", "n-a1", "ws-a1");
    ring(&mut engine, "out-b", &["ws-b0", "ws-b1"]);
    view(&mut engine, "out-b", "ws-b0");
    native_binding(&mut engine, "out-b", "n-b0", "ws-b0");
    native_binding(&mut engine, "out-b", "n-b1", "ws-b1");
    member(&mut engine, "win-a", "out-a", "ws-a0");
    member(&mut engine, "win-b", "out-b", "ws-b0");
    let mut win_a = fact("win-a", "out-a", 0);
    win_a.native_workspace = NativeWorkspaceFact::Value("n-a0".to_owned());
    let mut win_b = fact("win-b", "out-b", 800);
    win_b.native_workspace = NativeWorkspaceFact::Value("n-b0".to_owned());
    let windows = vec![win_a, win_b];
    let screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let native_rows = || {
        vec![
            native_row("out-a", &["n-a0", "n-a1"], "n-a0"),
            native_row("out-b", &["n-b0", "n-b1"], "n-b0"),
        ]
    };

    // Command 1: ordinary select of ws-a1 on out-a. The native echo
    // still names ws-a0 on the next report (unconfirmed), while the
    // logical view and logical previous already moved.
    accepted(
        &mut engine,
        &command_report(
            10,
            screens.clone(),
            windows.clone(),
            native_rows(),
            "out-a",
            "ws-a1",
        ),
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-a1".to_owned())
    );
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-a"),
        Some("ws-a0".to_owned())
    );

    // Command 2: select out-b's current ws-b0 on out-a: a global swap
    // of the two logical currents, ws-a1 <-> ws-b0.
    accepted(
        &mut engine,
        &command_report(11, screens, windows, native_rows(), "out-a", "ws-b0"),
    );
    assert_eq!(
        engine.world.workspace.mapping.get("out-a"),
        Some(&vec!["ws-a0".to_owned(), "ws-b0".to_owned()]),
        "the logical current ws-a1 swapped out of out-a"
    );
    assert_eq!(
        engine.world.workspace.mapping.get("out-b"),
        Some(&vec!["ws-b1".to_owned(), "ws-a1".to_owned()]),
        "the logical current ws-a1 swapped into out-b"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-b0".to_owned())
    );
    assert_eq!(
        engine.world.workspace.views.get("out-b"),
        Some(&"ws-a1".to_owned())
    );
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-a"),
        None,
        "departing ws-a1 left out-a scope: no stale previous"
    );
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-b"),
        None,
        "departing ws-b0 left out-b scope: no stale previous"
    );
}

#[test]
fn physical_current_ref_is_typed_and_gaps_are_unknown() {
    let mut engine = detached_engine(false);
    let stage = |engine: &mut WorldEngine, row: NativeObservation| {
        let mut report = report(1, 1, vec![screen("out-a", 0)], Vec::new(), None, None);
        report.native = vec![row];
        engine.tx(|tx| tx.stage_facts_v4(&report));
    };
    stage(
        &mut engine,
        native_row("out-a", &["n-home", "n-away"], "n-home"),
    );
    assert_eq!(
        engine.tx(|tx| tx.physical_current_ref(&out("out-a"))),
        Some(ViewRef::Native {
            output: out("out-a"),
            workspace: crate::ids::NativeWorkspaceId::parse("n-home").expect("native id"),
        })
    );
    stage(
        &mut engine,
        detached_row("out-a", &["n-home", "n-away"], "surf-away"),
    );
    assert_eq!(
        engine.tx(|tx| tx.physical_current_ref(&out("out-a"))),
        Some(ViewRef::Detached(detached_ref("out-a", "surf-away")))
    );
    stage(&mut engine, gap_row("out-a", &["n-home", "n-away"]));
    assert_eq!(
        engine.tx(|tx| tx.physical_current_ref(&out("out-a"))),
        None,
        "a read gap is never a typed physical view"
    );
}

#[test]
fn two_detached_members_return_to_the_remembered_member() {
    let mut engine = detached_engine(false);
    ring(&mut engine, "out-a", &["ws-home", "ws-away"]);
    view(&mut engine, "out-a", "ws-home");
    native_binding(&mut engine, "out-a", "n-home", "ws-home");
    native_binding(&mut engine, "out-a", "n-away", "ws-away");
    member(&mut engine, "win-home", "out-a", "ws-home");
    member(&mut engine, "win-fs-a", "out-a", "ws-away");
    member(&mut engine, "win-fs-b", "out-a", "ws-away");
    engine
        .world
        .focus
        .last_active_window
        .insert(key("out-a", "ws-away"), WindowId("win-fs-b".to_owned()));
    let reply = accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0)],
            vec![
                fact("win-home", "out-a", 0),
                detached_fact("win-fs-a", "out-a", "surf-a", 100),
                detached_fact("win-fs-b", "out-a", "surf-b", 200),
            ],
            vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
            "out-a",
            "ws-away",
        ),
    );
    let flights = view_flights(&engine);
    assert_eq!(flights.len(), 1, "one planned return: {flights:?}");
    let destination = flights[0]
        .detached_destination
        .clone()
        .expect("detached destination frozen");
    assert_eq!(
        destination.member,
        WindowId("win-fs-b".to_owned()),
        "the remembered member wins over WindowId order"
    );
    assert_eq!(destination.surface, detached_ref("out-a", "surf-b"));
    assert!(
        reply.focus_request.is_none(),
        "detached return is focusless"
    );
}

#[test]
fn remembered_desktop_member_never_diverts_to_a_detached_member() {
    let mut engine = detached_engine(false);
    ring(&mut engine, "out-a", &["ws-home", "ws-away"]);
    view(&mut engine, "out-a", "ws-home");
    native_binding(&mut engine, "out-a", "n-home", "ws-home");
    native_binding(&mut engine, "out-a", "n-away", "ws-away");
    member(&mut engine, "win-home", "out-a", "ws-home");
    member(&mut engine, "win-desk", "out-a", "ws-away");
    member(&mut engine, "win-fs", "out-a", "ws-away");
    engine
        .world
        .focus
        .last_active_window
        .insert(key("out-a", "ws-away"), WindowId("win-desk".to_owned()));
    accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0)],
            vec![
                fact("win-home", "out-a", 0),
                fact("win-desk", "out-a", 100),
                detached_fact("win-fs", "out-a", "surf-away", 200),
            ],
            vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
            "out-a",
            "ws-away",
        ),
    );
    let flights = view_flights(&engine);
    assert_eq!(
        flights.len(),
        1,
        "ordinary Desktop view flight: {flights:?}"
    );
    assert!(
        flights
            .iter()
            .all(|flight| flight.detached_destination.is_none()),
        "the remembered Desktop member never diverts to the detached sibling"
    );
}

#[test]
fn absent_remembered_focus_never_diverts_to_sorted_member() {
    let mut engine = detached_engine(false);
    ring(&mut engine, "out-a", &["ws-home", "ws-away"]);
    view(&mut engine, "out-a", "ws-home");
    native_binding(&mut engine, "out-a", "n-home", "ws-home");
    native_binding(&mut engine, "out-a", "n-away", "ws-away");
    member(&mut engine, "win-home", "out-a", "ws-home");
    member(&mut engine, "win-fs-a", "out-a", "ws-away");
    member(&mut engine, "win-fs-b", "out-a", "ws-away");
    accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0)],
            vec![
                fact("win-home", "out-a", 0),
                detached_fact("win-fs-a", "out-a", "surf-a", 100),
                detached_fact("win-fs-b", "out-a", "surf-b", 200),
            ],
            vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
            "out-a",
            "ws-away",
        ),
    );
    let flights = view_flights(&engine);
    assert_eq!(
        flights.len(),
        1,
        "ordinary Desktop view flight: {flights:?}"
    );
    assert!(
        flights
            .iter()
            .all(|flight| flight.detached_destination.is_none()),
        "no remembered focus must not pick a fullscreen member by WindowId order"
    );
}

#[test]
fn ordinary_pending_desktop_selection_external_move_retires_scope_and_binding() {
    let mut engine = detached_engine(false);
    ring(&mut engine, "out-a", &["ws-1", "ws-2", "ws-3"]);
    view(&mut engine, "out-a", "ws-1");
    for (native, workspace) in [("n-1", "ws-1"), ("n-2", "ws-2"), ("n-3", "ws-3")] {
        native_binding(&mut engine, "out-a", native, workspace);
    }
    for (window, workspace) in [("win-1", "ws-1"), ("win-2", "ws-2"), ("win-3", "ws-3")] {
        member(&mut engine, window, "out-a", workspace);
    }
    let windows = || {
        vec![
            fact("win-1", "out-a", 0),
            fact("win-2", "out-a", 100),
            fact("win-3", "out-a", 200),
        ]
    };
    accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0)],
            windows(),
            vec![native_row("out-a", &["n-1", "n-2", "n-3"], "n-1")],
            "out-a",
            "ws-2",
        ),
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .contains_key(&out("out-a")),
        "ordinary Desktop selection freezes a pending binding"
    );
    assert!(
        engine
            .world
            .settlement
            .selection_scopes
            .contains_key(&out("out-a")),
        "ordinary Desktop selection freezes a scope"
    );
    accepted(
        &mut engine,
        &observation_report(
            11,
            vec![screen("out-a", 0)],
            windows(),
            vec![native_row("out-a", &["n-1", "n-2", "n-3"], "n-3")],
        ),
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-3".to_owned()),
        "the external move is adopted"
    );
    assert!(
        engine.world.settlement.retained_selection.is_empty(),
        "the stale ordinary binding retires"
    );
    assert!(
        engine.world.settlement.selection_scopes.is_empty(),
        "the stale ordinary scope retires"
    );
}

#[test]
fn ordinary_exact_native_arrival_settles_normally_without_pre_attempt_supersession() {
    let mut engine = detached_engine(false);
    ring(&mut engine, "out-a", &["ws-1", "ws-2", "ws-3"]);
    view(&mut engine, "out-a", "ws-1");
    for (native, workspace) in [("n-1", "ws-1"), ("n-2", "ws-2"), ("n-3", "ws-3")] {
        native_binding(&mut engine, "out-a", native, workspace);
    }
    for (window, workspace) in [("win-1", "ws-1"), ("win-2", "ws-2"), ("win-3", "ws-3")] {
        member(&mut engine, window, "out-a", workspace);
    }
    let windows = || {
        vec![
            fact("win-1", "out-a", 0),
            fact("win-2", "out-a", 100),
            fact("win-3", "out-a", 200),
        ]
    };
    accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0)],
            windows(),
            vec![native_row("out-a", &["n-1", "n-2", "n-3"], "n-1")],
            "out-a",
            "ws-2",
        ),
    );
    let reply = accepted(
        &mut engine,
        &observation_report(
            11,
            vec![screen("out-a", 0)],
            windows(),
            vec![native_row("out-a", &["n-1", "n-2", "n-3"], "n-2")],
        ),
    );
    assert_eq!(
        reply.switch_settled.len(),
        1,
        "the exact target arrival is the ordinary terminal, not external supersession: {reply:?}"
    );
    assert_eq!(
        reply.switch_settled[0].outcome,
        crate::world_report::SwitchOutcome::Complete
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-2".to_owned())
    );
    assert!(view_flights(&engine).is_empty());
    assert!(engine.world.settlement.retained_selection.is_empty());
}

#[test]
fn shared_echo_proof_on_one_sibling_keeps_pending_sibling_obligation() {
    let (mut engine, windows) = shared_pending_selection();
    let mut moved = observation_report(
        11,
        vec![screen("out-a", 0), screen("out-b", 800)],
        windows,
        vec![
            native_row("out-a", &["n-home", "n-away"], "n-away"),
            native_row("out-b", &["n-home", "n-away"], "n-home"),
        ],
    );
    // out-b's correlated attempt lands back on n-home: accepted, but it
    // does not prove the ws-away Desktop obligation, so out-b stays
    // pending while out-a's fresh echo proves its own obligation.
    moved.view_attempts = vec![ViewAttempt {
        operation_id: "op-10".to_owned(),
        target_output: out("out-b"),
        target_workspace: "ws-away".to_owned(),
        disposition: FrameSetter::Accepted,
        pre: Some(ViewRef::Native {
            output: out("out-b"),
            workspace: crate::ids::NativeWorkspaceId::parse("n-home").expect("native id"),
        }),
        post: Some(ViewRef::Native {
            output: out("out-b"),
            workspace: crate::ids::NativeWorkspaceId::parse("n-home").expect("native id"),
        }),
        baseline: None,
        attempt_ms: 7,
        post_member: None,
    }];
    let reply = accepted(&mut engine, &moved);
    assert!(
        reply.switch_settled.is_empty(),
        "the pending sibling keeps the shared terminal open: {reply:?}"
    );
    let flights = view_flights(&engine);
    assert_eq!(flights.len(), 1, "only the pending sibling flight survives");
    assert_eq!(flights[0].target.target_output, out("out-b"));
    assert!(
        flights[0].detached_destination.is_none(),
        "the pending sibling obligation is ordinary Desktop"
    );
    let binding = engine
        .world
        .settlement
        .retained_selection
        .get(&out("out-a"))
        .expect("the binding key still carries both siblings");
    assert_eq!(
        binding.view_targets.keys().cloned().collect::<Vec<_>>(),
        vec![out("out-a"), out("out-b")],
        "out-a proved by echo, out-b is preserved pending"
    );
    assert_eq!(
        binding.view_targets.get(&out("out-a")).map(|t| &t.verdict),
        Some(&crate::world_selection::ViewTargetVerdict::Settled)
    );
    assert!(
        binding
            .view_targets
            .get(&out("out-b"))
            .is_some_and(|target| target.is_pending()),
        "the sibling's pending proof is untouched"
    );
    assert!(
        engine
            .world
            .settlement
            .selection_scopes
            .contains_key(&out("out-a")),
        "the proved sibling scope survives"
    );
    assert!(
        engine
            .world
            .settlement
            .selection_scopes
            .contains_key(&out("out-b")),
        "the pending sibling scope survives"
    );
    for output in ["out-a", "out-b"] {
        assert_eq!(
            engine.world.workspace.views.get(output),
            Some(&"ws-away".to_owned()),
            "the coherent shared departure is adopted for {output}"
        );
    }
}

#[test]
fn detached_pre_attempt_external_desktop_departure_supersedes_without_replay() {
    let mut engine = detached_engine(false);
    seed_home_scene(&mut engine, "ws-home");
    accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0)],
            home_windows(),
            vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
            "out-a",
            "ws-away",
        ),
    );
    assert_eq!(view_flights(&engine).len(), 1, "detached flight admitted");
    let moved = accepted(
        &mut engine,
        &observation_report(
            11,
            vec![screen("out-a", 0)],
            home_windows(),
            vec![native_row("out-a", &["n-home", "n-away"], "n-away")],
        ),
    );
    assert!(
        moved.switch_settled.is_empty(),
        "external supersession mints no event: {moved:?}"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-away".to_owned()),
        "the observed Desktop logical is adopted once"
    );
    assert!(
        view_flights(&engine).is_empty(),
        "the superseded detached flight retires"
    );
    assert!(
        engine.world.settlement.retained_selection.is_empty(),
        "the matching binding retires"
    );
    assert!(
        engine.world.settlement.selection_scopes.is_empty(),
        "the matching scope retires"
    );
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .all(|flight| flight.target.operation_id != "op-10"),
        "no replay or sibling flight survives"
    );
}

#[test]
fn detached_pre_attempt_supersession_holds_on_gap_preimage_and_attempt() {
    let select = |engine: &mut WorldEngine| {
        seed_home_scene(engine, "ws-home");
        accepted(
            engine,
            &command_report(
                10,
                vec![screen("out-a", 0)],
                home_windows(),
                vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
                "out-a",
                "ws-away",
            ),
        );
    };
    // A read gap is never a departure.
    let mut gap = detached_engine(false);
    select(&mut gap);
    accepted(
        &mut gap,
        &observation_report(
            11,
            vec![screen("out-a", 0)],
            home_windows(),
            vec![gap_row("out-a", &["n-home", "n-away"])],
        ),
    );
    assert_eq!(view_flights(&gap).len(), 1, "gap holds the detached flight");
    assert!(
        gap.world
            .settlement
            .retained_selection
            .contains_key(&out("out-a")),
        "gap keeps the binding"
    );
    // An unchanged frozen preimage is not newer external input.
    let mut unchanged = detached_engine(false);
    select(&mut unchanged);
    accepted(
        &mut unchanged,
        &observation_report(
            11,
            vec![screen("out-a", 0)],
            home_windows(),
            vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
        ),
    );
    assert_eq!(
        view_flights(&unchanged).len(),
        1,
        "unchanged preimage holds the detached flight"
    );
    assert!(
        unchanged
            .world
            .settlement
            .retained_selection
            .contains_key(&out("out-a")),
        "unchanged preimage keeps the binding"
    );
    // A correlated attempt owns the proof lanes; the external pre-attempt
    // supersession never races it.
    let mut attempted = detached_engine(false);
    select(&mut attempted);
    let mut with_attempt = observation_report(
        11,
        vec![screen("out-a", 0)],
        home_windows(),
        vec![native_row("out-a", &["n-home", "n-away"], "n-away")],
    );
    with_attempt.view_attempts = vec![ViewAttempt {
        operation_id: "op-10".to_owned(),
        target_output: out("out-a"),
        target_workspace: "ws-away".to_owned(),
        disposition: FrameSetter::Refused,
        pre: Some(ViewRef::Native {
            output: out("out-a"),
            workspace: crate::ids::NativeWorkspaceId::parse("n-away").expect("native id"),
        }),
        post: Some(ViewRef::Native {
            output: out("out-a"),
            workspace: crate::ids::NativeWorkspaceId::parse("n-away").expect("native id"),
        }),
        baseline: None,
        attempt_ms: 7,
        post_member: None,
    }];
    accepted(&mut attempted, &with_attempt);
    assert_eq!(
        view_flights(&attempted).len(),
        1,
        "a correlated attempt holds the flight for the proof lanes"
    );
    assert!(
        attempted
            .world
            .settlement
            .retained_selection
            .contains_key(&out("out-a")),
        "the attempt keeps the binding pending"
    );
}

#[test]
fn branch_b_terminal_adopts_same_reply_desktop_logical() {
    let mut engine = detached_engine(false);
    seed_home_scene(&mut engine, "ws-home");
    accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0)],
            home_windows(),
            vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
            "out-a",
            "ws-away",
        ),
    );
    let mut proof = observation_report(
        11,
        vec![screen("out-a", 0)],
        home_windows(),
        vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
    );
    proof.view_attempts = vec![ViewAttempt {
        operation_id: "op-10".to_owned(),
        target_output: out("out-a"),
        target_workspace: "ws-away".to_owned(),
        disposition: FrameSetter::Accepted,
        pre: None,
        post: Some(ViewRef::Detached(detached_ref("out-a", "surf-away"))),
        baseline: None,
        attempt_ms: 7,
        post_member: Some(WindowId("win-fs".to_owned())),
    }];
    let reply = accepted(&mut engine, &proof);
    assert_eq!(reply.switch_settled.len(), 1, "Branch B proves: {reply:?}");
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-home".to_owned()),
        "the same reply adopts the newer coherent Desktop instead of echoing ws-away"
    );
}

#[test]
fn true_detached_refusal_terminal_adopts_same_reply_desktop_logical() {
    let mut engine = detached_engine(false);
    seed_home_scene(&mut engine, "ws-home");
    accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0)],
            home_windows(),
            vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
            "out-a",
            "ws-away",
        ),
    );
    let mut refused = observation_report(
        11,
        vec![screen("out-a", 0)],
        home_windows(),
        vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
    );
    let preimage = ViewRef::Native {
        output: out("out-a"),
        workspace: crate::ids::NativeWorkspaceId::parse("n-home").expect("native id"),
    };
    refused.view_attempts = vec![ViewAttempt {
        operation_id: "op-10".to_owned(),
        target_output: out("out-a"),
        target_workspace: "ws-away".to_owned(),
        disposition: FrameSetter::Refused,
        pre: Some(preimage.clone()),
        post: Some(preimage),
        baseline: None,
        attempt_ms: 7,
        post_member: None,
    }];
    let reply = accepted(&mut engine, &refused);
    assert_eq!(reply.switch_settled.len(), 1, "refusal terminal: {reply:?}");
    assert_eq!(
        reply.switch_settled[0].outcome,
        crate::world_report::SwitchOutcome::CompletedWithFailures
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&"ws-home".to_owned()),
        "the refusal adopts the unchanged readable Desktop preimage"
    );
}

#[test]
fn detached_refusal_holds_under_the_gesture_barrier() {
    let mut engine = detached_engine(false);
    seed_home_scene(&mut engine, "ws-home");
    accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0)],
            home_windows(),
            vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
            "out-a",
            "ws-away",
        ),
    );
    let preimage = ViewRef::Native {
        output: out("out-a"),
        workspace: crate::ids::NativeWorkspaceId::parse("n-home").expect("native id"),
    };
    let mut refused = observation_report(
        11,
        vec![screen("out-a", 0)],
        home_windows(),
        vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
    );
    refused.gesture_barrier = true;
    refused.view_attempts = vec![ViewAttempt {
        operation_id: "op-10".to_owned(),
        target_output: out("out-a"),
        target_workspace: "ws-away".to_owned(),
        disposition: FrameSetter::Refused,
        pre: Some(preimage.clone()),
        post: Some(preimage),
        baseline: None,
        attempt_ms: 7,
        post_member: None,
    }];
    let reply = accepted(&mut engine, &refused);
    assert!(
        reply.switch_settled.is_empty(),
        "gesture barrier holds the detached refusal: {reply:?}"
    );
    assert_eq!(
        view_flights(&engine).len(),
        1,
        "the detached flight survives the barrier"
    );
}

#[test]
fn detached_preimage_refusal_holds_under_the_gesture_barrier() {
    let mut engine = detached_engine(false);
    ring(&mut engine, "out-a", &["ws-home", "ws-away"]);
    view(&mut engine, "out-a", "ws-home");
    native_binding(&mut engine, "out-a", "n-away", "ws-away");
    member(&mut engine, "win-fs", "out-a", "ws-home");
    member(&mut engine, "win-away", "out-a", "ws-away");
    let windows = || {
        vec![
            detached_fact("win-fs", "out-a", "surf-home", 0),
            fact("win-away", "out-a", 100),
        ]
    };
    accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0)],
            windows(),
            vec![detached_row("out-a", &["n-away"], "surf-home")],
            "out-a",
            "ws-away",
        ),
    );
    let preimage = ViewRef::Detached(detached_ref("out-a", "surf-home"));
    let mut refused = observation_report(
        11,
        vec![screen("out-a", 0)],
        windows(),
        vec![detached_row("out-a", &["n-away"], "surf-home")],
    );
    refused.gesture_barrier = true;
    refused.view_attempts = vec![ViewAttempt {
        operation_id: "op-10".to_owned(),
        target_output: out("out-a"),
        target_workspace: "ws-away".to_owned(),
        disposition: FrameSetter::Refused,
        pre: Some(preimage.clone()),
        post: Some(preimage),
        baseline: None,
        attempt_ms: 7,
        post_member: None,
    }];
    let reply = accepted(&mut engine, &refused);
    assert!(
        reply.switch_settled.is_empty(),
        "gesture barrier holds the detached-preimage refusal: {reply:?}"
    );
    assert_eq!(
        view_flights(&engine).len(),
        1,
        "the Desktop obligation survives the barrier"
    );
}

#[test]
fn homed_detached_called_refusal_reconciles_to_logical_home() {
    // Genuine called refusal counterpart: a readable unchanged
    // detached preimage/post proves the Desktop select was refused,
    // so the same non-execution reconcile must settle the logical
    // view to the surface's homed logical and discard the unconfirmed
    // Previous rotation, exactly as for a before-call refusal.
    let mut engine = detached_engine(false);
    seed_home_scene(&mut engine, "ws-away");
    let logical_previous_before = engine.world.workspace.history.logical_previous("out-a");
    let screens = || vec![screen("out-a", 0)];
    let detached = || vec![detached_row("out-a", &["n-home", "n-away"], "surf-away")];
    let selected = accepted(
        &mut engine,
        &command_report(
            10,
            screens(),
            home_windows(),
            detached(),
            "out-a",
            "ws-home",
        ),
    );
    assert!(
        selected.transfers.iter().any(|row| {
            row.kind == TransferKind::View
                && row.operation_id == "op-10"
                && row.target_workspace == "ws-home"
        }),
        "the Desktop select publishes before its refusal: {selected:?}"
    );
    assert_eq!(
        engine
            .world
            .workspace
            .views
            .get("out-a")
            .map(String::as_str),
        Some("ws-home"),
        "execution tentatively moves the logical view"
    );

    let preimage = ViewRef::Detached(detached_ref("out-a", "surf-away"));
    let mut refused = observation_report(11, screens(), home_windows(), detached());
    refused.view_attempts = vec![ViewAttempt {
        operation_id: "op-10".to_owned(),
        target_output: out("out-a"),
        target_workspace: "ws-home".to_owned(),
        disposition: FrameSetter::Refused,
        pre: Some(preimage.clone()),
        post: Some(preimage),
        baseline: None,
        attempt_ms: 11,
        post_member: None,
    }];
    let _ = accepted(&mut engine, &refused);
    assert_eq!(
        engine
            .world
            .workspace
            .views
            .get("out-a")
            .map(String::as_str),
        Some("ws-away"),
        "the refused select leaves the logical view at the detached home"
    );
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-a"),
        logical_previous_before,
        "genuine refusal leaves Previous history where it was before the select"
    );
    assert_ne!(
        engine.world.workspace.history.logical_previous("out-a"),
        Some("ws-home".to_owned()),
        "the refused target is not recorded as Previous"
    );

    let _ = accepted(
        &mut engine,
        &observation_report(12, screens(), home_windows(), detached()),
    );
    assert_eq!(
        engine
            .world
            .workspace
            .views
            .get("out-a")
            .map(String::as_str),
        Some("ws-away"),
        "idle observation keeps the detached logical home"
    );
    assert_eq!(
        engine.world.workspace.history.logical_previous("out-a"),
        logical_previous_before,
        "idle adoption does not invert Previous onto the refused target"
    );

    let mut previous = report(
        13,
        13,
        screens(),
        home_windows(),
        Some(13),
        Some(WorldCommand::SelectPrevious {
            output: Some(out("out-a")),
        }),
    );
    previous.native = detached();
    let reply = accepted(&mut engine, &previous);
    assert!(
        reply
            .transfers
            .iter()
            .all(|row| row.target_workspace != "ws-home"),
        "Previous must not retry the refused Desktop: {:?}",
        reply.transfers
    );
    assert!(
        view_flights(&engine)
            .iter()
            .all(|flight| flight.target.target_workspace != "ws-home"),
        "no retained flight retries the refused Desktop"
    );
}

#[test]
fn unhomed_detached_called_refusal_has_no_logical_home_to_reconcile() {
    // Control for the called-refusal lane: an unhomed detached source
    // names no logical home, so a genuine called refusal cannot
    // reconcile `views` to a retained non-target logical source.
    let mut engine = detached_engine(false);
    ring(&mut engine, "out-a", &["ws-home", "ws-away"]);
    view(&mut engine, "out-a", "ws-home");
    native_binding(&mut engine, "out-a", "n-home", "ws-home");
    native_binding(&mut engine, "out-a", "n-away", "ws-away");
    let screens = || vec![screen("out-a", 0)];
    let windows = || vec![detached_fact("win-fs", "out-a", "surf-a", 100)];
    let native = || vec![detached_row("out-a", &["n-home", "n-away"], "surf-a")];
    let selected = accepted(
        &mut engine,
        &command_report(10, screens(), windows(), native(), "out-a", "ws-away"),
    );
    assert!(
        selected.transfers.iter().any(|row| {
            row.kind == TransferKind::View
                && row.operation_id == "op-10"
                && row.target_workspace == "ws-away"
        }),
        "the Desktop select publishes before its refusal: {selected:?}"
    );

    let preimage = ViewRef::Detached(detached_ref("out-a", "surf-a"));
    let mut refused = observation_report(11, screens(), windows(), native());
    refused.view_attempts = vec![ViewAttempt {
        operation_id: "op-10".to_owned(),
        target_output: out("out-a"),
        target_workspace: "ws-away".to_owned(),
        disposition: FrameSetter::Refused,
        pre: Some(preimage.clone()),
        post: Some(preimage),
        baseline: None,
        attempt_ms: 11,
        post_member: None,
    }];
    let _ = accepted(&mut engine, &refused);
    assert_eq!(
        engine
            .world
            .workspace
            .views
            .get("out-a")
            .map(String::as_str),
        Some("ws-away"),
        "unhomed source: no logical home exists to reconcile the view to"
    );
}

#[test]
fn shared_select_arms_no_cursor_guard_on_either_output() {
    let mut engine = detached_engine(true);
    for output in ["out-a", "out-b"] {
        ring(&mut engine, output, &["ws-home", "ws-away"]);
        view(&mut engine, output, "ws-home");
        native_binding(&mut engine, output, "n-home", "ws-home");
        native_binding(&mut engine, output, "n-away", "ws-away");
    }
    member(&mut engine, "win-home-a", "out-a", "ws-home");
    member(&mut engine, "win-home-b", "out-b", "ws-home");
    member(&mut engine, "win-fs-a", "out-a", "ws-away");
    member(&mut engine, "win-fs-b", "out-b", "ws-away");
    for (output, window) in [("out-a", "win-fs-a"), ("out-b", "win-fs-b")] {
        engine
            .world
            .focus
            .last_active_window
            .insert(key(output, "ws-away"), WindowId(window.to_owned()));
    }
    accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![
                fact("win-home-a", "out-a", 0),
                fact("win-home-b", "out-b", 800),
                detached_fact("win-fs-a", "out-a", "surf-a", 100),
                detached_fact("win-fs-b", "out-b", "surf-b", 900),
            ],
            vec![
                detached_row("out-a", &["n-home", "n-away"], "surf-a"),
                native_row("out-b", &["n-home", "n-away"], "n-home"),
            ],
            "out-a",
            "ws-away",
        ),
    );
    assert_eq!(
        view_flights(&engine).len(),
        2,
        "every affected output dispatches an ordinary Desktop flight"
    );
    assert!(
        view_flights(&engine)
            .iter()
            .all(|flight| flight.detached_destination.is_none()),
        "no Shared flight carries a detached destination, even for the exact-current sibling"
    );
    assert!(
        !engine
            .world
            .focus
            .detached_cursor_guards
            .contains_key(&out("out-a")),
        "an already exact-current sibling keeps no new guard"
    );
    assert!(
        !engine
            .world
            .focus
            .detached_cursor_guards
            .contains_key(&out("out-b")),
        "a Shared Desktop sibling arms no detached guard"
    );
}

/// Seed the three-workspace `out-a` scene: a bound native id per ring
/// workspace and `current` as the retained view, so real intake and real
/// dispatch resolve against it unchanged.
fn seed_three_ring(engine: &mut WorldEngine, current: &str) {
    ring(engine, "out-a", &["ws-a", "ws-b", "ws-c"]);
    view(engine, "out-a", current);
    for id in ["ws-a", "ws-b", "ws-c"] {
        native_binding(engine, "out-a", &format!("n-{id}"), id);
    }
}

/// One observation over the seeded scene. `command` rides the same report's
/// command lane when present, so dispatch is the real accepted run.
fn ring_observation(seq: u64, current: &str, command: Option<WorldCommand>) -> WorldReportV4 {
    let mut report = observation_report(
        seq,
        vec![screen("out-a", 0)],
        vec![fact("win-a", "out-a", 0)],
        vec![native_row(
            "out-a",
            &["n-ws-a", "n-ws-b", "n-ws-c"],
            &format!("n-{current}"),
        )],
    );
    if command.is_some() {
        report.command_seq = Some(seq);
        report.command = command;
    }
    report
}

/// The preview-side contract: retained world, revision, history, and flights
/// stay exactly as captured.
fn assert_preview_left_retained_untouched(
    engine: &WorldEngine,
    revision: u64,
    mapping: &std::collections::BTreeMap<String, Vec<String>>,
    views: &std::collections::BTreeMap<String, String>,
    history: &crate::workspace_scope::ScopeHistory,
    retained: usize,
) {
    assert_eq!(
        engine.state_revision(),
        revision,
        "preview never bumps the state revision"
    );
    assert_eq!(
        &engine.world.workspace.mapping, mapping,
        "preview never re-rings or mints a workspace"
    );
    assert_eq!(
        &engine.world.workspace.views, views,
        "preview never moves a view"
    );
    assert_eq!(
        &engine.world.workspace.history, history,
        "preview never rewrites history"
    );
    assert_eq!(
        engine.world.settlement.retained.len(),
        retained,
        "preview never retains or clears a flight"
    );
}

#[test]
fn preview_relative_selection_resolves_the_dispatched_target_without_mutation() {
    let mut engine = detached_engine(false);
    seed_three_ring(&mut engine, "ws-b");
    accepted(&mut engine, &ring_observation(10, "ws-b", None));
    let command = WorldCommand::SelectRelative {
        output: Some(out("out-a")),
        delta: 1,
    };
    let revision = engine.state_revision();
    let mapping = engine.world.workspace.mapping.clone();
    let views = engine.world.workspace.views.clone();
    let history = engine.world.workspace.history.clone();
    let retained = engine.world.settlement.retained.len();
    assert_eq!(
        engine.preview_selection(&WorldCommand::SelectWorkspace {
            output: out("out-a"),
            workspace: crate::directional::WorkspaceId("ws-b".to_owned()),
        }),
        SelectionResolution::Existing {
            output: out("out-a"),
            workspace: "ws-b".to_owned(),
        },
        "an explicit SelectWorkspace previews its named pair"
    );
    assert_eq!(
        engine.preview_selection(&command),
        SelectionResolution::Existing {
            output: out("out-a"),
            workspace: "ws-c".to_owned(),
        },
        "relative +1 previews the next ring member"
    );
    assert_preview_left_retained_untouched(&engine, revision, &mapping, &views, &history, retained);
    accepted(&mut engine, &ring_observation(11, "ws-b", Some(command)));
    let flights = view_flights(&engine);
    assert_eq!(
        flights.len(),
        1,
        "the dispatched relative selection retains one view flight"
    );
    assert_eq!(flights[0].target.target_output, out("out-a"));
    assert_eq!(
        flights[0].target.target_workspace, "ws-c",
        "dispatch adopts the previewed workspace"
    );
}

#[test]
fn preview_previous_selection_resolves_the_dispatched_target_without_mutation() {
    for shared in [false, true] {
        let mut engine = detached_engine(shared);
        seed_three_ring(&mut engine, "ws-a");
        accepted(&mut engine, &ring_observation(10, "ws-a", None));
        // One real observed change records ws-a as the previous view.
        view(&mut engine, "out-a", "ws-b");
        accepted(&mut engine, &ring_observation(11, "ws-b", None));
        // Genuine logical history for the same executed change: departing
        // ws-a became the logical toggle previous at execution, which is
        // the pair Previous resolution now consults.
        let scope: Vec<String> = ["ws-a", "ws-b", "ws-c"]
            .iter()
            .map(|id| (*id).to_owned())
            .collect();
        if shared {
            engine
                .world
                .workspace
                .history
                .record_shared_logical_change("ws-a", "ws-b", &scope);
        } else {
            engine
                .world
                .workspace
                .history
                .record_logical_change("out-a", "ws-a", "ws-b", &scope);
        }
        let command = WorldCommand::SelectPrevious {
            output: Some(out("out-a")),
        };
        let revision = engine.state_revision();
        let mapping = engine.world.workspace.mapping.clone();
        let views = engine.world.workspace.views.clone();
        let history = engine.world.workspace.history.clone();
        let retained = engine.world.settlement.retained.len();
        assert_eq!(
            engine.preview_selection(&command),
            SelectionResolution::Existing {
                output: out("out-a"),
                workspace: "ws-a".to_owned(),
            },
            "previous previews the recorded view (shared={shared})"
        );
        assert_preview_left_retained_untouched(
            &engine, revision, &mapping, &views, &history, retained,
        );
        accepted(&mut engine, &ring_observation(12, "ws-b", Some(command)));
        let flights = view_flights(&engine);
        assert_eq!(
            flights.len(),
            1,
            "the dispatched previous selection retains one view flight (shared={shared})"
        );
        assert_eq!(flights[0].target.target_output, out("out-a"));
        assert_eq!(
            flights[0].target.target_workspace, "ws-a",
            "dispatch adopts the previewed workspace (shared={shared})"
        );
    }
}

#[test]
fn preview_refuses_only_the_shared_native_roster_relative_next_slot() {
    let caps = HostCapabilities {
        shared_native_roster: true,
        ..detached_caps()
    };
    let mut engine =
        WorldEngine::new_test_bound_with_initial_settings("gen-1", "adapter-1", caps, Vec::new())
            .expect("generation");
    seed_three_ring(&mut engine, "ws-b");
    assert_eq!(
        engine.preview_selection(&WorldCommand::SelectRelative {
            output: Some(out("out-a")),
            delta: 1,
        }),
        SelectionResolution::Unsupported,
        "the dispatch-only padding mint has no read-only preview"
    );
    assert_eq!(
        engine.preview_selection(&WorldCommand::SelectRelative {
            output: Some(out("out-a")),
            delta: -1,
        }),
        SelectionResolution::Existing {
            output: out("out-a"),
            workspace: "ws-a".to_owned(),
        },
        "every other relative step still previews exactly"
    );
}

#[test]
fn canonical_remembered_selection_identity_uses_only_memory_and_retained_home() {
    // No staged fact at all: identity never requires a detached fact to
    // already be fresh, only the remembered member and its retained home.
    let mut engine = detached_engine(false);
    ring(&mut engine, "out-a", &["ws-away"]);
    ring(&mut engine, "out-b", &["ws-away"]);
    let home = key("out-a", "ws-away");
    member(&mut engine, "win-fs", "out-a", "ws-away");
    engine
        .world
        .focus
        .last_active_window
        .insert(home.clone(), WindowId("win-fs".to_owned()));
    assert_eq!(
        engine.remembered_detached_selection_member(&home),
        Some(WindowId("win-fs".to_owned()))
    );
    assert_eq!(
        engine.remembered_detached_selection_home(&WindowId("win-fs".to_owned())),
        Some(home.clone())
    );

    // A sibling homed on the same domain is not the remembered member.
    member(&mut engine, "win-sibling", "out-a", "ws-away");
    assert_eq!(
        engine.remembered_detached_selection_home(&WindowId("win-sibling".to_owned())),
        None
    );

    // A remembered lifetime rehomed elsewhere is no fallback member here.
    member(&mut engine, "win-away", "out-b", "ws-away");
    engine
        .world
        .focus
        .last_active_window
        .insert(home.clone(), WindowId("win-away".to_owned()));
    assert_eq!(engine.remembered_detached_selection_member(&home), None);
    assert_eq!(
        engine.remembered_detached_selection_home(&WindowId("win-away".to_owned())),
        None
    );

    // Absent memory stays absent.
    assert_eq!(
        engine.remembered_detached_selection_member(&key("out-b", "ws-away")),
        None
    );
}

/// Seed a retained previous view that has since left the ring: both the
/// observed and logical previous entries were recorded while in scope
/// (an executed change departing `ws-gone` to `ws-a`), and the retained
/// ring now keeps only `ws-a`. Covers both history lanes; Previous
/// resolution and dispatch clearing consult the logical pair.
fn seed_stale_previous(engine: &mut WorldEngine, shared: bool) {
    let scope: Vec<String> = ["ws-gone", "ws-a"]
        .iter()
        .map(|id| (*id).to_owned())
        .collect();
    if shared {
        engine
            .world
            .workspace
            .history
            .observe_shared(&scope, "ws-gone");
        engine
            .world
            .workspace
            .history
            .observe_shared(&scope, "ws-a");
        engine
            .world
            .workspace
            .history
            .record_shared_logical_change("ws-gone", "ws-a", &scope);
    } else {
        engine
            .world
            .workspace
            .history
            .observe("out-a", "ws-gone", &scope);
        engine
            .world
            .workspace
            .history
            .observe("out-a", "ws-a", &scope);
        engine
            .world
            .workspace
            .history
            .record_logical_change("out-a", "ws-gone", "ws-a", &scope);
    }
    ring(engine, "out-a", &["ws-a"]);
    view(engine, "out-a", "ws-a");
}

/// The restored in-scope order used to observe whether the retained entry
/// survives: a live entry resolves here, a cleared one does not.
fn restored_scope() -> Vec<String> {
    ["ws-gone", "ws-a"]
        .iter()
        .map(|id| (*id).to_owned())
        .collect()
}

#[test]
fn stale_previous_survives_preview_and_dispatch_clears_it() {
    for shared in [false, true] {
        let mut engine = detached_engine(shared);
        seed_stale_previous(&mut engine, shared);
        // The entry is retained but out of the retained ring's scope.
        let restored = restored_scope();
        let live = if shared {
            engine
                .world
                .workspace
                .history
                .peek_shared_logical_for(&restored, "ws-a")
                .target
        } else {
            engine
                .world
                .workspace
                .history
                .peek_logical_previous_for("out-a", &restored, "ws-a")
                .target
        };
        assert_eq!(
            live,
            crate::workspace_scope::PreviousTarget::Select("ws-gone".to_owned()),
            "the stale entry is retained before dispatch (shared={shared})"
        );
        let command = WorldCommand::SelectPrevious {
            output: Some(out("out-a")),
        };
        let history = engine.world.workspace.history.clone();
        assert_eq!(
            engine.preview_selection(&command),
            SelectionResolution::NoEffect {
                output: out("out-a"),
            },
            "an out-of-scope previous previews as no effect (shared={shared})"
        );
        assert_eq!(
            engine.world.workspace.history, history,
            "preview never clears the stale entry (shared={shared})"
        );

        // Dispatch clears exactly that entry (the accepted-run reconcile
        // validates live outputs first, so the arm helper is exercised at the
        // transaction boundary the command itself runs on).
        let target = engine.tx(|tx| tx.resolve_positional_selection(&command));
        assert!(matches!(
            target,
            SelectionTarget::NoEffect {
                stale_previous: true,
                ..
            }
        ));
        engine.tx(|tx| tx.forget_stale_previous(&out("out-a")));
        let cleared = if shared {
            engine
                .world
                .workspace
                .history
                .peek_shared_logical_for(&restored, "ws-a")
                .target
        } else {
            engine
                .world
                .workspace
                .history
                .peek_logical_previous_for("out-a", &restored, "ws-a")
                .target
        };
        assert_eq!(
            cleared,
            crate::workspace_scope::PreviousTarget::NoHistory,
            "dispatch clears the stale entry (shared={shared})"
        );
    }
}

// --- Review 5: host-owned redundant Desktop selects and detached
// per-output routing/supersession. ---

fn seed_redundant_desktop(engine: &mut WorldEngine) {
    ring(engine, "out-a", &["ws-home", "ws-away"]);
    view(engine, "out-a", "ws-home");
    native_binding(engine, "out-a", "n-home", "ws-home");
    native_binding(engine, "out-a", "n-away", "ws-away");
    member(engine, "win-home", "out-a", "ws-home");
    engine
        .world
        .focus
        .last_active_window
        .insert(key("out-a", "ws-home"), WindowId("win-home".to_owned()));
}

fn redundant_desktop_report(seq: u64) -> WorldReportV4 {
    command_report(
        seq,
        vec![screen("out-a", 0)],
        vec![fact("win-home", "out-a", 0)],
        vec![native_row("out-a", &["n-home", "n-away"], "n-home")],
        "out-a",
        "ws-home",
    )
}

#[test]
fn standalone_redundant_desktop_select_is_no_effect_without_detached_capability() {
    let mut engine = desktop_engine(false, false);
    seed_redundant_desktop(&mut engine);
    let (reply, dispositions) =
        accepted_with_dispositions(&mut engine, &redundant_desktop_report(10));
    assert!(
        reply.focus_request.is_none(),
        "a redundant Desktop select never invents focus: {:?}",
        reply.focus_request
    );
    assert!(
        engine.world.settlement.retained_selection.is_empty(),
        "a redundant Desktop select freezes no binding: {:?}",
        engine.world.settlement.retained_selection
    );
    assert!(
        engine.world.settlement.selection_scopes.is_empty(),
        "a redundant Desktop select retains no scope"
    );
    assert!(
        dispositions.iter().any(|entry| entry.seq == 10
            && entry.disposition == CommandDisposition::Executed(None)),
        "a redundant Desktop select is an ordinary executed no-op, never a redundant detached disposition: {dispositions:?}"
    );
}

#[test]
fn standalone_redundant_desktop_select_is_no_effect_with_detached_capability() {
    let mut engine = desktop_engine(true, false);
    seed_redundant_desktop(&mut engine);
    let (reply, dispositions) =
        accepted_with_dispositions(&mut engine, &redundant_desktop_report(10));
    assert!(
        reply.focus_request.is_none(),
        "a redundant Desktop select never invents focus: {:?}",
        reply.focus_request
    );
    assert!(
        engine.world.settlement.retained_selection.is_empty(),
        "a redundant Desktop select freezes no binding: {:?}",
        engine.world.settlement.retained_selection
    );
    assert!(
        engine.world.settlement.selection_scopes.is_empty(),
        "a redundant Desktop select retains no scope"
    );
    assert!(
        dispositions.iter().any(|entry| entry.seq == 10
            && entry.disposition == CommandDisposition::Executed(None)),
        "a redundant Desktop select is an ordinary executed no-op, never a redundant detached disposition: {dispositions:?}"
    );
}

#[test]
fn single_batch_select_round_trip_mints_no_selection_for_the_redundant_return() {
    let mut engine = desktop_engine(false, false);
    ring(&mut engine, "out-a", &["ws-1", "ws-2"]);
    view(&mut engine, "out-a", "ws-1");
    native_binding(&mut engine, "out-a", "n-1", "ws-1");
    native_binding(&mut engine, "out-a", "n-2", "ws-2");
    member(&mut engine, "win-1", "out-a", "ws-1");
    engine
        .world
        .focus
        .last_active_window
        .insert(key("out-a", "ws-1"), WindowId("win-1".to_owned()));
    let report = observation_report(
        10,
        vec![screen("out-a", 0)],
        vec![fact("win-1", "out-a", 0)],
        vec![native_row("out-a", &["n-1", "n-2"], "n-1")],
    );
    let queued = [
        BatchedCommand::new(10, select("out-a", "ws-2")),
        BatchedCommand::new(11, select("out-a", "ws-1")),
    ];
    let (outcome, settlements, scratch) = engine.handle_report_with_scratch(&report, &queued);
    let reply = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("batch must accept, got {other:?}"),
    };
    assert_eq!(settlements.len(), 2);
    assert!(
        settlements
            .iter()
            .all(|settlement| settlement.disposition == CommandDisposition::Executed(None)),
        "both selects settle successfully: {settlements:?}"
    );
    assert!(
        reply.focus_request.is_none(),
        "the redundant return invents no focus: {:?}",
        reply.focus_request
    );
    assert!(
        reply.switch_settled.is_empty(),
        "the superseded batch mints no terminal: {reply:?}"
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != "op-11"),
        "the redundant return freezes no binding of its own"
    );
    assert!(
        scratch.pending_selection.is_none(),
        "no pending selection survives publication"
    );
    assert_eq!(
        engine
            .world
            .workspace
            .views
            .get("out-a")
            .map(String::as_str),
        Some("ws-1"),
        "the batch ends on the origin view"
    );
}

#[test]
fn shared_redundant_select_dispatches_ordinary_desktop_on_each_output() {
    let mut engine = detached_engine(true);
    for output in ["out-a", "out-b"] {
        ring(&mut engine, output, &["ws-home", "ws-away"]);
        view(&mut engine, output, "ws-home");
        native_binding(&mut engine, output, "n-home", "ws-home");
        native_binding(&mut engine, output, "n-away", "ws-away");
    }
    member(&mut engine, "win-home-a", "out-a", "ws-home");
    member(&mut engine, "win-home-b", "out-b", "ws-home");
    member(&mut engine, "win-fs-b", "out-b", "ws-home");
    engine
        .world
        .focus
        .last_active_window
        .insert(key("out-a", "ws-home"), WindowId("win-home-a".to_owned()));
    engine
        .world
        .focus
        .last_active_window
        .insert(key("out-b", "ws-home"), WindowId("win-fs-b".to_owned()));
    let reply = accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![
                fact("win-home-a", "out-a", 0),
                fact("win-home-b", "out-b", 800),
                detached_fact("win-fs-b", "out-b", "surf-b", 900),
            ],
            vec![
                native_row("out-a", &["n-home", "n-away"], "n-home"),
                native_row("out-b", &["n-home", "n-away"], "n-home"),
            ],
            "out-a",
            "ws-home",
        ),
    );
    let flights = view_flights(&engine);
    assert_eq!(
        flights.len(),
        2,
        "the redundant shared select still dispatches each output's own plan: {flights:?}"
    );
    let mut by_output = BTreeMap::new();
    for flight in &flights {
        by_output.insert(
            flight.target.target_output.clone(),
            flight.detached_destination.clone(),
        );
    }
    assert_eq!(
        by_output.get(&out("out-a")),
        Some(&None),
        "the Desktop output keeps no detached destination"
    );
    assert_eq!(
        by_output.get(&out("out-b")),
        Some(&None),
        "the sibling's remembered detached member no longer dispatches: Shared selects Desktop"
    );
    assert!(
        !engine
            .world
            .focus
            .detached_cursor_guards
            .contains_key(&out("out-a")),
        "a Desktop-targeted sibling owns no detached cursor guard"
    );
    assert!(
        !engine
            .world
            .focus
            .detached_cursor_guards
            .contains_key(&out("out-b")),
        "no Shared output owns a detached cursor guard"
    );
    assert!(
        engine.world.settlement.retained_selection.is_empty(),
        "a redundant Shared select freezes no binding: {:?}",
        engine.world.settlement.retained_selection
    );
    assert!(
        reply.focus_request.is_none(),
        "a redundant Shared select invents no focus"
    );
}

#[test]
fn shared_changed_select_arms_no_cursor_guard_on_either_output() {
    let mut engine = detached_engine(true);
    for output in ["out-a", "out-b"] {
        ring(&mut engine, output, &["ws-home", "ws-away"]);
        view(&mut engine, output, "ws-home");
        native_binding(&mut engine, output, "n-home", "ws-home");
        native_binding(&mut engine, output, "n-away", "ws-away");
    }
    member(&mut engine, "win-a", "out-a", "ws-away");
    member(&mut engine, "win-fs-b", "out-b", "ws-away");
    engine
        .world
        .focus
        .last_active_window
        .insert(key("out-a", "ws-away"), WindowId("win-a".to_owned()));
    engine
        .world
        .focus
        .last_active_window
        .insert(key("out-b", "ws-away"), WindowId("win-fs-b".to_owned()));
    let reply = accepted(
        &mut engine,
        &command_report(
            10,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![
                fact("win-a", "out-a", 0),
                detached_fact("win-fs-b", "out-b", "surf-b", 900),
            ],
            vec![
                native_row("out-a", &["n-home", "n-away"], "n-home"),
                native_row("out-b", &["n-home", "n-away"], "n-home"),
            ],
            "out-a",
            "ws-away",
        ),
    );
    let flights = view_flights(&engine);
    assert_eq!(
        flights.len(),
        2,
        "both shared outputs dispatch: {flights:?}"
    );
    let mut by_output = BTreeMap::new();
    for flight in &flights {
        by_output.insert(
            flight.target.target_output.clone(),
            flight.detached_destination.clone(),
        );
    }
    assert_eq!(by_output.get(&out("out-a")), Some(&None));
    assert_eq!(
        by_output.get(&out("out-b")),
        Some(&None),
        "the detached sibling selects ordinary Desktop in Shared mode"
    );
    assert!(
        !engine
            .world
            .focus
            .detached_cursor_guards
            .contains_key(&out("out-a")),
        "the ordinary Desktop sibling never receives a detached guard"
    );
    assert!(
        !engine
            .world
            .focus
            .detached_cursor_guards
            .contains_key(&out("out-b")),
        "no Shared output arms the detached guard"
    );
    assert!(
        reply.focus_request.is_none(),
        "no eligible remembered focus candidate in this fixture: the binding stays focusless"
    );
}

#[test]
fn shared_same_home_select_mints_ordinary_flights_without_partial_carrier() {
    let mut engine = detached_engine(true);
    for (output, window) in [("out-a", "win-fs-a"), ("out-b", "win-fs-b")] {
        ring(&mut engine, output, &["ws-home", "ws-away"]);
        view(&mut engine, output, "ws-home");
        native_binding(&mut engine, output, "n-home", "ws-home");
        native_binding(&mut engine, output, "n-away", "ws-away");
        member(&mut engine, window, output, "ws-home");
        engine
            .world
            .focus
            .last_active_window
            .insert(key(output, "ws-home"), WindowId(window.to_owned()));
    }
    let screens = || vec![screen("out-a", 0), screen("out-b", 800)];
    // A same-home Shared select mints ordinary Desktop flights on both
    // outputs: no detached destinations, no partial skip for a read-gap
    // sibling, and no binding carrier to rekey.
    accepted(
        &mut engine,
        &command_report(
            10,
            screens(),
            vec![
                detached_fact("win-fs-a", "out-a", "surf-a", 100),
                detached_fact("win-fs-b", "out-b", "surf-b", 900),
            ],
            vec![
                native_row("out-a", &["n-home", "n-away"], "n-home"),
                native_row("out-b", &["n-home", "n-away"], "n-home"),
            ],
            "out-a",
            "ws-home",
        ),
    );
    let flights = view_flights(&engine);
    assert_eq!(
        flights.len(),
        2,
        "one ordinary flight per output: {flights:?}"
    );
    assert!(
        flights
            .iter()
            .all(|flight| flight.detached_destination.is_none()),
        "no Shared flight carries a detached destination"
    );
    assert!(
        engine.world.settlement.retained_selection.is_empty(),
        "a same-home Shared select freezes no binding carrier"
    );

    // A second same-home select while out-b reads a physical gap still
    // supersedes both flights under the new command: there is no partial
    // detached return and no rekeyed sibling carrier.
    accepted(
        &mut engine,
        &command_report(
            11,
            screens(),
            vec![detached_fact("win-fs-a", "out-a", "surf-a", 100)],
            vec![
                detached_row("out-a", &["n-home", "n-away"], "surf-a"),
                gap_row("out-b", &["n-home", "n-away"]),
            ],
            "out-a",
            "ws-home",
        ),
    );
    let flights = view_flights(&engine);
    assert_eq!(
        flights.len(),
        2,
        "both outputs supersede together: {flights:?}"
    );
    assert!(
        flights
            .iter()
            .all(|flight| flight.command_seq == Some(11) && flight.detached_destination.is_none()),
        "the latest Shared select owns both ordinary flights: {flights:?}"
    );
    assert!(
        engine.world.settlement.retained_selection.is_empty(),
        "no partial-return carrier survives"
    );

    // Fresh coherent Desktop echoes settle both flights ordinarily.
    accepted(
        &mut engine,
        &observation_report(
            12,
            screens(),
            vec![
                detached_fact("win-fs-a", "out-a", "surf-a", 100),
                detached_fact("win-fs-b", "out-b", "surf-b", 900),
            ],
            vec![
                native_row("out-a", &["n-home", "n-away"], "n-home"),
                native_row("out-b", &["n-home", "n-away"], "n-home"),
            ],
        ),
    );
    assert!(view_flights(&engine).is_empty(), "both flights settle");
    for output in ["out-a", "out-b"] {
        assert_eq!(
            engine.world.workspace.views.get(output).map(String::as_str),
            Some("ws-home")
        );
    }
}

#[test]
fn detached_same_batch_all_exact_supersession_drops_the_pending_carrier() {
    let mut engine = detached_engine(false);
    ring(&mut engine, "out-a", &["ws-home", "ws-away"]);
    view(&mut engine, "out-a", "ws-home");
    native_binding(&mut engine, "out-a", "n-home", "ws-home");
    native_binding(&mut engine, "out-a", "n-away", "ws-away");
    member(&mut engine, "win-fs-home", "out-a", "ws-home");
    engine
        .world
        .focus
        .last_active_window
        .insert(key("out-a", "ws-home"), WindowId("win-fs-home".to_owned()));
    let report = observation_report(
        10,
        vec![screen("out-a", 0)],
        vec![detached_fact("win-fs-home", "out-a", "surf-home", 100)],
        vec![detached_row("out-a", &["n-home", "n-away"], "surf-home")],
    );
    // The first select has no remembered focus for the empty away
    // workspace, so it leaves an unfrozen pending carrier and its view
    // flight; the second already reads the exact detached home, so it
    // supersedes the only planned flight before publication.
    let queued = [
        BatchedCommand::new(10, select("out-a", "ws-away")),
        BatchedCommand::new(11, select("out-a", "ws-home")),
    ];
    let (outcome, settlements, scratch) = engine.handle_report_with_scratch(&report, &queued);
    let reply = match outcome {
        WorldOutcome::Accepted(reply) => reply,
        other => panic!("batch must accept, got {other:?}"),
    };
    assert_eq!(settlements.len(), 2, "both selects settle: {settlements:?}");
    assert!(
        matches!(
            settlements[0].disposition,
            CommandDisposition::Executed(None)
        ),
        "the away select executes: {settlements:?}"
    );
    assert!(
        matches!(
            settlements[1].disposition,
            CommandDisposition::RedundantDetached(_)
        ),
        "the exact detached home select is redundant: {settlements:?}"
    );
    assert!(
        scratch.pending_selection.is_none(),
        "an all-exact batch drops its superseded pending carrier"
    );
    assert!(
        engine.world.settlement.retained_selection.is_empty(),
        "no frozen binding outlives the superseded flight: {:?}",
        engine.world.settlement.retained_selection
    );
    assert!(
        view_flights(&engine).is_empty(),
        "the superseded away flight retires"
    );
    assert!(
        reply.switch_settled.is_empty(),
        "the superseded batch mints no terminal: {reply:?}"
    );
    assert_eq!(
        engine
            .world
            .workspace
            .views
            .get("out-a")
            .map(String::as_str),
        Some("ws-home"),
        "the batch ends on the exact home view"
    );
}

#[test]
fn exact_detached_return_replaces_the_binding_but_keeps_the_published_predecessor() {
    let mut engine = detached_engine(false);
    let desktop_fs = |window: &str, x: i32, native: &str| {
        let mut win = fact(window, "out-a", x);
        win.fullscreen = Some(true);
        win.native_workspace = NativeWorkspaceFact::Value(native.to_owned());
        win
    };
    // Boot through real intake: both fullscreen windows home on their
    // native desktops; logical IDs come from the reply roster.
    let mut boot_report = observation_report(
        9,
        vec![screen("out-a", 0)],
        vec![
            desktop_fs("win-fs-1", 100, "n-1"),
            desktop_fs("win-fs-2", 200, "n-2"),
        ],
        vec![native_row("out-a", &["n-1", "n-2"], "n-1")],
    );
    boot_report.focused_global = "win-fs-1".to_owned();
    boot_report.foreground_known = true;
    let boot = accepted(&mut engine, &boot_report);
    let logical_for = |native: &str| {
        boot.workspaces
            .iter()
            .find(|row| row.output.0 == "out-a" && row.native_binding.as_deref() == Some(native))
            .unwrap_or_else(|| panic!("{native}-backed workspace"))
            .id
            .clone()
    };
    let ws_1 = logical_for("n-1");
    let ws_2 = logical_for("n-2");
    // Record canonical focus memory for both homes through the real
    // Focus command lane; the detached plan reads exactly this slot.
    for (seq, window) in [(10u64, "win-fs-1"), (11u64, "win-fs-2")] {
        let mut focus_report = report(
            seq,
            seq,
            vec![screen("out-a", 0)],
            vec![
                desktop_fs("win-fs-1", 100, "n-1"),
                desktop_fs("win-fs-2", 200, "n-2"),
            ],
            Some(seq),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId(window.to_owned())),
            }),
        );
        focus_report.native = vec![native_row("out-a", &["n-1", "n-2"], "n-1")];
        focus_report.focused_global = window.to_owned();
        focus_report.foreground_known = true;
        accepted(&mut engine, &focus_report);
    }
    let windows = || {
        vec![
            detached_fact("win-fs-1", "out-a", "surf-1", 100),
            detached_fact("win-fs-2", "out-a", "surf-2", 200),
        ]
    };
    accepted(
        &mut engine,
        &command_report(
            12,
            vec![screen("out-a", 0)],
            windows(),
            vec![native_row("out-a", &["n-1", "n-2"], "n-1")],
            "out-a",
            &ws_1,
        ),
    );
    let flights = view_flights(&engine);
    assert_eq!(flights.len(), 1, "the same-home detached return dispatches");
    assert_eq!(
        flights[0]
            .detached_destination
            .as_ref()
            .map(|destination| destination.surface.clone()),
        Some(detached_ref("out-a", "surf-1"))
    );
    let binding = engine
        .world
        .settlement
        .retained_selection
        .get(&out("out-a"))
        .expect("the return freezes a pending binding");
    assert!(
        binding
            .view_targets
            .get(&out("out-a"))
            .is_some_and(|target| target.is_pending()),
        "the detached obligation is still pending"
    );
    let scope = engine
        .world
        .settlement
        .selection_scopes
        .get(&out("out-a"))
        .expect("the same-home return freezes a selection scope");
    assert_eq!(
        scope.selected,
        vec![key("out-a", &ws_1)],
        "the return selects exactly its same-home detached destination"
    );
    assert!(
        scope.departing.is_empty(),
        "the return departs from nothing: the effective view already is the \
         selected workspace, so the producer filter in retain_view_planned \
         must exclude the selected workspace from departing \
         (selected/departing disjointness): {:?}",
        scope.departing
    );

    // The prior publication survives in the new flight, not as an obsolete
    // selection binding or scope with independent settlement authority.
    let previous_revision = binding.rev;
    let (returned, dispositions) = accepted_with_dispositions(
        &mut engine,
        &command_report(
            13,
            vec![screen("out-a", 0)],
            windows(),
            vec![detached_row("out-a", &["n-1", "n-2"], "surf-2")],
            "out-a",
            &ws_2,
        ),
    );
    let flights = view_flights(&engine);
    assert_eq!(flights.len(), 1, "one latest selection flight");
    assert_eq!(flights[0].target.operation_id, "op-13");
    assert_eq!(
        engine.world.settlement.view_predecessors[&out("out-a")][0].operation_id,
        "op-12"
    );
    assert_eq!(
        engine.world.settlement.retained_selection[&out("out-a")].parent_op,
        "op-13",
        "the old selection binding is pruned"
    );
    assert_ne!(
        engine.world.settlement.selection_scopes[&out("out-a")].rev,
        previous_revision,
        "the old selection scope is pruned"
    );
    assert!(
        dispositions
            .iter()
            .any(|entry| entry.seq == 13
                && matches!(entry.disposition, CommandDisposition::Executed(_))),
        "a published predecessor prevents an exact redundant disposition: {dispositions:?}"
    );
    assert!(returned.focus_request.is_none());
}

// --- Review 7/8 M4: same-logical Desktop return from an unhomed detached
// fullscreen source. The scene keeps the logical view and native binding
// already exact, so a successful proof retains only the staged View flight.

/// `ws-home` is already the logical view with existing native binding
/// `n-home`; the physical current is the unhomed detached surface `surf-a`.
fn seed_unhomed_return(engine: &mut WorldEngine) {
    ring(engine, "out-a", &["ws-home"]);
    view(engine, "out-a", "ws-home");
    native_binding(engine, "out-a", "n-home", "ws-home");
}

fn unhomed_return_windows() -> Vec<WindowFact> {
    vec![detached_fact("win-fs", "out-a", "surf-a", 100)]
}

fn unhomed_return_native() -> Vec<NativeObservation> {
    vec![detached_row("out-a", &["n-home"], "surf-a")]
}

fn explicit_return_report(
    seq: u64,
    windows: Vec<WindowFact>,
    native: Vec<NativeObservation>,
) -> WorldReportV4 {
    command_report(
        seq,
        vec![screen("out-a", 0)],
        windows,
        native,
        "out-a",
        "ws-home",
    )
}

fn held_screen_row(output: &str) -> HeldScreenRow {
    HeldScreenRow {
        output: out(output),
        ordinal: 1,
        diagnostic: RowDiagnostic {
            scope: AuthorityScope::Output(out(output)),
            row: RowDiagnosticLane::Screen,
            id: Some(output.to_owned()),
            kind: RowDiagnosticKind::Unreadable,
        },
    }
}

fn held_native_row(output: &str) -> HeldNativeRow {
    HeldNativeRow {
        output: out(output),
        ordinal: 1,
        order_len: 1,
        diagnostic: RowDiagnostic {
            scope: AuthorityScope::Output(out(output)),
            row: RowDiagnosticLane::Native,
            id: Some(output.to_owned()),
            kind: RowDiagnosticKind::Unreadable,
        },
    }
}

fn held_window_row(window: &str, output: &str) -> HeldWindowRow {
    HeldWindowRow {
        window: WindowId(window.to_owned()),
        ordinal: 1,
        output: Some(out(output)),
        has_native_workspace: false,
        diagnostic: Some(RowDiagnostic {
            scope: AuthorityScope::Output(out(output)),
            row: RowDiagnosticLane::Window,
            id: Some(window.to_owned()),
            kind: RowDiagnosticKind::InvalidFact,
        }),
        kind: RowDiagnosticKind::InvalidFact,
    }
}

#[test]
fn desktop_return_proves_single_output_with_missing_home_hold() {
    let mut engine = detached_engine(false);
    seed_unhomed_return(&mut engine);
    let reply = accepted(
        &mut engine,
        &explicit_return_report(10, unhomed_return_windows(), unhomed_return_native()),
    );
    let derived = engine.world.staged.derived[&WindowId("win-fs".to_owned())];
    assert!(
        derived.hold && derived.hold_for_missing_detached_home,
        "the source carries only a Missing-Home hold"
    );
    let flights = view_flights(&engine);
    assert_eq!(
        flights.len(),
        1,
        "the bound return keeps a View: {flights:?}"
    );
    assert_eq!(flights[0].target.target_output, out("out-a"));
    assert_eq!(flights[0].target.target_workspace, "ws-home");
    assert!(
        flights[0].detached_destination.is_none(),
        "the physical source is the return, not a new destination"
    );
    assert!(
        reply
            .transfers
            .iter()
            .any(|row| row.kind == TransferKind::View
                && row.target_output == out("out-a")
                && row.detached_destination.is_none()),
        "the effect is one destination-free View row: {:?}",
        reply.transfers
    );
    assert!(reply.focus_request.is_none(), "the return is focusless");
}

#[test]
fn desktop_return_refuses_held_screen_elsewhere() {
    let mut engine = detached_engine(false);
    seed_unhomed_return(&mut engine);
    let mut report = explicit_return_report(10, unhomed_return_windows(), unhomed_return_native());
    report.held_screens.push(held_screen_row("out-b"));
    let (_, scratch) = accepted_with_scratch(&mut engine, &report);
    assert!(
        view_flights(&engine).is_empty(),
        "a held screen refuses the whole proof even when the source output is valid"
    );
    assert!(scratch.pending_selection.is_none());
}

#[test]
fn desktop_return_refuses_held_native_elsewhere() {
    let mut engine = detached_engine(false);
    seed_unhomed_return(&mut engine);
    let mut report = explicit_return_report(10, unhomed_return_windows(), unhomed_return_native());
    report.screens.push(screen("out-b", 800));
    report.held_native.push(held_native_row("out-b"));
    let (_, scratch) = accepted_with_scratch(&mut engine, &report);
    assert!(
        view_flights(&engine).is_empty(),
        "a held native row refuses the whole proof"
    );
    assert!(scratch.pending_selection.is_none());
}

#[test]
fn desktop_return_refuses_held_window_elsewhere() {
    let mut engine = detached_engine(false);
    seed_unhomed_return(&mut engine);
    let mut report = explicit_return_report(10, unhomed_return_windows(), unhomed_return_native());
    report
        .held_windows
        .push(held_window_row("win-bad", "out-b"));
    let (_, scratch) = accepted_with_scratch(&mut engine, &report);
    assert!(
        view_flights(&engine).is_empty(),
        "a held window row refuses the whole proof"
    );
    assert!(scratch.pending_selection.is_none());
}

#[test]
fn desktop_return_refuses_intrinsic_held_source_peer() {
    let mut engine = detached_engine(false);
    seed_unhomed_return(&mut engine);
    let mut peer = detached_fact("win-peer", "out-a", "surf-a", 200);
    peer.minimized = None;
    let mut windows = unhomed_return_windows();
    windows.push(peer);
    let (_, scratch) = accepted_with_scratch(
        &mut engine,
        &explicit_return_report(10, windows, unhomed_return_native()),
    );
    let derived = engine.world.staged.derived[&WindowId("win-peer".to_owned())];
    assert!(
        derived.hold && !derived.hold_for_missing_detached_home,
        "the peer carries an intrinsic hold, not a Missing-Home hold"
    );
    assert!(
        view_flights(&engine).is_empty(),
        "an intrinsically held peer on the exact source surface invalidates the whole proof"
    );
    assert!(scratch.pending_selection.is_none());
}

#[test]
fn desktop_return_allows_intrinsic_hold_on_unaffected_output() {
    let mut engine = detached_engine(false);
    seed_unhomed_return(&mut engine);
    let mut other = fact("win-other", "out-b", 800);
    other.minimized = None;
    let mut windows = unhomed_return_windows();
    windows.push(other);
    let mut report = explicit_return_report(10, windows, unhomed_return_native());
    report.screens.push(screen("out-b", 800));
    report.native.push(native_row("out-b", &["n-two"], "n-two"));
    let reply = accepted(&mut engine, &report);
    let derived = engine.world.staged.derived[&WindowId("win-other".to_owned())];
    assert!(
        derived.hold && !derived.hold_for_missing_detached_home,
        "the unaffected output's window carries an intrinsic hold"
    );
    assert_eq!(
        view_flights(&engine).len(),
        1,
        "an intrinsic hold outside the source surface is not a veto"
    );
    assert!(reply.focus_request.is_none());
}

#[test]
fn desktop_return_requires_explicit_selection_intent() {
    let mut engine = detached_engine(false);
    seed_unhomed_return(&mut engine);
    let mut report = report(
        10,
        10,
        vec![screen("out-a", 0)],
        unhomed_return_windows(),
        Some(10),
        Some(WorldCommand::SelectRelative {
            output: Some(out("out-a")),
            delta: 1,
        }),
    );
    report.native = unhomed_return_native();
    let (_, scratch) = accepted_with_scratch(&mut engine, &report);
    assert!(
        view_flights(&engine).is_empty(),
        "Selection intent never uses the explicit Desktop return proof"
    );
    assert!(scratch.pending_selection.is_none());
}

#[test]
fn shared_desktop_return_proves_each_affected_output() {
    let mut engine = detached_engine(true);
    for output in ["out-a", "out-b"] {
        ring(&mut engine, output, &["ws-home"]);
        view(&mut engine, output, "ws-home");
        native_binding(&mut engine, output, "n-home", "ws-home");
    }
    let mut report = report(
        10,
        10,
        vec![screen("out-a", 0), screen("out-b", 800)],
        vec![
            detached_fact("win-fs-a", "out-a", "surf-a", 100),
            detached_fact("win-fs-b", "out-b", "surf-b", 900),
        ],
        Some(10),
        Some(select("out-a", "ws-home")),
    );
    report.native = vec![
        detached_row("out-a", &["n-home"], "surf-a"),
        detached_row("out-b", &["n-home"], "surf-b"),
    ];
    let reply = accepted(&mut engine, &report);
    let mut outputs: Vec<String> = view_flights(&engine)
        .iter()
        .map(|flight| flight.target.target_output.0.clone())
        .collect();
    outputs.sort();
    assert_eq!(
        outputs,
        vec!["out-a".to_owned(), "out-b".to_owned()],
        "each affected Shared output proves its own same-logical return"
    );
    assert!(
        view_flights(&engine)
            .iter()
            .all(|flight| flight.detached_destination.is_none()),
        "a proved Shared return is destination-free"
    );
    assert!(
        reply.focus_request.is_none(),
        "Shared returns stay focusless"
    );
}

#[test]
fn shared_select_mints_ordinary_flights_regardless_of_detached_sibling_current() {
    let mut engine = detached_engine(true);
    for output in ["out-a", "out-b"] {
        ring(&mut engine, output, &["ws-home", "ws-away"]);
        native_binding(&mut engine, output, "n-home", "ws-home");
        native_binding(&mut engine, output, "n-away", "ws-away");
    }
    view(&mut engine, "out-a", "ws-away");
    view(&mut engine, "out-b", "ws-home");
    member(&mut engine, "win-fs-a", "out-a", "ws-away");
    engine
        .world
        .focus
        .last_active_window
        .insert(key("out-a", "ws-away"), WindowId("win-fs-a".to_owned()));
    let mut report = report(
        10,
        10,
        vec![screen("out-a", 0), screen("out-b", 800)],
        vec![
            detached_fact("win-fs-a", "out-a", "surf-a", 100),
            detached_fact("win-fs-b", "out-b", "surf-b", 900),
        ],
        Some(10),
        Some(select("out-a", "ws-away")),
    );
    report.native = vec![
        detached_row("out-a", &["n-home", "n-away"], "surf-a"),
        detached_row("out-b", &["n-home", "n-away"], "surf-b"),
    ];
    accepted(&mut engine, &report);
    let flights = view_flights(&engine);
    assert_eq!(
        flights.len(),
        2,
        "every affected output mints an ordinary flight: {flights:?}"
    );
    let mut outputs: Vec<String> = flights
        .iter()
        .map(|flight| flight.target.target_output.0.clone())
        .collect();
    outputs.sort();
    assert_eq!(outputs, vec!["out-a".to_owned(), "out-b".to_owned()]);
    assert!(
        flights
            .iter()
            .all(|flight| flight.target.target_workspace == "ws-away"
                && flight.detached_destination.is_none()),
        "Shared selects Desktop on the exact-detached sibling too: {flights:?}"
    );
}

#[test]
fn shared_select_mints_ordinary_flights_despite_unproved_sibling_surface() {
    let mut engine = detached_engine(true);
    for output in ["out-a", "out-b"] {
        ring(&mut engine, output, &["ws-home"]);
        view(&mut engine, output, "ws-home");
    }
    // The sibling's surface peer is intrinsically held. Shared ordinary
    // Desktop fan-out no longer proof-gates a sibling flight, so both
    // outputs still mint; the staging hold itself is asserted below.
    native_binding(&mut engine, "out-a", "n-home", "ws-home");
    let mut sibling_peer = detached_fact("win-peer-b", "out-b", "surf-b", 950);
    sibling_peer.minimized = None;
    let mut report = report(
        10,
        10,
        vec![screen("out-a", 0), screen("out-b", 800)],
        vec![
            detached_fact("win-fs-a", "out-a", "surf-a", 100),
            detached_fact("win-fs-b", "out-b", "surf-b", 900),
            sibling_peer,
        ],
        Some(10),
        Some(select("out-a", "ws-home")),
    );
    report.native = vec![
        detached_row("out-a", &["n-home"], "surf-a"),
        detached_row("out-b", &["n-home"], "surf-b"),
    ];
    let (_, scratch) = accepted_with_scratch(&mut engine, &report);
    let sibling = engine.world.staged.derived[&WindowId("win-peer-b".to_owned())];
    assert!(
        sibling.hold && !sibling.hold_for_missing_detached_home,
        "the sibling surface carries an intrinsic hold"
    );
    let flights = view_flights(&engine);
    assert_eq!(
        flights.len(),
        2,
        "both outputs mint ordinary flights: {flights:?}"
    );
    let mut outputs: Vec<String> = flights
        .iter()
        .map(|flight| flight.target.target_output.0.clone())
        .collect();
    outputs.sort();
    assert_eq!(outputs, vec!["out-a".to_owned(), "out-b".to_owned()]);
    assert!(
        flights
            .iter()
            .all(|flight| flight.detached_destination.is_none()),
        "no Shared flight carries a detached destination"
    );
    assert_eq!(
        engine
            .world
            .workspace
            .views
            .get("out-b")
            .map(String::as_str),
        Some("ws-home"),
        "the unproved sibling keeps the shared logical target"
    );
    assert!(
        scratch.pending_selection.is_none(),
        "a same-home Shared select freezes no pending selection"
    );
}

#[test]
fn prehome_detached_third_workspace_follow_send_publishes_exact_disjoint_after_shown() {
    // Note 1 (consolidated remediation review), third-workspace fixture:
    // `win-fs` is prehomed on a native desktop, enters its detached
    // surface there, and the detached current is proved, while a
    // desktop follow-send between the other two workspaces carries a
    // readable native workspace on its mover leg. Neither send leg
    // includes the detached exception, so the pair lane never sees
    // the born-fullscreen placeholder.
    let mut engine = detached_engine(false);
    let desktop = |window: &str, x: i32, native: &str| {
        let mut fact = fact(window, "out-a", x);
        fact.native_workspace = NativeWorkspaceFact::Value(native.to_owned());
        fact
    };
    let prehome_windows = || {
        let mut win_fs = fact("win-fs", "out-a", 100);
        win_fs.fullscreen = Some(true);
        win_fs.native_workspace = NativeWorkspaceFact::Value("n-detached".to_owned());
        vec![
            desktop("win-home", 0, "n-home"),
            desktop("win-away", 200, "n-away"),
            win_fs,
        ]
    };
    let detached_windows = || {
        vec![
            desktop("win-home", 0, "n-home"),
            desktop("win-away", 200, "n-away"),
            detached_fact("win-fs", "out-a", "surf-detached", 100),
        ]
    };
    // Report 1 (boot): adopt the three-workspace native roster through
    // real intake; logical IDs come from the reply roster.
    let boot = accepted(
        &mut engine,
        &observation_report(
            1,
            vec![screen("out-a", 0)],
            vec![
                desktop("win-home", 0, "n-home"),
                desktop("win-away", 200, "n-away"),
            ],
            vec![native_row(
                "out-a",
                &["n-home", "n-away", "n-detached"],
                "n-home",
            )],
        ),
    );
    let logical_for = |native: &str| {
        boot.workspaces
            .iter()
            .find(|row| row.output.0 == "out-a" && row.native_binding.as_deref() == Some(native))
            .unwrap_or_else(|| panic!("{native}-backed workspace"))
            .id
            .clone()
    };
    let ws_home = logical_for("n-home");
    let ws_away = logical_for("n-away");
    let ws_detached = logical_for("n-detached");
    // Report 2: `win-fs` is still a fullscreen window on its native
    // desktop, so real intake homing retains its detached-workspace home.
    accepted(
        &mut engine,
        &observation_report(
            2,
            vec![screen("out-a", 0)],
            prehome_windows(),
            vec![native_row(
                "out-a",
                &["n-home", "n-away", "n-detached"],
                "n-home",
            )],
        ),
    );
    assert_eq!(
        engine
            .world
            .workspace
            .members
            .get(&WindowId("win-fs".to_owned()))
            .map(|member| member.home.clone()),
        Some(key("out-a", &ws_detached)),
        "the prehome report retains the fullscreen window's native home"
    );
    // Report 3: `win-fs` enters its detached surface and the native
    // row proves it current before any send is issued.
    accepted(
        &mut engine,
        &observation_report(
            3,
            vec![screen("out-a", 0)],
            detached_windows(),
            vec![detached_row(
                "out-a",
                &["n-home", "n-away", "n-detached"],
                "surf-detached",
            )],
        ),
    );
    assert_eq!(
        engine.tx(|tx| tx.physical_current_ref(&out("out-a"))),
        Some(ViewRef::Detached(detached_ref("out-a", "surf-detached"))),
        "detached current is proved before the follow-send"
    );
    assert_eq!(
        engine.tx(|tx| tx
            .retained_detached_home(&WindowId("win-fs".to_owned()))
            .cloned()),
        Some(key("out-a", &ws_detached)),
        "the prehomed detached window keeps its retained home"
    );
    for workspace in [&ws_home, &ws_away, &ws_detached] {
        assert!(
            !engine
                .world
                .hold_reasons
                .contains_key(&key("out-a", workspace)),
            "the {workspace} scope is not held before the send: {:?}",
            engine.world.hold_reasons
        );
    }
    // Report 4: follow-send the desktop mover from the home workspace
    // to the away workspace while the detached surface on the third
    // workspace remains proved current.
    let mut send_report = report(
        4,
        4,
        vec![screen("out-a", 0)],
        detached_windows(),
        Some(4),
        Some(WorldCommand::Send {
            window: crate::directional::WindowSubject::Window(WindowId("win-home".to_owned())),
            target_output: out("out-a"),
            target_workspace: crate::directional::WorkspaceId(ws_away.clone()),
            follow: true,
        }),
    );
    send_report.native = vec![detached_row(
        "out-a",
        &["n-home", "n-away", "n-detached"],
        "surf-detached",
    )];
    send_report.focused_global = "win-home".to_owned();
    send_report.foreground_known = true;
    let (reply, dispositions) = accepted_with_dispositions(&mut engine, &send_report);
    assert!(
        dispositions
            .iter()
            .any(|entry| entry.seq == 4
                && matches!(entry.disposition, CommandDisposition::Executed(_))),
        "the follow-send executes and never reads ScopeHeld: {dispositions:?}"
    );
    let shown = reply
        .focus_request
        .as_ref()
        .expect("follow retains focus")
        .after_shown
        .as_ref()
        .expect("follow freezes AfterShown");
    assert_eq!(
        shown.selected,
        vec![crate::world_report::AfterShownScope {
            out: out("out-a"),
            ws: ws_away.clone(),
        }],
        "follow publication selects exactly its destination: {shown:?}"
    );
    assert_eq!(
        shown.departing,
        vec![crate::world_report::AfterShownScope {
            out: out("out-a"),
            ws: ws_detached.clone(),
        }],
        "follow publication departs exactly from the proved detached view: {shown:?}"
    );
    crate::world_reply_validation::validate_reply_v4(&reply, engine.capabilities())
        .expect("detached follow-send reply validates");
}
