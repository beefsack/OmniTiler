#[test]
fn invalidation_witness_strips_and_validates_strictly() {
    // Missing or null proof yields no drawable coverage, never a
    // refusal; the key strips before the strict core decode.
    let mut missing: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str::<serde_json::Value>("{}")
            .expect("object")
            .as_object()
            .expect("map")
            .clone();
    assert_eq!(
        normalize_invalidation_witness(&mut missing).expect("missing is None"),
        None
    );
    assert!(!missing.contains_key("nativeInvalidWitness"));
    let mut null: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str::<serde_json::Value>("{\"nativeInvalidWitness\":null}")
            .expect("object")
            .as_object()
            .expect("map")
            .clone();
    assert_eq!(
        normalize_invalidation_witness(&mut null).expect("null is None"),
        None
    );
    // A well-formed witness validates and strips, binding as coverage.
    let mut proven: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str::<serde_json::Value>(
            "{\"nativeInvalidWitness\":{\"instance\":\"effect-1\",\"counter\":\"7\"},\"v\":4}",
        )
        .expect("object")
        .as_object()
        .expect("map")
        .clone();
    assert_eq!(
        normalize_invalidation_witness(&mut proven).expect("witness validates"),
        Some(CoverWitness {
            instance: "effect-1".to_owned(),
            counter: "7".to_owned(),
        })
    );
    assert!(!proven.contains_key("nativeInvalidWitness"));
    assert_eq!(
        proven.get("v").expect("other keys survive").as_u64(),
        Some(4)
    );
    // Malformed proof refuses: mistyped, wrong keys, non-canonical
    // counters, and non-opaque instances.
    for bad in [
        "{\"nativeInvalidWitness\":7}",
        "{\"nativeInvalidWitness\":{\"instance\":\"effect-1\"}}",
        "{\"nativeInvalidWitness\":{\"instance\":\"effect-1\",\"counter\":\"07\"}}",
        "{\"nativeInvalidWitness\":{\"instance\":\"effect-1\",\"counter\":7}}",
        "{\"nativeInvalidWitness\":{\"instance\":\"\",\"counter\":\"7\"}}",
        "{\"nativeInvalidWitness\":{\"instance\":\"effect-1\",\"counter\":\"7\",\"extra\":1}}",
    ] {
        let mut inner: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str::<serde_json::Value>(bad)
                .expect("object")
                .as_object()
                .expect("map")
                .clone();
        assert!(
            normalize_invalidation_witness(&mut inner).is_err(),
            "malformed witness refuses: {bad}"
        );
    }
}

#[test]
fn requester_serializer_preserves_all_non_preview_result_vocabulary() {
    use tiler_core::directional::{Direction, OutputId, WindowId, WorkspaceId};
    use tiler_core::geometry::Rect;
    use tiler_core::session::DomainKey;
    use tiler_core::world_directional::DirectionalOutcome;
    use tiler_core::world_report::{
        BatchDisposition, CommandDisposition, CommandRejectKind, CommandResult,
    };

    let mut broker = WorldBroker::new();
    let generation = broker.generation().to_owned();
    let sender = ":1.99";
    let mut next_client_cmd = 1u64;

    let mut settle_and_take = |result: Option<CommandResult>| -> serde_json::Value {
        let client_cmd = next_client_cmd.to_string();
        next_client_cmd += 1;
        let queue_req = format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"vocab\",\"clientCmd\":\"{client_cmd}\",\
              \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
        );
        let queued: serde_json::Value =
            serde_json::from_str(&broker.queue_command(sender, &queue_req).expect("queued"))
                .expect("JSON");
        assert_eq!(queued["outcome"], "queued");
        let drained = std::mem::take(&mut broker.pending);
        assert_eq!(drained.len(), 1);
        let seq = drained[0].global_seq;
        let disposition = match result {
            Some(CommandResult::Rejected { kind }) => CommandDisposition::Refused(kind),
            other => CommandDisposition::Executed(other),
        };
        broker
            .settle_batch(&drained, &[BatchDisposition { seq, disposition }])
            .expect("settle");
        let take_req = format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"vocab\",\"clientCmd\":\"{client_cmd}\"}}"
        );
        serde_json::from_str(&broker.take_result(sender, &take_req).expect("take")).expect("JSON")
    };

    // None -> ready with null result.
    let none_take = settle_and_take(None);
    assert_eq!(none_take["outcome"], "ready");
    assert!(none_take["result"].is_null());

    // Float placement, no-space, and unfloat.
    let placed = settle_and_take(Some(CommandResult::Float {
        window: WindowId("win-a".to_owned()),
        rect: Some(Rect {
            x: 10,
            y: 20,
            w: 640,
            h: 480,
        }),
        no_space: false,
    }));
    assert_eq!(placed["outcome"], "ready");
    assert_eq!(placed["result"]["op"], "toggle-float");
    assert_eq!(placed["result"]["win"], "win-a");
    assert_eq!(
        placed["result"]["rect"],
        serde_json::json!([10, 20, 640, 480])
    );
    assert!(placed["result"].get("noSpace").is_none());

    let no_space = settle_and_take(Some(CommandResult::Float {
        window: WindowId("win-a".to_owned()),
        rect: None,
        no_space: true,
    }));
    assert_eq!(no_space["outcome"], "ready");
    assert_eq!(no_space["result"]["op"], "toggle-float");
    assert_eq!(no_space["result"]["win"], "win-a");
    assert!(no_space["result"]["rect"].is_null());
    assert_eq!(no_space["result"]["noSpace"], true);

    let unfloat = settle_and_take(Some(CommandResult::Float {
        window: WindowId("win-a".to_owned()),
        rect: None,
        no_space: false,
    }));
    assert_eq!(unfloat["outcome"], "ready");
    assert_eq!(unfloat["result"]["win"], "win-a");
    assert!(unfloat["result"]["rect"].is_null());
    assert!(unfloat["result"].get("noSpace").is_none());

    // Migration.
    let migration = settle_and_take(Some(CommandResult::Migration {
        direction: Direction::Right,
        source: DomainKey {
            output: OutputId("out-b".to_owned()),
            workspace: WorkspaceId("ws-a".to_owned()),
        },
        target: DomainKey {
            output: OutputId("out-a".to_owned()),
            workspace: WorkspaceId("ws-a".to_owned()),
        },
        members: vec![WindowId("win-a".to_owned())],
        floats: 0,
    }));
    assert_eq!(migration["outcome"], "ready");
    assert_eq!(migration["result"]["op"], "migrate-workspace");
    assert_eq!(migration["result"]["direction"], "right");
    assert_eq!(migration["result"]["sourceOut"], "out-b");
    assert_eq!(migration["result"]["targetOut"], "out-a");

    // Maximize.
    let maximize = settle_and_take(Some(CommandResult::Maximize {
        window: WindowId("win-a".to_owned()),
        maximized: true,
        clear_fullscreen: true,
        was_maximized: false,
    }));
    assert_eq!(maximize["outcome"], "ready");
    assert_eq!(maximize["result"]["op"], "maximize");
    assert_eq!(maximize["result"]["win"], "win-a");
    assert_eq!(maximize["result"]["maximized"], true);
    assert_eq!(maximize["result"]["clearFullscreen"], true);
    assert_eq!(maximize["result"]["wasMaximized"], false);

    // All 16 DirectionalOutcome tokens.
    let directional_cases = [
        (
            DirectionalOutcome::FocusRefusedFloating,
            Some("win-a"),
            None,
        ),
        (DirectionalOutcome::MoveRefusedFloating, Some("win-a"), None),
        (
            DirectionalOutcome::FocusRefusedWorkspaceFloating,
            Some("win-a"),
            None,
        ),
        (
            DirectionalOutcome::MoveRefusedWorkspaceFloating,
            Some("win-a"),
            None,
        ),
        (
            DirectionalOutcome::MoveRefusedFullscreen,
            Some("win-a"),
            None,
        ),
        (
            DirectionalOutcome::FocusRefusedMaximize,
            Some("win-a"),
            None,
        ),
        (DirectionalOutcome::FocusFloatRetained, Some("win-a"), None),
        (
            DirectionalOutcome::FocusFloatRefusedStale,
            Some("win-a"),
            None,
        ),
        (DirectionalOutcome::FocusUnfocusedRetained, None, None),
        (
            DirectionalOutcome::MoveFloatRefusedStale,
            Some("win-a"),
            None,
        ),
        (
            DirectionalOutcome::MoveFloatRefusedInvalidGeometry,
            Some("win-a"),
            None,
        ),
        (
            DirectionalOutcome::MoveFloatRefusedConstraints,
            Some("win-a"),
            None,
        ),
        (
            DirectionalOutcome::MoveFloatRefusedUnknownOutput,
            Some("win-a"),
            None,
        ),
        (
            DirectionalOutcome::FocusFloatApplied,
            Some("win-a"),
            Some(Rect {
                x: 8,
                y: 8,
                w: 800,
                h: 600,
            }),
        ),
        (
            DirectionalOutcome::MoveFloatApplied,
            Some("win-a"),
            Some(Rect {
                x: 8,
                y: 8,
                w: 800,
                h: 600,
            }),
        ),
        (DirectionalOutcome::NeedClear, Some("win-a"), None),
    ];
    for (outcome, target, rect) in directional_cases {
        let taken = settle_and_take(Some(CommandResult::Directional {
            outcome,
            target: target.map(|w| WindowId(w.to_owned())),
            rect,
            cause: None,
        }));
        assert_eq!(taken["outcome"], "ready");
        assert_eq!(taken["result"]["op"], "directional");
        assert_eq!(taken["result"]["outcome"], outcome.as_str());
        assert!(taken["result"]["cause"].is_null());
    }

    // All 5 directional cause tokens.
    for cause in [
        "no-target",
        "unknown-window",
        "focus-present",
        "no-source",
        "no-adjacent-output",
    ] {
        let taken = settle_and_take(Some(CommandResult::Directional {
            outcome: DirectionalOutcome::FocusUnfocusedRetained,
            target: None,
            rect: None,
            cause: Some(cause.to_owned()),
        }));
        assert_eq!(taken["outcome"], "ready");
        assert_eq!(taken["result"]["op"], "directional");
        assert_eq!(taken["result"]["cause"], cause);
    }

    // All 17 CommandRejectKind tokens via failed Take lane.
    for kind in [
        CommandRejectKind::FocusUnknown,
        CommandRejectKind::SendTargetUnknown,
        CommandRejectKind::SendWindowUnknown,
        CommandRejectKind::SendRefused,
        CommandRejectKind::ViewOutputUnknown,
        CommandRejectKind::ViewTargetUnknown,
        CommandRejectKind::TransferInFlight,
        CommandRejectKind::DirectionInvalid,
        CommandRejectKind::ScopeHeld,
        CommandRejectKind::SelectionUnknown,
        CommandRejectKind::MigrationRefused,
        CommandRejectKind::OperationRefused,
        CommandRejectKind::TilingTargetUnknown,
        CommandRejectKind::StateUnsupported,
        CommandRejectKind::StateUnknown,
        CommandRejectKind::FullscreenNotExitable,
        CommandRejectKind::StaleRenderTarget,
    ] {
        let taken = settle_and_take(Some(CommandResult::Rejected { kind }));
        assert_eq!(taken["outcome"], "failed");
        assert_eq!(taken["kind"], kind.as_str());
        assert!(taken.get("result").is_none());
    }
}

