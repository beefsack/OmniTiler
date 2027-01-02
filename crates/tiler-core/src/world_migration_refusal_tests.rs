//! Migration refusal rollback: wholly-unarrived refusal restores the
//! retained logical unit (ring position, views, history, membership) and
//! relocates the Engine session back so tree/shares/focus survive modulo
//! homing. Partial refusal holds persistently with identities preserved.

use crate::directional::{OutputId, WindowId, WorkspaceId};
use crate::geometry::Rect;
use crate::size_hints::WindowSizeHints;
use crate::world_engine::{WorldEngine, WorldOutcome};
use crate::world_report::{
    CommandRejectKind, CommandResult, FrameSetter, MemberAttempt, PresentationIngressV4,
    PresentationRowV4, ScopeAuthority, ScreenReport, TransferKind, ViewAttempt, ViewRef,
    WORLD_CONTRACT_VERSION, WindowFact, WorkspaceRef, WorldCommand, WorldReportV4,
};

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

fn logical_ref(output: &str, workspace: &str) -> WorkspaceRef {
    WorkspaceRef::Logical {
        output: OutputId(output.to_owned()),
        workspace: WorkspaceId(workspace.to_owned()),
    }
}

fn native_ref(output: &str, workspace: &str) -> ViewRef {
    ViewRef::Native {
        output: OutputId(output.to_owned()),
        workspace: crate::ids::NativeWorkspaceId::parse(workspace).expect("native workspace id"),
    }
}

fn logical_view_attempt(
    output: &str,
    target: &str,
    pre: Option<ViewRef>,
    post: Option<ViewRef>,
    baseline: Option<ViewRef>,
) -> ViewAttempt {
    ViewAttempt {
        operation_id: "op-11".to_owned(),
        target_output: OutputId(output.to_owned()),
        target_workspace: target.to_owned(),
        disposition: FrameSetter::Threw,
        pre,
        post,
        baseline,
        attempt_ms: 5,
        post_member: None,
    }
}

fn screen(output: &str, x: i32) -> ScreenReport {
    ScreenReport {
        output: OutputId(output.to_owned()),
        full_rect: Some(rect(x, 0, 800, 600)),
        work_area: Some(rect(x, 0, 800, 560)),
        complete: true,
        scale: 1.0,
        identity: crate::world_report::OutputIdentity::unknown(),
    }
}

fn fact(window: &str, output: &str, x: i32) -> WindowFact {
    WindowFact {
        window: WindowId(window.to_owned()),
        output: Some(OutputId(output.to_owned())),
        rect: Some(rect(x, 0, 40, 90)),
        fullscreen: Some(false),
        maximized: Some(false),
        sticky: Some(false),
        hints: Some(WindowSizeHints::none()),
        minimized: Some(false),
        native_workspace: crate::world_report::NativeWorkspaceFact::Omitted,
        host_hidden: Some(false),
        privileged: Some(false),
        managed: Some(true),
        accepts_input: Some(true),
        activation_inhibited: Some(false),
        tool_window: Some(false),
        owned: Some(false),
        transient: Some(false),
        modal: Some(false),
        resizable: Some(true),
        above: Some(false),
        below: Some(false),
        owner: None,
        parent: None,
        role: None,
        app_id: None,
        executable: Some("synthetic.exe".to_owned()),
        process_id: Some("foreign-pid".to_owned()),
        class: Some("Synthetic".to_owned()),
        title: None,
        window_type: Some(crate::world_report::WindowType::Normal),
        activation_policy: Some(crate::world_report::ActivationPolicy::Regular),
        layer: Some(0),
        shell_surface: Some(false),
        fullscreen_owner: None,
        fullscreen_exitable: None,
        suppression_available: None,
        visibility: crate::world_report::VisibilityFact {
            visible: Some(true),
            suppression_owned: None,
        },
        detached_surface: None,
        home_seed: None,
    }
}

/// Raw membership refusal for one migration member: explicit native refusal
/// with an unchanged readable preimage at the source (never the target).
fn member_refused(op: &str, window: &str, target_ws: &str, attempt_ms: u64) -> MemberAttempt {
    MemberAttempt {
        operation_id: op.to_owned(),
        window: WindowId(window.to_owned()),
        target_output: OutputId("out-b".to_owned()),
        target_workspace: target_ws.to_owned(),
        disposition: FrameSetter::Refused.into(),
        pre: Some(logical_ref("out-a", target_ws)),
        post: Some(logical_ref("out-a", target_ws)),
        attempt_ms,
    }
}

/// Raw ambiguous membership attempt (throwing setter, unchanged homing):
/// holds without re-actuation, never proves refusal or rollback.
fn member_thrown(op: &str, window: &str, target_ws: &str, attempt_ms: u64) -> MemberAttempt {
    MemberAttempt {
        operation_id: op.to_owned(),
        window: WindowId(window.to_owned()),
        target_output: OutputId("out-b".to_owned()),
        target_workspace: target_ws.to_owned(),
        disposition: FrameSetter::Threw.into(),
        pre: Some(logical_ref("out-a", target_ws)),
        post: Some(logical_ref("out-a", target_ws)),
        attempt_ms,
    }
}

/// Raw membership arrival for one migration member: accepted setter with
/// a source preimage and a target postimage.
fn member_arrived(op: &str, window: &str, target_ws: &str, attempt_ms: u64) -> MemberAttempt {
    MemberAttempt {
        operation_id: op.to_owned(),
        window: WindowId(window.to_owned()),
        target_output: OutputId("out-b".to_owned()),
        target_workspace: target_ws.to_owned(),
        disposition: FrameSetter::Accepted.into(),
        pre: Some(logical_ref("out-a", target_ws)),
        post: Some(logical_ref("out-b", target_ws)),
        attempt_ms,
    }
}

#[test]
fn settlement_shared_fixture_partial_holds_then_completes() {
    // Shared `test-fixtures/frame-convergence.json` settlement section: one
    // member arrives while the other refuses, so the migration holds its
    // operation; the refused member's late arrival then completes the
    // migration to the source refill. Raw attempts only, no verdicts.
    let raw = include_str!("../../../test-fixtures/frame-convergence.json");
    let fixture: serde_json::Value = serde_json::from_str(raw).expect("valid fixture");
    let cases = fixture["settlement_cases"]
        .as_array()
        .expect("settlement_cases array");
    assert_eq!(cases.len(), 1);
    for case in cases {
        let name = case["name"].as_str().expect("name");
        let members: Vec<String> = case["members"]
            .as_array()
            .expect("members")
            .iter()
            .map(|v| v.as_str().expect("member").to_owned())
            .collect();
        assert_eq!(members.len(), 2, "{name}: shared shape is two members");
        let refuse_member = case["refuse_member"].as_str().expect("refuse_member");
        let arrive_member = members
            .iter()
            .find(|m| m.as_str() != refuse_member)
            .expect("arrive member");
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        let first = accepted(
            &mut engine,
            &report(
                1,
                1,
                vec![
                    fact(&members[0], "out-a", 0),
                    fact(&members[1], "out-a", 100),
                ],
                "",
                None,
                None,
                vec![],
                vec![],
            ),
        );
        let view_a = first
            .outputs
            .iter()
            .find(|row| row.output.0 == "out-a")
            .and_then(|row| row.logical_view.clone())
            .expect("view a");
        accepted(
            &mut engine,
            &report(
                2,
                2,
                vec![
                    fact(&members[0], "out-a", 0),
                    fact(&members[1], "out-a", 100),
                ],
                "",
                Some(11),
                Some(WorldCommand::MigrateWorkspace {
                    source_output: OutputId("out-a".to_owned()),
                    target_output: OutputId("out-b".to_owned()),
                    workspace: crate::directional::WorkspaceId(view_a.clone()),
                }),
                vec![],
                vec![],
            ),
        );
        // Partial arrival: one member proves at the target while the other
        // reports a raw refusal at the source. The operation stays retained.
        let partial = accepted(
            &mut engine,
            &report(
                3,
                3,
                vec![
                    fact(arrive_member, "out-b", 0),
                    fact(refuse_member, "out-a", 100),
                ],
                "",
                None,
                None,
                vec![
                    member_arrived("op-11", arrive_member, &view_a, 3),
                    member_refused("op-11", refuse_member, &view_a, 3),
                ],
                vec![],
            ),
        );
        assert_eq!(
            case["expect_retained"].as_bool().expect("expect_retained"),
            partial
                .transfers
                .iter()
                .any(|t| t.operation_id == "op-11" && matches!(t.kind, TransferKind::Migration)),
            "{name}: partial arrival retains the migration"
        );
        let arrived_row = partial
            .windows
            .iter()
            .find(|row| row.lifetime.0 == *arrive_member)
            .expect("arrived row");
        assert_eq!(
            (
                arrived_row.output.0.as_str(),
                arrived_row.workspace.as_str()
            ),
            ("out-b", view_a.as_str()),
            "{name}: arrived member homed at target"
        );
        let expect_membership = match case["expect_authority"].as_str().expect("expect_authority") {
            "controlled" => ScopeAuthority::Controlled,
            other => panic!("{name}: unknown expect_authority {other}"),
        };
        assert_eq!(
            arrived_row.membership_authority, expect_membership,
            "{name}: arrived member actionable as tabled"
        );
        // Late external arrival of the refused member completes the
        // migration to the source refill: no new actuation rides (the held
        // transfer never re-actuates), target observation wins over the
        // staged refusal. The tabled settlement selects which completion
        // shape to verify against the real transfer ids.
        let settled = accepted(
            &mut engine,
            &report(
                4,
                4,
                vec![
                    fact(arrive_member, "out-b", 0),
                    fact(refuse_member, "out-b", 100),
                ],
                "",
                None,
                None,
                vec![],
                vec![],
            ),
        );
        match case["expect_settled"].as_str().expect("expect_settled") {
            // The shared fixture still labels this shape "refill-only"
            // (kept byte-for-byte: other seams consume it). Under the
            // native-free binding the full arrival retires the parent
            // with no echo proof and no refill child: member settlement
            // is the terminal.
            "refill-only" => {
                assert!(
                    settled.transfers.is_empty(),
                    "{name}: full arrival retires the migration with no refill wait: {:?}",
                    settled.transfers
                );
                for member in &members {
                    let row = settled
                        .windows
                        .iter()
                        .find(|row| row.lifetime.0 == *member)
                        .expect("settled row");
                    assert_eq!(
                        row.output.0.as_str(),
                        "out-b",
                        "{name}: {member} homed at target"
                    );
                }
            }
            other => panic!("{name}: unknown expect_settled {other}"),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn report(
    request_seq: u64,
    observation_seq: u64,
    windows: Vec<WindowFact>,
    focused: &str,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
    member_attempts: Vec<MemberAttempt>,
    view_attempts: Vec<ViewAttempt>,
) -> WorldReportV4 {
    WorldReportV4 {
        contract_version: WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        observation_seq,
        request_seq,
        request_id: format!("req-{request_seq}"),
        command_seq,
        command,
        screens: vec![screen("out-a", 0), screen("out-b", 800)],
        held_screens: Vec::new(),
        windows,
        held_windows: Vec::new(),
        closed: vec![],
        native: vec![],
        held_native: Vec::new(),
        cursor: None,
        cursor_hit: None,
        focused_global: focused.to_owned(),
        foreground_known: !focused.is_empty(),
        action_foreground: None,
        action_cached: None,
        // Known registry matches the report screens: the action-context
        // tests below resolve through it.
        action_outputs: vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())],
        primary_output: None,
        inventory_complete: true,
        gesture_barrier: false,
        gesture: None,
        monotonic_ms: 0,
        frames: Vec::new(),
        member_attempts,
        view_attempts,
        creation_attempts: Vec::new(),
        held_attempts: Vec::new(),
        state_attempts: Vec::new(),
        visibility_attempts: Vec::new(),
        focus_changes: None,
        focus_feedback: Vec::new(),
        presentation: PresentationRowV4::Valid(PresentationIngressV4::default()),
        intent_records: Vec::new(),
        renderer_input: None,
        pointer_activity: None,
        warp_spent: None,
    }
}

fn accepted(engine: &mut WorldEngine, report: &WorldReportV4) -> crate::world_report::WorldReplyV4 {
    accepted_with_settlements(engine, report).0
}

fn accepted_with_settlements(
    engine: &mut WorldEngine,
    report: &WorldReportV4,
) -> (
    crate::world_report::WorldReplyV4,
    Vec<crate::world_report::BatchDisposition>,
) {
    match engine.handle_report(report, &[]) {
        (WorldOutcome::Accepted(reply), settlements) => (reply, settlements),
        (other, _) => panic!("expected accepted, got {other:?}"),
    }
}

#[test]
fn wholly_unarrived_refusal_restores_unit_and_focus() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "win-b",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let view_a = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("view a");
    let view_b = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-b")
        .and_then(|row| row.logical_view.clone())
        .expect("view b");
    // Remember focus on win-b.
    accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "win-b",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let src_key = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: crate::directional::WorkspaceId(view_a.clone()),
    };
    let pre_snapshot: Vec<String> = engine
        .world
        .layout()
        .tiled_windows(&src_key)
        .map(|window| window.0.clone())
        .collect();
    assert!(pre_snapshot.len() >= 3, "three members: {pre_snapshot:?}");
    let pre_tree = engine.world.layout().tree(&src_key).cloned();
    let pre_focus = engine.world.layout().focus_leaf(&src_key).cloned();
    let pre_ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    let pre_index = pre_ring
        .iter()
        .position(|id| id == &view_a)
        .expect("pre index");
    // Commit the migration.
    accepted(
        &mut engine,
        &report(
            4,
            4,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "",
            Some(11),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-a".to_owned()),
                target_output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(view_a.clone()),
            }),
            vec![],
            vec![],
        ),
    );
    // Wholly-unarrived refusal: members still observed at the source.
    let settled = accepted(
        &mut engine,
        &report(
            5,
            5,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "",
            None,
            None,
            vec![
                member_refused("op-11", "win-a", &view_a, 5),
                member_refused("op-11", "win-b", &view_a, 5),
                member_refused("op-11", "win-c", &view_a, 5),
            ],
            vec![],
        ),
    );
    assert!(
        settled.transfers.is_empty(),
        "refusal settles: {:?}",
        settled.transfers
    );
    assert!(
        settled.windows.iter().all(|w| w.frame_operation.is_none()),
        "no replayed operations on rollback reply: {:?}",
        settled.windows
    );
    // SAME-reply coherence: the rollback reply itself must publish the
    // restored source scope as Controlled with members homed there, and
    // no stale target scope/member/slot rows.
    let source_status = settled
        .scopes
        .iter()
        .find(|s| s.scope.covers_workspace(&OutputId("out-a".into()), &view_a))
        .expect("source scope on rollback reply");
    assert_eq!(
        source_status.authority,
        ScopeAuthority::Controlled,
        "source Controlled on rollback reply: {source_status:?}"
    );
    assert!(
        settled.scopes.iter().all(|s| {
            !matches!(&s.scope, crate::world_report::AuthorityScope::Workspace { output, workspace }
                if output.0 == "out-b" && workspace.0 == view_a)
        }),
        "no stale target scope on rollback reply: {:?}",
        settled.scopes
    );
    for window in ["win-a", "win-b", "win-c"] {
        let row = settled
            .windows
            .iter()
            .find(|row| row.lifetime.0 == window)
            .unwrap_or_else(|| panic!("missing row {window} on rollback reply"));
        assert_eq!(
            (row.output.0.as_str(), row.workspace.as_str()),
            ("out-a", view_a.as_str()),
            "{window} homed at source on rollback reply: {row:?}"
        );
        assert_eq!(
            row.membership_authority,
            ScopeAuthority::Controlled,
            "{window} membership Controlled on rollback reply: {row:?}"
        );
    }
    assert!(
        settled
            .windows
            .iter()
            .all(|row| row.workspace != view_a || row.output.0 == "out-a"),
        "no stale target member rows on rollback reply: {:?}",
        settled.windows
    );
    let row = settled
        .workspaces
        .iter()
        .find(|row| row.id == view_a)
        .expect("mapping restored");
    assert_eq!(row.output.0, "out-a");
    assert_eq!(
        settled
            .outputs
            .iter()
            .find(|row| row.output.0 == "out-a")
            .and_then(|row| row.logical_view.clone())
            .as_deref(),
        Some(view_a.as_str())
    );
    let post_ring: Vec<String> = settled
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    assert_eq!(
        post_ring.iter().position(|id| id == &view_a),
        Some(pre_index),
        "ring position restored: {post_ring:?} vs {pre_index}"
    );
    // The retained unit survives modulo homing: same window set, same tree,
    // same remembered focus leaf.
    let mut pre_ids: Vec<String> = pre_snapshot;
    let mut post_ids: Vec<String> = engine
        .world
        .layout()
        .tiled_windows(&src_key)
        .map(|window| window.0.clone())
        .collect();
    pre_ids.sort();
    post_ids.sort();
    assert_eq!(pre_ids, post_ids, "membership preserved");
    assert_eq!(
        engine.world.layout().tree(&src_key),
        pre_tree.as_ref(),
        "tree/shares preserved"
    );
    assert_eq!(
        engine.world.layout().focus_leaf(&src_key),
        pre_focus.as_ref(),
        "focus leaf preserved"
    );
    let _ = view_b;
}

