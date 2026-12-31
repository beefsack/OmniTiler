#[test]
fn world_method_identity_is_exact_and_distinct() {
    use crate::world_service::{
        DISCOVERY_METHOD, QUEUE_METHOD, READ_METHOD, TAKE_METHOD, WAIT_METHOD, WORLD_METHOD,
    };
    assert_eq!(WORLD_METHOD, "DescribeWorld");
    assert_eq!(DISCOVERY_METHOD, "DiscoverWorld");
    assert_eq!(QUEUE_METHOD, "QueueWorldCommand");
    assert_eq!(TAKE_METHOD, "TakeCommandResult");
    assert_eq!(READ_METHOD, "ReadWorldPresentation");
    assert_eq!(WAIT_METHOD, "WaitWorldWake");
    assert_eq!(WORLD_WAKE_SIGNAL, "WorldWake");
    let methods = [
        WORLD_METHOD,
        DISCOVERY_METHOD,
        QUEUE_METHOD,
        TAKE_METHOD,
        READ_METHOD,
        WAIT_METHOD,
    ];
    for (i, first) in methods.iter().enumerate() {
        for second in &methods[i + 1..] {
            assert_ne!(first, second);
        }
    }
    assert_eq!(SERVICE, "com.omnitiler.Planner");
    assert_eq!(OBJECT, "/com/omnitiler/Planner");
    assert_eq!(INTERFACE, "com.omnitiler.Planner1");
}

#[test]
fn world_method_signature_is_json_string_to_json_string() {
    use crate::world_service::WORLD_METHOD;
    let message = zbus::message::Message::method_call(OBJECT, WORLD_METHOD)
        .unwrap()
        .destination(SERVICE)
        .unwrap()
        .interface(INTERFACE)
        .unwrap()
        .build(&("{\"v\":1}".to_owned(),))
        .unwrap();
    assert_eq!(message.body().signature().to_string(), "s");
    let body: (String,) = message.body().deserialize().unwrap();
    assert_eq!(body.0, "{\"v\":1}");
}

#[test]
fn private_bus_world_broker_splits_capture_and_query_roles() {
    use crate::world_service::WORLD_METHOD;
    use crate::world_service::{DISCOVERY_METHOD, QUEUE_METHOD, READ_METHOD, TAKE_METHOD};
    let bus = PrivateBus::start();
    let server = bus.session();
    serve_intent_endpoint(&server, PlannerEndpoint::without_intent_store());
    let owner = bus.session();
    // The actuator holds the live KWin name; the outsider shares only
    // the UID.
    owner
        .request_name(kwin_service())
        .expect("claim KWin name on private bus");
    let outsider = bus.session();
    let owner_proxy = intent_proxy(&owner);
    let outsider_proxy = intent_proxy(&outsider);
    let generation = discover_full(&owner_proxy, "test-adapter", "d-1");
    let lifetime = "test-adapter";
    assert!(!lifetime.is_empty());
    // The outsider is not the KWin owner: capture and discovery reject
    // in-band without touching broker state.
    let denied: serde_json::Value = serde_json::from_str(&call_intent(
        &outsider_proxy,
        WORLD_METHOD,
        &capture_envelope("test-adapter", &generation, "outsider-1", 1),
    ))
    .expect("rejection is JSON");
    assert_eq!(denied["outcome"], "rejected");
    assert_eq!(denied["kind"], "not-compositor-owner");
    let denied: serde_json::Value = serde_json::from_str(&call_intent(
        &outsider_proxy,
        DISCOVERY_METHOD,
        &handshake_request("outsider", "d-9"),
    ))
    .expect("rejection is JSON");
    assert_eq!(denied["outcome"], "rejected");
    assert_eq!(denied["kind"], "not-compositor-owner");
    // The independent query/command role needs no KWin ownership:
    // reads report not-ready, queues file.
    let not_ready: serde_json::Value = serde_json::from_str(&call_intent(
        &outsider_proxy,
        READ_METHOD,
        r#"{"v":4,"req":"r-0"}"#,
    ))
    .expect("rejection is JSON");
    assert_eq!(not_ready["outcome"], "rejected");
    assert_eq!(not_ready["kind"], "not-ready");
    assert_eq!(not_ready["gen"], generation.as_str());
    let queued: serde_json::Value = serde_json::from_str(&call_intent(
        &outsider_proxy,
        QUEUE_METHOD,
        &format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\",\
                 \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
        ),
    ))
    .expect("queue reply is JSON");
    assert_eq!(queued["outcome"], "queued");
    // The owner's fresh capture drains the outsider's queued command.
    let envelope = capture_envelope("test-adapter", &generation, "actuator-1", 1);
    let accepted_text = call_intent(&owner_proxy, WORLD_METHOD, &envelope);
    let accepted: serde_json::Value =
        serde_json::from_str(&accepted_text).expect("capture reply is JSON");
    assert_eq!(accepted["ready"], true);
    assert_eq!(accepted["adapter"], lifetime);
    assert_eq!(accepted["source"], "actuator-1");
    assert_eq!(accepted["nativeInvalid"], "1");
    // The outsider's command settled for the issuer only: the owner's
    // sender cannot collect it, and the presentation cache carries no
    // terminal lanes.
    let theft: serde_json::Value = serde_json::from_str(&call_intent(
        &owner_proxy,
        TAKE_METHOD,
        &format!("{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\"}}"),
    ))
    .expect("take reply is JSON");
    assert_eq!(theft["outcome"], "rejected");
    assert_eq!(theft["kind"], "unknown-command");
    // The outsider's command settled exactly once for the issuer; the
    // owner's presentation cache carries no terminal lanes.
    let ready: serde_json::Value = serde_json::from_str(&call_intent(
        &outsider_proxy,
        TAKE_METHOD,
        &format!("{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\"}}"),
    ))
    .expect("take reply is JSON");
    assert_eq!(ready["outcome"], "ready");
    let projection: serde_json::Value = serde_json::from_str(&call_intent(
        &owner_proxy,
        READ_METHOD,
        r#"{"v":4,"req":"pager-1"}"#,
    ))
    .expect("presentation reply is JSON");
    assert_eq!(projection["outcome"], "presentation");
    assert!(projection.get("effects").is_none());
    assert!(projection.get("result").is_none());
    // Byte-identical redelivery replays without progress.
    let replay = call_intent(&owner_proxy, WORLD_METHOD, &envelope);
    assert_eq!(
        replay, accepted_text,
        "redelivery replays the bound response"
    );
}

