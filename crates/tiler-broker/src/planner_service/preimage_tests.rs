#[test]
fn preimage_method_identity_is_exact_and_json_string_shaped() {
    use crate::native_preimage_store::{READ_METHOD, WRITE_METHOD};
    use crate::world_service::{DISCOVERY_METHOD, WORLD_METHOD};
    assert_eq!(READ_METHOD, "ReadNativePreimage");
    assert_eq!(WRITE_METHOD, "WriteNativePreimage");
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
}

fn preimage_record_body(win: &str) -> String {
    format!(
        "{{\"win\":\"{win}\",\"maximize_mode\":3,\"fullscreen\":true,\
              \"desktops\":[\"desk-1\"],\"stacking\":{{\"above\":true,\"below\":false}}}}"
    )
}

fn partial_preimage_body(win: &str) -> String {
    format!(
        "{{\"win\":\"{win}\",\"maximize_mode\":1,\"fullscreen\":null,\
              \"desktops\":[],\"stacking\":null}}"
    )
}

#[test]
fn private_bus_preimage_without_kwin_owner_is_unavailable() {
    use crate::native_preimage_store::READ_METHOD as READ;
    use crate::native_preimage_store::WRITE_METHOD as WRITE;
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = fresh_intent_root()
        .unwrap_or_else(|err| panic!("temp dir unavailable for hermetic preimage test: {err}"));
    serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
    let client = bus.session();
    // Nobody owns org.kde.KWin here, so the bus-derived namespace is
    // unresolvable: reads degrade empty, writes stay unavailable, and
    // nothing is persisted.
    let proxy = intent_proxy(&client);
    let read: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":1,"correlation_id":"preimage-neg-1"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(read["outcome"], "degraded");
    assert_eq!(read["correlation_id"], "preimage-neg-1");
    assert_eq!(read["reason"], "namespace-unavailable");
    assert_eq!(read["records"].as_array().expect("array").len(), 0);
    let write: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        WRITE,
        &format!(
            "{{\"v\":1,\"correlation_id\":\"preimage-neg-1\",\"records\":[{}]}}",
            preimage_record_body("win-a"),
        ),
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
fn private_bus_kwin_owner_preimage_coupled_roundtrip() {
    use crate::float_intent_store::READ_METHOD as INTENT_READ;
    use crate::float_intent_store::WRITE_METHOD as INTENT_WRITE;
    use crate::native_preimage_store::READ_METHOD as READ;
    use crate::native_preimage_store::WRITE_METHOD as WRITE;
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = fresh_intent_root()
        .unwrap_or_else(|err| panic!("temp dir unavailable for hermetic preimage test: {err}"));
    serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
    let client = bus.session();
    // The caller becomes the current KWin owner on the private bus, so
    // its sender unique name authorizes the preimage calls.
    claim_kwin_name(&client);
    let proxy = intent_proxy(&client);
    // A stale peer that is not the KWin owner is rejected in-band on
    // both routes (same-UID alone never authorizes).
    let outsider = bus.session();
    let outsider_proxy = intent_proxy(&outsider);
    for method in [READ, WRITE] {
        let body = if method == WRITE {
            format!(
                "{{\"v\":1,\"correlation_id\":\"preimage-out-1\",\"records\":[{}]}}",
                preimage_record_body("win-a"),
            )
        } else {
            r#"{"v":1,"correlation_id":"preimage-out-1"}"#.to_owned()
        };
        let rejected: serde_json::Value =
            serde_json::from_str(&call_intent(&outsider_proxy, method, &body))
                .expect("rejection is JSON");
        assert_eq!(rejected["outcome"], "rejected", "{method}");
        assert_eq!(rejected["reason"], "not-compositor-owner", "{method}");
        assert_eq!(rejected["v"], 1, "{method}");
    }
    // Missing content reads plain empty before any write.
    let empty: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":1,"correlation_id":"preimage-rt-0"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(empty["outcome"], "ok");
    assert_eq!(empty["stored"], 0);
    assert_eq!(empty["records"].as_array().expect("array").len(), 0);
    // Settled coupled preimages persist the full snapshot through the
    // wire: exact maximize axes, fullscreen flag, sticky memberships,
    // and paired stacking, with partial records keeping null slots.
    let stored: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        WRITE,
        &format!(
            "{{\"v\":1,\"correlation_id\":\"preimage-rt-1\",\"records\":[{},{}]}}",
            preimage_record_body("win-a"),
            partial_preimage_body("win-b"),
        ),
    ))
    .expect("write reply is JSON");
    assert_eq!(stored["outcome"], "stored");
    assert_eq!(stored["v"], 1);
    assert_eq!(stored["stored"], 2);
    let read: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":1,"correlation_id":"preimage-rt-2"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(read["outcome"], "ok");
    assert_eq!(read["v"], 1);
    assert_eq!(read["stored"], 2);
    assert_eq!(read["returned"], 2);
    assert_eq!(read["records"].as_array().expect("array").len(), 2);
    assert_eq!(read["records"][0]["win"], "win-a");
    assert_eq!(read["records"][0]["maximize_mode"], 3);
    // KDE replies keep the exact five-key v1 shape.
    assert_eq!(
        read["records"][0].as_object().expect("record object").len(),
        5
    );
    assert_eq!(read["records"][0]["fullscreen"], true);
    assert_eq!(
        read["records"][0]["desktops"],
        serde_json::json!(["desk-1"])
    );
    assert_eq!(
        read["records"][0]["stacking"],
        serde_json::json!({"above": true, "below": false})
    );
    // Untouched slots stay null and distinguishable from set ones.
    assert_eq!(read["records"][1]["maximize_mode"], 1);
    assert_eq!(read["records"][1]["fullscreen"], serde_json::Value::Null);
    assert_eq!(read["records"][1]["desktops"], serde_json::json!([]));
    assert_eq!(read["records"][1]["stacking"], serde_json::Value::Null);
    // The separate slot leaves the opaque intent file alone: an intent
    // snapshot roundtrips unchanged beside the preimages.
    let intent_stored: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        INTENT_WRITE,
        r#"{"v":2,"correlation_id":"preimage-rt-intent","records":[{"win":"win-a","data":"x"}]}"#,
    ))
    .expect("write reply is JSON");
    assert_eq!(intent_stored["outcome"], "stored");
    let intent_read: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        INTENT_READ,
        r#"{"v":2,"correlation_id":"preimage-rt-intent-r"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(intent_read["outcome"], "ok");
    assert_eq!(intent_read["records"][0]["data"], "x");
    let kept: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":1,"correlation_id":"preimage-rt-kept"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(kept["stored"], 2);
    // Duplicate subjects reject without touching disk.
    let dup: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        WRITE,
        &format!(
            "{{\"v\":1,\"correlation_id\":\"preimage-rt-3\",\"records\":[{},{}]}}",
            preimage_record_body("win-a"),
            preimage_record_body("win-a"),
        ),
    ))
    .expect("rejection is JSON");
    assert_eq!(dup["outcome"], "rejected");
    assert_eq!(dup["reason"], "invalid-members");
    assert_eq!(dup["v"], 1);
    // Out-of-range maximize axes reject without touching disk.
    let bad_mode: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            r#"{"v":1,"correlation_id":"preimage-rt-mode","records":[{"win":"win-a","maximize_mode":4,"fullscreen":null,"desktops":null,"stacking":null}]}"#,
        ))
        .expect("rejection is JSON");
    assert_eq!(bad_mode["outcome"], "rejected");
    assert_eq!(bad_mode["reason"], "invalid-members");
    assert_eq!(bad_mode["v"], 1);
    // All-null slots reject without touching disk.
    let all_null: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            r#"{"v":1,"correlation_id":"preimage-rt-null","records":[{"win":"win-a","maximize_mode":null,"fullscreen":null,"desktops":null,"stacking":null}]}"#,
        ))
        .expect("rejection is JSON");
    assert_eq!(all_null["outcome"], "rejected");
    assert_eq!(all_null["reason"], "invalid-members");
    assert_eq!(all_null["v"], 1);
    // Both-true stacking stores as ordinary raw facts with no
    // acquisition permission implied.
    let both_true: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            r#"{"v":1,"correlation_id":"preimage-rt-both","records":[{"win":"win-both","maximize_mode":null,"fullscreen":null,"desktops":null,"stacking":{"above":true,"below":true}}]}"#,
        ))
        .expect("write reply is JSON");
    assert_eq!(both_true["outcome"], "stored");
    assert_eq!(both_true["stored"], 1);
    assert_eq!(both_true["v"], 1);
    let both_read: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":1,"correlation_id":"preimage-rt-both-r"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(both_read["stored"], 1);
    assert_eq!(
        both_read["records"][0]["stacking"],
        serde_json::json!({"above": true, "below": true})
    );
    // Restore the two-record snapshot for the checks below.
    let restored: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        WRITE,
        &format!(
            "{{\"v\":1,\"correlation_id\":\"preimage-rt-restore\",\"records\":[{},{}]}}",
            preimage_record_body("win-a"),
            partial_preimage_body("win-b"),
        ),
    ))
    .expect("write reply is JSON");
    assert_eq!(restored["outcome"], "stored");
    assert_eq!(restored["stored"], 2);
    // Wrong-typed members reject as invalid-request in v1 shape.
    let bad_type: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            r#"{"v":1,"correlation_id":"preimage-rt-type","records":[{"win":"win-a","maximize_mode":"3","fullscreen":null,"desktops":null,"stacking":null}]}"#,
        ))
        .expect("rejection is JSON");
    assert_eq!(bad_type["outcome"], "rejected");
    assert_eq!(bad_type["reason"], "invalid-request");
    assert_eq!(bad_type["v"], 1);
    // Old opaque-intent wire version is not accepted here, in v1 shape.
    let old_wire: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":2,"correlation_id":"preimage-rt-old"}"#,
    ))
    .expect("rejection is JSON");
    assert_eq!(old_wire["outcome"], "rejected");
    assert_eq!(old_wire["reason"], "invalid-request");
    assert_eq!(old_wire["v"], 1);
    // The rejected writes left the stored snapshot unchanged.
    let reread: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":1,"correlation_id":"preimage-rt-reread"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(reread["stored"], 2);
    assert_eq!(reread["records"][0]["win"], "win-a");
    // A GNOME-shaped record refuses under the KDE host without touching
    // the stored snapshot.
    let wrong_host: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            r#"{"v":1,"correlation_id":"preimage-rt-xhost","records":[{"win":"42","maximize_mode":2,"fullscreen":false,"sticky":true,"workspaces":["ws-1"]}]}"#,
        ))
        .expect("rejection is JSON");
    assert_eq!(wrong_host["outcome"], "rejected");
    assert_eq!(wrong_host["reason"], "invalid-request");
    assert_eq!(wrong_host["v"], 1);
    let kept: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":1,"correlation_id":"preimage-rt-xhost-r"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(kept["stored"], 2);
    // Explicit replacement swaps the full snapshot; empty clears.
    let replaced: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        WRITE,
        &format!(
            "{{\"v\":1,\"correlation_id\":\"preimage-rt-4\",\"records\":[{}]}}",
            preimage_record_body("win-c"),
        ),
    ))
    .expect("write reply is JSON");
    assert_eq!(replaced["outcome"], "stored");
    assert_eq!(replaced["stored"], 1);
    let cleared: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        WRITE,
        r#"{"v":1,"correlation_id":"preimage-rt-5","records":[]}"#,
    ))
    .expect("clear reply is JSON");
    assert_eq!(cleared["outcome"], "stored");
    assert_eq!(cleared["stored"], 0);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn private_bus_preimage_namespace_mismatch_reads_empty() {
    use crate::native_preimage_store::READ_METHOD as READ;
    use crate::native_preimage_store::WRITE_METHOD as WRITE;
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = fresh_intent_root()
        .unwrap_or_else(|err| panic!("temp dir unavailable for hermetic preimage test: {err}"));
    serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
    let first = bus.session();
    claim_kwin_name(&first);
    {
        let proxy = intent_proxy(&first);
        let stored: serde_json::Value = serde_json::from_str(&call_intent(
            &proxy,
            WRITE,
            &format!(
                "{{\"v\":1,\"correlation_id\":\"preimage-ns-1\",\"records\":[{}]}}",
                preimage_record_body("win-a"),
            ),
        ))
        .expect("write reply is JSON");
        assert_eq!(stored["outcome"], "stored");
    }
    // A KWin restart invalidates the namespace: the new owner reads
    // usable empty (ok, zero counts) instead of stale preimages, and
    // its next write atomically replaces the stale file.
    drop(first);
    let second = bus.session();
    claim_kwin_name(&second);
    let proxy = intent_proxy(&second);
    let read: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":1,"correlation_id":"preimage-ns-2"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(read["outcome"], "ok");
    assert_eq!(read["records"].as_array().expect("array").len(), 0);
    assert_eq!(read["stored"], 0);
    assert_eq!(read["returned"], 0);
    let replaced: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        WRITE,
        &format!(
            "{{\"v\":1,\"correlation_id\":\"preimage-ns-3\",\"records\":[{}]}}",
            preimage_record_body("win-b"),
        ),
    ))
    .expect("write reply is JSON");
    assert_eq!(replaced["outcome"], "stored");
    assert_eq!(replaced["stored"], 1);
    let reread: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":1,"correlation_id":"preimage-ns-4"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(reread["outcome"], "ok");
    assert_eq!(reread["stored"], 1);
    assert_eq!(reread["records"][0]["win"], "win-b");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn private_bus_preimage_symlinked_slot_fails_closed() {
    use crate::native_preimage_store::READ_METHOD as READ;
    use crate::native_preimage_store::WRITE_METHOD as WRITE;
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = fresh_intent_root()
        .unwrap_or_else(|err| panic!("temp dir unavailable for hermetic preimage test: {err}"));
    serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
    let client = bus.session();
    claim_kwin_name(&client);
    let proxy = intent_proxy(&client);
    // Plant a linked slot file plus foreign bytes through paths (test
    // setup only): the anchored service path must refuse both routes
    // and leave the foreign bytes untouched.
    let foreign = root.join("foreign-preimage.json");
    let sentinel = br#"{"v":1,"bus":"x","kwin":"y","records":[]}"#;
    std::fs::write(&foreign, sentinel).expect("foreign");
    std::fs::create_dir_all(root.join("omnitiler")).expect("project dir");
    std::os::unix::fs::symlink(
        &foreign,
        root.join("omnitiler").join("native-preimage.json"),
    )
    .expect("slot link");
    let read: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":1,"correlation_id":"preimage-link-1"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(read["outcome"], "degraded");
    assert_eq!(read["reason"], "unreadable");
    assert_eq!(read["records"].as_array().expect("array").len(), 0);
    let write: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        WRITE,
        &format!(
            "{{\"v\":1,\"correlation_id\":\"preimage-link-2\",\"records\":[{}]}}",
            preimage_record_body("win-a"),
        ),
    ))
    .expect("write reply is JSON");
    assert_eq!(write["outcome"], "unavailable");
    assert_eq!(write["reason"], "store-unavailable");
    assert_eq!(std::fs::read(&foreign).expect("foreign"), sentinel);
    let _ = std::fs::remove_dir_all(&root);
}