#[test]
fn partial_refusal_holds_persistently_without_retry() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let view_a = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("view a");
    accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "",
            Some(11),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-a".to_owned()),
                target_output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(view_a.clone()),
            }),
            vec![],
            vec![],
        ),
    );
    // One member arrives, one stays, with a refused member attempt:
    // partial hold.
    let partial = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![fact("win-a", "out-b", 800), fact("win-b", "out-a", 100)],
            "",
            None,
            None,
            vec![member_refused("op-11", "win-b", &view_a, 3)],
            vec![],
        ),
    );
    let flight = partial
        .transfers
        .iter()
        .find(|t| matches!(t.kind, TransferKind::Migration))
        .expect("partial holds");
    assert!(flight.held, "partial refusal marks held: {flight:?}");
    // The raw attempt row is acknowledged on the next report: the flight must stay held
    // (no retry, identities preserved).
    let still = accepted(
        &mut engine,
        &report(
            4,
            4,
            vec![fact("win-a", "out-b", 800), fact("win-b", "out-a", 100)],
            "",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let flight = still
        .transfers
        .iter()
        .find(|t| matches!(t.kind, TransferKind::Migration))
        .expect("stays held after ack disappears");
    assert!(flight.held, "held persists: {flight:?}");
}

fn screen_no_workarea(output: &str, x: i32) -> ScreenReport {
    ScreenReport {
        output: OutputId(output.to_owned()),
        full_rect: Some(rect(x, 0, 800, 600)),
        work_area: Some(rect(x, 0, 800, 560)),
        complete: false,
        scale: 1.0,
        identity: crate::world_report::OutputIdentity::unknown(),
    }
}

fn sticky_fact(window: &str, output: &str, x: i32) -> WindowFact {
    WindowFact {
        sticky: Some(true),
        transient: Some(true),
        ..fact(window, output, x)
    }
}

#[test]
fn source_only_migration_keeps_sticky_at_source_refill() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                sticky_fact("win-as", "out-a", 300),
            ],
            "",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let view_a = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("view a");
    accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                sticky_fact("win-as", "out-a", 300),
            ],
            "",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let migrated = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                sticky_fact("win-as", "out-a", 300),
            ],
            "",
            Some(11),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-a".to_owned()),
                target_output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(view_a.clone()),
            }),
            vec![],
            vec![],
        ),
    );
    // Core members ride the target; sticky never moves to the target.
    // 2b actuation audit: the immediate reply omits the refill sticky row
    // (pre-existing resweep scope only revisits newly-retiled domains, so
    // the refill domain first converges on the next sweep). That omission
    // is accepted behavior and unchanged by this unit; the invariants are
    // no target row, no frame write, and a single source row by the
    // unchanged report.
    for window in ["win-a", "win-b"] {
        let row = migrated
            .windows
            .iter()
            .find(|row| row.lifetime.0 == window)
            .unwrap_or_else(|| panic!("missing {window}"));
        assert_eq!(row.output.0, "out-b", "{window}: {row:?}");
        assert_eq!(row.workspace, view_a, "{window}: {row:?}");
    }
    let sticky_target: Vec<_> = migrated
        .windows
        .iter()
        .filter(|row| row.lifetime.0 == "win-as" && row.output.0 == "out-b")
        .collect();
    assert!(
        sticky_target.is_empty(),
        "sticky never at target: {sticky_target:?}"
    );
    // Unchanged report holds without flap; sticky still single source row.
    let held = accepted(
        &mut engine,
        &report(
            4,
            4,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                sticky_fact("win-as", "out-a", 300),
            ],
            "",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let sticky: Vec<_> = held
        .windows
        .iter()
        .filter(|row| row.lifetime.0 == "win-as")
        .collect();
    assert_eq!(sticky.len(), 1, "unchanged sticky: {sticky:?}");
    assert_eq!(sticky[0].output.0, "out-a");
}

#[test]
fn migration_refill_correlates_published_prior_view_late_receipt() {
    // A live View on the source output must become a correlated
    // predecessor when the migration mints its refill, so a late
    // Accepted receipt rebases the baseline without being adopted as
    // an external selection over the refill.
    fn with_native(mut report: WorldReportV4, current_a: &str) -> WorldReportV4 {
        report.native = [
            ("out-a", ["native-a-0", "native-a-1"], current_a),
            ("out-b", ["native-b-0", "native-b-1"], "native-b-0"),
        ]
        .into_iter()
        .map(
            |(output, order, current)| crate::world_report::NativeObservation {
                output: OutputId(output.to_owned()),
                native_order: order.into_iter().map(str::to_owned).collect(),
                current_native: Some(current.to_owned()),
                occupancy: order
                    .into_iter()
                    .map(|native| crate::world_report::NativeOccupancy {
                        native: native.to_owned(),
                        count: None,
                    })
                    .collect(),
                current_known: true,
                detached_current: None,
            },
        )
        .collect();
        report
    }

    let mut engine = WorldEngine::new_test_host_owned("gen-1", "adapter-1").expect("generation");
    // win-b lives on the spare desktop, so the migration below carries
    // an outstanding member: its settlement holds on the late report
    // instead of releasing/re-adopting the vacated source desktop.
    let mut win_b = fact("win-b", "out-a", 100);
    win_b.native_workspace =
        crate::world_report::NativeWorkspaceFact::Value("native-a-1".to_owned());
    let first = accepted(
        &mut engine,
        &with_native(
            report(
                1,
                1,
                vec![fact("win-a", "out-a", 0), win_b.clone()],
                "",
                None,
                None,
                vec![],
                vec![],
            ),
            "native-a-0",
        ),
    );
    let initial = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("initial view a");
    let mut ring_a: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    ring_a.sort_by_key(|id| {
        first
            .workspaces
            .iter()
            .find(|row| row.id == *id)
            .map(|row| row.order)
            .unwrap_or(usize::MAX)
    });
    assert_eq!(ring_a.first(), Some(&initial), "ring head is the view");
    let spare = ring_a.get(1).expect("source spare").clone();

    // Publish the old source View genuinely: select the spare while the
    // native echo deliberately stays on the departing workspace, so the
    // flight is published but never arrives.
    let selected = accepted(
        &mut engine,
        &with_native(
            report(
                2,
                2,
                vec![fact("win-a", "out-a", 0), win_b.clone()],
                "",
                Some(11),
                Some(WorldCommand::SelectWorkspace {
                    output: OutputId("out-a".to_owned()),
                    workspace: crate::directional::WorkspaceId(spare.clone()),
                }),
                vec![],
                vec![],
            ),
            "native-a-0",
        ),
    );
    let prior = selected
        .transfers
        .iter()
        .find(|t| matches!(t.kind, TransferKind::View) && t.target_output.0 == "out-a")
        .expect("published prior source view");
    let prior_op = prior.operation_id.clone();
    assert_eq!(
        prior.target_workspace, spare,
        "prior view targets the spare"
    );
    assert!(
        engine.world.settlement.view_predecessors.is_empty(),
        "nothing correlated before the migration"
    );

    // The genuine migration of the spare to out-b: the commit itself
    // must supersede the published prior view into the correlated list
    // and mint the refill (the initial workspace) on the source.
    let migrated = accepted(
        &mut engine,
        &with_native(
            report(
                3,
                3,
                vec![fact("win-a", "out-a", 0), win_b.clone()],
                "",
                Some(12),
                Some(WorldCommand::MigrateWorkspace {
                    source_output: OutputId("out-a".to_owned()),
                    target_output: OutputId("out-b".to_owned()),
                    workspace: crate::directional::WorkspaceId(spare.clone()),
                }),
                vec![],
                vec![],
            ),
            "native-a-0",
        ),
    );
    assert!(
        migrated.transfers.iter().any(|t| {
            matches!(t.kind, TransferKind::Migration)
                && t.operation_id == "op-12"
                && t.target_output.0 == "out-b"
                && t.target_workspace == spare
        }),
        "migration parent rides the commit: {:?}",
        migrated.transfers
    );
    let refill = migrated
        .transfers
        .iter()
        .find(|t| {
            matches!(t.kind, TransferKind::View)
                && t.operation_id == "op-12-refill"
                && t.target_output.0 == "out-a"
        })
        .expect("refill view minted by the migration commit");
    assert_eq!(
        refill.target_workspace, initial,
        "source refill is the initial"
    );
    assert!(
        migrated
            .transfers
            .iter()
            .all(|t| t.operation_id != prior_op),
        "prior view superseded out of the live transfers: {:?}",
        migrated.transfers
    );
    let predecessors = engine
        .world
        .settlement
        .view_predecessors
        .get(&OutputId("out-a".to_owned()))
        .expect("commit correlated the published prior view");
    assert_eq!(predecessors.len(), 1, "one correlated predecessor");
    assert_eq!(predecessors[0].operation_id, prior_op);
    assert_eq!(predecessors[0].target_workspace, spare);
    assert!(
        predecessors[0].attempt.is_none(),
        "prior view retained unevidenced before its late receipt"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&initial),
        "source shows the refill"
    );

    // Late receipt for the prior view: its Accepted post now matches the
    // coherent current. It must correlate (drain + rebase last_views),
    // never adopt as an external selection over the refill.
    let late_attempt = ViewAttempt {
        operation_id: prior_op.clone(),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: spare.clone(),
        disposition: FrameSetter::Accepted,
        pre: Some(native_ref("out-a", "native-a-0")),
        post: Some(native_ref("out-a", "native-a-1")),
        baseline: None,
        attempt_ms: 5,
        post_member: None,
    };
    accepted(
        &mut engine,
        &with_native(
            report(
                4,
                4,
                vec![fact("win-a", "out-a", 0), win_b.clone()],
                "",
                None,
                None,
                vec![],
                vec![late_attempt],
            ),
            "native-a-1",
        ),
    );
    assert!(
        engine
            .world
            .settlement
            .view_predecessors
            .get(&OutputId("out-a".to_owned()))
            .is_none_or(Vec::is_empty),
        "late receipt correlates and drains the predecessor"
    );
    assert_eq!(
        engine
            .world
            .settlement
            .last_views
            .get(&OutputId("out-a".to_owned())),
        Some(&native_ref("out-a", "native-a-1")),
        "baseline rebased to the proved prior target"
    );
    assert_eq!(
        engine.world.workspace.views.get("out-a"),
        Some(&initial),
        "late receipt never adopted as external input over the refill"
    );
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .any(|flight| flight.target.operation_id == "op-12-refill"),
        "refill flight survives the correlated receipt"
    );
}

#[allow(clippy::too_many_arguments)]
fn report_with_screens(
    request_seq: u64,
    observation_seq: u64,
    screens: Vec<ScreenReport>,
    windows: Vec<WindowFact>,
    focused: &str,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
    member_attempts: Vec<MemberAttempt>,
    view_attempts: Vec<ViewAttempt>,
    inventory_complete: bool,
    closed: Vec<WindowId>,
) -> WorldReportV4 {
    WorldReportV4 {
        contract_version: WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        observation_seq,
        request_seq,
        request_id: format!("req-{request_seq}"),
        command_seq,
        command,
        screens,
        held_screens: Vec::new(),
        windows,
        held_windows: Vec::new(),
        closed,
        native: vec![],
        held_native: Vec::new(),
        cursor: None,
        cursor_hit: None,
        focused_global: focused.to_owned(),
        foreground_known: !focused.is_empty(),
        action_foreground: None,
        action_cached: None,
        // Known registry matches the report screens: the action-context
        // tests below resolve through it.
        action_outputs: vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())],
        primary_output: None,
        inventory_complete,
        gesture_barrier: false,
        gesture: None,
        monotonic_ms: 0,
        frames: Vec::new(),
        member_attempts,
        view_attempts,
        state_attempts: Vec::new(),
        visibility_attempts: Vec::new(),
        focus_changes: None,
        focus_feedback: Vec::new(),
        creation_attempts: Vec::new(),
        held_attempts: Vec::new(),
        presentation: PresentationRowV4::Valid(PresentationIngressV4::default()),
        intent_records: Vec::new(),
        renderer_input: None,
        pointer_activity: None,
        warp_spent: None,
    }
}

#[test]
fn gap_refusal_holds_then_proven_rollback_preserves_unit() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "win-b",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let view_a = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("view a");
    accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "win-b",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let src_key = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: crate::directional::WorkspaceId(view_a.clone()),
    };
    let pre_tree = engine.world.layout().tree(&src_key).cloned();
    let pre_focus = engine.world.layout().focus_leaf(&src_key).cloned();
    let pre_ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    accepted(
        &mut engine,
        &report(
            4,
            4,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "",
            Some(11),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-a".to_owned()),
                target_output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(view_a.clone()),
            }),
            vec![],
            vec![],
        ),
    );
    // Gap + refusal: empty windows, incomplete inventory. Must hold, never
    // fabricate wholly-unarrived rollback from absence.
    let gap = accepted(
        &mut engine,
        &report_with_screens(
            5,
            5,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![],
            "",
            None,
            None,
            vec![
                member_refused("op-11", "win-a", &view_a, 5),
                member_refused("op-11", "win-b", &view_a, 5),
                member_refused("op-11", "win-c", &view_a, 5),
            ],
            vec![],
            false,
            vec![],
        ),
    );
    let flight = gap
        .transfers
        .iter()
        .find(|t| matches!(t.kind, TransferKind::Migration))
        .expect("gap+refusal holds");
    assert!(flight.held, "gap hold persistent: {flight:?}");
    let row = gap
        .workspaces
        .iter()
        .find(|row| row.id == view_a)
        .expect("mapping during gap");
    assert_eq!(row.output.0, "out-b", "no rollback from absence: {row:?}");
    // Partial arrival with complete inventory but no refusal ack: holds
    // narrowly (covered by `partial_refusal_holds_persistently_without_retry`
    // for the two-member shape; the three-member gap sequence goes straight
    // to proven rollback so trailing lifecycle never rekeys the ring).
    // Wholly proven source refusal with valid source: coherent rollback,
    // no new operation or replay.
    let settled = accepted(
        &mut engine,
        &report(
            7,
            7,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "",
            None,
            None,
            vec![
                member_refused("op-11", "win-a", &view_a, 7),
                member_refused("op-11", "win-b", &view_a, 7),
                member_refused("op-11", "win-c", &view_a, 7),
            ],
            vec![],
        ),
    );
    assert!(
        settled.transfers.is_empty(),
        "proven refusal settles: {:?}",
        settled.transfers
    );
    assert!(
        settled.windows.iter().all(|w| w.frame_operation.is_none()),
        "no replayed operations: {:?}",
        settled.windows
    );
    let row = settled
        .workspaces
        .iter()
        .find(|row| row.id == view_a)
        .expect("mapping restored");
    assert_eq!(row.output.0, "out-a");
    let post_ring: Vec<String> = settled
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    assert_eq!(pre_ring, post_ring, "ring position restored");
    assert_eq!(
        engine.world.layout().tree(&src_key),
        pre_tree.as_ref(),
        "tree/shares preserved"
    );
    assert_eq!(
        engine.world.layout().focus_leaf(&src_key),
        pre_focus.as_ref(),
        "focus leaf preserved"
    );
}

#[test]
fn refusal_close_settles_across_gap() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let view_a = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("view a");
    accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "",
            Some(11),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-a".to_owned()),
                target_output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(view_a.clone()),
            }),
            vec![],
            vec![],
        ),
    );
    // Explicit closes honored even across gaps, with refusal evidence.
    let settled = accepted(
        &mut engine,
        &report_with_screens(
            3,
            3,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![],
            "",
            None,
            None,
            vec![
                member_refused("op-11", "win-a", &view_a, 3),
                member_refused("op-11", "win-b", &view_a, 3),
            ],
            vec![],
            false,
            vec![WindowId("win-a".to_owned()), WindowId("win-b".to_owned())],
        ),
    );
    assert!(
        settled
            .transfers
            .iter()
            .all(|t| !matches!(t.kind, TransferKind::Migration)),
        "closed migration settles across gap: {:?}",
        settled.transfers
    );
}