#[test]
fn typed_clock_gate_checks_all_stamped_lanes_skips_null_and_visibility_and_preserves_identity() {
    let decode_with_attempts = |property_attempts: &str, creation_attempts: &str| {
        let win_a = test_window_json("win-a");
        let json = format!(
            "{{\"v\":4,\"adapter\":\"ad-1\",\"gen\":\"g-1\",\"obs\":\"1\",\"reqSeq\":\"1\",\
            \"req\":\"r-1\",\"cmdSeq\":null,\"command\":null,\"monotonicMs\":\"9\",\
            \"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
            \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
            \"identity\":{{\"manufacturer\":null,\"model\":null,\"serial\":null,\"connector\":null}}}}],\
            \"windows\":[{win_a}],\"closed\":[],\"native\":[],\"focused\":\"win-a\",\"foregroundKnown\":true,\
            \"complete\":true,\"gesture\":false,\"cursor\":null,\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\
            \"actionCached\":null,\"actionOutputs\":[\"DP-1\"],\
            \"presentation\":{{\"foreground\":\"\",\"minimized\":false,\"maximized\":false,\
            \"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\"frame\":null,\
            \"chordHeld\":false,\"moveWindow\":\"\",\"pagerOrder\":[\"win-a\"],\
            \"pagerFrames\":[{{\"win\":\"win-a\",\"live\":[0,0,200,200]}}],\
            \"witness\":null,\"foregroundOut\":null}},\
            \"intentRecords\":[],\"propertyAttempts\":{property_attempts},\
            \"creationAttempts\":{creation_attempts},\"focusFeedback\":[],\
            \"focusChanges\":null,\"rendererInput\":null,\"gestureIngress\":null}}"
        );
        let map = serde_json::from_str::<serde_json::Value>(&json)
            .expect("json")
            .as_object()
            .expect("obj")
            .clone();
        decode_report_v4_map(&map).expect("decoded report")
    };

    // 1. Boundary control: attemptMs == clock passes on all 5 stamped lanes
    // (frame Some, member, view, state, creation), plus frame None + huge
    // attemptId and unstamped visibility.
    let prop_ok = "[{\"kind\":\"frame\",\"win\":\"win-a\",\"target\":[0,0,200,200],\
        \"disposition\":{\"kind\":\"called\",\"setter\":\"accepted\"},\"readback\":null,\
        \"dpiBefore\":null,\"dpiAfter\":null,\"attemptId\":\"999\",\"attemptMs\":\"9\",\"purpose\":{\"kind\":\"layout\"}},\
        {\"kind\":\"frame\",\"win\":\"win-b\",\"target\":[0,0,200,200],\
        \"disposition\":{\"kind\":\"called\",\"setter\":\"accepted\"},\"readback\":null,\
        \"dpiBefore\":null,\"dpiAfter\":null,\"attemptId\":\"999\",\"attemptMs\":null,\"purpose\":{\"kind\":\"layout\"}},\
        {\"kind\":\"member\",\"op\":\"op-m\",\"win\":\"win-a\",\"out\":\"DP-1\",\"ws\":\"ws-1\",\
        \"disposition\":{\"kind\":\"called\",\"setter\":\"accepted\"},\"pre\":null,\"post\":null,\"attemptMs\":\"9\"},\
        {\"kind\":\"view\",\"op\":\"op-v\",\"out\":\"DP-1\",\"ws\":\"ws-1\",\
        \"disposition\":{\"kind\":\"called\",\"setter\":\"accepted\"},\"pre\":null,\"post\":null,\"base\":null,\"attemptMs\":\"9\",\"postMember\":null},\
        {\"kind\":\"state\",\"win\":\"win-a\",\"property\":\"fullscreen\",\"target\":true,\"rev\":\"1\",\
        \"disposition\":{\"kind\":\"called\",\"setter\":\"accepted\"},\"pre\":false,\"post\":true,\"attemptMs\":\"9\"},\
        {\"kind\":\"visibility\",\"win\":\"win-a\",\"target\":true,\"revision\":\"1\",\"path\":\"staged\",\
        \"disposition\":{\"kind\":\"called\",\"setter\":\"accepted\"},\"reason\":\"\",\"pre\":null,\"post\":null}]";
    let create_ok = "[{\"op\":\"op-c\",\"ws\":\"ws-2\",\"out\":\"DP-1\",\
        \"setter\":\"accepted\",\"before\":[],\"after\":[],\
        \"created\":null,\"attemptMs\":\"9\"}]";
    let mut at_clock = decode_with_attempts(prop_ok, create_ok);
    gate_decoded_attempts_by_clock(&mut at_clock.report, 9);
    assert_eq!(at_clock.report.frames.len(), 2);
    assert_eq!(at_clock.report.frames[0].attempt_id, 999);
    assert_eq!(at_clock.report.frames[0].attempt_ms, Some(9));
    assert_eq!(at_clock.report.frames[1].attempt_id, 999);
    assert_eq!(at_clock.report.frames[1].attempt_ms, None);
    assert_eq!(at_clock.report.member_attempts.len(), 1);
    assert_eq!(at_clock.report.view_attempts.len(), 1);
    assert_eq!(at_clock.report.state_attempts.len(), 1);
    assert_eq!(at_clock.report.creation_attempts.len(), 1);
    assert_eq!(at_clock.report.visibility_attempts.len(), 1);
    assert!(at_clock.report.held_attempts.is_empty());

    // 2. Clock == 8: all 5 stamped rows (attemptMs == 9) are ignored in
    // place without synthesizing held_attempts or mutating residuals;
    // null frame attemptMs (win-b, with attemptId == 999) and unstamped
    // visibility survive.
    let mut above_clock = decode_with_attempts(prop_ok, create_ok);
    let residual_before = above_clock.residual.clone();
    gate_decoded_attempts_by_clock(&mut above_clock.report, 8);
    assert_eq!(above_clock.report.frames.len(), 1);
    assert_eq!(above_clock.report.frames[0].window.0, "win-b");
    assert_eq!(above_clock.report.frames[0].attempt_ms, None);
    assert_eq!(above_clock.report.frames[0].attempt_id, 999);
    assert!(above_clock.report.member_attempts.is_empty());
    assert!(above_clock.report.view_attempts.is_empty());
    assert!(above_clock.report.state_attempts.is_empty());
    assert!(above_clock.report.creation_attempts.is_empty());
    assert_eq!(above_clock.report.visibility_attempts.len(), 1);
    assert!(above_clock.report.held_attempts.is_empty());
    assert_eq!(above_clock.residual, residual_before);

    // 3. Already codec-held rows and their original residual stay
    // untouched while valid siblings survive and future-stamped rows are
    // ignored.
    let prop_with_held = "[{\"kind\":\"frame\",\"win\":\"win-a\",\"target\":[0,0,200,200],\
        \"disposition\":{\"kind\":\"called\",\"setter\":\"accepted\"},\"readback\":null,\
        \"dpiBefore\":null,\"dpiAfter\":null,\"attemptId\":\"999\",\"attemptMs\":\"9\",\"purpose\":{\"kind\":\"layout\"}},\
        {\"kind\":\"frame\",\"win\":\"win-c\",\"target\":[0,0,200,200],\
        \"disposition\":{\"kind\":\"called\",\"setter\":\"accepted\"},\"readback\":null,\
        \"dpiBefore\":null,\"dpiAfter\":null,\"attemptId\":\"2\",\"attemptMs\":\"9\",\"purpose\":{\"kind\":\"layout\"},\"extra\":1},\
        {\"kind\":\"frame\",\"win\":\"win-b\",\"target\":[0,0,200,200],\
        \"disposition\":{\"kind\":\"called\",\"setter\":\"accepted\"},\"readback\":null,\
        \"dpiBefore\":null,\"dpiAfter\":null,\"attemptId\":\"999\",\"attemptMs\":\"8\",\"purpose\":{\"kind\":\"layout\"}}]";
    let mut with_held = decode_with_attempts(prop_with_held, "[]");
    let held_before = with_held.report.held_attempts.clone();
    let held_residual_before = with_held.residual.clone();
    assert_eq!(held_before.len(), 1);
    gate_decoded_attempts_by_clock(&mut with_held.report, 8);
    assert_eq!(with_held.report.frames.len(), 1);
    assert_eq!(with_held.report.frames[0].window.0, "win-b");
    assert_eq!(with_held.report.frames[0].attempt_id, 999);
    assert_eq!(with_held.report.frames[0].attempt_ms, Some(8));
    assert_eq!(with_held.report.held_attempts, held_before);
    assert_eq!(with_held.residual, held_residual_before);
}

#[test]
fn inline_commands_settle_positionally_without_queue_or_requester_state() {
    let (mut broker, adapter, generation) = bound_test_broker();
    broker
        .dispatch_capture(&bound_capture_env(adapter, &generation, 1, "[]"))
        .expect("seed capture");
    assert!(broker.engine.is_ready(), "seed must reach readiness");

    let env = with_inline_commands(
        bound_capture_env(adapter, &generation, 2, "[]"),
        r#"[{"op":"focus","win":"win-b"},{"op":"focus","win":"missing-window"},{"op":"focus","win":"win-a"}]"#,
    );
    let reply: serde_json::Value =
        serde_json::from_str(&broker.dispatch_capture(&env).expect("inline capture"))
            .expect("inline reply JSON");
    assert_ne!(reply["outcome"], "rejected", "{reply}");
    let results = reply["inlineResults"]
        .as_array()
        .expect("nonempty inline array yields positional results");
    assert_eq!(results.len(), 3);
    assert_eq!(results[0]["outcome"], "ready");
    assert!(results[0]["result"].is_null());
    assert_eq!(results[1]["outcome"], "failed");
    assert_eq!(results[1]["kind"], "focus-unknown");
    assert_eq!(results[2]["outcome"], "ready");
    assert!(reply.get("result").is_none(), "{reply}");
    for item in results {
        assert!(item.get("v").is_none());
        assert!(item.get("gen").is_none());
        assert!(item.get("globalCmd").is_none());
    }
    assert!(broker.pending.is_empty(), "inline work never parks");
    assert!(broker.settled.is_empty(), "inline work has no take result");
    assert!(broker.retired.is_empty());
    assert_eq!(
        broker.next_command_seq, 4,
        "ready adoption commits the range"
    );

    // Exact remembered source replay retains the encoded outcomes without
    // executing again.
    let revision = broker.engine.state_revision();
    let next_seq = broker.next_command_seq;
    let replay = broker.dispatch_capture_call(&env).expect("exact replay");
    let cached = &broker.responses["src-2-t"];
    assert_eq!(replay.body, cached.reply);
    assert_eq!(replay.summary, cached.summary.clone().replayed());
    assert_eq!(
        replay.summary.signal.expect("capture wake").revision,
        revision
    );
    assert_eq!(broker.engine.state_revision(), revision);
    assert_eq!(broker.next_command_seq, next_seq);
}

#[test]
fn invalid_inline_input_refuses_in_band_without_floor_sequence_or_drain_side_effects() {
    let (mut broker, adapter, generation) = bound_test_broker();
    broker
        .dispatch_capture(&bound_capture_env(adapter, &generation, 1, "[]"))
        .expect("seed capture");
    let queued = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"1\",\
          \"command\":{{\"op\":\"focus\",\"win\":\"win-b\"}}}}"
    );
    broker.queue_command(":1.42", &queued).expect("queue");
    assert_eq!(broker.pending.len(), 1);
    let floor = broker.source_floor;
    let next_seq = broker.next_command_seq;
    let revision = broker.engine.state_revision();

    let env = with_inline_commands(
        bound_capture_env(adapter, &generation, 2, "[]"),
        r#"[{"op":"no-such-op"}]"#,
    );
    let reply: serde_json::Value =
        serde_json::from_str(&broker.dispatch_capture(&env).expect("in-band refusal"))
            .expect("refusal JSON");
    assert_eq!(reply["outcome"], "rejected");
    assert_eq!(reply["kind"], "snapshot-invalid");
    assert_eq!(reply["message"], "command-invalid");
    assert_eq!(broker.pending.len(), 1, "whole refusal must not drain");
    assert_eq!(broker.source_floor, floor, "refusal must not advance floor");
    assert_eq!(broker.next_command_seq, next_seq);
    assert_eq!(broker.engine.state_revision(), revision);
    assert!(
        !broker.responses.contains_key("src-2-t"),
        "invalid inline refusal is not remembered"
    );

    // The same source can be retried with a valid inline batch and then
    // drains the parked FIFO normally.
    let retry = with_inline_commands(
        bound_capture_env(adapter, &generation, 2, "[]"),
        r#"[{"op":"focus","win":"win-a"}]"#,
    );
    let retry_reply: serde_json::Value =
        serde_json::from_str(&broker.dispatch_capture(&retry).expect("retry capture"))
            .expect("retry JSON");
    assert_ne!(retry_reply["outcome"], "rejected", "{retry_reply}");
    assert_eq!(retry_reply["inlineResults"][0]["outcome"], "ready");
    assert!(broker.pending.is_empty());
    assert_eq!(broker.settled.len(), 1, "external command still settles");
}

