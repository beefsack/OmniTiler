#[test]
fn projection_drops_write_tokens_and_one_shot_lanes() {
    let reply = "{\"v\":4,\"rev\":\"3\",\"obs\":\"2\",\"scopes\":[],\"workspaces\":[],\
        \"outputs\":[],\"windows\":[{\"win\":\"w\",\"frame_op\":\"op-1\",\
        \"alloc\":null}],\"transfers\":[{}],\"effects\":[{}],\"dragPreview\":null,\
        \"operationSettled\":[{}],\"gestureSettled\":null,\"presentation\":{}}";
    let unproven = CarriedPreview::unproven(drag_preview_of(reply));
    let projection: serde_json::Value =
        serde_json::from_str(&project_reply(reply, unproven.as_ref())).expect("JSON");
    let window = &projection["windows"][0];
    assert!(window.get("frame_op").is_none());
    assert_eq!(window["win"], "w");
    for key in [
        "dragPreview",
        "transfers",
        "effects",
        "operationSettled",
        "gestureSettled",
    ] {
        assert!(projection.get(key).is_none(), "{key}");
    }
    assert!(projection["preview"].is_null());
    assert_eq!(projection["rev"], "3");
}

#[test]
fn projection_carries_only_the_trimmed_drop_preview_geometry() {
    let preview = "{\"id\":\"1\",\"rev\":\"7\",\"domainOut\":\"out-1\",\
        \"domainWs\":\"ws-1\",\"sourceOut\":\"out-1\",\"sourceWs\":\"ws-1\",\
        \"rect\":[0,0,396,600],\"hover\":null,\"win\":\"win-a\"}";
    let reply = format!(
        "{{\"v\":4,\"rev\":\"3\",\"obs\":\"2\",\"scopes\":[],\"workspaces\":[],\
        \"outputs\":[],\"windows\":[],\"transfers\":[],\"effects\":[],\"dragPreview\":{preview},\
        \"operationSettled\":[],\"gestureSettled\":null,\"presentation\":{{}}}}"
    );
    let geometry = drag_preview_of(&reply).expect("drop preview carries");
    // Renderer-only shape: paint geometry plus subject proof, nothing
    // issuer-correlated and no core provenance.
    assert_eq!(
        geometry,
        serde_json::json!({
            "rect": [0, 0, 396, 600],
            "sourceOut": "out-1",
            "sourceWs": "ws-1",
            "win": "win-a",
        })
    );
    for excluded in ["id", "hover", "rev", "domainOut", "domainWs"] {
        assert!(
            geometry.get(excluded).is_none(),
            "provenance field {excluded} never rides the preview"
        );
    }
    // A proven preview binds its producing native gesture; an unproven
    // one rides the same geometry with null producer fields (the
    // renderer hides it, fail closed).
    let assoc = crate::host::kde::GestureAssoc {
        instance: "gesture-1".to_owned(),
        serial: "1".to_owned(),
        core_id: 1,
    };
    let proven = CarriedPreview::proven(Some(geometry.clone()), &assoc).expect("proven carries");
    let projection: serde_json::Value =
        serde_json::from_str(&project_reply(&reply, Some(&proven))).expect("JSON");
    assert_eq!(
        projection["preview"],
        serde_json::json!({
            "rect": [0, 0, 396, 600],
            "sourceOut": "out-1",
            "sourceWs": "ws-1",
            "win": "win-a",
            "producerInstance": "gesture-1",
            "producerSerial": "1",
        })
    );
    let unproven = CarriedPreview::unproven(Some(geometry)).expect("unproven carries geometry");
    let projection: serde_json::Value =
        serde_json::from_str(&project_reply(&reply, Some(&unproven))).expect("JSON");
    assert_eq!(
        projection["preview"],
        serde_json::json!({
            "rect": [0, 0, 396, 600],
            "sourceOut": "out-1",
            "sourceWs": "ws-1",
            "win": "win-a",
            "producerInstance": null,
            "producerSerial": null,
        })
    );
    // Null dragPreview carries no preview.
    let cleared_reply = reply.replace(preview, "null");
    assert!(drag_preview_of(&cleared_reply).is_none());
    let cleared: serde_json::Value = serde_json::from_str(&project_reply(
        &cleared_reply,
        CarriedPreview::unproven(drag_preview_of(&cleared_reply)).as_ref(),
    ))
    .expect("JSON");
    assert!(cleared["preview"].is_null());
    // Missing and malformed preview shapes fail closed to null, never a
    // fabricated geometry: non-object, no rect, a non-quad rect, or a
    // missing subject identity carries nothing.
    assert!(drag_preview_of("{\"v\":4}").is_none());
    assert!(drag_preview_of("not json").is_none());
    let non_object = reply.replace(preview, "\"bad\"");
    assert!(drag_preview_of(&non_object).is_none());
    let no_rect = reply.replace("[0,0,396,600]", "null");
    assert!(drag_preview_of(&no_rect).is_none());
    let short_rect = reply.replace("[0,0,396,600]", "[0,0,396]");
    assert!(drag_preview_of(&short_rect).is_none());
    let no_win = reply.replace("\"win\":\"win-a\"", "\"win\":null");
    assert!(drag_preview_of(&no_win).is_none());
}

