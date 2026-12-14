use crate::connection::{HostCapabilities, NativeSelectorScope};
use crate::directional::{Direction, OutputId, WindowId, WindowSubject, WorkspaceId};
use crate::ids::NativeWorkspaceId;
use crate::world_engine::WorldEngine;
use crate::world_report::{
    ArrivalBracket, ArrivalLocation, FocusChange, FocusChanges, FocusDisposition, FocusFeedback,
    FocusRequest, FrameSetter, NativeObservation, NativeOccupancy, NativeWorkspaceFact,
    TransferKind, VisibilityReason, VisibilitySample, WindowFact, WorkspaceRef, WorldCommand,
    WorldReplyV4, WorldReportV4,
};
use crate::world_v4_support_tests::{accepted, fact, report_full, screen};

fn engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-a",
        HostCapabilities {
            host_owned: true,
            native_selector_scope: NativeSelectorScope::PrimaryOnly,
            non_overlay_pager: true,
            warp: true,
            // Synthetic facts carry typed sticky/maximize rows.
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
        Vec::new(),
    )
    .expect("primary-only generation")
}

fn native(output: &str, order: &[&str], current: &str) -> NativeObservation {
    NativeObservation {
        output: OutputId(output.to_owned()),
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

fn window_fact(window: &str, output: &str, native_id: &str) -> WindowFact {
    let x = if output == "out-a" { 8 } else { 808 };
    let mut fact = fact(window, output, x);
    fact.native_workspace = NativeWorkspaceFact::Value(native_id.to_owned());
    fact
}

/// Canonical primary-only seed: A is the designated primary with two
/// native rows (current `native-a2`); B is the static one-row secondary.
fn base_report() -> WorldReportV4 {
    let mut report = report_full(
        1,
        1,
        vec![screen("out-a", 0), screen("out-b", 800)],
        vec![
            window_fact("win-a", "out-a", "native-a2"),
            window_fact("win-b", "out-b", "native-b1"),
        ],
        Vec::new(),
        "win-a",
        None,
        None,
    );
    report.adapter_incarnation = "adapter-a".to_owned();
    report.native = vec![
        native("out-a", &["native-a1", "native-a2"], "native-a2"),
        native("out-b", &["native-b1"], "native-b1"),
    ];
    report.primary_output = Some(OutputId("out-a".to_owned()));
    report.action_outputs = vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())];
    report
}

fn report_at(base: &WorldReportV4, seq: u64) -> WorldReportV4 {
    let mut report = base.clone();
    report.observation_seq = seq;
    report.request_seq = seq;
    report.request_id = format!("req-{seq}");
    report.command_seq = None;
    report.command = None;
    report
}

fn command_report_at(base: &WorldReportV4, seq: u64, command: WorldCommand) -> WorldReportV4 {
    let mut report = report_at(base, seq);
    report.command_seq = Some(seq);
    report.command = Some(command);
    report
}

fn view_of(reply: &WorldReplyV4, output: &str) -> Option<String> {
    reply
        .outputs
        .iter()
        .find(|row| row.output.0 == output)
        .and_then(|row| row.logical_view.clone())
}

fn workspace_bound(reply: &WorldReplyV4, output: &str, binding: &str) -> String {
    reply
        .workspaces
        .iter()
        .find(|row| row.output.0 == output && row.native_binding.as_deref() == Some(binding))
        .unwrap_or_else(|| panic!("{output} has a workspace bound to {binding}"))
        .id
        .clone()
}

fn window_transfer<'a>(
    reply: &'a WorldReplyV4,
    window: &str,
) -> &'a crate::world_report::TransferTargetV4 {
    reply
        .transfers
        .iter()
        .find(|row| matches!(&row.kind, TransferKind::Window(id) if id.0 == window))
        .expect("window transfer")
}

/// Move the member to its reported native target home and align the
/// observed frame, without any focus or show feedback.
fn report_plain_arrival(
    report: &mut WorldReportV4,
    issued: &WorldReplyV4,
    mover: usize,
    native_home: &str,
) {
    let mover_id = report.windows[mover].window.clone();
    let transfer = window_transfer(issued, mover_id.0.as_str()).clone();
    report.windows[mover].output = Some(transfer.target_output.clone());
    report.windows[mover].native_workspace = NativeWorkspaceFact::Value(native_home.to_owned());
    if let Some(frame) = issued
        .windows
        .iter()
        .find(|row| row.lifetime == mover_id)
        .and_then(|row| row.effective_frame)
    {
        report.windows[mover].rect = Some(frame);
    }
}

