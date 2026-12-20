use crate::connection::{HostCapabilities, NativeSelectorScope, RawSettingValue};
use crate::directional::{Direction, OutputId, WindowId, WindowSubject, WorkspaceId};
use crate::ids::NativeWorkspaceId;
use crate::world_engine::WorldEngine;
use crate::world_report::{
    ArrivalBracket, ArrivalLocation, FocusChange, FocusChanges, FocusDisposition, FocusFeedback,
    FocusRequest, FrameSetter, MemberAttempt, MemberDisposition, NativeObservation,
    NativeOccupancy, NativeWorkspaceFact, TransferKind, VisibilityReason, VisibilitySample,
    WindowFact, WorkspaceRef, WorldCommand, WorldReplyV4, WorldReportV4,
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

fn engine_with_scope(scope: NativeSelectorScope, mode: &str) -> WorldEngine {
    let shared_roster = scope == NativeSelectorScope::AllOutputs;
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-a",
        HostCapabilities {
            host_owned: true,
            shared_native_roster: shared_roster,
            native_selector_scope: scope,
            non_overlay_pager: true,
            warp: true,
            native_sticky: true,
            maximize: true,
            ..HostCapabilities::default()
        },
        vec![("mode".to_owned(), RawSettingValue::String(mode.to_owned()))],
    )
    .expect("scoped generation")
}

fn follow_scope_report(
    scope: NativeSelectorScope,
    mode: &str,
    secondary_rows: &[&str],
    secondary_current: &str,
) -> (WorldEngine, WorldReportV4) {
    let engine = engine_with_scope(scope, mode);
    let win_a_native = if scope == NativeSelectorScope::AllOutputs {
        secondary_current
    } else {
        "native-a2"
    };
    let mut base = report_full(
        1,
        1,
        vec![screen("out-a", 0), screen("out-b", 800)],
        vec![
            window_fact("win-a", "out-a", win_a_native),
            window_fact("win-b", "out-b", secondary_current),
        ],
        Vec::new(),
        "win-a",
        None,
        None,
    );
    base.adapter_incarnation = "adapter-a".to_owned();
    base.native = if scope == NativeSelectorScope::AllOutputs {
        vec![
            native("out-a", secondary_rows, secondary_current),
            native("out-b", secondary_rows, secondary_current),
        ]
    } else {
        vec![
            native("out-a", &["native-a1", "native-a2"], "native-a2"),
            native("out-b", secondary_rows, secondary_current),
        ]
    };
    base.primary_output = Some(OutputId("out-a".to_owned()));
    base.action_outputs = vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())];
    (engine, base)
}

fn assert_follow_settles_complete_proven(
    engine: &mut WorldEngine,
    arrived: &WorldReportV4,
    op: &str,
    mover: &str,
    target_output: &str,
    target_workspace: &str,
) {
    let settled = accepted(engine, arrived);
    assert_eq!(
        settled
            .windows
            .iter()
            .find(|row| row.lifetime.0 == mover)
            .map(|row| (row.output.0.as_str(), row.workspace.as_str())),
        Some((target_output, target_workspace)),
        "the followed mover settles at the destination: {settled:?}"
    );
    assert!(
        settled.switch_settled.iter().any(|event| {
            event.operation_id == op
                && event.outcome == crate::world_report::SwitchOutcome::Complete
                && event.focus == crate::world_report::SwitchFocus::Proven
        }),
        "same operation settles Complete and Proven: {:?}",
        settled.switch_settled
    );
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
    assert!(
        after
            .selected
            .iter()
            .any(|scope| scope.out.0 == "out-b" && scope.ws == b_view),
        "already-shown destination stays selected on the static output: {after:?}"
    );
    assert!(
        !after
            .departing
            .iter()
            .any(|scope| scope.out.0 == "out-b" && scope.ws == b_view),
        "unchanged static destination is not departing: {after:?}"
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
                && event.focus == crate::world_report::SwitchFocus::Proven
        }),
        "already-shown follow focus completes with proven arrival: {:?}",
        settled.switch_settled
    );
}