#[test]
fn refusal_without_hostable_source_holds_without_destruction() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "win-b",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let view_a = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("view a");
    accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "win-b",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let src_key = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: crate::directional::WorkspaceId(view_a.clone()),
    };
    let pre_tree = engine.world.layout().tree(&src_key).cloned();
    let pre_focus = engine.world.layout().focus_leaf(&src_key).cloned();
    accepted(
        &mut engine,
        &report(
            4,
            4,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "",
            Some(11),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-a".to_owned()),
                target_output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(view_a.clone()),
            }),
            vec![],
            vec![],
        ),
    );
    // Complete report, members proven at source, refusal, but the source
    // cannot host the session (no work area): hold without destruction.
    let held = accepted(
        &mut engine,
        &report_with_screens(
            5,
            5,
            vec![screen_no_workarea("out-a", 0), screen("out-b", 800)],
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "",
            None,
            None,
            vec![
                member_refused("op-11", "win-a", &view_a, 5),
                member_refused("op-11", "win-b", &view_a, 5),
                member_refused("op-11", "win-c", &view_a, 5),
            ],
            vec![],
            true,
            vec![],
        ),
    );
    let flight = held
        .transfers
        .iter()
        .find(|t| matches!(t.kind, TransferKind::Migration))
        .expect("unhostable refusal holds");
    assert!(flight.held, "held through gap: {flight:?}");
    let row = held
        .workspaces
        .iter()
        .find(|row| row.id == view_a)
        .expect("mapping during gap");
    assert_eq!(row.output.0, "out-b", "no destructive rollback: {row:?}");
    // Recovery with valid geometry and refusal: coherent rollback.
    let settled = accepted(
        &mut engine,
        &report(
            6,
            6,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "",
            None,
            None,
            vec![
                member_refused("op-11", "win-a", &view_a, 6),
                member_refused("op-11", "win-b", &view_a, 6),
                member_refused("op-11", "win-c", &view_a, 6),
            ],
            vec![],
        ),
    );
    assert!(
        settled.transfers.is_empty(),
        "recovery settles: {:?}",
        settled.transfers
    );
    let row = settled
        .workspaces
        .iter()
        .find(|row| row.id == view_a)
        .expect("mapping restored");
    assert_eq!(row.output.0, "out-a");
    assert_eq!(
        engine.world.layout().tree(&src_key),
        pre_tree.as_ref(),
        "tree preserved through gap"
    );
    assert_eq!(
        engine.world.layout().focus_leaf(&src_key),
        pre_focus.as_ref(),
        "focus preserved"
    );
}

#[test]
fn acknowledged_refusal_recovers_without_attempt_replay() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "win-b",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let view_a = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("view a");
    accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "win-b",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let src_key = crate::session::DomainKey {
        output: OutputId("out-a".to_owned()),
        workspace: crate::directional::WorkspaceId(view_a.clone()),
    };
    let pre_tree = engine.world.layout().tree(&src_key).cloned();
    let pre_focus = engine.world.layout().focus_leaf(&src_key).cloned();
    let pre_ring: Vec<String> = first
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    accepted(
        &mut engine,
        &report(
            4,
            4,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "",
            Some(11),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-a".to_owned()),
                target_output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(view_a.clone()),
            }),
            vec![],
            vec![],
        ),
    );
    // Terminal refusal arrives inside incomplete empty inventory: hold at
    // the target, never rollback from absence.
    let gap = accepted(
        &mut engine,
        &report_with_screens(
            5,
            5,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![],
            "",
            None,
            None,
            vec![
                member_refused("op-11", "win-a", &view_a, 5),
                member_refused("op-11", "win-b", &view_a, 5),
                member_refused("op-11", "win-c", &view_a, 5),
            ],
            vec![],
            false,
            vec![],
        ),
    );
    let flight = gap
        .transfers
        .iter()
        .find(|t| matches!(t.kind, TransferKind::Migration))
        .expect("gap+refusal holds");
    assert!(flight.held, "gap hold persistent: {flight:?}");
    // Acknowledgement: the attempt row drains. Complete readable evidence
    // proves every member still at the original source. The retained
    // terminal outcome must reconcile to a wholly-source rollback with no
    // replay and no fabricated arrival.
    let settled = accepted(
        &mut engine,
        &report(
            7,
            7,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    assert!(
        settled.transfers.is_empty(),
        "acknowledged refusal settles: {:?}",
        settled.transfers
    );
    assert!(
        settled.windows.iter().all(|w| w.frame_operation.is_none()),
        "no replayed operations: {:?}",
        settled.windows
    );
    let source_status = settled
        .scopes
        .iter()
        .find(|s| s.scope.covers_workspace(&OutputId("out-a".into()), &view_a))
        .expect("source scope on rollback reply after ack");
    assert_eq!(
        source_status.authority,
        ScopeAuthority::Controlled,
        "source Controlled after ack: {source_status:?}"
    );
    assert!(
        settled.scopes.iter().all(|s| {
            !matches!(&s.scope, crate::world_report::AuthorityScope::Workspace { output, workspace }
                if output.0 == "out-b" && workspace.0 == view_a)
        }),
        "no stale target scope after ack: {:?}",
        settled.scopes
    );
    for window in ["win-a", "win-b", "win-c"] {
        let row = settled
            .windows
            .iter()
            .find(|row| row.lifetime.0 == window)
            .unwrap_or_else(|| panic!("missing row {window} after ack"));
        assert_eq!(
            (row.output.0.as_str(), row.workspace.as_str()),
            ("out-a", view_a.as_str()),
            "{window} homed at source after ack: {row:?}"
        );
        assert_eq!(
            row.membership_authority,
            ScopeAuthority::Controlled,
            "{window} membership Controlled after ack: {row:?}"
        );
    }
    let row = settled
        .workspaces
        .iter()
        .find(|row| row.id == view_a)
        .expect("mapping restored");
    assert_eq!(row.output.0, "out-a", "rollback after ack: {row:?}");
    let post_ring: Vec<String> = settled
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-a")
        .map(|row| row.id.clone())
        .collect();
    assert_eq!(pre_ring, post_ring, "ring position restored");
    assert_eq!(
        settled
            .outputs
            .iter()
            .find(|row| row.output.0 == "out-a")
            .and_then(|row| row.logical_view.clone())
            .as_deref(),
        Some(view_a.as_str()),
        "source view restored"
    );
    assert_eq!(
        engine.world.layout().tree(&src_key),
        pre_tree.as_ref(),
        "tree/shares preserved"
    );
    assert_eq!(
        engine.world.layout().focus_leaf(&src_key),
        pre_focus.as_ref(),
        "focus leaf preserved"
    );
}

#[test]
fn rejected_logical_supersession_does_not_replay_migration() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "win-b",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let view_a = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("view a");
    let view_b = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-b")
        .and_then(|row| row.logical_view.clone())
        .expect("view b");
    accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "win-b",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    accepted(
        &mut engine,
        &report(
            4,
            4,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "",
            Some(11),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-a".to_owned()),
                target_output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(view_a.clone()),
            }),
            vec![],
            vec![],
        ),
    );
    // V4 rejects the historical logical-selector supersession proof. The
    // incomplete inventory still cannot erase migration state.
    match engine
        .handle_report(
            &report_with_screens(
                5,
                5,
                vec![screen("out-a", 0), screen("out-b", 800)],
                vec![],
                "",
                None,
                None,
                vec![],
                vec![logical_view_attempt(
                    "out-b",
                    &view_a,
                    None,
                    Some(native_ref("out-b", &view_b)),
                    Some(native_ref("out-b", &view_a)),
                )],
                false,
                vec![],
            ),
            &[],
        )
        .0
    {
        WorldOutcome::Rejected { message, .. } => {
            assert_eq!(message, "native-without-capability")
        }
        other => panic!("logical ViewAttempt must reject, got {other:?}"),
    }
    let gap = accepted(
        &mut engine,
        &report_with_screens(
            5,
            5,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![],
            "",
            None,
            None,
            vec![],
            vec![],
            false,
            vec![],
        ),
    );
    let flight = gap
        .transfers
        .iter()
        .find(|t| matches!(t.kind, TransferKind::Migration))
        .expect("gap+supersession holds");
    assert_eq!(
        flight.target_workspace, view_a,
        "migration remains live: {flight:?}"
    );
    // Complete membership observations still identify the source, but no
    // logical selector receipt exists to supersede the native operation.
    let settled = accepted(
        &mut engine,
        &report(
            7,
            7,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    assert!(
        settled
            .transfers
            .iter()
            .any(|transfer| { matches!(transfer.kind, TransferKind::Migration) }),
        "migration remains unresolved without selector proof: {:?}",
        settled.transfers
    );
    assert!(
        settled.windows.iter().all(|w| w.frame_operation.is_none()),
        "no replayed operations: {:?}",
        settled.windows
    );
    assert_eq!(settled.windows.len(), 3, "all members remain represented");
    assert!(settled.workspaces.iter().any(|row| row.id == view_a));
}

#[test]
fn partial_supersession_holds_across_ack_without_replay() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let view_a = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("view a");
    accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "",
            Some(11),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-a".to_owned()),
                target_output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(view_a.clone()),
            }),
            vec![],
            vec![],
        ),
    );
    // One member arrives, one stays, with an ambiguous member attempt:
    // partial hold.
    let partial = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![fact("win-a", "out-b", 800), fact("win-b", "out-a", 100)],
            "",
            None,
            None,
            vec![member_thrown("op-11", "win-b", &view_a, 3)],
            vec![],
        ),
    );
    let flight = partial
        .transfers
        .iter()
        .find(|t| matches!(t.kind, TransferKind::Migration))
        .expect("partial holds");
    assert!(flight.held, "partial supersession holds: {flight:?}");
    // The attempt row drains: the flight stays held with identities
    // preserved and no retry.
    let still = accepted(
        &mut engine,
        &report(
            4,
            4,
            vec![fact("win-a", "out-b", 800), fact("win-b", "out-a", 100)],
            "",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let flight = still
        .transfers
        .iter()
        .find(|t| matches!(t.kind, TransferKind::Migration))
        .expect("stays held after ack disappears");
    assert!(flight.held, "held persists: {flight:?}");
    assert!(
        still.windows.iter().all(|w| w.frame_operation.is_none()),
        "no replayed operations: {:?}",
        still.windows
    );
}

#[test]
fn terminal_then_close_settles_without_attempt_replay() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let view_a = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("view a");
    accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "",
            Some(11),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-a".to_owned()),
                target_output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(view_a.clone()),
            }),
            vec![],
            vec![],
        ),
    );
    // Terminal refusal inside a gap holds narrowly.
    let gap = accepted(
        &mut engine,
        &report_with_screens(
            3,
            3,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![],
            "",
            None,
            None,
            vec![
                member_refused("op-11", "win-a", &view_a, 3),
                member_refused("op-11", "win-b", &view_a, 3),
            ],
            vec![],
            false,
            vec![],
        ),
    );
    assert!(
        gap.transfers
            .iter()
            .any(|t| matches!(t.kind, TransferKind::Migration)),
        "gap holds: {:?}",
        gap.transfers
    );
    // Explicit closes arrive after the attempt row is acknowledged: the
    // fully-closed migration settles without any attempt replay.
    let settled = accepted(
        &mut engine,
        &report_with_screens(
            4,
            4,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![],
            "",
            None,
            None,
            vec![],
            vec![],
            false,
            vec![WindowId("win-a".to_owned()), WindowId("win-b".to_owned())],
        ),
    );
    assert!(
        settled
            .transfers
            .iter()
            .all(|t| !matches!(t.kind, TransferKind::Migration)),
        "closed migration settles after ack: {:?}",
        settled.transfers
    );
}

#[test]
fn possibly_executed_never_rolls_back() {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let view_a = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("view a");
    accepted(
        &mut engine,
        &report(
            2,
            2,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "",
            Some(11),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-a".to_owned()),
                target_output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(view_a.clone()),
            }),
            vec![],
            vec![],
        ),
    );
    let ambiguous = accepted(
        &mut engine,
        &report(
            3,
            3,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "",
            None,
            None,
            vec![
                member_thrown("op-11", "win-a", &view_a, 3),
                member_thrown("op-11", "win-b", &view_a, 3),
                member_thrown("op-11", "win-c", &view_a, 3),
            ],
            vec![],
        ),
    );
    let flight = ambiguous
        .transfers
        .iter()
        .find(|t| matches!(t.kind, TransferKind::Migration))
        .expect("ambiguous holds");
    assert!(flight.held, "possibly-executed holds: {flight:?}");
    let row = ambiguous
        .workspaces
        .iter()
        .find(|row| row.id == view_a)
        .expect("mapping held");
    assert_eq!(row.output.0, "out-b", "no rollback from ambiguity: {row:?}");
    let still = accepted(
        &mut engine,
        &report(
            4,
            4,
            vec![
                fact("win-a", "out-a", 0),
                fact("win-b", "out-a", 100),
                fact("win-c", "out-a", 200),
            ],
            "",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let flight = still
        .transfers
        .iter()
        .find(|t| matches!(t.kind, TransferKind::Migration))
        .expect("stays held after ack");
    assert!(flight.held, "held persists: {flight:?}");
    let row = still
        .workspaces
        .iter()
        .find(|row| row.id == view_a)
        .expect("mapping held");
    assert_eq!(row.output.0, "out-b", "no rollback after ack: {row:?}");
}

#[test]
fn directional_fences_carry_distinct_fixed_reasons() {
    use crate::world_report::{ScreenReport, WindowFact};

    fn screens_two() -> Vec<ScreenReport> {
        vec![screen("out-a", 0), screen("out-b", 800)]
    }

    fn dir_cmd() -> WorldCommand {
        WorldCommand::MigrateDirectional {
            direction: crate::directional::Direction::Right,
        }
    }

    // Seed once for view ids.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![fact("win-a", "out-a", 0)],
            "win-a",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let view_a = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("view a");

    // No adjacent target: eastmost output heading right. The action
    // context stages the out-b foreground so the core resolves the
    // eastmost source with its current view, then refuses topology.
    let east = WorldReportV4 {
        screens: screens_two(),
        windows: vec![fact("win-a", "out-b", 800)],
        focused_global: "win-a".to_owned(),
        foreground_known: true,
        action_foreground: Some(OutputId("out-b".to_owned())),
        action_cached: None,
        action_outputs: vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())],
        primary_output: None,
        held_screens: Vec::new(),
        held_windows: Vec::new(),
        request_seq: 2,
        observation_seq: 2,
        request_id: "req-2".to_owned(),
        command_seq: Some(11),
        command: Some(WorldCommand::MigrateDirectional {
            direction: crate::directional::Direction::Right,
        }),
        inventory_complete: true,
        pointer_activity: None,
        warp_spent: None,
        ..report(2, 2, vec![], "", None, None, vec![], vec![])
    };
    match engine.handle_report(&east, &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    CommandRejectKind::MigrationRefused
                ),
                "eastmost right must refuse no-target"
            );
        }
        (other, _) => panic!("eastmost right must refuse no-target, got {other:?}"),
    }

    // Incomplete inventory.
    let mut inv = report(
        3,
        3,
        vec![fact("win-a", "out-a", 0)],
        "win-a",
        Some(12),
        Some(dir_cmd()),
        vec![],
        vec![],
    );
    inv.inventory_complete = false;
    match engine.handle_report(&inv, &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    CommandRejectKind::MigrationRefused
                ),
                "incomplete inventory must refuse"
            );
        }
        (other, _) => panic!("incomplete inventory must refuse, got {other:?}"),
    }

    // Stale registered cache: a mapped-but-removed source still selects
    // from the retained registry and refuses downstream instead of
    // silently retargeting. The explicit ghost-workspace route is gone:
    // direction-only commands always name the source's current view.
    let mut ghost = report(
        4,
        4,
        vec![fact("win-a", "out-a", 0)],
        "win-a",
        Some(13),
        Some(dir_cmd()),
        vec![],
        vec![],
    );
    ghost.action_outputs.push(OutputId("out-z".to_owned()));
    ghost.action_cached = Some(OutputId("out-z".to_owned()));
    match engine.handle_report(&ghost, &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    CommandRejectKind::MigrationRefused
                ),
                "ghost source must refuse"
            );
        }
        (other, _) => panic!("ghost source must refuse, got {other:?}"),
    }

    // Source unreadable: homed window with no rect.
    let unread = WindowFact {
        rect: None,
        ..fact("win-a", "out-a", 0)
    };
    let bad_src = report(
        5,
        5,
        vec![unread],
        "",
        Some(14),
        Some(dir_cmd()),
        vec![],
        vec![],
    );
    match engine.handle_report(&bad_src, &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    CommandRejectKind::MigrationRefused
                ),
                "unreadable source must refuse"
            );
        }
        (other, _) => panic!("unreadable source must refuse, got {other:?}"),
    }

    // Target incomplete via the named path (directional topology runs
    // first, so an incomplete screen there reads as unreadable topology).
    let mut inc_screens = screens_two();
    inc_screens[1].complete = false;
    let mut tgt = report(
        6,
        6,
        vec![fact("win-a", "out-a", 0)],
        "win-a",
        Some(15),
        Some(WorldCommand::MigrateWorkspace {
            source_output: OutputId("out-a".to_owned()),
            target_output: OutputId("out-b".to_owned()),
            workspace: crate::directional::WorkspaceId(view_a.clone()),
        }),
        vec![],
        vec![],
    );
    tgt.screens = inc_screens.clone();
    match engine.handle_report(&tgt, &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    CommandRejectKind::MigrationRefused
                ),
                "incomplete target must refuse"
            );
        }
        (other, _) => panic!("incomplete target must refuse, got {other:?}"),
    }

    // Directional topology unreadable: incomplete screens clear the
    // retained FULL topology, so the directional layer cannot rank.
    let mut topo = report(
        7,
        7,
        vec![fact("win-a", "out-a", 0)],
        "win-a",
        Some(16),
        Some(dir_cmd()),
        vec![],
        vec![],
    );
    topo.screens = inc_screens;
    match engine.handle_report(&topo, &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    CommandRejectKind::MigrationRefused
                ),
                "unreadable topology must refuse"
            );
        }
        (other, _) => panic!("unreadable topology must refuse, got {other:?}"),
    }

    // Second migrate after a commit resolves the source's current view
    // (the refill workspace), not the moved-away one: the direction-only
    // command cannot name the stale workspace the old explicit legs
    // pinned, so the homed fence never fires here. Flight stays as a
    // defensive fence for retained-but-still-homed states (covered
    // above by the explicit retry).
    let mut flight_engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(
        &mut flight_engine,
        &report(
            1,
            1,
            vec![fact("win-a", "out-a", 0)],
            "win-a",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    accepted(
        &mut flight_engine,
        &report(
            2,
            2,
            vec![fact("win-a", "out-a", 0)],
            "win-a",
            Some(21),
            Some(dir_cmd()),
            vec![],
            vec![],
        ),
    );
    let again = report(
        3,
        3,
        vec![fact("win-a", "out-a", 0)],
        "win-a",
        Some(22),
        Some(dir_cmd()),
        vec![],
        vec![],
    );
    match flight_engine.handle_report(&again, &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            let source = match &settlements[0].disposition {
                crate::world_report::CommandDisposition::Executed(Some(
                    crate::world_report::CommandResult::Migration { source, .. },
                )) => Some(source.clone()),
                _ => None,
            }
            .expect("migration provenance");
            assert_eq!(source.output.0, "out-a", "resolves the live source");
        }
        (other, _) => panic!("second migrate after commit must apply current view, got {other:?}"),
    }
}

