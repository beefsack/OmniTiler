use super::*;
use tiler_core::directional::{OutputId, WindowId, WorkspaceId};
use tiler_core::world_report::{
    FramePurpose, HoldReason, ScopeAuthority, ScopeStatus, TransferTargetV4, WorkspaceRef,
};

fn reply_shell() -> WorldReplyV4 {
    WorldReplyV4 {
        contract_version: tiler_core::world_report::WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        request_id: "req-9".to_owned(),
        based_on_observation_seq: 3,
        state_revision: 7,
        ready: true,
        command_consumed: false,
        scopes: vec![
            ScopeStatus {
                scope: tiler_core::world_report::AuthorityScope::Workspace {
                    output: OutputId("o1".to_owned()),
                    workspace: WorkspaceId("w1".to_owned()),
                },
                authority: ScopeAuthority::Controlled,
            },
            ScopeStatus {
                scope: tiler_core::world_report::AuthorityScope::Workspace {
                    output: OutputId("o1".to_owned()),
                    workspace: WorkspaceId("w2".to_owned()),
                },
                authority: ScopeAuthority::Hold(HoldReason::GestureBarrier),
            },
        ],
        workspaces: Vec::new(),
        outputs: Vec::new(),
        windows: Vec::new(),
        transfers: vec![TransferTargetV4 {
            operation_id: "op-3".to_owned(),
            kind: TransferKind::Window(WindowId("w1".to_owned())),
            target_output: OutputId("o1".to_owned()),
            target_workspace: "w2".to_owned(),
            follow: false,
            held: false,
            command_seq: None,
            parent: None,
            detached_destination: None,
        }],
        focus_request: None,
        drag_preview: None,
        gesture_settled: None,
        operation_settled: Vec::new(),
        native_creations: Vec::new(),
        warp_request: None,
        presentation: tiler_core::world_report::WorldPresentationV4 {
            foreground: String::new(),
            rev: 0,
            suspended_output: None,
            border: tiler_core::world_report::BorderPresentationV4 {
                visible: false,
                reason: None,
                subject: None,
                outsets: None,
                width: None,
                radius: None,
                witness: None,
            },
            underlay: Default::default(),
            pager: Vec::new(),
        },
        intent_desired: Vec::new(),
        switch_settled: Vec::new(),
        diagnostics: Vec::new(),
    }
}

fn screen_shell(
    output: &str,
    full: tiler_core::geometry::Rect,
    work: tiler_core::geometry::Rect,
    _gap: i32,
    _outer_gap: i32,
    complete: bool,
    _primary: bool,
) -> tiler_core::world_report::ScreenReport {
    tiler_core::world_report::ScreenReport {
        output: OutputId(output.to_owned()),
        full_rect: Some(full),
        work_area: Some(work),
        complete,
        scale: 1.0,
        identity: tiler_core::world_report::OutputIdentity::unknown(),
    }
}

fn report_shell(
    screens: Vec<tiler_core::world_report::ScreenReport>,
) -> tiler_core::world_report::WorldReportV4 {
    tiler_core::world_report::WorldReportV4 {
        contract_version: tiler_core::world_report::WORLD_CONTRACT_VERSION,
        adapter_incarnation: "adapter-1".to_owned(),
        core_generation: "gen-1".to_owned(),
        observation_seq: 3,
        request_seq: 9,
        request_id: "req-9".to_owned(),
        command_seq: None,
        command: None,
        screens,
        held_screens: Vec::new(),
        windows: Vec::new(),
        held_windows: Vec::new(),
        closed: Vec::new(),
        native: Vec::new(),
        held_native: Vec::new(),
        cursor: None,
        pointer_activity: None,
        warp_spent: None,
        cursor_hit: None,
        focused_global: String::new(),
        foreground_known: false,
        focus_changes: None,
        action_foreground: None,
        action_cached: None,
        action_outputs: Vec::new(),
        primary_output: None,
        inventory_complete: true,
        gesture_barrier: false,
        gesture: None,
        monotonic_ms: 0,
        frames: Vec::new(),
        member_attempts: Vec::new(),
        view_attempts: Vec::new(),
        creation_attempts: Vec::new(),
        held_attempts: Vec::new(),
        state_attempts: Vec::new(),
        visibility_attempts: Vec::new(),
        focus_feedback: Vec::new(),
        presentation: tiler_core::world_report::PresentationRowV4::Valid(
            tiler_core::world_report::PresentationIngressV4::default(),
        ),
        intent_records: Vec::new(),
        renderer_input: None,
    }
}

fn stats_shell() -> super::super::world_diff::ApplyStats {
    super::super::world_diff::ApplyStats {
        geometry_writes: 0,
        membership_writes: 1,
        view_writes: 0,
        creations: 0,
        removals: 0,
        effects: 0,
        cursor_warps: 0,
        held: 2,
        migration_total: 0,
        migration_proven: 0,
        staged_reveals: 0,
        staged_focus: 0,
        staged_hides: 0,
        stopped_mid_apply: false,
        partial: false,
        focus_dispatch: Vec::new(),
        inflight_events: Vec::new(),
        inflight_total: 0,
        foreground_meta_omitted: 0,
        visibility_posts: Vec::new(),
        visibility_total: 0,
        visibility_batch_polls: Vec::new(),
        visibility_batch_ledger_ms: 0,
        show_posts_done_mono_ms: None,
        arrivals_visible_mono_ms: None,
        departures_hidden_mono_ms: None,
        receipt_homing: Vec::new(),
        receipt_homing_total: 0,
        frame_posts: Vec::new(),
        frame_post_total: 0,
    }
}

#[test]
fn diag_operation_settled_logs_original_op_window_outcome_cause() {
    // Terminal operation verdicts ride the trace with their original
    // op/window/outcome/cause: clear continuations (intent resumed,
    // never frame proof), clear refusals, and float frame-proven
    // completions share the one carrier. Bounds stay honest.
    use tiler_core::world_report::{OperationEvent, OperationKind, OperationOutcome};
    let mut reply = reply_shell();
    reply.operation_settled = vec![
        OperationEvent {
            window: WindowId("w1".to_owned()),
            kind: OperationKind::Clear,
            operation_id: "op-13".to_owned(),
            outcome: OperationOutcome::ClearContinuedTiled,
            cause: None,
        },
        OperationEvent {
            window: WindowId("w2".to_owned()),
            kind: OperationKind::Clear,
            operation_id: "op-14".to_owned(),
            outcome: OperationOutcome::ClearContinuationRefused,
            cause: Some("constraints".to_owned()),
        },
        OperationEvent {
            window: WindowId("w3".to_owned()),
            kind: OperationKind::Float,
            operation_id: "op-15".to_owned(),
            outcome: OperationOutcome::FloatFrameProven,
            cause: None,
        },
    ];
    let value = apply_diag_value(
        12,
        &reply,
        "accepted",
        "observation",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        fresh_route_value(
            "w1",
            None,
            "focused-output-last-focused",
            "active-output",
            (None, None, None, "retained"),
        ),
        None,
        false,
        &report_shell(vec![]),
        &[],
        None,
    );
    let settled = value["operation_settled"].as_array().expect("settled rows");
    assert_eq!(settled.len(), 3);
    assert_eq!(settled[0]["op"], serde_json::json!("op-13"));
    assert_eq!(settled[0]["window"], serde_json::json!("w1"));
    assert_eq!(settled[0]["outcome"], serde_json::json!("continued-tiled"));
    assert!(settled[0]["cause"].is_null());
    assert_eq!(
        settled[1]["outcome"],
        serde_json::json!("continuation-refused")
    );
    assert_eq!(settled[1]["cause"], serde_json::json!("constraints"));
    assert_eq!(
        settled[2]["outcome"],
        serde_json::json!("float-frame-proven")
    );
    assert_eq!(value["operation_settled_omitted"], serde_json::json!(0));
    // No frame writes and no published window-operation desire on this
    // reply: empty arrays with zero omission, never absent fields.
    assert_eq!(value["frames"], serde_json::json!([]));
    assert_eq!(value["frames_omitted"], serde_json::json!(0));
    assert_eq!(value["desired_operations"], serde_json::json!([]));
    assert_eq!(value["desired_operations_omitted"], serde_json::json!(0));
}

#[test]
fn diag_carries_bounded_pending_hook_causes() {
    // Trace-only pending-cause peek: counts only, no HWND/titles, at most
    // one row per cause. Offline the queue starts empty; staged edges
    // render bounded rows and clear again.
    use super::super::observe::{HookCause, HookEvent, WakeEdge, hook_queue};
    if let Ok(mut queue) = hook_queue().lock() {
        queue.clear();
    }
    let value = apply_diag_value(
        12,
        &reply_shell(),
        "accepted",
        "observation",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        fresh_route_value(
            "w1",
            None,
            "focused-output-last-focused",
            "active-output",
            (None, None, None, "retained"),
        ),
        None,
        false,
        &report_shell(vec![]),
        &[],
        None,
    );
    assert_eq!(value["invalidation_pending"], serde_json::json!([]));
    if let Ok(mut queue) = hook_queue().lock() {
        queue.push(HookEvent::Wake(WakeEdge::test(1, HookCause::Foreground)));
        queue.push(HookEvent::Wake(WakeEdge::test(2, HookCause::Foreground)));
        queue.push(HookEvent::Wake(WakeEdge::test(3, HookCause::Visibility)));
    }
    let value = apply_diag_value(
        13,
        &reply_shell(),
        "accepted",
        "observation",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        fresh_route_value(
            "w1",
            None,
            "focused-output-last-focused",
            "active-output",
            (None, None, None, "retained"),
        ),
        None,
        false,
        &report_shell(vec![]),
        &[],
        None,
    );
    assert_eq!(
        value["invalidation_pending"],
        serde_json::json!([
            {"cause": "foreground", "pending": 2},
            {"cause": "visibility", "pending": 1},
        ])
    );
    if let Ok(mut queue) = hook_queue().lock() {
        queue.clear();
    }
}

#[test]
fn state_attempt_only_pass_logs_with_original_revision_and_stamp() {
    use tiler_core::world_report::{FrameSetter, StateAttempt, StateProperty};
    let reply = reply_shell();
    let stats = super::super::world_diff::ApplyStats::default();
    let state_attempts = vec![StateAttempt {
        window: WindowId("w7".to_owned()),
        property: StateProperty::Above,
        target: true,
        revision: 42,
        disposition: FrameSetter::Accepted,
        pre: Some(false),
        post: Some(true),
        attempt_ms: 77,
    }];
    // A pass whose only evidence is one raw state write must emit, not
    // stay quiet on an observation tick.
    assert!(should_log_apply(
        "observation",
        &stats,
        &[],
        &[],
        &[],
        &state_attempts,
        &reply,
    ));
    let value = apply_diag_value(
        9,
        &reply,
        "accepted",
        "observation",
        &stats,
        &[],
        &[],
        None,
        &[],
        &state_attempts,
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[],
        None,
    );
    let states = value["states"].as_array().expect("state rows");
    assert_eq!(states.len(), 1);
    assert_eq!(states[0]["window"], serde_json::json!("w7"));
    assert_eq!(states[0]["property"], serde_json::json!("above"));
    assert_eq!(states[0]["target"], serde_json::json!(true));
    // The row carries the acted-on revision and the raw setter stamp,
    // never the current pass clock or an inferred verdict.
    assert_eq!(states[0]["rev"], serde_json::json!(42));
    assert_eq!(states[0]["attempt_ms"], serde_json::json!(77));
    assert_eq!(states[0]["setter"], serde_json::json!("accepted"));
    assert_eq!(states[0]["pre"], serde_json::json!(false));
    assert_eq!(states[0]["post"], serde_json::json!(true));
    assert_eq!(value["states_omitted"], serde_json::json!(0));
}

#[test]
fn diag_shape_uses_fixed_vocab_and_bounds_rows() {
    use tiler_core::world_report::{FrameSetter, MemberAttempt};
    let reply = reply_shell();
    let stats = stats_shell();
    let setters = [
        FrameSetter::Accepted,
        FrameSetter::Refused,
        FrameSetter::Threw,
        FrameSetter::Accepted,
    ];
    let members: Vec<MemberAttempt> = (0..20)
        .map(|n| MemberAttempt {
            operation_id: format!("op-{n}"),
            window: WindowId(format!("w{n}")),
            target_output: OutputId("o1".to_owned()),
            target_workspace: "w2".to_owned(),
            disposition: tiler_core::world_report::MemberDisposition::Called(
                setters[n % setters.len()],
            ),
            pre: (n % 2 == 0).then(|| WorkspaceRef::Logical {
                output: OutputId("o1".to_owned()),
                workspace: WorkspaceId(format!("w{}", n % 3)),
            }),
            post: (n % 3 == 0).then(|| WorkspaceRef::Logical {
                output: OutputId("o1".to_owned()),
                workspace: WorkspaceId("w2".to_owned()),
            }),
            attempt_ms: n as u64,
        })
        .collect();
    let views = Vec::new();
    let value = apply_diag_value(
        11,
        &reply,
        "accepted",
        "send",
        &stats,
        &members,
        &views,
        None,
        &[],
        &[],
        fresh_route_value(
            "w1",
            Some((10, 20)),
            "focused-output-last-focused",
            "active-output",
            (
                Some("o1".to_owned()),
                Some("o2".to_owned()),
                Some("o2".to_owned()),
                "retained",
            ),
        ),
        Some("w2".to_owned()),
        true,
        &report_shell(vec![]),
        &[],
        None,
    );
    assert_eq!(value["event"], serde_json::json!("world-apply"));
    assert_eq!(value["tick"], serde_json::json!(11));
    assert_eq!(value["request"], serde_json::json!("req-9"));
    assert_eq!(value["revision"], serde_json::json!(7));
    assert_eq!(value["observation"], serde_json::json!(3));
    assert_eq!(value["delivery"], serde_json::json!("accepted"));
    assert_eq!(value["command"], serde_json::json!("send"));
    assert_eq!(value["command_result"], serde_json::json!("none"));
    assert_eq!(value["stats"]["membership_writes"], serde_json::json!(1));
    assert_eq!(value["stats"]["held"], serde_json::json!(2));
    assert_eq!(value["stats"]["migration_total"], serde_json::json!(0));
    assert_eq!(value["stats"]["migration_proven"], serde_json::json!(0));
    let rows = value["members"].as_array().expect("member rows");
    assert_eq!(rows.len(), MAX_APPLY_DIAG_ATTEMPTS);
    assert_eq!(
        value["members_omitted"],
        serde_json::json!(20 - MAX_APPLY_DIAG_ATTEMPTS)
    );
    assert_eq!(rows[0]["setter"], serde_json::json!("accepted"));
    assert_eq!(rows[1]["setter"], serde_json::json!("refused"));
    assert_eq!(rows[2]["setter"], serde_json::json!("threw"));
    assert_eq!(rows[0]["ws"], serde_json::json!("w2"));
    assert_eq!(
        rows[0]["pre"],
        serde_json::json!({"kind": "logical", "out": "o1", "ws": "w0"})
    );
    assert!(rows[1]["pre"].is_null());
    let view_rows = value["views"].as_array().expect("view rows");
    assert!(view_rows.is_empty());
    assert_eq!(value["views_omitted"], serde_json::json!(0));
    let scopes = value["held_scopes"].as_array().expect("held scopes");
    assert_eq!(scopes.len(), 1);
    assert_eq!(
        scopes[0]["scope"],
        serde_json::json!({"kind": "workspace", "out": "o1", "ws": "w2"})
    );
    assert_eq!(scopes[0]["authority"], serde_json::json!("hold"));
    assert_eq!(scopes[0]["reason"], serde_json::json!("gesture-barrier"));
    let transfers = value["desired_transfers"]
        .as_array()
        .expect("desired transfers");
    assert_eq!(transfers.len(), 1);
    assert_eq!(transfers[0]["kind"], serde_json::json!("window"));
    assert_eq!(transfers[0]["target_workspace"], serde_json::json!("w2"));
    assert_eq!(value["desired_transfers_omitted"], serde_json::json!(0));
    // Stage 4b FFC oracle: the exact reported hit plus the FFC switch flag
    // ride trace-only, never as policy input.
    assert_eq!(value["cursor_hit"], serde_json::json!("w2"));
    assert_eq!(value["ffc_enabled"], serde_json::json!(true));
    // No minted effects or dispatch rows on this transfer-only reply:
    // empty arrays with zero omission, never absent fields.
    assert_eq!(value["focus_effects"], serde_json::json!([]));
    assert_eq!(value["focus_effects_omitted"], serde_json::json!(0));
    assert_eq!(value["focus_dispatch"], serde_json::json!([]));
    assert_eq!(value["focus_dispatch_omitted"], serde_json::json!(0));
    // No frame writes and no published window-operation desire on this
    // reply (no window rows carry tokens): empty with zero omission.
    assert_eq!(value["frames"], serde_json::json!([]));
    assert_eq!(value["frames_omitted"], serde_json::json!(0));
    assert_eq!(value["desired_operations"], serde_json::json!([]));
    assert_eq!(value["desired_operations_omitted"], serde_json::json!(0));
    assert_eq!(
        value["fresh_route"]["focused_token"],
        serde_json::json!("w1")
    );
    // `focused_reported` derives from the CURRENT token, never from
    // the cached leg: a nonempty current token reports true even when
    // the cached leg is historical (or default).
    assert_eq!(
        value["fresh_route"]["focused_reported"],
        serde_json::json!(true)
    );
    assert_eq!(value["fresh_route"]["cursor"], serde_json::json!([10, 20]));
    assert_eq!(
        value["fresh_route"]["fresh_placement"],
        serde_json::json!("focused-output-last-focused")
    );
    let leg = &value["fresh_route"]["last_focused_leg"];
    assert_eq!(leg["basis"], serde_json::json!("retained"));
    assert_eq!(leg["chosen"], serde_json::json!("o2"));
    assert_eq!(leg["current"], serde_json::json!("o1"));
    assert_eq!(leg["retained"], serde_json::json!("o2"));
    // Empty current token reports false while the cached leg stands
    // apart under its explicit label.
    let stale = fresh_route_value(
        "",
        None,
        "focused-output-last-focused",
        "active-output",
        (
            Some("o1".to_owned()),
            Some("o2".to_owned()),
            Some("o2".to_owned()),
            "retained",
        ),
    );
    assert_eq!(stale["focused_reported"], serde_json::json!(false));
    assert_eq!(
        stale["last_focused_leg"]["basis"],
        serde_json::json!("retained")
    );
    assert!(stale["last_focused_leg"].is_object());
}

