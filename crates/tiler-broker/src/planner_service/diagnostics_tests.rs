#[test]
fn private_bus_set_log_level_authorizes_before_validating_and_filters_live() {
    let bus = PrivateBus::start();
    let owner = bus.session();
    owner
        .request_name(kwin_service())
        .expect("claim KWin name on private bus");
    let root = match fresh_intent_root() {
        Ok(root) => root,
        Err(err) => {
            eprintln!("SKIP: temp dir unavailable for hermetic log-level test: {err}");
            return;
        }
    };
    let session =
        crate::broker_log::BrokerSession::start_test(tiler_log::Level::Info, &root, false);
    let log = session.log();
    let (server, auth, receive_thread) = serve_world_armed(
        &bus,
        PlannerEndpoint::without_intent_store().with_log(log.clone()),
    );
    let owner_proxy = intent_proxy(&owner);
    // Warm the armed stream so every later request sits after our own
    // planner-name acquisition.
    discovery_accepted(&owner_proxy, "set-log-level", 0);

    let call = |proxy: &zbus::blocking::Proxy<'_>, level: &str| -> Result<(String,), zbus::Error> {
        proxy.call("SetLogLevel", &(level.to_owned(),))
    };
    let error_name = |error: zbus::Error| -> String {
        match error {
            zbus::Error::MethodError(name, _, _) => name.to_string(),
            other => panic!("expected a D-Bus method error, got {other:?}"),
        }
    };

    // A same-UID non-owner is authorized: diagnostics do not require
    // compositor ownership.
    let outsider = bus.session();
    let outsider_proxy = intent_proxy(&outsider);
    assert_eq!(
        call(&outsider_proxy, "debug").expect("authorized debug").0,
        "debug"
    );
    assert_eq!(log.level(), tiler_log::Level::Debug);
    log.log(
        tiler_log::Level::Debug,
        tiler_log::Event::WorldCall,
        &[tiler_log::Field::text(
            tiler_log::FieldKey::Mode,
            "probe-before",
        )],
    );

    // An authorized caller sending an unknown level gets the standard
    // invalid-argument error.
    assert_eq!(
        error_name(call(&outsider_proxy, "bogus").expect_err("bogus level must refuse")),
        "org.freedesktop.DBus.Error.InvalidArgs"
    );
    assert_eq!(log.level(), tiler_log::Level::Debug);
    assert_eq!(
        call(&outsider_proxy, "info").expect("authorized info").0,
        "info"
    );
    assert_eq!(log.level(), tiler_log::Level::Info);
    log.log(
        tiler_log::Level::Debug,
        tiler_log::Event::WorldCall,
        &[tiler_log::Field::text(
            tiler_log::FieldKey::Mode,
            "probe-after",
        )],
    );

    // Inject a mismatched effective UID into this caller's real cache
    // slot: authorization must fail before the bogus level is validated.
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
        error_name(call(&denied_proxy, "bogus").expect_err("mismatched UID must refuse")),
        "com.omnitiler.Planner1.Unauthorized"
    );

    drop(denied_proxy);
    drop(denied);
    drop(outsider_proxy);
    drop(outsider);
    drop(owner_proxy);
    drop(owner);
    server.close().expect("close serving connection");
    receive_thread
        .join()
        .expect("owned serving receive thread must exit cleanly");
    session.finish();

    let text = std::fs::read_to_string(root.join("broker.log")).unwrap_or_default();
    assert!(
        text.contains("| DEBUG | broker | world-call | mode=probe-before"),
        "the live debug opt-in must emit: {text}"
    );
    assert!(
        !text.contains("mode=probe-after"),
        "the live info opt-in must filter debug records: {text}"
    );
    let _ = std::fs::remove_dir_all(root);
}