#[test]
fn inline_commands_observe_the_combined_parked_batch_cap() {
    let (mut broker, adapter, generation) = bound_test_broker();
    for index in 0..MAX_PENDING_COMMANDS {
        broker.push_inadmissible_for_test(
            ":1.42",
            "c1",
            &index.to_string(),
            focus_command("win-a"),
        );
    }
    assert_eq!(broker.pending.len(), MAX_PENDING_COMMANDS);
    let floor = broker.source_floor;
    let next_seq = broker.next_command_seq;
    let env = with_inline_commands(
        bound_capture_env(adapter, &generation, 1, "[]"),
        r#"[{"op":"focus","win":"win-a"}]"#,
    );
    let reply: serde_json::Value =
        serde_json::from_str(&broker.dispatch_capture(&env).expect("queue-full refusal"))
            .expect("refusal JSON");
    assert_eq!(reply["outcome"], "rejected");
    assert_eq!(reply["kind"], "queue-full");
    assert_eq!(broker.pending.len(), MAX_PENDING_COMMANDS);
    assert_eq!(broker.source_floor, floor);
    assert_eq!(broker.next_command_seq, next_seq);
}

#[test]
fn inline_entry_validation_precedes_combined_capacity_refusal() {
    let (mut broker, adapter, generation) = bound_test_broker();
    for index in 0..MAX_PENDING_COMMANDS {
        broker.push_inadmissible_for_test(
            ":1.42",
            "c1",
            &index.to_string(),
            focus_command("win-a"),
        );
    }
    let floor = broker.source_floor;
    let next_seq = broker.next_command_seq;
    // Far past the combined cap, yet the trailing undecodable entry must
    // still name the structural fault instead of the capacity refusal.
    let mut inline = String::from("[");
    for index in 0..MAX_PENDING_COMMANDS {
        if index > 0 {
            inline.push(',');
        }
        inline.push_str(r#"{"op":"focus","win":"win-a"}"#);
    }
    inline.push_str(r#",{"op":"no-such-op"}]"#);
    let env = with_inline_commands(bound_capture_env(adapter, &generation, 1, "[]"), &inline);
    let reply: serde_json::Value =
        serde_json::from_str(&broker.dispatch_capture(&env).expect("in-band refusal"))
            .expect("refusal JSON");
    assert_eq!(reply["outcome"], "rejected");
    assert_eq!(reply["kind"], "snapshot-invalid");
    assert_eq!(reply["message"], "command-invalid");
    assert_eq!(broker.pending.len(), MAX_PENDING_COMMANDS);
    assert_eq!(broker.source_floor, floor);
    assert_eq!(broker.next_command_seq, next_seq);
}

#[test]
fn bootstrap_inline_commands_all_report_not_run_and_never_park() {
    let (mut broker, adapter, generation) = bound_test_broker();
    let bootstrap = bound_capture_env(adapter, &generation, 1, "[]").replacen(
        "\"complete\":true",
        "\"complete\":false",
        2,
    );
    let next_seq = broker.next_command_seq;
    let env = with_inline_commands(
        bootstrap,
        r#"[{"op":"focus","win":"win-a"},{"op":"toggle-maximize","win":"win-b"}]"#,
    );
    let reply: serde_json::Value =
        serde_json::from_str(&broker.dispatch_capture(&env).expect("bootstrap capture"))
            .expect("bootstrap JSON");
    assert_ne!(reply["outcome"], "rejected", "{reply}");
    assert_eq!(reply["ready"], false);
    let results = reply["inlineResults"].as_array().expect("inline results");
    assert_eq!(results.len(), 2);
    for item in results {
        assert_eq!(item["outcome"], "not-run");
    }
    assert!(!broker.engine.is_ready());
    assert!(broker.pending.is_empty());
    assert!(broker.settled.is_empty());
    assert_eq!(
        broker.next_command_seq, next_seq,
        "bootstrap not-run entries never spend the command namespace"
    );
}

#[test]
fn inline_result_expansion_counts_toward_the_pre_adoption_reply_bound() {
    let (mut broker, adapter, generation) = bound_test_broker();
    broker
        .dispatch_capture(&bound_capture_env(adapter, &generation, 1, "[]"))
        .expect("seed capture");
    // Capture the same-state no-inline reply first so the bound sits one
    // byte above a fitting reply; the positional outcomes alone push it
    // past the cap before adoption.
    let baseline: serde_json::Value = serde_json::from_str(
        &broker
            .dispatch_capture(&bound_capture_env(adapter, &generation, 2, "[]"))
            .expect("baseline capture"),
    )
    .expect("baseline JSON");
    let revision = broker.engine.state_revision();
    let next_seq = broker.next_command_seq;
    broker.set_max_reply_bytes_for_test(baseline.to_string().len() + 1);

    let env = with_inline_commands(
        bound_capture_env(adapter, &generation, 3, "[]"),
        r#"[{"op":"focus","win":"win-a"}]"#,
    );
    let err = broker
        .dispatch_capture(&env)
        .expect_err("inline expansion must exceed the pre-adoption bound");
    assert!(matches!(err, BrokerError::Oversized));
    assert_eq!(broker.engine.state_revision(), revision);
    assert_eq!(broker.next_command_seq, next_seq);
    assert!(broker.pending.is_empty());
    assert!(!broker.responses.contains_key("src-3-t"));
}

#[test]
fn gnome_host_never_enters_the_kde_gesture_lane() {
    let gesture = serde_json::json!({
        "v": 1, "instance": "gesture-host-gate-1", "serial": "1", "revision": "1",
        "phase": "started", "win": "win-a", "kind": "move",
        "startRect": [0, 0, 200, 200], "startCursor": [10, 10],
        "cursor": [150, 50], "modalMove": 1, "changed": 1,
        "superseded": 0, "available": 1
    });
    let with_gesture = |adapter: &str, generation: &str, seq: u64| {
        bound_capture_env(adapter, generation, seq, "[]").replacen(
            "\"nativeGesture\":null",
            &format!("\"nativeGesture\":{gesture}"),
            1,
        )
    };

    let (mut gnome, adapter, generation) = bound_test_broker_with_host(Host::Gnome);
    let gnome_lane_before = gnome.gesture_lane_debug();
    let gnome_reply: serde_json::Value = serde_json::from_str(
        &gnome
            .dispatch_capture(&with_gesture(adapter, &generation, 1))
            .expect("gnome capture"),
    )
    .expect("gnome reply");
    assert_eq!(gnome_reply["outcome"], "rejected", "{gnome_reply}");
    assert_eq!(gnome_reply["kind"], "unknown-field", "{gnome_reply}");
    assert_eq!(
        gnome.gesture_lane_debug(),
        gnome_lane_before,
        "GNOME must never strip or stage the KDE-native gesture lane"
    );

    gnome.rotate();
    assert_eq!(
        gnome.gesture_lane_debug(),
        gnome_lane_before,
        "rotation must preserve the selected host and keep the KDE lane disabled"
    );
    let _ = gnome
        .discover_connection(&handshake_message(adapter, "hs-rotate"))
        .expect("post-rotation handshake");
    let rotated_generation = gnome.generation().to_owned();
    let rotated_reply: serde_json::Value = serde_json::from_str(
        &gnome
            .dispatch_capture(&with_gesture(adapter, &rotated_generation, 1))
            .expect("post-rotation gnome capture"),
    )
    .expect("post-rotation gnome reply");
    assert_eq!(rotated_reply["outcome"], "rejected", "{rotated_reply}");
    assert_eq!(rotated_reply["kind"], "unknown-field", "{rotated_reply}");
    assert_eq!(gnome.gesture_lane_debug(), gnome_lane_before);

    let (mut kde, adapter, generation) = bound_test_broker_with_host(Host::Kde);
    let seed: serde_json::Value = serde_json::from_str(
        &kde.dispatch_capture(&bound_capture_env(adapter, &generation, 1, "[]"))
            .expect("seed"),
    )
    .expect("seed reply");
    assert_ne!(seed["outcome"], "rejected", "{seed}");
    let kde_lane_before = kde.gesture_lane_debug();
    let kde_reply: serde_json::Value = serde_json::from_str(
        &kde.dispatch_capture(&with_gesture(adapter, &generation, 2))
            .expect("kde capture"),
    )
    .expect("kde reply");
    assert_ne!(kde_reply["outcome"], "rejected", "{kde_reply}");
    assert!(kde_reply["gestureAssoc"].is_object(), "{kde_reply}");
    assert_ne!(
        kde.gesture_lane_debug(),
        kde_lane_before,
        "the KDE host must consume the native gesture lane"
    );
}

#[test]
fn bound_capture_future_state_stamp_cannot_settle_while_valid_sibling_applies() {
    let (mut broker, adapter, generation) = bound_test_broker();
    // Seed win-a and win-b.
    let seed_env = bound_capture_env(adapter, &generation, 1, "[]");
    let _ = broker.dispatch_capture(&seed_env).expect("seed");
    // Queue toggle-fullscreen for win-a so core publishes a state desire.
    let q = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"cli-1\",\"clientCmd\":\"1\",\
          \"command\":{{\"op\":\"toggle-fullscreen\",\"win\":\"win-a\"}}}}"
    );
    let q_reply = broker
        .queue_command("cli-1", &q)
        .expect("queue toggle-fullscreen");
    assert!(
        q_reply.contains("\"queued\""),
        "expected queued reply, got {q_reply}"
    );
    let issue_env = bound_capture_env(adapter, &generation, 2, "[]");
    let issued: serde_json::Value =
        serde_json::from_str(&broker.dispatch_capture(&issue_env).expect("issue")).expect("JSON");
    let rev = issued["rev"].as_str().expect("rev string").to_owned();
    let has_win_a_fullscreen = |reply: &serde_json::Value| -> bool {
        reply["windows"].as_array().is_some_and(|wins| {
            wins.iter().any(|w| {
                w["win"] == "win-a"
                    && w["state"].as_array().is_some_and(|states| {
                        states
                            .iter()
                            .any(|s| s["property"] == "fullscreen" && s["value"] == true)
                    })
            })
        })
    };
    assert!(
        has_win_a_fullscreen(&issued),
        "expected pending fullscreen state desire for win-a, got {issued}"
    );

    // Send a future-stamped refused state attempt for win-a (which would
    // retire the desire if accepted) alongside a valid sibling frame
    // attempt for win-b.
    let future_ms = "9999999999999";
    let attempts = format!(
        "[{{\"kind\":\"state\",\"win\":\"win-a\",\"property\":\"fullscreen\",\"target\":true,\
          \"rev\":\"{rev}\",\"disposition\":{{\"kind\":\"called\",\"setter\":\"refused\"}},\"pre\":false,\"post\":false,\"attemptMs\":\"{future_ms}\"}},\
          {{\"kind\":\"frame\",\"win\":\"win-b\",\"target\":[0,0,200,200],\
          \"disposition\":{{\"kind\":\"called\",\"setter\":\"accepted\"}},\"readback\":[0,0,200,200],\"dpiBefore\":null,\"dpiAfter\":null,\
          \"attemptId\":\"1\",\"attemptMs\":\"0\",\"purpose\":{{\"kind\":\"layout\"}}}}]"
    );
    let env = bound_capture_env(adapter, &generation, 3, &attempts);
    let reply: serde_json::Value =
        serde_json::from_str(&broker.dispatch_capture(&env).expect("dispatch")).expect("JSON");
    assert!(
        reply.get("outcome").is_none() || reply["outcome"] != "rejected",
        "expected accepted capture, got {reply}"
    );
    // Because the future state attempt cannot settle, the fullscreen desire
    // for win-a must remain controlled (not held/refused).
    assert!(
        reply["windows"].as_array().is_some_and(|wins| {
            wins.iter().any(|w| {
                w["win"] == "win-a"
                    && w["state"].as_array().is_some_and(|states| {
                        states.iter().any(|s| {
                            s["property"] == "fullscreen"
                                && s["value"] == true
                                && s["auth"] == "controlled"
                        })
                    })
            })
        }),
        "future state stamp must not settle/refuse win-a fullscreen desire, got {reply}"
    );
}

#[test]
fn bound_capture_identifiable_future_frame_and_held_row_do_not_sink_valid_sibling() {
    let (mut broker, adapter, generation) = bound_test_broker();
    let seed_env = bound_capture_env(adapter, &generation, 1, "[]");
    let _ = broker.dispatch_capture(&seed_env).expect("seed");
    let q = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"cli-1\",\"clientCmd\":\"1\",\
          \"command\":{{\"op\":\"toggle-fullscreen\",\"win\":\"win-a\"}}}}"
    );
    let q_reply = broker
        .queue_command("cli-1", &q)
        .expect("queue toggle-fullscreen");
    assert!(
        q_reply.contains("\"queued\""),
        "expected queued reply, got {q_reply}"
    );
    let issue_env = bound_capture_env(adapter, &generation, 2, "[]");
    let issued: serde_json::Value =
        serde_json::from_str(&broker.dispatch_capture(&issue_env).expect("issue")).expect("JSON");
    let rev = issued["rev"].as_str().expect("rev string").to_owned();
    assert!(
        issued["windows"].as_array().is_some_and(|wins| {
            wins.iter().any(|w| {
                w["win"] == "win-a"
                    && w["state"].as_array().is_some_and(|states| {
                        states.iter().any(|s| {
                            s["property"] == "fullscreen"
                                && s["value"] == true
                                && s["auth"] == "controlled"
                        })
                    })
            })
        }),
        "expected pending controlled fullscreen desire for win-a, got {issued}"
    );

    // Combine an identifiable future-stamped frame row (win-a), an
    // identifiable codec-held frame row (win-c), a valid null-stamped
    // frame row (win-b), and a valid in-epoch refused state sibling
    // (win-a). The valid state sibling must settle the refusal and
    // retire win-a's inert fullscreen desire on this readable capture.
    let future_ms = "9999999999999";
    let attempts = format!(
        "[{{\"kind\":\"frame\",\"win\":\"win-a\",\"target\":[0,0,200,200],\
          \"disposition\":{{\"kind\":\"called\",\"setter\":\"accepted\"}},\"readback\":[0,0,200,200],\"dpiBefore\":null,\"dpiAfter\":null,\
          \"attemptId\":\"1\",\"attemptMs\":\"{future_ms}\",\"purpose\":{{\"kind\":\"layout\"}}}},\
          {{\"kind\":\"frame\",\"win\":\"win-c\",\"target\":[0,0,200,200],\
          \"disposition\":{{\"kind\":\"called\",\"setter\":\"accepted\"}},\"readback\":null,\"dpiBefore\":null,\"dpiAfter\":null,\
          \"attemptId\":\"2\",\"attemptMs\":\"{future_ms}\",\"purpose\":{{\"kind\":\"layout\"}},\"extra\":1}},\
          {{\"kind\":\"frame\",\"win\":\"win-b\",\"target\":[0,0,200,200],\
          \"disposition\":{{\"kind\":\"called\",\"setter\":\"accepted\"}},\"readback\":[0,0,200,200],\"dpiBefore\":null,\"dpiAfter\":null,\
          \"attemptId\":\"{future_ms}\",\"attemptMs\":null,\"purpose\":{{\"kind\":\"layout\"}}}},\
          {{\"kind\":\"state\",\"win\":\"win-a\",\"property\":\"fullscreen\",\"target\":true,\
          \"rev\":\"{rev}\",\"disposition\":{{\"kind\":\"called\",\"setter\":\"refused\"}},\"pre\":false,\"post\":false,\"attemptMs\":\"0\"}}]"
    );
    let env = bound_capture_env(adapter, &generation, 3, &attempts);
    let reply: serde_json::Value =
        serde_json::from_str(&broker.dispatch_capture(&env).expect("dispatch")).expect("JSON");
    assert!(
        reply.get("outcome").is_none() || reply["outcome"] != "rejected",
        "expected accepted capture (not whole-capture refusal), got {reply}"
    );
    assert!(
        reply.get("rev").and_then(|v| v.as_str()).is_some(),
        "expected normal bound reply with rev, got {reply}"
    );
    assert!(
        reply["windows"].as_array().is_some_and(|wins| {
            wins.iter().any(|w| {
                w["win"] == "win-a"
                    && w["state"]
                        .as_array()
                        .is_some_and(|states| !states.iter().any(|s| s["property"] == "fullscreen"))
            })
        }),
        "valid in-epoch state sibling must retire win-a's fullscreen desire, got {reply}"
    );
}

