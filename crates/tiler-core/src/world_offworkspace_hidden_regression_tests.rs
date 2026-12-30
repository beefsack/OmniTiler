//! An inactive native workspace is not an orthogonal host hide. Its
//! residents still own their tiles without a live shown witness.

use crate::connection::{HostCapabilities, NativeSelectorScope, RawSettingValue};
use crate::directional::{
    Axis, Direction, Node, NodeId, OutputId, SameAxisMove, WindowId, WindowSubject, WorkspaceId,
};
use crate::ids::NativeWorkspaceId;
use crate::session::DomainKey;
use crate::world_engine::WorldEngine;
use crate::world_report::{
    ArrivalBracket, ArrivalLocation, BatchDisposition, CommandDisposition, CommandRejectKind,
    FocusChange, FocusChanges, FocusDisposition, FocusFeedback, FocusRequest, FrameSetter,
    MemberAttempt, MemberDisposition, NativeObservation, NativeOccupancy, NativeWorkspaceFact,
    SendSource, SwitchFocus, SwitchOutcome, TransferKind, VisibilityReason, VisibilitySample,
    WindowDesire, WindowFact, WorkspaceRef, WorldCommand, WorldReplyV4, WorldReportV4,
};
use crate::world_v4_support_tests::{
    accepted, accepted_with_settlements, fact, report_full, screen,
};