#[test]
fn suspended_presentation_omits_only_the_matching_domain_preview() {
    // A suspended output matching the preview's resolution (pointer)
    // domain omits the renderer preview.
    let suspended = "{\"v\":4,\"rev\":\"3\",\"obs\":\"2\",\"scopes\":[],\"workspaces\":[],\
        \"outputs\":[],\"windows\":[],\"transfers\":[],\"effects\":[],\
        \"dragPreview\":{\"id\":\"1\",\"rev\":\"7\",\"domainOut\":\"out-1\",\
        \"domainWs\":\"ws-1\",\"sourceOut\":\"out-2\",\"sourceWs\":\"ws-2\",\
        \"rect\":[0,0,396,600],\"hover\":null,\"win\":\"win-a\"},\
        \"operationSettled\":[],\"gestureSettled\":null,\
        \"presentation\":{\"foreground\":\"win-g\",\"suspendedOutput\":\"out-1\",\
        \"border\":{\"visible\":false,\"reason\":\"suspended\",\"inner\":null,\"outer\":null},\
        \"underlay\":{\"status\":\"hidden\",\"reason\":\"suspended\",\"baseRev\":null},\"pager\":[]}}";
    assert!(preview_suspended_by_presentation(suspended));
    // A cross-output preview resolving on another output stays intact:
    // only the resolution domain output gates, never the mover-home
    // source.
    let crossed = suspended.replace("\"domainOut\":\"out-1\"", "\"domainOut\":\"out-2\"");
    assert!(!preview_suspended_by_presentation(&crossed));
    // No verdict or no dragPreview never suspends.
    let plain = suspended.replace(",\"suspendedOutput\":\"out-1\"", "");
    assert!(!preview_suspended_by_presentation(&plain));
    let no_preview = suspended.replace(
        "\"dragPreview\":{\"id\":\"1\",\"rev\":\"7\",\"domainOut\":\"out-1\",\
        \"domainWs\":\"ws-1\",\"sourceOut\":\"out-2\",\"sourceWs\":\"ws-2\",\
        \"rect\":[0,0,396,600],\"hover\":null,\"win\":\"win-a\"}",
        "\"dragPreview\":null",
    );
    assert!(!preview_suspended_by_presentation(&no_preview));
    assert!(!preview_suspended_by_presentation("{\"v\":4}"));
    assert!(!preview_suspended_by_presentation("not json"));
    // The conversion over a suspended reply carries no preview, so the
    // projection (and its cache) cannot retain an older preview across
    // the suspension. Mirrors the production conversion sequence: the
    // verdict gates before stripping.
    let geometry = drag_preview_of(suspended);
    let gated = if preview_suspended_by_presentation(suspended) {
        None
    } else {
        geometry
    };
    assert!(gated.is_none(), "suspended resolution domain omits preview");
    let unproven = CarriedPreview::unproven(gated);
    let projection: serde_json::Value =
        serde_json::from_str(&project_reply(suspended, unproven.as_ref())).expect("JSON");
    assert!(
        projection["preview"].is_null(),
        "suspended presentation projects no preview"
    );
    // The cross-output preview survives the same conversion.
    let cross_geometry = drag_preview_of(&crossed);
    let cross_gated = if preview_suspended_by_presentation(&crossed) {
        None
    } else {
        cross_geometry
    };
    assert!(cross_gated.is_some(), "other-output preview stays intact");
}

