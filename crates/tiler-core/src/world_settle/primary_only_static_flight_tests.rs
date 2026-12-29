use crate::connection::{HostCapabilities, NativeSelectorScope, RawSettingValue};
use crate::directional::{Direction, OutputId, WindowId, WindowSubject, WorkspaceId};
use crate::ids::NativeWorkspaceId;
use crate::world_engine::{WorldEngine, WorldOutcome};
use crate::world_report::{
    ArrivalBracket, ArrivalLocation, FocusChange, FocusChanges, FocusDisposition, FocusFeedback,
    FocusRequest, FrameSetter, MemberAttempt, MemberDisposition, NativeObservation,
    NativeOccupancy, NativeWorkspaceFact, SendSource, TransferKind, VisibilityReason,
    VisibilitySample, WindowFact, WorkspaceRef, WorldCommand, WorldReplyV4, WorldReportV4,
};
use crate::world_v4_support_tests::{
    accepted, accepted_with_settlements, fact, report_full, screen,
};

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
        target: Some(mover_id.clone()),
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
        settled.focus_request.as_ref().map(|request| request
            .target
            .window_id()
            .expect("window focus target")
            .0
            .as_str()),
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
fn primary_only_empty_static_secondary_follow_send_publishes_transfer() {
    // Real-session topology (2026-12-21): primary FULL 2048x1152 at
    // (0,0), secondary FULL 1920x1080 at (2048,72), GNOME
    // workspaces-only-on-primary with dynamic workspaces on, and a
    // per-output-local mode. The secondary is empty: no window is
    // homed there, so the adapter projects the empty native shape
    // (order [], current null/unknown). A follow send-output-right
    // from the primary must publish a transfer to the adopted
    // static-secondary workspace instead of refusing.
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-a",
        HostCapabilities {
            host_owned: true,
            shared_native_roster: true,
            birth_clear: true,
            native_selector_scope: NativeSelectorScope::PrimaryOnly,
            maximize: true,
            fullscreen: true,
            native_sticky: true,
            native_dynamic_roster: true,
            ..HostCapabilities::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("per-output-local".to_owned()),
        )],
    )
    .expect("primary-only dynamic generation");

    let mut screen_a = screen("out-a", 0);
    screen_a.full_rect = Some(crate::world_v4_support_tests::rect(0, 0, 2048, 1152));
    screen_a.work_area = Some(crate::world_v4_support_tests::rect(0, 0, 2048, 1112));
    let mut screen_b = screen("out-b", 2048);
    screen_b.full_rect = Some(crate::world_v4_support_tests::rect(2048, 72, 1920, 1080));
    screen_b.work_area = Some(crate::world_v4_support_tests::rect(2048, 72, 1920, 1040));

    let mut win_a = window_fact("win-a", "out-a", "native-a");
    win_a.rect = Some(crate::world_v4_support_tests::rect(8, 100, 800, 600));

    let mut base = report_full(
        1,
        1,
        vec![screen_a, screen_b],
        vec![win_a],
        Vec::new(),
        "win-a",
        None,
        None,
    );
    base.adapter_incarnation = "adapter-a".to_owned();
    base.native = vec![
        native("out-a", &["native-a"], "native-a"),
        NativeObservation {
            output: OutputId("out-b".to_owned()),
            native_order: Vec::new(),
            current_native: None,
            occupancy: Vec::new(),
            current_known: false,
            detached_current: None,
        },
    ];
    base.primary_output = Some(OutputId("out-a".to_owned()));
    base.action_outputs = vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())];

    let first = accepted(&mut engine, &base);
    let secondary = first
        .workspaces
        .iter()
        .find(|row| row.output.0 == "out-b")
        .expect("empty secondary adopts a logical workspace");
    assert_eq!(
        secondary.native_binding.as_deref(),
        None,
        "the adopted empty-secondary row is born unbound"
    );
    let secondary_ws = secondary.id.clone();
    assert_eq!(
        view_of(&first, "out-b").as_deref(),
        Some(secondary_ws.as_str()),
        "the adopted row is the secondary's retained view"
    );

    let send = command_report_at(
        &base,
        2,
        WorldCommand::SendDirectional {
            window: WindowSubject::Window(WindowId("win-a".to_owned())),
            direction: Direction::Right,
            follow: true,
        },
    );
    let (outcome, dispositions) = engine.handle_report(&send, &[]);
    let issued = match outcome {
        crate::world_run_v4::V4RunOutcome::Accepted(reply)
        | crate::world_run_v4::V4RunOutcome::CommandConsumed(reply) => reply,
        other => {
            panic!("send report must be accepted, got {other:?}; dispositions={dispositions:?}")
        }
    };
    let transfer = issued
        .transfers
        .iter()
        .find(|row| matches!(&row.kind, TransferKind::Window(id) if id.0 == "win-a"));
    assert!(
        transfer.is_some(),
        "follow send to the empty static secondary must publish a window transfer; \
         dispositions={dispositions:?} transfers={:?}",
        issued.transfers
    );
    let transfer = transfer.expect("checked above");
    assert_eq!(transfer.target_output.0, "out-b");
    assert_eq!(transfer.target_workspace, secondary_ws);
    assert!(
        !transfer.follow,
        "static secondary carries no native view authority (follow stripped at publish)"
    );
}