/// Build the host-observed follow arrival: the mover is reported at its
/// native target home and the host reports the activation change with a
/// correlated accepted focus feedback bracket.
fn report_follow_arrival(
    report: &mut WorldReportV4,
    issued: &WorldReplyV4,
    mover: usize,
    native_home: &str,
    focus: &FocusRequest,
) {
    report_plain_arrival(report, issued, mover, native_home);
    let mover_id = report.windows[mover].window.clone();
    let transfer = window_transfer(issued, mover_id.0.as_str()).clone();
    let frozen_frame = |window: &WindowId| {
        issued
            .windows
            .iter()
            .find(|row| &row.lifetime == window)
            .and_then(|row| row.effective_frame)
    };
    // Every member frozen at the transfer target home needs a bracket
    // (the existing occupant plus the follow mover).
    let mut members: Vec<WindowId> = issued
        .windows
        .iter()
        .filter(|row| {
            row.output == transfer.target_output && row.workspace == transfer.target_workspace
        })
        .map(|row| row.lifetime.clone())
        .collect();
    if !members.contains(&mover_id) {
        members.push(mover_id.clone());
    }
    let obs = report.observation_seq;
    let mut arrival = Vec::with_capacity(members.len());
    for member in &members {
        let window = report
            .windows
            .iter()
            .find(|row| &row.window == member)
            .unwrap_or_else(|| panic!("{} has an observed arrival fact", member.0));
        let sample = VisibilitySample {
            obs,
            lifetime_matched: Some(true),
            visibility: window.visibility,
            minimized: Some(false),
            host_hidden: Some(false),
        };
        let native = window
            .native_workspace
            .as_deref()
            .expect("arrived window reports its native home");
        arrival.push(ArrivalBracket {
            window: member.clone(),
            obs,
            before: sample,
            location: ArrivalLocation::Native {
                home: Some(WorkspaceRef::Native {
                    output: window.output.clone().expect("reported output"),
                    workspace: NativeWorkspaceId::parse(native).expect("native workspace id"),
                }),
            },
            frame: Some(
                frozen_frame(member)
                    .or(window.rect)
                    .expect("published or observed frame"),
            ),
            after: sample,
        });
    }
    report.focused_global.clear();
    report.foreground_known = false;
    report.focus_changes = Some(FocusChanges {
        after: Some(issued.state_revision),
        events: Some(vec![FocusChange::Foreground {
            win: Some(mover_id.clone()),
        }]),
    });
    report.focus_feedback.push(FocusFeedback {
        id: focus.id.clone(),
        target: mover_id.clone(),
        revision: focus.issued_revision,
        disposition: FocusDisposition::Called {
            setter: FrameSetter::Accepted,
            reason: VisibilityReason::Empty,
        },
        pre: None,
        post: Some(mover_id),
        foreground_proven: true,
        arrival,
        attempt_ms: 7,
    });
}

#[test]
fn primary_only_static_flight_retires_view_intent_on_role_edge() {
    let mut engine = engine();
    let base = base_report();
    let first = accepted(&mut engine, &base);
    let a1 = workspace_bound(&first, "out-a", "native-a1");
    let a2 = workspace_bound(&first, "out-a", "native-a2");
    assert_eq!(view_of(&first, "out-a").as_deref(), Some(a2.as_str()));

    // Select the unshown A row while A still owns selector authority:
    // one View flight is retained against A's ring target.
    let select = command_report_at(
        &base,
        2,
        WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(a1.clone()),
        },
    );
    let selected = accepted(&mut engine, &select);
    assert_eq!(view_of(&selected, "out-a").as_deref(), Some(a1.as_str()));
    assert!(
        selected
            .transfers
            .iter()
            .any(|row| matches!(row.kind, TransferKind::View)),
        "an accepted primary selection retains a view flight"
    );

    // A loses selector authority. The unresolved view intent at A is
    // impossible from now on: the retained view must follow the host's
    // reported current, and the flight must not survive.
    let mut role_edge = report_at(&base, 3);
    role_edge.primary_output = Some(OutputId("out-b".to_owned()));
    let edge = accepted(&mut engine, &role_edge);
    assert_eq!(
        view_of(&edge, "out-a").as_deref(),
        Some(a2.as_str()),
        "the static output's view reconciles to the staged host current"
    );
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .all(
                |retained| !(matches!(retained.target.kind, TransferKind::View)
                    && retained.target.target_output.0 == "out-a")
            ),
        "the stale view flight is retired, not merely hidden from publication"
    );
    assert!(
        !engine
            .world
            .settlement
            .selection_scopes
            .contains_key(&OutputId("out-a".to_owned())),
        "the impossible selection view scope is shed"
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != "op-2"),
        "the impossible selection binding is retired with its op"
    );
    assert!(
        edge.focus_request.is_none() && edge.warp_request.is_none(),
        "no stale focus/warp publication for the retired op"
    );

    // A regains primary authority: the retired intent must not return.
    let mut resumed = report_at(&base, 4);
    resumed.primary_output = Some(OutputId("out-a".to_owned()));
    let reply = accepted(&mut engine, &resumed);
    assert_eq!(view_of(&reply, "out-a").as_deref(), Some(a2.as_str()));
    assert!(
        reply
            .transfers
            .iter()
            .all(|row| row.kind != TransferKind::View),
        "no stale view intent resurfaces after the role returns"
    );
    assert!(
        reply.focus_request.is_none() && reply.warp_request.is_none(),
        "no stale focus/warp resurfaces after the role returns"
    );
}