#[test]
fn primary_only_static_secondary_sends_follow_to_already_shown_primary() {
    let mut engine = engine();
    let base = base_report();
    let first = accepted(&mut engine, &base);
    let a_view = view_of(&first, "out-a").expect("primary view");
    let b_view = view_of(&first, "out-b").expect("static view");
    assert_ne!(a_view, b_view);

    // The destination output already shows the target workspace, so the
    // destination must not appear as departing in the frozen scope.
    let mut send = command_report_at(
        &base,
        2,
        WorldCommand::SendDirectional {
            window: WindowSubject::Window(WindowId("win-b".to_owned())),
            direction: Direction::Left,
            follow: true,
        },
    );
    send.focused_global = "win-b".to_owned();
    send.foreground_known = true;
    let issued = accepted(&mut engine, &send);
    let transfer = window_transfer(&issued, "win-b");
    assert_eq!(transfer.target_output.0, "out-a");
    assert_eq!(transfer.target_workspace, a_view);
    assert!(transfer.follow, "already-shown primary follow stays follow");
    let focus = issued.focus_request.clone().expect("retained focus");
    let after = focus
        .after_shown
        .as_ref()
        .expect("already-shown follow keeps frozen afterShown");
    assert_eq!(after.op, "op-2");
    assert!(
        !after
            .departing
            .iter()
            .any(|scope| scope.out.0 == "out-a" && scope.ws == a_view),
        "already-shown primary destination is not departing: {after:?}"
    );

    let mut arrived = report_at(&base, 3);
    report_follow_arrival(&mut arrived, &issued, 1, "native-a2", &focus);
    assert_follow_settles_complete_proven(&mut engine, &arrived, "op-2", "win-b", "out-a", &a_view);
}

#[test]
fn shared_all_outputs_cross_output_send_follow_settles_already_shown() {
    let (mut engine, base) = follow_scope_report(
        NativeSelectorScope::AllOutputs,
        "shared",
        &["native-b1", "native-b2"],
        "native-b1",
    );
    let first = accepted(&mut engine, &base);
    let a_view = view_of(&first, "out-a").expect("out-a view");
    let b_view = view_of(&first, "out-b").expect("out-b view");
    assert_eq!(a_view, b_view, "Shared boot view is common");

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
    assert_eq!(transfer.target_workspace, b_view);
    assert!(transfer.follow, "Shared cross-output follow stays follow");
    let focus = issued.focus_request.clone().expect("retained focus");
    let after = focus
        .after_shown
        .as_ref()
        .expect("already-shown follow keeps frozen afterShown");
    assert_eq!(after.op, "op-2");
    assert!(
        !after
            .departing
            .iter()
            .any(|scope| scope.out.0 == "out-b" && scope.ws == b_view),
        "already-shown Shared destination is not departing: {after:?}"
    );

    let mut arrived = report_at(&base, 3);
    let b_home = workspace_bound(&issued, "out-b", "native-b1");
    assert_eq!(b_home, b_view, "Shared arrival home is the shown workspace");
    report_follow_arrival(&mut arrived, &issued, 0, "native-b1", &focus);
    assert_follow_settles_complete_proven(&mut engine, &arrived, "op-2", "win-a", "out-b", &b_view);
}

#[test]
fn per_output_cross_output_send_follow_settles_already_shown() {
    let (mut engine, base) = follow_scope_report(
        NativeSelectorScope::PerOutput,
        "per-output-local",
        &["native-b1", "native-b2"],
        "native-b2",
    );
    let first = accepted(&mut engine, &base);
    let a_view = view_of(&first, "out-a").expect("out-a view");
    let b_view = view_of(&first, "out-b").expect("out-b view");
    assert_ne!(a_view, b_view);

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
    assert_eq!(transfer.target_workspace, b_view);
    assert!(transfer.follow, "PerOutput cross-output follow stays follow");
    let focus = issued.focus_request.clone().expect("retained focus");
    let after = focus
        .after_shown
        .as_ref()
        .expect("already-shown follow keeps frozen afterShown");
    assert_eq!(after.op, "op-2");
    assert!(
        !after
            .departing
            .iter()
            .any(|scope| scope.out.0 == "out-b" && scope.ws == b_view),
        "already-shown PerOutput destination is not departing: {after:?}"
    );

    let mut arrived = report_at(&base, 3);
    report_follow_arrival(&mut arrived, &issued, 0, "native-b2", &focus);
    assert_follow_settles_complete_proven(&mut engine, &arrived, "op-2", "win-a", "out-b", &b_view);
}