/// Boot the real-session empty-secondary rig from
/// `primary_only_empty_static_secondary_follow_send_publishes_transfer`:
/// primary `out-a` with one bound native row, secondary `out-b` with
/// the sound empty native shape (order [], current null/unknown), so
/// the secondary adopts one unbound logical workspace as its view.
/// Returns the booted engine, the boot report, and that workspace.
fn empty_static_rig() -> (WorldEngine, WorldReportV4, String) {
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-a",
        HostCapabilities {
            host_owned: true,
            shared_native_roster: true,
            birth_clear: true,
            native_selector_scope: NativeSelectorScope::PrimaryOnly,
            maximize: true,
            fullscreen: true,
            native_sticky: true,
            native_dynamic_roster: true,
            ..HostCapabilities::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("per-output-local".to_owned()),
        )],
    )
    .expect("primary-only dynamic generation");

    let mut screen_a = screen("out-a", 0);
    screen_a.full_rect = Some(crate::world_v4_support_tests::rect(0, 0, 2048, 1152));
    screen_a.work_area = Some(crate::world_v4_support_tests::rect(0, 0, 2048, 1112));
    let mut screen_b = screen("out-b", 2048);
    screen_b.full_rect = Some(crate::world_v4_support_tests::rect(2048, 72, 1920, 1080));
    screen_b.work_area = Some(crate::world_v4_support_tests::rect(2048, 72, 1920, 1040));

    let mut win_a = window_fact("win-a", "out-a", "native-a");
    win_a.rect = Some(crate::world_v4_support_tests::rect(8, 100, 800, 600));

    let mut base = report_full(
        1,
        1,
        vec![screen_a, screen_b],
        vec![win_a],
        Vec::new(),
        "win-a",
        None,
        None,
    );
    base.adapter_incarnation = "adapter-a".to_owned();
    base.native = vec![
        native("out-a", &["native-a"], "native-a"),
        NativeObservation {
            output: OutputId("out-b".to_owned()),
            native_order: Vec::new(),
            current_native: None,
            occupancy: Vec::new(),
            current_known: false,
            detached_current: None,
        },
    ];
    base.primary_output = Some(OutputId("out-a".to_owned()));
    base.action_outputs = vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())];

    let first = accepted(&mut engine, &base);
    let secondary = first
        .workspaces
        .iter()
        .find(|row| row.output.0 == "out-b")
        .expect("empty secondary adopts a logical workspace");
    assert_eq!(
        secondary.native_binding.as_deref(),
        None,
        "the adopted empty-secondary row is born unbound"
    );
    let secondary_ws = secondary.id.clone();
    assert_eq!(
        view_of(&first, "out-b").as_deref(),
        Some(secondary_ws.as_str()),
        "the adopted row is the secondary's retained view"
    );
    (engine, base, secondary_ws)
}

#[test]
fn primary_only_empty_static_secondary_current_focus_follow_publishes() {
    let (mut engine, base, secondary_ws) = empty_static_rig();

    // The real keybinding subject is the actual current focus, not an
    // explicit window: a follow send-output-right of the focused
    // primary window must publish the same transfer.
    let send = command_report_at(
        &base,
        2,
        WorldCommand::SendDirectional {
            window: WindowSubject::CurrentFocus,
            direction: Direction::Right,
            follow: true,
        },
    );
    let issued = accepted(&mut engine, &send);
    let transfer = window_transfer(&issued, "win-a");
    assert_eq!(transfer.target_output.0, "out-b");
    assert_eq!(transfer.target_workspace, secondary_ws);
    assert!(
        !transfer.follow,
        "static secondary carries no native view authority"
    );
    assert!(
        issued
            .transfers
            .iter()
            .all(|row| row.kind != TransferKind::View),
        "no native view flight for the static secondary: {:?}",
        issued.transfers
    );
    let focus = issued
        .focus_request
        .clone()
        .expect("follow publishes its focus request");
    assert_eq!(
        focus
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );

    // Arrival in the scoped GNOME landing shape: the mover is
    // reported on the secondary output under its readable native
    // home (`native-a`, the primary's current desktop), and the
    // secondary's native row is the singleton order over that home
    // with null occupancy and no known current. Complete singleton
    // adoption binds the adopted logical to `native-a` for this
    // capture, so the native arrival bracket proves the target home.
    let mut arrived = report_at(&base, 3);
    let landing_row = arrived
        .native
        .iter_mut()
        .find(|row| row.output.0 == "out-b")
        .expect("secondary native row");
    *landing_row = NativeObservation {
        output: OutputId("out-b".to_owned()),
        native_order: vec!["native-a".to_owned()],
        current_native: None,
        occupancy: vec![NativeOccupancy {
            native: "native-a".to_owned(),
            count: None,
        }],
        current_known: false,
        detached_current: None,
    };
    report_follow_arrival(&mut arrived, &issued, 0, "native-a", &focus);
    let settled = accepted(&mut engine, &arrived);
    assert_eq!(
        settled
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-a")
            .map(|row| (row.output.0.as_str(), row.workspace.as_str())),
        Some(("out-b", secondary_ws.as_str())),
        "scoped landing homes the mover on the adopted secondary row"
    );
    assert!(
        settled.transfers.is_empty(),
        "scoped landing settles the window transfer: {:?}",
        settled.transfers
    );
    assert!(
        settled.switch_settled.iter().any(|event| {
            event.operation_id == "op-2"
                && event.outcome == crate::world_report::SwitchOutcome::Complete
                && event.focus == crate::world_report::SwitchFocus::Proven
        }),
        "scoped landing settles the follow Complete/Proven via the static view verdict: {:?}",
        settled.switch_settled
    );
}

/// Boot the landed-scene rig with a primary spare: primary `out-a`
/// FULL (0,0,2048,1152) scale 1.25 showing `native-a` with an
/// observed spare `native-2` (empty, not shown), secondary `out-b`
/// FULL (2048,72,1920,1080) scale 1 in the sound empty native shape
/// (order [], current null/unknown). The mover starts focused on
/// the primary. Returns the booted engine, the boot report, the
/// adopted secondary workspace, and the primary ws1/ws2 logicals.
fn spare_boot_rig() -> (WorldEngine, WorldReportV4, String, String, String) {
    let mut engine = WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-a",
        HostCapabilities {
            host_owned: true,
            shared_native_roster: true,
            birth_clear: true,
            native_selector_scope: NativeSelectorScope::PrimaryOnly,
            maximize: true,
            fullscreen: true,
            native_sticky: true,
            native_dynamic_roster: true,
            ..HostCapabilities::default()
        },
        vec![(
            "mode".to_owned(),
            RawSettingValue::String("per-output-local".to_owned()),
        )],
    )
    .expect("primary-only dynamic generation");

    let mut screen_a = screen("out-a", 0);
    screen_a.full_rect = Some(crate::world_v4_support_tests::rect(0, 0, 2048, 1152));
    screen_a.work_area = Some(crate::world_v4_support_tests::rect(0, 0, 2048, 1112));
    screen_a.scale = 1.25;
    let mut screen_b = screen("out-b", 2048);
    screen_b.full_rect = Some(crate::world_v4_support_tests::rect(2048, 72, 1920, 1080));
    screen_b.work_area = Some(crate::world_v4_support_tests::rect(2048, 72, 1920, 1040));
    screen_b.scale = 1.0;

    let mut win_a = window_fact("win-a", "out-a", "native-a");
    win_a.rect = Some(crate::world_v4_support_tests::rect(8, 100, 800, 600));

    let mut base = report_full(
        1,
        1,
        vec![screen_a, screen_b],
        vec![win_a],
        Vec::new(),
        "win-a",
        None,
        None,
    );
    base.adapter_incarnation = "adapter-a".to_owned();
    base.native = vec![
        native("out-a", &["native-a", "native-2"], "native-a"),
        NativeObservation {
            output: OutputId("out-b".to_owned()),
            native_order: Vec::new(),
            current_native: None,
            occupancy: Vec::new(),
            current_known: false,
            detached_current: None,
        },
    ];
    base.primary_output = Some(OutputId("out-a".to_owned()));
    base.action_outputs = vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())];

    let first = accepted(&mut engine, &base);
    let secondary = first
        .workspaces
        .iter()
        .find(|row| row.output.0 == "out-b")
        .expect("empty secondary adopts a logical workspace");
    assert_eq!(
        secondary.native_binding.as_deref(),
        None,
        "the adopted empty-secondary row is born unbound"
    );
    let adopted = secondary.id.clone();
    let ws1 = workspace_bound(&first, "out-a", "native-a");
    let ws2 = workspace_bound(&first, "out-a", "native-2");
    assert_eq!(
        view_of(&first, "out-a").as_deref(),
        Some(ws1.as_str()),
        "primary shows native-a; the native-2 spare is observed but not shown"
    );
    assert_eq!(
        first
            .workspaces
            .iter()
            .filter(|row| row.output.0 == "out-b")
            .count(),
        1,
        "the static secondary ring is the singleton adopted row"
    );
    assert_eq!(
        first
            .workspaces
            .iter()
            .filter(|row| row.output.0 == "out-a")
            .count(),
        2,
        "the primary ring carries ws1 plus the native-2 spare"
    );
    (engine, base, adopted, ws1, ws2)
}

