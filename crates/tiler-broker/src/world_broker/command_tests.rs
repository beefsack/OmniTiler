#[test]
fn sender_namespace_rejects_non_unique_names() {
    assert!(valid_sender(":1.42").is_some());
    assert!(valid_sender("").is_none());
    assert!(valid_sender("panel-1").is_some());
    assert!(valid_sender("has space").is_none());
    assert!(valid_sender(&"x".repeat(129)).is_none());
}

#[test]
fn queue_and_take_bind_the_serving_generation() {
    // Strict v4: the generation is mandatory and token-shaped on both
    // lanes; a missing key is malformed, a bad token an unknown value.
    let no_gen_queue = "{\"v\":4,\"client\":\"panel-1\",\"clientCmd\":\"1\",\
        \"command\":{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}";
    assert_eq!(
        parse_queue_request(no_gen_queue)
            .expect_err("queue gen required")
            .0,
        "malformed"
    );
    let bad_gen_queue = "{\"v\":4,\"gen\":\"GEN STALE!\",\"client\":\"panel-1\",\
        \"clientCmd\":\"1\",\"command\":{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}";
    assert_eq!(
        parse_queue_request(bad_gen_queue)
            .expect_err("queue gen token")
            .0,
        "unknown-value"
    );
    let no_gen_take = "{\"v\":4,\"client\":\"panel-1\",\"clientCmd\":\"1\"}";
    assert_eq!(
        parse_take_request(no_gen_take)
            .expect_err("take gen required")
            .0,
        "malformed"
    );
    let bad_gen_take = "{\"v\":4,\"gen\":\"\",\"client\":\"panel-1\",\"clientCmd\":\"1\"}";
    assert_eq!(
        parse_take_request(bad_gen_take)
            .expect_err("take gen token")
            .0,
        "unknown-value"
    );
}

#[test]
fn stale_queue_and_take_refuse_before_touching_state() {
    // A delayed old-generation queue/take after a lifetime rotation
    // refuses as generation-mismatch before any high-water or queue
    // access: no old intent files, and the new namespace starts clean.
    let mut broker = WorldBroker::new();
    let _ = broker
        .discover_connection(&handshake_message("lifetime-a", "req-0"))
        .expect("handshake routes");
    let gen_a = broker.generation().to_owned();
    let queue = |generation: &str, cmd: &str| {
        format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"{cmd}\",\
              \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
        )
    };
    let take = |generation: &str, cmd: &str| {
        format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"{cmd}\"}}"
        )
    };
    let filed = broker
        .queue_command(":1.42", &queue(&gen_a, "1"))
        .expect("in-band");
    let filed: serde_json::Value = serde_json::from_str(&filed).expect("JSON");
    assert_eq!(filed["outcome"], "queued");
    // A new producer lifetime rotates onto a fresh generation.
    let _ = broker
        .discover_connection(&handshake_message("lifetime-b", "req-1"))
        .expect("handshake routes");
    let gen_b = broker.generation().to_owned();
    assert_ne!(gen_b, gen_a);
    // Stale queue refuses bound to the serving generation, moving
    // nothing: the same per-client id files fresh under the new
    // generation (never a duplicate of the dead namespace, never a
    // remint of the old intent).
    let stale = broker
        .queue_command(":1.42", &queue(&gen_a, "2"))
        .expect("in-band");
    let stale: serde_json::Value = serde_json::from_str(&stale).expect("JSON");
    assert_eq!(stale["outcome"], "rejected");
    assert_eq!(stale["kind"], "generation-mismatch");
    assert_eq!(stale["gen"], gen_b.as_str());
    let fresh = broker
        .queue_command(":1.42", &queue(&gen_b, "2"))
        .expect("in-band");
    let fresh: serde_json::Value = serde_json::from_str(&fresh).expect("JSON");
    assert_eq!(fresh["outcome"], "queued");
    assert_eq!(fresh["globalCmd"], "1");
    // Ambiguous redelivery keeps exactly the same id and bytes: the
    // identical request replays as a duplicate under the same global
    // sequence, never a second execution.
    let redelivered = broker
        .queue_command(":1.42", &queue(&gen_b, "2"))
        .expect("in-band");
    let redelivered: serde_json::Value = serde_json::from_str(&redelivered).expect("JSON");
    assert_eq!(redelivered["outcome"], "duplicate");
    assert_eq!(redelivered["globalCmd"], "1");
    // Stale takes refuse alike and collect nothing: the new-namespace
    // command is still pending, never settled by the old call.
    let stale_take = broker
        .take_result(":1.42", &take(&gen_a, "2"))
        .expect("in-band");
    let stale_take: serde_json::Value = serde_json::from_str(&stale_take).expect("JSON");
    assert_eq!(stale_take["outcome"], "rejected");
    assert_eq!(stale_take["kind"], "generation-mismatch");
    assert_eq!(stale_take["gen"], gen_b.as_str());
    let pending = broker
        .take_result(":1.42", &take(&gen_b, "2"))
        .expect("in-band");
    let pending: serde_json::Value = serde_json::from_str(&pending).expect("JSON");
    assert_eq!(pending["outcome"], "pending");
}