#[test]
fn bound_capture_unidentified_hard_invalid_row_keeps_whole_capture_refusal_precedence() {
    let (mut broker, adapter, generation) = bound_test_broker();
    let future_ms = "9999999999999";
    let attempts = format!(
        "[{{\"kind\":\"frame\",\"win\":\"win-a\",\"target\":[0,0,200,200],\
          \"disposition\":{{\"kind\":\"called\",\"setter\":\"accepted\"}},\"readback\":[0,0,200,200],\"dpiBefore\":null,\"dpiAfter\":null,\
          \"attemptId\":\"1\",\"attemptMs\":\"{future_ms}\",\"purpose\":{{\"kind\":\"layout\"}}}},\
          {{\"kind\":\"frame\",\"target\":[0,0,200,200],\
          \"disposition\":{{\"kind\":\"called\",\"setter\":\"accepted\"}},\"readback\":null,\"dpiBefore\":null,\"dpiAfter\":null,\
          \"attemptId\":\"2\",\"attemptMs\":\"0\",\"purpose\":{{\"kind\":\"layout\"}}}}]"
    );
    let env = bound_capture_env(adapter, &generation, 1, &attempts);
    let reply: serde_json::Value =
        serde_json::from_str(&broker.dispatch_capture(&env).expect("dispatch")).expect("JSON");
    assert_eq!(reply["outcome"], "rejected");
    assert_ne!(
        reply["message"], "attempt-clock-invalid",
        "codec shape/identity refusal must take precedence over clock gate"
    );
}

#[test]
fn late_oversize_rolls_back_and_reparks_batch_in_order() {
    let mut broker = WorldBroker::new();
    let adapter = "kwin-actuator-1";
    let hs = format!(
        "{{\"type\":\"handshake\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"hs-1\",\
          \"applicationIdentity\":{{\"appId\":null,\"executable\":\"/usr/bin/kwin\",\
          \"processId\":\"pid-own-1\"}},\
          \"capabilities\":{{\"hostOwned\":false,\"equalCount\":false,\"sharedNativeRoster\":false,\"birthClear\":false,\
          \"nativeSelectorScope\":\"per-output\",\"windowSuppression\":false,\
          \"maximize\":true,\"fullscreen\":true,\"nativeSticky\":true,\"above\":false,\
          \"warp\":false,\"tiledFloatTransfer\":false,\"unavailableFacts\":[],\"detachedFullscreenView\":false,\"nonOverlayPager\":false,\"nativeDynamicRoster\":false,\"stateNeutralSuppression\":false,\"levelTriggeredVisibility\":false,\"clearFocus\":false,\"attachedModalDialogs\":false}}}}"
    );
    broker.discover_connection(&hs).expect("handshake");
    let generation = broker.generation().to_owned();
    let settings = format!(
        "{{\"type\":\"settings\",\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
          \"req\":\"set-1\",\"rev\":\"1\",\
          \"values\":{{\"mode\":\"per-output-local\",\"gap\":8,\"outer\":8,\"bornMaximized\":\"tile-on-launch\"}}}}"
    );
    broker.discover_connection(&settings).expect("settings");

    let win_a = "{\"win\":\"win-a\",\"out\":\"DP-1\",\"rect\":[0,0,200,200],\
        \"minimized\":false,\"maximized\":false,\"fullscreen\":false,\"sticky\":false,\
        \"hints\":{\"minW\":null,\"minH\":null,\"maxW\":null,\"maxH\":null},\
        \"hostHidden\":false,\"privileged\":false,\"managed\":true,\"acceptsInput\":true,\
        \"activationInhibited\":false,\"toolWindow\":false,\"owned\":false,\"transient\":false,\
        \"modal\":false,\"resizable\":true,\"above\":false,\"below\":false,\"owner\":null,\
        \"parent\":null,\"role\":null,\"appId\":null,\"executable\":null,\
        \"processId\":\"pid-foreign-1\",\"class\":\"Synthetic\",\"title\":null,\
        \"type\":\"normal\",\"activationPolicy\":\"regular\",\"layer\":0,\"shellSurface\":false,\
        \"fullscreenOwner\":null,\"fullscreenExitable\":null,\"suppressionAvailable\":null,\
        \"visibility\":{\"visible\":true,\"suppressionOwned\":null},\"detachedSurface\":null,\"homeSeed\":null}";
    let inner = format!(
        "{{\"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
        \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
        \"identity\":{{\"manufacturer\":null,\"model\":null,\"serial\":null,\"connector\":null}}}}],\
        \"windows\":[{win_a}],\"closed\":[],\"native\":[],\"focused\":\"win-a\",\"foregroundKnown\":true,\
        \"complete\":true,\"gesture\":false,\"cursor\":null,\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\
        \"actionCached\":null,\"actionOutputs\":[\"DP-1\"],\
        \"presentation\":{{\"foreground\":\"\",\"minimized\":false,\"maximized\":false,\
        \"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\"frame\":null,\
        \"chordHeld\":false,\"moveWindow\":\"\",\"pagerOrder\":[\"win-a\"],\
        \"pagerFrames\":[{{\"win\":\"win-a\",\"live\":[0,0,200,200]}}],\
        \"witness\":null,\"foregroundOut\":null}},\
        \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\"rendererInput\":null,\
        \"gestureIngress\":null,\"nativeGesture\":null,\"cursorWindow\":null,\"nativeInvalidWitness\":null}}"
    );
    let cap1 = format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
        \"source\":\"src-1\",\"sourceSeq\":\"1\",\"nativeInvalid\":\"1\",\"report\":{inner}}}"
    );
    let cap1_reply = broker.dispatch_capture(&cap1).expect("initial capture");
    assert!(
        cap1_reply.contains("\"rev\":\"1\""),
        "cap1 accepted: {cap1_reply}"
    );

    let cmd1 = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"1\",\
        \"command\":{{\"op\":\"focus\",\"win\":\"win-a\"}}}}"
    );
    let cmd2 = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"2\",\
        \"command\":{{\"op\":\"focus\",\"win\":\"win-a\"}}}}"
    );
    broker.queue_command(":1.42", &cmd1).expect("queued 1");
    broker.queue_command(":1.42", &cmd2).expect("queued 2");
    broker.set_max_reply_bytes_for_test(64);

    let cap2 = format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
        \"source\":\"src-2\",\"sourceSeq\":\"2\",\"nativeInvalid\":\"2\",\"report\":{inner}}}"
    );
    let err = broker.dispatch_capture(&cap2).expect_err("oversized");
    assert!(matches!(err, BrokerError::Oversized));
    assert!(
        broker.settled.is_empty(),
        "late oversize must not settle before final prepare passes"
    );
    assert_eq!(broker.pending.len(), 2);
    assert_eq!(broker.pending[0].client_cmd, "1");
    assert_eq!(broker.pending[1].client_cmd, "2");

    // Retry with normal reply budget and a fresh capture source drains the
    // reparked batch in FIFO order.
    broker.set_max_reply_bytes_for_test(WORLD_MAX_REPLY_BYTES);
    let cap3 = format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
        \"source\":\"src-3\",\"sourceSeq\":\"3\",\"nativeInvalid\":\"3\",\"report\":{inner}}}"
    );
    let cap3_retry = broker.dispatch_capture(&cap3).expect("retry succeeds");
    assert!(
        cap3_retry.contains("\"rev\":\"2\""),
        "cap3 retry: {cap3_retry}"
    );
    assert!(broker.pending.is_empty());
    let take1: serde_json::Value = serde_json::from_str(
        &broker
            .take_result(
                ":1.42",
                &format!(
                    "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"1\"}}"
                ),
            )
            .expect("take 1"),
    )
    .expect("JSON");
    let take2: serde_json::Value = serde_json::from_str(
        &broker
            .take_result(
                ":1.42",
                &format!(
                    "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"2\"}}"
                ),
            )
            .expect("take 2"),
    )
    .expect("JSON");
    assert_eq!(take1["globalCmd"], "1");
    assert_eq!(take2["globalCmd"], "2");
}