#[test]
fn offset_two_output_migration_applies() {
    // Generic y-offset shape (never local specifics): primary plus a
    // narrower x-touching secondary offset in y. Proves offset geometry
    // alone never fences directional migration.
    use crate::directional::OutputId;
    use crate::geometry::Rect;
    use crate::size_hints::WindowSizeHints;
    use crate::world_report::{ScreenReport, WindowFact};

    fn r(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }
    fn scr(output: &str, full: Rect, work: Rect) -> ScreenReport {
        ScreenReport {
            output: OutputId(output.to_owned()),
            full_rect: Some(full),
            work_area: Some(work),
            complete: true,
            scale: 1.0,
            identity: crate::world_report::OutputIdentity::unknown(),
        }
    }
    fn wf(window: &str, output: &str, rect: Rect) -> WindowFact {
        WindowFact {
            window: crate::directional::WindowId(window.to_owned()),
            output: Some(OutputId(output.to_owned())),
            rect: Some(rect),
            fullscreen: Some(false),
            maximized: Some(false),
            sticky: Some(false),
            hints: Some(WindowSizeHints::none()),
            minimized: Some(false),
            native_workspace: crate::world_report::NativeWorkspaceFact::Omitted,
            host_hidden: Some(false),
            privileged: Some(false),
            managed: Some(true),
            accepts_input: Some(true),
            activation_inhibited: Some(false),
            tool_window: Some(false),
            owned: Some(false),
            transient: Some(false),
            modal: Some(false),
            resizable: Some(true),
            above: Some(false),
            below: Some(false),
            owner: None,
            parent: None,
            role: None,
            app_id: None,
            executable: Some("synthetic.exe".to_owned()),
            process_id: Some("foreign-pid".to_owned()),
            class: Some("Synthetic".to_owned()),
            title: None,
            window_type: Some(crate::world_report::WindowType::Normal),
            activation_policy: Some(crate::world_report::ActivationPolicy::Regular),
            layer: Some(0),
            shell_surface: Some(false),
            fullscreen_owner: None,
            fullscreen_exitable: None,
            suppression_available: None,
            visibility: crate::world_report::VisibilityFact {
                visible: Some(true),
                suppression_owned: None,
            },
            detached_surface: None,
            home_seed: None,
        }
    }
    let screens = vec![
        scr("out-a", r(0, 0, 800, 600), r(0, 0, 800, 560)),
        scr("out-b", r(800, 100, 640, 440), r(800, 100, 640, 420)),
    ];
    let wins = || {
        vec![
            wf("m1", "out-a", r(10, 10, 200, 200)),
            wf("m2", "out-a", r(300, 10, 200, 200)),
            wf("m3", "out-a", r(300, 300, 200, 200)),
            wf("n1", "out-b", r(810, 110, 200, 200)),
            wf("n2", "out-b", r(1100, 110, 200, 200)),
        ]
    };
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    accepted(
        &mut engine,
        &WorldReportV4 {
            screens: screens.clone(),
            windows: wins(),
            focused_global: "m1".to_owned(),
            foreground_known: true,
            action_foreground: None,
            action_cached: None,
            action_outputs: Vec::new(),
            request_seq: 1,
            observation_seq: 1,
            request_id: "req-1".to_owned(),
            pointer_activity: None,
            warp_spent: None,
            ..report(1, 1, vec![], "", None, None, vec![], vec![])
        },
    );
    // Offset outputs still resolve the registry-order source with its
    // current view; the strict largest-edge target is unchanged.
    let reply = accepted(
        &mut engine,
        &WorldReportV4 {
            screens: screens.clone(),
            windows: wins(),
            focused_global: "m1".to_owned(),
            foreground_known: true,
            action_foreground: None,
            action_cached: None,
            action_outputs: vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())],
            primary_output: None,
            held_screens: Vec::new(),
            held_windows: Vec::new(),
            request_seq: 2,
            observation_seq: 2,
            request_id: "req-2".to_owned(),
            command_seq: Some(11),
            command: Some(WorldCommand::MigrateDirectional {
                direction: crate::directional::Direction::Right,
            }),
            pointer_activity: None,
            warp_spent: None,
            ..report(2, 2, vec![], "", None, None, vec![], vec![])
        },
    );
    assert!(
        reply
            .transfers
            .iter()
            .any(|t| matches!(t.kind, crate::world_report::TransferKind::Migration)),
        "offset 3+2 must retain migration transfer"
    );
}

#[test]
fn logical_view_attempt_is_rejected_without_losing_migration_membership() {
    // V4 rejects logical selector evidence. The independently observed
    // migration member remains at the source and the migration stays live.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![fact("win-a", "out-a", 0)],
            "",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let view_a = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("view a");
    accepted(
        &mut engine,
        &report(
            4,
            4,
            vec![fact("win-a", "out-a", 0)],
            "",
            Some(11),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-a".to_owned()),
                target_output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(view_a.clone()),
            }),
            vec![],
            vec![],
        ),
    );
    let screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let windows = vec![fact("win-a", "out-a", 0)];
    match engine
        .handle_report(
            &report_with_screens(
                5,
                5,
                screens.clone(),
                windows.clone(),
                "",
                None,
                None,
                vec![],
                vec![logical_view_attempt(
                    "out-b",
                    &view_a,
                    None,
                    Some(native_ref("out-b", &view_a)),
                    None,
                )],
                true,
                vec![],
            ),
            &[],
        )
        .0
    {
        WorldOutcome::Rejected { message, .. } => {
            assert_eq!(message, "native-without-capability")
        }
        other => panic!("logical ViewAttempt must be rejected, got {other:?}"),
    }
    let held = accepted(
        &mut engine,
        &report_with_screens(
            5,
            5,
            screens,
            windows,
            "",
            None,
            None,
            vec![],
            vec![],
            true,
            vec![],
        ),
    );
    assert!(
        held.transfers
            .iter()
            .any(|t| matches!(t.kind, TransferKind::Migration)),
        "rejected selector evidence cannot settle migration: {:?}",
        held.transfers
    );
    assert!(
        held.windows
            .iter()
            .any(|window| window.output.0 == "out-b" && window.workspace == view_a),
        "member remains migration-homed at target: {:?}",
        held.windows
    );
}

#[test]
fn logical_selector_attempt_rejects_while_migration_remains_in_flight() {
    // Logical selector evidence is rejected; independently observed
    // migration membership remains at the target while the flight persists.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![fact("win-a", "out-a", 0)],
            "",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let view_a = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("view a");
    let view_b = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-b")
        .and_then(|row| row.logical_view.clone())
        .expect("view b");
    accepted(
        &mut engine,
        &report(
            4,
            4,
            vec![fact("win-a", "out-a", 0)],
            "",
            Some(11),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-a".to_owned()),
                target_output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(view_a.clone()),
            }),
            vec![],
            vec![],
        ),
    );
    let screens = vec![screen("out-a", 0), screen("out-b", 800)];
    let windows = vec![fact("win-a", "out-a", 0)];
    match engine
        .handle_report(
            &report_with_screens(
                5,
                5,
                screens.clone(),
                windows.clone(),
                "",
                None,
                None,
                vec![],
                vec![logical_view_attempt(
                    "out-b",
                    &view_a,
                    Some(native_ref("out-b", &view_b)),
                    Some(native_ref("out-b", &view_b)),
                    Some(native_ref("out-b", &view_a)),
                )],
                true,
                vec![],
            ),
            &[],
        )
        .0
    {
        WorldOutcome::Rejected { message, .. } => {
            assert_eq!(message, "native-without-capability")
        }
        other => panic!("logical ViewAttempt must be rejected, got {other:?}"),
    }
    let held = accepted(
        &mut engine,
        &report_with_screens(
            5,
            5,
            screens,
            windows,
            "",
            None,
            None,
            vec![],
            vec![],
            true,
            vec![],
        ),
    );
    assert!(
        held.transfers
            .iter()
            .any(|t| matches!(t.kind, TransferKind::Migration)),
        "rejected selector evidence cannot settle migration: {:?}",
        held.transfers
    );
    assert!(
        held.windows
            .iter()
            .any(|window| { window.output.0 == "out-b" && window.workspace == view_a })
    );
}

