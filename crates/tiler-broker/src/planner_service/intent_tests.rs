#[test]
fn intent_method_identity_is_exact_and_json_string_shaped() {
    use crate::float_intent_store::{
        INTENT_MAX_REPLY_BYTES, INTENT_MAX_REQUEST_BYTES, MAX_INTENT_DATA_BYTES,
        MAX_INTENT_RECORDS, READ_METHOD, WRITE_METHOD,
    };
    use crate::world_service::{DISCOVERY_METHOD, WORLD_METHOD};
    assert_eq!(READ_METHOD, "ReadFloatIntent");
    assert_eq!(WRITE_METHOD, "WriteFloatIntent");
    assert_ne!(READ_METHOD, WRITE_METHOD);
    assert_ne!(READ_METHOD, WORLD_METHOD);
    assert_ne!(WRITE_METHOD, WORLD_METHOD);
    assert_ne!(READ_METHOD, DISCOVERY_METHOD);
    assert_ne!(WRITE_METHOD, DISCOVERY_METHOD);
    for method in [READ_METHOD, WRITE_METHOD] {
        let message = zbus::message::Message::method_call(OBJECT, method)
            .unwrap()
            .destination(SERVICE)
            .unwrap()
            .interface(INTERFACE)
            .unwrap()
            .build(&("{\"v\":1}".to_owned(),))
            .unwrap();
        assert_eq!(message.body().signature().to_string(), "s");
    }
    // Bounds fit a full opaque snapshot within the 4 MiB envelope.
    assert_eq!(INTENT_MAX_REQUEST_BYTES, 4 * 1024 * 1024);
    assert_eq!(INTENT_MAX_REPLY_BYTES, 4 * 1024 * 1024);
    assert_eq!(MAX_INTENT_RECORDS, 10_000);
    assert_eq!(MAX_INTENT_DATA_BYTES, 8192);
}

