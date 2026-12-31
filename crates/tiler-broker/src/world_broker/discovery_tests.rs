#[test]
fn handshake_binds_producer_lifetime_without_broker_incarnation() {
    let mut broker = WorldBroker::new();
    let reply: serde_json::Value = serde_json::from_str(
        &broker
            .discover_connection(&handshake_message("lifetime-a", "req-0"))
            .expect("handshake routes"),
    )
    .expect("handshake reply is JSON");
    assert_eq!(reply["adapter"], "lifetime-a");
    assert_eq!(reply["req"], "req-0");
    assert_eq!(reply["ready"], false);
    let generation = reply["gen"].as_str().expect("generation").to_owned();
    assert!(!generation.is_empty());
    assert_eq!(broker.generation(), generation.as_str());
    // No broker incarnation exists: the reply adapter is the producer
    // lifetime, and a second lifetime binds a fresh generation.
    let reply_b: serde_json::Value = serde_json::from_str(
        &broker
            .discover_connection(&handshake_message("lifetime-b", "req-1"))
            .expect("handshake routes"),
    )
    .expect("handshake reply is JSON");
    assert_eq!(reply_b["adapter"], "lifetime-b");
    let generation_b = reply_b["gen"].as_str().expect("generation").to_owned();
    assert_ne!(generation_b, generation);
    assert_eq!(broker.generation(), generation_b.as_str());
    // Settings dispatch through the same route without resetting.
    let settings: serde_json::Value = serde_json::from_str(
        &broker
            .discover_connection(&settings_message("lifetime-b", &generation_b, "req-2"))
            .expect("settings routes"),
    )
    .expect("settings reply is JSON");
    assert_eq!(settings["adapter"], "lifetime-b");
    assert_eq!(
        settings["gen"],
        serde_json::Value::String(generation_b.clone())
    );
    assert_eq!(broker.generation(), generation_b.as_str());
}

#[test]
fn initial_handshake_drops_prebinding_queue_state() {
    let mut broker = WorldBroker::new();
    let generation = broker.generation().to_owned();
    let queue = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\",\
          \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
    );
    let filed: serde_json::Value =
        serde_json::from_str(&broker.queue_command(":1.42", &queue).expect("in-band"))
            .expect("JSON");
    assert_eq!(filed["outcome"], "queued");
    broker
        .discover_connection(&handshake_message("lifetime-a", "req-0"))
        .expect("handshake routes");
    assert_eq!(broker.generation(), generation);
    assert!(broker.pending.is_empty());
    assert!(broker.highwater.is_empty());
    assert_eq!(broker.next_command_seq, 1);
    assert_eq!(broker.capture_lifetime.as_deref(), Some("lifetime-a"));
}

#[test]
fn repeat_handshake_resets_broker_state() {
    let mut broker = WorldBroker::new();
    let reply: serde_json::Value = serde_json::from_str(
        &broker
            .discover_connection(&handshake_message("lifetime-a", "req-0"))
            .expect("handshake routes"),
    )
    .expect("handshake reply is JSON");
    let gen_a = reply["gen"].as_str().expect("gen").to_owned();
    let queue = format!(
        "{{\"v\":4,\"gen\":\"{gen_a}\",\"client\":\"panel-1\",\"clientCmd\":\"1\",\
          \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
    );
    let filed: serde_json::Value =
        serde_json::from_str(&broker.queue_command(":1.42", &queue).expect("in-band"))
            .expect("JSON");
    assert_eq!(filed["outcome"], "queued");
    // Every handshake reaches core and starts fresh: repeating the same
    // lifetime resets onto a new generation and drops queued state.
    let reply2: serde_json::Value = serde_json::from_str(
        &broker
            .discover_connection(&handshake_message("lifetime-a", "req-1"))
            .expect("handshake routes"),
    )
    .expect("handshake reply is JSON");
    let gen_b = reply2["gen"].as_str().expect("gen").to_owned();
    assert_ne!(gen_b, gen_a);
    let take =
        format!("{{\"v\":4,\"gen\":\"{gen_b}\",\"client\":\"panel-1\",\"clientCmd\":\"1\"}}");
    let dropped: serde_json::Value =
        serde_json::from_str(&broker.take_result(":1.42", &take).expect("in-band")).expect("JSON");
    assert_eq!(dropped["outcome"], "rejected");
    assert_eq!(dropped["kind"], "unknown-command");
}