#[test]
fn defensive_duplicate_reparks_without_installing_broker_state() {
    let mut broker = WorldBroker::new();
    let adapter = "kwin-actuator-1";
    let hs = format!(
        "{{\"type\":\"handshake\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"hs-1\",\
          \"applicationIdentity\":{{\"appId\":null,\"executable\":\"/usr/bin/kwin\",\
          \"processId\":\"pid-own-1\"}},\
          \"capabilities\":{{\"hostOwned\":false,\"equalCount\":false,\"sharedNativeRoster\":false,\"birthClear\":false,\
          \"nativeSelectorScope\":\"per-output\",\"windowSuppression\":false,\
          \"maximize\":true,\"fullscreen\":true,\"nativeSticky\":true,\"above\":false,\
          \"warp\":false,\"tiledFloatTransfer\":false,\"unavailableFacts\":[],\"detachedFullscreenView\":false,\"nonOverlayPager\":false,\"nativeDynamicRoster\":false,\"stateNeutralSuppression\":false,\"levelTriggeredVisibility\":false,\"clearFocus\":false,\"attachedModalDialogs\":false}}}}"
    );
    broker.discover_connection(&hs).expect("handshake");
    let generation = broker.generation().to_owned();
    let settings = format!(
        "{{\"type\":\"settings\",\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
          \"req\":\"set-1\",\"rev\":\"1\",\
          \"values\":{{\"mode\":\"per-output-local\",\"gap\":8,\"outer\":8,\"bornMaximized\":\"tile-on-launch\"}}}}"
    );
    broker.discover_connection(&settings).expect("settings");

    let win_a = "{\"win\":\"win-a\",\"out\":\"DP-1\",\"rect\":[0,0,200,200],\
        \"minimized\":false,\"maximized\":false,\"fullscreen\":false,\"sticky\":false,\
        \"hints\":{\"minW\":null,\"minH\":null,\"maxW\":null,\"maxH\":null},\
        \"hostHidden\":false,\"privileged\":false,\"managed\":true,\"acceptsInput\":true,\
        \"activationInhibited\":false,\"toolWindow\":false,\"owned\":false,\"transient\":false,\
        \"modal\":false,\"resizable\":true,\"above\":false,\"below\":false,\"owner\":null,\
        \"parent\":null,\"role\":null,\"appId\":null,\"executable\":null,\
        \"processId\":\"pid-foreign-1\",\"class\":\"Synthetic\",\"title\":null,\
        \"type\":\"normal\",\"activationPolicy\":\"regular\",\"layer\":0,\"shellSurface\":false,\
        \"fullscreenOwner\":null,\"fullscreenExitable\":null,\"suppressionAvailable\":null,\
        \"visibility\":{\"visible\":true,\"suppressionOwned\":null},\"detachedSurface\":null,\"homeSeed\":null}";
    let inner = format!(
        "{{\"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
        \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
        \"identity\":{{\"manufacturer\":null,\"model\":null,\"serial\":null,\"connector\":null}}}}],\
        \"windows\":[{win_a}],\"closed\":[],\"native\":[],\"focused\":\"win-a\",\"foregroundKnown\":true,\
        \"complete\":true,\"gesture\":false,\"cursor\":null,\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\
        \"actionCached\":null,\"actionOutputs\":[\"DP-1\"],\
        \"presentation\":{{\"foreground\":\"\",\"minimized\":false,\"maximized\":false,\
        \"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\"frame\":null,\
        \"chordHeld\":false,\"moveWindow\":\"\",\"pagerOrder\":[\"win-a\"],\
        \"pagerFrames\":[{{\"win\":\"win-a\",\"live\":[0,0,200,200]}}],\
        \"witness\":null,\"foregroundOut\":null}},\
        \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\"rendererInput\":null,\
        \"gestureIngress\":null,\"nativeGesture\":null,\"cursorWindow\":null,\
        \"nativeInvalidWitness\":{{\"instance\":\"inst-1\",\"counter\":\"5\"}}}}"
    );
    let cap1 = format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
        \"source\":\"src-1\",\"sourceSeq\":\"1\",\"nativeInvalid\":\"1\",\"report\":{inner}}}"
    );
    broker.dispatch_capture(&cap1).expect("initial capture");

    let presentation_before = broker.presentation.clone();
    let covered_before = broker.presentation_covered.clone();
    let watermarks_before = broker.watermarks.clone();
    let responses_before = broker.responses.clone();
    let gesture_lane_before = broker.gesture_lane.clone();

    let cmd = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"1\",\
        \"command\":{{\"op\":\"focus\",\"win\":\"win-a\"}}}}"
    );
    broker.queue_command(":1.42", &cmd).expect("queued");
    let drained = std::mem::take(&mut broker.pending);

    let mut staged_map = broker.gesture_lane.clone();
    let mut fake_raw = serde_json::Map::new();
    fake_raw.insert(
        "nativeGesture".to_owned(),
        serde_json::json!({
            "v": 1, "instance": "g-dup", "serial": "9", "revision": "1",
            "phase": "started", "win": "win-a", "kind": "move",
            "startRect": [0, 0, 200, 200], "startCursor": [10, 10],
            "cursor": [150, 50], "modalMove": 1, "changed": 1,
            "superseded": 0, "available": 1
        }),
    );
    let assoc = staged_map
        .normalize_gesture_lane(&mut fake_raw)
        .expect("staged gesture");
    assert!(assoc.is_some());
    assert_ne!(
        format!("{staged_map:?}"),
        format!("{gesture_lane_before:?}")
    );

    let mut cached_value: serde_json::Value =
        serde_json::from_str(&broker.responses.get("src-1").expect("cached").reply)
            .expect("cached reply json");
    if let Some(obj) = cached_value.as_object_mut() {
        for key in [
            "source",
            "nativeInvalid",
            "clock",
            "gestureAssoc",
            "gestureSettledAssoc",
        ] {
            obj.remove(key);
        }
    }
    let cached_unbound = serde_json::to_string(&cached_value).expect("serialize unbound");
    let mut cached_reply = tiler_protocol::world_protocol::decode_reply_v4(&cached_unbound)
        .expect("decode cached")
        .reply;
    cached_reply.state_revision = 999;

    let parsed = ParsedCapture {
        adapter: adapter.to_owned(),
        generation: generation.clone(),
        source: "src-dup".to_owned(),
        source_seq: 2,
        native_invalid: 99,
        inner: serde_json::Map::new(),
        inline_commands: None,
    };
    let reply = broker
        .finish_capture_outcome(
            &parsed,
            "{\"synthetic\":true}",
            77,
            Some(CoverWitness {
                instance: "inst-new".to_owned(),
                counter: "99".to_owned(),
            }),
            staged_map,
            assoc,
            drained,
            WorldOutcome::Duplicate(cached_reply),
            Vec::new(),
        )
        .expect("duplicate finishes");
    assert!(reply.contains("\"rev\":\"999\""));
    let reply_json: serde_json::Value = serde_json::from_str(&reply).expect("reply json");
    assert!(
        reply_json["gestureAssoc"].is_null(),
        "defensive duplicate must not attach unaccepted ingress gestureAssoc"
    );
    assert_eq!(broker.pending.len(), 1, "drained batch reparked");
    assert_eq!(
        format!("{:?}", broker.gesture_lane),
        format!("{gesture_lane_before:?}")
    );
    assert_eq!(broker.presentation, presentation_before);
    assert_eq!(broker.presentation_covered, covered_before);
    assert_eq!(broker.watermarks, watermarks_before);
    assert_eq!(broker.responses, responses_before);
}