/// Drive `spare_boot_rig` through the proven send-output-right into
/// the empty static secondary and its scoped landing (secondary
/// native order [native-a], current None/currentKnown false,
/// occupancy null), settling Complete/Proven. Returns the settled
/// engine, the landed report re-marked as the focused capture (the
/// mover focused on the secondary, sticky null as observed live),
/// the adopted secondary workspace, and the primary ws1/ws2 logicals.
fn landed_spare_rig() -> (WorldEngine, WorldReportV4, String, String, String) {
    let (mut engine, base, adopted, ws1, ws2) = spare_boot_rig();

    let send = command_report_at(
        &base,
        2,
        WorldCommand::SendDirectional {
            window: WindowSubject::CurrentFocus,
            direction: Direction::Right,
            follow: true,
        },
    );
    let issued = accepted(&mut engine, &send);
    let transfer = window_transfer(&issued, "win-a");
    assert_eq!(transfer.target_output.0, "out-b");
    assert_eq!(transfer.target_workspace, adopted);
    let focus = issued
        .focus_request
        .clone()
        .expect("follow publishes its focus request");

    let mut landed = report_at(&base, 3);
    let landing_row = landed
        .native
        .iter_mut()
        .find(|row| row.output.0 == "out-b")
        .expect("secondary native row");
    *landing_row = NativeObservation {
        output: OutputId("out-b".to_owned()),
        native_order: vec!["native-a".to_owned()],
        current_native: None,
        occupancy: vec![NativeOccupancy {
            native: "native-a".to_owned(),
            count: None,
        }],
        current_known: false,
        detached_current: None,
    };
    report_follow_arrival(&mut landed, &issued, 0, "native-a", &focus);
    let settled = accepted(&mut engine, &landed);
    assert_eq!(
        settled
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-a")
            .map(|row| (row.output.0.as_str(), row.workspace.as_str())),
        Some(("out-b", adopted.as_str())),
        "scoped landing homes the mover on the adopted secondary row"
    );
    assert!(
        settled.switch_settled.iter().any(|event| {
            event.operation_id == "op-2"
                && event.outcome == crate::world_report::SwitchOutcome::Complete
                && event.focus == crate::world_report::SwitchFocus::Proven
        }),
        "scoped landing settles the follow Complete/Proven: {:?}",
        settled.switch_settled
    );

    // Re-mark the landed capture as the next focused press capture:
    // the mover is the focused window on the static secondary and
    // its sticky fact reads null, as observed live.
    landed.focused_global = "win-a".to_owned();
    landed.foreground_known = true;
    landed.focus_changes = None;
    landed.focus_feedback.clear();
    landed.member_attempts.clear();
    landed.windows[0].sticky = None;
    (engine, landed, adopted, ws1, ws2)
}

#[test]
fn primary_only_follow_can_return_to_a_secondary_emptied_by_last_send() {
    let (mut engine, landed, secondary, primary, _) = landed_spare_rig();
    let back = command_report_at(
        &landed,
        4,
        WorldCommand::SendDirectional {
            window: WindowSubject::CurrentFocus,
            direction: Direction::Left,
            follow: true,
        },
    );
    let issued = accepted(&mut engine, &back);
    assert_eq!(window_transfer(&issued, "win-a").target_workspace, primary);

    let mut arrived = report_at(&landed, 5);
    let row = arrived
        .native
        .iter_mut()
        .find(|row| row.output.0 == "out-b")
        .unwrap();
    row.native_order.clear();
    row.occupancy.clear();
    let focus = issued.focus_request.as_ref().expect("follow focus");
    report_follow_arrival(&mut arrived, &issued, 0, "native-a", focus);
    arrived.windows[0].sticky = Some(false);
    let settled = accepted(&mut engine, &arrived);
    assert!(retained_flight(&engine, "win-a").is_none());
    assert_eq!(
        view_of(&settled, "out-b").as_deref(),
        Some(secondary.as_str())
    );

    let mut again = command_report_at(
        &arrived,
        6,
        WorldCommand::SendDirectional {
            window: WindowSubject::CurrentFocus,
            direction: Direction::Right,
            follow: true,
        },
    );
    again.focused_global = "win-a".to_owned();
    again.foreground_known = true;
    again.focus_changes = None;
    again.focus_feedback.clear();
    let (issued_again, dispositions) = accepted_with_settlements(&mut engine, &again);
    assert_eq!(refusal_kind(&dispositions, 6), None, "{dispositions:?}");
    let transfer = window_transfer(&issued_again, "win-a");
    assert_eq!(transfer.target_workspace, secondary);
    assert!(!transfer.follow);
}