#[test]
fn drag_preview_projection_logs_correlated_decisions() {
    let mut broker = WorldBroker::new();
    let root = std::env::temp_dir().join(broker.generation());
    std::fs::create_dir(&root).expect("private preview log directory");
    let session = crate::broker_log::BrokerSession::start_test(Level::Debug, &root, false);
    broker.set_log(session.log());
    let adapter = "adapter-trace";
    let hs = format!(
        "{{\"type\":\"handshake\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"hs-trace\",\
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
        .discover_connection(&settings_message(adapter, &generation, "set-trace"))
        .expect("settings");

    let mk_win = |id: &str, x: i32| {
        format!(
            "{{\"win\":\"{id}\",\"out\":\"DP-1\",\"rect\":[{x},0,400,600],\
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
    };
    let wins = format!("[{},{}]", mk_win("win-a", 0), mk_win("win-b", 400));

    // 1. Seed capture with no dragPreview -> decision=absent.
    let seed_env = format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
        \"source\":\"src-1\",\"sourceSeq\":\"1\",\"nativeInvalid\":\"1\",\
        \"report\":{{\"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
        \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
        \"identity\":{{\"manufacturer\":null,\"model\":null,\"serial\":null,\"connector\":null}}}}],\
        \"windows\":{wins},\"closed\":[],\"native\":[],\"focused\":\"win-a\",\"foregroundKnown\":true,\
        \"complete\":true,\"gesture\":false,\"cursor\":null,\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\
        \"actionCached\":null,\"actionOutputs\":[\"DP-1\"],\
        \"presentation\":{{\"foreground\":\"win-a\",\"minimized\":false,\"maximized\":false,\
        \"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\"frame\":null,\
        \"chordHeld\":false,\"moveWindow\":\"\",\"pagerOrder\":[\"win-a\",\"win-b\"],\
        \"pagerFrames\":[{{\"win\":\"win-a\",\"live\":[0,0,400,600]}},{{\"win\":\"win-b\",\"live\":[400,0,400,600]}}],\
        \"witness\":null,\"foregroundOut\":\"DP-1\"}},\
        \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\"rendererInput\":null,\
        \"gestureIngress\":null,\"nativeGesture\":null,\"cursorWindow\":null,\"nativeInvalidWitness\":null}}}}"
    );
    let _ = broker.dispatch_capture(&seed_env).expect("seed");
    broker.log().set_level(Level::Info);

    // 2. Open + update gesture over win-b with nativeGesture -> decision=projected-proven.
    let start_env = format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
        \"source\":\"src-2\",\"sourceSeq\":\"2\",\"nativeInvalid\":\"2\",\
        \"report\":{{\"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
        \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
        \"identity\":{{\"manufacturer\":null,\"model\":null,\"serial\":null,\"connector\":null}}}}],\
        \"windows\":{wins},\"closed\":[],\"native\":[],\"focused\":\"win-a\",\"foregroundKnown\":true,\
        \"complete\":true,\"gesture\":true,\"cursor\":[10,10],\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\
        \"actionCached\":null,\"actionOutputs\":[\"DP-1\"],\
        \"presentation\":{{\"foreground\":\"win-a\",\"minimized\":false,\"maximized\":false,\
        \"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\"frame\":null,\
        \"chordHeld\":false,\"moveWindow\":\"win-a\",\"pagerOrder\":[\"win-a\",\"win-b\"],\
        \"pagerFrames\":[{{\"win\":\"win-a\",\"live\":[0,0,400,600]}},{{\"win\":\"win-b\",\"live\":[400,0,400,600]}}],\
        \"witness\":null,\"foregroundOut\":\"DP-1\"}},\
        \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\"rendererInput\":null,\
        \"gestureIngress\":null,\
        \"nativeGesture\":{{\"v\":1,\"instance\":\"g-1\",\"serial\":\"1\",\"revision\":\"1\",\
        \"phase\":\"started\",\"win\":\"win-a\",\"kind\":\"move\",\"startRect\":[0,0,400,600],\
        \"startCursor\":[10,10],\"cursor\":[10,10],\"modalMove\":1,\"changed\":1,\
        \"superseded\":0,\"available\":1}},\"cursorWindow\":null,\"nativeInvalidWitness\":null}}}}"
    );
    let _ = broker.dispatch_capture(&start_env).expect("start");

    let update_env = format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
        \"source\":\"src-3\",\"sourceSeq\":\"3\",\"nativeInvalid\":\"3\",\
        \"report\":{{\"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
        \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
        \"identity\":{{\"manufacturer\":null,\"model\":null,\"serial\":null,\"connector\":null}}}}],\
        \"windows\":{wins},\"closed\":[],\"native\":[],\"focused\":\"win-a\",\"foregroundKnown\":true,\
        \"complete\":true,\"gesture\":true,\"cursor\":[600,300],\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\
        \"actionCached\":null,\"actionOutputs\":[\"DP-1\"],\
        \"presentation\":{{\"foreground\":\"win-a\",\"minimized\":false,\"maximized\":false,\
        \"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\"frame\":null,\
        \"chordHeld\":false,\"moveWindow\":\"win-a\",\"pagerOrder\":[\"win-a\",\"win-b\"],\
        \"pagerFrames\":[{{\"win\":\"win-a\",\"live\":[0,0,400,600]}},{{\"win\":\"win-b\",\"live\":[400,0,400,600]}}],\
        \"witness\":null,\"foregroundOut\":\"DP-1\"}},\
        \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\"rendererInput\":null,\
        \"gestureIngress\":null,\
        \"nativeGesture\":{{\"v\":1,\"instance\":\"g-1\",\"serial\":\"2\",\"revision\":\"2\",\
        \"phase\":\"updated\",\"win\":\"win-a\",\"kind\":\"move\",\"startRect\":[0,0,400,600],\
        \"startCursor\":[10,10],\"cursor\":[600,300],\"modalMove\":1,\"changed\":1,\
        \"superseded\":0,\"available\":1}},\"cursorWindow\":null,\"nativeInvalidWitness\":null}}}}"
    );
    broker.log().set_level(Level::Debug);
    let _ = broker.dispatch_capture(&update_env).expect("update");

    // 3. Present dragPreview without active_assoc -> decision=projected-unproven.
    let mut unproven_inner: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str::<serde_json::Value>(&update_env)
            .expect("obj")
            .as_object()
            .expect("map")
            .get("report")
            .expect("report")
            .as_object()
            .expect("report map")
            .clone();
    unproven_inner.remove("nativeGesture");
    unproven_inner.remove("cursorWindow");
    unproven_inner.remove("nativeInvalidWitness");
    let obs4 = broker.take_observation_seq().expect("obs4").to_string();
    let req4 = broker.take_request_seq().expect("req4").to_string();
    unproven_inner.insert("v".to_owned(), serde_json::Value::from(BROKER_VERSION));
    unproven_inner.insert("adapter".to_owned(), json_string(adapter));
    unproven_inner.insert("gen".to_owned(), json_string(&generation));
    unproven_inner.insert("obs".to_owned(), json_string(&obs4));
    unproven_inner.insert("reqSeq".to_owned(), json_string(&req4));
    unproven_inner.insert("req".to_owned(), json_string("req-unproven"));
    unproven_inner.insert("cmdSeq".to_owned(), serde_json::Value::Null);
    unproven_inner.insert("command".to_owned(), serde_json::Value::Null);
    unproven_inner.insert("monotonicMs".to_owned(), json_string("4"));
    unproven_inner.insert("cursor".to_owned(), serde_json::json!([620, 300]));
    unproven_inner.insert("gestureIngress".to_owned(), serde_json::Value::Null);
    let report4 =
        decode_request(&serde_json::Value::Object(unproven_inner).to_string()).expect("r4");
    let outcome4 = broker
        .engine
        .handle_report_with_gate_and_prepare(
            &report4,
            &[],
            &tiler_protocol::world_admission::ProtocolAdmissionGate::default(),
            |_| Ok::<(), BrokerError>(()),
        )
        .expect("report4")
        .outcome;
    let WorldOutcome::Accepted(base_reply) = outcome4 else {
        panic!("expected accepted reply");
    };
    let parsed_unproven = ParsedCapture {
        adapter: adapter.to_owned(),
        generation: generation.clone(),
        source: "src-4".to_owned(),
        source_seq: 4,
        native_invalid: 4,
        inner: serde_json::Map::new(),
        inline_commands: None,
    };
    let empty_map = crate::host::kde::GestureLane::default();
    let _ = broker
        .finish_capture_outcome(
            &parsed_unproven,
            "{\"synthetic\":true}",
            4,
            None,
            empty_map,
            None,
            VecDeque::new(),
            WorldOutcome::Accepted(base_reply.clone()),
            Vec::new(),
        )
        .expect("unproven");

    // 4. Present dragPreview with matching suspendedOutput -> decision=suspended.
    let mut suspended_reply = base_reply;
    suspended_reply.request_id = "req-suspended".to_owned();
    suspended_reply.state_revision = 5;
    suspended_reply.based_on_observation_seq = 5;
    suspended_reply.presentation.suspended_output = suspended_reply
        .drag_preview
        .as_ref()
        .map(|p| p.domain.output.clone());
    let parsed_suspended = ParsedCapture {
        adapter: adapter.to_owned(),
        generation: generation.clone(),
        source: "src-5".to_owned(),
        source_seq: 5,
        native_invalid: 5,
        inner: serde_json::Map::new(),
        inline_commands: None,
    };
    let empty_map_2 = crate::host::kde::GestureLane::default();
    let _ = broker
        .finish_capture_outcome(
            &parsed_suspended,
            "{\"synthetic\":true}",
            5,
            None,
            empty_map_2,
            None,
            VecDeque::new(),
            WorldOutcome::Accepted(suspended_reply),
            Vec::new(),
        )
        .expect("suspended");
    session.finish();
    let text = std::fs::read_to_string(root.join("broker.log")).expect("preview log");
    std::fs::remove_dir_all(root).expect("remove private preview log");
    let rows: Vec<_> = text
        .lines()
        .filter_map(|line| line.split_once(" | DEBUG | broker | drag-preview-projection | "))
        .map(|(_, message)| message)
        .collect();
    assert_eq!(
        rows,
        [
            format!("gen={generation} outcome=absent rev=1 obs=1"),
            format!("gen={generation} outcome=projected-proven rev=3 obs=3 internal=2"),
            format!("gen={generation} outcome=projected-unproven rev=4 obs=4 internal=2"),
            format!("gen={generation} outcome=suspended rev=5 obs=5 internal=2"),
        ]
    );
}