/// Claim any trusted well-known name on the private bus, waiting for a
/// prior owner's disconnect to release it (mirrors `claim_kwin_name`).
fn claim_trusted_name(connection: &Connection, well_known: &str) {
    connection
        .request_name(well_known)
        .expect("request name on private bus");
    let proxy = zbus::blocking::fdo::DBusProxy::new(connection).expect("bus proxy");
    let service: zbus::names::BusName<'_> = well_known.try_into().expect("service name");
    let ours = connection.unique_name().map(|name| name.to_string());
    let start = std::time::Instant::now();
    loop {
        match proxy.get_name_owner(service.clone()) {
            Ok(owner) if Some(owner.to_string()) == ours => return,
            _ if start.elapsed() < std::time::Duration::from_secs(5) => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            _ => panic!("could not claim {well_known} on private bus"),
        }
    }
}

/// Wait until the planner service name has no owner (the prior serving
/// connection was dropped), so the next serving connection can claim it.
fn wait_planner_name_free(observer: &Connection) {
    let proxy = zbus::blocking::fdo::DBusProxy::new(observer).expect("bus proxy");
    let service: zbus::names::BusName<'_> = SERVICE.try_into().expect("service name");
    let start = std::time::Instant::now();
    loop {
        match proxy.get_name_owner(service.clone()) {
            Err(_) => return,
            Ok(_) if start.elapsed() < std::time::Duration::from_secs(5) => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            Ok(owner) => panic!("planner name still owned by {owner}"),
        }
    }
}