#[test]
fn take_settlement_replies_shape() {
    let ready = Settlement::Ready {
        global_seq: 7,
        result: serde_json::Value::Null,
    };
    let reply: serde_json::Value =
        serde_json::from_str(&take_settlement_reply("w-1", &ready)).expect("JSON");
    assert_eq!(reply["outcome"], "ready");
    assert_eq!(reply["globalCmd"], "7");
    assert!(reply["result"].is_null());
    assert!(reply.get("effects").is_none());
    let failed = Settlement::Failed {
        global_seq: 7,
        kind: "selection-unknown".to_owned(),
        message: "selection target is not a known workspace".to_owned(),
    };
    let reply: serde_json::Value =
        serde_json::from_str(&take_settlement_reply("w-1", &failed)).expect("JSON");
    assert_eq!(reply["outcome"], "failed");
    assert_eq!(reply["kind"], "selection-unknown");
    assert!(reply.get("result").is_none());
}

#[test]
fn queued_command_validates_through_the_strict_codec() {
    let mut broker = WorldBroker::new();
    let generation = broker.generation().to_owned();
    let select = serde_json::json!({"op":"select-numbered","out":null,"index":3});
    assert!(decode_command_value_v4(&select).is_ok());
    let bogus = serde_json::json!({"op":"no-such-op"});
    assert!(decode_command_value_v4(&bogus).is_err());
    // Explicit string outputs stay valid (genuinely semantic outputs);
    // only unknown ops and shapes refuse.
    let explicit = serde_json::json!({"op":"select-numbered","out":"DP-1","index":3});
    assert!(decode_command_value_v4(&explicit).is_ok());
    let bad_index = serde_json::json!({"op":"select-numbered","out":null,"index":10});
    assert!(decode_command_value_v4(&bad_index).is_err());
    // Direction-only commands carry no float key on this wire (the
    // stale TS vocabulary did): exact shape or refusal.
    let focus = serde_json::json!({"op":"focus-directional","win":"win-001",
        "direction":"left"});
    assert!(decode_command_value_v4(&focus).is_ok());
    let stale_float = serde_json::json!({"op":"focus-directional","win":"win-001",
        "direction":"left","floatSubject":false});
    assert!(decode_command_value_v4(&stale_float).is_err());

    // Queue ingress preserves the exact command-invalid mapping.
    let bad_req = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"1\",\
          \"command\":{stale_float}}}"
    );
    let bad_reply: serde_json::Value =
        serde_json::from_str(&broker.queue_command(":1.42", &bad_req).expect("in-band"))
            .expect("JSON");
    assert_eq!(bad_reply["outcome"], "rejected");
    assert_eq!(bad_reply["kind"], "snapshot-invalid");
    assert_eq!(bad_reply["message"], "command-invalid");
    assert!(broker.pending.is_empty());

    let good_req = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"1\",\
          \"command\":{focus}}}"
    );
    let good_reply: serde_json::Value =
        serde_json::from_str(&broker.queue_command(":1.42", &good_req).expect("queued"))
            .expect("JSON");
    assert_eq!(good_reply["outcome"], "queued");
    assert_eq!(broker.pending.len(), 1);
}

#[test]
fn monotonic_clock_never_goes_backwards() {
    let broker = WorldBroker::new();
    let first = broker.monotonic_ms();
    assert!(broker.monotonic_ms() >= first);
}