#[test]
fn primary_only_static_flight_retires_view_intent_with_unreadable_echo() {
    let mut engine = engine();
    let base = base_report();
    let first = accepted(&mut engine, &base);
    let a1 = workspace_bound(&first, "out-a", "native-a1");
    let a2 = workspace_bound(&first, "out-a", "native-a2");
    let select = command_report_at(
        &base,
        2,
        WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(a1.clone()),
        },
    );
    let selected = accepted(&mut engine, &select);
    assert_eq!(view_of(&selected, "out-a").as_deref(), Some(a1.as_str()));

    // A loses selector authority while its host current is unreadable.
    // The impossible intent still retires, and the retained view uses
    // the last known host logical instead of leaving the abandoned
    // desire in place; no current is invented.
    let mut role_edge = report_at(&base, 3);
    role_edge.primary_output = Some(OutputId("out-b".to_owned()));
    let a_obs = role_edge
        .native
        .iter_mut()
        .find(|row| row.output.0 == "out-a")
        .expect("A native observation");
    a_obs.current_native = None;
    a_obs.current_known = false;
    let edge = accepted(&mut engine, &role_edge);
    assert_eq!(
        view_of(&edge, "out-a").as_deref(),
        Some(a2.as_str()),
        "an unreadable current falls back to the last known host logical"
    );
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .all(
                |retained| !(matches!(retained.target.kind, TransferKind::View)
                    && retained.target.target_output.0 == "out-a")
            ),
        "the unreadable echo does not preserve the stale view flight"
    );
    assert!(
        !engine
            .world
            .settlement
            .selection_scopes
            .contains_key(&OutputId("out-a".to_owned())),
        "the impossible selection view scope is shed"
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != "op-2"),
        "the impossible selection binding is retired with its op"
    );
    assert!(
        edge.focus_request.is_none() && edge.warp_request.is_none(),
        "no stale focus/warp publication for the retired op"
    );

    // A regains primary authority while the echo is still unreadable:
    // the retired intent must not revive as a new view transfer.
    let mut resumed = report_at(&role_edge, 4);
    resumed.primary_output = Some(OutputId("out-a".to_owned()));
    let reply = accepted(&mut engine, &resumed);
    assert!(
        reply
            .transfers
            .iter()
            .all(|row| row.kind != TransferKind::View),
        "no stale view transfer after the role returns"
    );
    assert_eq!(view_of(&reply, "out-a").as_deref(), Some(a2.as_str()));

    // A readable host echo later reconciles the view through the idle
    // path, still without a view transfer.
    let mut readable = report_at(&base, 5);
    readable.primary_output = Some(OutputId("out-b".to_owned()));
    let reply = accepted(&mut engine, &readable);
    assert_eq!(view_of(&reply, "out-a").as_deref(), Some(a2.as_str()));
    assert!(
        reply
            .transfers
            .iter()
            .all(|row| row.kind != TransferKind::View)
    );
}