#[test]
fn private_bus_gnome_selected_owner_preimage_roundtrip_and_restart() {
    use crate::native_preimage_store::READ_METHOD as READ;
    use crate::native_preimage_store::WRITE_METHOD as WRITE;
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = fresh_intent_root()
        .unwrap_or_else(|err| panic!("temp dir unavailable for hermetic preimage test: {err}"));
    serve_intent_endpoint(
        &server,
        PlannerEndpoint::with_host_and_intent_root(Host::Gnome, root.clone()),
    );
    // Nobody owns org.gnome.Shell yet: the selected-owner namespace is
    // unresolvable even for a peer owning the KDE name, and nothing
    // is persisted.
    let kde_peer = bus.session();
    claim_trusted_name(&kde_peer, Host::Kde.trusted_owner_name());
    let kde_proxy = intent_proxy(&kde_peer);
    let degraded: serde_json::Value = serde_json::from_str(&call_intent(
        &kde_proxy,
        READ,
        r#"{"v":1,"correlation_id":"preimage-gnome-neg-1"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(degraded["outcome"], "degraded");
    assert_eq!(degraded["reason"], "namespace-unavailable");
    let unavailable: serde_json::Value = serde_json::from_str(&call_intent(
        &kde_proxy,
        WRITE,
        r#"{"v":1,"correlation_id":"preimage-gnome-neg-2","records":[{"win":"42","maximize_mode":2,"fullscreen":false,"sticky":true,"workspaces":["ws-1"]}]}"#,
    ))
    .expect("write reply is JSON");
    assert_eq!(unavailable["outcome"], "unavailable");
    assert_eq!(unavailable["reason"], "namespace-unavailable");
    assert!(
        !root.join("omnitiler").exists(),
        "refused writes persist nothing"
    );
    // The selected GNOME owner authorizes; the KDE-name peer is the
    // wrong selected owner and rejects in-band on both routes.
    let owner = bus.session();
    claim_trusted_name(&owner, Host::Gnome.trusted_owner_name());
    for method in [READ, WRITE] {
        let body = if method == WRITE {
            r#"{"v":1,"correlation_id":"preimage-gnome-out-1","records":[{"win":"42","maximize_mode":2,"fullscreen":false,"sticky":true,"workspaces":["ws-1"]}]}"#.to_owned()
        } else {
            r#"{"v":1,"correlation_id":"preimage-gnome-out-1"}"#.to_owned()
        };
        let rejected: serde_json::Value =
            serde_json::from_str(&call_intent(&kde_proxy, method, &body))
                .expect("rejection is JSON");
        assert_eq!(rejected["outcome"], "rejected", "{method}");
        assert_eq!(rejected["reason"], "not-compositor-owner", "{method}");
        assert_eq!(rejected["v"], 1, "{method}");
    }
    let proxy = intent_proxy(&owner);
    let stored: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        WRITE,
        r#"{"v":1,"correlation_id":"preimage-gnome-rt-1","records":[{"win":"42","maximize_mode":2,"fullscreen":false,"sticky":true,"workspaces":["ws-1"]},{"win":"43","maximize_mode":null,"fullscreen":true,"sticky":null,"workspaces":null},{"win":"44","maximize_mode":null,"fullscreen":null,"sticky":true,"workspaces":null}]}"#,
    ))
    .expect("write reply is JSON");
    assert_eq!(stored["outcome"], "stored");
    assert_eq!(stored["stored"], 3);
    assert_eq!(stored["v"], 1);
    // The envelope binds the selected GNOME host beside bus and owner,
    // and the records carry the GNOME shape only: sticky is stored
    // independently of the known workspace membership on win 42.
    let raw = std::fs::read_to_string(root.join("omnitiler").join("native-preimage.json"))
        .expect("stored file");
    assert!(raw.contains("\"host\":\"gnome\""), "{raw}");
    assert!(raw.contains("\"sticky\":true"), "{raw}");
    assert!(raw.contains("\"workspaces\":[\"ws-1\"]"), "{raw}");
    assert!(!raw.contains("\"desktops\""), "{raw}");
    assert!(!raw.contains("\"stacking\""), "{raw}");
    let read: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":1,"correlation_id":"preimage-gnome-rt-2"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(read["outcome"], "ok");
    assert_eq!(read["stored"], 3);
    assert_eq!(read["returned"], 3);
    assert_eq!(read["records"][0]["win"], "42");
    assert_eq!(read["records"][0]["maximize_mode"], 2);
    assert_eq!(read["records"][0]["fullscreen"], false);
    assert_eq!(read["records"][0]["sticky"], true);
    assert_eq!(
        read["records"][0]["workspaces"],
        serde_json::json!(["ws-1"])
    );
    assert!(read["records"][0].get("desktops").is_none());
    assert!(read["records"][0].get("stacking").is_none());
    // Untouched GNOME slots stay null, independently of each other.
    assert_eq!(read["records"][1]["maximize_mode"], serde_json::Value::Null);
    assert_eq!(read["records"][1]["fullscreen"], true);
    assert_eq!(read["records"][1]["sticky"], serde_json::Value::Null);
    assert_eq!(read["records"][1]["workspaces"], serde_json::Value::Null);
    assert_eq!(read["records"][2]["sticky"], true);
    assert_eq!(read["records"][2]["workspaces"], serde_json::Value::Null);
    // A KDE-shaped record refuses under the GNOME host, a structurally
    // incomplete GNOME record refuses as invalid-request, and neither
    // touches the stored snapshot.
    let wrong_host: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        WRITE,
        &format!(
            "{{\"v\":1,\"correlation_id\":\"preimage-gnome-xhost\",\"records\":[{}]}}",
            preimage_record_body("win-kde"),
        ),
    ))
    .expect("rejection is JSON");
    assert_eq!(wrong_host["outcome"], "rejected");
    assert_eq!(wrong_host["reason"], "invalid-request");
    assert_eq!(wrong_host["v"], 1);
    let incomplete: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        WRITE,
        r#"{"v":1,"correlation_id":"preimage-gnome-incomplete","records":[{"win":"42","maximize_mode":null,"fullscreen":null,"workspaces":null}]}"#,
    ))
    .expect("rejection is JSON");
    assert_eq!(incomplete["outcome"], "rejected");
    assert_eq!(incomplete["reason"], "invalid-request");
    let kept: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":1,"correlation_id":"preimage-gnome-kept"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(kept["stored"], 3);
    assert_eq!(kept["records"][0]["win"], "42");
    // A GNOME owner restart invalidates the namespace: usable empty,
    // and the next persist under the new owner replaces the stale file.
    drop(proxy);
    drop(owner);
    let second = bus.session();
    claim_trusted_name(&second, Host::Gnome.trusted_owner_name());
    let second_proxy = intent_proxy(&second);
    let restarted: serde_json::Value = serde_json::from_str(&call_intent(
        &second_proxy,
        READ,
        r#"{"v":1,"correlation_id":"preimage-gnome-rt-3"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(restarted["outcome"], "ok");
    assert_eq!(restarted["stored"], 0);
    assert_eq!(restarted["returned"], 0);
    assert_eq!(restarted["records"].as_array().expect("array").len(), 0);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn private_bus_preimage_no_cross_host_restoration_for_same_owner() {
    use crate::native_preimage_store::READ_METHOD as READ;
    use crate::native_preimage_store::WRITE_METHOD as WRITE;
    let bus = PrivateBus::start();
    let root = fresh_intent_root()
        .unwrap_or_else(|err| panic!("temp dir unavailable for hermetic preimage test: {err}"));
    // One connection owns both well-known names, so bus id and owner
    // unique name stay identical across the host switch below: only
    // the selected-host binding can (and must) keep each host's
    // records from restoring under the other selection.
    let owner = bus.session();
    claim_trusted_name(&owner, Host::Kde.trusted_owner_name());
    claim_trusted_name(&owner, Host::Gnome.trusted_owner_name());
    let proxy = intent_proxy(&owner);
    let server = bus.session();
    serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
    let stored: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        WRITE,
        &format!(
            "{{\"v\":1,\"correlation_id\":\"preimage-xhost-1\",\"records\":[{}]}}",
            preimage_record_body("win-kde"),
        ),
    ))
    .expect("write reply is JSON");
    assert_eq!(stored["outcome"], "stored");
    assert_eq!(stored["stored"], 1);
    drop(server);
    wait_planner_name_free(&owner);
    // Same bus, same owner connection, GNOME selection: the KDE file
    // reads usable empty instead of restoring KDE-encoded records.
    let server = bus.session();
    serve_intent_endpoint(
        &server,
        PlannerEndpoint::with_host_and_intent_root(Host::Gnome, root.clone()),
    );
    let cross: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":1,"correlation_id":"preimage-xhost-2"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(cross["outcome"], "ok");
    assert_eq!(cross["stored"], 0);
    assert_eq!(cross["records"].as_array().expect("array").len(), 0);
    // A KDE-shaped write refuses under the GNOME selection too.
    let wrong_host: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        WRITE,
        &format!(
            "{{\"v\":1,\"correlation_id\":\"preimage-xhost-2b\",\"records\":[{}]}}",
            preimage_record_body("win-kde"),
        ),
    ))
    .expect("rejection is JSON");
    assert_eq!(wrong_host["outcome"], "rejected");
    assert_eq!(wrong_host["reason"], "invalid-request");
    assert_eq!(wrong_host["v"], 1);
    let stored: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        WRITE,
        r#"{"v":1,"correlation_id":"preimage-xhost-3","records":[{"win":"42","maximize_mode":3,"fullscreen":true,"sticky":true,"workspaces":["ws-1"]}]}"#,
    ))
    .expect("write reply is JSON");
    assert_eq!(stored["outcome"], "stored");
    assert_eq!(stored["stored"], 1);
    let reread: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":1,"correlation_id":"preimage-xhost-4"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(reread["outcome"], "ok");
    assert_eq!(reread["stored"], 1);
    assert_eq!(reread["records"][0]["win"], "42");
    assert_eq!(reread["records"][0]["sticky"], true);
    assert_eq!(
        reread["records"][0]["workspaces"],
        serde_json::json!(["ws-1"])
    );
    assert!(reread["records"][0].get("desktops").is_none());
    drop(server);
    wait_planner_name_free(&owner);
    // Back under KDE selection the GNOME file likewise restores nothing.
    let server = bus.session();
    serve_intent_endpoint(&server, PlannerEndpoint::with_intent_root(root.clone()));
    let cross: serde_json::Value = serde_json::from_str(&call_intent(
        &proxy,
        READ,
        r#"{"v":1,"correlation_id":"preimage-xhost-5"}"#,
    ))
    .expect("read reply is JSON");
    assert_eq!(cross["outcome"], "ok");
    assert_eq!(cross["stored"], 0);
    assert_eq!(cross["records"].as_array().expect("array").len(), 0);
    let _ = std::fs::remove_dir_all(&root);
}