#[test]
fn private_bus_intent_without_kwin_owner_is_unavailable() {
    use crate::float_intent_store::READ_METHOD as READ;
    use crate::float_intent_store::WRITE_METHOD as WRITE;
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = match fresh_intent_root() {
        Ok(root) => root,
        Err(err) => {
            eprintln!("SKIP: temp dir unavailable for hermetic intent test: {err}");
            return;
        }
    };
    serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
    let client = bus.session();
    // Nobody owns org.kde.KWin here, so the bus-derived namespace is
    // unresolvable: reads degrade empty, writes stay unavailable, and
    // nothing is persisted.
    let proxy = intent_proxy(&client);
    let read: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":2,"correlation_id":"intent-neg-1"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(read["outcome"], "degraded");
    assert_eq!(read["correlation_id"], "intent-neg-1");
    assert_eq!(read["reason"], "namespace-unavailable");
    assert_eq!(read["records"].as_array().expect("array").len(), 0);
    let write: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        WRITE,
        r#"{"v":2,"correlation_id":"intent-neg-1","records":[{"win":"win-a","data":"x"}]}"#,
    ))
    .expect("write reply is JSON");
    assert_eq!(write["outcome"], "unavailable");
    assert_eq!(write["reason"], "namespace-unavailable");
    assert!(
        !root.join("omnitiler").exists(),
        "refused writes persist nothing"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn private_bus_kwin_owner_roundtrip_persists_opaque_snapshot() {
    use crate::float_intent_store::READ_METHOD as READ;
    use crate::float_intent_store::WRITE_METHOD as WRITE;
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = match fresh_intent_root() {
        Ok(root) => root,
        Err(err) => {
            eprintln!("SKIP: temp dir unavailable for hermetic intent test: {err}");
            return;
        }
    };
    serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
    let client = bus.session();
    // The caller becomes the current KWin owner on the private bus, so
    // its sender unique name authorizes the intent calls.
    client
        .request_name(kwin_service())
        .expect("claim KWin name on private bus");
    let proxy = intent_proxy(&client);
    // A stale peer that is not the KWin owner is rejected in-band.
    let outsider = bus.session();
    let outsider_proxy = intent_proxy(&outsider);
    let rejected: serde_json::Value = serde_json::from_str(&call_intent(
        &outsider_proxy,
        WRITE,
        r#"{"v":2,"correlation_id":"intent-out-1","records":[{"win":"win-a","data":"x"}]}"#,
    ))
    .expect("rejection is JSON");
    assert_eq!(rejected["outcome"], "rejected");
    assert_eq!(rejected["reason"], "not-compositor-owner");
    // Settled opaque records persist the full snapshot through the wire.
    let stored: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            r#"{"v":2,"correlation_id":"intent-rt-1","records":[{"win":"win-a","data":"{\"v\":1,\"float\":true,\"stickyPrior\":null}"},{"win":"win-b","data":"{\"v\":1,\"float\":false,\"stickyPrior\":null}"}]}"#,
        ))
        .expect("write reply is JSON");
    assert_eq!(stored["outcome"], "stored");
    assert_eq!(stored["v"], 2);
    assert_eq!(stored["stored"], 2);
    // Reads return the opaque records unchanged with bounded counts.
    let read: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":2,"correlation_id":"intent-rt-2"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(read["outcome"], "ok");
    assert_eq!(read["v"], 2);
    assert_eq!(read["stored"], 2);
    assert_eq!(read["returned"], 2);
    assert_eq!(read["records"].as_array().expect("array").len(), 2);
    assert_eq!(read["records"][0]["win"], "win-a");
    // Duplicate subjects reject without touching disk.
    let dup: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            r#"{"v":2,"correlation_id":"intent-rt-3","records":[{"win":"win-a","data":"x"},{"win":"win-a","data":"y"}]}"#,
        ))
        .expect("rejection is JSON");
    assert_eq!(dup["outcome"], "rejected");
    assert_eq!(dup["reason"], "invalid-members");
    // Overbound data rejects without touching disk.
    let over_data = "x".repeat(8193);
    let over_body = format!(
        r#"{{"v":2,"correlation_id":"intent-rt-over","records":[{{"win":"win-a","data":"{over_data}"}}]}}"#
    );
    let over: serde_json::Value =
        serde_json::from_str(&call_intent(&proxy, WRITE, &over_body)).expect("rejection is JSON");
    assert_eq!(over["outcome"], "rejected");
    assert_eq!(over["reason"], "invalid-members");
    // Invalid subjects reject without touching disk.
    let bad: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        WRITE,
        r#"{"v":2,"correlation_id":"intent-rt-bad","records":[{"win":"bad id","data":"x"}]}"#,
    ))
    .expect("rejection is JSON");
    assert_eq!(bad["outcome"], "rejected");
    assert_eq!(bad["reason"], "invalid-members");
    // The rejected writes left the stored snapshot unchanged.
    let kept: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":2,"correlation_id":"intent-rt-kept"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(kept["stored"], 2);
    assert_eq!(kept["records"][0]["win"], "win-a");
    // Old v1 wire bodies reject as invalid-request.
    let old_wire: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":1,"correlation_id":"intent-rt-old"}"#,
    ))
    .expect("rejection is JSON");
    assert_eq!(old_wire["outcome"], "rejected");
    assert_eq!(old_wire["reason"], "invalid-request");
    // Explicit replacement swaps the full snapshot; empty clears.
    let replaced: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        WRITE,
        r#"{"v":2,"correlation_id":"intent-rt-4","records":[{"win":"win-c","data":"z"}]}"#,
    ))
    .expect("write reply is JSON");
    assert_eq!(replaced["outcome"], "stored");
    assert_eq!(replaced["stored"], 1);
    let cleared: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        WRITE,
        r#"{"v":2,"correlation_id":"intent-rt-5","records":[]}"#,
    ))
    .expect("clear reply is JSON");
    assert_eq!(cleared["outcome"], "stored");
    assert_eq!(cleared["stored"], 0);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn private_bus_gnome_selected_owner_authorizes_and_fails_closed() {
    use crate::float_intent_store::WRITE_METHOD as WRITE;
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = match fresh_intent_root() {
        Ok(root) => root,
        Err(err) => {
            eprintln!("SKIP: temp dir unavailable for hermetic intent test: {err}");
            return;
        }
    };
    serve_intent_endpoint(
        &server,
        PlannerEndpoint::with_host_and_intent_root(Host::Gnome, root.clone()),
    );
    // A peer owning only the KDE name is not the selected GNOME owner:
    // the namespace stays unavailable and nothing is persisted.
    let wrong_owner = bus.session();
    wrong_owner
        .request_name(Host::Kde.trusted_owner_name())
        .expect("claim KDE name on private bus");
    let owner = bus.session();
    let owner_proxy = intent_proxy(&owner);
    let unavailable: serde_json::Value = serde_json::from_str(&call_intent(
        &owner_proxy,
        WRITE,
        r#"{"v":2,"correlation_id":"gnome-neg-1","records":[{"win":"win-a","data":"x"}]}"#,
    ))
    .expect("unavailable reply is JSON");
    assert_eq!(unavailable["outcome"], "unavailable");
    assert_eq!(unavailable["reason"], "namespace-unavailable");
    assert!(
        !root.join("omnitiler").exists(),
        "refused writes persist nothing"
    );
    // Claiming the selected GNOME owner name authorizes that sender and
    // rejects the same-UID KDE-name owner.
    owner
        .request_name(Host::Gnome.trusted_owner_name())
        .expect("claim GNOME name on private bus");
    let wrong_proxy = intent_proxy(&wrong_owner);
    let rejected: serde_json::Value = serde_json::from_str(&call_intent(
        &wrong_proxy,
        WRITE,
        r#"{"v":2,"correlation_id":"gnome-out-1","records":[{"win":"win-a","data":"x"}]}"#,
    ))
    .expect("rejection is JSON");
    assert_eq!(rejected["outcome"], "rejected");
    assert_eq!(rejected["reason"], "not-compositor-owner");
    let stored: serde_json::Value = serde_json::from_str(&call_intent(
        &owner_proxy,
        WRITE,
        r#"{"v":2,"correlation_id":"gnome-rt-1","records":[{"win":"win-a","data":"x"}]}"#,
    ))
    .expect("write reply is JSON");
    assert_eq!(stored["outcome"], "stored");
    assert_eq!(stored["stored"], 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn private_bus_old_v1_file_degrades_and_next_write_replaces() {
    use crate::float_intent_store::READ_METHOD as READ;
    use crate::float_intent_store::WRITE_METHOD as WRITE;
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = match fresh_intent_root() {
        Ok(root) => root,
        Err(err) => {
            eprintln!("SKIP: temp dir unavailable for hermetic intent test: {err}");
            return;
        }
    };
    serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
    let client = bus.session();
    client
        .request_name(kwin_service())
        .expect("claim KWin name on private bus");
    let proxy = intent_proxy(&client);
    // The rejected v1 membership body is unsupported: it degrades through
    // the existing empty path with a fixed reason and no conversion.
    std::fs::create_dir_all(root.join("omnitiler")).expect("project dir");
    std::fs::write(
        root.join("omnitiler").join("float-intent.json"),
        br#"{"v":1,"bus":"x","kwin":"y","members":["win-a"],"tile":["win-t"]}"#,
    )
    .expect("plant old file");
    // Fix the planted dir/file modes to the private gates (0700/0600)
    // without touching production creation paths.
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).expect("root mode");
        std::fs::set_permissions(
            root.join("omnitiler"),
            std::fs::Permissions::from_mode(0o700),
        )
        .expect("project mode");
        std::fs::set_permissions(
            root.join("omnitiler").join("float-intent.json"),
            std::fs::Permissions::from_mode(0o600),
        )
        .expect("file mode");
    }
    // Unsupported storage shape rejects before namespace comparison;
    // the matching-namespace case is also covered by the store unit test.
    let read: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":2,"correlation_id":"intent-old-1"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(read["outcome"], "degraded");
    assert_eq!(read["records"].as_array().expect("array").len(), 0);
    assert_eq!(read["reason"], "corrupt");
    // The next full v2 snapshot replaces the old file atomically.
    let stored: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        WRITE,
        r#"{"v":2,"correlation_id":"intent-old-2","records":[{"win":"win-b","data":"z"}]}"#,
    ))
    .expect("write reply is JSON");
    assert_eq!(stored["outcome"], "stored");
    assert_eq!(stored["stored"], 1);
    let reread: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":2,"correlation_id":"intent-old-3"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(reread["outcome"], "ok");
    assert_eq!(reread["stored"], 1);
    assert_eq!(reread["records"][0]["win"], "win-b");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn private_bus_intent_proceeds_while_world_flight_held() {
    use crate::float_intent_store::WRITE_METHOD as WRITE;
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = match fresh_intent_root() {
        Ok(root) => root,
        Err(err) => {
            eprintln!("SKIP: temp dir unavailable for hermetic intent test: {err}");
            return;
        }
    };
    let endpoint = PlannerEndpoint::with_intent_root(root.clone());
    // Simulate an in-flight world call holding the world single-flight
    // guard: the intent route must still be admitted on its own lock,
    // never surfacing the world's busy error. The guard is held through
    // a cloned endpoint so the serving endpoint can move into the
    // object server.
    let held = endpoint.clone();
    let _world_guard = held
        .world
        .try_acquire_guard()
        .expect("world lock idle in test");
    serve_intent_endpoint(&server, endpoint);
    let client = bus.session();
    client
        .request_name(kwin_service())
        .expect("claim KWin name on private bus");
    let stored: serde_json::Value = serde_json::from_str(&call_intent(
        &intent_proxy(&client),
        WRITE,
        r#"{"v":2,"correlation_id":"intent-lock-1","records":[{"win":"win-a","data":"x"}]}"#,
    ))
    .expect("write reply is JSON");
    assert_eq!(stored["outcome"], "stored");
    assert_eq!(stored["stored"], 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn private_bus_cross_store_reads_do_not_contend_same_store_stays_busy() {
    use crate::float_intent_store::READ_METHOD as INTENT_READ;
    use crate::native_preimage_store::READ_METHOD as PREIMAGE_READ;
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = fresh_intent_root()
        .unwrap_or_else(|err| panic!("temp dir unavailable for hermetic cross-store test: {err}"));
    let endpoint = PlannerEndpoint::with_intent_root(root.clone());
    // Simulate one in-flight intent read holding its single-flight
    // guard across the endpoint authorization await: a second read on
    // the other store must still be admitted (independent locks), while
    // a second read on the same store must stay busy. The guard is held
    // through a cloned endpoint so the serving endpoint can move into
    // the object server; the follow-up calls run the real D-Bus
    // admission path including the same-UID plus KWin-owner awaits.
    let held = endpoint.clone();
    let _intent_guard = held
        .intent_lock
        .try_lock()
        .expect("intent lock idle in test");
    serve_intent_endpoint(&server, endpoint);
    let client = bus.session();
    claim_kwin_name(&client);
    let proxy = intent_proxy(&client);
    // Same store stays non-queuing busy while its guard is held.
    let busy: Result<(String,), zbus::Error> = proxy.call(
        INTENT_READ,
        &(r#"{"v":2,"correlation_id":"intent-cross-busy"}"#.to_owned(),),
    );
    let busy_error = busy.expect_err("same-store intent read must stay busy");
    assert!(
        busy_error.to_string().contains("planner is busy"),
        "same-store busy keeps the fixed message, got {busy_error}"
    );
    // Cross store must not contend the held intent guard: the real
    // preimage read runs its own admission plus authorization awaits
    // and answers ok (missing content reads plain empty).
    let cross: Result<(String,), zbus::Error> = proxy.call(
        PREIMAGE_READ,
        &(r#"{"v":1,"correlation_id":"preimage-cross-1"}"#.to_owned(),),
    );
    let (reply,) = cross.expect("preimage read must not contend the intent lock");
    let parsed: serde_json::Value = serde_json::from_str(&reply).expect("preimage reply is JSON");
    assert_eq!(parsed["outcome"], "ok");
    assert_eq!(parsed["correlation_id"], "preimage-cross-1");
    let _ = std::fs::remove_dir_all(&root);
}