#[test]
fn arrived_members_retire_parent_without_refill_child_across_ack() {
    // A refused refill is legacy: no refill child exists on the
    // native-free route, so members arriving at the target retires the
    // parent with no echo proof, and the ack stays retired. The spent
    // view-phase fence is unneeded: there is no refill flight to defend.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let view_a = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("view a");
    accepted(
        &mut engine,
        &report(
            4,
            4,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "",
            Some(11),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-a".to_owned()),
                target_output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(view_a.clone()),
            }),
            vec![],
            vec![],
        ),
    );
    // Members arrive at the target but the source refill is refused: the
    // child stays, the parent holds.
    let refused = accepted(
        &mut engine,
        &report_with_screens(
            5,
            5,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![fact("win-a", "out-b", 800), fact("win-b", "out-b", 900)],
            "",
            None,
            None,
            vec![],
            vec![],
            true,
            vec![],
        ),
    );
    let parent_gone = refused
        .transfers
        .iter()
        .all(|t| !matches!(t.kind, TransferKind::Migration));
    assert!(
        parent_gone,
        "arrival retires the parent with no refill leg: {:?}",
        refused.transfers
    );
    assert!(
        refused
            .transfers
            .iter()
            .all(|t| !matches!(t.kind, TransferKind::View) && t.parent.is_none()),
        "no refill child ever exists: {:?}",
        refused.transfers
    );
    // Ack/gap with no new attempt: still retired, never resurrected.
    let acked = accepted(
        &mut engine,
        &report(
            6,
            6,
            vec![fact("win-a", "out-b", 800), fact("win-b", "out-b", 900)],
            "",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    assert!(
        acked.transfers.is_empty(),
        "retired parent stays retired across ack: {:?}",
        acked.transfers
    );
}

#[test]
fn logical_refill_selector_attempt_is_rejected_and_migration_already_retired() {
    // Logical selector receipts cannot settle a host-free v4 migration,
    // and there is no refill leg to defend: independent member arrival
    // already retired the parent, so the invalid proof changes nothing.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let first = accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let view_a = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("view a");
    let reply = accepted(
        &mut engine,
        &report(
            4,
            4,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "",
            Some(11),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-a".to_owned()),
                target_output: OutputId("out-b".to_owned()),
                workspace: crate::directional::WorkspaceId(view_a.clone()),
            }),
            vec![],
            vec![],
        ),
    );
    let refill_op = "op-refill-probe".to_owned();
    // No refill child exists on the native-free route; the source view
    // rides the commit reply instead.
    assert!(
        reply
            .transfers
            .iter()
            .all(|t| !matches!(t.kind, TransferKind::View) && t.parent.is_none()),
        "no refill child: {:?}",
        reply.transfers
    );
    let refill_ws = reply
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("source view");
    // Members arrive: the parent retires with no echo proof.
    let refused = accepted(
        &mut engine,
        &report_with_screens(
            5,
            5,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![fact("win-a", "out-b", 800), fact("win-b", "out-b", 900)],
            "",
            None,
            None,
            vec![],
            vec![],
            true,
            vec![],
        ),
    );
    // Members arrive: the parent retires with no echo proof, and the
    // ack stays retired.
    assert!(
        refused.transfers.is_empty(),
        "arrival retires the parent: {:?}",
        refused.transfers
    );
    let acked = accepted(
        &mut engine,
        &report(
            6,
            6,
            vec![fact("win-a", "out-b", 800), fact("win-b", "out-b", 900)],
            "",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    assert!(
        acked.transfers.is_empty(),
        "retired parent stays retired: {:?}",
        acked.transfers
    );
    // Single-spare entailment: the source ring holds the refill view
    // with no third row beyond the refill and the refused preimage.
    let ring_a = engine.logical_ring("out-a");
    assert!(
        ring_a.contains(&refill_ws),
        "refill view stays known: {ring_a:?}"
    );
    assert!(
        ring_a.iter().all(|id| id == &refill_ws || id == &view_a),
        "no third source row under the single spare: {ring_a:?}"
    );
    // The former logical-selector refusal proof is invalid in v4.
    // v4 carries no view-echo lane; the adapter echoes here were inert
    // (native-free engines never stage or consult the views lane), so
    // the v4 port observes the same facts with an empty lane.
    let external = report_with_screens(
        7,
        7,
        vec![screen("out-a", 0), screen("out-b", 800)],
        vec![fact("win-a", "out-b", 800), fact("win-b", "out-b", 900)],
        "",
        None,
        None,
        vec![],
        vec![],
        true,
        vec![],
    );
    let mut invalid = external.clone();
    invalid.view_attempts.push(ViewAttempt {
        operation_id: refill_op.clone(),
        target_output: OutputId("out-a".to_owned()),
        target_workspace: refill_ws.clone(),
        disposition: FrameSetter::Refused,
        pre: Some(native_ref("out-a", &view_a)),
        post: Some(native_ref("out-a", &view_a)),
        baseline: Some(native_ref("out-a", &refill_ws)),
        attempt_ms: 7,
        post_member: None,
    });
    match engine.handle_report(&invalid, &[]).0 {
        WorldOutcome::Rejected { message, .. } => {
            assert_eq!(message, "native-without-capability")
        }
        other => panic!("logical ViewAttempt must reject, got {other:?}"),
    }
    let settled = accepted(&mut engine, &external);
    assert!(
        settled.transfers.is_empty(),
        "nothing retained after the external move: {:?} (ring={ring_a:?} refill={refill_ws:?} pre={view_a:?})",
        settled.transfers
    );
    assert_eq!(
        settled.windows.len(),
        2,
        "both migrated members remain represented"
    );
}

#[test]
fn migrate_directional_resolves_action_context_without_adapter_preselect() {
    // Seed one window per output; views name the live workspace per wire.
    fn seeded() -> (WorldEngine, String, String) {
        let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
        let first = accepted(
            &mut engine,
            &report(
                1,
                1,
                vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
                "win-a",
                None,
                None,
                vec![],
                vec![],
            ),
        );
        let view = |output: &str| {
            first
                .outputs
                .iter()
                .find(|row| row.output.0 == output)
                .and_then(|row| row.logical_view.clone())
                .unwrap_or_else(|| panic!("view {output}"))
        };
        (engine, view("out-a"), view("out-b"))
    }
    fn registry(outputs: &[&str]) -> Vec<OutputId> {
        outputs
            .iter()
            .map(|out| OutputId((*out).to_owned()))
            .collect()
    }
    #[allow(clippy::too_many_arguments)]
    fn context_cmd(
        seq: u64,
        outputs: Vec<OutputId>,
        foreground: Option<&str>,
        cursor: Option<(i32, i32)>,
        cached: Option<&str>,
        direction: &str,
    ) -> WorldReportV4 {
        WorldReportV4 {
            cursor,
            action_foreground: foreground.map(|out| OutputId(out.to_owned())),
            action_cached: cached.map(|out| OutputId(out.to_owned())),
            action_outputs: outputs,
            request_seq: seq,
            observation_seq: seq,
            request_id: format!("req-{seq}"),
            command_seq: Some(10 + seq),
            command: Some(WorldCommand::MigrateDirectional {
                direction: crate::directional::Direction::parse_wire(direction).expect("direction"),
            }),
            pointer_activity: None,
            warp_spent: None,
            ..report(
                seq,
                seq,
                vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
                "win-a",
                None,
                None,
                vec![],
                vec![],
            )
        }
    }
    fn migrated(reply: &crate::world_report::WorldReplyV4) -> (String, String) {
        let transfer = reply
            .transfers
            .iter()
            .find(|t| matches!(t.kind, TransferKind::Migration))
            .expect("migration retained");
        (
            transfer.target_output.0.clone(),
            transfer.target_workspace.clone(),
        )
    }
    let live = || registry(&["out-a", "out-b"]);
    // Pointer leg beats the cache: cursor on out-b resolves the out-b
    // source even while the cache still names live out-a.
    let (mut engine, _, view_b) = seeded();
    let reply = accepted(
        &mut engine,
        &context_cmd(2, live(), None, Some((810, 10)), Some("out-a"), "left"),
    );
    assert_eq!(migrated(&reply), ("out-a".to_owned(), view_b.clone()));
    // Foreground beats a disagreeing pointer: the out-a source migrates
    // right even with the cursor on out-b.
    let (mut engine, view_a, _) = seeded();
    let reply = accepted(
        &mut engine,
        &context_cmd(
            2,
            live(),
            Some("out-a"),
            Some((810, 10)),
            Some("out-b"),
            "right",
        ),
    );
    assert_eq!(migrated(&reply), ("out-b".to_owned(), view_a.clone()));
    // Cache leg carries an absent pointer: no foreground, no cursor, the
    // cached out-b source migrates left.
    let (mut engine, _, view_b) = seeded();
    let reply = accepted(
        &mut engine,
        &context_cmd(2, live(), None, None, Some("out-b"), "left"),
    );
    assert_eq!(migrated(&reply), ("out-a".to_owned(), view_b.clone()));
    // Registry order is the last leg: no facts at all resolves the first
    // registry entry out-a, which migrates right.
    let (mut engine, view_a, _) = seeded();
    let reply = accepted(
        &mut engine,
        &context_cmd(2, live(), None, None, None, "right"),
    );
    assert_eq!(migrated(&reply), ("out-b".to_owned(), view_a.clone()));
    // Unknown foreground and an outside pointer never invent: they fall
    // through to the cache, then to registry order.
    let (mut engine, view_a, _) = seeded();
    let reply = accepted(
        &mut engine,
        &context_cmd(2, live(), Some("gone"), Some((5000, 5000)), None, "right"),
    );
    assert_eq!(migrated(&reply), ("out-b".to_owned(), view_a.clone()));
    // A cached output outside the known registry never selects: it falls
    // through to registry order (the adapter sends `None` for unmapped
    // caches, so only registry filtering can observe this).
    let (mut engine, view_a, _) = seeded();
    let reply = accepted(
        &mut engine,
        &context_cmd(2, live(), None, None, Some("gone"), "right"),
    );
    assert_eq!(migrated(&reply), ("out-b".to_owned(), view_a.clone()));
    // A stale-but-registered cache still selects and refuses downstream
    // instead of silently retargeting live state.
    let (mut engine, _, _) = seeded();
    match engine.handle_report(
        &context_cmd(
            2,
            registry(&["out-a", "out-b", "out-z"]),
            None,
            None,
            Some("out-z"),
            "right",
        ),
        &[],
    ) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    CommandRejectKind::MigrationRefused
                ),
                "stale cache must refuse the source"
            );
        }
        (other, _) => panic!("stale cache must refuse the source, got {other:?}"),
    }
    // No known registry at all refuses without inventing focus. The
    // struct-update base carries a registry, so clear it explicitly:
    // empty screens plus an empty registry resolve nothing.
    let (mut engine, _, _) = seeded();
    let empty = WorldReportV4 {
        screens: vec![],
        windows: vec![],
        focused_global: String::new(),
        foreground_known: false,
        action_foreground: None,
        action_cached: None,
        action_outputs: vec![],
        request_seq: 2,
        observation_seq: 2,
        request_id: "req-2".to_owned(),
        command_seq: Some(12),
        command: Some(WorldCommand::MigrateDirectional {
            direction: crate::directional::Direction::Right,
        }),
        pointer_activity: None,
        warp_spent: None,
        ..report(2, 2, vec![], "", None, None, vec![], vec![])
    };
    match engine.handle_report(&empty, &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    CommandRejectKind::MigrationRefused
                ),
                "empty registry must refuse the source"
            );
        }
        (other, _) => panic!("empty registry must refuse the source, got {other:?}"),
    }
}

#[test]
fn migrate_directional_freezes_source_view_pre_observation() {
    // The direction-only source (output plus its current view) freezes at
    // accepted-run entry (`freeze_command_sources`), before staging can converge views or settle
    // rehoming: first-tick unbootstrapped migration refuses like the old
    // pre-tick logical_view lookup, while the same command after a prior
    // observation applies.
    // Fresh engine, no prior observation: no retained view exists, so the
    // frozen source is unknown and the command refuses without mutation.
    let mut fresh = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("valid generation");
    let unbootstrapped = WorldReportV4 {
        request_seq: 1,
        observation_seq: 1,
        request_id: "req-1".to_owned(),
        command_seq: Some(11),
        command: Some(WorldCommand::MigrateDirectional {
            direction: crate::directional::Direction::Right,
        }),
        pointer_activity: None,
        warp_spent: None,
        ..report(1, 1, vec![], "", None, None, vec![], vec![])
    };
    match fresh.handle_report(&unbootstrapped, &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    CommandRejectKind::MigrationRefused
                ),
                "unbootstrapped migration must refuse"
            );
        }
        (other, _) => panic!("unbootstrapped migration must refuse, got {other:?}"),
    }
    // The same command after a prior observation applies: the retained
    // view resolves the frozen source.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("valid generation");
    accepted(
        &mut engine,
        &report(
            1,
            1,
            vec![fact("win-a", "out-a", 0)],
            "win-a",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let reply = accepted(
        &mut engine,
        &WorldReportV4 {
            request_seq: 2,
            observation_seq: 2,
            request_id: "req-2".to_owned(),
            command_seq: Some(12),
            command: Some(WorldCommand::MigrateDirectional {
                direction: crate::directional::Direction::Right,
            }),
            pointer_activity: None,
            warp_spent: None,
            ..report(
                2,
                2,
                vec![fact("win-a", "out-a", 0)],
                "win-a",
                None,
                None,
                vec![],
                vec![],
            )
        },
    );
    assert!(
        reply
            .transfers
            .iter()
            .any(|t| matches!(t.kind, TransferKind::Migration)),
        "retained view applies: {:?}",
        reply.transfers
    );
}

#[test]
fn migrate_directional_ignores_same_report_view_creation() {
    // A newly appearing screen must not supply the migration source view:
    // the frozen source predates staging, so the unknown pre-observation
    // view refuses instead of migrating the newly converged workspace.
    // A follow-up report with the now-retained view applies.
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("valid generation");
    accepted(
        &mut engine,
        &report_with_screens(
            1,
            1,
            vec![screen("out-a", 0)],
            vec![fact("win-a", "out-a", 0)],
            "",
            None,
            None,
            vec![],
            vec![],
            true,
            vec![],
        ),
    );
    let hotplug = WorldReportV4 {
        screens: vec![screen("out-a", 0), screen("out-b", 800)],
        cursor: Some((900, 10)),
        action_outputs: vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())],
        primary_output: None,
        held_screens: Vec::new(),
        held_windows: Vec::new(),
        request_seq: 2,
        observation_seq: 2,
        request_id: "req-2".to_owned(),
        command_seq: Some(12),
        command: Some(WorldCommand::MigrateDirectional {
            direction: crate::directional::Direction::Left,
        }),
        pointer_activity: None,
        warp_spent: None,
        ..report(
            2,
            2,
            vec![fact("win-a", "out-a", 0)],
            "",
            None,
            None,
            vec![],
            vec![],
        )
    };
    match engine.handle_report(&hotplug, &[]) {
        (WorldOutcome::Accepted(_), settlements) => {
            assert_eq!(settlements.len(), 1);
            assert_eq!(
                settlements[0].disposition,
                crate::world_report::CommandDisposition::Refused(
                    CommandRejectKind::MigrationRefused
                ),
                "hotplug source must refuse without a pre-observation view"
            );
        }
        (other, _) => {
            panic!("hotplug source must refuse without a pre-observation view, got {other:?}")
        }
    }
    // The observation-only catch-up retains the new screen's view, so the
    // same context on the next report applies instead of refusing.
    accepted(
        &mut engine,
        &report_with_screens(
            3,
            3,
            vec![screen("out-a", 0), screen("out-b", 800)],
            vec![fact("win-a", "out-a", 0)],
            "",
            None,
            None,
            vec![],
            vec![],
            true,
            vec![],
        ),
    );
    let (reply, settlements) = accepted_with_settlements(
        &mut engine,
        &WorldReportV4 {
            screens: vec![screen("out-a", 0), screen("out-b", 800)],
            cursor: Some((900, 10)),
            action_outputs: vec![OutputId("out-a".to_owned()), OutputId("out-b".to_owned())],
            primary_output: None,
            held_screens: Vec::new(),
            held_windows: Vec::new(),
            request_seq: 4,
            observation_seq: 4,
            request_id: "req-4".to_owned(),
            command_seq: Some(14),
            command: Some(WorldCommand::MigrateDirectional {
                direction: crate::directional::Direction::Left,
            }),
            pointer_activity: None,
            warp_spent: None,
            ..report(
                4,
                4,
                vec![fact("win-a", "out-a", 0)],
                "",
                None,
                None,
                vec![],
                vec![],
            )
        },
    );
    // The empty directional move commits (Migration provenance in the
    // command result) but retains no flight: zero members means zero
    // membership to await, so the issuing reply carries no Migration
    // transfer.
    assert_eq!(settlements.len(), 1);
    let target = match &settlements[0].disposition {
        crate::world_report::CommandDisposition::Executed(Some(CommandResult::Migration {
            target,
            ..
        })) => target.clone(),
        other => panic!("migration applies once the view is retained: {:?}", other),
    };
    assert_eq!(target.output.0, "out-a");
    assert!(
        reply
            .transfers
            .iter()
            .all(|t| !matches!(t.kind, TransferKind::Migration)),
        "empty directional retains no flight: {:?}",
        reply.transfers
    );
}

// ---------------------------------------------------------------------------
// Host-owned migration settlement and the active-output slot: a settled
// migration whose known foreground is a member latches the target
// output directly at settlement (no PendingFocus, no extra candidate
// slot). Refusal, a non-member foreground, and a newer focus command
// before settlement must not latch the target.
// ---------------------------------------------------------------------------

fn host_native_rows() -> Vec<crate::world_report::NativeObservation> {
    [
        ("out-a", ["native-a-0", "native-a-1"], "native-a-0"),
        ("out-b", ["native-b-0", "native-b-1"], "native-b-0"),
    ]
    .into_iter()
    .map(
        |(output, order, current)| crate::world_report::NativeObservation {
            output: OutputId(output.to_owned()),
            native_order: order.into_iter().map(str::to_owned).collect(),
            current_native: Some(current.to_owned()),
            occupancy: order
                .into_iter()
                .map(|native| crate::world_report::NativeOccupancy {
                    native: native.to_owned(),
                    count: None,
                })
                .collect(),
            current_known: true,
            detached_current: None,
        },
    )
    .collect()
}

fn host_fact(window: &str, output: &str, x: i32, native: &str) -> WindowFact {
    WindowFact {
        native_workspace: crate::world_report::NativeWorkspaceFact::Value(native.to_owned()),
        ..fact(window, output, x)
    }
}

fn host_report(
    seq: u64,
    windows: Vec<WindowFact>,
    focused: &str,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
    attempts: Vec<MemberAttempt>,
) -> WorldReportV4 {
    let mut report = report(
        seq,
        seq,
        windows,
        focused,
        command_seq,
        command,
        attempts,
        vec![],
    );
    report.native = host_native_rows();
    report
}

/// Seeds win-a on out-a's shown desktop (the migration member) and
/// win-c on out-b, then commits migration of out-a's shown workspace
/// to out-b (op-11). Returns the engine, the shown logical id, and the
/// native creation operation the migration desires on out-b. No focus
/// command has run, so no `PendingFocus` exists.
fn host_owned_migration_committed() -> (WorldEngine, String, String) {
    let mut engine = WorldEngine::new_test_host_owned("gen-1", "adapter-1").expect("generation");
    let windows = || {
        vec![
            host_fact("win-a", "out-a", 0, "native-a-0"),
            host_fact("win-c", "out-b", 800, "native-b-0"),
        ]
    };
    let mut first = host_report(1, windows(), "win-a", None, None, vec![]);
    first.cursor = Some((10, 10));
    let first = accepted(&mut engine, &first);
    let view_a = first
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("view a");
    accepted(
        &mut engine,
        &host_report(2, windows(), "win-a", None, None, vec![]),
    );
    let migrated = accepted(
        &mut engine,
        &host_report(
            3,
            windows(),
            "win-a",
            Some(11),
            Some(WorldCommand::MigrateWorkspace {
                source_output: OutputId("out-a".to_owned()),
                target_output: OutputId("out-b".to_owned()),
                workspace: WorkspaceId(view_a.clone()),
            }),
            vec![],
        ),
    );
    assert!(
        migrated
            .transfers
            .iter()
            .any(|t| t.operation_id == "op-11" && matches!(t.kind, TransferKind::Migration)),
        "setup: migration flight committed: {:?}",
        migrated.transfers
    );
    let creation_op = migrated
        .native_creations
        .iter()
        .find(|d| d.logical_workspace == view_a && d.target_output.0 == "out-b")
        .map(|d| d.operation_id.clone())
        .expect("setup: migrated backing desired on out-b");
    assert!(
        engine.world.focus.pending_focus.is_none(),
        "setup: no PendingFocus before settlement"
    );
    (engine, view_a, creation_op)
}

fn host_refused_attempt(op: &str, window: &str, target_ws: &str) -> MemberAttempt {
    MemberAttempt {
        operation_id: op.to_owned(),
        window: WindowId(window.to_owned()),
        target_output: OutputId("out-b".to_owned()),
        target_workspace: target_ws.to_owned(),
        disposition: FrameSetter::Refused.into(),
        pre: Some(WorkspaceRef::Native {
            output: OutputId("out-a".to_owned()),
            workspace: crate::ids::NativeWorkspaceId::parse("native-a-0").expect("native id"),
        }),
        post: Some(WorkspaceRef::Native {
            output: OutputId("out-a".to_owned()),
            workspace: crate::ids::NativeWorkspaceId::parse("native-a-0").expect("native id"),
        }),
        attempt_ms: 3,
    }
}

const LATE_NATIVE: &str = "late-native-1";