#[test]
fn compact_json_limit_and_map_decode_match_serialized_roundtrip() {
    let raw = concat!(
        r#"{"negZero":-0.0,"float":1.2345678901234567,"sci":1e20,"#,
        r#""ctrl":"\u0000\n\t\"\\","utf8":"cafe\u00e9","nested":{"a":[0.1,-0.0]}}"#
    );
    let map = tiler_protocol::connection_protocol::parse_strict_json(raw)
        .expect("strict parse")
        .as_object()
        .cloned()
        .expect("object");
    let serialized_len = serde_json::Value::Object(map.clone()).to_string().len();
    assert!(!compact_json_exceeds_limit(&map, serialized_len));
    assert!(compact_json_exceeds_limit(&map, serialized_len - 1));

    let mut stamped = tiler_protocol::connection_protocol::parse_strict_json(include_str!(
        "../../../../test-fixtures/world-wire/v4-active/messages/report-foreground-known-bound.json"
    ))
    .expect("strict parse")
    .as_object()
    .cloned()
    .expect("object");
    let broker = WorldBroker::new();
    broker.stamp_inner(&mut stamped, "kde", "r-1", 1, 1, 100);
    let stamped_json = serde_json::Value::Object(stamped.clone()).to_string();
    assert!(!compact_json_exceeds_limit(&stamped, stamped_json.len()));
    assert!(compact_json_exceeds_limit(&stamped, stamped_json.len() - 1));
    assert_eq!(
        decode_report_v4_map(&stamped).expect("parsed report decodes"),
        tiler_protocol::world_protocol::decode_request_with_wire(&stamped_json)
            .expect("serialized report decodes"),
    );
}