#[test]
fn primary_only_static_flight_downgrades_midflight_follow() {
    let mut engine = engine();
    let base = base_report();
    let first = accepted(&mut engine, &base);
    let a1 = workspace_bound(&first, "out-a", "native-a1");
    let a2 = workspace_bound(&first, "out-a", "native-a2");
    assert_ne!(a1, a2);
    assert_eq!(view_of(&first, "out-a").as_deref(), Some(a2.as_str()));

    // Follow the A mover to the genuinely unshown sibling workspace
    // while A still has selector authority.
    let send = command_report_at(
        &base,
        2,
        WorldCommand::Send {
            window: WindowSubject::Window(WindowId("win-a".to_owned())),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: WorkspaceId(a1.clone()),
            follow: true,
        },
    );
    let issued = accepted(&mut engine, &send);
    assert!(
        issued.focus_request.is_some(),
        "eligible follow retains a focus request"
    );
    assert!(window_transfer(&issued, "win-a").follow);

    // Mid-flight role edge: A becomes static before the member arrives.
    // The unshown target can no longer be a view switch on A, so the
    // operation-correlated selection and frozen focus retire together.
    let mut role_edge = report_at(&base, 3);
    role_edge.primary_output = Some(OutputId("out-b".to_owned()));
    let edge = accepted(&mut engine, &role_edge);
    assert_eq!(view_of(&edge, "out-a").as_deref(), Some(a2.as_str()));
    assert!(
        edge.focus_request.is_none() && edge.warp_request.is_none(),
        "the unshown static follow publishes no frozen focus or warp"
    );
    let retained = engine
        .world
        .settlement
        .retained
        .iter()
        .find(|row| matches!(&row.target.kind, TransferKind::Window(window) if window.0 == "win-a"))
        .expect("member transfer stays retained");
    assert!(
        !retained.target.follow,
        "the retained member transfer is downgraded to no-follow"
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != "op-2"),
        "the impossible selection binding is retired with its op"
    );
    assert!(
        !engine
            .world
            .settlement
            .selection_scopes
            .contains_key(&OutputId("out-a".to_owned())),
        "the impossible selection view scope is shed"
    );

    // The member arrives at its new home on static A while B still owns
    // selector authority. The plain Window transfer settles on
    // membership alone, with no focus or show feedback and no
    // view/switch obligation.
    let mut arrived = report_at(&role_edge, 4);
    report_plain_arrival(&mut arrived, &issued, 0, "native-a1");
    let settled = accepted(&mut engine, &arrived);
    assert_eq!(
        settled
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-a")
            .map(|row| (row.output.0.as_str(), row.workspace.as_str())),
        Some(("out-a", a1.as_str()))
    );
    assert!(settled.transfers.is_empty());
    assert!(
        settled.focus_request.is_none() && settled.warp_request.is_none(),
        "membership arrival spends no focus or warp"
    );
    assert!(
        settled
            .switch_settled
            .iter()
            .all(|event| event.operation_id != "op-2"),
        "the retired op stages no switch/show outcome: {:?}",
        settled.switch_settled
    );
    assert_eq!(view_of(&settled, "out-a").as_deref(), Some(a2.as_str()));

    // No future view resurrection when A regains primary authority.
    let mut resumed = report_at(&arrived, 5);
    resumed.primary_output = Some(OutputId("out-a".to_owned()));
    let reply = accepted(&mut engine, &resumed);
    assert_eq!(view_of(&reply, "out-a").as_deref(), Some(a2.as_str()));
    assert!(
        reply
            .transfers
            .iter()
            .all(|row| row.kind != TransferKind::View && !row.follow),
        "the settled downgraded follow leaves no view or follow intent"
    );
    assert!(
        reply.focus_request.is_none() && reply.warp_request.is_none(),
        "the retired op's focus does not resurface after the role returns"
    );
}