#[test]
fn unit_p_bound_and_projection_error_classification_vs_oversize() {
    let mut broker = WorldBroker::new();
    let adapter = "kwin-actuator-1";
    let hs = format!(
        "{{\"type\":\"handshake\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"hs-1\",\
          \"applicationIdentity\":{{\"appId\":null,\"executable\":\"/usr/bin/kwin\",\
          \"processId\":\"pid-own-1\"}},\
          \"capabilities\":{{\"hostOwned\":false,\"equalCount\":false,\"sharedNativeRoster\":false,\"birthClear\":false,\
          \"nativeSelectorScope\":\"per-output\",\"windowSuppression\":false,\
          \"maximize\":true,\"fullscreen\":true,\"nativeSticky\":true,\"above\":false,\
          \"warp\":false,\"tiledFloatTransfer\":false,\"unavailableFacts\":[],\"detachedFullscreenView\":false,\"nonOverlayPager\":false,\"nativeDynamicRoster\":false,\"stateNeutralSuppression\":false,\"levelTriggeredVisibility\":false,\"clearFocus\":false,\"attachedModalDialogs\":false}}}}"
    );
    broker.discover_connection(&hs).expect("handshake");
    let generation = broker.generation().to_owned();
    let settings = format!(
        "{{\"type\":\"settings\",\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
          \"req\":\"set-1\",\"rev\":\"1\",\
          \"values\":{{\"mode\":\"per-output-local\",\"gap\":8,\"outer\":8,\"bornMaximized\":\"tile-on-launch\"}}}}"
    );
    broker.discover_connection(&settings).expect("settings");

    let win_a = "{\"win\":\"win-a\",\"out\":\"DP-1\",\"rect\":[0,0,200,200],\
        \"minimized\":false,\"maximized\":false,\"fullscreen\":false,\"sticky\":false,\
        \"hints\":{\"minW\":null,\"minH\":null,\"maxW\":null,\"maxH\":null},\
        \"hostHidden\":false,\"privileged\":false,\"managed\":true,\"acceptsInput\":true,\
        \"activationInhibited\":false,\"toolWindow\":false,\"owned\":false,\"transient\":false,\
        \"modal\":false,\"resizable\":true,\"above\":false,\"below\":false,\"owner\":null,\
        \"parent\":null,\"role\":null,\"appId\":null,\"executable\":null,\
        \"processId\":\"pid-foreign-1\",\"class\":\"Synthetic\",\"title\":null,\
        \"type\":\"normal\",\"activationPolicy\":\"regular\",\"layer\":0,\"shellSurface\":false,\
        \"fullscreenOwner\":null,\"fullscreenExitable\":null,\"suppressionAvailable\":null,\
        \"visibility\":{\"visible\":true,\"suppressionOwned\":null},\"detachedSurface\":null,\"homeSeed\":null}";
    let inner = format!(
        "{{\"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
        \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
        \"identity\":{{\"manufacturer\":null,\"model\":null,\"serial\":null,\"connector\":null}}}}],\
        \"windows\":[{win_a}],\"closed\":[],\"native\":[],\"focused\":\"win-a\",\"foregroundKnown\":true,\
        \"complete\":true,\"gesture\":false,\"cursor\":null,\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\
        \"actionCached\":null,\"actionOutputs\":[\"DP-1\"],\
        \"presentation\":{{\"foreground\":\"\",\"minimized\":false,\"maximized\":false,\
        \"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\"frame\":null,\
        \"chordHeld\":false,\"moveWindow\":\"\",\"pagerOrder\":[\"win-a\"],\
        \"pagerFrames\":[{{\"win\":\"win-a\",\"live\":[0,0,200,200]}}],\
        \"witness\":null,\"foregroundOut\":null}},\
        \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\"rendererInput\":null,\
        \"gestureIngress\":null,\"nativeGesture\":null,\"cursorWindow\":null,\"nativeInvalidWitness\":null}}"
    );
    let cap1 = format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
        \"source\":\"src-1\",\"sourceSeq\":\"1\",\"nativeInvalid\":\"1\",\"report\":{inner}}}"
    );
    let reply_json = broker.dispatch_capture(&cap1).expect("initial capture");
    let mut reply_val: serde_json::Value = serde_json::from_str(&reply_json).expect("reply json");
    assert_eq!(reply_val["ready"], true, "cap1 must be ready: {reply_json}");
    if let Some(obj) = reply_val.as_object_mut() {
        for key in [
            "source",
            "nativeInvalid",
            "clock",
            "gestureAssoc",
            "gestureSettledAssoc",
        ] {
            obj.remove(key);
        }
    }
    let valid_reply = tiler_protocol::world_protocol::decode_reply_v4(
        &serde_json::to_string(&reply_val).expect("serialize unbound"),
    )
    .expect("decode reply")
    .reply;
    let parsed = ParsedCapture {
        adapter: adapter.to_owned(),
        generation: generation.clone(),
        source: "src-2".to_owned(),
        source_seq: 2,
        native_invalid: 2,
        inner: serde_json::Map::new(),
        inline_commands: None,
    };

    // 1. Standalone bound writer: small invalid warp -> InvalidReply("unknown-value"), never Oversized.
    let mut bad_rect = valid_reply.clone();
    bad_rect.warp_request = Some(tiler_core::world_report::WarpRequest {
        id: "warp-overbound".to_owned(),
        target: tiler_core::directional::WindowId("win-a".to_owned()),
        revision: bad_rect.state_revision,
        output: tiler_core::directional::OutputId("out-a".to_owned()),
        workspace: tiler_core::directional::WorkspaceId("ws-a".to_owned()),
        point: (32769, 0),
        pointer_baseline: Some(1),
    });
    let bind = BrokerReplyBind {
        source: &parsed.source,
        native_invalid: parsed.native_invalid,
        clock: 2,
        gesture_assoc: None,
        gesture_settled_assoc: None,
        inline_results: None,
    };
    let err = map_protocol_reply_error(
        tiler_protocol::world_reply_write::write_bound_reply_v4(&bad_rect, None, &bind)
            .expect_err("bad warp must fail"),
    );
    assert_eq!(err, BrokerError::InvalidReply("unknown-value"));

    // 2. Standalone bound writer: fixed semantic structural token -> InvalidReply("duplicate-scope").
    let mut bad_semantic = valid_reply.clone();
    if let Some(first_scope) = bad_semantic.scopes.first().cloned() {
        bad_semantic.scopes.push(first_scope);
    }
    let err = map_protocol_reply_error(
        tiler_protocol::world_reply_write::write_bound_reply_v4(&bad_semantic, None, &bind)
            .expect_err("duplicate-scope must fail"),
    );
    assert_eq!(err, BrokerError::InvalidReply("duplicate-scope"));

    // 3. Projection writer error translation -> InvalidReply, never Oversized.
    let mut bad_proj = valid_reply.clone();
    bad_proj.presentation.foreground = "bad id with spaces".to_owned();
    let proj_err = tiler_protocol::world_reply_write::write_projection_reply_v4(&bad_proj, None)
        .expect_err("projection must fail");
    assert_eq!(
        map_protocol_reply_error(proj_err),
        BrokerError::InvalidReply("unknown-value")
    );

    // 4. Broker prevalidated prepare: envelope-only bind.source check -> InvalidReply, bound overrun -> Oversized.
    let bad_bind_parsed = ParsedCapture {
        adapter: parsed.adapter.clone(),
        generation: parsed.generation.clone(),
        source: "bad source".to_owned(),
        source_seq: parsed.source_seq,
        native_invalid: parsed.native_invalid,
        inner: serde_json::Map::new(),
        inline_commands: None,
    };
    let mut map = broker.gesture_lane.clone();
    let err = prepare_capture_reply_checked(
        &valid_reply,
        None,
        true,
        WORLD_MAX_REPLY_BYTES,
        &bad_bind_parsed,
        2,
        &mut map,
        None,
    )
    .err()
    .expect("bad bind source must fail as InvalidReply");
    assert_eq!(err, BrokerError::InvalidReply("unknown-value"));

    let mut map = broker.gesture_lane.clone();
    let err =
        prepare_capture_reply_checked(&valid_reply, None, true, 64, &parsed, 2, &mut map, None)
            .err()
            .expect("bound overrun must fail as Oversized");
    assert_eq!(err, BrokerError::Oversized);

    // 5. Explicit Send to ws-2 then select-trailing over real broker produces distinct ws-3 without duplicate-workspace.
    let send_ws2_cmd = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"1\",\
        \"command\":{{\"op\":\"send\",\"win\":\"win-a\",\"out\":\"DP-1\",\"ws\":\"ws-2\",\"follow\":false}}}}"
    );
    broker
        .queue_command(":1.55", &send_ws2_cmd)
        .expect("queue send ws-2");
    let cap2 = format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
        \"source\":\"src-2\",\"sourceSeq\":\"2\",\"nativeInvalid\":\"2\",\"report\":{inner}}}"
    );
    let cap2_reply = broker.dispatch_capture(&cap2).expect("cap2 succeeds");
    let cap2_json: serde_json::Value = serde_json::from_str(&cap2_reply).expect("json");
    let ws_ids: Vec<&str> = cap2_json["workspaces"]
        .as_array()
        .expect("workspaces")
        .iter()
        .map(|w| w["id"].as_str().expect("id"))
        .collect();
    assert_eq!(ws_ids, vec!["ws-1", "ws-2"]);

    let select_cmd = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"2\",\
        \"command\":{{\"op\":\"select-trailing\",\"out\":\"DP-1\"}}}}"
    );
    broker
        .queue_command(":1.55", &select_cmd)
        .expect("queue select");
    let cap3 = format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
        \"source\":\"src-3\",\"sourceSeq\":\"3\",\"nativeInvalid\":\"3\",\"report\":{inner}}}"
    );
    let cap3_reply = broker.dispatch_capture(&cap3).expect("cap3 succeeds");
    let cap3_json: serde_json::Value = serde_json::from_str(&cap3_reply).expect("json");
    let ws_ids3: Vec<&str> = cap3_json["workspaces"]
        .as_array()
        .expect("workspaces")
        .iter()
        .map(|w| w["id"].as_str().expect("id"))
        .collect();
    assert_eq!(ws_ids3, vec!["ws-1", "ws-2", "ws-3"]);
}

#[test]
fn inline_entry_proof_gates_only_its_entry_and_bad_proof_refuses_batch() {
    let (mut broker, adapter, generation) = bound_test_broker();
    broker
        .dispatch_capture(&bound_capture_env(adapter, &generation, 1, "[]"))
        .expect("seed capture");
    assert!(broker.engine.is_ready(), "seed must reach readiness");

    // A future-revision proof refuses only its own inline entry
    // positionally; the proofless sibling still executes.
    let env = with_inline_commands(
        bound_capture_env(adapter, &generation, 2, "[]"),
        r#"[{"op":"focus","win":"win-b","rendererInput":{"rev":"999999999","target":{"kind":"window","out":"DP-1","ws":"ws-a","win":"win-a"}}},{"op":"focus","win":"win-a"}]"#,
    );
    let reply: serde_json::Value = serde_json::from_str(
        &broker
            .dispatch_capture(&env)
            .expect("proofed inline capture"),
    )
    .expect("inline reply JSON");
    assert_ne!(reply["outcome"], "rejected", "{reply}");
    let results = reply["inlineResults"]
        .as_array()
        .expect("nonempty inline array yields positional results");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["outcome"], "failed");
    assert_eq!(results[0]["kind"], "stale-render-target");
    assert_eq!(results[1]["outcome"], "ready");

    // Null and extra-keyed proofs are ingress-shape refusals: the whole
    // batch refuses in band and no sequence is consumed. The refused
    // source is not remembered, so the second refusal reuses it.
    let next_seq = broker.next_command_seq;
    for bad_proof in [
        "null",
        "{\"rev\":\"1\",\"target\":{\"kind\":\"workspace\",\"out\":\"DP-1\",\"ws\":\"ws-a\"},\"bogus\":1}",
    ] {
        let env = with_inline_commands(
            bound_capture_env(adapter, &generation, 3, "[]"),
            &format!("[{{\"op\":\"focus\",\"win\":\"win-a\",\"rendererInput\":{bad_proof}}}]"),
        );
        let reply: serde_json::Value =
            serde_json::from_str(&broker.dispatch_capture(&env).expect("in-band refusal"))
                .expect("refusal JSON");
        assert_eq!(reply["outcome"], "rejected", "{bad_proof}");
        assert_eq!(reply["kind"], "snapshot-invalid", "{bad_proof}");
        assert_eq!(reply["message"], "command-invalid", "{bad_proof}");
        assert_eq!(broker.next_command_seq, next_seq, "{bad_proof}");
    }
}

#[test]
fn proofed_command_reparks_on_failed_capture_then_drains_with_inline_proof() {
    let (mut broker, adapter, generation) = bound_test_broker();
    let seed_reply: serde_json::Value = serde_json::from_str(
        &broker
            .dispatch_capture(&bound_capture_env(adapter, &generation, 1, "[]"))
            .expect("seed capture"),
    )
    .expect("seed reply JSON");
    assert!(broker.engine.is_ready(), "seed must reach readiness");
    let ws_id = seed_reply["workspaces"][0]["id"]
        .as_str()
        .expect("seed workspace id")
        .to_owned();
    let seed_rev = seed_reply["rev"].as_str().expect("seed rev").to_owned();

    // Park one queued command whose proof is stale by revision alone:
    // rev 999999999 is newer than any published revision, so the entry
    // must refuse as stale-render-target whenever it finally drains,
    // while its (otherwise valid) window row would pass.
    let sender = ":1.42";
    let queued_req = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"1\",\
          \"command\":{{\"op\":\"focus\",\"win\":\"win-b\"}},\
          \"rendererInput\":{{\"rev\":\"999999999\",\"target\":{{\"kind\":\"window\",\"out\":\"DP-1\",\"ws\":\"{ws_id}\",\"win\":\"win-a\"}}}}}}"
    );
    let queued: serde_json::Value = serde_json::from_str(
        &broker
            .queue_command(sender, &queued_req)
            .expect("queue proofed"),
    )
    .expect("queue reply JSON");
    assert_eq!(queued["outcome"], "queued", "{queued}");
    assert_eq!(broker.pending.len(), 1);

    // Fail the next capture only after the queue has been drained, via
    // the injected invalid reply: the prepare-callback validation refuses
    // the candidate, so the drained batch can only survive by being
    // reparked on the error path, proof carried.
    broker.set_reply_fault_for_test(|reply| {
        reply.warp_request = Some(tiler_core::world_report::WarpRequest {
            id: "warp-overbound".to_owned(),
            target: tiler_core::directional::WindowId("win-a".to_owned()),
            revision: reply.state_revision,
            output: tiler_core::directional::OutputId("out-a".to_owned()),
            workspace: tiler_core::directional::WorkspaceId("ws-a".to_owned()),
            point: (32769, 0),
            pointer_baseline: Some(1),
        });
    });
    let err = broker
        .dispatch_capture(&bound_capture_env(adapter, &generation, 2, "[]"))
        .expect_err("injected invalid reply must fail the drain capture");
    assert_eq!(err, BrokerError::InvalidReply("unknown-value"));
    assert_eq!(broker.pending.len(), 1, "drained entry reparks on failure");
    let proof = broker.pending[0]
        .renderer_input
        .clone()
        .expect("proof retained on reparked entry");
    assert_eq!(
        proof,
        tiler_core::world_report::RendererInput {
            rev: 999_999_999,
            target: tiler_core::world_report::RenderTarget::Window {
                out: tiler_core::directional::OutputId("DP-1".to_owned()),
                ws: tiler_core::directional::WorkspaceId(ws_id.clone()),
                win: tiler_core::directional::WindowId("win-a".to_owned()),
            },
        },
        "exact queued proof retained after repark"
    );

    // A fresh capture carrying one inline command drains the reparked
    // queued entry together with the inline entry in a single batch.
    // The inline proof is a second, distinct stale proof - current
    // published revision but an unknown workspace row - on an otherwise
    // valid focus command. Dropping either entry's proof lets that
    // entry execute ready instead of refusing below, so both stale
    // refusals must survive the mixed drain. (Swapping the two stale
    // proofs is not outcome-observable: core maps every invalid proof
    // to the single stale-render-target kind and neither settlement
    // echoes the proof, so exact per-entry identity for the queued
    // entry is asserted above at the repark, the only retained-seam.)
    let env = with_inline_commands(
        bound_capture_env(adapter, &generation, 3, "[]"),
        &format!(
            "[{{\"op\":\"focus\",\"win\":\"win-a\",\"rendererInput\":{{\"rev\":\"{seed_rev}\",\"target\":{{\"kind\":\"workspace\",\"out\":\"DP-1\",\"ws\":\"ws-missing\"}}}}}}]"
        ),
    );
    let reply: serde_json::Value =
        serde_json::from_str(&broker.dispatch_capture(&env).expect("final drain capture"))
            .expect("final reply JSON");
    assert_ne!(reply["outcome"], "rejected", "{reply}");
    let inline_results = reply["inlineResults"]
        .as_array()
        .expect("inline result positional");
    assert_eq!(inline_results.len(), 1);
    assert_eq!(inline_results[0]["outcome"], "failed", "{reply}");
    assert_eq!(inline_results[0]["kind"], "stale-render-target", "{reply}");
    assert!(
        broker.pending.is_empty(),
        "final capture drains reparked queue"
    );

    let take_req =
        format!("{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"1\"}}");
    let taken: serde_json::Value =
        serde_json::from_str(&broker.take_result(sender, &take_req).expect("take queued"))
            .expect("take JSON");
    assert_eq!(taken["outcome"], "failed", "{taken}");
    assert_eq!(taken["kind"], "stale-render-target", "{taken}");
}