#[test]
fn stale_generation_wait_refuses_before_identity_after_reset() {
    let mut broker = WorldBroker::new();
    let reply: serde_json::Value = serde_json::from_str(
        &broker
            .discover_connection(&handshake_message("lifetime-a", "req-0"))
            .expect("handshake routes"),
    )
    .expect("handshake reply is JSON");
    let gen_a = reply["gen"].as_str().expect("gen").to_owned();
    let _ = broker
        .discover_connection(&handshake_message("lifetime-b", "req-1"))
        .expect("handshake routes");
    // Stale generation answers mismatch before producer identity: the
    // lifetime is also unknown under the fresh binding, but generation
    // binds first.
    let err = broker
        .wait_immediate("lifetime-a", &gen_a, 0)
        .expect_err("stale refuses");
    let parsed: serde_json::Value = serde_json::from_str(&err).expect("JSON");
    assert_eq!(parsed["outcome"], "rejected");
    assert_eq!(parsed["kind"], "generation-mismatch");
}

#[test]
fn canonical_u64_mirrors_the_codec_gate() {
    assert!(is_canonical_u64("0"));
    assert!(is_canonical_u64("7"));
    assert!(is_canonical_u64("18446744073709551615"));
    for bad in [
        "",
        "00",
        "01",
        "-1",
        "1.0",
        "18446744073709551616",
        " 1",
        "1 ",
    ] {
        assert!(!is_canonical_u64(bad), "{bad}");
    }
    assert!(!is_canonical_u64("1".repeat(21).as_str()));
}

#[test]
fn capture_envelope_rejects_broker_keys_and_legacy_versions() {
    let inner = r#"{"v":4,"obs":"1"}"#;
    let with_owner = format!(
        r#"{{"v":4,"adapter":"a-1","gen":"w-1","source":"src-1","sourceSeq":"1","nativeInvalid":"3","report":{inner}}}"#
    );
    // `obs` inside the report is broker-owned, but the outer envelope
    // parsed, so the rejection still binds the source watermark.
    let failure = parse_capture_envelope(&with_owner).expect_err("broker keys refuse");
    assert_eq!(failure.kind, "unknown-field");
    assert_eq!(failure.message, "request contains an unknown field");
    assert_eq!(failure.source, "src-1");
    assert_eq!(failure.native_invalid, 3);
    let v1 = r#"{"v":1,"adapter":"a","gen":"w-1","source":"src-1","sourceSeq":"1","nativeInvalid":"3","report":{"v":1}}"#;
    let failure = parse_capture_envelope(v1).expect_err("v1 refuses");
    assert_eq!(failure.kind, "unsupported-version");
    assert_eq!(failure.source, "");
    let v2 = r#"{"v":2,"adapter":"a","gen":"w-1","source":"src-1","sourceSeq":"1","nativeInvalid":"3","report":{"v":2}}"#;
    let failure = parse_capture_envelope(v2).expect_err("v2 refuses after v4 cutover");
    assert_eq!(failure.kind, "unsupported-version");
    assert_eq!(failure.source, "");
    let bad_watermark = r#"{"v":4,"adapter":"a","gen":"w-1","source":"src-1","sourceSeq":"1","nativeInvalid":"03","report":{"v":4}}"#;
    let failure = parse_capture_envelope(bad_watermark).expect_err("watermark refuses");
    assert_eq!(failure.kind, "unknown-value");
    assert_eq!(failure.source, "");
    // The per-lifetime source sequence is mandatory and canonical: a
    // missing, non-canonical, or overflowing sequence refuses as a
    // value, never as a match.
    let no_seq = r#"{"v":4,"adapter":"a","gen":"w-1","source":"src-1","nativeInvalid":"3","report":{"v":4}}"#;
    assert_eq!(
        parse_capture_envelope(no_seq)
            .expect_err("sourceSeq required")
            .kind,
        "malformed"
    );
    let bad_seq = r#"{"v":4,"adapter":"a","gen":"w-1","source":"src-1","sourceSeq":"01","nativeInvalid":"3","report":{"v":4}}"#;
    assert_eq!(
        parse_capture_envelope(bad_seq)
            .expect_err("sequence canonical")
            .kind,
        "unknown-value"
    );
    // Generation and adapter are mandatory envelope bindings now.
    let no_gen = r#"{"v":4,"adapter":"a","source":"src-1","sourceSeq":"1","nativeInvalid":"3","report":{"v":4}}"#;
    assert_eq!(
        parse_capture_envelope(no_gen)
            .expect_err("gen required")
            .kind,
        "malformed"
    );
    let no_adapter = r#"{"v":4,"gen":"w-1","source":"src-1","sourceSeq":"1","nativeInvalid":"3","report":{"v":4}}"#;
    assert_eq!(
        parse_capture_envelope(no_adapter)
            .expect_err("adapter required")
            .kind,
        "malformed"
    );
}