#[test]
fn primary_only_empty_static_binding_requires_complete_live_output() {
    let (mut engine, landed, secondary, _, _) = landed_spare_rig();
    let mut extra = report_at(&landed, 4);
    extra.windows[0].output = Some(OutputId("out-a".to_owned()));
    extra.windows[0].sticky = Some(false);
    extra.native[1].native_order.clear();
    extra.native[1].occupancy.clear();
    extra.inventory_complete = false;
    let incomplete = accepted(&mut engine, &extra);
    assert_eq!(workspace_bound(&incomplete, "out-b", "native-a"), secondary);

    let mut unplugged = report_at(&extra, 5);
    unplugged.inventory_complete = true;
    unplugged.screens.retain(|row| row.output.0 != "out-b");
    unplugged
        .action_outputs
        .retain(|output| output.0 != "out-b");
    unplugged.native.retain(|row| row.output.0 != "out-b");
    assert!(accepted(&mut engine, &unplugged).transfers.is_empty());

    let mut reconnected = report_at(&extra, 6);
    reconnected.inventory_complete = true;
    reconnected.screens[1].complete = false;
    let partial = accepted(&mut engine, &reconnected);
    assert_eq!(workspace_bound(&partial, "out-b", "native-a"), secondary);
    assert!(partial.transfers.is_empty());

    let mut complete = report_at(&reconnected, 7);
    complete.screens[1].complete = true;
    let empty = accepted(&mut engine, &complete);
    assert_eq!(
        empty
            .workspaces
            .iter()
            .find(|row| row.output.0 == "out-b")
            .map(|row| (row.id.as_str(), row.native_binding.as_deref())),
        Some((secondary.as_str(), None)),
        "only a complete live empty observation releases the bind, not the logical row"
    );
    assert!(empty.transfers.is_empty());
}

#[test]
fn primary_only_numbered_follow_from_static_secondary_reaches_primary_ws2() {
    // Healthy control, same-output numbered follow: a focused
    // primary mover pressing workspace-send-2 (CurrentFocus +
    // HomeThenAction, the exact GNOME shape) reaches the primary
    // ws2 spare. Proves the boot rig, geometry, and numbered
    // resolution on the primary ring are sound.
    {
        let (mut engine, base, _, _, ws2) = spare_boot_rig();
        let press = command_report_at(
            &base,
            2,
            WorldCommand::SendNumbered {
                window: WindowSubject::CurrentFocus,
                source: SendSource::HomeThenAction,
                index: 2,
                follow: true,
            },
        );
        let (reply, dispositions) = accepted_with_settlements(&mut engine, &press);
        assert_eq!(
            refusal_kind(&dispositions, 2),
            None,
            "control same-output numbered follow must not refuse: {dispositions:?}"
        );
        let transfer = window_transfer(&reply, "win-a");
        assert_eq!(transfer.target_output.0, "out-a");
        assert_eq!(transfer.target_workspace, ws2);
        assert!(transfer.follow, "same-output numbered follow stays follow");
    }

    // Healthy control, cross-output directional back: from the
    // landed static secondary (sticky null), send-output-left
    // follow reaches the primary's shown ws1. Proves the landed
    // fixture and its focused state are sound.
    {
        let (mut engine, landed, _, ws1, _) = landed_spare_rig();
        let press = command_report_at(
            &landed,
            4,
            WorldCommand::SendDirectional {
                window: WindowSubject::CurrentFocus,
                direction: Direction::Left,
                follow: true,
            },
        );
        let (reply, dispositions) = accepted_with_settlements(&mut engine, &press);
        assert_eq!(
            refusal_kind(&dispositions, 4),
            None,
            "control directional back must not refuse: {dispositions:?}"
        );
        let transfer = window_transfer(&reply, "win-a");
        assert_eq!(transfer.target_output.0, "out-a");
        assert_eq!(transfer.target_workspace, ws1);
    }

    // The live failure: from the same landed static secondary, the
    // focused mover presses workspace-send-2. GNOME numbering names
    // the primary's ws2 (the observed spare, not shown), so the
    // follow send must publish a transfer there instead of refusing.
    let (mut engine, landed, adopted, _ws1, ws2) = landed_spare_rig();
    let press = command_report_at(
        &landed,
        4,
        WorldCommand::SendNumbered {
            window: WindowSubject::CurrentFocus,
            source: SendSource::HomeThenAction,
            index: 2,
            follow: true,
        },
    );
    assert_eq!(press.focused_global, "win-a");
    assert_eq!(
        press.windows[0].output.as_ref().map(|out| out.0.as_str()),
        Some("out-b"),
        "the mover is focused on the static secondary"
    );
    assert_eq!(press.windows[0].sticky, None, "live sticky reads null");
    let (reply, dispositions) = accepted_with_settlements(&mut engine, &press);
    assert_eq!(
        refusal_kind(&dispositions, 4),
        None,
        "numbered follow from the static secondary to primary ws2 must not refuse: \
         {dispositions:?}"
    );
    let transfer = window_transfer(&reply, "win-a");
    assert_eq!(
        (
            transfer.target_output.0.as_str(),
            transfer.target_workspace.as_str()
        ),
        ("out-a", ws2.as_str()),
        "the numbered follow targets the primary ws2 spare"
    );
    assert!(transfer.follow, "numbered follow stays follow");
    let op = transfer.operation_id.clone();
    let focus = reply
        .focus_request
        .clone()
        .expect("numbered follow publishes its focus request");
    assert_eq!(
        view_of(&reply, "out-b").as_deref(),
        Some(adopted.as_str()),
        "the source stays on the static secondary row"
    );

    // Monitor leg: the adapter's monitor move lands the mover on the
    // primary's proved active workspace (ws1, native-a), not yet on
    // the unshown ws2 spare. Readable sticky false on the primary
    // makes the exact crossing continue unheld toward ws2, and the
    // follow switch must not settle before ws2 is shown.
    let mut mid = report_at(&landed, 5);
    mid.native[1].native_order.clear();
    mid.native[1].occupancy.clear();
    mid.windows[0].output = Some(OutputId("out-a".to_owned()));
    mid.windows[0].native_workspace = NativeWorkspaceFact::Value("native-a".to_owned());
    mid.windows[0].sticky = Some(false);
    mid.member_attempts = vec![accepted_member_attempt(
        &op,
        "win-a",
        "out-a",
        &ws2,
        native_ref("out-b", "native-a"),
        native_ref("out-a", "native-a"),
    )];
    let continued = accepted(&mut engine, &mid);
    let flight = retained_flight(&engine, "win-a").expect("crossing flight retained");
    assert!(
        !flight.target.held,
        "the monitor-leg intermediate landing continues unheld"
    );
    let published = window_transfer(&continued, "win-a");
    assert!(
        !published.held && published.target_workspace == ws2,
        "the workspace leg re-dispatches toward ws2: {continued:?}"
    );
    assert!(
        !continued.switch_settled.iter().any(|event| {
            event.operation_id == op
                && event.outcome == crate::world_report::SwitchOutcome::Complete
        }),
        "the follow switch settles only once ws2 is shown: {:?}",
        continued.switch_settled
    );

    // Workspace leg: the follow-up move lands the mover on ws2 with
    // the primary now showing native-2. The flight settles on the
    // exact accepted attempt and the follow view/focus completes.
    let mut arrived = report_at(&mid, 6);
    let a_row = arrived
        .native
        .iter_mut()
        .find(|row| row.output.0 == "out-a")
        .expect("primary native row");
    a_row.current_native = Some("native-2".to_owned());
    a_row.current_known = true;
    report_follow_arrival(&mut arrived, &reply, 0, "native-2", &focus);
    arrived.windows[0].sticky = Some(false);
    arrived.member_attempts = vec![accepted_member_attempt(
        &op,
        "win-a",
        "out-a",
        &ws2,
        native_ref("out-a", "native-a"),
        native_ref("out-a", "native-2"),
    )];
    let settled = accepted(&mut engine, &arrived);
    assert!(
        retained_flight(&engine, "win-a").is_none(),
        "arrival settles the numbered follow flight"
    );
    assert_eq!(
        settled
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-a")
            .map(|row| (row.output.0.as_str(), row.workspace.as_str())),
        Some(("out-a", ws2.as_str())),
        "the mover settles on the primary ws2"
    );
    assert_eq!(
        view_of(&settled, "out-a").as_deref(),
        Some(ws2.as_str()),
        "the primary view shows ws2 once shown"
    );
    assert!(
        settled.switch_settled.iter().any(|event| {
            event.operation_id == op
                && event.outcome == crate::world_report::SwitchOutcome::Complete
                && event.focus == crate::world_report::SwitchFocus::Proven
        }),
        "the follow settles Complete/Proven only once shown: {:?}",
        settled.switch_settled
    );
}