fn host_migration_settled(
    engine: &mut WorldEngine,
    view_a: &str,
    creation_op: &str,
    arrived: bool,
    focused: &str,
) {
    let settle = if arrived {
        let mut report = host_report(
            4,
            vec![
                host_fact("win-a", "out-b", 800, LATE_NATIVE),
                host_fact("win-c", "out-b", 900, "native-b-0"),
            ],
            focused,
            None,
            None,
            vec![],
        );
        report.native = vec![
            crate::world_report::NativeObservation {
                output: OutputId("out-a".to_owned()),
                native_order: vec!["native-a-1".to_owned()],
                current_native: Some("native-a-1".to_owned()),
                occupancy: vec![crate::world_report::NativeOccupancy {
                    native: "native-a-1".to_owned(),
                    count: None,
                }],
                current_known: true,
                detached_current: None,
            },
            crate::world_report::NativeObservation {
                output: OutputId("out-b".to_owned()),
                native_order: vec!["native-b-0".to_owned(), LATE_NATIVE.to_owned()],
                current_native: Some(LATE_NATIVE.to_owned()),
                occupancy: vec![
                    crate::world_report::NativeOccupancy {
                        native: "native-b-0".to_owned(),
                        count: None,
                    },
                    crate::world_report::NativeOccupancy {
                        native: LATE_NATIVE.to_owned(),
                        count: None,
                    },
                ],
                current_known: true,
                detached_current: None,
            },
        ];
        report.creation_attempts = vec![crate::world_report::NativeCreationAttempt {
            operation_id: creation_op.to_owned(),
            logical_workspace: view_a.to_owned(),
            target_output: OutputId("out-b".to_owned()),
            setter: FrameSetter::Accepted,
            order_before: vec!["native-b-0".to_owned()],
            order_after: vec!["native-b-0".to_owned(), LATE_NATIVE.to_owned()],
            created_native: Some(LATE_NATIVE.to_owned()),
            attempt_ms: 5,
        }];
        report
    } else {
        host_report(
            4,
            vec![
                host_fact("win-a", "out-a", 0, "native-a-0"),
                host_fact("win-c", "out-b", 800, "native-b-0"),
            ],
            focused,
            None,
            None,
            vec![host_refused_attempt("op-11", "win-a", view_a)],
        )
    };
    let reply = accepted(engine, &settle);
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .all(|flight| flight.target.operation_id != "op-11"),
        "setup: migration flight settled: {:?}",
        reply.transfers
    );
}

#[test]
fn host_owned_migration_confirmed_member_foreground_latches_target() {
    let (mut engine, view_a, creation_op) = host_owned_migration_committed();
    host_migration_settled(&mut engine, &view_a, &creation_op, true, "win-a");
    assert_eq!(
        engine.world.focus.active_output,
        Some(OutputId("out-b".to_owned())),
        "confirmed host-owned migration with member foreground must latch out-b at settlement"
    );
    assert!(
        engine.world.focus.pending_active_candidate.is_none(),
        "the settled slot latches directly, no additional candidate slot"
    );
}

#[test]
fn host_owned_migration_native_refusal_keeps_source_latch() {
    let (mut engine, view_a, creation_op) = host_owned_migration_committed();
    host_migration_settled(&mut engine, &view_a, &creation_op, false, "win-a");
    assert_ne!(
        engine.world.focus.active_output,
        Some(OutputId("out-b".to_owned())),
        "a refused migration must not latch the target output"
    );
}

#[test]
fn host_owned_migration_foreground_not_member_does_not_latch() {
    let (mut engine, view_a, creation_op) = host_owned_migration_committed();
    host_migration_settled(&mut engine, &view_a, &creation_op, true, "win-c");
    assert_ne!(
        engine.world.focus.active_output,
        Some(OutputId("out-b".to_owned())),
        "known foreground outside the migration members must not latch the target"
    );
}

#[test]
fn host_owned_migration_newer_focus_command_before_settlement_wins() {
    let (mut engine, view_a, creation_op) = host_owned_migration_committed();
    // A newer explicit focus command lands before the migration
    // settles: settlement must not latch the target over it.
    accepted(
        &mut engine,
        &host_report(
            4,
            vec![
                host_fact("win-a", "out-a", 0, "native-a-0"),
                host_fact("win-c", "out-b", 800, "native-b-0"),
            ],
            "win-a",
            Some(12),
            Some(WorldCommand::Focus {
                window: crate::directional::WindowSubject::Window(WindowId("win-c".to_owned())),
            }),
            vec![],
        ),
    );
    assert!(
        engine.world.focus.pending_focus.is_some(),
        "setup: the newer focus command left a pending focus before settlement"
    );
    let mut settle = host_report(
        5,
        vec![
            host_fact("win-a", "out-b", 800, LATE_NATIVE),
            host_fact("win-c", "out-b", 900, "native-b-0"),
        ],
        "win-a",
        None,
        None,
        vec![],
    );
    settle.native = vec![
        crate::world_report::NativeObservation {
            output: OutputId("out-a".to_owned()),
            native_order: vec!["native-a-1".to_owned()],
            current_native: Some("native-a-1".to_owned()),
            occupancy: vec![crate::world_report::NativeOccupancy {
                native: "native-a-1".to_owned(),
                count: None,
            }],
            current_known: true,
            detached_current: None,
        },
        crate::world_report::NativeObservation {
            output: OutputId("out-b".to_owned()),
            native_order: vec!["native-b-0".to_owned(), LATE_NATIVE.to_owned()],
            current_native: Some(LATE_NATIVE.to_owned()),
            occupancy: vec![
                crate::world_report::NativeOccupancy {
                    native: "native-b-0".to_owned(),
                    count: None,
                },
                crate::world_report::NativeOccupancy {
                    native: LATE_NATIVE.to_owned(),
                    count: None,
                },
            ],
            current_known: true,
            detached_current: None,
        },
    ];
    settle.creation_attempts = vec![crate::world_report::NativeCreationAttempt {
        operation_id: creation_op.clone(),
        logical_workspace: view_a.clone(),
        target_output: OutputId("out-b".to_owned()),
        setter: FrameSetter::Accepted,
        order_before: vec!["native-b-0".to_owned()],
        order_after: vec!["native-b-0".to_owned(), LATE_NATIVE.to_owned()],
        created_native: Some(LATE_NATIVE.to_owned()),
        attempt_ms: 5,
    }];
    let reply = accepted(&mut engine, &settle);
    assert!(
        engine
            .world
            .settlement
            .retained
            .iter()
            .all(|flight| flight.target.operation_id != "op-11"),
        "setup: migration flight settled despite the newer focus command: {:?}",
        reply.transfers
    );
    assert_ne!(
        engine.world.focus.active_output,
        Some(OutputId("out-b".to_owned())),
        "a newer focus command before settlement must win over the migration latch"
    );
}

// ---------------------------------------------------------------------------
// Host-owned overlap: a newer whole-workspace leg supersedes only the
// moved workspace's earlier leg. A late correlated refusal (and view
// evidence) for the predecessor is fenced and must not roll the
// survivor back; the survivor (successor) rolls back only when every
// live member refuses while physically at its real logical source,
// and otherwise holds its live target with no new calls.
// ---------------------------------------------------------------------------

fn host_overlap_engine() -> WorldEngine {
    WorldEngine::new_test_bound_with_initial_settings(
        "gen-1",
        "adapter-1",
        crate::connection::HostCapabilities {
            host_owned: true,
            native_sticky: true,
            maximize: true,
            ..Default::default()
        },
        vec![(
            "mode".to_owned(),
            crate::connection::RawSettingValue::String("global-unique".to_owned()),
        )],
    )
    .expect("generation")
}

fn host_overlap_native_row(
    output: &str,
    current: &str,
    bound_b9: bool,
) -> crate::world_report::NativeObservation {
    let prefix = output.rsplit('-').next().expect("output suffix");
    let mut natives = vec![format!("native-{prefix}-0"), format!("native-{prefix}-1")];
    if bound_b9 && output == "out-b" {
        natives.push("native-b-9".to_owned());
    }
    crate::world_report::NativeObservation {
        output: OutputId(output.to_owned()),
        native_order: natives.clone(),
        current_native: Some(current.to_owned()),
        occupancy: natives
            .into_iter()
            .map(|native| crate::world_report::NativeOccupancy {
                native,
                count: None,
            })
            .collect(),
        current_known: true,
        detached_current: None,
    }
}