#[test]
fn diag_throttles_quiet_observation_ticks_only() {
    use tiler_core::world_report::{FrameAttempt, FrameSetter, MemberAttempt};
    let quiet = super::super::world_diff::ApplyStats::default();
    let empty_members: Vec<MemberAttempt> = Vec::new();
    let empty_views = Vec::new();
    let empty_frames: Vec<FrameAttempt> = Vec::new();
    let idle_reply = reply_shell();
    assert!(!should_log_apply(
        "observation",
        &quiet,
        &empty_members,
        &empty_views,
        &empty_frames,
        &[],
        &idle_reply,
    ));
    // Pure-held observation ticks stay quiet: steady-state holds with no
    // attempt carry no new evidence.
    let held_only = super::super::world_diff::ApplyStats {
        held: 5,
        ..Default::default()
    };
    assert!(!should_log_apply(
        "observation",
        &held_only,
        &empty_members,
        &empty_views,
        &empty_frames,
        &[],
        &idle_reply,
    ));
    // Commands always log, so a no-attempt Hold on a command still shows
    // as `held > 0` with empty attempt rows.
    assert!(should_log_apply(
        "send",
        &held_only,
        &empty_members,
        &empty_views,
        &empty_frames,
        &[],
        &idle_reply,
    ));
    assert!(should_log_apply(
        "observation",
        &quiet,
        &[MemberAttempt {
            operation_id: "op-3".to_owned(),
            window: WindowId("w3".to_owned()),
            target_output: OutputId("o1".to_owned()),
            target_workspace: "w2".to_owned(),
            disposition: tiler_core::world_report::MemberDisposition::Called(FrameSetter::Threw,),
            pre: None,
            post: None,
            attempt_ms: 3,
        }],
        &empty_views,
        &empty_frames,
        &[],
        &idle_reply,
    ));
    let writes = super::super::world_diff::ApplyStats {
        geometry_writes: 1,
        ..Default::default()
    };
    assert!(should_log_apply(
        "observation",
        &writes,
        &empty_members,
        &empty_views,
        &empty_frames,
        &[],
        &idle_reply,
    ));
    let stopped = super::super::world_diff::ApplyStats {
        stopped_mid_apply: true,
        held: 1,
        ..Default::default()
    };
    assert!(should_log_apply(
        "observation",
        &stopped,
        &empty_members,
        &empty_views,
        &empty_frames,
        &[],
        &idle_reply,
    ));
    // Any minted focus effect logs on observation ticks, dispatched or
    // held: the individual hold reason must reach the trace in the
    // exact FFC observation-only scenario. Idle ticks with no minted
    // effect stay quiet below.
    let dispatched_unproven = super::super::world_diff::ApplyStats {
        held: 1,
        focus_dispatch: vec![super::super::world_diff::FocusDispatchDiag {
            id: "ffc-w1".to_owned(),
            target: "w1".to_owned(),
            kind: "focus",
            dispatched: true,
            setter: "refused",
            foreground: false,
            hold: Some("foreground-unproven"),
            fg_baseline: None,
            fg_live: None,
            api: Some(super::super::world_diff::FOCUS_SETTER_API),
            call_mono_ms: Some(7),
            ret_mono_ms: Some(9),
            fg_proof_mono_ms: Some(10),
            gui_dispatch: Some("unknown".to_owned()),
            gui_landing: None,
            primitive_called: true,
            native_return: Some(false),
            hwnd: None,
            pid: None,
            creation: None,
            refusal_gate: None,
            refusal_reason: None,
            target_visible: None,
            target_cloaked: None,
            target_hidden: None,
            fg_identity: None,
            fg_gate_identity: None,
            fg_veto_kind: None,
            fg_readable: None,
            fg_shell: None,
            fg_fullscreen: None,
            fg_visible: None,
            fg_exe: None,
            desktop_exception: false,
        }],
        ..Default::default()
    };
    assert!(should_log_apply(
        "observation",
        &dispatched_unproven,
        &empty_members,
        &empty_views,
        &empty_frames,
        &[],
        &idle_reply,
    ));
    let held_no_setter = super::super::world_diff::ApplyStats {
        held: 1,
        focus_dispatch: vec![super::super::world_diff::FocusDispatchDiag {
            id: "ffc-w1".to_owned(),
            target: "w1".to_owned(),
            kind: "focus",
            dispatched: false,
            setter: "skipped",
            foreground: false,
            hold: Some("view-not-shown"),
            fg_baseline: None,
            fg_live: None,
            api: None,
            call_mono_ms: None,
            ret_mono_ms: None,
            fg_proof_mono_ms: None,
            gui_dispatch: None,
            gui_landing: None,
            primitive_called: false,
            native_return: None,
            hwnd: None,
            pid: None,
            creation: None,
            refusal_gate: None,
            refusal_reason: None,
            target_visible: None,
            target_cloaked: None,
            target_hidden: None,
            fg_identity: None,
            fg_gate_identity: None,
            fg_veto_kind: None,
            fg_readable: None,
            fg_shell: None,
            fg_fullscreen: None,
            fg_visible: None,
            fg_exe: None,
            desktop_exception: false,
        }],
        ..Default::default()
    };
    // Regression: a held minted effect is emitted, not lost to quiet.
    assert!(should_log_apply(
        "observation",
        &held_no_setter,
        &empty_members,
        &empty_views,
        &empty_frames,
        &[],
        &idle_reply,
    ));
    // Settlement-only observation ticks log: an observation-only
    // completion/refusal/abandonment carries no attempt and no write,
    // but the terminal verdict is new evidence and must reach the trace.
    let mut settled_reply = reply_shell();
    settled_reply
        .operation_settled
        .push(tiler_core::world_report::OperationEvent {
            window: WindowId("w2".to_owned()),
            kind: tiler_core::world_report::OperationKind::Clear,
            operation_id: "op-14".to_owned(),
            outcome: tiler_core::world_report::OperationOutcome::ClearContinuationRefused,
            cause: Some("constraints".to_owned()),
        });
    assert!(should_log_apply(
        "observation",
        &quiet,
        &empty_members,
        &empty_views,
        &empty_frames,
        &[],
        &settled_reply,
    ));
    // Frame-only observation ticks log: a fresh raw frame write with no
    // other evidence (e.g. the float half-snap native arrival) must
    // emit, so the attempt joins its desire on the trace.
    let frame_only = vec![FrameAttempt {
        window: WindowId("w9".to_owned()),
        target: tiler_core::geometry::Rect {
            x: 0,
            y: 0,
            w: 960,
            h: 1040,
        },
        disposition: FrameSetter::Accepted,
        readback: None,
        dpi_before: None,
        dpi_after: None,
        attempt_id: 0,
        attempt_ms: Some(5),
        purpose: FramePurpose::FloatPlacement {
            operation_id: "op-20".to_owned(),
            prewrite: None,
        },
    }];
    assert!(should_log_apply(
        "observation",
        &quiet,
        &empty_members,
        &empty_views,
        &frame_only,
        &[],
        &idle_reply,
    ));
}

fn pager_reply_with(foreground: &str, frame: tiler_core::geometry::Rect) -> WorldReplyV4 {
    use tiler_core::world_presentation::{PagerScreen, PagerWindow, PagerWorkspace};
    let mut reply = reply_shell();
    reply.presentation.foreground = foreground.to_owned();
    reply.presentation.pager = vec![PagerScreen {
        output: "out-a".to_owned(),
        workspaces: vec![PagerWorkspace {
            id: "ws-1".to_owned(),
            ordinal: 1,
            label: "Workspace 1".to_owned(),
            current: true,
            occupied: true,
            contains_focused: true,
            trailing: false,
            windows: vec![PagerWindow {
                window: WindowId("w1".to_owned()),
                frame,
            }],
        }],
        detached: Vec::new(),
    }];
    reply
}

#[test]
fn quiet_accepted_row_stays_silent_without_presentation_forcing() {
    use tiler_core::geometry::Rect;
    use tiler_core::world_report::FrameAttempt;
    let quiet = super::super::world_diff::ApplyStats::default();
    let empty_members: Vec<tiler_core::world_report::MemberAttempt> = Vec::new();
    let empty_views = Vec::new();
    let empty_frames: Vec<FrameAttempt> = Vec::new();
    let idle = reply_shell();
    let moved = pager_reply_with(
        "w1",
        Rect {
            x: 0,
            y: 0,
            w: 961,
            h: 540,
        },
    );
    let route = fresh_route_value(
        "",
        None,
        "focused-output-last-focused",
        "active-output",
        (None, None, None, "retained"),
    );
    let report = report_shell(vec![]);
    static QUIET_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = QUIET_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "tiler-world-quiet-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
        seq
    ));
    std::fs::create_dir_all(&dir).expect("trace log dir");
    // A quiet Accepted pass stays silent even when its pager renderer
    // content changed: presentation-only forcing is retired; the pump
    // pairs the stored proof with its own payload emission instead.
    let silent_log = dir.join("silent.log");
    let silent_owner = crate::owner_log::OwnerLog::disabled();
    assert!(!log_apply_diag(
        &silent_owner,
        true,
        41,
        &moved,
        "accepted",
        "observation",
        &quiet,
        &empty_members,
        &empty_views,
        None,
        &empty_frames,
        &[],
        route.clone(),
        None,
        false,
        &report,
        &[],
        None,
        (None, None),
        false,
        false,
        0,
    ));
    assert!(!silent_log.exists());
    // The identical no-op stays quiet: no attempts, no hover, no
    // settlement forces nothing.
    let quiet_log = dir.join("quiet.log");
    assert!(!log_apply_diag(
        &silent_owner,
        true,
        42,
        &idle,
        "accepted",
        "observation",
        &quiet,
        &empty_members,
        &empty_views,
        None,
        &empty_frames,
        &[],
        route,
        None,
        false,
        &report,
        &[],
        None,
        (None, None),
        false,
        false,
        0,
    ));
    assert!(!quiet_log.exists());
    // The trace gate still dominates: no row when trace is off, even
    // with a real presentation change.
    let dark_log = dir.join("dark.log");
    assert!(!log_apply_diag(
        &silent_owner,
        false,
        43,
        &moved,
        "accepted",
        "observation",
        &quiet,
        &empty_members,
        &empty_views,
        None,
        &empty_frames,
        &[],
        fresh_route_value(
            "",
            None,
            "focused-output-last-focused",
            "active-output",
            (None, None, None, "retained"),
        ),
        None,
        false,
        &report,
        &[],
        None,
        (None, None),
        false,
        false,
        0,
    ));
    assert!(!dark_log.exists());
}

#[test]
fn paired_proof_binds_unchanged_revision40() {
    // Blocker shape (world 39 / pager 40 on one tick): two accepted
    // replies with identical content except the revision both stay
    // silent on the ordinary world log, yet each builds an exact
    // report-bound proof row the pump can pair with its payload.
    use tiler_core::geometry::Rect;
    use tiler_core::world_report::FrameAttempt;
    let quiet = super::super::world_diff::ApplyStats::default();
    let empty_members: Vec<tiler_core::world_report::MemberAttempt> = Vec::new();
    let empty_views = Vec::new();
    let empty_frames: Vec<FrameAttempt> = Vec::new();
    let frame = Rect {
        x: 0,
        y: 0,
        w: 960,
        h: 540,
    };
    let screens = vec![screen_shell(
        "o1",
        Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 600,
        },
        Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 560,
        },
        8,
        8,
        true,
        true,
    )];
    let report = report_shell(screens);
    let mut rev39 = pager_reply_with("w1", frame);
    rev39.state_revision = 39;
    let mut rev40 = rev39.clone();
    rev40.state_revision = 40;
    for reply in [&rev39, &rev40] {
        assert!(
            !should_log_apply(
                "observation",
                &quiet,
                &empty_members,
                &empty_views,
                &empty_frames,
                &[],
                reply,
            ),
            "unchanged accept must stay silent on the ordinary log"
        );
    }
    let route = || {
        fresh_route_value(
            "",
            None,
            "focused-output-last-focused",
            "active-output",
            (None, None, None, "retained"),
        )
    };
    let row39 = apply_diag_value(
        41,
        &rev39,
        "accepted",
        "observation",
        &quiet,
        &empty_members,
        &empty_views,
        None,
        &empty_frames,
        &[],
        route(),
        None,
        false,
        &report,
        &[],
        None,
    );
    let row40 = apply_diag_value(
        42,
        &rev40,
        "accepted",
        "observation",
        &quiet,
        &empty_members,
        &empty_views,
        None,
        &empty_frames,
        &[],
        route(),
        None,
        false,
        &report,
        &[],
        None,
    );
    for (row, revision) in [(&row39, 39), (&row40, 40)] {
        assert_eq!(row["event"], serde_json::json!("world-apply"));
        assert_eq!(row["delivery"], serde_json::json!("accepted"));
        assert_eq!(row["revision"], serde_json::json!(revision));
        assert_eq!(row["observation"], serde_json::json!(3));
        assert_eq!(row["request"], serde_json::json!("req-9"));
        // Actual corresponding report provenance: paired geometry with
        // a numeric zero omission, never a null or missing field.
        assert_eq!(row["geometry_status"], serde_json::json!("paired"));
        assert_eq!(row["desired_geometry_omitted"], serde_json::json!(0));
        assert_eq!(
            row["geometry_report"]["request"],
            serde_json::json!("req-9")
        );
        assert_eq!(row["geometry_report"]["observation"], serde_json::json!(3));
    }
    assert_ne!(row39["revision"], row40["revision"]);
}