#[test]
fn capture_envelope_rejects_duplicate_outer_and_nested_keys() {
    let dup_outer = r#"{"v":1,"v":4,"adapter":"a","gen":"w-1","source":"src-1","sourceSeq":"1","nativeInvalid":"3","report":{"v":4}}"#;
    let failure = parse_capture_envelope(dup_outer).expect_err("duplicate outer key refuses");
    assert_eq!(failure.kind, "malformed");
    assert_eq!(failure.source, "");
    assert_eq!(failure.native_invalid, 0);

    let dup_report = r#"{"v":4,"adapter":"a","gen":"w-1","source":"src-1","sourceSeq":"1","nativeInvalid":"3","report":{"v":1,"v":4}}"#;
    let failure = parse_capture_envelope(dup_report).expect_err("duplicate report key refuses");
    assert_eq!(failure.kind, "malformed");
    assert_eq!(failure.source, "");
    assert_eq!(failure.native_invalid, 0);

    let dup_nested = r#"{"v":4,"adapter":"a","gen":"w-1","source":"src-1","sourceSeq":"1","nativeInvalid":"3","report":{"v":4,"nested":{"k":1,"k":2}}}"#;
    let failure = parse_capture_envelope(dup_nested).expect_err("duplicate nested key refuses");
    assert_eq!(failure.kind, "malformed");
    assert_eq!(failure.source, "");
    assert_eq!(failure.native_invalid, 0);
}