#[test]
fn cached_projection_bind_read_matches_legacy_value_oracle() {
    fn legacy_project_read(
        cached_json: &str,
        generation: &str,
        req: &str,
        covered: Option<&CoverWitness>,
    ) -> String {
        let mut value: serde_json::Value =
            serde_json::from_str(cached_json).expect("valid cached projection json");
        let map = value.as_object_mut().expect("projection object");
        map.insert("gen".to_owned(), json_string(generation));
        map.insert("req".to_owned(), json_string(req));
        match covered {
            Some(witness) => {
                map.insert("coveredInstance".to_owned(), json_string(&witness.instance));
                map.insert("coveredInvalid".to_owned(), json_string(&witness.counter));
            }
            None => {
                map.insert("coveredInstance".to_owned(), serde_json::Value::Null);
                map.insert("coveredInvalid".to_owned(), serde_json::Value::Null);
            }
        }
        value.to_string()
    }

    let reply = tiler_protocol::world_protocol::decode_reply_v4(include_str!(
        "../../../../test-fixtures/world-wire/v4-active/messages/reply-presentation-hidden-suspended.json"
    ))
    .expect("decode reply")
    .reply;
    let generation = "gen-1";

    let cached = write_cached_projection_v4(&reply, None).expect("cached projection");
    let legacy_json = project_reply(
        &tiler_protocol::world_reply_write::write_reply_v4(&reply).expect("full reply"),
        None,
    );
    let witness = CoverWitness {
        instance: "inst-\"quoted\"\\1".to_owned(),
        counter: "42".to_owned(),
    };

    assert_eq!(
        project_read(&cached, generation, "req-1", Some(&witness)),
        legacy_project_read(&legacy_json, generation, "req-1", Some(&witness)),
    );
    assert_eq!(
        project_read(&cached, generation, "req-2", None),
        legacy_project_read(&legacy_json, generation, "req-2", None),
    );
}