#[test]
fn primary_follow_to_changed_view_keeps_genuine_departing_scope() {
    let mut engine = engine();
    let base = base_report();
    let first = accepted(&mut engine, &base);
    let a1 = workspace_bound(&first, "out-a", "native-a1");
    let a2 = workspace_bound(&first, "out-a", "native-a2");
    assert_ne!(a1, a2);
    assert_eq!(view_of(&first, "out-a").as_deref(), Some(a2.as_str()));

    // A changed-view follow still freezes the genuinely departing scope:
    // the destination output leaves `a2` for the target `a1`.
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
    let focus = issued.focus_request.clone().expect("retained focus");
    let after = focus
        .after_shown
        .as_ref()
        .expect("changed-view follow keeps frozen afterShown");
    assert_eq!(after.op, "op-2");
    assert!(
        after
            .departing
            .iter()
            .any(|scope| scope.out.0 == "out-a" && scope.ws == a2),
        "genuinely departing pre-move view stays departing: {after:?}"
    );
    assert!(
        !after
            .departing
            .iter()
            .any(|scope| scope.out.0 == "out-a" && scope.ws == a1),
        "the destination view itself is not departing: {after:?}"
    );
}

fn native_ref(output: &str, native: &str) -> WorkspaceRef {
    WorkspaceRef::Native {
        output: OutputId(output.to_owned()),
        workspace: NativeWorkspaceId::parse(native).expect("native workspace id"),
    }
}

fn accepted_member_attempt(
    op: &str,
    window: &str,
    target_output: &str,
    target_workspace: &str,
    pre: WorkspaceRef,
    post: WorkspaceRef,
) -> MemberAttempt {
    MemberAttempt {
        operation_id: op.to_owned(),
        window: WindowId(window.to_owned()),
        target_output: OutputId(target_output.to_owned()),
        target_workspace: target_workspace.to_owned(),
        disposition: MemberDisposition::Called(FrameSetter::Accepted),
        pre: Some(pre),
        post: Some(post),
        attempt_ms: 5,
    }
}

fn refused_before_call_member_attempt(
    op: &str,
    window: &str,
    target_output: &str,
    target_workspace: &str,
    post: WorkspaceRef,
) -> MemberAttempt {
    MemberAttempt {
        operation_id: op.to_owned(),
        window: WindowId(window.to_owned()),
        target_output: OutputId(target_output.to_owned()),
        target_workspace: target_workspace.to_owned(),
        disposition: MemberDisposition::RefusedBeforeCall,
        pre: None,
        post: Some(post),
        attempt_ms: 0,
    }
}

/// Boot the canonical rig (primary A's shown workspace flipped to
/// `native-a1`, so a directional send from B targets the workspace
/// bound to `native-a1` while `native-a2` is the sibling an
/// intermediate monitor landing is reported on) and issue a no-follow
/// directional send of the B-focused `win-b` toward A. Returns the
/// engine, the base report, the logical target, and the issued
/// operation id.
fn crossing_rig() -> (WorldEngine, WorldReportV4, String, String) {
    let mut engine = engine();
    let mut base = base_report();
    base.native[0].current_native = Some("native-a1".to_owned());
    base.windows[0].native_workspace =
        crate::world_report::NativeWorkspaceFact::Value("native-a1".to_owned());
    let first = accepted(&mut engine, &base);
    let a1 = workspace_bound(&first, "out-a", "native-a1");
    let mut send = command_report_at(
        &base,
        2,
        WorldCommand::SendDirectional {
            window: WindowSubject::Window(WindowId("win-b".to_owned())),
            direction: Direction::Left,
            follow: false,
        },
    );
    send.focused_global = "win-b".to_owned();
    send.foreground_known = true;
    let issued = accepted(&mut engine, &send);
    let transfer = window_transfer(&issued, "win-b");
    assert_eq!(
        (
            transfer.target_output.0.as_str(),
            transfer.target_workspace.as_str()
        ),
        ("out-a", a1.as_str()),
        "the directional send targets A's shown workspace: {issued:?}"
    );
    let op = transfer.operation_id.clone();
    (engine, base, a1, op)
}