// --- Tray select-workspace proof regressions (GlobalUnique) ---
//
// Production route only: `QueueWorldCommand` (sibling `rendererInput`
// proof) -> fresh capture drain -> `TakeCommandResult`. Seeded state
// comes from accepted captures, never direct engine state.

fn tray_window_json(win: &str, out: &str, x: i32) -> String {
    format!(
        "{{\"win\":\"{win}\",\"out\":\"{out}\",\"rect\":[{x},0,200,200],\
        \"fullscreen\":false,\"maximized\":false,\"sticky\":false,\"minimized\":false,\
        \"hints\":{{\"minW\":null,\"minH\":null,\"maxW\":null,\"maxH\":null}},\
        \"hostHidden\":false,\"privileged\":false,\"managed\":true,\"acceptsInput\":true,\
        \"activationInhibited\":false,\"toolWindow\":false,\"owned\":false,\"transient\":false,\
        \"modal\":false,\"resizable\":true,\"above\":false,\"below\":false,\"owner\":null,\
        \"parent\":null,\"role\":null,\"appId\":null,\"executable\":null,\
        \"processId\":\"pid-foreign-1\",\"class\":\"Synthetic\",\"title\":null,\
        \"type\":\"normal\",\"activationPolicy\":\"regular\",\"layer\":0,\"shellSurface\":false,\
        \"fullscreenOwner\":null,\"fullscreenExitable\":null,\"suppressionAvailable\":null,\
        \"visibility\":{{\"visible\":true,\"suppressionOwned\":null}},\"detachedSurface\":null,\"homeSeed\":null}}"
    )
}

fn tray_two_output_env(adapter: &str, generation: &str, source_seq: u64) -> String {
    let win_a = tray_window_json("win-a", "DP-1", 0);
    let win_b = tray_window_json("win-b", "DP-1", 200);
    let win_c = tray_window_json("win-c", "DP-2", 1920);
    let inner = format!(
        "{{\"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
        \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
        \"identity\":{{\"manufacturer\":null,\"model\":null,\"serial\":null,\"connector\":null}}}},\
        {{\"out\":\"DP-2\",\"full\":[1920,0,1920,1080],\
        \"work\":[1920,0,1920,1040],\"complete\":true,\"scale\":1,\
        \"identity\":{{\"manufacturer\":null,\"model\":null,\"serial\":null,\"connector\":null}}}}],\
        \"windows\":[{win_a},{win_b},{win_c}],\"closed\":[],\"native\":[],\"focused\":\"win-a\",\"foregroundKnown\":true,\
        \"complete\":true,\"gesture\":false,\"cursor\":null,\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\
        \"actionCached\":null,\"actionOutputs\":[\"DP-1\",\"DP-2\"],\
        \"presentation\":{{\"foreground\":\"\",\"minimized\":false,\"maximized\":false,\
        \"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\"frame\":null,\
        \"chordHeld\":false,\"moveWindow\":\"\",\"pagerOrder\":[\"win-a\",\"win-b\",\"win-c\"],\
        \"pagerFrames\":[{{\"win\":\"win-a\",\"live\":[0,0,200,200]}},{{\"win\":\"win-b\",\"live\":[200,0,200,200]}},{{\"win\":\"win-c\",\"live\":[1920,0,200,200]}}],\
        \"witness\":null,\"foregroundOut\":null}},\
        \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\
        \"focusChanges\":null,\"rendererInput\":null,\
        \"gestureIngress\":null,\"nativeGesture\":null,\"cursorWindow\":null,\"nativeInvalidWitness\":null}}"
    );
    format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
        \"source\":\"src-{source_seq}-t\",\"sourceSeq\":\"{source_seq}\",\"nativeInvalid\":\"{source_seq}\",\
        \"report\":{inner}}}"
    )
}

fn tray_global_broker() -> (WorldBroker, &'static str, String) {
    let mut broker = WorldBroker::with_host(Host::Kde);
    let adapter = "kwin-stamp-gate-1";
    let hs = format!(
        "{{\"type\":\"handshake\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"hs-1\",\
          \"applicationIdentity\":{{\"appId\":null,\"executable\":\"/usr/bin/kwin\",\
          \"processId\":\"pid-own-1\"}},\
          \"capabilities\":{{\"hostOwned\":false,\"equalCount\":false,\"sharedNativeRoster\":false,\"birthClear\":false,\
          \"nativeSelectorScope\":\"per-output\",\"windowSuppression\":false,\
          \"maximize\":true,\"fullscreen\":true,\"nativeSticky\":true,\"above\":false,\
          \"warp\":false,\"tiledFloatTransfer\":false,\"unavailableFacts\":[],\"detachedFullscreenView\":false,\"nonOverlayPager\":true,\"nativeDynamicRoster\":false,\"stateNeutralSuppression\":false,\"levelTriggeredVisibility\":false,\"clearFocus\":false,\"attachedModalDialogs\":false}}}}"
    );
    let _ = broker.discover_connection(&hs).expect("handshake");
    let generation = broker.generation().to_owned();
    let settings = format!(
        "{{\"type\":\"settings\",\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
          \"req\":\"set-1\",\"rev\":\"1\",\"values\":{{\"mode\":\"global-unique\"}}}}"
    );
    let _ = broker.discover_connection(&settings).expect("settings");
    (broker, adapter, generation)
}

fn tray_view_of(reply: &serde_json::Value, out: &str) -> String {
    reply["outputs"]
        .as_array()
        .expect("outputs")
        .iter()
        .find(|row| row["out"] == out)
        .unwrap_or_else(|| panic!("output row {out} in {reply}"))["view"]
        .as_str()
        .expect("view id")
        .to_owned()
}

fn tray_workspace_row<'a>(reply: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    reply["workspaces"]
        .as_array()
        .expect("workspaces")
        .iter()
        .find(|row| row["id"] == id)
        .unwrap_or_else(|| panic!("workspace row {id} in {reply}"))
}

fn tray_presentation_rev(reply: &serde_json::Value) -> String {
    reply["presentation"]["rev"]
        .as_str()
        .expect("presentation rev")
        .to_owned()
}

fn tray_seed_global_pair(
    broker: &mut WorldBroker,
    adapter: &str,
    generation: &str,
) -> (String, String, String) {
    let seed: serde_json::Value = serde_json::from_str(
        &broker
            .dispatch_capture(&tray_two_output_env(adapter, generation, 1))
            .expect("seed capture"),
    )
    .expect("seed reply JSON");
    assert!(broker.engine.is_ready(), "seed must reach readiness");
    let view_a = tray_view_of(&seed, "DP-1");
    let view_b = tray_view_of(&seed, "DP-2");
    assert!(
        !view_a.is_empty() && !view_b.is_empty(),
        "views seeded: {seed}"
    );
    assert_ne!(view_a, view_b, "distinct views per output: {seed}");
    assert_eq!(
        tray_workspace_row(&seed, &view_a)["out"],
        "DP-1",
        "rendered row homes X on DP-1: {seed}"
    );
    assert_eq!(
        tray_workspace_row(&seed, &view_b)["out"],
        "DP-2",
        "rendered row homes Y on DP-2: {seed}"
    );
    (view_a, view_b, tray_presentation_rev(&seed))
}

fn tray_queue(
    broker: &mut WorldBroker,
    generation: &str,
    sender: &str,
    client_cmd: &str,
    body: &str,
) {
    let req = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"{client_cmd}\",{body}}}"
    );
    let reply: serde_json::Value =
        serde_json::from_str(&broker.queue_command(sender, &req).expect("queue"))
            .expect("queue reply JSON");
    assert_eq!(reply["outcome"], "queued", "{reply}");
}

fn tray_take(
    broker: &mut WorldBroker,
    generation: &str,
    sender: &str,
    client_cmd: &str,
) -> serde_json::Value {
    let req = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"{client_cmd}\"}}"
    );
    serde_json::from_str(&broker.take_result(sender, &req).expect("take")).expect("take JSON")
}

#[test]
fn proofed_select_workspace_refuses_when_earlier_queued_swap_moves_target() {
    let (mut broker, adapter, generation) = tray_global_broker();
    let (x, y, seed_rev) = tray_seed_global_pair(&mut broker, adapter, &generation);
    let sender = ":1.42";

    // Earlier queued command: select X on DP-2. X is visible on DP-1, so
    // the GlobalUnique swap moves X and its complete unit to DP-2.
    tray_queue(
        &mut broker,
        &generation,
        sender,
        "1",
        &format!("\"command\":{{\"op\":\"select-workspace\",\"out\":\"DP-2\",\"ws\":\"{x}\"}}"),
    );
    // Proofed tray select rendered as (DP-1, X) at the seed revision.
    tray_queue(
        &mut broker,
        &generation,
        sender,
        "2",
        &format!(
            "\"command\":{{\"op\":\"select-workspace\",\"out\":\"DP-1\",\"ws\":\"{x}\"}},\
             \"rendererInput\":{{\"rev\":\"{seed_rev}\",\"target\":{{\"kind\":\"workspace\",\"out\":\"DP-1\",\"ws\":\"{x}\"}}}}"
        ),
    );

    // One fresh capture drains both entries in queue order. The proof
    // validates per-entry after the earlier swap has rehomed X to DP-2,
    // so the rendered (DP-1, X) row no longer survives.
    let reply: serde_json::Value = serde_json::from_str(
        &broker
            .dispatch_capture(&tray_two_output_env(adapter, &generation, 2))
            .expect("drain capture"),
    )
    .expect("drain reply JSON");
    assert_ne!(reply["outcome"], "rejected", "{reply}");

    let first = tray_take(&mut broker, &generation, sender, "1");
    assert_eq!(first["outcome"], "ready", "earlier swap executes: {first}");
    let second = tray_take(&mut broker, &generation, sender, "2");
    assert_eq!(second["outcome"], "failed", "{second}");
    assert_eq!(second["kind"], "stale-render-target", "{second}");

    // No second swap ran for the refused select: the earlier swap's
    // views and homes stand (a proof-dropping select on DP-1 would have
    // swapped both back).
    assert_eq!(tray_view_of(&reply, "DP-1"), y, "{reply}");
    assert_eq!(tray_view_of(&reply, "DP-2"), x, "{reply}");
    assert_eq!(tray_workspace_row(&reply, &x)["out"], "DP-2", "{reply}");
    assert_eq!(tray_workspace_row(&reply, &y)["out"], "DP-1", "{reply}");
}