#[test]
fn primary_only_numbered_follow_retains_view_after_offscreen_member_arrival() {
    let mut engine = engine();
    let mut base = base_report();
    base.native[0] = native(
        "out-a",
        &["native-a1", "native-a2", "native-a3"],
        "native-a1",
    );
    base.windows[0].native_workspace = NativeWorkspaceFact::Value("native-a1".to_owned());
    base.windows[1].sticky = None;
    base.focused_global = "win-b".to_owned();
    base.foreground_known = true;
    let boot = accepted(&mut engine, &base);
    let ws2 = workspace_bound(&boot, "out-a", "native-a2");

    let press = command_report_at(
        &base,
        2,
        WorldCommand::SendNumbered {
            window: WindowSubject::CurrentFocus,
            source: SendSource::HomeThenAction,
            index: 2,
            follow: true,
        },
    );
    let issued = accepted(&mut engine, &press);
    let transfer = window_transfer(&issued, "win-b");
    assert_eq!(transfer.target_workspace, ws2);
    assert!(transfer.follow);

    // Mutter can complete the member move after the apply turn, and
    // focus a survivor on the still-shown departing workspace. No
    // view attempt has run, so the post-retirement follow must live.
    let mut arrived = report_at(&base, 3);
    arrived.focused_global = "win-a".to_owned();
    arrived.windows[1].output = Some(OutputId("out-a".to_owned()));
    arrived.windows[1].native_workspace = NativeWorkspaceFact::Value("native-a2".to_owned());
    arrived.windows[1].sticky = Some(false);
    arrived.windows[1].host_hidden = Some(true);
    arrived.member_attempts = vec![accepted_member_attempt(
        &transfer.operation_id,
        "win-b",
        "out-a",
        &ws2,
        native_ref("out-b", "native-b1"),
        native_ref("out-a", "native-a2"),
    )];
    let published = accepted(&mut engine, &arrived);
    assert!(retained_flight(&engine, "win-b").is_none());
    assert_eq!(view_of(&published, "out-a").as_deref(), Some(ws2.as_str()));
    let follow = published
        .focus_request
        .as_ref()
        .and_then(|request| request.after_shown.as_ref())
        .expect("the landed follow still authorizes a pending view activation");
    assert_eq!(follow.op, transfer.operation_id);
    assert!(follow.members.iter().any(|member| member.win.0 == "win-b"));
    assert!(
        follow
            .views
            .iter()
            .any(|view| view.out.0 == "out-a" && view.ws == ws2)
    );

    // A genuinely different native view is newer input, not a
    // departing echo. It must still displace the pending follow.
    let ws3 = workspace_bound(&boot, "out-a", "native-a3");
    let mut newer = report_at(&arrived, 4);
    newer.native[0].current_native = Some("native-a3".to_owned());
    newer.focused_global.clear();
    newer.member_attempts.clear();
    let published = accepted(&mut engine, &newer);
    assert_eq!(view_of(&published, "out-a").as_deref(), Some(ws3.as_str()));
    assert!(
        published.focus_request.as_ref().is_none_or(|request| {
            request
                .after_shown
                .as_ref()
                .is_none_or(|after| after.op != transfer.operation_id)
        }),
        "an external view change must supersede the follow"
    );
}