fn retained_flight<'a>(
    engine: &'a WorldEngine,
    window: &str,
) -> Option<&'a crate::world_engine::RetainedTransfer> {
    engine
        .world
        .settlement
        .retained
        .iter()
        .find(|row| matches!(&row.target.kind, TransferKind::Window(id) if id.0 == window))
}

/// Report `win-b` on primary A at `native` (also A's proved active
/// native workspace in this capture: the only home a monitor landing
/// can produce), with the given sticky fact.
fn crossing_capture(
    base: &WorldReportV4,
    seq: u64,
    native: &str,
    sticky: Option<bool>,
) -> WorldReportV4 {
    let mut report = report_at(base, seq);
    report.windows[1].output = Some(OutputId("out-a".to_owned()));
    report.windows[1].native_workspace = NativeWorkspaceFact::Value(native.to_owned());
    report.windows[1].sticky = sticky;
    let a_row = report
        .native
        .iter_mut()
        .find(|row| row.output.0 == "out-a")
        .expect("A native observation");
    a_row.current_native = Some(native.to_owned());
    a_row.current_known = true;
    report
}

#[test]
fn primary_only_crossing_continuation_after_intermediate_readback() {
    let (mut engine, base, a1, op) = crossing_rig();

    // The adapter's monitor move readback already saw the primary
    // landing (the sticky read raced, so no workspace move followed).
    // The capture homes win-b on A's active workspace, readable
    // sticky false: the exact crossing flight continues unheld and
    // re-publishes instead of latching held.
    let mut mid = crossing_capture(&base, 3, "native-a2", Some(false));
    mid.member_attempts = vec![accepted_member_attempt(
        &op,
        "win-b",
        "out-a",
        &a1,
        native_ref("out-b", "native-b1"),
        native_ref("out-a", "native-a2"),
    )];
    let continued = accepted(&mut engine, &mid);
    let flight = retained_flight(&engine, "win-b").expect("crossing flight retained");
    assert!(
        !flight.target.held,
        "an exact crossing intermediate landing continues unheld"
    );
    let published = window_transfer(&continued, "win-b");
    assert!(
        !published.held && published.target_workspace == a1,
        "the workspace move re-dispatches toward the original target: {continued:?}"
    );

    // The follow-up workspace move lands win-b on the target and the
    // flight settles on the exact accepted attempt.
    let mut arrived = crossing_capture(&base, 4, "native-a1", Some(false));
    arrived.member_attempts = vec![accepted_member_attempt(
        &op,
        "win-b",
        "out-a",
        &a1,
        native_ref("out-a", "native-a2"),
        native_ref("out-a", "native-a1"),
    )];
    let settled = accepted(&mut engine, &arrived);
    assert!(
        retained_flight(&engine, "win-b").is_none(),
        "arrival settles the crossing flight"
    );
    assert_eq!(
        settled
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-b")
            .map(|row| (row.output.0.as_str(), row.workspace.as_str())),
        Some(("out-a", a1.as_str()))
    );
}

#[test]
fn primary_only_crossing_continuation_after_async_readback() {
    let (mut engine, base, a1, op) = crossing_rig();

    // Async monitor update: the adapter readback still named the
    // source when the attempt was recorded, but the next capture
    // already homes the window at the primary intermediate landing.
    // The honest source post must not read as a refusal or strand
    // the flight held.
    let mut mid = crossing_capture(&base, 3, "native-a2", Some(false));
    mid.member_attempts = vec![accepted_member_attempt(
        &op,
        "win-b",
        "out-a",
        &a1,
        native_ref("out-b", "native-b1"),
        native_ref("out-b", "native-b1"),
    )];
    let continued = accepted(&mut engine, &mid);
    let flight = retained_flight(&engine, "win-b").expect("crossing flight retained");
    assert!(
        !flight.target.held,
        "an async crossing intermediate landing continues unheld"
    );
    assert!(
        !window_transfer(&continued, "win-b").held,
        "the workspace move re-dispatches toward the original target"
    );

    let mut arrived = crossing_capture(&base, 4, "native-a1", Some(false));
    arrived.member_attempts = vec![accepted_member_attempt(
        &op,
        "win-b",
        "out-a",
        &a1,
        native_ref("out-a", "native-a2"),
        native_ref("out-a", "native-a1"),
    )];
    accepted(&mut engine, &arrived);
    assert!(
        retained_flight(&engine, "win-b").is_none(),
        "arrival settles the async crossing flight"
    );
}