#[test]
fn command_consumed_close_reconciles_pinned_settled_assoc_and_reparks_batch() {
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
    let _ = broker.discover_connection(&hs).expect("handshake");
    let generation = broker.generation().to_owned();
    let _ = broker
        .discover_connection(&settings_message(adapter, &generation, "set-1"))
        .expect("settings");

    let win_a = "{\"win\":\"win-a\",\"out\":\"DP-1\",\"rect\":[0,0,200,200],\
        \"fullscreen\":false,\"maximized\":false,\"sticky\":false,\"minimized\":false,\
        \"hints\":{\"minW\":null,\"minH\":null,\"maxW\":null,\"maxH\":null},\
        \"hostHidden\":false,\"privileged\":false,\"managed\":true,\"acceptsInput\":true,\
        \"activationInhibited\":false,\"toolWindow\":false,\"owned\":false,\"transient\":false,\
        \"modal\":false,\"resizable\":true,\"above\":false,\"below\":false,\"owner\":null,\
        \"parent\":null,\"role\":null,\"appId\":null,\"executable\":null,\
        \"processId\":\"pid-foreign-1\",\"class\":\"Synthetic\",\"title\":null,\
        \"type\":\"normal\",\"activationPolicy\":\"regular\",\"layer\":0,\"shellSurface\":false,\
        \"fullscreenOwner\":null,\"fullscreenExitable\":null,\"suppressionAvailable\":null,\
        \"visibility\":{\"visible\":true,\"suppressionOwned\":null},\"detachedSurface\":null,\"homeSeed\":null}";
    // Seed one observation-only capture so win-a is admitted and ready
    // before opening the gesture.
    let seed_inner = format!(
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
    let seed_env = format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
        \"source\":\"src-0-t\",\"sourceSeq\":\"1\",\"nativeInvalid\":\"1\",\
        \"report\":{seed_inner}}}"
    );
    let _ = broker.dispatch_capture(&seed_env).expect("seed");

    let open_inner = format!(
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
        \"gestureIngress\":null,\
        \"nativeGesture\":{{\"v\":1,\"instance\":\"gesture-1\",\"serial\":\"1\",\"revision\":\"1\",\
        \"phase\":\"started\",\"win\":\"win-a\",\"kind\":\"move\",\"startRect\":[0,0,200,200],\
        \"startCursor\":[10,10],\"cursor\":[150,50],\"modalMove\":1,\"changed\":1,\
        \"superseded\":0,\"available\":1}},\"cursorWindow\":null,\"nativeInvalidWitness\":null}}"
    );
    let open_env = format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
        \"source\":\"src-1-t\",\"sourceSeq\":\"2\",\"nativeInvalid\":\"2\",\
        \"report\":{open_inner}}}"
    );
    let opened: serde_json::Value =
        serde_json::from_str(&broker.dispatch_capture(&open_env).expect("open")).expect("JSON");
    let assoc1 = serde_json::json!({"instance": "gesture-1", "serial": "1", "coreId": "1"});
    assert_eq!(opened["gestureAssoc"], assoc1);
    assert_eq!(broker.engine.active_gesture_id(), Some(1));

    // Advance engine command_highwater to 1 via a normal command report.
    let mut cmd_inner: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str::<serde_json::Value>(&open_inner)
            .expect("obj")
            .as_object()
            .expect("map")
            .clone();
    cmd_inner.remove("nativeGesture");
    cmd_inner.remove("cursorWindow");
    cmd_inner.remove("nativeInvalidWitness");
    let cmd_obs = broker.take_observation_seq().expect("obs").to_string();
    let cmd_req = broker.take_request_seq().expect("req").to_string();
    cmd_inner.insert("v".to_owned(), serde_json::Value::from(BROKER_VERSION));
    cmd_inner.insert("adapter".to_owned(), json_string(adapter));
    cmd_inner.insert("gen".to_owned(), json_string(&generation));
    cmd_inner.insert("obs".to_owned(), json_string(&cmd_obs));
    cmd_inner.insert("reqSeq".to_owned(), json_string(&cmd_req));
    cmd_inner.insert("req".to_owned(), json_string("src-2-t"));
    cmd_inner.insert("cmdSeq".to_owned(), json_string("1"));
    cmd_inner.insert(
        "command".to_owned(),
        serde_json::json!({"op":"select-numbered","out":null,"index":1}),
    );
    cmd_inner.insert("monotonicMs".to_owned(), json_string("3"));
    let cmd_report = decode_request(&serde_json::Value::Object(cmd_inner.clone()).to_string())
        .expect("valid command report");
    let cmd_outcome = broker
        .engine
        .handle_report_with_gate_and_prepare(
            &cmd_report,
            &[],
            &tiler_protocol::world_admission::ProtocolAdmissionGate::default(),
            |_| Ok::<(), BrokerError>(()),
        )
        .expect("cmd report")
        .outcome;
    assert!(matches!(cmd_outcome, WorldOutcome::Accepted(_)));

    // Queue a pending command that must be reparked on CommandConsumed.
    let parked = QueuedCommand {
        global_seq: 99,
        sender: ":1.1".to_owned(),
        client: "client-1".to_owned(),
        client_cmd: "cmd-parked".to_owned(),
        command: decode_command_value_v4(
            &serde_json::json!({"op":"select-numbered","out":null,"index":1}),
        )
        .expect("valid command"),
        renderer_input: None,
        suppress_orphan_result: false,
    };
    let mut drained = VecDeque::new();
    drained.push_back(parked);

    // Fresh report with already-consumed cmdSeq=1 closes win-a with omitted
    // gesture ingress -> WorldOutcome::CommandConsumed settles gesture 1.
    let consumed_obs = broker.take_observation_seq().expect("obs").to_string();
    let consumed_req = broker.take_request_seq().expect("req").to_string();
    cmd_inner.insert("obs".to_owned(), json_string(&consumed_obs));
    cmd_inner.insert("reqSeq".to_owned(), json_string(&consumed_req));
    cmd_inner.insert("req".to_owned(), json_string("src-3-t"));
    cmd_inner.insert("windows".to_owned(), serde_json::json!([]));
    cmd_inner.insert("closed".to_owned(), serde_json::json!(["win-a"]));
    let consumed_report = decode_request(&serde_json::Value::Object(cmd_inner).to_string())
        .expect("valid consumed close report");
    let transition = broker
        .engine
        .handle_report_with_gate_and_prepare(
            &consumed_report,
            &[],
            &tiler_protocol::world_admission::ProtocolAdmissionGate::default(),
            |_| Ok::<(), BrokerError>(()),
        )
        .expect("consumed report");
    let consumed_outcome = transition.outcome;
    let consumed_dispositions = transition.dispositions;
    assert!(matches!(consumed_outcome, WorldOutcome::CommandConsumed(_)));

    let parsed = ParsedCapture {
        adapter: adapter.to_owned(),
        generation: generation.clone(),
        source: "src-3-t".to_owned(),
        source_seq: 4,
        native_invalid: 4,
        inner: serde_json::Map::new(),
        inline_commands: None,
    };
    let staged_map = broker.gesture_lane.clone();
    let reply_str = broker
        .finish_capture_outcome(
            &parsed,
            "{\"synthetic\":true}",
            4,
            None,
            staged_map,
            None,
            drained,
            consumed_outcome,
            consumed_dispositions,
        )
        .expect("consumed outcome finishes");
    let reply: serde_json::Value = serde_json::from_str(&reply_str).expect("JSON");
    assert!(reply["gestureAssoc"].is_null());
    assert_eq!(reply["gestureSettled"]["id"], serde_json::json!("1"));
    assert_eq!(
        reply["gestureSettled"]["committed"],
        serde_json::json!(false)
    );
    assert_eq!(reply["gestureSettledAssoc"], assoc1);
    assert_eq!(
        broker.pending.len(),
        1,
        "drained batch reparks on CommandConsumed"
    );
    assert_eq!(broker.pending[0].global_seq, 99);

    // Subsequent idle capture retains the pinned gestureSettledAssoc.
    broker.pending.clear();
    let idle_env = format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
        \"source\":\"src-4-t\",\"sourceSeq\":\"5\",\"nativeInvalid\":\"5\",\
        \"report\":{{\"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
        \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
        \"identity\":{{\"manufacturer\":null,\"model\":null,\"serial\":null,\"connector\":null}}}}],\
        \"windows\":[],\"closed\":[],\"native\":[],\"focused\":\"\",\"foregroundKnown\":false,\
        \"complete\":true,\"gesture\":false,\"cursor\":null,\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\
        \"actionCached\":null,\"actionOutputs\":[\"DP-1\"],\
        \"presentation\":{{\"foreground\":\"\",\"minimized\":false,\"maximized\":false,\
        \"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\"frame\":null,\
        \"chordHeld\":false,\"moveWindow\":\"\",\"pagerOrder\":[],\"pagerFrames\":[],\
        \"witness\":null,\"foregroundOut\":null}},\
        \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\"rendererInput\":null,\
        \"gestureIngress\":null,\"nativeGesture\":null,\"cursorWindow\":null,\
        \"nativeInvalidWitness\":null}}}}"
    );
    let idle_reply: serde_json::Value =
        serde_json::from_str(&broker.dispatch_capture(&idle_env).expect("idle")).expect("JSON");
    assert!(idle_reply["gestureAssoc"].is_null());
    assert_eq!(idle_reply["gestureSettled"]["id"], serde_json::json!("1"));
    assert_eq!(idle_reply["gestureSettledAssoc"], assoc1);
}