#[test]
fn paired_proof_row_is_honest_over_caps() {
    // Over-cap geometry stays honest in stored proof rows: the capped
    // rows render with the unbounded total behind the omitted count, so
    // the runner still fails closed instead of trusting a truncated
    // proof.
    use tiler_core::geometry::Rect;
    use tiler_core::world_report::FrameAttempt;
    let quiet = super::super::world_diff::ApplyStats::default();
    let empty_frames: Vec<FrameAttempt> = Vec::new();
    let mut screens = Vec::new();
    for n in 0..(MAX_APPLY_DIAG_SCREENS + 1) {
        screens.push(screen_shell(
            &format!("o{n}"),
            Rect {
                x: 0,
                y: 0,
                w: 800,
                h: 600,
            },
            Rect {
                x: 0,
                y: 0,
                w: 800,
                h: 560,
            },
            8,
            8,
            true,
            n == 0,
        ));
    }
    let report = report_shell(screens);
    let reply = reply_shell();
    let row = apply_diag_value(
        10,
        &reply,
        "accepted",
        "observation",
        &quiet,
        &[],
        &[],
        None,
        &empty_frames,
        &[],
        serde_json::json!({}),
        None,
        false,
        &report,
        &[],
        None,
    );
    assert_eq!(row["geometry_status"], serde_json::json!("paired"));
    assert_eq!(row["desired_geometry_omitted"], serde_json::json!(1));
    assert_eq!(
        row["desired_geometry"]
            .as_array()
            .expect("geometry rows")
            .len(),
        MAX_APPLY_DIAG_SCREENS
    );
}

#[test]
fn inflight_clearing_logs_quiet_observation() {
    // A pass that only cleared a remembered flight (landing,
    // supersession, or lifetime end) carries first-class evidence: the
    // observation tick emits its clearing row instead of staying quiet.
    use super::super::world_diff::InFlightEventDiag;
    let empty_members: Vec<tiler_core::world_report::MemberAttempt> = Vec::new();
    let empty_views = Vec::new();
    let empty_frames: Vec<tiler_core::world_report::FrameAttempt> = Vec::new();
    let idle_reply = reply_shell();
    let mut landed = super::super::world_diff::ApplyStats::default();
    landed.note_inflight(InFlightEventDiag {
        token: "w1".to_owned(),
        effect: "fx-1".to_owned(),
        cause: "landed-own",
        edge_event_ms: Some(31),
        edge_queued_mono_ms: Some(11),
        edge_drain_mono_ms: Some(13),
        resolve_mono_ms: 21,
        gui: Some("thread:7:active:1001:focus:1001".to_owned()),
        hwnd: Some(1001),
        pid: Some(2001),
        creation: Some("proc-1".to_owned()),
    });
    assert!(should_log_apply(
        "observation",
        &landed,
        &empty_members,
        &empty_views,
        &empty_frames,
        &[],
        &idle_reply,
    ));
    // Omitted-count-only evidence logs too: the fold itself is new.
    let folded = super::super::world_diff::ApplyStats {
        foreground_meta_omitted: 2,
        ..Default::default()
    };
    assert!(should_log_apply(
        "observation",
        &folded,
        &empty_members,
        &empty_views,
        &empty_frames,
        &[],
        &idle_reply,
    ));
}

#[test]
fn visibility_posts_log_quiet_observation() {
    // A pass whose only evidence is executed visibility posts (or
    // their omission past the row cap) emits its rows instead of
    // staying quiet. Rows name the executed host API and the
    // activation-affecting parameter, never intended-mode labels.
    use crate::product_hide::sys::{NA_POS_HIDE_FLAGS, VIEW_POST_API_POS, VisibilityPostDiag};
    let empty_members: Vec<tiler_core::world_report::MemberAttempt> = Vec::new();
    let empty_views = Vec::new();
    let empty_frames: Vec<tiler_core::world_report::FrameAttempt> = Vec::new();
    let idle_reply = reply_shell();
    let mut posted = super::super::world_diff::ApplyStats::default();
    posted.note_visibility_post(VisibilityPostDiag {
        hwnd: 1001,
        hide: true,
        api: VIEW_POST_API_POS,
        flags: Some(NA_POS_HIDE_FLAGS),
        cmd: None,
        posted: true,
        call_mono_ms: 11,
        ret_mono_ms: 13,
        poll_wait_ms: 26,
        poll_sleeps: 1,
        poll_outcome: "observed",
        ledger_ms: 3,
    });
    assert!(should_log_apply(
        "observation",
        &posted,
        &empty_members,
        &empty_views,
        &empty_frames,
        &[],
        &idle_reply,
    ));
    let value = apply_diag_value(
        9,
        &idle_reply,
        "accepted",
        "observation",
        &posted,
        &empty_members,
        &empty_views,
        None,
        &empty_frames,
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[],
        None,
    );
    let rows = value["visibility_posts"]
        .as_array()
        .expect("visibility rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["hwnd"], serde_json::json!(1001));
    assert_eq!(rows[0]["hide"], serde_json::json!(true));
    assert_eq!(rows[0]["api"], serde_json::json!(VIEW_POST_API_POS));
    assert_eq!(rows[0]["flags"], serde_json::json!(NA_POS_HIDE_FLAGS));
    assert_eq!(rows[0]["posted"], serde_json::json!(true));
    assert_eq!(rows[0]["poll_wait_ms"], serde_json::json!(26));
    assert_eq!(rows[0]["poll_sleeps"], serde_json::json!(1));
    assert_eq!(rows[0]["poll_outcome"], serde_json::json!("observed"));
    assert_eq!(rows[0]["ledger_ms"], serde_json::json!(3));
    assert_eq!(value["visibility_posts_omitted"], serde_json::json!(0));
    assert_eq!(value["frame_posts"], serde_json::json!([]));
    assert_eq!(value["frame_posts_omitted"], serde_json::json!(0));
    // Omitted-count-only evidence logs too.
    let folded = super::super::world_diff::ApplyStats {
        visibility_total: 9,
        ..Default::default()
    };
    assert!(should_log_apply(
        "observation",
        &folded,
        &empty_members,
        &empty_views,
        &empty_frames,
        &[],
        &idle_reply,
    ));
    // Over-cap source storage stays honest in world-apply: the capped
    // rows render with the unbounded total behind the omitted count.
    use super::super::world_diff::MAX_VISIBILITY_DIAG;
    let mut capped = super::super::world_diff::ApplyStats::default();
    for n in 0..(MAX_VISIBILITY_DIAG + 3) {
        capped.note_visibility_post(VisibilityPostDiag {
            hwnd: 2000 + n as u64,
            hide: true,
            api: VIEW_POST_API_POS,
            flags: Some(NA_POS_HIDE_FLAGS),
            cmd: None,
            posted: true,
            call_mono_ms: 11,
            ret_mono_ms: 13,
            poll_wait_ms: 0,
            poll_sleeps: 0,
            poll_outcome: "not-run",
            ledger_ms: 0,
        });
    }
    let capped_value = apply_diag_value(
        10,
        &idle_reply,
        "accepted",
        "observation",
        &capped,
        &empty_members,
        &empty_views,
        None,
        &empty_frames,
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[],
        None,
    );
    assert_eq!(
        capped_value["visibility_posts"]
            .as_array()
            .expect("capped visibility rows")
            .len(),
        MAX_VISIBILITY_DIAG
    );
    assert_eq!(
        capped_value["visibility_posts_omitted"],
        serde_json::json!(3)
    );
}

/// Shared batch attribution serializes alongside the preserved post
/// rows at world-apply: one poll note per batch phase plus the summed
/// bulk ledger time, counted once at batch level while the batch rows
/// themselves keep zero per-row poll/ledger fields.
#[test]
fn visibility_batch_attribution_serializes_with_posts() {
    use crate::product_hide::sys::{PollNote, VIEW_POST_API_POS, VisibilityPostDiag};
    let empty_members: Vec<tiler_core::world_report::MemberAttempt> = Vec::new();
    let empty_views = Vec::new();
    let empty_frames: Vec<tiler_core::world_report::FrameAttempt> = Vec::new();
    let idle_reply = reply_shell();
    let mut stats = super::super::world_diff::ApplyStats::default();
    stats.note_visibility_post(VisibilityPostDiag {
        hwnd: 7001,
        hide: true,
        api: VIEW_POST_API_POS,
        flags: None,
        cmd: None,
        posted: true,
        call_mono_ms: 11,
        ret_mono_ms: 13,
        poll_wait_ms: 0,
        poll_sleeps: 0,
        poll_outcome: "batch",
        ledger_ms: 0,
    });
    stats
        .visibility_batch_polls
        .push(crate::product_hide::sys::BatchPollNote {
            first_ordinal: 0,
            count: 1,
            hide: true,
            poll: PollNote {
                wait_ms: 37,
                sleeps: 2,
                outcome: "batch-observed",
            },
            ledger_ms: 11,
        });
    stats.visibility_batch_ledger_ms = 11;
    let value = apply_diag_value(
        11,
        &idle_reply,
        "accepted",
        "observation",
        &stats,
        &empty_members,
        &empty_views,
        None,
        &empty_frames,
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[],
        None,
    );
    let rows = value["visibility_posts"]
        .as_array()
        .expect("visibility rows");
    assert_eq!(rows.len(), 1, "original post rows are preserved");
    assert_eq!(rows[0]["poll_outcome"], "batch");
    assert_eq!(rows[0]["poll_wait_ms"], 0);
    assert_eq!(rows[0]["ledger_ms"], 0);
    let polls = value["visibility_batch_polls"]
        .as_array()
        .expect("batch poll notes");
    assert_eq!(polls.len(), 1);
    assert_eq!(polls[0]["wait_ms"], 37);
    assert_eq!(polls[0]["sleeps"], 2);
    assert_eq!(polls[0]["outcome"], "batch-observed");
    let batches = value["visibility_batches"]
        .as_array()
        .expect("batch join details");
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0]["first_ordinal"], 0);
    assert_eq!(batches[0]["count"], 1);
    assert_eq!(batches[0]["hide"], true);
    assert_eq!(batches[0]["wait_ms"], 37);
    assert_eq!(batches[0]["outcome"], "batch-observed");
    assert_eq!(batches[0]["ledger_ms"], 11);
    assert_eq!(value["visibility_batch_ledger_ms"], 11);
}

/// Executed geometry setters serialize honestly: frame rows render
/// with stamps/duration, over-cap totals fold into the omitted count,
/// and a frame-only pass logs (never quiet).
#[test]
fn frame_posts_serialize_and_log() {
    use super::super::world_diff::{ApplyStats as DiagStats, FramePostDiag, MAX_FRAME_POST_DIAG};
    let empty_members: Vec<tiler_core::world_report::MemberAttempt> = Vec::new();
    let empty_views = Vec::new();
    let empty_frames: Vec<tiler_core::world_report::FrameAttempt> = Vec::new();
    let idle_reply = reply_shell();
    let mut stats = DiagStats::default();
    for n in 0..(MAX_FRAME_POST_DIAG + 2) {
        stats.note_frame_post(FramePostDiag {
            hwnd: 3000 + n as u64,
            call_mono_ms: 20,
            ret_mono_ms: 21,
            duration_us: 42,
        });
    }
    assert!(should_log_apply(
        "observation",
        &stats,
        &empty_members,
        &empty_views,
        &empty_frames,
        &[],
        &idle_reply,
    ));
    let value = apply_diag_value(
        11,
        &idle_reply,
        "accepted",
        "observation",
        &stats,
        &empty_members,
        &empty_views,
        None,
        &empty_frames,
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[],
        None,
    );
    let rows = value["frame_posts"].as_array().expect("frame rows");
    assert_eq!(rows.len(), MAX_FRAME_POST_DIAG);
    assert_eq!(rows[0]["hwnd"], serde_json::json!(3000));
    assert_eq!(rows[0]["call_mono_ms"], serde_json::json!(20));
    assert_eq!(rows[0]["ret_mono_ms"], serde_json::json!(21));
    assert_eq!(rows[0]["duration_us"], serde_json::json!(42));
    assert_eq!(value["frame_posts_omitted"], serde_json::json!(2));
}

#[test]
fn diag_per_phase_stamps_join_receipt_to_attempts_and_staged_counts() {
    // End-to-end measurement join on one row: per-attempt actuation
    // stamps (every show issued) plus staged phase counts plus the
    // fresh receipt proof ride with the command vocabulary, so a live
    // leg can bind command receipt to each observed required phase
    // (shows issued, arrivals proven, focus confirmed, departures
    // hidden) with no new native query. Unavailable staged phases stay
    // honest zeros, never absent keys.
    use tiler_core::world_report::{FrameSetter, MemberAttempt};
    let members = vec![MemberAttempt {
        operation_id: "op-3".to_owned(),
        window: WindowId("w3".to_owned()),
        target_output: OutputId("o1".to_owned()),
        target_workspace: "ws2".to_owned(),
        disposition: tiler_core::world_report::MemberDisposition::Called(FrameSetter::Threw),
        pre: None,
        post: Some(WorkspaceRef::Logical {
            output: OutputId("o1".to_owned()),
            workspace: WorkspaceId("ws2".to_owned()),
        }),
        attempt_ms: 31,
    }];
    let views = vec![LogicalViewWrite {
        operation_id: "op-7".to_owned(),
        target_output: OutputId("o1".to_owned()),
        target_workspace: "ws2".to_owned(),
        disposition: FrameSetter::Threw,
        pre: Some("ws1".to_owned()),
        post: Some("ws2".to_owned()),
        baseline: Some("ws1".to_owned()),
        attempt_ms: 32,
    }];
    let mut stats = stats_shell();
    stats.staged_reveals = 1;
    stats.staged_focus = 1;
    assert_eq!(stats.staged_hides, 0);
    let value = apply_diag_value(
        9,
        &reply_shell(),
        "accepted",
        "select-workspace",
        &stats,
        &members,
        &views,
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[("o1".to_owned(), "ws2".to_owned())],
        Some(40),
    );
    assert_eq!(value["members"][0]["attempt_ms"], serde_json::json!(31));
    assert_eq!(value["views"][0]["attempt_ms"], serde_json::json!(32));
    assert_eq!(value["views"][0]["out"], serde_json::json!("o1"));
    assert_eq!(value["views"][0]["ws"], serde_json::json!("ws2"));
    assert_eq!(value["stats"]["staged_reveals"], serde_json::json!(1));
    assert_eq!(value["stats"]["staged_focus"], serde_json::json!(1));
    assert_eq!(value["stats"]["staged_hides"], serde_json::json!(0));
    assert_eq!(
        value["receipt_views"],
        serde_json::json!([{"output": "o1", "view": "ws2"}])
    );
    assert_eq!(value["receipt_proof_mono_ms"], serde_json::json!(40));
}