#[test]
fn primary_only_numbered_follow_from_static_secondary_fences() {
    use crate::world_report::CommandRejectKind;

    // Missing authority: no designated primary in the press capture,
    // so the proved-static redirect fails closed to the singleton
    // secondary ring refusal and nothing moves.
    {
        let (mut engine, landed, adopted, ws1, _) = landed_spare_rig();
        let mut press = command_report_at(
            &landed,
            4,
            WorldCommand::SendNumbered {
                window: WindowSubject::CurrentFocus,
                source: SendSource::HomeThenAction,
                index: 2,
                follow: true,
            },
        );
        press.primary_output = None;
        let (reply, dispositions) = accepted_with_settlements(&mut engine, &press);
        assert_eq!(
            refusal_kind(&dispositions, 4),
            Some(CommandRejectKind::SendWindowUnknown),
            "missing primary authority refuses fail-closed: {dispositions:?}"
        );
        assert!(
            reply.transfers.iter().all(|row| !matches!(
                &row.kind,
                TransferKind::Window(id) if id.0 == "win-a"
            )),
            "missing authority publishes no mover transfer: {:?}",
            reply.transfers
        );
        assert_eq!(view_of(&reply, "out-a").as_deref(), Some(ws1.as_str()));
        assert_eq!(
            view_of(&reply, "out-b").as_deref(),
            Some(adopted.as_str()),
            "the source stays on the static secondary row"
        );
    }

    // Explicit routing fence: an explicit foreign destination never
    // redirects, even naming the primary ring the implicit lane uses.
    {
        let (mut engine, landed, _, _, _) = landed_spare_rig();
        let press = command_report_at(
            &landed,
            4,
            WorldCommand::SendNumbered {
                window: WindowSubject::CurrentFocus,
                source: SendSource::Explicit(OutputId("out-a".to_owned())),
                index: 2,
                follow: true,
            },
        );
        let (reply, dispositions) = accepted_with_settlements(&mut engine, &press);
        assert!(
            refusal_kind(&dispositions, 4).is_some(),
            "explicit foreign numbered follow refuses: {dispositions:?}"
        );
        assert!(
            reply.transfers.iter().all(|row| !matches!(
                &row.kind,
                TransferKind::Window(id) if id.0 == "win-a"
            )),
            "explicit foreign routing publishes no mover transfer: {:?}",
            reply.transfers
        );
    }

    // Stay fence: the redirect is follow-only; a stay numbered send
    // keeps the ordinary singleton-ring refusal.
    {
        let (mut engine, landed, _, _, _) = landed_spare_rig();
        let press = command_report_at(
            &landed,
            4,
            WorldCommand::SendNumbered {
                window: WindowSubject::CurrentFocus,
                source: SendSource::HomeThenAction,
                index: 2,
                follow: false,
            },
        );
        let (reply, dispositions) = accepted_with_settlements(&mut engine, &press);
        assert_eq!(
            refusal_kind(&dispositions, 4),
            Some(CommandRejectKind::SendTargetUnknown),
            "stay numbered send keeps the singleton-ring refusal: {dispositions:?}"
        );
        assert!(
            reply.transfers.iter().all(|row| !matches!(
                &row.kind,
                TransferKind::Window(id) if id.0 == "win-a"
            )),
            "stay publishes no mover transfer: {:?}",
            reply.transfers
        );
    }

    // Append fence: index 0 (trailing) is not the numbered redirect;
    // the static secondary keeps its trailing refusal.
    {
        let (mut engine, landed, _, _, _) = landed_spare_rig();
        let press = command_report_at(
            &landed,
            4,
            WorldCommand::SendNumbered {
                window: WindowSubject::CurrentFocus,
                source: SendSource::HomeThenAction,
                index: 0,
                follow: true,
            },
        );
        let (reply, dispositions) = accepted_with_settlements(&mut engine, &press);
        assert_eq!(
            refusal_kind(&dispositions, 4),
            Some(CommandRejectKind::SendTargetUnknown),
            "trailing append keeps the static refusal: {dispositions:?}"
        );
        assert!(
            reply.transfers.iter().all(|row| !matches!(
                &row.kind,
                TransferKind::Window(id) if id.0 == "win-a"
            )),
            "append publishes no mover transfer: {:?}",
            reply.transfers
        );
    }
}

#[test]
fn primary_only_empty_static_follow_arrival_refuses_settlement_on_multi_native_order() {
    let (mut engine, base, _) = empty_static_rig();
    let send = empty_follow_send(&base);
    let issued = accepted(&mut engine, &send);
    let focus = issued
        .focus_request
        .clone()
        .expect("follow publishes its focus request");

    // Same scoped landing, but the secondary readback now carries
    // two native rows: the fresh static proof fails, so the frozen
    // view obligation must not settle the switch.
    let mut arrived = report_at(&base, 3);
    let landing_row = arrived
        .native
        .iter_mut()
        .find(|row| row.output.0 == "out-b")
        .expect("secondary native row");
    *landing_row = NativeObservation {
        output: OutputId("out-b".to_owned()),
        native_order: vec!["native-a".to_owned(), "native-other".to_owned()],
        current_native: None,
        occupancy: vec![
            NativeOccupancy {
                native: "native-a".to_owned(),
                count: None,
            },
            NativeOccupancy {
                native: "native-other".to_owned(),
                count: None,
            },
        ],
        current_known: false,
        detached_current: None,
    };
    report_follow_arrival(&mut arrived, &issued, 0, "native-a", &focus);
    let settled = accepted(&mut engine, &arrived);
    assert!(
        !settled.switch_settled.iter().any(|event| {
            event.operation_id == "op-2"
                && event.outcome == crate::world_report::SwitchOutcome::Complete
                && event.focus == crate::world_report::SwitchFocus::Proven
        }),
        "multi-row landing readback must not settle Complete/Proven: {:?}",
        settled.switch_settled
    );
}

fn refusal_kind(
    dispositions: &[crate::world_report::BatchDisposition],
    seq: u64,
) -> Option<crate::world_report::CommandRejectKind> {
    match dispositions
        .iter()
        .find(|entry| entry.seq == seq)
        .map(|entry| &entry.disposition)
    {
        Some(crate::world_report::CommandDisposition::Refused(kind)) => Some(*kind),
        _ => None,
    }
}

/// The explicit-window follow send from the primary window `win-a`
/// toward the empty secondary, at sequence 2.
fn empty_follow_send(base: &WorldReportV4) -> WorldReportV4 {
    command_report_at(
        base,
        2,
        WorldCommand::SendDirectional {
            window: WindowSubject::Window(WindowId("win-a".to_owned())),
            direction: Direction::Right,
            follow: true,
        },
    )
}

fn assert_follow_send_refused(engine: &mut WorldEngine, send: &WorldReportV4, why: &str) {
    assert_follow_send_refused_with_kind(
        engine,
        send,
        crate::world_report::CommandRejectKind::ViewOutputUnknown,
        why,
    );
}

fn assert_follow_send_refused_with_kind(
    engine: &mut WorldEngine,
    send: &WorldReportV4,
    kind: crate::world_report::CommandRejectKind,
    why: &str,
) {
    let (reply, dispositions) = accepted_with_settlements(engine, send);
    assert_eq!(
        refusal_kind(&dispositions, 2),
        Some(kind),
        "{why}: {dispositions:?}"
    );
    assert!(
        reply.transfers.iter().all(|row| !matches!(
            &row.kind,
            TransferKind::Window(id) if id.0 == "win-a" || id.0 == "win-b"
        )),
        "{why} publishes no window transfer: {:?}",
        reply.transfers
    );
}