#[test]
fn private_bus_wait_wake_end_to_end_does_not_block_queue() {
    use crate::world_service::{QUEUE_METHOD, TAKE_METHOD, WAIT_METHOD, WORLD_METHOD};
    let bus = PrivateBus::start();
    let server = bus.session();
    serve_intent_endpoint(&server, PlannerEndpoint::without_intent_store());
    let owner = bus.session();
    owner
        .request_name(kwin_service())
        .expect("claim KWin name on private bus");
    let outsider = bus.session();
    let owner_proxy = intent_proxy(&owner);
    let outsider_proxy = intent_proxy(&outsider);
    let generation = discover_full(&owner_proxy, "test-adapter", "d-wait-e2e");
    let wait_req = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"adapter\":\"test-adapter\",\
              \"nonce\":\"wait-e2e-1\",\"cursor\":\"0\"}}"
    );
    // Park the KWin-owner waiter on its own thread: the blocking proxy
    // holds the long-lived D-Bus call open until queued work wakes it.
    let waiter_conn = owner.clone();
    let waiter_req = wait_req.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let proxy = intent_proxy(&waiter_conn);
        let reply: (String,) = proxy
            .call(WAIT_METHOD, &(waiter_req,))
            .expect("wait answers");
        let _ = tx.send(reply.0);
    });
    std::thread::sleep(std::time::Duration::from_millis(200));
    // A same-UID non-owner waiter rejects in-band without displacing the
    // parked KWin waiter.
    let rejected: serde_json::Value = serde_json::from_str(&call_intent(
        &outsider_proxy,
        WAIT_METHOD,
        &format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"adapter\":\"test-adapter\",\
                  \"nonce\":\"wait-outsider\",\"cursor\":\"0\"}}"
        ),
    ))
    .expect("rejection is JSON");
    assert_eq!(rejected["outcome"], "rejected");
    assert_eq!(rejected["kind"], "not-compositor-owner");
    // Queue from the independent command role while the wait is parked:
    // the parked call must complete on the wake event, never by sleeping
    // out the production lease.
    let queued: serde_json::Value = serde_json::from_str(&call_intent(
        &outsider_proxy,
        QUEUE_METHOD,
        &format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\
                  \"clientCmd\":\"1\",\
                  \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
        ),
    ))
    .expect("queue reply is JSON");
    assert_eq!(queued["outcome"], "queued");
    let wake: serde_json::Value = serde_json::from_str(
        &rx.recv_timeout(std::time::Duration::from_secs(10))
            .expect("wait wakes promptly on queued command, never sleeps the lease"),
    )
    .expect("wake reply is JSON");
    assert_eq!(wake["outcome"], "wake");
    assert_eq!(wake["gen"], serde_json::Value::String(generation.clone()));
    assert_eq!(wake["cursor"], "1");
    // The wake precedes the drain: the issuer still sees pending until
    // the follow-up capture runs.
    let pending: serde_json::Value = serde_json::from_str(&call_intent(
        &outsider_proxy,
        TAKE_METHOD,
        &format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\
                  \"clientCmd\":\"1\"}}"
        ),
    ))
    .expect("take reply is JSON");
    assert_eq!(pending["outcome"], "pending");
    // The follow-up capture drains exactly once for the issuer.
    let envelope = capture_envelope("test-adapter", &generation, "actuator-1", 1);
    let accepted: serde_json::Value =
        serde_json::from_str(&call_intent(&owner_proxy, WORLD_METHOD, &envelope))
            .expect("capture reply is JSON");
    assert_eq!(accepted["ready"], true);
    let ready: serde_json::Value = serde_json::from_str(&call_intent(
        &outsider_proxy,
        TAKE_METHOD,
        &format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\
                  \"clientCmd\":\"1\"}}"
        ),
    ))
    .expect("take reply is JSON");
    assert_eq!(ready["outcome"], "ready");
    assert_eq!(ready["globalCmd"], "1");
}