#[test]
fn diag_phase_stamps_cover_show_arrival_departure_and_homing() {
    // New phase stamps ride the same row with exact joins: staged
    // arrival pre-proof plus post-apply homing rows (target-filtered)
    // plus departure proof, with empty phases staying null/empty.
    let mut stats = stats_shell();
    stats.show_posts_done_mono_ms = Some(34);
    stats.arrivals_visible_mono_ms = Some(35);
    stats.departures_hidden_mono_ms = Some(37);
    stats.receipt_homing = vec![("w3".to_owned(), "o1".to_owned(), "ws2".to_owned())];
    stats.receipt_homing_total = 1;
    let value = apply_diag_value(
        9,
        &reply_shell(),
        "accepted",
        "select-workspace",
        &stats,
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[("o1".to_owned(), "ws2".to_owned())],
        Some(40),
    );
    assert_eq!(
        value["stats"]["show_posts_done_mono_ms"],
        serde_json::json!(34)
    );
    assert_eq!(
        value["stats"]["arrivals_visible_mono_ms"],
        serde_json::json!(35)
    );
    assert_eq!(
        value["stats"]["departures_hidden_mono_ms"],
        serde_json::json!(37)
    );
    assert_eq!(
        value["receipt_homing"],
        serde_json::json!([{"window": "w3", "output": "o1", "view": "ws2"}])
    );
    assert_eq!(value["receipt_homing_omitted"], serde_json::json!(0));
    // Empty arrival stays N/A: null stamps plus empty maps, never
    // fabricated success.
    let empty = apply_diag_value(
        10,
        &reply_shell(),
        "accepted",
        "select-workspace",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[],
        Some(41),
    );
    assert!(empty["stats"]["show_posts_done_mono_ms"].is_null());
    assert!(empty["stats"]["arrivals_visible_mono_ms"].is_null());
    assert!(empty["stats"]["departures_hidden_mono_ms"].is_null());
    assert_eq!(empty["receipt_homing"], serde_json::json!([]));
    assert_eq!(empty["receipt_homing_omitted"], serde_json::json!(0));
}

