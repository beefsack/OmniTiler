// Integrated `GetHealthSnapshot` route tests on a private bus: the
// armed serving path, same-UID authorization, and the tied GNOME
// Shell version. Standalone owner-resolution cases live in
// [`crate::health`] tests.

struct FakeShell47;

#[zbus::interface(name = "org.gnome.Shell")]
impl FakeShell47 {
    #[zbus(property, name = "ShellVersion")]
    fn shell_version(&self) -> &'static str {
        "47.2"
    }
}

fn health_call(proxy: &zbus::blocking::Proxy<'_>) -> Result<serde_json::Value, zbus::Error> {
    let reply: (String,) = proxy.call("GetHealthSnapshot", &())?;
    Ok(serde_json::from_str(&reply.0).expect("health envelope is JSON"))
}

fn health_error_name(error: zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(name, _, _) => name.to_string(),
        other => panic!("expected a D-Bus method error, got {other:?}"),
    }
}

#[test]
fn private_bus_get_health_snapshot_reports_tied_shell_version() {
    let bus = PrivateBus::start();
    // The GNOME Shell owner exists before publication, so the armed
    // baseline captures it as the selected owner.
    let shell = bus.session();
    shell
        .object_server()
        .at("/org/gnome/Shell", FakeShell47)
        .expect("serve fake Shell");
    prove_dispatch_registered(&shell);
    shell
        .request_name("org.gnome.Shell")
        .expect("claim org.gnome.Shell on private bus");
    let root = fresh_intent_root().expect("fresh intent root");
    let (server, auth, receive_thread) = serve_world_armed(
        &bus,
        PlannerEndpoint::with_host_and_intent_root(Host::Gnome, root.clone()),
    );
    let shell_proxy = intent_proxy(&shell);
    // Warm the armed stream so later requests sit after our own
    // planner-name acquisition (same pattern as the diagnostics tests).
    discovery_accepted(&shell_proxy, "health-snapshot", 0);

    // A same-UID non-owner caller is authorized for diagnostics.
    let outsider = bus.session();
    let outsider_proxy = intent_proxy(&outsider);
    let envelope = health_call(&outsider_proxy).expect("authorized health call");
    assert_eq!(envelope["schema_version"], 1);
    let health = &envelope["health"];
    assert_eq!(health["daemon_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(health["active_log_level"], "info");
    assert_eq!(health["active_host_preimages"], 0);
    assert_eq!(health["compositor_version"], "47.2");
    assert_eq!(health["compositor_connected"], true);
    // No honest broker source exists for these yet; they stay omitted.
    for omitted in ["capture_armed", "workspace_mode", "host"] {
        assert!(health.get(omitted).is_none(), "{omitted} omitted: {health}");
    }

    // Inject a mismatched effective UID into this caller's real cache
    // slot: authorization must fail closed with the planner namespace.
    let denied = bus.session();
    let denied_unique = denied
        .unique_name()
        .expect("denied connection has a unique name")
        .to_string();
    auth.store_uid(
        &denied_unique,
        rustix::process::geteuid().as_raw().wrapping_add(1),
        auth.uid_epoch(),
    );
    let denied_proxy = intent_proxy(&denied);
    assert_eq!(
        health_error_name(health_call(&denied_proxy).expect_err("denied health call")),
        "com.omnitiler.Planner1.Unauthorized"
    );

    // The Shell owner goes away: connected flips to false and the tied
    // version disappears with it. The disconnect signal races the next
    // request, so poll until the armed cache observes it (until then
    // the snapshot fails closed and omits presence entirely).
    drop(shell_proxy);
    drop(shell);
    let start = std::time::Instant::now();
    loop {
        let envelope = health_call(&outsider_proxy).expect("health after Shell exit");
        let health = &envelope["health"];
        assert!(health.get("compositor_version").is_none(), "{health}");
        if health["compositor_connected"] == false {
            break;
        }
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "disconnect must be observed: {health}"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    drop(denied_proxy);
    drop(denied);
    drop(outsider_proxy);
    drop(outsider);
    server.close().expect("close serving connection");
    receive_thread
        .join()
        .expect("owned serving receive thread must exit cleanly");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn private_bus_get_health_snapshot_kde_reports_no_version() {
    let bus = PrivateBus::start();
    let owner = bus.session();
    owner
        .request_name(kwin_service())
        .expect("claim KWin name on private bus");
    let root = fresh_intent_root().expect("fresh intent root");
    let (server, _auth, receive_thread) =
        serve_world_armed(&bus, PlannerEndpoint::with_intent_root(root.clone()));
    let owner_proxy = intent_proxy(&owner);
    discovery_accepted(&owner_proxy, "health-snapshot-kde", 0);

    let envelope = health_call(&owner_proxy).expect("authorized health call");
    let health = &envelope["health"];
    assert_eq!(health["daemon_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(health["compositor_connected"], true);
    // KDE has no ShellVersion probe; the optional version stays omitted.
    assert!(health.get("compositor_version").is_none(), "{health}");

    drop(owner_proxy);
    drop(owner);
    server.close().expect("close serving connection");
    receive_thread
        .join()
        .expect("owned serving receive thread must exit cleanly");
    let _ = std::fs::remove_dir_all(root);
}