#[test]
fn proofed_select_workspace_accepts_older_rev_with_surviving_home() {
    let (mut broker, adapter, generation) = tray_global_broker();
    let (x, y, seed_rev) = tray_seed_global_pair(&mut broker, adapter, &generation);
    let sender = ":1.42";

    // Publish a newer revision with no commands so the rendered proof
    // becomes genuinely older while X still homes on DP-1.
    let newer: serde_json::Value = serde_json::from_str(
        &broker
            .dispatch_capture(&tray_two_output_env(adapter, &generation, 2))
            .expect("second capture"),
    )
    .expect("second reply JSON");
    let newer_rev: u64 = tray_presentation_rev(&newer).parse().expect("rev u64");
    let seed_rev_n: u64 = seed_rev.parse().expect("seed rev u64");
    assert!(
        newer_rev > seed_rev_n,
        "older proof setup: {seed_rev} -> {newer_rev}"
    );

    // Proofed select at the older rendered revision: the rendered row
    // (DP-1, X) survives, so validation passes and the command executes
    // its GlobalUnique swap to DP-2.
    tray_queue(
        &mut broker,
        &generation,
        sender,
        "1",
        &format!(
            "\"command\":{{\"op\":\"select-workspace\",\"out\":\"DP-2\",\"ws\":\"{x}\"}},\
             \"rendererInput\":{{\"rev\":\"{seed_rev}\",\"target\":{{\"kind\":\"workspace\",\"out\":\"DP-1\",\"ws\":\"{x}\"}}}}"
        ),
    );
    let reply: serde_json::Value = serde_json::from_str(
        &broker
            .dispatch_capture(&tray_two_output_env(adapter, &generation, 3))
            .expect("drain capture"),
    )
    .expect("drain reply JSON");
    assert_ne!(reply["outcome"], "rejected", "{reply}");

    let taken = tray_take(&mut broker, &generation, sender, "1");
    assert_eq!(
        taken["outcome"], "ready",
        "older surviving proof executes: {taken}"
    );
    assert_eq!(tray_view_of(&reply, "DP-1"), y, "{reply}");
    assert_eq!(tray_view_of(&reply, "DP-2"), x, "{reply}");
    assert_eq!(tray_workspace_row(&reply, &x)["out"], "DP-2", "{reply}");
}

// --- Lost native desktop bind in the real KDE roster lane ---
//
// Current KDE behaviour (user decision pending): with
// `sharedNativeRoster:true` + a per-output selector, slot observation
// drops the vanished logical from the mapping before per-entry proof
// validation, so a select proofed against the pre-loss rendered row
// refuses as stale-render-target. No selection, swap, or creation runs
// for the old logical; the roster may still append a fresh spare
// logical, which is not a recreation of the lost one.

fn tray_roster_broker() -> (WorldBroker, &'static str, String) {
    let mut broker = WorldBroker::with_host(Host::Kde);
    let adapter = "kwin-stamp-gate-1";
    // Real KDE capabilities on the per-output roster lane.
    let hs = format!(
        "{{\"type\":\"handshake\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"hs-1\",\
          \"applicationIdentity\":{{\"appId\":null,\"executable\":\"/usr/bin/kwin\",\
          \"processId\":\"pid-own-1\"}},\
          \"capabilities\":{{\"hostOwned\":true,\"equalCount\":true,\"sharedNativeRoster\":true,\"birthClear\":true,\
          \"nativeSelectorScope\":\"per-output\",\"windowSuppression\":false,\
          \"maximize\":true,\"fullscreen\":true,\"nativeSticky\":true,\"above\":true,\
          \"warp\":false,\"tiledFloatTransfer\":true,\"unavailableFacts\":[],\"detachedFullscreenView\":false,\"nonOverlayPager\":true,\"nativeDynamicRoster\":false,\"stateNeutralSuppression\":false,\"levelTriggeredVisibility\":false,\"clearFocus\":false,\"attachedModalDialogs\":false}}}}"
    );
    let _ = broker.discover_connection(&hs).expect("handshake");
    let generation = broker.generation().to_owned();
    let settings = format!(
        "{{\"type\":\"settings\",\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
          \"req\":\"set-1\",\"rev\":\"1\",\"values\":{{\"mode\":\"global-unique\"}}}}"
    );
    let _ = broker.discover_connection(&settings).expect("settings");
    (broker, adapter, generation)
}

fn tray_host_window_json(win: &str, x: i32) -> String {
    format!(
        "{{\"win\":\"{win}\",\"out\":\"DP-1\",\"nativeWs\":\"native-1\",\"rect\":[{x},0,200,200],\
        \"fullscreen\":false,\"maximized\":false,\"sticky\":false,\"minimized\":false,\
        \"hints\":{{\"minW\":null,\"minH\":null,\"maxW\":null,\"maxH\":null}},\
        \"hostHidden\":false,\"privileged\":false,\"managed\":true,\"acceptsInput\":true,\
        \"activationInhibited\":false,\"toolWindow\":false,\"owned\":false,\"transient\":false,\
        \"modal\":false,\"resizable\":true,\"above\":false,\"below\":false,\"owner\":null,\
        \"parent\":null,\"role\":null,\"appId\":null,\"executable\":null,\
        \"processId\":\"pid-foreign-1\",\"class\":\"Synthetic\",\"title\":null,\
        \"type\":\"normal\",\"activationPolicy\":\"regular\",\"layer\":0,\"shellSurface\":false,\
        \"fullscreenOwner\":null,\"fullscreenExitable\":null,\"suppressionAvailable\":null,\
        \"visibility\":{{\"visible\":true,\"suppressionOwned\":null}},\"detachedSurface\":null,\"homeSeed\":null}}"
    )
}

fn tray_native_capture_env(
    adapter: &str,
    generation: &str,
    source_seq: u64,
    native_order: &[&str],
    occupancy: &[u64],
    current: &str,
) -> String {
    let win_a = tray_host_window_json("win-a", 0);
    let win_b = tray_host_window_json("win-b", 200);
    let order = native_order
        .iter()
        .map(|id| format!("\"{id}\""))
        .collect::<Vec<_>>()
        .join(",");
    let occ = native_order
        .iter()
        .zip(occupancy)
        .map(|(id, count)| format!("{{\"native\":\"{id}\",\"count\":{count}}}"))
        .collect::<Vec<_>>()
        .join(",");
    let inner = format!(
        "{{\"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
        \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
        \"identity\":{{\"manufacturer\":null,\"model\":null,\"serial\":null,\"connector\":null}}}}],\
        \"windows\":[{win_a},{win_b}],\"closed\":[],\
        \"native\":[{{\"out\":\"DP-1\",\"order\":[{order}],\"current\":\"{current}\",\
        \"occupancy\":[{occ}],\"currentKnown\":true,\"detachedCurrent\":null}}],\
        \"focused\":\"win-a\",\"foregroundKnown\":true,\
        \"complete\":true,\"gesture\":false,\"cursor\":null,\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\
        \"actionCached\":null,\"actionOutputs\":[\"DP-1\"],\
        \"presentation\":{{\"foreground\":\"\",\"minimized\":false,\"maximized\":false,\
        \"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\"frame\":null,\
        \"chordHeld\":false,\"moveWindow\":\"\",\"pagerOrder\":[\"win-a\",\"win-b\"],\
        \"pagerFrames\":[{{\"win\":\"win-a\",\"live\":[0,0,200,200]}},{{\"win\":\"win-b\",\"live\":[200,0,200,200]}}],\
        \"witness\":null,\"foregroundOut\":null}},\
        \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\
        \"focusChanges\":null,\"rendererInput\":null,\
        \"gestureIngress\":null,\"nativeGesture\":null,\"cursorWindow\":null,\"nativeInvalidWitness\":null}}"
    );
    format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
        \"source\":\"src-{source_seq}-t\",\"sourceSeq\":\"{source_seq}\",\"nativeInvalid\":\"{source_seq}\",\
        \"report\":{inner}}}"
    )
}

#[test]
fn proofed_select_of_lost_bind_workspace_refuses_stale_in_roster_lane() {
    let (mut broker, adapter, generation) = tray_roster_broker();
    let sender = ":1.42";

    // Seed: native-2 backs a listed, bound, empty workspace.
    let seed: serde_json::Value = serde_json::from_str(
        &broker
            .dispatch_capture(&tray_native_capture_env(
                adapter,
                &generation,
                1,
                &["native-1", "native-2"],
                &[2, 0],
                "native-1",
            ))
            .expect("seed capture"),
    )
    .expect("seed reply JSON");
    assert!(
        broker.engine.is_ready(),
        "seed must reach readiness: {seed}"
    );
    let lost = seed["workspaces"]
        .as_array()
        .expect("workspaces")
        .iter()
        .find(|row| row["bind"] == "native-2" && row["exist"] == true)
        .unwrap_or_else(|| panic!("bound native-2 row in {seed}"))["id"]
        .as_str()
        .expect("bound workspace id")
        .to_owned();
    let seed_view = tray_view_of(&seed, "DP-1");
    let seed_rev = tray_presentation_rev(&seed);

    // Tray select of the listed bound row, proofed at the rendered rev.
    tray_queue(
        &mut broker,
        &generation,
        sender,
        "1",
        &format!(
            "\"command\":{{\"op\":\"select-workspace\",\"out\":\"DP-1\",\"ws\":\"{lost}\"}},\
             \"rendererInput\":{{\"rev\":\"{seed_rev}\",\"target\":{{\"kind\":\"workspace\",\"out\":\"DP-1\",\"ws\":\"{lost}\"}}}}"
        ),
    );

    // Fresh capture: native-2 is gone (desktop deleted externally);
    // both windows still report on native-1. Slot observation drops
    // the lost logical from the mapping before validation.
    let reply: serde_json::Value = serde_json::from_str(
        &broker
            .dispatch_capture(&tray_native_capture_env(
                adapter,
                &generation,
                2,
                &["native-1"],
                &[2],
                "native-1",
            ))
            .expect("drain capture"),
    )
    .expect("drain reply JSON");
    assert_ne!(reply["outcome"], "rejected", "{reply}");

    let taken = tray_take(&mut broker, &generation, sender, "1");
    assert_eq!(taken["outcome"], "failed", "{taken}");
    assert_eq!(taken["kind"], "stale-render-target", "{taken}");

    // No selection or swap ran for the old logical, and no creation
    // desire names it (a fresh spare append for a new logical may
    // remain in the roster plan; that is not a recreation).
    assert_eq!(tray_view_of(&reply, "DP-1"), seed_view, "{reply}");
    let creations = reply["nativeCreations"]
        .as_array()
        .expect("nativeCreations");
    assert!(
        !creations.iter().any(|row| row["ws"] == lost),
        "no creation for lost workspace in {reply}"
    );

    // The next published pager ring drops the lost workspace, and no
    // live workspace row survives for it.
    let pager_ring: Vec<&str> = reply["presentation"]["pager"]
        .as_array()
        .expect("pager")
        .iter()
        .find(|screen| screen["out"] == "DP-1")
        .expect("DP-1 pager screen")["workspaces"]
        .as_array()
        .expect("pager workspaces")
        .iter()
        .map(|row| row["id"].as_str().expect("pager id"))
        .collect();
    assert!(
        !pager_ring.contains(&lost.as_str()),
        "lost workspace dropped from pager ring {pager_ring:?}: {reply}"
    );
    assert!(
        !reply["workspaces"]
            .as_array()
            .expect("workspaces")
            .iter()
            .any(|row| row["id"] == lost && row["exist"] == true),
        "no live workspace row for lost workspace: {reply}"
    );
}