#[test]
fn diag_emitted_row_carries_command_receipt_stamp() {
    // The emitted world-apply row carries the pass-entry owner-clock
    // receipt stamp, so end-to-end latency reads command receipt to
    // last observed phase with no new query and no payload bytes.
    let dir = std::env::temp_dir().join(format!(
        "tiler-recv-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("dir");
    let log = dir.join("recv.log");
    let recv_owner = crate::owner_log::OwnerLog::proof_at(&log);
    assert!(log_apply_diag(
        &recv_owner,
        true,
        9,
        &reply_shell(),
        "accepted",
        "select-workspace",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[],
        None,
        (None, None),
        false,
        false,
        4242,
    ));
    recv_owner.shutdown();
    let text = std::fs::read_to_string(&log).expect("row");
    let row: serde_json::Value = serde_json::from_str(text.trim()).expect("row is one JSON line");
    assert_eq!(row["recv_mono_ms"], serde_json::json!(4242));
    assert_eq!(row["command"], serde_json::json!("select-workspace"));
}

#[test]
fn diag_held_focus_dispatch_carries_hold_reason() {
    // The held observation oracle: a minted-but-held FFC effect rides
    // with its individual hold reason, so the live leg can attribute a
    // quiet native focus to a held dispatch rather than an absent hit.
    let mut reply = reply_shell();
    reply.focus_request = Some(tiler_core::world_report::FocusRequest {
        id: "ffc-w1".to_owned(),
        target: tiler_core::world_report::FocusTarget::Window(WindowId("w1".to_owned())),
        issued_revision: 1,
        cause: tiler_core::world_report::FocusRequestCause::ExplicitCommand,
        output: OutputId("o1".to_owned()),
        workspace: "ws-a".to_owned(),
        cmd_seq: None,
        after_shown: None,
    });
    let stats = super::super::world_diff::ApplyStats {
        held: 1,
        focus_dispatch: vec![super::super::world_diff::FocusDispatchDiag {
            id: "ffc-w1".to_owned(),
            target: "w1".to_owned(),
            kind: "focus",
            dispatched: false,
            setter: "skipped",
            foreground: false,
            hold: Some("view-not-shown"),
            fg_baseline: None,
            fg_live: None,
            api: None,
            call_mono_ms: None,
            ret_mono_ms: None,
            fg_proof_mono_ms: None,
            gui_dispatch: None,
            gui_landing: None,
            primitive_called: false,
            native_return: None,
            hwnd: None,
            pid: None,
            creation: None,
            refusal_gate: None,
            refusal_reason: None,
            target_visible: None,
            target_cloaked: None,
            target_hidden: None,
            fg_identity: None,
            fg_gate_identity: None,
            fg_veto_kind: None,
            fg_readable: None,
            fg_shell: None,
            fg_fullscreen: None,
            fg_visible: None,
            fg_exe: None,
            desktop_exception: false,
        }],
        ..Default::default()
    };
    let value = apply_diag_value(
        15,
        &reply,
        "accepted",
        "observation",
        &stats,
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        Some("w1".to_owned()),
        true,
        &report_shell(vec![]),
        &[],
        None,
    );
    assert_eq!(value["cursor_hit"], serde_json::json!("w1"));
    let minted = value["focus_effects"].as_array().expect("effects");
    assert_eq!(minted.len(), 1);
    assert_eq!(minted[0]["id"], serde_json::json!("ffc-w1"));
    let dispatch = value["focus_dispatch"].as_array().expect("dispatch");
    assert_eq!(dispatch.len(), 1);
    assert_eq!(dispatch[0]["dispatched"], serde_json::json!(false));
    assert_eq!(dispatch[0]["setter"], serde_json::json!("skipped"));
    assert_eq!(dispatch[0]["foreground"], serde_json::json!(false));
    assert_eq!(dispatch[0]["hold"], serde_json::json!("view-not-shown"));
    assert!(dispatch[0]["fg_baseline"].is_null());
    assert!(dispatch[0]["fg_live"].is_null());
    // Skipped setters carry no call window, API, or dispatch-time GUI
    // read: nulls, never fabricated zeros.
    assert!(dispatch[0]["api"].is_null());
    assert!(dispatch[0]["call_mono_ms"].is_null());
    assert!(dispatch[0]["ret_mono_ms"].is_null());
    assert!(dispatch[0]["gui_dispatch"].is_null());
    assert!(dispatch[0]["native_return"].is_null());
    // No flight ended this pass: the clearing array is empty with a
    // zero total, not an absent field.
    assert_eq!(value["inflight_events"], serde_json::json!([]));
    assert_eq!(value["inflight_events_omitted"], serde_json::json!(0));
    // No foreground-edge metadata folded this pass either: the sidecar
    // omission rides the same diag, zero when nothing folded.
    assert_eq!(value["foreground_meta_omitted"], serde_json::json!(0));
}

#[test]
fn diag_focus_refusal_detail_rides_only_refusal_rows() {
    // Refusal-only volume: the six refusal keys exist solely on traced
    // `Ok(false)` veto rows. A traced move/size refusal projects its
    // gate plus safe state accurately, while success and skipped rows in
    // the same pass carry no such keys at all (absent, never null).
    fn dispatch_row(
        id: &str,
        setter: &'static str,
        foreground: bool,
        hold: Option<&'static str>,
        primitive_called: bool,
        refusal_gate: Option<&'static str>,
    ) -> super::super::world_diff::FocusDispatchDiag {
        super::super::world_diff::FocusDispatchDiag {
            id: id.to_owned(),
            target: "w1".to_owned(),
            kind: "focus",
            dispatched: true,
            setter,
            foreground,
            hold,
            fg_baseline: None,
            fg_live: None,
            api: None,
            call_mono_ms: None,
            ret_mono_ms: None,
            fg_proof_mono_ms: None,
            gui_dispatch: None,
            gui_landing: None,
            primitive_called,
            native_return: None,
            hwnd: Some(61001),
            pid: Some(2301),
            creation: Some("proc-308".to_owned()),
            refusal_gate,
            refusal_reason: None,
            target_visible: Some(true),
            target_cloaked: Some(false),
            target_hidden: Some(true),
            fg_identity: Some("none"),
            fg_gate_identity: None,
            fg_veto_kind: None,
            fg_readable: None,
            fg_shell: None,
            fg_fullscreen: None,
            fg_visible: None,
            fg_exe: None,
            desktop_exception: false,
        }
    }
    let reply = reply_shell();
    let stats = super::super::world_diff::ApplyStats {
        held: 2,
        focus_dispatch: vec![
            dispatch_row(
                "ffc-refused",
                "refused",
                false,
                Some("foreground-unproven"),
                false,
                Some("move-size-veto"),
            ),
            super::super::world_diff::FocusDispatchDiag {
                refusal_gate: None,
                refusal_reason: None,
                target_visible: None,
                target_cloaked: None,
                target_hidden: None,
                fg_identity: None,
                fg_gate_identity: None,
                fg_veto_kind: None,
                fg_readable: None,
                fg_shell: None,
                fg_fullscreen: None,
                fg_visible: None,
                fg_exe: None,
                ..dispatch_row("ffc-ok", "accepted", true, None, true, None)
            },
            super::super::world_diff::FocusDispatchDiag {
                refusal_gate: None,
                refusal_reason: None,
                target_visible: None,
                target_cloaked: None,
                target_hidden: None,
                fg_identity: None,
                fg_gate_identity: None,
                fg_veto_kind: None,
                fg_readable: None,
                fg_shell: None,
                fg_fullscreen: None,
                fg_visible: None,
                fg_exe: None,
                ..dispatch_row(
                    "ffc-skipped",
                    "skipped",
                    false,
                    Some("view-not-shown"),
                    false,
                    None,
                )
            },
        ],
        ..Default::default()
    };
    let value = apply_diag_value(
        15,
        &reply,
        "accepted",
        "observation",
        &stats,
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        Some("w1".to_owned()),
        true,
        &report_shell(vec![]),
        &[],
        None,
    );
    let dispatch = value["focus_dispatch"].as_array().expect("dispatch");
    assert_eq!(dispatch.len(), 3);
    // Traced refusal: gate plus safe state projected accurately.
    assert_eq!(
        dispatch[0]["refusal_gate"],
        serde_json::json!("move-size-veto")
    );
    assert!(dispatch[0]["refusal_reason"].is_null());
    assert_eq!(dispatch[0]["target_visible"], serde_json::json!(true));
    assert_eq!(dispatch[0]["target_cloaked"], serde_json::json!(false));
    assert_eq!(dispatch[0]["target_hidden"], serde_json::json!(true));
    assert_eq!(dispatch[0]["fg_identity"], serde_json::json!("none"));
    // A non-focus-write gate carries no gate-time keys either.
    for key in [
        "fg_gate_identity",
        "fg_veto_kind",
        "fg_readable",
        "fg_shell",
        "fg_fullscreen",
        "fg_visible",
        "fg_exe",
    ] {
        assert!(
            dispatch[0].get(key).is_none(),
            "non-focus-write refusal row carries {key}"
        );
    }
    // Success and skipped rows: keys absent, never null.
    for row in dispatch.iter().skip(1) {
        for key in [
            "refusal_gate",
            "refusal_reason",
            "target_visible",
            "target_cloaked",
            "target_hidden",
            "fg_identity",
            "fg_gate_identity",
            "fg_veto_kind",
            "fg_readable",
            "fg_shell",
            "fg_fullscreen",
            "fg_visible",
            "fg_exe",
        ] {
            assert!(row.get(key).is_none(), "non-refusal row carries {key}");
        }
    }
}

#[test]
fn diag_focus_write_veto_gate_detail_rides_refusal_row() {
    // Gate-time volume: a traced `focus-write-veto` refusal projects
    // the veto's own attribution (relation, kind, readability, shell,
    // fullscreen, visibility, exe basename) while a same-pass success
    // row omits every refusal key.
    fn veto_row() -> super::super::world_diff::FocusDispatchDiag {
        super::super::world_diff::FocusDispatchDiag {
            id: "ffc-veto".to_owned(),
            target: "w1".to_owned(),
            kind: "focus",
            dispatched: true,
            setter: "refused",
            foreground: false,
            hold: Some("foreground-unproven"),
            fg_baseline: None,
            fg_live: None,
            api: None,
            call_mono_ms: None,
            ret_mono_ms: None,
            fg_proof_mono_ms: None,
            gui_dispatch: None,
            gui_landing: None,
            primitive_called: false,
            native_return: None,
            hwnd: Some(61001),
            pid: Some(2301),
            creation: Some("proc-308".to_owned()),
            refusal_gate: Some("focus-write-veto"),
            refusal_reason: None,
            target_visible: Some(true),
            target_cloaked: Some(false),
            target_hidden: Some(false),
            fg_identity: Some("other"),
            fg_gate_identity: Some("other"),
            fg_veto_kind: Some("readable-fullscreen"),
            fg_readable: Some(true),
            fg_shell: Some(true),
            fg_fullscreen: Some(true),
            fg_visible: Some(true),
            fg_exe: Some("explorer.exe".to_owned()),
            desktop_exception: false,
        }
    }
    let reply = reply_shell();
    let mut stats = super::super::world_diff::ApplyStats {
        held: 1,
        focus_dispatch: vec![
            veto_row(),
            super::super::world_diff::FocusDispatchDiag {
                id: "ffc-ok".to_owned(),
                ..veto_row()
            },
        ],
        ..Default::default()
    };
    // Rewrite the second row as a proven success with no refusal
    // detail (struct-update above copies the veto base first).
    stats.focus_dispatch[1].setter = "accepted";
    stats.focus_dispatch[1].foreground = true;
    stats.focus_dispatch[1].hold = None;
    stats.focus_dispatch[1].refusal_gate = None;
    stats.focus_dispatch[1].refusal_reason = None;
    stats.focus_dispatch[1].target_visible = None;
    stats.focus_dispatch[1].target_cloaked = None;
    stats.focus_dispatch[1].target_hidden = None;
    stats.focus_dispatch[1].fg_identity = None;
    stats.focus_dispatch[1].fg_gate_identity = None;
    stats.focus_dispatch[1].fg_veto_kind = None;
    stats.focus_dispatch[1].fg_readable = None;
    stats.focus_dispatch[1].fg_shell = None;
    stats.focus_dispatch[1].fg_fullscreen = None;
    stats.focus_dispatch[1].fg_visible = None;
    stats.focus_dispatch[1].fg_exe = None;
    let value = apply_diag_value(
        15,
        &reply,
        "accepted",
        "observation",
        &stats,
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        Some("w1".to_owned()),
        true,
        &report_shell(vec![]),
        &[],
        None,
    );
    let dispatch = value["focus_dispatch"].as_array().expect("dispatch");
    assert_eq!(dispatch.len(), 2);
    assert_eq!(
        dispatch[0]["refusal_gate"],
        serde_json::json!("focus-write-veto")
    );
    assert_eq!(dispatch[0]["fg_gate_identity"], serde_json::json!("other"));
    assert_eq!(
        dispatch[0]["fg_veto_kind"],
        serde_json::json!("readable-fullscreen")
    );
    assert_eq!(dispatch[0]["fg_readable"], serde_json::json!(true));
    assert_eq!(dispatch[0]["fg_shell"], serde_json::json!(true));
    assert_eq!(dispatch[0]["fg_fullscreen"], serde_json::json!(true));
    assert_eq!(dispatch[0]["fg_visible"], serde_json::json!(true));
    assert_eq!(dispatch[0]["fg_exe"], serde_json::json!("explorer.exe"));
    for key in [
        "refusal_gate",
        "refusal_reason",
        "target_visible",
        "target_cloaked",
        "target_hidden",
        "fg_identity",
        "fg_gate_identity",
        "fg_veto_kind",
        "fg_readable",
        "fg_shell",
        "fg_fullscreen",
        "fg_visible",
        "fg_exe",
        "desktop_exception",
    ] {
        assert!(dispatch[1].get(key).is_none(), "success row carries {key}");
    }
}

#[test]
fn diag_desktop_exception_key_rides_only_exception_rows() {
    // The exact-desktop marker serializes solely on dispatches that
    // used the exception; every other row omits the key entirely
    // (never `false`), preserving the prior row shape for parsers.
    fn exception_row() -> super::super::world_diff::FocusDispatchDiag {
        super::super::world_diff::FocusDispatchDiag {
            id: "fx-7".to_owned(),
            target: "w6".to_owned(),
            kind: "focus",
            dispatched: true,
            setter: "accepted",
            foreground: false,
            hold: Some("foreground-unproven"),
            fg_baseline: None,
            fg_live: None,
            api: Some(super::super::world_diff::FOCUS_SETTER_API),
            call_mono_ms: Some(7),
            ret_mono_ms: Some(9),
            fg_proof_mono_ms: Some(10),
            gui_dispatch: None,
            gui_landing: None,
            primitive_called: true,
            native_return: Some(true),
            hwnd: Some(120_001),
            pid: Some(2401),
            creation: Some("proc-401".to_owned()),
            refusal_gate: None,
            refusal_reason: None,
            target_visible: None,
            target_cloaked: None,
            target_hidden: None,
            fg_identity: None,
            fg_gate_identity: None,
            fg_veto_kind: None,
            fg_readable: None,
            fg_shell: None,
            fg_fullscreen: None,
            fg_visible: None,
            fg_exe: None,
            desktop_exception: true,
        }
    }
    let reply = reply_shell();
    let stats = super::super::world_diff::ApplyStats {
        focus_dispatch: vec![exception_row()],
        ..Default::default()
    };
    let value = apply_diag_value(
        17,
        &reply,
        "accepted",
        "select-workspace",
        &stats,
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        Some("w0".to_owned()),
        false,
        &report_shell(vec![]),
        &[],
        None,
    );
    let dispatch = value["focus_dispatch"].as_array().expect("dispatch");
    assert_eq!(dispatch.len(), 1);
    assert_eq!(dispatch[0]["desktop_exception"], serde_json::json!(true));
}

#[test]
fn diag_focus_oracle_bounds_rows_and_omits_honestly() {
    // Minted FFC effects plus per-effect dispatch rows ride bounded
    // with honest omission: the oracle distinguishes dispatched from
    // held without a per-window dump.
    let mut reply = reply_shell();
    reply.focus_request = Some(tiler_core::world_report::FocusRequest {
        id: "ffc-w0".to_owned(),
        target: tiler_core::world_report::FocusTarget::Window(WindowId("w0".to_owned())),
        issued_revision: 1,
        cause: tiler_core::world_report::FocusRequestCause::ExplicitCommand,
        output: OutputId("o1".to_owned()),
        workspace: "ws-a".to_owned(),
        cmd_seq: None,
        after_shown: None,
    });
    let stats = super::super::world_diff::ApplyStats {
        effects: 1,
        held: 9,
        focus_dispatch: (0..10)
            .map(|n| super::super::world_diff::FocusDispatchDiag {
                id: format!("ffc-w{n}"),
                target: format!("w{n}"),
                kind: "focus",
                dispatched: n == 0,
                setter: if n == 0 { "accepted" } else { "skipped" },
                foreground: n == 0,
                hold: if n == 0 { None } else { Some("view-not-shown") },
                fg_baseline: None,
                fg_live: None,
                api: None,
                call_mono_ms: None,
                ret_mono_ms: None,
                fg_proof_mono_ms: None,
                gui_dispatch: None,
                gui_landing: None,
                primitive_called: false,
                native_return: None,
                hwnd: None,
                pid: None,
                creation: None,
                refusal_gate: None,
                refusal_reason: None,
                target_visible: None,
                target_cloaked: None,
                target_hidden: None,
                fg_identity: None,
                fg_gate_identity: None,
                fg_veto_kind: None,
                fg_readable: None,
                fg_shell: None,
                fg_fullscreen: None,
                fg_visible: None,
                fg_exe: None,
                desktop_exception: false,
            })
            .collect(),
        ..Default::default()
    };
    let value = apply_diag_value(
        14,
        &reply,
        "accepted",
        "observation",
        &stats,
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        Some("w0".to_owned()),
        true,
        &report_shell(vec![]),
        &[],
        None,
    );
    assert_eq!(value["cursor_hit"], serde_json::json!("w0"));
    assert_eq!(value["ffc_enabled"], serde_json::json!(true));
    let minted = value["focus_effects"].as_array().expect("effects");
    assert_eq!(minted.len(), 1);
    assert_eq!(minted[0]["id"], serde_json::json!("ffc-w0"));
    assert_eq!(minted[0]["target"], serde_json::json!("w0"));
    assert_eq!(minted[0]["kind"], serde_json::json!("explicit-command"));
    assert_eq!(value["focus_effects_omitted"], serde_json::json!(0));
    let dispatch = value["focus_dispatch"].as_array().expect("dispatch");
    assert_eq!(dispatch.len(), MAX_APPLY_DIAG_FOCUS);
    assert_eq!(dispatch[0]["dispatched"], serde_json::json!(true));
    assert_eq!(dispatch[0]["setter"], serde_json::json!("accepted"));
    // Immediate foreground proof rides even when false: the held row
    // below carries explicit false, never a missing field.
    assert_eq!(dispatch[0]["foreground"], serde_json::json!(true));
    assert!(dispatch[0]["hold"].is_null());
    assert_eq!(dispatch[1]["dispatched"], serde_json::json!(false));
    assert_eq!(dispatch[1]["foreground"], serde_json::json!(false));
    assert_eq!(dispatch[1]["hold"], serde_json::json!("view-not-shown"));
    assert_eq!(value["focus_dispatch_omitted"], serde_json::json!(0));
}

#[test]
fn diag_never_reports_applied_from_setter_counts() {
    // Setter-side write counts with no raw attempts must not fabricate
    // a proof row: only the diff's own attempt rows speak.
    let reply = reply_shell();
    let stats = super::super::world_diff::ApplyStats {
        geometry_writes: 3,
        held: 1,
        ..Default::default()
    };
    let empty_members: Vec<tiler_core::world_report::MemberAttempt> = Vec::new();
    let empty_views = Vec::new();
    let value = apply_diag_value(
        12,
        &reply,
        "accepted",
        "send",
        &stats,
        &empty_members,
        &empty_views,
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[],
        None,
    );
    let rows = value["members"].as_array().expect("member rows");
    assert!(rows.is_empty());
    assert_eq!(value["members_omitted"], serde_json::json!(0));
    assert_eq!(value["stats"]["geometry_writes"], serde_json::json!(3));
}

#[test]
fn diag_command_kind_is_redacted_vocab() {
    let send = WorldCommand::Send {
        window: tiler_core::directional::WindowSubject::Window(WindowId("w1".to_owned())),
        target_output: OutputId("o1".to_owned()),
        target_workspace: WorkspaceId("w2".to_owned()),
        follow: true,
    };
    assert_eq!(world_command_kind(&send), "send");
    let reply = reply_shell();
    let stats = super::super::world_diff::ApplyStats::default();
    let value = apply_diag_value(
        13,
        &reply,
        "accepted",
        world_command_kind(&send),
        &stats,
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[],
        None,
    );
    assert_eq!(value["command"], serde_json::json!("send"));
    let rendered = value.to_string();
    assert!(!rendered.contains(".exe"));
}

#[test]
fn diag_frames_and_desired_operations_stay_separate_and_bounded() {
    // Truthful pending desire vs actual attempts vs terminal verdict:
    // published `frame_operation` tokens ride
    // `desired_operations`, actual apply-produced writes ride `frames`,
    // and the core verdict rides `operation_settled`. Desire never
    // claims arrival; only the event proves the retained binding
    // retired. Rows stay bounded with honest omitted counts.
    use tiler_core::world_report::{
        FrameAttempt, FrameSetter, OperationEvent, OperationOutcome, WindowDesire,
    };
    let target = tiler_core::geometry::Rect {
        x: 10,
        y: 20,
        w: 960,
        h: 1040,
    };
    let mut reply = reply_shell();
    reply.windows.push(WindowDesire {
        lifetime: WindowId("w-float".to_owned()),
        output: OutputId("o1".to_owned()),
        workspace: "w2".to_owned(),
        allocation: None,
        effective_frame: Some(target),
        frame_authority: tiler_core::world_report::ScopeAuthority::Untouched,
        membership_authority: tiler_core::world_report::ScopeAuthority::Untouched,
        floating: true,
        float_origin: None,
        frame_operation: Some("op-20".to_owned()),
        command_seq: None,
        visibility: None,
        visibility_authority: tiler_core::world_report::ScopeAuthority::Untouched,
        state: Vec::new(),
    });
    reply.windows.push(WindowDesire {
        lifetime: WindowId("w-max".to_owned()),
        output: OutputId("o1".to_owned()),
        workspace: "w2".to_owned(),
        allocation: None,
        effective_frame: None,
        frame_authority: tiler_core::world_report::ScopeAuthority::Untouched,
        membership_authority: tiler_core::world_report::ScopeAuthority::Untouched,
        floating: true,
        float_origin: None,
        frame_operation: None,
        command_seq: None,
        visibility: None,
        visibility_authority: tiler_core::world_report::ScopeAuthority::Untouched,
        state: Vec::new(),
    });
    reply.operation_settled.push(OperationEvent {
        window: WindowId("w-max".to_owned()),
        kind: tiler_core::world_report::OperationKind::Clear,
        operation_id: "op-21".to_owned(),
        outcome: OperationOutcome::ClearRefusedProven,
        cause: Some("settler".to_owned()),
    });
    let frames = vec![FrameAttempt {
        window: WindowId("w-float".to_owned()),
        target,
        disposition: FrameSetter::Accepted,
        readback: Some(target),
        dpi_before: Some(96),
        dpi_after: Some(96),
        attempt_id: 0,
        attempt_ms: Some(7),
        purpose: FramePurpose::FloatPlacement {
            operation_id: "op-20".to_owned(),
            prewrite: Some(tiler_core::geometry::Rect {
                x: 0,
                y: 0,
                w: 800,
                h: 600,
            }),
        },
    }];
    let quiet = super::super::world_diff::ApplyStats::default();
    let empty_members: Vec<tiler_core::world_report::MemberAttempt> = Vec::new();
    let empty_views = Vec::new();
    // Both triggers fire through the REAL throttle: frame-only and
    // settled-only observation ticks each log.
    assert!(should_log_apply(
        "observation",
        &quiet,
        &empty_members,
        &empty_views,
        &frames,
        &[],
        &reply_shell(),
    ));
    assert!(should_log_apply(
        "observation",
        &quiet,
        &empty_members,
        &empty_views,
        &[],
        &[],
        &reply,
    ));
    let value = apply_diag_value(
        21,
        &reply,
        "accepted",
        "observation",
        &quiet,
        &empty_members,
        &empty_views,
        None,
        &frames,
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[],
        None,
    );
    let desired = value["desired_operations"]
        .as_array()
        .expect("desired operations");
    assert_eq!(desired.len(), 1);
    assert_eq!(desired[0]["op"], serde_json::json!("op-20"));
    assert_eq!(desired[0]["window"], serde_json::json!("w-float"));
    assert_eq!(desired[0]["kind"], serde_json::json!("frame"));
    assert_eq!(desired[0]["target"]["w"], serde_json::json!(960));
    assert_eq!(value["desired_operations_omitted"], serde_json::json!(0));
    let frame_rows = value["frames"].as_array().expect("frame rows");
    assert_eq!(frame_rows.len(), 1);
    assert_eq!(frame_rows[0]["op"], serde_json::json!("op-20"));
    assert_eq!(frame_rows[0]["window"], serde_json::json!("w-float"));
    assert_eq!(frame_rows[0]["setter"], serde_json::json!("accepted"));
    assert_eq!(
        frame_rows[0]["purpose"],
        serde_json::json!("float-placement")
    );
    assert_eq!(frame_rows[0]["target"]["x"], serde_json::json!(10));
    assert_eq!(frame_rows[0]["prewrite"]["w"], serde_json::json!(800));
    assert_eq!(frame_rows[0]["readback"]["w"], serde_json::json!(960));
    assert_eq!(frame_rows[0]["dpi_before"], serde_json::json!(96));
    assert_eq!(frame_rows[0]["attempt_ms"], serde_json::json!(7));
    assert_eq!(value["frames_omitted"], serde_json::json!(0));
    let settled = value["operation_settled"].as_array().expect("settled");
    assert_eq!(settled.len(), 1);
    assert_eq!(settled[0]["op"], serde_json::json!("op-21"));
    assert_eq!(settled[0]["outcome"], serde_json::json!("refused-proven"));
    // The desire row is pending intent and the settled row is the
    // terminal verdict; the v4 wire publishes no clear-operation desire,
    // so the published frame op is the only desired-operation row while
    // the clear verdict stays solely in `operation_settled`.
    assert_eq!(desired[0]["op"], serde_json::json!("op-20"));
    assert_eq!(settled[0]["op"], serde_json::json!("op-21"));
}

#[test]
fn diag_frames_and_desired_operations_omit_honestly() {
    // Over-cap attempts and desires bound at the shared attempt cap
    // with honest omitted counts, and a quiet idle tick stays silent
    // through the REAL throttle (no extra rows while idle).
    use tiler_core::world_report::{FrameAttempt, FrameSetter, WindowDesire};
    let quiet = super::super::world_diff::ApplyStats::default();
    let empty_members: Vec<tiler_core::world_report::MemberAttempt> = Vec::new();
    let empty_views = Vec::new();
    let idle_reply = reply_shell();
    assert!(!should_log_apply(
        "observation",
        &quiet,
        &empty_members,
        &empty_views,
        &[],
        &[],
        &idle_reply,
    ));
    let mut reply = reply_shell();
    for n in 0..20 {
        reply.windows.push(WindowDesire {
            lifetime: WindowId(format!("w{n}")),
            output: OutputId("o1".to_owned()),
            workspace: "w2".to_owned(),
            allocation: None,
            effective_frame: Some(tiler_core::geometry::Rect {
                x: n,
                y: 0,
                w: 100,
                h: 100,
            }),
            frame_authority: tiler_core::world_report::ScopeAuthority::Untouched,
            membership_authority: tiler_core::world_report::ScopeAuthority::Untouched,
            floating: true,
            float_origin: None,
            frame_operation: Some(format!("op-{n}")),
            command_seq: None,
            visibility: None,
            visibility_authority: tiler_core::world_report::ScopeAuthority::Untouched,
            state: Vec::new(),
        });
    }
    let frames: Vec<FrameAttempt> = (0..20)
        .map(|n| FrameAttempt {
            window: WindowId(format!("w{n}")),
            target: tiler_core::geometry::Rect {
                x: n,
                y: 0,
                w: 100,
                h: 100,
            },
            disposition: FrameSetter::Accepted,
            readback: None,
            dpi_before: None,
            dpi_after: None,
            attempt_id: 0,
            attempt_ms: Some(n as u64),
            purpose: FramePurpose::FloatPlacement {
                operation_id: format!("op-{n}"),
                prewrite: None,
            },
        })
        .collect();
    let value = apply_diag_value(
        22,
        &reply,
        "accepted",
        "observation",
        &quiet,
        &empty_members,
        &empty_views,
        None,
        &frames,
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[],
        None,
    );
    assert_eq!(
        value["frames"].as_array().expect("frames").len(),
        MAX_APPLY_DIAG_ATTEMPTS
    );
    assert_eq!(
        value["frames_omitted"],
        serde_json::json!(20 - MAX_APPLY_DIAG_ATTEMPTS)
    );
    assert_eq!(
        value["desired_operations"]
            .as_array()
            .expect("desired")
            .len(),
        MAX_APPLY_DIAG_ATTEMPTS
    );
    assert_eq!(
        value["desired_operations_omitted"],
        serde_json::json!(20 - MAX_APPLY_DIAG_ATTEMPTS)
    );
}

#[test]
fn diag_desired_windows_separate_allocation_from_effective_frame_and_views() {
    // Accepted desire projection: allocation (canonical slot) stays
    // separate from effective_frame (only write target), with
    // per-property authority, floating, homing, and op tokens from the
    // exact reply. Logical views ride `desired_outputs`, never mixed
    // with raw view-attempt pre/post/base proof. Held rows appear with
    // their hold reason and no fabricated frame attempt. Geometry rides
    // from the dispatched report screens with wire output ids, never a
    // separate native copy.
    use tiler_core::world_report::{
        FrameSetter, HoldReason, MemberAttempt, OutputDesire, ScopeAuthority, StateProperty,
        StateTarget, TilingMode, WindowDesire,
    };
    let slot = tiler_core::geometry::Rect {
        x: 0,
        y: 0,
        w: 800,
        h: 560,
    };
    let target = tiler_core::geometry::Rect {
        x: 8,
        y: 8,
        w: 384,
        h: 544,
    };
    let mut reply = reply_shell();
    reply.windows.push(WindowDesire {
        lifetime: WindowId("w-tiled".to_owned()),
        output: OutputId("o1".to_owned()),
        workspace: "ws-a".to_owned(),
        allocation: Some(slot),
        effective_frame: Some(target),
        frame_authority: ScopeAuthority::Controlled,
        membership_authority: ScopeAuthority::Controlled,
        floating: false,
        float_origin: None,
        frame_operation: None,
        command_seq: None,
        visibility: None,
        visibility_authority: tiler_core::world_report::ScopeAuthority::Untouched,
        state: Vec::new(),
    });
    reply.windows.push(WindowDesire {
        lifetime: WindowId("w-held".to_owned()),
        output: OutputId("o1".to_owned()),
        workspace: "ws-a".to_owned(),
        allocation: None,
        effective_frame: None,
        frame_authority: ScopeAuthority::Hold(HoldReason::Unreadable),
        membership_authority: ScopeAuthority::Hold(HoldReason::IncompleteInventory),
        floating: false,
        float_origin: None,
        frame_operation: None,
        command_seq: None,
        visibility: None,
        visibility_authority: tiler_core::world_report::ScopeAuthority::Untouched,
        state: vec![StateTarget {
            property: StateProperty::Maximized,
            value: false,
            authority: ScopeAuthority::Controlled,
            command_seq: Some(9),
            automatic_clear: true,
        }],
    });
    reply.outputs.push(OutputDesire {
        output: OutputId("o1".to_owned()),
        logical_view: Some("ws-a".to_owned()),
        tiling_mode: TilingMode::Tiled,
        hold: None,
    });
    let report = report_shell(vec![screen_shell(
        "o1",
        tiler_core::geometry::Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 600,
        },
        slot,
        8,
        12,
        true,
        true,
    )]);
    let member_attempts = vec![MemberAttempt {
        operation_id: "op-9".to_owned(),
        window: WindowId("w-tiled".to_owned()),
        target_output: OutputId("o1".to_owned()),
        target_workspace: "ws-a".to_owned(),
        disposition: tiler_core::world_report::MemberDisposition::Called(FrameSetter::Accepted),
        pre: Some(WorkspaceRef::Logical {
            output: OutputId("o1".to_owned()),
            workspace: WorkspaceId("ws-a".to_owned()),
        }),
        post: Some(WorkspaceRef::Logical {
            output: OutputId("o1".to_owned()),
            workspace: WorkspaceId("ws-a".to_owned()),
        }),
        attempt_ms: 42,
    }];
    let view_attempts = vec![LogicalViewWrite {
        operation_id: "op-9".to_owned(),
        target_output: OutputId("o1".to_owned()),
        target_workspace: "ws-b".to_owned(),
        disposition: FrameSetter::Accepted,
        pre: Some("ws-old".to_owned()),
        post: Some("ws-b".to_owned()),
        baseline: Some("ws-old".to_owned()),
        attempt_ms: 42,
    }];
    let value = apply_diag_value(
        30,
        &reply,
        "accepted",
        "send",
        &stats_shell(),
        &member_attempts,
        &view_attempts,
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report,
        &[],
        None,
    );
    // Provenance joins desire to attempts: same request/revision/
    // observation on the row as the accepted reply, same window/op
    // vocabulary on both sides, same attempt_ms stamp.
    assert_eq!(value["request"], serde_json::json!("req-9"));
    assert_eq!(value["revision"], serde_json::json!(7));
    assert_eq!(value["observation"], serde_json::json!(3));
    assert_eq!(value["delivery"], serde_json::json!("accepted"));
    let desired = value["desired_windows"]
        .as_array()
        .expect("desired windows");
    assert_eq!(desired.len(), 2);
    assert_eq!(desired[0]["window"], serde_json::json!("w-tiled"));
    assert_eq!(desired[0]["allocation"]["w"], serde_json::json!(800));
    assert_eq!(desired[0]["effective_frame"]["w"], serde_json::json!(384));
    assert_ne!(desired[0]["allocation"], desired[0]["effective_frame"]);
    assert_eq!(
        desired[0]["frame_authority"],
        serde_json::json!("controlled")
    );
    assert!(desired[0]["frame_hold"].is_null());
    assert_eq!(desired[0]["floating"], serde_json::json!(false));
    assert!(desired[0]["frame_op"].is_null());
    assert_eq!(
        desired[0]["automatic_clear_pending"],
        serde_json::json!(false)
    );
    assert_eq!(
        desired[1]["automatic_clear_pending"],
        serde_json::json!(true)
    );
    // Held row keeps its explicit hold reasons and stays pending with
    // no fabricated frame write.
    assert_eq!(desired[1]["window"], serde_json::json!("w-held"));
    assert!(desired[1]["allocation"].is_null());
    assert!(desired[1]["effective_frame"].is_null());
    assert_eq!(desired[1]["frame_authority"], serde_json::json!("hold"));
    assert_eq!(desired[1]["frame_hold"], serde_json::json!("unreadable"));
    assert_eq!(
        desired[1]["membership_hold"],
        serde_json::json!("incomplete-inventory")
    );
    assert_eq!(value["desired_windows_omitted"], serde_json::json!(0));
    assert_eq!(value["frames"], serde_json::json!([]));
    // Logical views stay distinct from attempt views: desired carries
    // the core-owned logical target, attempts carry mechanical proof.
    let outputs = value["desired_outputs"]
        .as_array()
        .expect("desired outputs");
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0]["output"], serde_json::json!("o1"));
    assert_eq!(outputs[0]["logical_view"], serde_json::json!("ws-a"));
    assert_eq!(value["desired_outputs_omitted"], serde_json::json!(0));
    let views = value["views"].as_array().expect("view attempts");
    assert_eq!(views.len(), 1);
    assert_eq!(
        views[0]["pre"],
        serde_json::json!({"kind": "logical", "out": "o1", "ws": "ws-old"})
    );
    assert_ne!(outputs[0]["logical_view"], views[0]["pre"]["ws"]);
    // Report geometry basis rides paired alongside desire: wire output
    // ids join `desired_outputs` and attempt `out` fields, with the
    // per-screen settings gaps from the dispatched report.
    assert_eq!(value["geometry_status"], serde_json::json!("paired"));
    let geometry = value["desired_geometry"]
        .as_array()
        .expect("desired geometry");
    assert_eq!(geometry.len(), 1);
    assert_eq!(geometry[0]["output"], serde_json::json!("o1"));
    assert_eq!(geometry[0]["work"]["w"], serde_json::json!(800));
    assert_eq!(geometry[0]["full"]["h"], serde_json::json!(600));
    // v4 screen reports carry no gap/outer-gap keys: the core derives
    // physical gaps from logical settings, so the report basis cannot
    // publish adapter-side spacing values.
    assert!(geometry[0]["gap"].is_null());
    assert!(geometry[0]["outer_gap"].is_null());
    assert_eq!(value["desired_geometry_omitted"], serde_json::json!(0));
    assert_eq!(
        value["geometry_report"]["request"],
        serde_json::json!("req-9")
    );
    assert_eq!(
        value["geometry_report"]["observation"],
        serde_json::json!(3)
    );
}