#[test]
fn wake_epoch_exhaustion_rotates_before_partial_publish_or_settle() {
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
    let rev_before = broker.engine.state_revision();

    for idx in 0..2 {
        let cmd = format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"{}\",\
            \"command\":{{\"op\":\"focus\",\"win\":\"win-a\"}}}}",
            idx + 1
        );
        broker.queue_command(":1.42", &cmd).expect("queued");
    }
    broker.settled.clear();
    broker.settled_order.clear();
    // Leave room for 1 settlement, while the drained batch will issue 2.
    broker.wake_epoch = u64::MAX - 1;

    let cap2 = format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
        \"source\":\"src-2\",\"sourceSeq\":\"2\",\"nativeInvalid\":\"2\",\"report\":{inner}}}"
    );
    let err = broker.dispatch_capture(&cap2).expect_err("must rotate");
    assert!(matches!(err, BrokerError::Rotate));
    assert!(
        broker.settled.is_empty(),
        "no partial settlement allowed on wake epoch exhaustion"
    );
    assert_eq!(broker.pending.len(), 2, "drained batch must repark intact");
    assert_eq!(
        broker.engine.state_revision(),
        rev_before,
        "core world must not adopt on wake epoch exhaustion"
    );
}

#[test]
fn remember_response_byte_cap_evicts_oldest_preserves_replay_and_resets_with_generation() {
    let mut broker = WorldBroker::new();
    let adapter = "byte-cap-adapter";
    let hs: serde_json::Value = serde_json::from_str(
        &broker
            .discover_connection(&handshake_message(adapter, "hs-1"))
            .expect("handshake"),
    )
    .expect("json");
    let generation = hs["gen"].as_str().expect("gen").to_owned();
    let settings: serde_json::Value = serde_json::from_str(
        &broker
            .discover_connection(&settings_message(adapter, &generation, "set-1"))
            .expect("settings"),
    )
    .expect("json");
    assert_eq!(settings["status"], "accepted");

    // Near-request-limit valid capture pairs so combined request + bound
    // reply payloads trigger MAX_REMEMBERED_RESPONSE_BYTES (32 MiB) well
    // below MAX_REMEMBERED_SOURCES (1024).
    let title_pad = "p".repeat(3500);
    let build_large_envelope = |source: &str, seq: u64, title_tag: &str| -> String {
        let mut windows = String::with_capacity(2_600_000);
        for i in 0..600 {
            if i > 0 {
                windows.push(',');
            }
            let win = format!("w-{seq}-{i}");
            let x = (i % 10) * 100;
            let y = (i / 10) * 10;
            windows.push_str(&format!(
                "{{\"win\":\"{win}\",\"out\":\"DP-1\",\"rect\":[{x},{y},100,100],\"minimized\":false,\"maximized\":null,\"fullscreen\":null,\"sticky\":null,\
                \"hints\":{{\"minW\":10,\"minH\":10,\"maxW\":1920,\"maxH\":1080}},\"hostHidden\":false,\"privileged\":false,\"managed\":true,\"acceptsInput\":true,\
                \"activationInhibited\":false,\"toolWindow\":false,\"owned\":false,\"transient\":false,\"modal\":false,\"resizable\":true,\"above\":null,\"below\":null,\
                \"owner\":null,\"parent\":null,\"role\":\"normal\",\"appId\":\"org.example.cap\",\"executable\":\"/usr/bin/cap\",\"processId\":\"pid-cap-1\",\
                \"class\":\"Synthetic\",\"title\":\"{title_tag}-{i:04}-{title_pad}\",\"type\":\"normal\",\"activationPolicy\":\"regular\",\"layer\":0,\"shellSurface\":false,\"fullscreenOwner\":null,\
                \"fullscreenExitable\":null,\"suppressionAvailable\":false,\"visibility\":{{\"visible\":true,\"suppressionOwned\":false}},\"detachedSurface\":null,\"homeSeed\":null}}"
            ));
        }
        format!(
            "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\"source\":\"{source}\",\"sourceSeq\":\"{seq}\",\"nativeInvalid\":\"1\",\
            \"report\":{{\"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
            \"identity\":{{\"manufacturer\":\"Synthetic\",\"model\":\"Panel\",\"serial\":\"s-1\",\"connector\":\"DP-1\"}}}}],\
            \"windows\":[{windows}],\"closed\":[],\"native\":[],\"focused\":\"w-{seq}-0\",\"foregroundKnown\":true,\"complete\":true,\"gesture\":false,\"cursor\":[100,100],\
            \"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":\"DP-1\",\"actionCached\":\"DP-1\",\"actionOutputs\":[\"DP-1\"],\"presentation\":{{\"foreground\":\"w-{seq}-0\",\"minimized\":false,\
            \"maximized\":false,\"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\"frame\":[0,0,100,100],\"chordHeld\":false,\"moveWindow\":\"\",\
            \"pagerOrder\":[],\"pagerFrames\":[],\"witness\":null,\"foregroundOut\":\"DP-1\"}},\
            \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\"rendererInput\":null,\"gestureIngress\":null,\"nativeGesture\":null,\
            \"cursorWindow\":null,\"nativeInvalidWitness\":null}}}}"
        )
    };

    let env_1 = build_large_envelope("src-1", 1, "t1");
    assert!(
        env_1.len() > WORLD_MAX_REQUEST_BYTES / 2 && env_1.len() <= WORLD_MAX_REQUEST_BYTES,
        "expected near-limit request, got {} bytes",
        env_1.len()
    );
    let rep_1 = broker.dispatch_capture(&env_1).expect("dispatch src-1");
    assert!(rep_1.len() <= WORLD_MAX_REPLY_BYTES);
    let rep_1_json: serde_json::Value = serde_json::from_str(&rep_1).expect("json");
    assert_eq!(rep_1_json["ready"], true, "{rep_1_json}");
    assert_eq!(
        rep_1_json["diagnostics"].as_array().map(Vec::len),
        Some(0),
        "expected non-held admitted windows: {rep_1_json}"
    );
    assert_eq!(
        rep_1_json["scopes"][0]["auth"], "controlled",
        "expected controlled scope: {rep_1_json}"
    );
    assert_eq!(
        rep_1_json["outputs"][0]["hold"], "",
        "expected non-held output: {rep_1_json}"
    );
    assert_eq!(
        rep_1_json["presentation"]["pager"][0]["workspaces"][0]["occupied"], true,
        "expected admitted windows occupying workspace: {rep_1_json}"
    );

    // Exact replay returns identical bytes.
    assert_eq!(
        broker.dispatch_capture(&env_1).expect("replay src-1"),
        rep_1
    );
    // Changed bytes for remembered source refuse as source-reused.
    let env_1_changed = env_1.replacen("\"t1-0000-", "\"t1-diff-", 1);
    let reused_json: serde_json::Value =
        serde_json::from_str(&broker.dispatch_capture(&env_1_changed).expect("reused"))
            .expect("json");
    assert_eq!(reused_json["kind"], "source-reused");

    // Pre-sequencing malformed gesture rejection with queued work:
    // remembers bound rejection without advancing source_floor or draining.
    let q_pre = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c-pre\",\"clientCmd\":\"1\",\
        \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
    );
    let q_pre_rep: serde_json::Value =
        serde_json::from_str(&broker.queue_command(":1.41", &q_pre).expect("queue pre"))
            .expect("json");
    assert_eq!(q_pre_rep["outcome"], "queued");
    assert_eq!(broker.pending.len(), 1);

    let mut bad_gesture_env = build_large_envelope("src-bad", 2, "tbad");
    bad_gesture_env =
        bad_gesture_env.replacen("\"nativeGesture\":null", "\"nativeGesture\":{\"bad\":1}", 1);
    let bad_rep = broker
        .dispatch_capture(&bad_gesture_env)
        .expect("bad gesture rejection");
    let bad_json: serde_json::Value = serde_json::from_str(&bad_rep).expect("json");
    assert_eq!(bad_json["outcome"], "rejected");
    assert_eq!(broker.pending.len(), 1);
    assert_eq!(
        broker
            .dispatch_capture(&bad_gesture_env)
            .expect("bad gesture replay"),
        bad_rep
    );
    assert_eq!(broker.pending.len(), 1);
    assert_eq!(broker.source_floor, 1);

    // Fill past 32 MiB using actual accepted bound captures (count << 1024).
    let mut last_seq = 2;
    let mut last_env = String::new();
    let mut last_rep = String::new();
    while broker.responses.contains_key("src-1") {
        last_seq += 1;
        assert!(
            last_seq <= 40,
            "expected byte-induced eviction within 40 captures, len={}, bytes={}",
            broker.responses.len(),
            broker.response_bytes
        );
        let src = format!("src-{last_seq}");
        let env = build_large_envelope(&src, last_seq, "fill");
        let rep = broker.dispatch_capture(&env).expect("fill dispatch");
        let rep_json: serde_json::Value = serde_json::from_str(&rep).expect("fill json");
        assert_eq!(rep_json["ready"], true, "fill must be accepted: {rep_json}");
        last_env = env;
        last_rep = rep;
    }
    assert!(broker.pending.is_empty());
    assert!(broker.responses.len() < MAX_REMEMBERED_SOURCES);
    assert!(broker.response_bytes <= MAX_REMEMBERED_RESPONSE_BYTES);
    let exact_sum: usize = broker
        .responses
        .values()
        .map(|response| response.request.len() + response.reply.len())
        .sum();
    assert_eq!(broker.response_bytes, exact_sum);

    // Queue one command: evicted src-1 refuses as stale-source and does not
    // drain; retained last source replays identically and does not drain;
    // fresh source drains the command once only.
    let q_req = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"1\",\
        \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
    );
    let q_rep: serde_json::Value =
        serde_json::from_str(&broker.queue_command(":1.42", &q_req).expect("queue")).expect("json");
    assert_eq!(q_rep["outcome"], "queued");
    assert_eq!(broker.pending.len(), 1);

    let stale_evicted: serde_json::Value =
        serde_json::from_str(&broker.dispatch_capture(&env_1).expect("evicted stale"))
            .expect("json");
    assert_eq!(stale_evicted["kind"], "stale-source");
    assert_eq!(broker.pending.len(), 1);

    assert_eq!(
        broker.dispatch_capture(&last_env).expect("retained replay"),
        last_rep
    );
    assert_eq!(broker.pending.len(), 1);

    let fresh_seq = last_seq + 1;
    let fresh_env = build_large_envelope(&format!("src-{fresh_seq}"), fresh_seq, "fresh");
    let fresh_rep: serde_json::Value =
        serde_json::from_str(&broker.dispatch_capture(&fresh_env).expect("fresh drain"))
            .expect("json");
    assert_eq!(fresh_rep["ready"], true, "{fresh_rep}");
    assert!(broker.pending.is_empty());

    // Non-retainable pair (> MAX_REMEMBERED_RESPONSE_BYTES) is never copied
    // or retained and does not evict existing entries.
    let count_before = broker.responses.len();
    let bytes_before = broker.response_bytes;
    let oversized_bound = "x".repeat(MAX_REMEMBERED_RESPONSE_BYTES + 1);
    broker.remember_response(
        "non-retainable",
        b"req",
        &oversized_bound,
        &BrokerCallSummary::new(
            BrokerRoute::Capture,
            BrokerOutcome::Accepted,
            broker.generation_token.clone(),
        ),
    );
    assert!(!broker.responses.contains_key("non-retainable"));
    assert_eq!(broker.responses.len(), count_before);
    assert_eq!(broker.response_bytes, bytes_before);

    // Reset with broker generation clears count, order, bytes, and floor.
    let _hs2 = broker
        .discover_connection(&handshake_message("byte-cap-adapter-2", "hs-2"))
        .expect("handshake reset");
    assert!(broker.responses.is_empty());
    assert!(broker.response_order.is_empty());
    assert_eq!(broker.response_bytes, 0);
    assert_eq!(broker.source_floor, 0);
}