#[test]
fn projection_is_flat_retained_envelope_without_scopes_or_pager() {
    let mut reply = tiler_protocol::world_protocol::decode_reply_v4(include_str!(
        "../../../../test-fixtures/world-wire/v4-active/messages/reply-presentation-hidden-suspended.json"
    ))
    .expect("decode reply")
    .reply;
    let window = reply.windows.first_mut().expect("fixture window");
    window.frame_operation = Some("op-1".to_owned());
    window.state = vec![
        tiler_core::world_report::StateTarget {
            property: tiler_core::world_report::StateProperty::Above,
            value: true,
            authority: tiler_core::world_report::ScopeAuthority::Controlled,
            command_seq: Some(11),
            automatic_clear: false,
        },
        tiler_core::world_report::StateTarget {
            property: tiler_core::world_report::StateProperty::Maximized,
            value: false,
            authority: tiler_core::world_report::ScopeAuthority::Controlled,
            command_seq: Some(12),
            automatic_clear: true,
        },
    ];
    let full: serde_json::Value = serde_json::from_str(
        &tiler_protocol::world_reply_write::write_reply_v4(&reply).expect("full reply"),
    )
    .expect("full JSON");
    // The full reply keeps scopes, the pager, suspendedOutput, and rev.
    assert!(full.get("scopes").is_some());
    assert_eq!(full["presentation"]["suspendedOutput"], "out-a");
    assert!(full["presentation"].get("pager").is_some());
    assert!(full["presentation"].get("rev").is_some());

    // The retained projection drops those presentation fields plus
    // frame_op and automatic-clear state targets from the windows.
    let mut expected_presentation = full["presentation"].clone();
    for key in ["pager", "rev", "suspendedOutput"] {
        expected_presentation
            .as_object_mut()
            .expect("presentation object")
            .remove(key);
    }
    let mut expected_windows = full["windows"].clone();
    for row in expected_windows.as_array_mut().expect("windows array") {
        let row = row.as_object_mut().expect("window row");
        row.remove("frame_op");
        if let Some(states) = row
            .get_mut("state")
            .and_then(serde_json::Value::as_array_mut)
        {
            states.retain(|item| item.get("automaticClear").is_none());
        }
    }

    let cached = write_cached_projection_v4(&reply, None).expect("cached projection");
    let witness = CoverWitness {
        instance: "inst-1".to_owned(),
        counter: "42".to_owned(),
    };
    for (covered, instance, invalid) in [
        (Some(&witness), json_string("inst-1"), json_string("42")),
        (None, serde_json::Value::Null, serde_json::Value::Null),
    ] {
        let read: serde_json::Value =
            serde_json::from_str(&project_read(&cached, "gen-1", "req-1", covered))
                .expect("read JSON");
        let mut keys: Vec<&str> = read
            .as_object()
            .expect("read object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "coveredInstance",
                "coveredInvalid",
                "gen",
                "obs",
                "outcome",
                "presentation",
                "preview",
                "req",
                "rev",
                "v",
                "windows",
            ]
        );
        assert_eq!(read["coveredInstance"], instance);
        assert_eq!(read["coveredInvalid"], invalid);
        assert_eq!(read["gen"], "gen-1");
        assert_eq!(read["req"], "req-1");
        assert_eq!(read["v"], full["v"]);
        assert_eq!(read["outcome"], "presentation");
        assert_eq!(read["rev"], full["rev"]);
        assert_eq!(read["obs"], full["obs"]);
        assert_eq!(read["presentation"], expected_presentation);
        assert_eq!(read["windows"], expected_windows);
    }
}