#[test]
fn diag_desired_truncates_fail_closed_and_zero_completeness() {
    // Fail-closed truncation: over-cap desire and report geometry bound
    // with honest omitted counts, never implying completeness. Empty
    // desire emits empty arrays with zero omission (zero-completeness
    // signal), never absent fields.
    use tiler_core::world_report::{
        OutputDesire, ScopeAuthority, TilingMode, WindowDesire, WorkspaceDesire,
    };
    let mut reply = reply_shell();
    let mut screens = Vec::new();
    for n in 0..20 {
        reply.windows.push(WindowDesire {
            lifetime: WindowId(format!("w{n}")),
            output: OutputId("o1".to_owned()),
            workspace: "ws-a".to_owned(),
            allocation: None,
            effective_frame: None,
            frame_authority: ScopeAuthority::Controlled,
            membership_authority: ScopeAuthority::Controlled,
            floating: false,
            float_origin: None,
            frame_operation: None,
            command_seq: None,
            visibility: None,
            visibility_authority: tiler_core::world_report::ScopeAuthority::Untouched,
            state: Vec::new(),
        });
        reply.outputs.push(OutputDesire {
            output: OutputId(format!("o{n}")),
            logical_view: Some("ws-a".to_owned()),
            tiling_mode: TilingMode::Tiled,
            hold: None,
        });
        reply.workspaces.push(WorkspaceDesire {
            id: format!("ws-{n}"),
            output: OutputId("o1".to_owned()),
            native_binding: None,
            scope: tiler_core::world_report::AuthorityScope::Output(OutputId("o1".to_owned())),
            order: n,
            tiling_mode: TilingMode::Tiled,
            existence: true,
            hold: None,
            trailing: false,
        });
        screens.push(screen_shell(
            &format!("o{n}"),
            tiler_core::geometry::Rect {
                x: 0,
                y: 0,
                w: 800,
                h: 600,
            },
            tiler_core::geometry::Rect {
                x: 0,
                y: 0,
                w: 800,
                h: 560,
            },
            8,
            12,
            true,
            n == 0,
        ));
    }
    let report = report_shell(screens);
    let value = apply_diag_value(
        31,
        &reply,
        "accepted",
        "observation",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report,
        &[],
        None,
    );
    assert_eq!(
        value["desired_windows"]
            .as_array()
            .expect("desired windows")
            .len(),
        MAX_APPLY_DIAG_WINDOWS
    );
    assert_eq!(
        value["desired_windows_omitted"],
        serde_json::json!(20 - MAX_APPLY_DIAG_WINDOWS)
    );
    assert_eq!(
        value["desired_outputs"]
            .as_array()
            .expect("desired outputs")
            .len(),
        MAX_APPLY_DIAG_OUTPUTS
    );
    assert_eq!(
        value["desired_outputs_omitted"],
        serde_json::json!(20 - MAX_APPLY_DIAG_OUTPUTS)
    );
    assert_eq!(
        value["desired_workspaces"]
            .as_array()
            .expect("desired workspaces")
            .len(),
        MAX_APPLY_DIAG_WORKSPACES
    );
    assert_eq!(
        value["desired_workspaces_omitted"],
        serde_json::json!(20 - MAX_APPLY_DIAG_WORKSPACES)
    );
    assert_eq!(value["geometry_status"], serde_json::json!("paired"));
    assert_eq!(
        value["desired_geometry"]
            .as_array()
            .expect("desired geometry")
            .len(),
        MAX_APPLY_DIAG_SCREENS
    );
    assert_eq!(
        value["desired_geometry_omitted"],
        serde_json::json!(20 - MAX_APPLY_DIAG_SCREENS)
    );
    // Zero desire is explicit completeness, not an absent field.
    let empty = apply_diag_value(
        32,
        &reply_shell(),
        "accepted",
        "observation",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[],
        None,
    );
    assert_eq!(empty["desired_windows"], serde_json::json!([]));
    assert_eq!(empty["desired_windows_omitted"], serde_json::json!(0));
    assert_eq!(empty["desired_outputs"], serde_json::json!([]));
    assert_eq!(empty["desired_outputs_omitted"], serde_json::json!(0));
    assert_eq!(empty["desired_workspaces"], serde_json::json!([]));
    assert_eq!(empty["desired_workspaces_omitted"], serde_json::json!(0));
    assert_eq!(empty["geometry_status"], serde_json::json!("paired"));
    assert_eq!(empty["desired_geometry"], serde_json::json!([]));
    assert_eq!(empty["desired_geometry_omitted"], serde_json::json!(0));
}

#[test]
fn diag_duplicate_delivery_keeps_provenance_truthful() {
    // Delivery freshness gate: `duplicate` repeats the cached accepted
    // reply (identical report digest, no new revision) while
    // `command-consumed` carries a freshly accepted observation reply
    // whose already-consumed command never re-executed. Both keep a
    // truthful `delivery` label, never a fresh-acceptance claim. The
    // live leg joins on request/revision/observation plus window/op
    // vocabulary either way.
    let reply = reply_shell();
    let report = report_shell(vec![]);
    let accepted = apply_diag_value(
        33,
        &reply,
        "accepted",
        "observation",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report,
        &[],
        None,
    );
    let duplicate = apply_diag_value(
        33,
        &reply,
        "duplicate",
        "observation",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report,
        &[],
        None,
    );
    assert_eq!(duplicate["delivery"], serde_json::json!("duplicate"));
    assert_eq!(duplicate["request"], accepted["request"]);
    assert_eq!(duplicate["revision"], accepted["revision"]);
    assert_eq!(duplicate["observation"], accepted["observation"]);
    assert_eq!(duplicate["desired_windows"], accepted["desired_windows"]);
    assert_eq!(
        duplicate["desired_transfers"],
        accepted["desired_transfers"]
    );
    assert_eq!(duplicate["geometry_status"], serde_json::json!("paired"));
    // Command-consumed: fresh observation acceptance, no command
    // execution. The reply carries `command_consumed` and the row keeps
    // the `command-consumed` delivery label with the same paired
    // geometry binding as the accepted path.
    let mut consumed_reply = reply_shell();
    consumed_reply.command_consumed = true;
    let consumed = apply_diag_value(
        34,
        &consumed_reply,
        "command-consumed",
        "send",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report,
        &[],
        None,
    );
    assert_eq!(consumed["delivery"], serde_json::json!("command-consumed"));
    assert_eq!(consumed["command_consumed"], serde_json::json!(true));
    assert_eq!(consumed["geometry_status"], serde_json::json!("paired"));
    assert_eq!(consumed["request"], accepted["request"]);
}