#[test]
fn primary_only_static_flight_clears_unbacked_retired_view() {
    let mut engine = engine();
    let mut base = base_report();
    // Put the host current first so the unshown selected row is not the
    // ordinary fallback: clearing the abandoned view must fall back to
    // the ring head, not to the retired target.
    base.native[0].native_order = vec!["native-a2".to_owned(), "native-a1".to_owned()];
    let first = accepted(&mut engine, &base);
    let a1 = workspace_bound(&first, "out-a", "native-a1");
    let a2 = workspace_bound(&first, "out-a", "native-a2");
    assert_ne!(a1, a2);
    assert_eq!(view_of(&first, "out-a").as_deref(), Some(a2.as_str()));
    let select = command_report_at(
        &base,
        2,
        WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(a1.clone()),
        },
    );
    let selected = accepted(&mut engine, &select);
    assert_eq!(view_of(&selected, "out-a").as_deref(), Some(a1.as_str()));

    // Lose the last known host current while A is still primary. The
    // selection remains retained because A can still show the target.
    let mut unreadable = report_at(&base, 3);
    let a_obs = unreadable
        .native
        .iter_mut()
        .find(|row| row.output.0 == "out-a")
        .expect("A native observation");
    a_obs.current_native = None;
    a_obs.current_known = false;
    accepted(&mut engine, &unreadable);
    assert!(
        !engine
            .world
            .settlement
            .last_views
            .contains_key(&OutputId("out-a".to_owned())),
        "the unreadable capture clears the last known host logical"
    );

    assert_eq!(
        engine
            .world
            .workspace
            .views
            .get("out-a")
            .map(String::as_str),
        Some(a1.as_str())
    );
    assert!(
        engine.world.settlement.retained.iter().any(|retained| {
            retained.target.operation_id == "op-2"
                && retained.target.target_output.0 == "out-a"
                && matches!(retained.target.kind, TransferKind::View)
        }),
        "the view flight is still retained before the role edge: {:?}",
        engine.world.settlement.retained
    );

    // A loses selector authority while neither a fresh nor a last-known
    // host logical exists. The retired target must leave `views` rather
    // than remain as an abandoned command for a later role return.
    let mut role_edge = report_at(&unreadable, 4);
    role_edge.primary_output = Some(OutputId("out-b".to_owned()));
    let edge = accepted(&mut engine, &role_edge);
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != "op-2"),
        "the impossible selection binding is retired with its op"
    );
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .all(|retained| retained.target.operation_id != "op-2"),
        "the impossible view flight is retired"
    );
    assert_ne!(
        engine
            .world
            .workspace
            .views
            .get("out-a")
            .map(String::as_str),
        Some(a1.as_str()),
        "no host-backed replacement exists, so the retired target is cleared"
    );
    assert_eq!(
        view_of(&edge, "out-a").as_deref(),
        Some(a2.as_str()),
        "the ordinary ring-head fallback replaces the cleared target"
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != "op-2"),
        "the impossible selection binding is retired with its op"
    );
    assert!(
        edge.focus_request.is_none() && edge.warp_request.is_none(),
        "no stale focus/warp publication for the retired op"
    );
    assert!(
        edge.transfers
            .iter()
            .all(|row| row.kind != TransferKind::View),
        "the retired view flight stays retired"
    );

    // A later unchanged A-primary capture must not revive a view/focus
    // obligation for the abandoned target; no observed current is
    // invented either.
    let mut unchanged = report_at(&role_edge, 5);
    unchanged.primary_output = Some(OutputId("out-a".to_owned()));
    let unchanged_reply = accepted(&mut engine, &unchanged);
    assert!(
        unchanged_reply
            .transfers
            .iter()
            .all(|row| row.kind != TransferKind::View),
        "the abandoned selection does not resurface as a view transfer"
    );
    assert!(
        unchanged_reply.focus_request.is_none() && unchanged_reply.warp_request.is_none(),
        "the retired focus does not resurface with the role"
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != "op-2"),
        "no abandoned binding survives the role return"
    );

    // A further unchanged A-primary capture is no longer a role edge.
    // The cleared target must not return through fallback or authorize
    // an unrelated native creation.
    let stable = accepted(&mut engine, &report_at(&unchanged, 6));
    assert_eq!(
        view_of(&stable, "out-a").as_deref(),
        Some(a2.as_str()),
        "the cleared target does not return on a stable A-primary capture"
    );
    assert!(
        stable
            .native_creations
            .iter()
            .all(|creation| creation.logical_workspace != a1),
        "the retired target is not authorized for backing: {:?}",
        stable.native_creations
    );
    assert!(
        stable
            .transfers
            .iter()
            .all(|row| row.kind != TransferKind::View),
        "the stable capture authorizes no view transfer"
    );
    assert!(
        stable.focus_request.is_none() && stable.warp_request.is_none(),
        "the stable capture authorizes no focus or warp"
    );

    // A later readable host current still adopts normally through the
    // idle path, with no view transfer and no stale binding.
    let mut readable = report_at(&base, 7);
    readable.primary_output = Some(OutputId("out-a".to_owned()));
    let reply = accepted(&mut engine, &readable);
    assert_eq!(
        view_of(&reply, "out-a").as_deref(),
        Some(a2.as_str()),
        "the later readable host current replaces the cleared view"
    );
    assert!(
        reply
            .transfers
            .iter()
            .all(|row| row.kind != TransferKind::View)
    );
}