#[test]
fn projection_refuses_zero_width_drop_preview_rect() {
    let mut reply = tiler_protocol::world_protocol::decode_reply_v4(include_str!(
        "../../../../test-fixtures/world-wire/v4-active/messages/reply-result-drag-bottom.json"
    ))
    .expect("decode reply")
    .reply;
    reply.presentation.suspended_output = None;
    let preview = reply
        .drag_preview
        .as_mut()
        .expect("fixture carries a drop preview");
    preview.rect.w = 0;
    let err =
        write_cached_projection_v4(&reply, None).expect_err("zero-width preview rect must fail");
    assert_eq!(
        map_protocol_reply_error(err),
        BrokerError::InvalidReply("unknown-value")
    );
}

#[test]
fn prepared_capture_diagnostics_follow_the_live_broker_level() {
    let (mut broker, adapter, generation) = bound_test_broker();
    let root = std::env::temp_dir().join(broker.generation());
    std::fs::create_dir(&root).expect("private diagnostics log directory");
    let session = crate::broker_log::BrokerSession::start_test(Level::Info, &root, false);
    broker.set_log(session.log());

    // Seed at Info: the prepared capture accepts and emits no core trace
    // records (core gates trace formatting on the live level itself).
    let _ = broker
        .dispatch_capture(&bound_capture_env(adapter, &generation, 1, "[]"))
        .expect("seed capture");

    // Queue a send to a window core does not retain: the next real
    // prepared capture refuses it and emits the bounded refusal record,
    // which reaches broker.log at Info as a Warn core record.
    let queued = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"1\",\
          \"command\":{{\"op\":\"send\",\"win\":\"win-unknown\",\"out\":\"DP-1\",\
          \"ws\":\"ws-2\",\"follow\":false}}}}"
    );
    let queued_reply: serde_json::Value =
        serde_json::from_str(&broker.queue_command(":1.42", &queued).expect("queue"))
            .expect("queue JSON");
    assert_eq!(queued_reply["outcome"], "queued");
    let _ = broker
        .dispatch_capture(&bound_capture_env(adapter, &generation, 2, "[]"))
        .expect("refusing capture");
    let take_req =
        format!("{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"c1\",\"clientCmd\":\"1\"}}");
    let take: serde_json::Value =
        serde_json::from_str(&broker.take_result(":1.42", &take_req).expect("take"))
            .expect("take JSON");
    assert_eq!(take["outcome"], "failed", "send to unknown window refuses");

    // Live-toggle to Debug: the next prepared capture emits settlement
    // traces; toggling back to Info stops them again, no restart.
    broker.log().set_level(Level::Debug);
    let _ = broker
        .dispatch_capture(&bound_capture_env(adapter, &generation, 3, "[]"))
        .expect("debug capture");
    broker.log().set_level(Level::Info);
    let _ = broker
        .dispatch_capture(&bound_capture_env(adapter, &generation, 4, "[]"))
        .expect("info capture");

    session.finish();
    let text = std::fs::read_to_string(root.join("broker.log")).expect("broker log");
    std::fs::remove_dir_all(&root).expect("remove private diagnostics log");
    assert!(
        text.contains("| WARN  | core | command-refused | payload=omnitiler:command-refused"),
        "refusal reaches broker.log at Info: {text}"
    );
    assert!(
        text.contains("op%3Dsend"),
        "refusal payload keeps the bounded core evidence: {text}"
    );
    assert_eq!(
        text.matches("ev%3Dsettlement-published").count(),
        1,
        "exactly the Debug-window capture traces (live-gated): {text}"
    );
    assert!(
        text.contains("| DEBUG | core | world-call | payload=omnitiler:core:trace"),
        "trace record shape: {text}"
    );
}