#[test]
fn diag_mismatched_report_geometry_never_pairs() {
    // Negative pair test: a report that is not this reply's accepted
    // input (different request id) publishes empty geometry with a null
    // omission and an explicit mismatch status, never the unpaired
    // screens and never a valid zero-completeness signal.
    let reply = reply_shell();
    let mut foreign = report_shell(vec![screen_shell(
        "o9",
        tiler_core::geometry::Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 600,
        },
        tiler_core::geometry::Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 560,
        },
        8,
        12,
        true,
        true,
    )]);
    foreign.request_id = "req-other".to_owned();
    let value = apply_diag_value(
        35,
        &reply,
        "accepted",
        "observation",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &foreign,
        &[],
        None,
    );
    assert_eq!(value["geometry_status"], serde_json::json!("mismatch"));
    assert_eq!(value["desired_geometry"], serde_json::json!([]));
    assert!(value["desired_geometry_omitted"].is_null());
    assert_eq!(
        value["geometry_report"]["request"],
        serde_json::json!("req-other")
    );
    // The reply desire itself is untouched: mismatch fences geometry
    // only, never the accepted desired windows/outputs projection.
    assert_eq!(value["request"], serde_json::json!("req-9"));
    assert_eq!(value["desired_windows_omitted"], serde_json::json!(0));
}

#[test]
fn diag_arrival_brackets_keep_exact_samples_and_bound_only_paired_reports() {
    use tiler_core::world_report::{
        ArrivalBracket, ArrivalLocation, FocusDisposition, FocusFeedback, FocusNoCallReason,
        VisibilityFact, VisibilitySample,
    };
    let before = VisibilitySample {
        obs: 8,
        lifetime_matched: Some(true),
        visibility: VisibilityFact {
            visible: Some(false),
            suppression_owned: Some(true),
        },
        minimized: Some(false),
        host_hidden: Some(false),
    };
    let after = VisibilitySample {
        visibility: VisibilityFact {
            visible: Some(true),
            suppression_owned: Some(false),
        },
        ..before
    };
    let bracket = ArrivalBracket {
        window: tiler_core::directional::WindowId("w3".to_owned()),
        obs: 8,
        before,
        location: ArrivalLocation::Output {
            out: Some(tiler_core::directional::OutputId("o2".to_owned())),
        },
        frame: Some(tiler_core::geometry::Rect {
            x: 1200,
            y: -8,
            w: 600,
            h: 500,
        }),
        after,
    };
    let mut report = report_shell(vec![]);
    report.focus_feedback.push(FocusFeedback {
        id: "focus-42".to_owned(),
        target: Some(bracket.window.clone()),
        revision: 42,
        disposition: FocusDisposition::NotCalled {
            reason: FocusNoCallReason::NoReason,
        },
        pre: None,
        post: None,
        foreground_proven: false,
        arrival: vec![bracket; MAX_APPLY_DIAG_ATTEMPTS + 1],
        attempt_ms: 1,
    });
    let reply = reply_shell();
    let project = |report: &_| {
        apply_diag_value(
            35,
            &reply,
            "accepted",
            "observation",
            &stats_shell(),
            &[],
            &[],
            None,
            &[],
            &[],
            serde_json::json!({}),
            None,
            false,
            report,
            &[],
            None,
        )
    };
    let paired = project(&report);
    let rows = paired["arrival_brackets"].as_array().unwrap();
    assert_eq!(rows.len(), MAX_APPLY_DIAG_ATTEMPTS);
    assert_eq!(paired["arrival_brackets_omitted"], 1);
    let row = &rows[0];
    assert_eq!(row["kind"], "output");
    assert_eq!(row["out"], "o2");
    assert_eq!(row["window"], "w3");
    assert_eq!(row["frame"]["x"], 1200);
    assert_eq!(row["obs"], row["before"]["obs"]);
    assert_eq!(row["obs"], row["after"]["obs"]);
    assert_eq!(row["before"]["suppression_owned"], true);
    assert_eq!(row["after"]["suppression_owned"], false);

    report.request_id = "foreign".to_owned();
    let mismatch = project(&report);
    assert_eq!(mismatch["arrival_brackets"], serde_json::json!([]));
    assert!(mismatch["arrival_brackets_omitted"].is_null());
}

#[test]
fn diag_operation_settled_emits_without_attempts_and_desire_only_stays_quiet() {
    // Throttle gate: a terminal settlement event with zero raw attempts
    // still emits (the verdict is new evidence), while a desire-only row
    // (desired windows/outputs/workspaces/geometry, no attempts, no
    // settlement, no writes, unchanged hover) stays quiet. Quiet-row
    // absence is never settlement proof.
    use tiler_core::world_report::{OperationEvent, OperationOutcome, OutputDesire};
    let quiet = super::super::world_diff::ApplyStats::default();
    let empty_vecs: Vec<tiler_core::world_report::MemberAttempt> = Vec::new();
    let empty_views = Vec::new();
    let empty_frames: Vec<tiler_core::world_report::FrameAttempt> = Vec::new();
    // Desire-only (no attempts, no settlement) stays quiet even with
    // desired windows, outputs, and paired geometry present.
    let mut desire_only = reply_shell();
    desire_only
        .windows
        .push(tiler_core::world_report::WindowDesire {
            lifetime: WindowId("w1".to_owned()),
            output: OutputId("o1".to_owned()),
            workspace: "ws-a".to_owned(),
            allocation: None,
            effective_frame: None,
            frame_authority: ScopeAuthority::Controlled,
            membership_authority: ScopeAuthority::Controlled,
            floating: false,
            float_origin: None,
            frame_operation: None,
            command_seq: None,
            visibility: None,
            visibility_authority: tiler_core::world_report::ScopeAuthority::Untouched,
            state: Vec::new(),
        });
    desire_only.outputs.push(OutputDesire {
        output: OutputId("o1".to_owned()),
        logical_view: Some("ws-a".to_owned()),
        tiling_mode: tiler_core::world_report::TilingMode::Tiled,
        hold: None,
    });
    let paired = report_shell(vec![screen_shell(
        "o1",
        tiler_core::geometry::Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 600,
        },
        tiler_core::geometry::Rect {
            x: 0,
            y: 0,
            w: 800,
            h: 560,
        },
        8,
        12,
        true,
        true,
    )]);
    assert!(!should_log_apply(
        "observation",
        &quiet,
        &empty_vecs,
        &empty_views,
        &empty_frames,
        &[],
        &desire_only,
    ));
    // Settlement with zero attempts emits through the real throttle.
    let mut settled = reply_shell();
    settled.operation_settled.push(OperationEvent {
        window: WindowId("w2".to_owned()),
        kind: tiler_core::world_report::OperationKind::Clear,
        operation_id: "op-14".to_owned(),
        outcome: OperationOutcome::ClearContinuationRefused,
        cause: Some("constraints".to_owned()),
    });
    assert!(should_log_apply(
        "observation",
        &quiet,
        &empty_vecs,
        &empty_views,
        &empty_frames,
        &[],
        &settled,
    ));
    let value = apply_diag_value(
        36,
        &settled,
        "accepted",
        "observation",
        &quiet,
        &empty_vecs,
        &empty_views,
        None,
        &empty_frames,
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[],
        None,
    );
    assert_eq!(
        value["operation_settled"]
            .as_array()
            .expect("settled")
            .len(),
        1
    );
    assert_eq!(value["members"], serde_json::json!([]));
    assert_eq!(value["geometry_status"], serde_json::json!("paired"));
    let _ = paired;
}

#[test]
fn red_receipt_proof_views_present_and_bounded() {
    let mut rows: Vec<(String, String)> = (0..17)
        .map(|n| (format!("o{n:02}"), format!("ws{n:02}")))
        .collect();
    rows.sort();
    let value = apply_diag_value(
        90,
        &reply_shell(),
        "accepted",
        "observation",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &rows,
        Some(777),
    );
    let kept = value["receipt_views"].as_array().expect("receipt rows");
    assert_eq!(kept.len(), MAX_APPLY_DIAG_RECEIPT_VIEWS);
    assert_eq!(value["receipt_views_omitted"], serde_json::json!(1));
    assert_eq!(kept[0]["output"], serde_json::json!("o00"));
    assert_eq!(value["receipt_proof_mono_ms"], serde_json::json!(777));
}

#[test]
fn red_focus_proof_mono_ms_present() {
    let mut stats = stats_shell();
    stats
        .focus_dispatch
        .push(super::super::world_diff::FocusDispatchDiag {
            id: "fx-1".to_owned(),
            target: "w1".to_owned(),
            kind: "focus",
            dispatched: true,
            setter: "accepted",
            foreground: true,
            hold: None,
            fg_baseline: None,
            fg_live: None,
            api: Some(super::super::world_diff::FOCUS_SETTER_API),
            call_mono_ms: Some(100),
            ret_mono_ms: Some(101),
            fg_proof_mono_ms: Some(102),
            gui_dispatch: None,
            gui_landing: None,
            primitive_called: true,
            native_return: Some(true),
            hwnd: Some(11),
            pid: Some(22),
            creation: Some("c1".to_owned()),
            refusal_gate: None,
            refusal_reason: None,
            target_visible: None,
            target_cloaked: None,
            target_hidden: None,
            fg_identity: None,
            fg_gate_identity: None,
            fg_veto_kind: None,
            fg_readable: None,
            fg_shell: None,
            fg_fullscreen: None,
            fg_visible: None,
            fg_exe: None,
            desktop_exception: false,
        });
    let value = apply_diag_value(
        91,
        &reply_shell(),
        "accepted",
        "observation",
        &stats,
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[],
        None,
    );
    let dispatch = value["focus_dispatch"].as_array().expect("dispatch");
    assert_eq!(dispatch.len(), 1);
    assert_eq!(dispatch[0]["ret_mono_ms"], serde_json::json!(101));
    assert_eq!(dispatch[0]["fg_proof_mono_ms"], serde_json::json!(102));
    assert!(
        dispatch[0]["fg_proof_mono_ms"].as_u64().unwrap()
            >= dispatch[0]["ret_mono_ms"].as_u64().unwrap()
    );
}

#[test]
fn red_empty_receipt_never_echoes_prior() {
    let value = apply_diag_value(
        92,
        &reply_shell(),
        "accepted",
        "observation",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[],
        Some(555),
    );
    assert_eq!(value["receipt_views"], serde_json::json!([]));
    assert_eq!(value["receipt_views_omitted"], serde_json::json!(0));
    assert_eq!(value["receipt_proof_mono_ms"], serde_json::json!(555));
}

#[test]
fn receipt_changed_tracks_bounded_proof_status() {
    assert!(receipt_proof_changed(&[], &[], 0, None));
    let prior_missing = serde_json::json!({"event": "world-apply"});
    assert!(receipt_proof_changed(&[], &[], 0, Some(&prior_missing)));
    let rows = vec![("o1".to_owned(), "ws1".to_owned())];
    let prior = apply_diag_value(
        1,
        &reply_shell(),
        "accepted",
        "observation",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &rows,
        Some(100),
    );
    assert!(!receipt_proof_changed(&rows, &[], 0, Some(&prior)));
    let same_restamped = apply_diag_value(
        1,
        &reply_shell(),
        "accepted",
        "observation",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &rows,
        Some(999),
    );
    assert!(!receipt_proof_changed(&rows, &[], 0, Some(&same_restamped)));
    assert!(receipt_proof_changed(&[], &[], 0, Some(&prior)));
    assert!(receipt_proof_changed(
        &[("o1".to_owned(), "ws2".to_owned())],
        &[],
        0,
        Some(&prior)
    ));
    let empty_prior = apply_diag_value(
        2,
        &reply_shell(),
        "accepted",
        "observation",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[],
        Some(101),
    );
    assert!(receipt_proof_changed(&rows, &[], 0, Some(&empty_prior)));
}

#[test]
fn show_boundary_reports_latest_accepted_show() {
    // The show-phase boundary derives from the drained diagnostic
    // rows (direction plus verdict), never from drain timing: posted
    // shows stamp their latest return, while hides alone, refused
    // shows, and empty batches never do. The drain folds batches with
    // a monotonic max, so an older late batch never moves the
    // boundary backward. Clock-only trace data; no native query.
    use super::super::world_diff::show_boundary_ret_max;
    use crate::product_hide::sys::VisibilityPostDiag;
    let posted_show = |ret: u64| VisibilityPostDiag {
        hwnd: 1,
        hide: false,
        api: "ShowWindowAsync",
        flags: None,
        cmd: Some(1),
        posted: true,
        call_mono_ms: 10,
        ret_mono_ms: ret,
        poll_wait_ms: 0,
        poll_sleeps: 0,
        poll_outcome: "not-run",
        ledger_ms: 0,
    };
    let posted_hide = VisibilityPostDiag {
        hide: true,
        ..posted_show(11)
    };
    let refused_show = VisibilityPostDiag {
        posted: false,
        ..posted_show(12)
    };
    assert_eq!(show_boundary_ret_max(&[]), None);
    assert_eq!(show_boundary_ret_max(&[posted_hide]), None);
    assert_eq!(show_boundary_ret_max(&[refused_show]), None);
    assert_eq!(show_boundary_ret_max(&[posted_hide, refused_show]), None);
    assert_eq!(show_boundary_ret_max(&[posted_show(11)]), Some(11));
    assert_eq!(
        show_boundary_ret_max(&[posted_hide, posted_show(9), posted_show(14)]),
        Some(14)
    );
    // Multiple drains fold monotonically: 20, then an older 14 and a
    // hides-only batch hold at 20, then 25 advances to 25.
    let first = [posted_show(20)];
    let second = [posted_show(14)];
    let third = [posted_hide];
    let fourth = [posted_show(25)];
    let mut stamp: Option<u64> = None;
    for batch in [&first[..], &second[..], &third[..], &fourth[..]] {
        if let Some(latest) = show_boundary_ret_max(batch) {
            stamp = Some(stamp.map_or(latest, |prev| prev.max(latest)));
        }
    }
    assert_eq!(stamp, Some(25));
}

#[test]
fn receipt_changed_tracks_homing_only_move() {
    // A homing-only proof move (views unchanged) must still log: the
    // arrival map is first-class proof, never silently quiet on a
    // views-only match. Bounded truncation stays honest in both maps.
    let views = vec![("o1".to_owned(), "ws1".to_owned())];
    let homing = vec![("w1".to_owned(), "o1".to_owned(), "ws1".to_owned())];
    let mut stats = stats_shell();
    stats.receipt_homing = homing.clone();
    stats.receipt_homing_total = homing.len();
    let prior = apply_diag_value(
        1,
        &reply_shell(),
        "accepted",
        "observation",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &views,
        Some(100),
    );
    assert!(receipt_proof_changed(
        &views,
        &homing,
        homing.len(),
        Some(&prior)
    ));
    let with_homing = apply_diag_value(
        1,
        &reply_shell(),
        "accepted",
        "observation",
        &stats,
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &views,
        Some(101),
    );
    assert!(!receipt_proof_changed(
        &views,
        &homing,
        homing.len(),
        Some(&with_homing)
    ));
    assert!(receipt_proof_changed(&views, &[], 0, Some(&with_homing)));
    // Over-cap homing truncates with honest omission: 17 fresh entries
    // keep 16 rows and report 1 omitted.
    let big: Vec<(String, String, String)> = (0..17)
        .map(|n| (format!("w{n:02}"), "o1".to_owned(), "ws1".to_owned()))
        .collect();
    let mut big_stats = stats_shell();
    big_stats.receipt_homing_total = big.len();
    big_stats.receipt_homing = big[..super::super::world_diff::MAX_RECEIPT_HOMING_DIAG].to_vec();
    let big_value = apply_diag_value(
        2,
        &reply_shell(),
        "accepted",
        "observation",
        &big_stats,
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &views,
        Some(102),
    );
    assert_eq!(
        big_value["receipt_homing"]
            .as_array()
            .expect("homing rows")
            .len(),
        super::super::world_diff::MAX_RECEIPT_HOMING_DIAG
    );
    assert_eq!(big_value["receipt_homing_omitted"], serde_json::json!(1));
}