#[test]
fn b6_strict_ingress_rejects_duplicates_and_preserves_precedence() {
    let mut broker = WorldBroker::new();
    let _ = broker
        .discover_connection(&handshake_message("b6-adapter", "hs-1"))
        .expect("handshake");
    let _ = broker
        .discover_connection(&settings_message(
            "b6-adapter",
            broker.generation(),
            "set-1",
        ))
        .expect("settings");
    let generation = broker.generation().to_owned();
    let stale_gen = "stale-gen-0";

    let rejection_kind = |res: Result<String, BrokerError>| -> String {
        let body = res.expect("in-band reply");
        let v: serde_json::Value = serde_json::from_str(&body).expect("json");
        assert_eq!(v["outcome"], "rejected", "{v}");
        v["kind"].as_str().expect("kind").to_owned()
    };

    // Top-level duplicates on all 4 endpoints (duplicate beats version/gen/fields).
    let dup_queue = format!(
        "{{\"v\":3,\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\
          \"clientCmd\":\"1\",\"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
    );
    assert_eq!(
        rejection_kind(broker.queue_command(":1.42", &dup_queue)),
        "malformed"
    );
    let dup_take = format!(
        "{{\"v\":3,\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\"}}"
    );
    assert_eq!(
        rejection_kind(broker.take_result(":1.42", &dup_take)),
        "malformed"
    );
    let dup_wait = format!(
        "{{\"v\":3,\"v\":4,\"gen\":\"{generation}\",\"adapter\":\"b6-adapter\",\
          \"nonce\":\"w-1\",\"cursor\":\"0\"}}"
    );
    assert_eq!(
        parse_wait_request(&dup_wait).expect_err("dup wait").0,
        "malformed"
    );
    let dup_read = r#"{"v":3,"v":4,"req":"r-1"}"#;
    assert_eq!(
        rejection_kind(broker.read_presentation(dup_read)),
        "malformed"
    );

    // Nested and escaped-equivalent keys on Queue.
    let nested_dup = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\",\
          \"command\":{{\"op\":\"select-numbered\",\"op\":\"focus\",\"out\":null,\"index\":1}}}}"
    );
    assert_eq!(
        rejection_kind(broker.queue_command(":1.42", &nested_dup)),
        "malformed"
    );
    let deep_dup = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\",\
          \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1,\
          \"extra\":[{{\"k\":1,\"k\":2}}]}}}}"
    );
    assert_eq!(
        rejection_kind(broker.queue_command(":1.42", &deep_dup)),
        "malformed"
    );
    let escaped_top = format!(
        "{{\"v\":4,\"\\u0076\":3,\"gen\":\"{generation}\",\"client\":\"panel-1\",\
          \"clientCmd\":\"1\",\"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
    );
    assert_eq!(
        rejection_kind(broker.queue_command(":1.42", &escaped_top)),
        "malformed"
    );
    let escaped_nested = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\",\
          \"command\":{{\"op\":\"select-numbered\",\"\\u006fp\":\"focus\",\"out\":null,\"index\":1}}}}"
    );
    assert_eq!(
        rejection_kind(broker.queue_command(":1.42", &escaped_nested)),
        "malformed"
    );

    // Mixed precedence: oversize > auth > malformed(dup) > keys > version > field-values > gen > command-semantics.
    let oversize = format!(
        "{{\"v\":4,\"v\":3,\"pad\":\"{}\"}}",
        "x".repeat(WORLD_MAX_REQUEST_BYTES)
    );
    assert!(matches!(
        broker.queue_command("", &oversize),
        Err(BrokerError::Oversized)
    ));
    assert!(matches!(
        broker.take_result("", &oversize),
        Err(BrokerError::Oversized)
    ));
    assert!(matches!(
        broker.read_presentation(&oversize),
        Err(BrokerError::Oversized)
    ));

    assert_eq!(
        rejection_kind(broker.queue_command("", &dup_queue)),
        "unauthorized"
    );
    assert_eq!(
        rejection_kind(broker.take_result("", &dup_take)),
        "unauthorized"
    );

    // Duplicate beats unknown-field, unsupported-version, bad values, stale gen, bad command.
    let dup_mixed = format!(
        "{{\"v\":3,\"v\":9,\"extra\":1,\"gen\":\"{stale_gen}\",\"client\":\"\",\
          \"clientCmd\":\"01\",\"command\":{{\"op\":\"bogus\"}}}}"
    );
    assert_eq!(
        rejection_kind(broker.queue_command(":1.42", &dup_mixed)),
        "malformed"
    );
    // Unknown-field beats unsupported-version.
    let unknown_vs_ver = format!(
        "{{\"v\":3,\"extra\":1,\"gen\":\"{stale_gen}\",\"client\":\"\",\"clientCmd\":\"01\"}}"
    );
    assert_eq!(
        rejection_kind(broker.take_result(":1.42", &unknown_vs_ver)),
        "unknown-field"
    );
    assert_eq!(
        rejection_kind(broker.read_presentation(r#"{"v":3,"extra":1,"req":""}"#)),
        "unknown-field"
    );
    // Unsupported-version beats bad field-values and stale gen.
    let ver_vs_val = format!(
        "{{\"v\":3,\"gen\":\"{stale_gen}\",\"client\":\"\",\"clientCmd\":\"01\",\
          \"command\":{{\"op\":\"bogus\"}}}}"
    );
    assert_eq!(
        rejection_kind(broker.queue_command(":1.42", &ver_vs_val)),
        "unsupported-version"
    );
    assert_eq!(
        parse_wait_request(&format!(
            "{{\"v\":3,\"gen\":\"{stale_gen}\",\"adapter\":\"\",\"nonce\":\"\",\"cursor\":\"01\"}}"
        ))
        .expect_err("ver beats val")
        .0,
        "unsupported-version"
    );
    // Bad field-value beats stale gen.
    let val_vs_gen = format!(
        "{{\"v\":4,\"gen\":\"{stale_gen}\",\"client\":\"panel-1\",\"clientCmd\":\"01\",\
          \"command\":{{\"op\":\"bogus\"}}}}"
    );
    assert_eq!(
        rejection_kind(broker.queue_command(":1.42", &val_vs_gen)),
        "unknown-value"
    );
    assert_eq!(
        parse_wait_request(&format!(
            "{{\"v\":4,\"gen\":\"{stale_gen}\",\"adapter\":\"b6-adapter\",\"nonce\":\"w-1\",\"cursor\":\"01\"}}"
        ))
        .expect_err("val beats gen")
        .0,
        "unknown-value"
    );
    assert_eq!(
        rejection_kind(broker.read_presentation(r#"{"v":4,"req":""}"#)),
        "unknown-value"
    );
    // Serving generation beats command semantics.
    let gen_vs_sem = format!(
        "{{\"v\":4,\"gen\":\"{stale_gen}\",\"client\":\"panel-1\",\"clientCmd\":\"1\",\
          \"command\":{{\"op\":\"bogus\"}}}}"
    );
    assert_eq!(
        rejection_kind(broker.queue_command(":1.42", &gen_vs_sem)),
        "generation-mismatch"
    );
    // Valid gen + bad command semantics -> snapshot-invalid.
    let bad_sem = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\",\
          \"command\":{{\"op\":\"bogus\"}}}}"
    );
    assert_eq!(
        rejection_kind(broker.queue_command(":1.42", &bad_sem)),
        "snapshot-invalid"
    );

    // No queue/highwater/presentation progress from all those refusals.
    assert!(broker.pending.is_empty());
    assert!(broker.highwater.is_empty());
    assert_eq!(
        rejection_kind(broker.read_presentation(r#"{"v":4,"req":"r-pre"}"#)),
        "not-ready"
    );

    // Clean valid controls: queue, capture drain, take refusal does not consume, then valid take & read.
    let valid_queue = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\",\
          \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
    );
    let q_rep: serde_json::Value = serde_json::from_str(
        &broker
            .queue_command(":1.42", &valid_queue)
            .expect("queue ok"),
    )
    .expect("json");
    assert_eq!(q_rep["outcome"], "queued");
    assert_eq!(q_rep["globalCmd"], "1");

    let valid_wait = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"adapter\":\"b6-adapter\",\
          \"nonce\":\"w-ok\",\"cursor\":\"0\"}}"
    );
    assert!(parse_wait_request(&valid_wait).is_ok());

    let cap_env = format!(
        "{{\"v\":4,\"adapter\":\"b6-adapter\",\"gen\":\"{generation}\",\
          \"source\":\"src-1\",\"sourceSeq\":\"1\",\"nativeInvalid\":\"1\",\
          \"report\":{{\"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
          \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
          \"identity\":{{\"manufacturer\":null,\"model\":null,\"serial\":null,\"connector\":null}}}}],\
          \"windows\":[],\"closed\":[],\"native\":[],\"focused\":\"\",\"foregroundKnown\":false,\
          \"complete\":true,\"gesture\":false,\"cursor\":null,\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\
          \"actionCached\":null,\"actionOutputs\":[\"DP-1\"],\
          \"presentation\":{{\"foreground\":\"\",\"minimized\":false,\"maximized\":false,\
          \"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\"frame\":null,\
          \"chordHeld\":false,\"moveWindow\":\"\",\"pagerOrder\":[],\"pagerFrames\":[],\
          \"witness\":null,\"foregroundOut\":null}},\
          \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\"rendererInput\":null}}}}"
    );
    let cap_rep: serde_json::Value =
        serde_json::from_str(&broker.dispatch_capture(&cap_env).expect("capture")).expect("json");
    assert_eq!(cap_rep["ready"], true, "{cap_rep}");

    // Refused Takes must not consume the settled result.
    assert_eq!(
        rejection_kind(broker.take_result(":1.42", &dup_take)),
        "malformed"
    );
    let valid_take =
        format!("{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\"}}");
    let take_rep: serde_json::Value =
        serde_json::from_str(&broker.take_result(":1.42", &valid_take).expect("take ok"))
            .expect("json");
    assert_eq!(take_rep["outcome"], "ready");

    // Refused Read must not disturb presentation.
    assert_eq!(
        rejection_kind(broker.read_presentation(dup_read)),
        "malformed"
    );
    let read_rep: serde_json::Value = serde_json::from_str(
        &broker
            .read_presentation(r#"{"v":4,"req":"r-ok"}"#)
            .expect("read ok"),
    )
    .expect("json");
    assert_eq!(read_rep["outcome"], "presentation");
    assert_eq!(read_rep["rev"], "1");
}

#[test]
fn queued_entry_proof_parks_carried_and_stale_proof_refuses_on_drain() {
    let (mut broker, adapter, generation) = bound_test_broker();
    broker
        .dispatch_capture(&bound_capture_env(adapter, &generation, 1, "[]"))
        .expect("seed capture");
    assert!(broker.engine.is_ready(), "seed must reach readiness");
    let sender = ":1.42";
    let queue = |broker: &mut WorldBroker, client_cmd: &str, body: &str| {
        let req = format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"{client_cmd}\",{body}}}"
        );
        broker.queue_command(sender, &req)
    };

    // Malformed sibling proofs and a proof inside the command payload
    // refuse at park time; nothing parks.
    for (client_cmd, body) in [
        (
            "1",
            "\"command\":{\"op\":\"focus\",\"win\":\"win-b\"},\"rendererInput\":null",
        ),
        (
            "2",
            "\"command\":{\"op\":\"focus\",\"win\":\"win-b\"},\"rendererInput\":{\"rev\":\"1\",\"target\":{\"kind\":\"workspace\",\"out\":\"DP-1\",\"ws\":\"ws-a\"},\"bogus\":1}",
        ),
        (
            "3",
            "\"command\":{\"op\":\"focus\",\"win\":\"win-b\",\"rendererInput\":{\"rev\":\"1\",\"target\":{\"kind\":\"workspace\",\"out\":\"DP-1\",\"ws\":\"ws-a\"}}}",
        ),
    ] {
        let refused: serde_json::Value =
            serde_json::from_str(&queue(&mut broker, client_cmd, body).expect("in-band refusal"))
                .expect("refusal JSON");
        assert_eq!(
            refused["outcome"], "rejected",
            "bad queued proof refuses: {body}"
        );
        assert_eq!(refused["kind"], "snapshot-invalid", "{body}");
        assert_eq!(refused["message"], "command-invalid", "{body}");
        assert!(broker.pending.is_empty(), "nothing parks: {body}");
    }

    // A valid-shaped sibling proof parks carried on the queued entry.
    let parked: serde_json::Value = serde_json::from_str(
        &queue(
            &mut broker,
            "4",
            "\"command\":{\"op\":\"focus\",\"win\":\"win-b\"},\"rendererInput\":{\"rev\":\"999999999\",\"target\":{\"kind\":\"window\",\"out\":\"DP-1\",\"ws\":\"ws-a\",\"win\":\"win-a\"}}",
        )
        .expect("valid queued proof parks"),
    )
    .expect("queue reply JSON");
    assert_eq!(parked["outcome"], "queued");
    assert_eq!(broker.pending.len(), 1);
    let proof = broker.pending[0]
        .renderer_input
        .clone()
        .expect("proof carried on queued entry");
    assert_eq!(proof.rev, 999_999_999);

    // The next capture drains the parked queue; the future-revision proof
    // refuses in core and the requester take reports exactly that.
    broker
        .dispatch_capture(&bound_capture_env(adapter, &generation, 2, "[]"))
        .expect("drain capture");
    assert!(broker.pending.is_empty(), "capture drains parked queue");
    let take_req =
        format!("{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"4\"}}");
    let taken: serde_json::Value =
        serde_json::from_str(&broker.take_result(sender, &take_req).expect("take"))
            .expect("take JSON");
    assert_eq!(taken["outcome"], "failed");
    assert_eq!(taken["kind"], "stale-render-target");
}