#[test]
fn primary_only_crossing_no_continuation_on_stale_role() {
    let (mut engine, base, a1, op) = crossing_rig();

    // B became the designated primary before the capture landed: the
    // target output no longer owns selector authority, so the
    // intermediate landing is not a pin-safe crossing continuation.
    let mut mid = crossing_capture(&base, 3, "native-a2", Some(false));
    mid.primary_output = Some(OutputId("out-b".to_owned()));
    mid.member_attempts = vec![accepted_member_attempt(
        &op,
        "win-b",
        "out-a",
        &a1,
        native_ref("out-b", "native-b1"),
        native_ref("out-a", "native-a2"),
    )];
    accepted(&mut engine, &mid);
    let flight = retained_flight(&engine, "win-b").expect("flight retained across the role edge");
    assert!(
        flight.target.held,
        "a stale-role intermediate landing latches held, never continues"
    );
}

#[test]
fn primary_only_crossing_no_continuation_when_pinned() {
    let (mut engine, base, a1, op) = crossing_rig();

    // The window crossed pinned: readable sticky true on the primary
    // forbids any workspace move, so the flight holds instead of
    // continuing toward the non-active target.
    let mut mid = crossing_capture(&base, 3, "native-a2", Some(true));
    mid.member_attempts = vec![accepted_member_attempt(
        &op,
        "win-b",
        "out-a",
        &a1,
        native_ref("out-b", "native-b1"),
        native_ref("out-a", "native-a2"),
    )];
    accepted(&mut engine, &mid);
    let flight = retained_flight(&engine, "win-b").expect("pinned crossing flight retained");
    assert!(
        flight.target.held,
        "a pinned intermediate landing holds, never continues"
    );
}

#[test]
fn primary_only_crossing_no_continuation_for_unrelated_attempt() {
    let (mut engine, base, a1, op) = crossing_rig();

    // The correlated attempt did not originate at the retained source:
    // it cannot prove this crossing, so the intermediate homing is
    // ambiguous external evidence and latches the flight held.
    let mut mid = crossing_capture(&base, 3, "native-a2", Some(false));
    mid.member_attempts = vec![accepted_member_attempt(
        &op,
        "win-b",
        "out-a",
        &a1,
        native_ref("out-a", "native-a2"),
        native_ref("out-a", "native-a2"),
    )];
    accepted(&mut engine, &mid);
    let flight = retained_flight(&engine, "win-b").expect("flight retained");
    assert!(
        flight.target.held,
        "unrelated attempt evidence latches held, never continues"
    );

    // The flight stays held on the next capture too (its staged
    // attempt evidence persists): unrelated evidence never upgrades
    // to a continuation re-dispatch.
    let adopted = crossing_capture(&base, 4, "native-a2", Some(false));
    accepted(&mut engine, &adopted);
    let flight = retained_flight(&engine, "win-b").expect("flight retained");
    assert!(
        flight.target.held,
        "unrelated evidence keeps the flight held, never continued"
    );
}