#[test]
fn stable17_homing_stays_quiet() {
    let views = vec![("o1".to_owned(), "ws1".to_owned())];
    let big: Vec<(String, String, String)> = (0..17)
        .map(|n| (format!("w{n:02}"), "o1".to_owned(), "ws1".to_owned()))
        .collect();
    let mut big_stats = stats_shell();
    big_stats.receipt_homing_total = big.len();
    big_stats.receipt_homing = big[..super::super::world_diff::MAX_RECEIPT_HOMING_DIAG].to_vec();
    let prior = apply_diag_value(
        2,
        &reply_shell(),
        "accepted",
        "observation",
        &big_stats,
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &views,
        Some(102),
    );
    let current_prefix = big[..super::super::world_diff::MAX_RECEIPT_HOMING_DIAG].to_vec();
    assert!(
        !receipt_proof_changed(&views, &current_prefix, 17, Some(&prior)),
        "stable 17-row homing must stay quiet"
    );
}

#[test]
fn homing_count_change_logs() {
    let views = vec![("o1".to_owned(), "ws1".to_owned())];
    let big: Vec<(String, String, String)> = (0..17)
        .map(|n| (format!("w{n:02}"), "o1".to_owned(), "ws1".to_owned()))
        .collect();
    let mut big_stats = stats_shell();
    big_stats.receipt_homing_total = big.len();
    big_stats.receipt_homing = big[..super::super::world_diff::MAX_RECEIPT_HOMING_DIAG].to_vec();
    let prior = apply_diag_value(
        2,
        &reply_shell(),
        "accepted",
        "observation",
        &big_stats,
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &views,
        Some(102),
    );
    let current_prefix = big[..super::super::world_diff::MAX_RECEIPT_HOMING_DIAG].to_vec();
    assert!(
        receipt_proof_changed(&views, &current_prefix, 18, Some(&prior)),
        "same prefix with changed total must log"
    );
}

#[test]
fn homing_prefix_change_logs() {
    let views = vec![("o1".to_owned(), "ws1".to_owned())];
    let big: Vec<(String, String, String)> = (0..17)
        .map(|n| (format!("w{n:02}"), "o1".to_owned(), "ws1".to_owned()))
        .collect();
    let mut big_stats = stats_shell();
    big_stats.receipt_homing_total = big.len();
    big_stats.receipt_homing = big[..super::super::world_diff::MAX_RECEIPT_HOMING_DIAG].to_vec();
    let prior = apply_diag_value(
        2,
        &reply_shell(),
        "accepted",
        "observation",
        &big_stats,
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &views,
        Some(102),
    );
    let mut changed_prefix = big[..super::super::world_diff::MAX_RECEIPT_HOMING_DIAG].to_vec();
    changed_prefix[0] = ("w99".to_owned(), "o1".to_owned(), "ws1".to_owned());
    assert!(
        receipt_proof_changed(&views, &changed_prefix, 17, Some(&prior)),
        "changed prefix with same total must log"
    );
}

#[test]
fn tail_only_homing_stays_quiet() {
    // Tail-only change past the cap keeps the same prefix and total,
    // so it stays quiet: the omitted tail is unavailable, never
    // whole-map proof. No tail census, hash, or history is kept.
    let views = vec![("o1".to_owned(), "ws1".to_owned())];
    let big: Vec<(String, String, String)> = (0..17)
        .map(|n| (format!("w{n:02}"), "o1".to_owned(), "ws1".to_owned()))
        .collect();
    let mut big_stats = stats_shell();
    big_stats.receipt_homing_total = big.len();
    big_stats.receipt_homing = big[..super::super::world_diff::MAX_RECEIPT_HOMING_DIAG].to_vec();
    let prior = apply_diag_value(
        3,
        &reply_shell(),
        "accepted",
        "observation",
        &big_stats,
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &views,
        Some(103),
    );
    let tail_changed = big[..super::super::world_diff::MAX_RECEIPT_HOMING_DIAG].to_vec();
    let mut full_tail_changed = big.clone();
    full_tail_changed[16] = ("w99".to_owned(), "o1".to_owned(), "ws1".to_owned());
    let current_prefix =
        full_tail_changed[..super::super::world_diff::MAX_RECEIPT_HOMING_DIAG].to_vec();
    assert_eq!(current_prefix, tail_changed);
    assert!(
        !receipt_proof_changed(&views, &current_prefix, 17, Some(&prior)),
        "tail-only change past the cap must stay omitted-quiet"
    );
}

#[test]
fn receipt_only_row_emits_once_then_stays_quiet_with_aba() {
    let quiet = super::super::world_diff::ApplyStats::default();
    let reply = reply_shell();
    let report = report_shell(vec![]);
    let route = || {
        fresh_route_value(
            "",
            None,
            "focused-output-last-focused",
            "active-output",
            (None, None, None, "retained"),
        )
    };
    let dir = std::env::temp_dir().join(format!(
        "tiler-receipt-aba-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("dir");
    let log = dir.join("apply.log");
    let mut owner = crate::owner_log::OwnerLog::proof_at(&log);
    // Shutting the proof writer down flushes the file for a stable count;
    // reopen in append mode so later emits in this sequence still land.
    let count_rows = |owner: &mut crate::owner_log::OwnerLog, reopen: bool| {
        owner.shutdown();
        let rows = std::fs::read_to_string(&log)
            .map(|text| text.lines().filter(|line| !line.is_empty()).count())
            .unwrap_or(0);
        if reopen {
            *owner = crate::owner_log::OwnerLog::open_in_append(
                tiler_log::Level::Debug,
                log.parent().unwrap(),
                Some(&log),
            )
            .expect("append owner");
        }
        rows
    };
    let empty: Vec<(String, String)> = Vec::new();
    let proven = vec![("o1".to_owned(), "ws2".to_owned())];
    let first = apply_diag_value(
        10,
        &reply,
        "accepted",
        "observation",
        &quiet,
        &[],
        &[],
        None,
        &[],
        &[],
        route(),
        None,
        false,
        &report,
        &empty,
        Some(10),
    );
    assert!(receipt_proof_changed(&empty, &[], 0, None));
    assert!(log_apply_diag(
        &owner,
        true,
        10,
        &reply,
        "accepted",
        "observation",
        &quiet,
        &[],
        &[],
        None,
        &[],
        &[],
        route(),
        None,
        false,
        &report,
        &empty,
        Some(10),
        (None, None),
        false,
        true,
        0,
    ));
    assert_eq!(count_rows(&mut owner, true), 1);
    assert!(!receipt_proof_changed(&empty, &[], 0, Some(&first)));
    assert!(!log_apply_diag(
        &owner,
        true,
        11,
        &reply,
        "accepted",
        "observation",
        &quiet,
        &[],
        &[],
        None,
        &[],
        &[],
        route(),
        None,
        false,
        &report,
        &empty,
        Some(11),
        (None, None),
        false,
        false,
        0,
    ));
    assert_eq!(count_rows(&mut owner, true), 1);
    assert!(receipt_proof_changed(&proven, &[], 0, Some(&first)));
    assert!(log_apply_diag(
        &owner,
        true,
        12,
        &reply,
        "accepted",
        "observation",
        &quiet,
        &[],
        &[],
        None,
        &[],
        &[],
        route(),
        None,
        false,
        &report,
        &proven,
        Some(12),
        (None, None),
        false,
        true,
        0,
    ));
    assert_eq!(count_rows(&mut owner, true), 2);
    let second = apply_diag_value(
        12,
        &reply,
        "accepted",
        "observation",
        &quiet,
        &[],
        &[],
        None,
        &[],
        &[],
        route(),
        None,
        false,
        &report,
        &proven,
        Some(12),
    );
    assert!(!receipt_proof_changed(&proven, &[], 0, Some(&second)));
    assert!(!log_apply_diag(
        &owner,
        true,
        13,
        &reply,
        "accepted",
        "observation",
        &quiet,
        &[],
        &[],
        None,
        &[],
        &[],
        route(),
        None,
        false,
        &report,
        &proven,
        Some(13),
        (None, None),
        false,
        false,
        0,
    ));
    assert_eq!(count_rows(&mut owner, true), 2);
    assert!(receipt_proof_changed(&empty, &[], 0, Some(&second)));
    assert!(log_apply_diag(
        &owner,
        true,
        14,
        &reply,
        "accepted",
        "observation",
        &quiet,
        &[],
        &[],
        None,
        &[],
        &[],
        route(),
        None,
        false,
        &report,
        &empty,
        Some(14),
        (None, None),
        false,
        true,
        0,
    ));
    assert_eq!(count_rows(&mut owner, false), 3);
    assert!(!log.join("extra").exists());
}

#[test]
fn trace_off_builds_no_receipt_payload_or_file_even_on_change() {
    let quiet = super::super::world_diff::ApplyStats::default();
    let reply = reply_shell();
    let report = report_shell(vec![]);
    let dir = std::env::temp_dir().join(format!(
        "tiler-receipt-dark-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).expect("dir");
    let log = dir.join("dark.log");
    let dark_owner = crate::owner_log::OwnerLog::disabled();
    assert!(!log_apply_diag(
        &dark_owner,
        false,
        20,
        &reply,
        "accepted",
        "observation",
        &quiet,
        &[],
        &[],
        None,
        &[],
        &[],
        fresh_route_value(
            "",
            None,
            "focused-output-last-focused",
            "active-output",
            (None, None, None, "retained"),
        ),
        None,
        false,
        &report,
        &[("o1".to_owned(), "ws2".to_owned())],
        Some(20),
        (None, None),
        false,
        true,
        0,
    ));
    assert!(!log.exists());
    let value = apply_diag_value(
        21,
        &reply,
        "accepted",
        "observation",
        &quiet,
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report,
        &[],
        None,
    );
    assert_eq!(value["receipt_views"], serde_json::json!([]));
    assert!(value["receipt_proof_mono_ms"].is_null());
}

#[test]
fn paired_copy_retains_exact_proof_timestamp_and_rows() {
    let rows = vec![("o1".to_owned(), "ws2".to_owned())];
    let proof = apply_diag_value(
        30,
        &reply_shell(),
        "accepted",
        "observation",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &rows,
        Some(4242),
    );
    assert_eq!(proof["receipt_proof_mono_ms"], serde_json::json!(4242));
    let mut paired = proof.clone();
    paired["paired"] = serde_json::json!(true);
    assert_eq!(paired["receipt_proof_mono_ms"], serde_json::json!(4242));
    assert_eq!(paired["receipt_views"], proof["receipt_views"]);
}

#[test]
fn warp_request_and_staged_witness_publish_exact_values() {
    let mut reply = reply_shell();
    reply.warp_request = Some(tiler_core::world_report::WarpRequest {
        id: "warp-trace-7".to_owned(),
        target: WindowId("w-42".to_owned()),
        revision: 7,
        output: OutputId("o1".to_owned()),
        workspace: WorkspaceId("w1".to_owned()),
        point: (900, 300),
        pointer_baseline: Some(41),
    });
    let mut value = apply_diag_value(
        61,
        &reply,
        "accepted",
        "observation",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[],
        None,
    );
    attach_warp_witness(&mut value, (Some(41), Some("warp-trace-7".to_owned())));
    // The accepted reply's warp request rides verbatim: id, target,
    // revision, output, workspace, point, and pointer baseline, never a
    // re-derived or clamped copy.
    assert_eq!(
        value["warp_request"]["id"],
        serde_json::json!("warp-trace-7")
    );
    assert_eq!(value["warp_request"]["target"], serde_json::json!("w-42"));
    assert_eq!(value["warp_request"]["rev"], serde_json::json!(7));
    assert_eq!(value["warp_request"]["out"], serde_json::json!("o1"));
    assert_eq!(value["warp_request"]["ws"], serde_json::json!("w1"));
    assert_eq!(
        value["warp_request"]["point"],
        serde_json::json!([900, 300])
    );
    assert_eq!(
        value["warp_request"]["pointer_baseline"],
        serde_json::json!(41)
    );
    // The staged witness rides as an integer generation and the exact
    // spent id string; the capability is the effective declaration.
    assert!(value["pointer_activity"].is_u64());
    assert_eq!(value["pointer_activity"], serde_json::json!(41));
    assert!(value["warp_spent"].is_string());
    assert_eq!(value["warp_spent"], serde_json::json!("warp-trace-7"));
    assert_eq!(
        value["warp_capability"],
        serde_json::json!(super::super::settings::WARP_SUPPORTED)
    );
    assert_eq!(value["warp_capability"], serde_json::json!(true));
}

#[test]
fn absent_warp_request_and_witness_publish_explicit_nulls() {
    let value = apply_diag_value(
        62,
        &reply_shell(),
        "accepted",
        "observation",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![]),
        &[],
        None,
    );
    // No accepted warp request: an explicit null object, never an
    // empty-bodied stand-in.
    assert!(value["warp_request"].is_null());
    assert!(value["pointer_activity"].is_null());
    assert!(value["warp_spent"].is_null());
    // The capability is still an effective boolean declaration.
    assert!(value["warp_capability"].is_boolean());
    assert_eq!(
        value["warp_capability"],
        serde_json::json!(super::super::settings::WARP_SUPPORTED)
    );
    // Attaching an absent witness keeps both keys explicit nulls.
    let mut attached = value.clone();
    attach_warp_witness(&mut attached, (None, None));
    assert!(attached["pointer_activity"].is_null());
    assert!(attached["warp_spent"].is_null());
}

#[test]
fn geometry_rows_carry_scale_and_presence_only_identity() {
    let rect = tiler_core::geometry::Rect {
        x: 0,
        y: 0,
        w: 1920,
        h: 1080,
    };
    let mut screen = screen_shell("o1", rect, rect, 0, 0, true, true);
    screen.scale = 1.5;
    screen.identity = tiler_core::world_report::OutputIdentity {
        manufacturer: Some("Mfr-Secret-Text".to_owned()),
        model: Some("Model-Secret-Text".to_owned()),
        serial: Some("Serial-Secret-Text".to_owned()),
        connector: None,
    };
    let value = apply_diag_value(
        63,
        &reply_shell(),
        "accepted",
        "observation",
        &stats_shell(),
        &[],
        &[],
        None,
        &[],
        &[],
        serde_json::json!({}),
        None,
        false,
        &report_shell(vec![screen]),
        &[],
        None,
    );
    let geometry = value["desired_geometry"]
        .as_array()
        .expect("desired geometry");
    assert_eq!(geometry.len(), 1);
    let scale = geometry[0]["scale"].as_f64().expect("scale is a number");
    assert!(scale.is_finite() && scale > 0.0);
    assert_eq!(geometry[0]["scale"], serde_json::json!(1.5));
    // Identity is presence only: exactly the four boolean keys, no
    // manufacturer/model/serial/connector text values.
    let identity = geometry[0]["identity"]
        .as_object()
        .expect("identity is an object");
    assert_eq!(identity.len(), 4);
    assert_eq!(identity["manufacturer"], serde_json::json!(true));
    assert_eq!(identity["model"], serde_json::json!(true));
    assert_eq!(identity["serial"], serde_json::json!(true));
    assert_eq!(identity["connector"], serde_json::json!(false));
    for key in ["manufacturer", "model", "serial", "connector"] {
        assert!(
            identity[key].is_boolean(),
            "identity {key} is a presence boolean"
        );
    }
    let text = value.to_string();
    assert!(!text.contains("Mfr-Secret-Text"));
    assert!(!text.contains("Model-Secret-Text"));
    assert!(!text.contains("Serial-Secret-Text"));
}