#[test]
fn capture_envelope_facts_only_and_version_precedence() {
    // Wrong outer v fails first as blind unsupported-version even if
    // report carries nested v or broker-owned stamps.
    for bad_outer in [
        r#"{"v":3,"adapter":"a-1","gen":"w-1","source":"src-1","sourceSeq":"1","nativeInvalid":"3","report":{"v":4,"obs":"1"}}"#,
        r#"{"v":null,"adapter":"a-1","gen":"w-1","source":"src-1","sourceSeq":"1","nativeInvalid":"3","report":{}}"#,
    ] {
        let failure = parse_capture_envelope(bad_outer).expect_err("bad outer v refuses");
        assert_eq!(failure.kind, "unsupported-version");
        assert_eq!(failure.source, "");
        assert_eq!(failure.native_invalid, 0);
    }

    // Valid outer fields/watermark: nested v (even 4 or null) is a bound unknown-field.
    for inner in [r#"{"v":4}"#, r#"{"v":null}"#, r#"{"v":3}"#] {
        let env = format!(
            r#"{{"v":4,"adapter":"a-1","gen":"w-1","source":"src-1","sourceSeq":"1","nativeInvalid":"3","report":{inner}}}"#
        );
        let failure = parse_capture_envelope(&env).expect_err("nested v refuses");
        assert_eq!(failure.kind, "unknown-field");
        assert_eq!(failure.message, "request contains an unknown field");
        assert_eq!(failure.source, "src-1");
        assert_eq!(failure.native_invalid, 3);
    }

    // Each broker-owned stamp key inside report is a bound unknown-field.
    for key in BROKER_KEYS {
        let env = format!(
            r#"{{"v":4,"adapter":"a-1","gen":"w-1","source":"src-1","sourceSeq":"1","nativeInvalid":"3","report":{{"{key}":null}}}}"#
        );
        let failure = parse_capture_envelope(&env).expect_err("broker key refuses");
        assert_eq!(failure.kind, "unknown-field");
        assert_eq!(failure.message, "request contains an unknown field");
        assert_eq!(failure.source, "src-1");
        assert_eq!(failure.native_invalid, 3);
    }

    // Nested v combined with broker-owned stamps is the same bound unknown-field.
    let combo = r#"{"v":4,"adapter":"a-1","gen":"w-1","source":"src-1","sourceSeq":"1","nativeInvalid":"3","report":{"v":4,"cmdSeq":null,"command":null,"obs":"1"}}"#;
    let failure = parse_capture_envelope(combo).expect_err("nested v + stamps refuses");
    assert_eq!(failure.kind, "unknown-field");
    assert_eq!(failure.message, "request contains an unknown field");
    assert_eq!(failure.source, "src-1");
    assert_eq!(failure.native_invalid, 3);

    // Facts-only capture succeeds through parse_capture_envelope and real v4 dispatch.
    let (mut broker, adapter, generation) = bound_test_broker();
    let facts_inner = r#"{"screens":[{"out":"DP-1","full":[0,0,1920,1080],"work":[0,0,1920,1040],"complete":true,"scale":1,"identity":{"manufacturer":null,"model":null,"serial":null,"connector":null}}],"windows":[],"closed":[],"native":[],"focused":"","foregroundKnown":true,"complete":true,"gesture":false,"cursor":null,"pointerActivity":null,"warpSpent":null,"actionForeground":null,"actionCached":null,"actionOutputs":["DP-1"],"presentation":{"foreground":"","minimized":false,"maximized":false,"fullscreen":false,"hostHidden":false,"hiddenWorkspace":false,"frame":null,"chordHeld":false,"moveWindow":"","pagerOrder":[],"pagerFrames":[],"witness":null,"foregroundOut":null},"intentRecords":[],"propertyAttempts":[],"focusFeedback":[],"focusChanges":null,"rendererInput":null,"gestureIngress":null,"nativeGesture":null,"cursorWindow":null,"nativeInvalidWitness":null}"#;
    let env = format!(
        r#"{{"v":4,"adapter":"{adapter}","gen":"{generation}","source":"src-facts-1","sourceSeq":"1","nativeInvalid":"1","report":{facts_inner}}}"#
    );
    let parsed = parse_capture_envelope(&env).expect("facts-only envelope parses");
    assert!(!parsed.inner.contains_key("v"));
    let reply = broker
        .dispatch_capture(&env)
        .expect("facts-only capture dispatches");
    let reply_json: serde_json::Value = serde_json::from_str(&reply).expect("valid json");
    assert_eq!(reply_json["v"], 4);
    assert_eq!(reply_json["source"], "src-facts-1");
    assert_eq!(reply_json["nativeInvalid"], "1");
    assert_eq!(reply_json["req"], "src-facts-1");
    assert!(
        reply_json.get("error").is_none(),
        "unexpected error: {reply}"
    );
}