#[allow(clippy::too_many_arguments)]
fn host_overlap_report(
    seq: u64,
    windows: Vec<WindowFact>,
    focused: &str,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
    member_attempts: Vec<MemberAttempt>,
    view_attempts: Vec<ViewAttempt>,
) -> WorldReportV4 {
    host_overlap_report_ex(
        seq,
        windows,
        focused,
        command_seq,
        command,
        member_attempts,
        view_attempts,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
fn host_overlap_report_ex(
    seq: u64,
    windows: Vec<WindowFact>,
    focused: &str,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
    member_attempts: Vec<MemberAttempt>,
    view_attempts: Vec<ViewAttempt>,
    bound_b9: bool,
) -> WorldReportV4 {
    let mut report = report_with_screens(
        seq,
        seq,
        vec![
            screen("out-a", 0),
            screen("out-b", 800),
            screen("out-c", 1600),
        ],
        windows,
        focused,
        command_seq,
        command,
        member_attempts,
        view_attempts,
        true,
        vec![],
    );
    report.action_outputs = vec![
        OutputId("out-a".to_owned()),
        OutputId("out-b".to_owned()),
        OutputId("out-c".to_owned()),
    ];
    report.native = vec![
        host_overlap_native_row("out-a", "native-a-0", false),
        host_overlap_native_row("out-b", "native-b-0", bound_b9),
        host_overlap_native_row("out-c", "native-c-0", false),
    ];
    report
}

fn host_overlap_windows_at_a() -> Vec<WindowFact> {
    vec![
        host_fact("win-a", "out-a", 0, "native-a-0"),
        host_fact("win-b", "out-b", 800, "native-b-0"),
        host_fact("win-c", "out-c", 1600, "native-c-0"),
    ]
}

fn host_overlap_windows_at_b() -> Vec<WindowFact> {
    vec![
        host_fact("win-a", "out-b", 800, "native-b-9"),
        host_fact("win-b", "out-b", 900, "native-b-0"),
        host_fact("win-c", "out-c", 1600, "native-c-0"),
    ]
}

fn host_overlap_view(reply: &crate::world_report::WorldReplyV4, output: &str) -> Option<String> {
    reply
        .outputs
        .iter()
        .find(|row| row.output.0 == output)
        .and_then(|row| row.logical_view.clone())
}

fn host_overlap_ring(reply: &crate::world_report::WorldReplyV4, output: &str) -> Vec<String> {
    let mut rows: Vec<_> = reply
        .workspaces
        .iter()
        .filter(|row| row.output.0 == output)
        .collect();
    rows.sort_by_key(|row| row.order);
    rows.iter().map(|row| row.id.clone()).collect()
}

fn host_overlap_home(
    reply: &crate::world_report::WorldReplyV4,
    window: &str,
    output: &str,
    workspace: &str,
) {
    let mut rows = reply.windows.iter().filter(|row| row.lifetime.0 == window);
    let row = rows.next().expect(window);
    assert!(rows.next().is_none(), "{window}: duplicate rows {row:?}");
    assert_eq!(
        (row.output.0.as_str(), row.workspace.as_str()),
        (output, workspace),
        "{row:?}"
    );
    assert!(row.allocation.is_some(), "{row:?}");
    assert!(
        host_overlap_ring(reply, output).contains(&workspace.to_owned()),
        "{row:?} ring={:?}",
        host_overlap_ring(reply, output)
    );
}

fn host_overlap_member(
    op: &str,
    window: &str,
    target_output: &str,
    target_ws: &str,
    source_output: &str,
    source_native: &str,
) -> MemberAttempt {
    let source = WorkspaceRef::Native {
        output: OutputId(source_output.to_owned()),
        workspace: crate::ids::NativeWorkspaceId::parse(source_native).expect("native id"),
    };
    MemberAttempt {
        operation_id: op.to_owned(),
        window: WindowId(window.to_owned()),
        target_output: OutputId(target_output.to_owned()),
        target_workspace: target_ws.to_owned(),
        disposition: FrameSetter::Refused.into(),
        pre: Some(source.clone()),
        post: Some(source),
        attempt_ms: 5,
    }
}

fn host_overlap_view_attempt(op: &str, output: &str, ws: &str, native: &str) -> ViewAttempt {
    let desk = native_ref(output, native);
    ViewAttempt {
        operation_id: op.to_owned(),
        target_output: OutputId(output.to_owned()),
        target_workspace: ws.to_owned(),
        disposition: FrameSetter::Refused,
        pre: Some(desk.clone()),
        post: Some(desk.clone()),
        baseline: Some(desk),
        attempt_ms: 5,
        post_member: None,
    }
}

fn host_overlap_op(reply: &crate::world_report::WorldReplyV4, workspace: &str) -> String {
    reply
        .transfers
        .iter()
        .filter(|t| matches!(t.kind, TransferKind::Migration) && t.target_workspace == workspace)
        .map(|t| t.operation_id.clone())
        .next()
        .unwrap_or_else(|| panic!("no migration flight for {workspace}: {:?}", reply.transfers))
}

fn host_overlap_swap_command(output: &str, workspace: &str) -> WorldCommand {
    WorldCommand::SelectWorkspace {
        output: OutputId(output.to_owned()),
        workspace: WorkspaceId(workspace.to_owned()),
    }
}

fn host_overlap_migrate(source: &str, target: &str, workspace: &str) -> WorldCommand {
    WorldCommand::MigrateWorkspace {
        source_output: OutputId(source.to_owned()),
        target_output: OutputId(target.to_owned()),
        workspace: WorkspaceId(workspace.to_owned()),
    }
}

/// Host-owned three-output overlap scene: workspace `a` (win-a,
/// physically on out-a) gets a first leg A->B (migration) or A<->B
/// (global-unique swap, op-22), then a newer leg B->C (migration)
/// or B<->C (swap, op-23) superseding only win-a's leg. With
/// `at_b`, win-a is placed physically on out-b before the second
/// leg, so out-b is its real logical source for the successor.
fn host_overlap_scene(
    kind: &str,
    at_b: bool,
) -> (WorldEngine, String, String, String, String, String) {
    let mut engine = host_overlap_engine();
    let seed = accepted(
        &mut engine,
        &host_overlap_report(1, vec![], "win-a", None, None, vec![], vec![]),
    );
    let a = host_overlap_view(&seed, "out-a").expect("view a");
    let b = host_overlap_view(&seed, "out-b").expect("view b");
    let c = host_overlap_view(&seed, "out-c").expect("view c");
    accepted(
        &mut engine,
        &host_overlap_report(
            2,
            host_overlap_windows_at_a(),
            "win-a",
            None,
            None,
            vec![],
            vec![],
        ),
    );
    let first_command = match kind {
        "swap" => host_overlap_swap_command("out-a", &b),
        _ => host_overlap_migrate("out-a", "out-b", &a),
    };
    let first = accepted(
        &mut engine,
        &host_overlap_report(
            3,
            host_overlap_windows_at_a(),
            "win-a",
            Some(22),
            Some(first_command),
            vec![],
            vec![],
        ),
    );
    let pred_op = host_overlap_op(&first, &a);
    let before_second = if at_b {
        // Bind a fresh desk for `a` on out-b through the creation
        // lane the first leg desired, so win-a physically on
        // out-b is unambiguously at `a`'s desk there.
        let creation = engine
            .world
            .settlement
            .retained_creations
            .iter()
            .find(|retained| retained.logical_workspace == a && retained.target_output.0 == "out-b")
            .unwrap_or_else(|| panic!("no retained creation for {a} on out-b"));
        let creation_op = creation.operation_id.clone();
        let order_before = creation.order_before.clone();
        let mut binding = host_overlap_report_ex(
            4,
            host_overlap_windows_at_b(),
            "win-a",
            None,
            None,
            vec![],
            vec![],
            true,
        );
        let mut order_after = order_before.clone();
        order_after.push("native-b-9".to_owned());
        binding.creation_attempts = vec![crate::world_report::NativeCreationAttempt {
            operation_id: creation_op,
            logical_workspace: a.clone(),
            target_output: OutputId("out-b".to_owned()),
            setter: FrameSetter::Accepted,
            order_before,
            order_after,
            created_native: Some("native-b-9".to_owned()),
            attempt_ms: 5,
        }];
        accepted(&mut engine, &binding);
        assert!(
            engine
                .world
                .settlement
                .native_map
                .iter()
                .any(|((out, desk), bound)| {
                    out == "out-b" && desk == "native-b-9" && *bound == a
                }),
            "creation binds a's desk on out-b: {:?}",
            engine.world.settlement.native_map
        );
        let moved = accepted(
            &mut engine,
            &host_overlap_report_ex(
                5,
                host_overlap_windows_at_b(),
                "win-a",
                None,
                None,
                vec![],
                vec![],
                true,
            ),
        );
        assert_eq!(
            host_overlap_view(&moved, "out-b"),
            Some(a.clone()),
            "{kind}: premise win-a rebased onto its logical source out-b"
        );
        6
    } else {
        4
    };
    let second_command = match kind {
        "swap" => host_overlap_swap_command("out-b", &c),
        _ => host_overlap_migrate("out-b", "out-c", &a),
    };
    let second = accepted(
        &mut engine,
        &host_overlap_report_ex(
            before_second,
            if at_b {
                host_overlap_windows_at_b()
            } else {
                host_overlap_windows_at_a()
            },
            "win-a",
            Some(23),
            Some(second_command),
            vec![],
            vec![],
            at_b,
        ),
    );
    assert_eq!(
        host_overlap_view(&second, "out-c").as_deref(),
        Some(a.as_str()),
        "{kind}: successor target view stands"
    );
    let succ_op = host_overlap_op(&second, &a);
    (engine, a, b, c, pred_op, succ_op)
}

fn host_overlap_retained(engine: &WorldEngine, op: &str) -> bool {
    engine
        .world
        .settlement
        .retained
        .iter()
        .any(|flight| flight.target.operation_id == op)
}

/// Late correlated predecessor refusal + view evidence is fenced:
/// the successor keeps its live target (out-c), ring and home, and
/// the predecessor flight is gone.
#[test]
fn host_owned_overlap_migration_predecessor_refusal_fenced_successor_holds() {
    let (mut engine, a, b, c, pred_op, succ_op) = host_overlap_scene("migration", false);
    let refused = accepted(
        &mut engine,
        &host_overlap_report(
            5,
            host_overlap_windows_at_a(),
            "win-a",
            None,
            None,
            vec![host_overlap_member(
                &pred_op,
                "win-a",
                "out-b",
                &a,
                "out-a",
                "native-a-0",
            )],
            vec![host_overlap_view_attempt(
                &pred_op,
                "out-b",
                &a,
                "native-b-0",
            )],
        ),
    );
    assert_eq!(
        host_overlap_view(&refused, "out-c").as_deref(),
        Some(a.as_str()),
        "predecessor refusal must not roll the successor back: {:?}",
        refused.transfers
    );
    host_overlap_home(&refused, "win-a", "out-c", &a);
    host_overlap_home(&refused, "win-b", "out-b", &b);
    host_overlap_home(&refused, "win-c", "out-c", &c);
    assert!(
        !host_overlap_retained(&engine, &pred_op),
        "predecessor flight retained after fencing: {:?}",
        engine.world.settlement.retained
    );
    assert!(
        !refused.transfers.iter().any(|t| t.operation_id == pred_op),
        "predecessor republished after fencing: {:?}",
        refused.transfers
    );
    assert!(
        host_overlap_retained(&engine, &succ_op),
        "successor flight dropped by predecessor refusal: {:?}",
        engine.world.settlement.retained
    );
}

/// Every live successor member refuses while physically at its real
/// logical source (out-b): the successor rolls back to out-b, and
/// the late predecessor refusal + view evidence in the same report
/// changes nothing further.
#[test]
fn host_owned_overlap_migration_successor_refusal_at_real_source_rolls_back() {
    let (mut engine, a, b, c, pred_op, succ_op) = host_overlap_scene("migration", true);
    let refused = accepted(
        &mut engine,
        &host_overlap_report_ex(
            7,
            host_overlap_windows_at_b(),
            "win-a",
            None,
            None,
            vec![
                host_overlap_member(&pred_op, "win-a", "out-b", &a, "out-a", "native-a-0"),
                host_overlap_member(&succ_op, "win-a", "out-c", &a, "out-b", "native-b-9"),
            ],
            vec![host_overlap_view_attempt(
                &pred_op,
                "out-b",
                &a,
                "native-b-9",
            )],
            true,
        ),
    );
    assert_eq!(
        host_overlap_view(&refused, "out-b").as_deref(),
        Some(a.as_str()),
        "successor refusal at its real source must roll back to out-b: {:?}",
        refused.transfers
    );
    host_overlap_home(&refused, "win-a", "out-b", &a);
    host_overlap_home(&refused, "win-b", "out-b", &b);
    host_overlap_home(&refused, "win-c", "out-c", &c);
    for op in [&pred_op, &succ_op] {
        assert!(
            !host_overlap_retained(&engine, op),
            "{op} retained after rollback: {:?}",
            engine.world.settlement.retained
        );
        assert!(
            !refused.transfers.iter().any(|t| t.operation_id == *op),
            "{op} republished after rollback: {:?}",
            refused.transfers
        );
    }
}

/// Swap flavour: the win-a leg of the first swap is superseded by
/// the second swap. Its late correlated refusal is fenced, the
/// successor target holds, and the unaffected swap legs keep their
/// crossed homes.
#[test]
fn host_owned_overlap_swap_predecessor_refusal_fenced_successor_holds() {
    let (mut engine, a, b, c, pred_op, succ_op) = host_overlap_scene("swap", false);
    let refused = accepted(
        &mut engine,
        &host_overlap_report(
            5,
            host_overlap_windows_at_a(),
            "win-a",
            None,
            None,
            vec![host_overlap_member(
                &pred_op,
                "win-a",
                "out-b",
                &a,
                "out-a",
                "native-a-0",
            )],
            vec![host_overlap_view_attempt(
                "op-22",
                "out-a",
                &b,
                "native-a-0",
            )],
        ),
    );
    assert_eq!(
        host_overlap_view(&refused, "out-c").as_deref(),
        Some(a.as_str()),
        "superseded swap leg refusal must not roll the successor back: {:?}",
        refused.transfers
    );
    host_overlap_home(&refused, "win-a", "out-c", &a);
    host_overlap_home(&refused, "win-b", "out-a", &b);
    host_overlap_home(&refused, "win-c", "out-b", &c);
    assert!(
        !host_overlap_retained(&engine, &pred_op),
        "predecessor leg retained after fencing: {:?}",
        engine.world.settlement.retained
    );
    assert!(
        host_overlap_retained(&engine, &succ_op),
        "successor leg dropped by predecessor refusal: {:?}",
        engine.world.settlement.retained
    );
}

/// Swap successor leg refuses while win-a is still physically on
/// the earlier output A (not its real logical source B): it cannot
/// roll back, so the live target holds, held without re-actuation.
#[test]
fn host_owned_overlap_swap_successor_refusal_at_a_holds_target() {
    let (mut engine, a, b, c, pred_op, succ_op) = host_overlap_scene("swap", false);
    let refused = accepted(
        &mut engine,
        &host_overlap_report(
            5,
            host_overlap_windows_at_a(),
            "win-a",
            None,
            None,
            vec![host_overlap_member(
                &succ_op,
                "win-a",
                "out-c",
                &a,
                "out-a",
                "native-a-0",
            )],
            vec![host_overlap_view_attempt(
                "op-22",
                "out-a",
                &b,
                "native-a-0",
            )],
        ),
    );
    assert_eq!(
        host_overlap_view(&refused, "out-c").as_deref(),
        Some(a.as_str()),
        "successor refusal away from its source must hold the target: {:?}",
        refused.transfers
    );
    assert!(
        refused
            .transfers
            .iter()
            .any(|t| t.operation_id == succ_op && t.held),
        "successor holds without re-actuation: {:?}",
        refused.transfers
    );
    host_overlap_home(&refused, "win-a", "out-c", &a);
    host_overlap_home(&refused, "win-b", "out-a", &b);
    host_overlap_home(&refused, "win-c", "out-b", &c);
    assert!(
        !host_overlap_retained(&engine, &pred_op),
        "predecessor leg retained: {:?}",
        engine.world.settlement.retained
    );
}

// ---------------------------------------------------------------------------
// G2: a migration member the host refused is dragged by the user to a
// third display. The external move must release that member from the
// migration and rehome it on the third display (tile back for tiled
// members, frame preserved for floating/fullscreen members) so the
// remaining migration settles (rollback for wholly-unarrived proven
// remainders, observed settlement otherwise). A predecessor landing
// on an intermediate display is not a drag, and a member that is
// missing or in transit proves no readable unrelated home and holds.
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn g2_report(
    seq: u64,
    windows: Vec<WindowFact>,
    focused: &str,
    command_seq: Option<u64>,
    command: Option<WorldCommand>,
    member_attempts: Vec<MemberAttempt>,
) -> WorldReportV4 {
    let mut report = report_with_screens(
        seq,
        seq,
        vec![
            screen("out-a", 0),
            screen("out-b", 800),
            screen("out-c", 1600),
        ],
        windows,
        focused,
        command_seq,
        command,
        member_attempts,
        vec![],
        true,
        vec![],
    );
    report.action_outputs = vec![
        OutputId("out-a".to_owned()),
        OutputId("out-b".to_owned()),
        OutputId("out-c".to_owned()),
    ];
    report
}

fn g2_row<'a>(
    reply: &'a crate::world_report::WorldReplyV4,
    window: &str,
) -> &'a crate::world_report::WindowDesire {
    reply
        .windows
        .iter()
        .find(|row| row.lifetime.0 == window)
        .unwrap_or_else(|| panic!("no row for {window}: {:?}", reply.windows))
}

fn g2_home(reply: &crate::world_report::WorldReplyV4, window: &str, output: &str, workspace: &str) {
    let row = g2_row(reply, window);
    assert_eq!(
        (row.output.0.as_str(), row.workspace.as_str()),
        (output, workspace),
        "{row:?}"
    );
}

/// Seeds win-a/win-b on out-a, then commits migration of out-a's shown
/// workspace to out-b. Returns engine, author workspace, out-c shown
/// workspace, and the migration operation id.
fn g2_scene(win_b: bool) -> (WorldEngine, String, String, String) {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let mut seed_windows = vec![fact("win-a", "out-a", 0)];
    if win_b {
        seed_windows.push(fact("win-b", "out-a", 100));
    }
    let seed = accepted(
        &mut engine,
        &g2_report(1, seed_windows.clone(), "win-a", None, None, vec![]),
    );
    let view_a = seed
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("view a");
    let view_c = seed
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-c")
        .and_then(|row| row.logical_view.clone())
        .expect("view c");
    let migrated = accepted(
        &mut engine,
        &g2_report(
            2,
            seed_windows,
            "win-a",
            Some(21),
            Some(host_overlap_migrate("out-a", "out-b", &view_a)),
            vec![],
        ),
    );
    let op = host_overlap_op(&migrated, &view_a);
    (engine, view_a, view_c, op)
}

fn g2_set_report_gap(report: &mut WorldReportV4, gap: &str) {
    match gap {
        "gesture" => report.gesture_barrier = true,
        "inventory" => report.inventory_complete = false,
        "screen" => report.screens[1].complete = false,
        "held-screen" => {
            use crate::world_report::{
                AuthorityScope, HeldScreenRow, RowDiagnostic, RowDiagnosticKind, RowDiagnosticLane,
            };
            let output = report.screens.remove(1).output;
            report.held_screens.push(HeldScreenRow {
                diagnostic: RowDiagnostic {
                    scope: AuthorityScope::Output(output.clone()),
                    row: RowDiagnosticLane::Screen,
                    id: Some(output.0.clone()),
                    kind: RowDiagnosticKind::Unreadable,
                },
                output,
                ordinal: 1,
            });
        }
        "member" => report.windows[0].rect = None,
        _ => unreachable!(),
    }
}

#[test]
fn g2_refused_third_display_release_waits_only_for_a_readable_report() {
    for gap in ["gesture", "inventory", "screen", "member"] {
        let (mut engine, workspace, view_c, op) = g2_scene(true);
        let windows = || vec![fact("win-a", "out-c", 1600), fact("win-b", "out-b", 800)];
        let mut partial = g2_report(
            3,
            windows(),
            "win-b",
            None,
            None,
            vec![member_refused(&op, "win-a", &workspace, 3)],
        );
        if gap == "member" {
            partial.windows[1].rect = None;
        } else {
            g2_set_report_gap(&mut partial, gap);
        }
        accepted(&mut engine, &partial);
        assert!(host_overlap_retained(&engine, &op), "gap={gap}");
        let settled = accepted(
            &mut engine,
            &g2_report(4, windows(), "win-b", None, None, vec![]),
        );
        assert!(!host_overlap_retained(&engine, &op), "gap={gap}");
        g2_home(&settled, "win-a", "out-c", &view_c);
        g2_home(&settled, "win-b", "out-b", &workspace);
    }
}

#[test]
fn g2_stale_refusal_preserves_newer_send() {
    assert_g2_stale_refusal_preserves_newer_move(false);
}

#[test]
fn g2_stale_refusal_preserves_newer_drop() {
    assert_g2_stale_refusal_preserves_newer_move(true);
}

fn assert_g2_stale_refusal_preserves_newer_move(drop: bool) {
    use crate::gesture::{GestureIngress, GestureKind, GesturePhase};

    let (mut engine, workspace, _, op) = g2_scene(true);
    let input = |seq, output, x, command: Option<WorldCommand>| {
        let mut report = g2_report(
            seq,
            vec![fact("win-a", output, x), fact("win-b", "out-b", 800)],
            "win-a",
            command.as_ref().map(|_| seq + 20),
            command,
            vec![],
        );
        report.screens[2] = screen("out-c", 2400);
        report.screens.push(screen("out-d", 1600));
        report.action_outputs.push(OutputId("out-d".into()));
        report
    };
    let ingress = |phase, cursor| GestureIngress {
        id: 1,
        window: WindowId("win-a".into()),
        kind: GestureKind::Move,
        phase,
        cursor: Some(cursor),
        start_cursor: Some((820, 20)),
        start_frame: fact("win-a", "out-b", 800).rect.unwrap(),
        esc: false,
        modal_move: true,
    };
    let mut refused = if drop {
        input(3, "out-b", 800, None)
    } else {
        input(3, "out-c", 2400, None)
    };
    refused.gesture_barrier = true;
    refused
        .member_attempts
        .push(member_refused(&op, "win-a", &workspace, 3));
    if drop {
        refused.gesture = Some(ingress(GesturePhase::Started, (820, 20)));
    }
    let held = accepted(&mut engine, &refused);
    assert!(host_overlap_retained(&engine, &op));
    let target = host_overlap_view(&held, "out-d").unwrap();
    let via = host_overlap_view(&held, "out-c").unwrap();
    let mut moved = if drop {
        let mut released = input(4, "out-d", 1610, None);
        released.gesture = Some(ingress(GesturePhase::Released, (1630, 20)));
        released
    } else {
        input(
            4,
            "out-b",
            800,
            Some(WorldCommand::SendDirectional {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".into())),
                direction: crate::directional::Direction::Right,
                follow: false,
            }),
        )
    };
    moved.gesture_barrier = true;
    let (committed, dispositions) =
        crate::world_v4_support_tests::accepted_with_dispositions(&mut engine, &moved);
    if drop {
        assert_eq!(
            committed.gesture_settled.as_ref().map(|row| row.committed),
            Some(true)
        );
    } else {
        assert!(
            matches!(
                dispositions[0].disposition,
                crate::world_report::CommandDisposition::Executed(_)
            ),
            "{dispositions:?}"
        );
    }
    let window = WindowId("win-a".into());
    let home = &engine.world.workspace.members[&window].home;
    assert_eq!(
        (home.output.0.as_str(), home.workspace.0.as_str()),
        ("out-d", target.as_str())
    );
    assert!(host_overlap_retained(&engine, &op));

    let newer = committed
        .transfers
        .iter()
        .find(|flight| matches!(&flight.kind, TransferKind::Window(window) if window.0 == "win-a"))
        .unwrap();
    let mut cleared = input(5, "out-c", 2400, None);
    // The newer call's live preimage is C, although the send was planned
    // from B. Its lagging observation is not an external interruption.
    cleared.member_attempts.push(MemberAttempt {
        operation_id: newer.operation_id.clone(),
        window: window.clone(),
        target_output: OutputId("out-d".into()),
        target_workspace: target.clone(),
        disposition: FrameSetter::Accepted.into(),
        pre: Some(logical_ref("out-c", &via)),
        post: None,
        attempt_ms: 5,
    });
    let cleared = accepted(&mut engine, &cleared);
    assert!(!host_overlap_retained(&engine, &op));
    let home = &engine.world.workspace.members[&window].home;
    assert_eq!(
        (home.output.0.as_str(), home.workspace.0.as_str()),
        ("out-d", target.as_str())
    );
    g2_home(&cleared, "win-a", "out-d", &target);
    let mut transit = input(6, "out-c", 2400, None);
    transit.windows[0].output = None;
    let in_transit = accepted(&mut engine, &transit);
    g2_home(&in_transit, "win-a", "out-d", &target);
    let landed = accepted(&mut engine, &input(7, "out-d", 1600, None));
    g2_home(&landed, "win-a", "out-d", &target);
    assert!(g2_row(&landed, "win-a").allocation.is_some());
    assert!(
        !landed.transfers.iter().any(
            |flight| matches!(&flight.kind, TransferKind::Window(window) if window.0 == "win-a")
        )
    );
}