#[test]
fn primary_only_static_target_settles_on_monitor_move_attempt() {
    let mut engine = engine();
    let base = base_report();
    let first = accepted(&mut engine, &base);
    let b1 = workspace_bound(&first, "out-b", "native-b1");
    let send = command_report_at(
        &base,
        2,
        WorldCommand::SendDirectional {
            window: WindowSubject::Window(WindowId("win-a".to_owned())),
            direction: Direction::Right,
            follow: false,
        },
    );
    let issued = accepted(&mut engine, &send);
    let op = window_transfer(&issued, "win-a").operation_id.clone();

    // A monitor-only move is the whole actuation for a static target:
    // its accepted attempt post naming the static home settles the
    // flight on the next capture.
    let mut arrived = report_at(&base, 3);
    arrived.windows[0].output = Some(OutputId("out-b".to_owned()));
    arrived.windows[0].native_workspace = NativeWorkspaceFact::Value("native-b1".to_owned());
    arrived.member_attempts = vec![accepted_member_attempt(
        &op,
        "win-a",
        "out-b",
        &b1,
        native_ref("out-a", "native-a2"),
        native_ref("out-b", "native-b1"),
    )];
    let settled = accepted(&mut engine, &arrived);
    assert!(
        retained_flight(&engine, "win-a").is_none(),
        "the static-target flight settles on arrival"
    );
    assert_eq!(
        settled
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-a")
            .map(|row| (row.output.0.as_str(), row.workspace.as_str())),
        Some(("out-b", b1.as_str()))
    );
}

#[test]
fn primary_only_crossing_continues_after_source_readback_wait() {
    let (mut engine, base, a1, op) = crossing_rig();

    // Async monitor update, first capture: the fact still homes win-b
    // on B and the honest accepted readback names the source. The
    // consumed monitor leg latches the flight held while waiting -
    // it must not re-dispatch, and the retained attempt remains the
    // exact correlation for a later capture.
    let mut waiting = report_at(&base, 3);
    waiting.member_attempts = vec![accepted_member_attempt(
        &op,
        "win-b",
        "out-a",
        &a1,
        native_ref("out-b", "native-b1"),
        native_ref("out-b", "native-b1"),
    )];
    let held_reply = accepted(&mut engine, &waiting);
    let flight = retained_flight(&engine, "win-b").expect("crossing flight retained");
    assert!(
        flight.target.held,
        "a source readback while the monitor leg lands latches held"
    );
    assert!(
        window_transfer(&held_reply, "win-b").held,
        "the waiting flight publishes held so the monitor leg is not reissued"
    );

    // Later capture with no new attempt: the landing is observable at
    // A's proved active workspace with readable sticky false. The
    // retained attempt still correlates exactly, so the flight
    // continues (latch cleared) instead of adopting the landing as
    // external input; only the workspace leg re-dispatches (the
    // retained source now names the intermediate home).
    let mut mid = crossing_capture(&base, 4, "native-a2", Some(false));
    mid.member_attempts = Vec::new();
    let continued = accepted(&mut engine, &mid);
    let flight = retained_flight(&engine, "win-b").expect("crossing flight retained");
    assert!(
        !flight.target.held,
        "the waited crossing continues once the active landing proves"
    );
    let published = window_transfer(&continued, "win-b");
    assert!(
        !published.held && published.target_workspace == a1,
        "only the workspace leg re-dispatches toward the original target: {continued:?}"
    );

    // The follow-up workspace move lands win-b on the target and the
    // flight settles on its exact accepted attempt.
    let mut arrived = crossing_capture(&base, 5, "native-a1", Some(false));
    arrived.member_attempts = vec![accepted_member_attempt(
        &op,
        "win-b",
        "out-a",
        &a1,
        native_ref("out-a", "native-a2"),
        native_ref("out-a", "native-a1"),
    )];
    let settled = accepted(&mut engine, &arrived);
    assert!(
        retained_flight(&engine, "win-b").is_none(),
        "arrival settles the waited crossing flight"
    );
    assert_eq!(
        settled
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-b")
            .map(|row| (row.output.0.as_str(), row.workspace.as_str())),
        Some(("out-a", a1.as_str()))
    );
}