fn obs_native(output: &str, order: &[&str], current: &str) -> NativeObservation {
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

fn wf(window: &str, x: i32) -> WindowFact {
    let mut row = fact(window, "out-a", x);
    row.native_workspace = NativeWorkspaceFact::Value("native-a".to_owned());
    row
}

fn mark_off_workspace(row: &mut WindowFact) {
    row.host_hidden = Some(false);
    row.visibility.visible = None;
}

fn mark_on_workspace(row: &mut WindowFact) {
    row.host_hidden = Some(false);
    row.visibility.visible = None;
}

fn boot_rig(first_window: &str) -> (WorldEngine, WorldReportV4, String, String) {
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

    let mut base = report_full(
        1,
        1,
        vec![screen_a, screen_b],
        vec![wf(first_window, 8)],
        Vec::new(),
        first_window,
        None,
        None,
    );
    base.adapter_incarnation = "adapter-a".to_owned();
    base.native = vec![
        obs_native("out-a", &["native-a", "native-2"], "native-a"),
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
    let ws1 = workspace_bound(&first, "out-a", "native-a");
    let ws2 = workspace_bound(&first, "out-a", "native-2");
    assert_eq!(view_of(&first, "out-a").as_deref(), Some(ws1.as_str()));
    (engine, base, ws1, ws2)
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
        .unwrap_or_else(|| panic!("window transfer for {window}: {:?}", reply.transfers))
}

fn refusal_kind(settlements: &[BatchDisposition], seq: u64) -> Option<CommandRejectKind> {
    settlements.iter().find_map(|entry| {
        if entry.seq != seq {
            return None;
        }
        match &entry.disposition {
            CommandDisposition::Refused(kind) => Some(*kind),
            _ => None,
        }
    })
}

fn desire<'a>(reply: &'a WorldReplyV4, window: &str) -> &'a WindowDesire {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .unwrap_or_else(|| panic!("window row for {window}"))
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

fn report_follow_arrival(
    report: &mut WorldReportV4,
    issued: &WorldReplyV4,
    mover: usize,
    native_home: &str,
    focus: &FocusRequest,
) {
    let mover_id = report.windows[mover].window.clone();
    let transfer = window_transfer(issued, mover_id.0.as_str());
    report.windows[mover].output = Some(transfer.target_output.clone());
    report.windows[mover].native_workspace = NativeWorkspaceFact::Value(native_home.to_owned());
    let after_shown = focus.after_shown.as_ref().expect("frozen follow arrival");
    let obs = report.observation_seq;
    // The now-shown scope per output (both fixtures show the primary):
    // the selection lane samples a non-minimised raw-shown window there
    // as visible in its arrival bracket, while the ordinary window row
    // keeps the omitted wire visibility.
    let shown: Vec<(OutputId, String)> = report
        .native
        .iter()
        .filter_map(|row| {
            row.current_native
                .clone()
                .map(|native| (row.output.clone(), native))
        })
        .collect();
    let mut arrival = Vec::with_capacity(after_shown.members.len());
    for member in &after_shown.members {
        let window = report
            .windows
            .iter_mut()
            .find(|row| row.window == member.win)
            .unwrap_or_else(|| panic!("{} has an observed arrival fact", member.win.0));
        if let Some(frame) = issued
            .windows
            .iter()
            .find(|row| row.lifetime == member.win)
            .and_then(|row| row.effective_frame)
        {
            window.rect = Some(frame);
        }
        let native = window
            .native_workspace
            .as_deref()
            .expect("arrived window reports its native home");
        let output = window.output.clone().expect("reported output");
        assert!(
            shown.contains(&(output.clone(), native.to_owned())),
            "{} bracket member is on the now-shown output/native",
            member.win.0
        );
        let mut visibility = window.visibility;
        visibility.visible = Some(true);
        let sample = VisibilitySample {
            obs,
            lifetime_matched: Some(true),
            visibility,
            minimized: Some(false),
            host_hidden: Some(false),
        };
        arrival.push(ArrivalBracket {
            window: member.win.clone(),
            obs,
            before: sample,
            location: ArrivalLocation::Native {
                home: Some(WorkspaceRef::Native {
                    output: window.output.clone().expect("reported output"),
                    workspace: NativeWorkspaceId::parse(native).expect("native workspace id"),
                }),
            },
            frame: Some(window.rect.expect("readable live frame")),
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

fn domain_key(workspace: &str) -> DomainKey {
    DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: WorkspaceId(workspace.to_owned()),
    }
}

fn tree_shape(engine: &WorldEngine, key: &DomainKey) -> String {
    let layout = &engine.world.layout;
    let Some(tree) = layout.tree(key) else {
        return "<empty>".to_owned();
    };
    let leaf_to_window: std::collections::BTreeMap<&NodeId, String> = layout
        .bindings(key)
        .map(|(window, leaf)| (leaf, window.0.clone()))
        .collect();
    fn render(node: &Node, leaf_to_window: &std::collections::BTreeMap<&NodeId, String>) -> String {
        match node {
            Node::Leaf { id } => leaf_to_window
                .get(id)
                .cloned()
                .unwrap_or_else(|| "?".to_owned()),
            Node::Group { axis, children, .. } => {
                let name = match axis {
                    Axis::Horizontal => "H",
                    Axis::Vertical => "V",
                };
                let inner: Vec<String> =
                    children.iter().map(|c| render(c, leaf_to_window)).collect();
                format!("{name}[{}]", inner.join(","))
            }
        }
    }
    render(tree, &leaf_to_window)
}

fn assert_tiled_leaf(engine: &WorldEngine, key: &DomainKey, window: &str, why: &str) {
    let id = WindowId(window.to_owned());
    assert!(
        engine.world.layout.is_tiled_window(key, &id),
        "{why}: {window} keeps its tiled leaf in ws1 (shape={})",
        tree_shape(engine, key)
    );
    assert!(
        !engine.world.layout.is_exception(key, &id),
        "{why}: {window} is not a slotless exception (shape={})",
        tree_shape(engine, key)
    );
    assert!(
        !engine.world.layout.has_minimized_slot(key, &id),
        "{why}: {window} is not stripped to a minimized slot (shape={})",
        tree_shape(engine, key)
    );
}

fn assert_settled_complete_proven(reply: &WorldReplyV4, op: &str) {
    assert!(
        reply.switch_settled.iter().any(|event| {
            event.operation_id == op
                && event.outcome == SwitchOutcome::Complete
                && event.focus == SwitchFocus::Proven
        }),
        "follow settles Complete/Proven for {op}: {:?}",
        reply.switch_settled
    );
}

fn set_primary_current(report: &mut WorldReportV4, native: &str) {
    let row = report
        .native
        .iter_mut()
        .find(|row| row.output.0 == "out-a")
        .expect("primary native row");
    row.current_native = Some(native.to_owned());
    row.current_known = true;
}

#[test]
fn offworkspace_hidden_numbered_round_trip_retains_fullscreen_leaf() {
    let (mut engine, base, ws1, ws2) = boot_rig("w3");
    let key1 = domain_key(&ws1);

    // Seq 2: admit w1 anchored on the focused w3 -> H[w3,w1].
    let mut seq2 = report_at(&base, 2);
    seq2.windows = vec![wf("w3", 8), wf("w1", 60)];
    seq2.focused_global = "w3".to_owned();
    seq2.foreground_known = true;
    let _ = accepted(&mut engine, &seq2);
    assert_eq!(tree_shape(&engine, &key1), "H[w3,w1]");

    // Seq 3: focus shift to w1 (plain report, no new window).
    let mut seq3 = report_at(&seq2, 3);
    seq3.focused_global = "w1".to_owned();
    seq3.foreground_known = true;
    let _ = accepted(&mut engine, &seq3);
    assert_eq!(tree_shape(&engine, &key1), "H[w3,w1]");

    // Seq 4: admit w2 anchored on w1 -> H[w3,V[w1,w2]].
    let mut seq4 = report_at(&seq3, 4);
    seq4.windows = vec![wf("w3", 8), wf("w1", 60), wf("w2", 112)];
    seq4.focused_global = "w1".to_owned();
    seq4.foreground_known = true;
    let built = accepted(&mut engine, &seq4);
    assert_eq!(
        tree_shape(&engine, &key1),
        "H[w3,V[w1,w2]]",
        "fixture builds the three-window split"
    );
    let w3_allocation = desire(&built, "w3")
        .allocation
        .expect("w3 retained allocation before fullscreen");
    let w3_frame = desire(&built, "w3")
        .effective_frame
        .expect("w3 frame before fullscreen");

    // Seq 5: w3 enters fullscreen natively; its leaf is retained.
    let mut seq5 = report_at(&seq4, 5);
    seq5.windows[0].fullscreen = Some(true);
    seq5.focused_global = "w1".to_owned();
    seq5.foreground_known = true;
    let _ = accepted(&mut engine, &seq5);
    assert_eq!(tree_shape(&engine, &key1), "H[w3,V[w1,w2]]");
    assert_tiled_leaf(&engine, &key1, "w3", "fullscreen entry");

    // Seq 6: numbered send-follow of the focused w1 to ws2.
    let away_cmd = command_report_at(
        &seq5,
        6,
        WorldCommand::SendNumbered {
            window: WindowSubject::CurrentFocus,
            source: SendSource::HomeThenAction,
            index: 2,
            follow: true,
        },
    );
    let (issued_away, settlements) = accepted_with_settlements(&mut engine, &away_cmd);
    assert_eq!(refusal_kind(&settlements, 6), None, "{settlements:?}");
    let transfer = window_transfer(&issued_away, "w1");
    assert_eq!(transfer.target_output.0, "out-a");
    assert_eq!(transfer.target_workspace, ws2);
    assert!(transfer.follow);
    let away_op = transfer.operation_id.clone();
    let away_focus = issued_away
        .focus_request
        .clone()
        .expect("away follow publishes its focus request");
    assert_tiled_leaf(&engine, &key1, "w3", "after away command");

    // Seq 7: host follows to ws2. w1 arrives visible/focused on
    // native-2; w2/w3 stay homed on native-a with normalised
    // off-workspace facts and w3 still fullscreen.
    let mut away_arrived = report_at(&away_cmd, 7);
    set_primary_current(&mut away_arrived, "native-2");
    mark_off_workspace(&mut away_arrived.windows[0]);
    away_arrived.windows[0].fullscreen = Some(true);
    mark_off_workspace(&mut away_arrived.windows[2]);
    report_follow_arrival(&mut away_arrived, &issued_away, 1, "native-2", &away_focus);
    away_arrived.member_attempts = vec![accepted_member_attempt(
        &away_op,
        "w1",
        "out-a",
        &ws2,
        native_ref("out-a", "native-a"),
        native_ref("out-a", "native-2"),
    )];
    let settled_away = accepted(&mut engine, &away_arrived);
    assert_settled_complete_proven(&settled_away, &away_op);
    assert_eq!(
        (
            desire(&settled_away, "w1").output.0.as_str(),
            desire(&settled_away, "w1").workspace.as_str()
        ),
        ("out-a", ws2.as_str())
    );
    assert_tiled_leaf(&engine, &key1, "w3", "after away send settled");

    // Seq 8: numbered send-follow of w1 back to ws1, pressed while
    // ws2 is shown (w2/w3 still carry the normalised facts).
    let mut back_base = away_arrived.clone();
    back_base.focused_global = "w1".to_owned();
    back_base.foreground_known = true;
    back_base.focus_changes = None;
    back_base.focus_feedback.clear();
    back_base.member_attempts.clear();
    let back_cmd = command_report_at(
        &back_base,
        8,
        WorldCommand::SendNumbered {
            window: WindowSubject::CurrentFocus,
            source: SendSource::HomeThenAction,
            index: 1,
            follow: true,
        },
    );
    let (issued_back, settlements) = accepted_with_settlements(&mut engine, &back_cmd);
    assert_eq!(refusal_kind(&settlements, 8), None, "{settlements:?}");
    let transfer = window_transfer(&issued_back, "w1");
    assert_eq!(transfer.target_output.0, "out-a");
    assert_eq!(transfer.target_workspace, ws1);
    assert!(transfer.follow);
    let back_op = transfer.operation_id.clone();
    let back_focus = issued_back
        .focus_request
        .clone()
        .expect("back follow publishes its focus request");
    assert_tiled_leaf(&engine, &key1, "w3", "after back command");

    // Seq 9: ws1 shown again; all visible, w3 still fullscreen.
    let mut back_arrived = report_at(&back_cmd, 9);
    set_primary_current(&mut back_arrived, "native-a");
    mark_on_workspace(&mut back_arrived.windows[0]);
    back_arrived.windows[0].fullscreen = Some(true);
    mark_on_workspace(&mut back_arrived.windows[2]);
    report_follow_arrival(&mut back_arrived, &issued_back, 1, "native-a", &back_focus);
    back_arrived.member_attempts = vec![accepted_member_attempt(
        &back_op,
        "w1",
        "out-a",
        &ws1,
        native_ref("out-a", "native-2"),
        native_ref("out-a", "native-a"),
    )];
    let settled_back = accepted(&mut engine, &back_arrived);
    assert_settled_complete_proven(&settled_back, &back_op);
    assert_tiled_leaf(&engine, &key1, "w3", "after back send settled");

    // Seq 10: w3 exits fullscreen. It must reclaim its retained
    // allocation, not fresh-split a sibling. The exact w1/w2 stack
    // order after the round trip is deliberately not asserted.
    let mut exit = report_at(&back_arrived, 10);
    exit.focused_global = "w1".to_owned();
    exit.foreground_known = true;
    exit.focus_changes = None;
    exit.focus_feedback.clear();
    exit.member_attempts.clear();
    exit.windows[0].fullscreen = Some(false);
    let exited = accepted(&mut engine, &exit);
    assert_tiled_leaf(&engine, &key1, "w3", "after fullscreen exit");
    assert_eq!(
        desire(&exited, "w3").allocation,
        Some(w3_allocation),
        "fullscreen exit uses the retained allocation (shape={})",
        tree_shape(&engine, &key1)
    );
    assert_eq!(
        desire(&exited, "w3").effective_frame,
        Some(w3_frame),
        "fullscreen exit uses the retained frame (shape={})",
        tree_shape(&engine, &key1)
    );
}

#[test]
fn offworkspace_hidden_native_away_back_preserves_vertical_layout() {
    let (mut engine, base, ws1, _ws2) = boot_rig("w2");
    let key1 = domain_key(&ws1);

    // Seq 2: admit w3 anchored on the focused w2 -> H[w2,w3].
    let mut seq2 = report_at(&base, 2);
    seq2.windows = vec![wf("w2", 8), wf("w3", 60)];
    seq2.focused_global = "w2".to_owned();
    seq2.foreground_known = true;
    let _ = accepted(&mut engine, &seq2);
    assert_eq!(tree_shape(&engine, &key1), "H[w2,w3]");

    // Seq 3: explicitly build the vertical stack with a directional
    // move of the focused w2 downwards.
    let move_cmd = command_report_at(
        &seq2,
        3,
        WorldCommand::MoveDirectional {
            window: WindowSubject::CurrentFocus,
            direction: Direction::Down,
            same_axis: SameAxisMove::GroupWithNeighbor,
        },
    );
    let (built, settlements) = accepted_with_settlements(&mut engine, &move_cmd);
    assert_eq!(refusal_kind(&settlements, 3), None, "{settlements:?}");
    let built_shape = tree_shape(&engine, &key1);
    assert_eq!(
        built_shape, "V[w2,w3]",
        "explicit move builds the vertical layout"
    );
    let w2_allocation = desire(&built, "w2").allocation.expect("w2 allocation");
    let w3_allocation = desire(&built, "w3").allocation.expect("w3 allocation");
    let w2_frame = desire(&built, "w2").effective_frame.expect("w2 frame");
    let w3_frame = desire(&built, "w3").effective_frame.expect("w3 frame");

    // Seq 4: native switch away to the empty native-2 (plain report,
    // no core command). Both residents keep their native-a home with
    // normalised off-workspace facts.
    let mut away = report_at(&move_cmd, 4);
    set_primary_current(&mut away, "native-2");
    mark_off_workspace(&mut away.windows[0]);
    mark_off_workspace(&mut away.windows[1]);
    away.focused_global.clear();
    away.foreground_known = false;
    away.focus_changes = None;
    away.focus_feedback.clear();
    away.member_attempts.clear();
    let _ = accepted(&mut engine, &away);
    assert_eq!(
        tree_shape(&engine, &key1),
        "V[w2,w3]",
        "vertical layout survives the native switch away"
    );

    // Seq 5: native switch back to native-a; the layout and both
    // allocations are exactly as explicitly built.
    let mut back = report_at(&away, 5);
    set_primary_current(&mut back, "native-a");
    mark_on_workspace(&mut back.windows[0]);
    mark_on_workspace(&mut back.windows[1]);
    back.focused_global = "w2".to_owned();
    back.foreground_known = true;
    let restored = accepted(&mut engine, &back);
    assert_eq!(
        tree_shape(&engine, &key1),
        "V[w2,w3]",
        "native away/back preserves the explicitly built layout"
    );
    assert_eq!(desire(&restored, "w2").allocation, Some(w2_allocation));
    assert_eq!(desire(&restored, "w3").allocation, Some(w3_allocation));
    assert_eq!(desire(&restored, "w2").effective_frame, Some(w2_frame));
    assert_eq!(desire(&restored, "w3").effective_frame, Some(w3_frame));
}