#[test]
fn primary_only_static_flight_preserves_shown_view_focus() {
    let mut engine = engine();
    let base = base_report();
    let first = accepted(&mut engine, &base);
    let a1 = workspace_bound(&first, "out-a", "native-a1");
    let a2 = workspace_bound(&first, "out-a", "native-a2");
    assert_ne!(a1, a2);
    let select = command_report_at(
        &base,
        2,
        WorldCommand::SelectWorkspace {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId(a1.clone()),
        },
    );
    let selected = accepted(&mut engine, &select);
    assert_eq!(view_of(&selected, "out-a").as_deref(), Some(a1.as_str()));
    assert!(
        selected
            .transfers
            .iter()
            .any(|row| matches!(row.kind, TransferKind::View)),
        "the selection retains a view flight"
    );

    // The role edge is also the first capture proving the target is
    // already shown on now-static A. The impossible transfer retires,
    // but the proven target must not cancel the operation's valid focus.
    let mut role_edge = report_at(&base, 3);
    role_edge.primary_output = Some(OutputId("out-b".to_owned()));
    let a_obs = role_edge
        .native
        .iter_mut()
        .find(|row| row.output.0 == "out-a")
        .expect("A native observation");
    a_obs.current_native = Some("native-a1".to_owned());
    a_obs.current_known = true;
    let edge = accepted(&mut engine, &role_edge);
    assert_eq!(view_of(&edge, "out-a").as_deref(), Some(a1.as_str()));
    assert!(
        edge.transfers
            .iter()
            .all(|row| row.kind != TransferKind::View),
        "the static output authorizes no view write"
    );
    assert!(
        edge.switch_settled.iter().any(|event| {
            event.operation_id == "op-2"
                && event.outcome == crate::world_report::SwitchOutcome::Complete
        }),
        "the proven target completes its switch instead of being canceled: {:?}",
        edge.switch_settled
    );
}

#[test]
fn primary_only_static_flight_retires_binding_after_primary_arrival() {
    let mut engine = engine();
    let base = base_report();
    let first = accepted(&mut engine, &base);
    let a1 = workspace_bound(&first, "out-a", "native-a1");
    let a2 = workspace_bound(&first, "out-a", "native-a2");
    assert_ne!(a1, a2);
    assert_eq!(view_of(&first, "out-a").as_deref(), Some(a2.as_str()));

    // Follow the A mover to the genuinely unshown sibling while A still
    // owns selector authority. One Window and one View flight are
    // retained for the operation.
    let send = command_report_at(
        &base,
        2,
        WorldCommand::Send {
            window: WindowSubject::Window(WindowId("win-a".to_owned())),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: WorkspaceId(a1.clone()),
            follow: true,
        },
    );
    let issued = accepted(&mut engine, &send);
    assert!(issued.focus_request.is_some());
    assert!(window_transfer(&issued, "win-a").follow);

    // The member arrives while A is still primary. Membership settles
    // the Window transfer alone; the unshown view obligation and its
    // frozen focus stay pending because A can still show the target.
    let mut arrived_while_primary = report_at(&base, 3);
    report_plain_arrival(&mut arrived_while_primary, &issued, 0, "native-a1");
    let arrived = accepted(&mut engine, &arrived_while_primary);
    assert_eq!(
        arrived
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-a")
            .map(|row| (row.output.0.as_str(), row.workspace.as_str())),
        Some(("out-a", a1.as_str()))
    );
    assert!(
        arrived
            .transfers
            .iter()
            .all(|row| !matches!(&row.kind, TransferKind::Window(id) if id.0 == "win-a")),
        "the Window transfer settles on membership while A is primary"
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .any(|binding| binding.parent_op == "op-2"),
        "the unshown selection binding remains while A can still show it"
    );
    assert!(
        engine.world.focus.pending_focus.is_some(),
        "the unshown follow focus remains pending while A can still show it"
    );
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .all(|retained| retained.target.operation_id != "op-2"),
        "the membership settlement leaves only the binding, no retained flight"
    );

    // A loses selector authority in a separate capture. With no
    // retained flight left, the binding scan itself must retire the
    // now-impossible operation selection and frozen focus.
    let mut role_edge = report_at(&arrived_while_primary, 4);
    role_edge.primary_output = Some(OutputId("out-b".to_owned()));
    let edge = accepted(&mut engine, &role_edge);
    assert_eq!(view_of(&edge, "out-a").as_deref(), Some(a2.as_str()));
    assert!(
        edge.focus_request.is_none() && edge.warp_request.is_none(),
        "the binding-only static retirement publishes no focus or warp"
    );
    assert!(
        engine
            .world
            .settlement
            .retained_selection
            .values()
            .all(|binding| binding.parent_op != "op-2"),
        "the binding-only path retires the impossible selection"
    );
    assert!(
        !engine
            .world
            .settlement
            .selection_scopes
            .contains_key(&OutputId("out-a".to_owned())),
        "the impossible selection view scope is shed"
    );
    assert!(
        edge.switch_settled
            .iter()
            .all(|event| event.operation_id != "op-2"),
        "the retired op stages no switch/show outcome: {:?}",
        edge.switch_settled
    );

    // A regains authority without reviving the retired intent.
    let mut resumed = report_at(&role_edge, 5);
    resumed.primary_output = Some(OutputId("out-a".to_owned()));
    let reply = accepted(&mut engine, &resumed);
    assert_eq!(view_of(&reply, "out-a").as_deref(), Some(a2.as_str()));
    assert!(
        reply
            .transfers
            .iter()
            .all(|row| row.kind != TransferKind::View && !row.follow),
        "the binding-only retirement leaves no view or follow intent"
    );
    assert!(
        reply.focus_request.is_none() && reply.warp_request.is_none(),
        "the retired op's focus does not resurface after the role returns"
    );
}