/// Drive the canonical crossing rig through the exact monitor-leg
/// continuation and then an ordinary empty-attempt capture still on
/// the primary's active intermediate workspace. The published
/// transfer must stay live (unheld, same operation) in that reply:
/// the spent monitor-leg attempt must not wedge the workspace leg.
fn crossing_continued_empty_intermediate() -> (WorldEngine, WorldReportV4, String, String) {
    let (mut engine, base, a1, op) = crossing_rig();
    let mut mid = crossing_capture(&base, 3, "native-a2", Some(false));
    mid.member_attempts = vec![accepted_member_attempt(
        &op,
        "win-b",
        "out-a",
        &a1,
        native_ref("out-b", "native-b1"),
        native_ref("out-a", "native-a2"),
    )];
    let continued = accepted(&mut engine, &mid);
    let published = window_transfer(&continued, "win-b");
    assert!(
        !published.held && published.operation_id == op,
        "the workspace leg re-dispatches under the same operation: {continued:?}"
    );
    let mut still_mid = crossing_capture(&base, 4, "native-a2", Some(false));
    still_mid.member_attempts = Vec::new();
    let reply = accepted(&mut engine, &still_mid);
    let published = window_transfer(&reply, "win-b");
    assert!(
        !published.held && published.operation_id == op,
        "an empty-attempt capture after continuation keeps the leg live: {reply:?}"
    );
    (engine, base, a1, op)
}

#[test]
fn primary_only_crossing_continuation_clears_stale_attempt_for_arrival() {
    let (mut engine, base, a1, op) = crossing_continued_empty_intermediate();
    let mut arrived = crossing_capture(&base, 5, "native-a1", Some(false));
    arrived.member_attempts = vec![accepted_member_attempt(
        &op,
        "win-b",
        "out-a",
        &a1,
        native_ref("out-a", "native-a2"),
        native_ref("out-a", "native-a1"),
    )];
    let settled = accepted(&mut engine, &arrived);
    assert!(
        !settled
            .transfers
            .iter()
            .any(|t| matches!(&t.kind, TransferKind::Window(id) if id.0 == "win-b")),
        "arrival settles the crossing flight: {:?}",
        settled.transfers
    );
    assert_eq!(
        settled
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-b")
            .map(|row| (row.output.0.as_str(), row.workspace.as_str())),
        Some(("out-a", a1.as_str()))
    );
}

#[test]
fn primary_only_crossing_continuation_clears_stale_attempt_for_refusal() {
    let (mut engine, base, a1, op) = crossing_continued_empty_intermediate();
    let mut refused = crossing_capture(&base, 5, "native-a2", Some(false));
    refused.member_attempts = vec![refused_before_call_member_attempt(
        &op,
        "win-b",
        "out-a",
        &a1,
        native_ref("out-a", "native-a2"),
    )];
    let settled = accepted(&mut engine, &refused);
    assert!(
        !settled
            .transfers
            .iter()
            .any(|t| matches!(&t.kind, TransferKind::Window(id) if id.0 == "win-b")),
        "the workspace-leg refusal settles the crossing flight: {:?}",
        settled.transfers
    );
    let intermediate = workspace_bound(&settled, "out-a", "native-a2");
    assert_eq!(
        settled
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-b")
            .map(|row| (row.output.0.as_str(), row.workspace.as_str())),
        Some(("out-a", intermediate.as_str())),
        "membership stays at the observed intermediate home"
    );
}

#[test]
fn primary_only_crossing_no_continuation_on_inactive_landing() {
    let (mut engine, base, a1, op) = crossing_rig();

    // The window sits on A's inactive sibling while A's proved active
    // workspace is the target itself: no monitor landing produces
    // that home, so even a source-origin accepted attempt whose post
    // names the observed home cannot continue the flight.
    let mut mid = crossing_capture(&base, 3, "native-a2", Some(false));
    let a_row = mid
        .native
        .iter_mut()
        .find(|row| row.output.0 == "out-a")
        .expect("A native observation");
    a_row.current_native = Some("native-a1".to_owned());
    mid.member_attempts = vec![accepted_member_attempt(
        &op,
        "win-b",
        "out-a",
        &a1,
        native_ref("out-b", "native-b1"),
        native_ref("out-a", "native-a2"),
    )];
    accepted(&mut engine, &mid);
    let flight = retained_flight(&engine, "win-b").expect("flight retained");
    assert!(
        flight.target.held,
        "an inactive-workspace landing latches held, never continues"
    );
}