#[test]
fn primary_only_empty_static_follow_refuses_without_native_row() {
    let (mut engine, base, _) = empty_static_rig();
    let mut send = empty_follow_send(&base);
    // No fresh native readback for the secondary in this capture: the
    // absent echo proves nothing (a stale adopted row is not evidence).
    send.native.retain(|row| row.output.0 != "out-b");
    assert_follow_send_refused(&mut engine, &send, "missing native row");
}

#[test]
fn primary_only_empty_static_follow_refuses_on_incomplete_inventory() {
    let (mut engine, base, _) = empty_static_rig();
    let mut send = empty_follow_send(&base);
    send.inventory_complete = false;
    assert_follow_send_refused(&mut engine, &send, "incomplete inventory");
}

#[test]
fn primary_only_empty_static_follow_refuses_on_incomplete_screen() {
    let (mut engine, base, _) = empty_static_rig();
    let mut send = empty_follow_send(&base);
    let secondary_screen = send
        .screens
        .iter_mut()
        .find(|screen| screen.output.0 == "out-b")
        .expect("secondary screen");
    secondary_screen.complete = false;
    // Directional resolution refuses an incomplete target screen
    // before the send guard runs.
    assert_follow_send_refused_with_kind(
        &mut engine,
        &send,
        crate::world_report::CommandRejectKind::SendTargetUnknown,
        "incomplete secondary screen",
    );
}

#[test]
fn primary_only_empty_static_follow_refuses_on_ambiguous_primary() {
    let (mut engine, base, _) = empty_static_rig();
    let mut send = empty_follow_send(&base);
    // No explicit designation across two live screens: no output owns
    // selector authority, so the absent echo cannot prove shown.
    send.primary_output = None;
    assert_follow_send_refused(&mut engine, &send, "ambiguous primary");
}

#[test]
fn primary_only_empty_static_follow_refuses_on_unsound_empty_shape() {
    let (mut engine, base, _) = empty_static_rig();
    let mut send = empty_follow_send(&base);
    // A current naming a desktop outside the empty order contradicts
    // the empty shape: the readback is not sound empty evidence.
    let secondary_row = send
        .native
        .iter_mut()
        .find(|row| row.output.0 == "out-b")
        .expect("secondary native row");
    secondary_row.current_native = Some("native-ghost".to_owned());
    secondary_row.current_known = true;
    assert_follow_send_refused(&mut engine, &send, "unsound empty shape");
}

#[test]
fn primary_only_static_follow_refuses_known_non_desktop_current() {
    for occupied in [false, true] {
        for detached in [false, true] {
            let (mut engine, base) = if occupied {
                let mut engine = engine();
                let base = base_report();
                accepted(&mut engine, &base);
                (engine, base)
            } else {
                let (engine, base, _) = empty_static_rig();
                (engine, base)
            };
            let mut send = empty_follow_send(&base);
            let row = send
                .native
                .iter_mut()
                .find(|row| row.output.0 == "out-b")
                .unwrap();
            row.current_native = None;
            row.current_known = true;
            row.detached_current = detached.then(|| crate::world_report::DetachedRef {
                output: row.output.clone(),
                surface: crate::ids::DetachedSurfaceId::parse("surface-b").unwrap(),
            });
            assert_follow_send_refused(
                &mut engine,
                &send,
                &format!("known non-desktop current: occupied={occupied}, detached={detached}"),
            );
        }
    }
}

#[test]
fn primary_only_static_follow_refuses_occupancy_outside_empty_order() {
    let (mut engine, base, _) = empty_static_rig();
    let mut send = empty_follow_send(&base);
    let row = send
        .native
        .iter_mut()
        .find(|row| row.output.0 == "out-b")
        .unwrap();
    row.occupancy.push(NativeOccupancy {
        native: "native-outside-order".to_owned(),
        count: None,
    });
    let (outcome, dispositions) = engine.handle_report(&send, &[]);
    assert!(
        matches!(outcome, WorldOutcome::Rejected { message, .. } if message == "native-occupancy-incomplete")
    );
    assert!(dispositions.is_empty());
}

#[test]
fn primary_only_static_follow_refuses_multi_native_order() {
    let (mut engine, base, _) = empty_static_rig();
    let mut send = empty_follow_send(&base);
    send.native[1] = native("out-b", &["native-first", "native-second"], "native-first");
    send.native[1].current_known = false;
    send.native[1].current_native = None;
    assert_follow_send_refused(&mut engine, &send, "multi-native order");
}

#[test]
fn primary_only_static_follow_refuses_same_report_binding() {
    let (mut engine, base, target) = empty_static_rig();
    let mut send = empty_follow_send(&base);
    send.native[1] = native("out-b", &["native-new"], "native-new");
    send.native[1].current_known = false;
    send.native[1].current_native = None;
    assert_follow_send_refused(&mut engine, &send, "same-report singleton binding");

    // A refusal does not discard truthful topology adoption. The next
    // fresh report can prove the same singleton against the retained bind.
    let mut retry = command_report_at(
        &send,
        3,
        WorldCommand::SendDirectional {
            window: WindowSubject::Window(WindowId("win-a".to_owned())),
            direction: Direction::Right,
            follow: true,
        },
    );
    retry.command_seq = Some(3);
    let issued = accepted(&mut engine, &retry);
    let transfer = window_transfer(&issued, "win-a");
    assert_eq!(transfer.target_output.0, "out-b");
    assert_eq!(transfer.target_workspace, target);
    assert!(!transfer.follow);
}

#[test]
fn primary_only_static_follow_refuses_mismatched_bound_native_id() {
    let mut engine = engine();
    let base = base_report();
    accepted(&mut engine, &base);
    let mut send = empty_follow_send(&base);
    let row = send
        .native
        .iter_mut()
        .find(|row| row.output.0 == "out-b")
        .unwrap();
    row.current_known = false;
    row.current_native = None;
    row.native_order[0] = "native-other".to_owned();
    row.occupancy[0].native = "native-other".to_owned();
    assert_follow_send_refused(
        &mut engine,
        &send,
        "bound singleton reports a different native id",
    );
}