#[test]
fn settings_reply_overflow_within_request_bound_refuses_without_mutating_readiness_or_layout() {
    let mut broker = WorldBroker::new();
    let adapter = "a";
    let hs = format!(
        "{{\"type\":\"handshake\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"h\",\
          \"applicationIdentity\":{{\"appId\":null,\"executable\":\"/usr/bin/kwin\",\"processId\":\"pid-own-1\"}},\
          \"capabilities\":{{\"hostOwned\":false,\"equalCount\":false,\"sharedNativeRoster\":false,\"birthClear\":false,\
          \"nativeSelectorScope\":\"per-output\",\"windowSuppression\":false,\"maximize\":true,\"fullscreen\":true,\
          \"nativeSticky\":true,\"above\":false,\"warp\":false,\"tiledFloatTransfer\":false,\"unavailableFacts\":[],\"detachedFullscreenView\":false,\"nonOverlayPager\":false,\"nativeDynamicRoster\":false,\"stateNeutralSuppression\":false,\"levelTriggeredVisibility\":false,\"clearFocus\":false,\"attachedModalDialogs\":false}}}}"
    );
    let hs_reply: serde_json::Value =
        serde_json::from_str(&broker.discover_connection(&hs).expect("handshake succeeds"))
            .expect("handshake json");
    let generation = hs_reply["gen"].as_str().expect("gen").to_owned();

    // 105,000 6-char unknown keys (~1.16 MiB request, < WORLD_MAX_REQUEST_BYTES) expand to ~4.20 MiB (> WORLD_MAX_REPLY_BYTES).
    let overflow_keys = 105_000;

    // 1. Before readiness: overflowing rev 0 refuses as Oversized without mutating readiness or layout.
    let overflow_rev0 = build_overflow_settings_request(
        adapter,
        &generation,
        "s0",
        "0",
        overflow_keys,
        &[
            ("gap", "17"),
            ("predicate", "\"either-axis-fixed\""),
            ("freshPlacement", "\"focused-output-last-focused\""),
        ],
    );
    assert!(overflow_rev0.len() <= WORLD_MAX_REQUEST_BYTES);
    assert_eq!(
        broker
            .discover_connection(&overflow_rev0)
            .expect_err("overflowing rev 0 must fail as Oversized"),
        BrokerError::Oversized
    );
    assert_eq!(
        broker.engine.settings().fixed_size_predicate,
        tiler_core::size_hints::FixedSizePredicate::BothAxes
    );
    assert_eq!(
        broker.engine.settings().fresh_placement,
        tiler_core::cursor_targeting::FreshPlacement::ActiveOutputMru
    );

    let fixed_width_report = |win: &str| {
        format!(
            "{{\"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
            \"identity\":{{\"manufacturer\":\"Synthetic\",\"model\":\"Panel\",\"serial\":\"s-1\",\"connector\":\"DP-1\"}}}}],\
            \"windows\":[{{\"win\":\"{win}\",\"out\":\"DP-1\",\"rect\":[0,0,400,400],\"minimized\":false,\"maximized\":false,\"fullscreen\":false,\"sticky\":false,\
            \"hints\":{{\"minW\":400,\"minH\":100,\"maxW\":400,\"maxH\":900}},\"hostHidden\":false,\"privileged\":false,\"managed\":true,\"acceptsInput\":true,\
            \"activationInhibited\":false,\"toolWindow\":false,\"owned\":false,\"transient\":false,\"modal\":false,\"resizable\":true,\"above\":false,\"below\":false,\
            \"owner\":null,\"parent\":null,\"role\":\"normal\",\"appId\":\"org.example.fw\",\"executable\":\"/usr/bin/fw\",\"processId\":\"pid-foreign-1\",\
            \"class\":\"Synthetic\",\"title\":\"FW\",\"type\":\"normal\",\"activationPolicy\":\"regular\",\"layer\":0,\"shellSurface\":false,\"fullscreenOwner\":null,\
            \"fullscreenExitable\":null,\"suppressionAvailable\":false,\"visibility\":{{\"visible\":true,\"suppressionOwned\":false}},\"detachedSurface\":null,\"homeSeed\":null}}],\
            \"closed\":[],\"native\":[],\"focused\":\"{win}\",\"foregroundKnown\":true,\"complete\":true,\"gesture\":false,\"cursor\":[100,100],\
            \"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":\"DP-1\",\"actionCached\":\"DP-1\",\"actionOutputs\":[\"DP-1\"],\"presentation\":{{\"foreground\":\"{win}\",\"minimized\":false,\
            \"maximized\":false,\"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\"frame\":[0,0,400,400],\"chordHeld\":false,\"moveWindow\":\"\",\
            \"pagerOrder\":[\"{win}\"],\"pagerFrames\":[{{\"win\":\"{win}\",\"live\":[0,0,400,400]}}],\"witness\":null,\"foregroundOut\":\"DP-1\"}},\
            \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\"rendererInput\":null,\"gestureIngress\":null,\"nativeGesture\":null,\
            \"cursorWindow\":null,\"nativeInvalidWitness\":null}}"
        )
    };
    let cap_pre: serde_json::Value = serde_json::from_str(
        &broker
            .dispatch_capture(&format!(
                "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\"source\":\"src-1\",\"sourceSeq\":\"1\",\"nativeInvalid\":\"1\",\"report\":{}}}",
                fixed_width_report("win-fw")
            ))
            .expect("capture routes"),
    )
    .expect("json");
    assert!(!broker.engine.is_ready());
    assert_eq!(cap_pre["ready"], false);

    // 2. Fitting rev 0 succeeds and activates readiness + BothAxes predicate.
    let fit_values = |gap: i32, mode: &str, pred: &str, fresh: &str| {
        format!(
            "{{\"gap\":{gap},\"outer\":8,\"defaultTiled\":true,\"mode\":\"{mode}\",\"sameAxis\":\"group-with-neighbor\",\
            \"bornMaximized\":\"tile-on-launch\",\"predicate\":\"{pred}\",\"refill\":\"last-remaining-workspace\",\
            \"switchTarget\":\"active-output\",\"freshPlacement\":\"{fresh}\",\"focusFollowsCursor\":false,\"cursorWarp\":false,\
            \"borderEnabled\":false,\"underlayEnabled\":false,\"borderWidth\":2,\"borderGap\":0,\"borderRadius\":0,\"underlayExtension\":0}}"
        )
    };
    let fit0_req = format!(
        "{{\"type\":\"settings\",\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\"req\":\"s0-fit\",\"rev\":\"0\",\"values\":{}}}",
        fit_values(8, "shared", "both-axes-fixed", "active-output-last-focused")
    );
    let fit0_reply: serde_json::Value =
        serde_json::from_str(&broker.discover_connection(&fit0_req).expect("fit rev 0"))
            .expect("json");
    assert_eq!(fit0_reply["status"], "accepted");
    let cap_ready: serde_json::Value = serde_json::from_str(
        &broker
            .dispatch_capture(&format!(
                "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\"source\":\"src-2\",\"sourceSeq\":\"2\",\"nativeInvalid\":\"2\",\"report\":{}}}",
                fixed_width_report("win-fw")
            ))
            .expect("capture ready"),
    )
    .expect("json");
    assert!(broker.engine.is_ready());
    assert!(cap_ready["windows"][0]["alloc"].is_array());

    // 3. After readiness: overflowing rev 1 refuses without mutating values, revision, or layout;
    //    duplicate/reused rev 0 remain valid, then fitting rev 1 succeeds with restart-required.
    let overflow_rev1 = build_overflow_settings_request(
        adapter,
        &generation,
        "s1",
        "1",
        overflow_keys,
        &[
            ("gap", "24"),
            ("mode", "\"global-unique\""),
            ("predicate", "\"either-axis-fixed\""),
            ("freshPlacement", "\"focused-output-last-focused\""),
        ],
    );
    assert_eq!(
        broker
            .discover_connection(&overflow_rev1)
            .expect_err("overflowing rev 1 must fail as Oversized"),
        BrokerError::Oversized
    );
    assert_eq!(
        broker.engine.settings().fixed_size_predicate,
        tiler_core::size_hints::FixedSizePredicate::BothAxes
    );

    let dup0: serde_json::Value = serde_json::from_str(
        &broker
            .discover_connection(&fit0_req.replace("\"s0-fit\"", "\"s0-dup\""))
            .expect("dup rev 0"),
    )
    .expect("json");
    assert_eq!(dup0["status"], "accepted");
    let reused0: serde_json::Value = serde_json::from_str(
        &broker
            .discover_connection(
                &fit0_req
                    .replace("\"gap\":8", "\"gap\":12")
                    .replace("\"s0-fit\"", "\"s0-reuse\""),
            )
            .expect("reused rev 0"),
    )
    .expect("json");
    assert_eq!(reused0["status"], "revision-reused");

    let fit1_req = format!(
        "{{\"type\":\"settings\",\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\"req\":\"s1-fit\",\"rev\":\"1\",\"values\":{}}}",
        fit_values(
            24,
            "global-unique",
            "either-axis-fixed",
            "focused-output-last-focused"
        )
    );
    let fit1_reply: serde_json::Value =
        serde_json::from_str(&broker.discover_connection(&fit1_req).expect("fit rev 1"))
            .expect("json");
    assert_eq!(fit1_reply["status"], "accepted");
    assert_eq!(
        fit1_reply["diagnostics"],
        serde_json::json!([{"key": "mode", "kind": "restart-required"}])
    );

    let cap_after: serde_json::Value = serde_json::from_str(
        &broker
            .dispatch_capture(&format!(
                "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\"source\":\"src-3\",\"sourceSeq\":\"3\",\"nativeInvalid\":\"3\",\"report\":{}}}",
                fixed_width_report("win-fw-2")
            ))
            .expect("capture after rev 1"),
    )
    .expect("json");
    assert_eq!(cap_after["windows"][0]["floating"], true);

    let stale0: serde_json::Value = serde_json::from_str(
        &broker
            .discover_connection(&fit0_req.replace("\"s0-fit\"", "\"s0-stale\""))
            .expect("stale rev 0"),
    )
    .expect("json");
    assert_eq!(stale0["status"], "stale");
}