#[test]
fn primary_only_static_flight_preserves_already_shown_follow() {
    let mut engine = engine();
    let base = base_report();
    let first = accepted(&mut engine, &base);
    let b_view = view_of(&first, "out-b").expect("static view");
    let a_view = view_of(&first, "out-a").expect("primary view");
    assert_ne!(a_view, b_view);

    // Follow A's mover to B's already-shown current: the redundant view
    // must not gain authority, but the member transfer and focus stay.
    let send = command_report_at(
        &base,
        2,
        WorldCommand::SendDirectional {
            window: WindowSubject::Window(WindowId("win-a".to_owned())),
            direction: Direction::Right,
            follow: true,
        },
    );
    let issued = accepted(&mut engine, &send);
    let transfer = window_transfer(&issued, "win-a");
    assert_eq!(transfer.target_output.0, "out-b");
    assert!(
        !transfer.follow,
        "static B carries no native view authority"
    );
    assert!(
        issued
            .transfers
            .iter()
            .all(|row| row.kind != TransferKind::View)
    );
    let focus = issued.focus_request.clone().expect("retained focus");
    let after = focus
        .after_shown
        .as_ref()
        .expect("already-shown follow keeps frozen afterShown");
    assert_eq!(after.op, "op-2");
    assert!(
        after.members.iter().any(|member| member.win.0 == "win-a"
            && member.out.0 == "out-b"
            && member.ws == b_view),
        "already-shown member dependency: {after:?}"
    );
    assert!(
        after
            .views
            .iter()
            .any(|scope| scope.out.0 == "out-b" && scope.ws == b_view),
        "already-shown view dependency stays satisfied on the static output: {after:?}"
    );
    assert_eq!(view_of(&issued, "out-b").as_deref(), Some(b_view.as_str()));

    // Arrival on the already-shown workspace still settles and proves
    // focus exactly as before.
    let mut arrived = report_at(&base, 3);
    report_follow_arrival(&mut arrived, &issued, 0, "native-b1", &focus);
    let settled = accepted(&mut engine, &arrived);
    assert_eq!(
        settled
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-a")
            .map(|row| (row.output.0.as_str(), row.workspace.as_str())),
        Some(("out-b", b_view.as_str()))
    );
    assert!(settled.transfers.is_empty());
    assert_eq!(
        settled
            .focus_request
            .as_ref()
            .map(|request| request.target.0.as_str()),
        None,
        "arrival budget spends the retained request"
    );
    assert!(
        settled.switch_settled.iter().any(|event| {
            event.operation_id == "op-2"
                && event.outcome == crate::world_report::SwitchOutcome::Complete
        }),
        "already-shown follow focus still completes: {:?}",
        settled.switch_settled
    );
}