#[test]
fn private_bus_sanitized_summary_is_read_only_and_same_uid() {
    use crate::world_service::{DISCOVERY_METHOD, WORLD_METHOD};

    let bus = PrivateBus::start();
    let owner = bus.session();
    owner.request_name(kwin_service()).expect("KWin owner");
    let client = bus.session();
    let root = fresh_intent_root().expect("private log directory");
    let session = BrokerSession::start_test(Level::Debug, &root, false);
    let (server, auth, observer) = serve_world_armed(
        &bus,
        PlannerEndpoint::without_intent_store().with_log(session.log()),
    );
    let proxy = intent_proxy(&client);
    let owner_proxy = intent_proxy(&owner);
    let handshake =
        include_str!("../../../../test-fixtures/kde-v4-active/migration/handshake.request.json");
    let accepted: serde_json::Value =
        serde_json::from_str(&call_intent(&owner_proxy, DISCOVERY_METHOD, handshake)).unwrap();
    let generation = accepted["gen"].as_str().expect("serving generation");
    let read = || proxy.call::<_, _, String>("GetSanitizedWorldSummary", &());
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&read().expect("empty summary")).unwrap(),
        serde_json::json!({"schema_version":1,"outputs":[],"windows":[]})
    );

    let settings = include_str!("../../../../test-fixtures/kde-v4-active/bytes/settings.json")
        .replace("world-eval-0", generation);
    let settings_reply: serde_json::Value =
        serde_json::from_str(&call_intent(&owner_proxy, DISCOVERY_METHOD, &settings)).unwrap();
    assert_eq!(settings_reply["status"], "accepted", "{settings_reply}");
    let seed = include_str!(
        "../../../../test-fixtures/kde-v4-active/migration/capture-seed-1.envelope.json"
    )
    .replace("world-eval-0", generation)
    .replace("Window win-a", "https://private.example/secret-document")
    .replace("Window win-b", "/home/private/host-title")
    .replace("win-a", "native-private-handle");
    let mut hostile: serde_json::Value = serde_json::from_str(&seed).unwrap();
    hostile["report"]["windows"][0]["appId"] = serde_json::json!(":1.9191");
    hostile["report"]["windows"][0]["class"] = serde_json::json!("/private/nonclass");
    let seed = hostile.to_string();
    let accepted: serde_json::Value =
        serde_json::from_str(&call_intent(&owner_proxy, WORLD_METHOD, &seed)).unwrap();
    assert_eq!(accepted["ready"], true, "{accepted}");
    let summary = read().expect("same-UID client need not own the compositor name");
    assert_eq!(read().expect("second summary"), summary);
    let parsed: serde_json::Value = serde_json::from_str(&summary).unwrap();
    assert_eq!(parsed["outputs"].as_array().unwrap().len(), 2);
    assert_eq!(parsed["windows"].as_array().unwrap().len(), 2);
    assert_eq!(parsed["outputs"][0]["opaque_id"], "out-0");
    assert_eq!(parsed["windows"][0]["opaque_id"], "w-0");
    let labels: Vec<_> = parsed["windows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|window| &window["app_class_or_hash"])
        .collect();
    assert!(labels.contains(&&serde_json::Value::Null));
    assert!(labels.contains(&&serde_json::json!("Example")));
    let forbidden = [
        "private.example",
        "host-title",
        "native-private-handle",
        "out-a",
        "wa1",
        "nonclass",
        ":1.9191",
    ];
    for private in forbidden.into_iter().chain([generation]) {
        assert!(!summary.contains(private), "{private} in {summary}");
    }

    // UID cache entries are immutable; inject before the first request
    // from this separate sender, not over the authorized client's entry.
    let denied = bus.session();
    let unique_name = denied.unique_name().expect("denied client name");
    auth.store_uid(
        unique_name.as_str(),
        rustix::process::geteuid().as_raw().wrapping_add(1),
        auth.uid_epoch(),
    );
    let error = intent_proxy(&denied)
        .call::<_, _, String>("GetSanitizedWorldSummary", &())
        .expect_err("mismatched UID cannot inspect snapshot");
    assert!(matches!(error, zbus::Error::MethodError(name, _, _)
            if name.as_str() == "com.omnitiler.Planner1.Unauthorized"));
    server.close().expect("close private serving connection");
    let _ = observer.finish();
    session.finish();
    let log = std::fs::read_to_string(root.join("broker.log")).unwrap();
    assert!(log.contains("| broker | world-call | op=capture outcome=accepted"));
    assert!(log.contains("| broker | world-call | op=get-sanitized-world-summary outcome=rejected reason=unauthorized"));
    for private in forbidden.into_iter().chain([unique_name.as_str()]) {
        assert!(!log.contains(private), "{private} in {log}");
    }
    std::fs::remove_dir_all(root).expect("remove private logs");
}