#[test]
fn g2_onward_migration_distinguishes_lagging_call_from_off_output_post() {
    for landed_post in [false, true] {
        assert_g2_onward_async_arrival(landed_post);
    }
}

fn assert_g2_onward_async_arrival(landed_post: bool) {
    let (mut engine, workspace, _, first) = g2_scene(false);
    let mut first_attempt = member_refused(&first, "win-a", &workspace, 3);
    first_attempt.disposition = FrameSetter::Accepted.into();
    first_attempt.post = landed_post.then(|| WorkspaceRef::Logical {
        output: OutputId("out-b".to_owned()),
        workspace: WorkspaceId(workspace.clone()),
    });
    let onward = accepted(
        &mut engine,
        &g2_report(
            3,
            vec![fact("win-a", "out-a", 0)],
            "win-a",
            Some(22),
            Some(host_overlap_migrate("out-b", "out-c", &workspace)),
            vec![first_attempt],
        ),
    );
    let second = host_overlap_op(&onward, &workspace);
    let mut second_attempt = member_refused(&second, "win-a", &workspace, 4);
    second_attempt.target_output = OutputId("out-c".to_owned());
    second_attempt.disposition = FrameSetter::Accepted.into();
    second_attempt.post = None;
    accepted(
        &mut engine,
        &g2_report(
            4,
            vec![fact("win-a", "out-a", 0)],
            "win-a",
            None,
            None,
            vec![second_attempt],
        ),
    );
    let landed = accepted(
        &mut engine,
        &g2_report(
            5,
            vec![fact("win-a", "out-c", 1600)],
            "win-a",
            None,
            None,
            vec![],
        ),
    );
    g2_home(&landed, "win-a", "out-c", &workspace);
    assert_eq!(host_overlap_retained(&engine, &second), landed_post);
}

#[test]
fn g2_refused_member_dragged_after_refusal_rehomes_and_remaining_settles() {
    let (mut engine, view_a, view_c, op) = g2_scene(true);
    // Partial: win-b arrives at out-b, win-a is refused at out-a. Holds.
    accepted(
        &mut engine,
        &g2_report(
            3,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-b", 800)],
            "win-a",
            None,
            None,
            vec![
                member_arrived(&op, "win-b", &view_a, 3),
                member_refused(&op, "win-a", &view_a, 3),
            ],
        ),
    );
    assert!(
        host_overlap_retained(&engine, &op),
        "setup: partial must hold"
    );
    // User drags the refused win-a to the third display out-c.
    let settled = accepted(
        &mut engine,
        &g2_report(
            4,
            vec![fact("win-a", "out-c", 1600), fact("win-b", "out-b", 800)],
            "win-a",
            None,
            None,
            vec![],
        ),
    );
    assert!(
        !host_overlap_retained(&engine, &op),
        "remaining migration must settle once the dragged member releases: {:?}",
        settled.transfers
    );
    assert!(
        !settled.transfers.iter().any(|t| t.operation_id == op),
        "settled migration must not republish: {:?}",
        settled.transfers
    );
    let dragged = g2_row(&settled, "win-a");
    assert_eq!(
        (dragged.output.0.as_str(), dragged.workspace.as_str()),
        ("out-c", view_c.as_str()),
        "dragged member rehomed to third display: {dragged:?}"
    );
    assert!(
        dragged.allocation.is_some(),
        "tiled dragged member tiles again: {dragged:?}"
    );
    g2_home(&settled, "win-b", "out-b", &view_a);
    // Send is eligible again once the flight has released the member:
    // same-output send to out-c's other ringed workspace.
    let other_c = settled
        .workspaces
        .iter()
        .filter(|row| row.output.0 == "out-c" && row.id != view_c)
        .map(|row| row.id.clone())
        .next()
        .expect("out-c spare workspace");
    let (sent, settlements) = accepted_with_settlements(
        &mut engine,
        &g2_report(
            5,
            vec![fact("win-a", "out-c", 1600), fact("win-b", "out-b", 800)],
            "win-a",
            Some(25),
            Some(WorldCommand::Send {
                window: crate::directional::WindowSubject::Window(WindowId("win-a".to_owned())),
                target_output: OutputId("out-c".to_owned()),
                target_workspace: WorkspaceId(other_c.clone()),
                follow: false,
            }),
            vec![],
        ),
    );
    assert!(
        sent.transfers.iter().any(
            |t| matches!(&t.kind, TransferKind::Window(w) if w.0 == "win-a")
                && t.target_output.0 == "out-c"
                && t.target_workspace == other_c
        ),
        "Send must actuate the released member: transfers={:?} settlements={settlements:?} row={:?}",
        sent.transfers,
        g2_row(&sent, "win-a")
    );
}

#[test]
fn g2_refused_member_dragged_before_refusal_report_rolls_back_remainder() {
    let (mut engine, view_a, view_c, op) = g2_scene(true);
    // Ambiguous for win-b, refused win-a: held, nothing terminal yet.
    accepted(
        &mut engine,
        &g2_report(
            3,
            vec![fact("win-a", "out-a", 0), fact("win-b", "out-a", 100)],
            "win-a",
            None,
            None,
            vec![
                member_refused(&op, "win-a", &view_a, 3),
                member_thrown(&op, "win-b", &view_a, 3),
            ],
        ),
    );
    assert!(
        host_overlap_retained(&engine, &op),
        "setup: ambiguous must hold"
    );
    // win-a is on out-c now (drag landed before this report) while
    // win-b refuses at out-a: terminal refusal latches on the attempts,
    // win-a is an external move, win-b proves at the source.
    let settled = accepted(
        &mut engine,
        &g2_report(
            4,
            vec![fact("win-a", "out-c", 1600), fact("win-b", "out-a", 100)],
            "win-a",
            None,
            None,
            vec![member_refused(&op, "win-b", &view_a, 4)],
        ),
    );
    assert!(
        !host_overlap_retained(&engine, &op),
        "terminal remainder must roll back and settle: {:?}",
        settled.transfers
    );
    let dragged = g2_row(&settled, "win-a");
    assert_eq!(
        (dragged.output.0.as_str(), dragged.workspace.as_str()),
        ("out-c", view_c.as_str()),
        "dragged member rehomed, not rolled back: {dragged:?}"
    );
    assert!(
        dragged.allocation.is_some(),
        "tiled dragged member tiles again: {dragged:?}"
    );
    let remainder = g2_row(&settled, "win-b");
    assert_eq!(
        (remainder.output.0.as_str(), remainder.workspace.as_str()),
        ("out-a", view_a.as_str()),
        "proven remainder rolls back to source: {remainder:?}"
    );
    assert!(
        remainder.allocation.is_some(),
        "rolled-back remainder tiles: {remainder:?}"
    );
    assert!(
        host_overlap_ring(&settled, "out-a").contains(&view_a),
        "source ring restored: {:?}",
        host_overlap_ring(&settled, "out-a")
    );
    assert!(
        !host_overlap_ring(&settled, "out-b").contains(&view_a),
        "target ring loses rolled-back workspace: {:?}",
        host_overlap_ring(&settled, "out-b")
    );
}

#[test]
fn g2_dragged_last_member_settles_without_rollback() {
    let (mut engine, view_a, view_c, op) = g2_scene(false);
    let settled = accepted(
        &mut engine,
        &g2_report(
            3,
            vec![fact("win-a", "out-c", 1600)],
            "win-a",
            None,
            None,
            vec![member_refused(&op, "win-a", &view_a, 3)],
        ),
    );
    assert!(
        !host_overlap_retained(&engine, &op),
        "last-member drag must settle the flight: {:?}",
        settled.transfers
    );
    let dragged = g2_row(&settled, "win-a");
    assert_eq!(
        (dragged.output.0.as_str(), dragged.workspace.as_str()),
        ("out-c", view_c.as_str()),
        "last member rehomed to third display: {dragged:?}"
    );
    assert!(
        dragged.allocation.is_some(),
        "tiled last member tiles again: {dragged:?}"
    );
}

#[test]
fn g2_missing_member_holds_terminal_without_rehome() {
    let (mut engine, view_a, _view_c, op) = g2_scene(true);
    let held = accepted(
        &mut engine,
        &g2_report(
            3,
            vec![fact("win-b", "out-a", 100)],
            "win-b",
            None,
            None,
            vec![
                member_refused(&op, "win-a", &view_a, 3),
                member_refused(&op, "win-b", &view_a, 3),
            ],
        ),
    );
    assert!(
        host_overlap_retained(&engine, &op),
        "absent member proves no unrelated home: flight must hold: {:?}",
        held.transfers
    );
    g2_home(&held, "win-a", "out-b", &view_a);
}

#[test]
fn g2_in_transit_member_holds_terminal_without_rehome() {
    let (mut engine, view_a, _view_c, op) = g2_scene(true);
    let mut transit = fact("win-a", "out-c", 1600);
    transit.output = None;
    let held = accepted(
        &mut engine,
        &g2_report(
            3,
            vec![transit, fact("win-b", "out-a", 100)],
            "win-a",
            None,
            None,
            vec![
                member_refused(&op, "win-a", &view_a, 3),
                member_refused(&op, "win-b", &view_a, 3),
            ],
        ),
    );
    assert!(
        host_overlap_retained(&engine, &op),
        "output-less member proves no readable unrelated home: flight must hold: {:?}",
        held.transfers
    );
    g2_home(&held, "win-a", "out-b", &view_a);
}

#[test]
fn g2_overlap_third_display_release_waits_only_for_a_readable_report() {
    for gap in ["gesture", "inventory", "screen", "held-screen", "member"] {
        let (mut engine, _, _, _, _, op) = host_overlap_scene("migration", true);
        let windows = || {
            vec![
                host_fact("win-a", "out-b", 800, "native-b-0"),
                host_fact("win-b", "out-b", 900, "native-b-0"),
                host_fact("win-c", "out-c", 1600, "native-c-0"),
            ]
        };
        let mut partial =
            host_overlap_report_ex(7, windows(), "win-a", None, None, vec![], vec![], true);
        g2_set_report_gap(&mut partial, gap);
        accepted(&mut engine, &partial);
        assert!(host_overlap_retained(&engine, &op), "gap={gap}");
        accepted(
            &mut engine,
            &host_overlap_report_ex(8, windows(), "win-a", None, None, vec![], vec![], true),
        );
        assert!(!host_overlap_retained(&engine, &op), "gap={gap}");
    }
}

#[test]
fn g2_overlap_refused_member_rehomes_on_third_display() {
    let (mut engine, workspace, _, _, _, op) = host_overlap_scene("migration", true);
    let settled = accepted(
        &mut engine,
        &host_overlap_report_ex(
            7,
            host_overlap_windows_at_a(),
            "win-a",
            None,
            None,
            vec![host_overlap_member(
                &op,
                "win-a",
                "out-c",
                &workspace,
                "out-b",
                "native-b-9",
            )],
            vec![],
            true,
        ),
    );
    assert!(!host_overlap_retained(&engine, &op));
    let observed_workspace = engine
        .world
        .settlement
        .native_map
        .get(&("out-a".into(), "native-a-0".into()))
        .unwrap();
    assert_ne!(observed_workspace, &workspace);
    host_overlap_home(&settled, "win-a", "out-a", observed_workspace);
}

fn g2_lane_fact(window: &str, output: &str, x: i32, fullscreen: bool) -> WindowFact {
    let mut fact = fact(window, output, x);
    if fullscreen {
        fact.fullscreen = Some(true);
    }
    fact
}

/// kind 1: the migrated workspace floats (tiling toggled off before the
/// migration). kind 2: win-a itself is fullscreen throughout.
fn g2_lane_scene(kind: u8) -> (WorldEngine, String, String, String) {
    let mut engine = WorldEngine::new_test_bound("gen-1", "adapter-1").expect("generation");
    let fullscreen = kind == 2;
    let seed_windows = vec![
        g2_lane_fact("win-a", "out-a", 0, fullscreen),
        fact("win-b", "out-a", 100),
    ];
    let seed = accepted(
        &mut engine,
        &g2_report(1, seed_windows.clone(), "win-a", None, None, vec![]),
    );
    let view_a = seed
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-a")
        .and_then(|row| row.logical_view.clone())
        .expect("view a");
    let view_c = seed
        .outputs
        .iter()
        .find(|row| row.output.0 == "out-c")
        .and_then(|row| row.logical_view.clone())
        .expect("view c");
    let mut seq = 2;
    if kind == 1 {
        for (output, workspace, cmd_seq) in
            [("out-a", view_a.clone(), 20), ("out-c", view_c.clone(), 21)]
        {
            accepted(
                &mut engine,
                &g2_report(
                    seq,
                    seed_windows.clone(),
                    "win-a",
                    Some(cmd_seq),
                    Some(WorldCommand::SetWorkspaceTiling {
                        output: OutputId(output.to_owned()),
                        workspace: WorkspaceId(workspace),
                        tiled: false,
                    }),
                    vec![],
                ),
            );
            seq += 1;
        }
    }
    let migrated = accepted(
        &mut engine,
        &g2_report(
            seq,
            seed_windows,
            "win-a",
            Some(22),
            Some(host_overlap_migrate("out-a", "out-b", &view_a)),
            vec![],
        ),
    );
    let op = host_overlap_op(&migrated, &view_a);
    (engine, view_a, view_c, op)
}

#[test]
fn g2_floating_member_dragged_to_third_keeps_frame_and_rehomes() {
    let (mut engine, view_a, view_c, op) = g2_lane_scene(1);
    let settled = accepted(
        &mut engine,
        &g2_report(
            5,
            vec![fact("win-a", "out-c", 1600), fact("win-b", "out-a", 100)],
            "win-a",
            None,
            None,
            vec![
                member_refused(&op, "win-a", &view_a, 5),
                member_refused(&op, "win-b", &view_a, 5),
            ],
        ),
    );
    assert!(
        !host_overlap_retained(&engine, &op),
        "floating drag must settle the remaining migration: {:?}",
        settled.transfers
    );
    let dragged = g2_row(&settled, "win-a");
    assert_eq!(
        (dragged.output.0.as_str(), dragged.workspace.as_str()),
        ("out-c", view_c.as_str()),
        "floating member rehomed to third display: {dragged:?}"
    );
    assert!(dragged.floating, "floating lane preserved: {dragged:?}");
    assert_eq!(
        dragged.allocation, None,
        "floating member gets no tile: {dragged:?}"
    );
    assert_eq!(
        dragged.effective_frame, None,
        "floating member gets no core frame write (host keeps its frame): {dragged:?}"
    );
    assert_eq!(
        dragged.frame_authority,
        ScopeAuthority::Untouched,
        "floating frame stays untouched: {dragged:?}"
    );
    g2_home(&settled, "win-b", "out-a", &view_a);
}

#[test]
fn g2_fullscreen_member_dragged_to_third_keeps_frame_and_rehomes() {
    let (mut engine, view_a, view_c, op) = g2_lane_scene(2);
    let settled = accepted(
        &mut engine,
        &g2_report(
            3,
            vec![
                g2_lane_fact("win-a", "out-c", 1600, true),
                fact("win-b", "out-a", 100),
            ],
            "win-a",
            None,
            None,
            vec![
                member_refused(&op, "win-a", &view_a, 3),
                member_refused(&op, "win-b", &view_a, 3),
            ],
        ),
    );
    assert!(
        !host_overlap_retained(&engine, &op),
        "fullscreen drag must settle the remaining migration: {:?}",
        settled.transfers
    );
    let dragged = g2_row(&settled, "win-a");
    assert_eq!(
        (dragged.output.0.as_str(), dragged.workspace.as_str()),
        ("out-c", view_c.as_str()),
        "fullscreen member rehomed to third display: {dragged:?}"
    );
    assert_eq!(
        dragged.allocation, None,
        "fullscreen member gets no tile: {dragged:?}"
    );
    assert_eq!(
        dragged.effective_frame, None,
        "fullscreen member gets no core frame write: {dragged:?}"
    );
    assert_eq!(
        dragged.frame_authority,
        ScopeAuthority::Untouched,
        "fullscreen frame stays host-owned: {dragged:?}"
    );
    g2_home(&settled, "win-b", "out-a", &view_a);
}