#[test]
fn primary_only_static_follow_refuses_with_held_screen() {
    use crate::world_report::{
        AuthorityScope, HeldScreenRow, RowDiagnostic, RowDiagnosticKind, RowDiagnosticLane,
    };

    for (ordinal, name) in ["out-a", "out-b"].into_iter().enumerate() {
        let (mut engine, base, target) = empty_static_rig();
        let mut send = command_report_at(
            &base,
            2,
            WorldCommand::Send {
                window: WindowSubject::Window(WindowId("win-a".to_owned())),
                target_output: OutputId("out-b".to_owned()),
                target_workspace: WorkspaceId(target),
                follow: true,
            },
        );
        let output = OutputId(name.to_owned());
        send.screens.retain(|row| row.output != output);
        send.native.retain(|row| row.output != output);
        send.action_outputs.retain(|row| *row != output);
        send.held_screens.push(HeldScreenRow {
            output: output.clone(),
            ordinal,
            diagnostic: RowDiagnostic {
                scope: AuthorityScope::Output(output),
                row: RowDiagnosticLane::Screen,
                id: Some(name.to_owned()),
                kind: RowDiagnosticKind::Unreadable,
            },
        });
        let (reply, dispositions) = accepted_with_settlements(&mut engine, &send);
        assert!(
            refusal_kind(&dispositions, 2).is_some(),
            "held {name}: {dispositions:?}"
        );
        assert!(
            reply.transfers.iter().all(|row| !matches!(
                &row.kind,
                TransferKind::Window(window) if window.0 == "win-a"
            )),
            "held {name}: {:?}",
            reply.transfers
        );
    }
}

#[test]
fn primary_only_bound_static_follow_publishes_on_scoped_occupied_readback() {
    let mut engine = engine();
    let base = base_report();
    let first = accepted(&mut engine, &base);
    let b1 = workspace_bound(&first, "out-b", "native-b1");
    // B's adopted row is bound to its singleton native desktop and
    // the capture carries that matched scoped readback (singleton
    // order with its occupancy row) but reports no current: no echo.
    // The proved static topology counts as the host-reported view
    // (D5.2(g)), so the follow publishes with wire `follow=false`.
    let mut send = empty_follow_send(&base);
    let secondary_row = send
        .native
        .iter_mut()
        .find(|row| row.output.0 == "out-b")
        .expect("secondary native row");
    secondary_row.current_native = None;
    secondary_row.current_known = false;
    let issued = accepted(&mut engine, &send);
    let transfer = window_transfer(&issued, "win-a");
    assert_eq!(transfer.target_output.0, "out-b");
    assert_eq!(transfer.target_workspace, b1);
    assert!(
        !transfer.follow,
        "static secondary carries no native view authority"
    );
    assert!(
        issued
            .transfers
            .iter()
            .all(|row| row.kind != TransferKind::View),
        "no native view flight for the static secondary: {:?}",
        issued.transfers
    );
    let focus = issued
        .focus_request
        .clone()
        .expect("follow publishes its focus request");
    assert_eq!(
        focus
            .target
            .window_id()
            .expect("window focus target")
            .0
            .clone(),
        "win-a"
    );

    let mut arrived = report_at(&base, 3);
    report_follow_arrival(&mut arrived, &issued, 0, "native-b1", &focus);
    let settled = accepted(&mut engine, &arrived);
    assert_eq!(
        settled
            .windows
            .iter()
            .find(|row| row.lifetime.0 == "win-a")
            .map(|row| (row.output.0.as_str(), row.workspace.as_str())),
        Some(("out-b", b1.as_str())),
        "scoped landing homes the mover on the bound secondary row"
    );
    assert!(
        settled.transfers.is_empty(),
        "scoped landing settles the window transfer: {:?}",
        settled.transfers
    );
    assert!(
        settled.switch_settled.iter().any(|event| {
            event.operation_id == "op-2"
                && event.outcome == crate::world_report::SwitchOutcome::Complete
                && event.focus == crate::world_report::SwitchFocus::Proven
        }),
        "scoped landing settles the follow Complete/Proven: {:?}",
        settled.switch_settled
    );
}

#[test]
fn primary_only_bound_static_follow_refuses_on_conflicting_current() {
    let mut engine = engine();
    let base = base_report();
    let _first = accepted(&mut engine, &base);
    // The bound singleton readback names a current outside its sole
    // native row: no echo proves the destination and the row proof
    // itself conflicts, so the follow still refuses.
    let mut send = empty_follow_send(&base);
    let secondary_row = send
        .native
        .iter_mut()
        .find(|row| row.output.0 == "out-b")
        .expect("secondary native row");
    secondary_row.current_native = Some("native-ghost".to_owned());
    secondary_row.current_known = true;
    assert_follow_send_refused(&mut engine, &send, "bound row, conflicting current");
}

#[test]
fn primary_only_former_primary_follow_refuses_on_multi_row_ring() {
    let mut engine = engine();
    let base = base_report();
    let first = accepted(&mut engine, &base);
    let a2 = workspace_bound(&first, "out-a", "native-a2");

    // A loses primary authority with a two-row ring and an unreadable
    // current: which row the now-static output shows is ambiguous.
    let mut send = command_report_at(
        &base,
        2,
        WorldCommand::Send {
            window: WindowSubject::Window(WindowId("win-b".to_owned())),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: WorkspaceId(a2),
            follow: true,
        },
    );
    send.focused_global = "win-b".to_owned();
    send.foreground_known = true;
    send.primary_output = Some(OutputId("out-b".to_owned()));
    let former_row = send
        .native
        .iter_mut()
        .find(|row| row.output.0 == "out-a")
        .expect("former primary native row");
    former_row.current_native = None;
    former_row.current_known = false;
    assert_follow_send_refused(&mut engine, &send, "multi-row former primary");
}

#[test]
fn primary_only_former_primary_follow_refuses_on_conflicting_echo() {
    let mut engine = engine();
    let base = base_report();
    let first = accepted(&mut engine, &base);
    let a2 = workspace_bound(&first, "out-a", "native-a2");

    // A loses primary authority while its host current reads the
    // sibling row: the physical surface conflicts with the
    // destination, so the follow is not already-shown.
    let mut send = command_report_at(
        &base,
        2,
        WorldCommand::Send {
            window: WindowSubject::Window(WindowId("win-b".to_owned())),
            target_output: OutputId("out-a".to_owned()),
            target_workspace: WorkspaceId(a2),
            follow: true,
        },
    );
    send.focused_global = "win-b".to_owned();
    send.foreground_known = true;
    send.primary_output = Some(OutputId("out-b".to_owned()));
    let former_row = send
        .native
        .iter_mut()
        .find(|row| row.output.0 == "out-a")
        .expect("former primary native row");
    former_row.current_native = Some("native-a1".to_owned());
    former_row.current_known = true;
    assert_follow_send_refused(&mut engine, &send, "conflicting echo");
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
    assert!(
        transfer.follow,
        "PerOutput cross-output follow stays follow"
    );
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
