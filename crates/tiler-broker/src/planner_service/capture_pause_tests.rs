use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

struct CapturePauseListener {
    connection: Connection,
    signals: Receiver<bool>,
}

impl CapturePauseListener {
    fn start(bus: &PrivateBus) -> Self {
        let connection = bus.session();
        // Subscribe the stream before AddMatch so no signal can race
        // the match registration.
        let iterator = zbus::blocking::MessageIterator::from(&connection);
        connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "AddMatch",
                &("type='signal',path='/com/omnitiler/Planner',\
                     interface='com.omnitiler.Planner1',member='CapturePauseChanged'",),
            )
            .expect("listener AddMatch must register");
        let (sender, signals) = mpsc::channel();
        std::thread::spawn(move || {
            for message in iterator {
                let Ok(message) = message else { break };
                let header = message.header();
                if header.message_type() == zbus::message::Type::Signal
                    && header
                        .member()
                        .is_some_and(|member| member.as_str() == "CapturePauseChanged")
                {
                    let Ok((paused,)): Result<(bool,), _> = message.body().deserialize() else {
                        continue;
                    };
                    if sender.send(paused).is_err() {
                        break;
                    }
                }
            }
        });
        Self {
            connection,
            signals,
        }
    }

    fn next(&self, context: &str) -> bool {
        self.signals
            .recv_timeout(Duration::from_secs(3))
            .unwrap_or_else(|error| panic!("{context}: expected CapturePauseChanged: {error}"))
    }

    fn assert_none(&self, context: &str) {
        match self.signals.recv_timeout(Duration::from_millis(300)) {
            Ok(paused) => panic!("{context}: unexpected CapturePauseChanged({paused})"),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(error) => panic!("{context}: listener failed: {error}"),
        }
    }

    fn close(&self) {
        let _ = self.connection.clone().close();
    }
}

fn capture_pause_error_name(error: zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(name, _, _) => name.to_string(),
        other => panic!("expected a D-Bus method error, got {other:?}"),
    }
}

fn capture_pause_begin(
    proxy: &zbus::blocking::Proxy<'_>,
    client_pid: u32,
    lease_id: u64,
    ttl_ms: u32,
) -> Result<String, zbus::Error> {
    proxy
        .call("BeginCapturePause", &(client_pid, lease_id, ttl_ms))
        .map(|(mode,): (String,)| mode)
}

fn capture_pause_renew(
    proxy: &zbus::blocking::Proxy<'_>,
    lease_id: u64,
    ttl_ms: u32,
) -> Result<(), zbus::Error> {
    proxy.call("RenewCapturePause", &(lease_id, ttl_ms))
}

fn capture_pause_end(proxy: &zbus::blocking::Proxy<'_>, lease_id: u64) -> Result<(), zbus::Error> {
    proxy.call("EndCapturePause", &(lease_id,))
}

fn capture_pause_warm(proxy: &zbus::blocking::Proxy<'_>) {
    let reply: (String,) = proxy
        .call("SetLogLevel", &("info",))
        .expect("warm same-UID call must answer");
    assert_eq!(reply.0, "info");
}

fn serve_gnome_capture_endpoint(
    bus: &PrivateBus,
) -> (
    Connection,
    Arc<ServingAuth>,
    ServingObserver,
    Arc<super::capture_pause::CapturePause>,
    std::path::PathBuf,
) {
    let root = fresh_intent_root().expect("create capture-pause intent root");
    let endpoint = PlannerEndpoint::with_host_and_intent_root(Host::Gnome, root.clone());
    let capture = endpoint.capture_pause.clone();
    let (server, auth, observer) = serve_world_armed(bus, endpoint);
    (server, auth, observer, capture, root)
}

#[test]
fn capture_pause_gnome_transitions_reject_pid_busy_and_bad_args() {
    let bus = PrivateBus::start();
    let (server, auth, observer, capture, root) = serve_gnome_capture_endpoint(&bus);
    let listener = CapturePauseListener::start(&bus);
    let pid = std::process::id();

    let client = bus.session();
    let proxy = intent_proxy(&client);
    capture_pause_warm(&proxy);

    assert_eq!(
        capture_pause_begin(&proxy, pid, 7, 10_000).expect("authorized begin"),
        "direct"
    );
    assert!(listener.next("begin must pause"), "begin signals true");
    assert!(capture.is_paused());
    assert_eq!(
        capture.lease_sender().as_deref(),
        Some(client.unique_name().expect("unique").as_str())
    );

    // Same sender+lease retry is an in-place renewal: no new signal.
    assert_eq!(
        capture_pause_begin(&proxy, pid, 7, 10_000).expect("same lease retry"),
        "direct"
    );
    listener.assert_none("same-lease retry must not re-signal");
    assert!(capture_pause_renew(&proxy, 7, 10_000).is_ok());
    listener.assert_none("renew must not signal");

    // Competing claims are busy: another lease on this sender, and any
    // lease from a second sender.
    assert_eq!(
        capture_pause_error_name(
            capture_pause_begin(&proxy, pid, 8, 10_000).expect_err("second lease must refuse")
        ),
        "com.omnitiler.Planner1.Busy"
    );
    let competitor = bus.session();
    let competitor_proxy = intent_proxy(&competitor);
    assert_eq!(
        capture_pause_error_name(
            capture_pause_begin(&competitor_proxy, pid, 9, 10_000)
                .expect_err("competing begin must refuse")
        ),
        "com.omnitiler.Planner1.Busy"
    );

    // Stale lease ids never touch the live lease.
    assert_eq!(
        capture_pause_error_name(
            capture_pause_renew(&proxy, 999, 10_000).expect_err("stale renew")
        ),
        "com.omnitiler.Planner1.StaleLease"
    );
    assert_eq!(
        capture_pause_error_name(capture_pause_end(&proxy, 999).expect_err("stale end")),
        "com.omnitiler.Planner1.StaleLease"
    );
    listener.assert_none("rejected calls must not signal");
    assert!(capture.is_paused(), "live lease survives stale calls");

    assert!(capture_pause_end(&proxy, 7).is_ok());
    assert!(!listener.next("end must release"), "end signals false");
    assert!(!capture.is_paused());
    assert_eq!(
        capture_pause_error_name(capture_pause_end(&proxy, 7).expect_err("double end")),
        "com.omnitiler.Planner1.StaleLease"
    );

    // PID claims are verified against the bus identity of the sender.
    assert_eq!(
        capture_pause_error_name(
            capture_pause_begin(&proxy, pid.wrapping_add(1), 11, 10_000)
                .expect_err("pid mismatch must refuse")
        ),
        "com.omnitiler.Planner1.Unauthorized"
    );
    // Wire argument bounds.
    for (lease_id, ttl_ms) in [(12_u64, 0_u32), (12, 10_001), (0, 1_000)] {
        assert_eq!(
            capture_pause_error_name(
                capture_pause_begin(&proxy, pid, lease_id, ttl_ms).expect_err("bad args refuse")
            ),
            "org.freedesktop.DBus.Error.InvalidArgs",
            "lease={lease_id} ttl={ttl_ms}"
        );
    }
    assert_eq!(
        capture_pause_error_name(capture_pause_renew(&proxy, 7, 0).expect_err("bad renew ttl")),
        "org.freedesktop.DBus.Error.InvalidArgs"
    );
    listener.assert_none("rejected begins must not signal");
    assert!(!capture.is_paused());

    // A caller whose cached UID does not match refuses before any
    // argument validation, like the diagnostics route.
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
        capture_pause_error_name(
            capture_pause_begin(&denied_proxy, pid, 13, 0).expect_err("denied begin refuses")
        ),
        "com.omnitiler.Planner1.Unauthorized"
    );

    drop(denied_proxy);
    drop(denied);
    drop(competitor_proxy);
    drop(competitor);
    drop(proxy);
    drop(client);
    listener.close();
    server.close().expect("close serving connection");
    observer.join().expect("serving drainer must exit cleanly");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn capture_pause_foreign_renew_and_end_are_stale_and_preserve_lease() {
    let bus = PrivateBus::start();
    let (server, _auth, observer, capture, root) = serve_gnome_capture_endpoint(&bus);
    let listener = CapturePauseListener::start(&bus);
    let pid = std::process::id();

    let owner = bus.session();
    let owner_proxy = intent_proxy(&owner);
    capture_pause_warm(&owner_proxy);
    assert_eq!(
        capture_pause_begin(&owner_proxy, pid, 41, 10_000).expect("owner begin"),
        "direct"
    );
    assert!(listener.next("owner begin pauses"));

    let foreign = bus.session();
    let foreign_proxy = intent_proxy(&foreign);
    assert_eq!(
        capture_pause_error_name(
            capture_pause_renew(&foreign_proxy, 41, 10_000).expect_err("foreign renew")
        ),
        "com.omnitiler.Planner1.StaleLease"
    );
    assert_eq!(
        capture_pause_error_name(capture_pause_end(&foreign_proxy, 41).expect_err("foreign end")),
        "com.omnitiler.Planner1.StaleLease"
    );
    listener.assert_none("foreign calls must not signal");
    assert!(capture.is_paused(), "foreign calls preserve the lease");

    assert!(capture_pause_end(&owner_proxy, 41).is_ok());
    assert!(!listener.next("owner end releases"));
    assert_eq!(
        capture_pause_error_name(
            capture_pause_renew(&owner_proxy, 41, 10_000).expect_err("renew after end")
        ),
        "com.omnitiler.Planner1.StaleLease"
    );

    drop(foreign_proxy);
    drop(foreign);
    drop(owner_proxy);
    drop(owner);
    listener.close();
    server.close().expect("close serving connection");
    observer.join().expect("serving drainer must exit cleanly");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn capture_pause_ttl_expires_and_renew_extends_without_resurrecting() {
    let bus = PrivateBus::start();
    let (server, _auth, observer, capture, root) = serve_gnome_capture_endpoint(&bus);
    let listener = CapturePauseListener::start(&bus);
    let pid = std::process::id();

    let client = bus.session();
    let proxy = intent_proxy(&client);
    capture_pause_warm(&proxy);

    // Renewal before the deadline pushes expiry out: the sleeper
    // wakes at the original deadline, sees the extended one, and
    // does not release.
    assert_eq!(
        capture_pause_begin(&proxy, pid, 21, 800).expect("short begin"),
        "direct"
    );
    assert!(listener.next("short begin pauses"));
    assert!(capture_pause_renew(&proxy, 21, 10_000).is_ok());
    std::thread::sleep(Duration::from_millis(1000));
    listener.assert_none("renewed lease must survive its first deadline");
    assert!(capture.is_paused());
    assert!(capture_pause_end(&proxy, 21).is_ok());
    assert!(!listener.next("end releases renewed lease"));

    // Without renewal the sleeper releases at the deadline, and the
    // expired lease can neither be renewed nor ended.
    assert_eq!(
        capture_pause_begin(&proxy, pid, 22, 200).expect("expiring begin"),
        "direct"
    );
    assert!(listener.next("expiring begin pauses"));
    assert!(
        !listener.next("expiry must release without any further call"),
        "expiry signals false"
    );
    assert!(!capture.is_paused());
    assert_eq!(
        capture_pause_error_name(
            capture_pause_renew(&proxy, 22, 10_000).expect_err("expired renew")
        ),
        "com.omnitiler.Planner1.StaleLease"
    );
    assert_eq!(
        capture_pause_error_name(capture_pause_end(&proxy, 22).expect_err("reaped end")),
        "com.omnitiler.Planner1.StaleLease"
    );

    // Expiry frees the single slot for a fresh sender immediately.
    let successor = bus.session();
    let successor_proxy = intent_proxy(&successor);
    assert_eq!(
        capture_pause_begin(&successor_proxy, pid, 23, 10_000).expect("post-expiry begin"),
        "direct"
    );
    assert!(listener.next("post-expiry begin pauses"));
    assert!(capture_pause_end(&successor_proxy, 23).is_ok());
    assert!(!listener.next("successor end releases"));

    // A renew may also shorten: the release fires at the shortened
    // deadline, not the originally armed one.
    assert_eq!(
        capture_pause_begin(&proxy, pid, 24, 10_000).expect("shortening begin"),
        "direct"
    );
    assert!(listener.next("shortening begin pauses"));
    assert!(capture_pause_renew(&proxy, 24, 250).is_ok());
    assert!(
        !listener.next("shortened deadline must release promptly"),
        "shortened expiry signals false"
    );
    assert!(!capture.is_paused());

    drop(successor_proxy);
    drop(successor);
    drop(proxy);
    drop(client);
    listener.close();
    server.close().expect("close serving connection");
    observer.join().expect("serving drainer must exit cleanly");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn capture_pause_disconnect_releases_lease_without_polling_or_ttl() {
    let bus = PrivateBus::start();
    let (server, _auth, observer, capture, root) = serve_gnome_capture_endpoint(&bus);
    let listener = CapturePauseListener::start(&bus);
    let pid = std::process::id();

    let client = bus.session();
    let proxy = intent_proxy(&client);
    capture_pause_warm(&proxy);
    assert_eq!(
        capture_pause_begin(&proxy, pid, 31, 10_000).expect("disconnect-test begin"),
        "direct"
    );
    assert!(listener.next("begin pauses"));

    // An unrelated client's disconnect is not the bound sender's: the
    // drainer records it and the lease survives.
    let unrelated = bus.session();
    unrelated.close().expect("close unrelated connection");
    listener.assert_none("unrelated disconnect must not release");
    assert!(capture.is_paused());

    // The bound sender's own disconnect releases immediately (the
    // 10 s TTL cannot be what fires here).
    drop(proxy);
    client.close().expect("close bound client connection");
    assert!(
        !listener.next("bound disconnect must release"),
        "disconnect signals false"
    );
    assert!(!capture.is_paused());

    // The slot is free at once for a new sender.
    let successor = bus.session();
    let successor_proxy = intent_proxy(&successor);
    assert_eq!(
        capture_pause_begin(&successor_proxy, pid, 32, 10_000).expect("post-disconnect begin"),
        "direct"
    );
    assert!(listener.next("post-disconnect begin pauses"));
    assert!(capture_pause_end(&successor_proxy, 32).is_ok());
    assert!(!listener.next("successor end releases"));

    drop(successor_proxy);
    drop(successor);
    listener.close();
    server.close().expect("close serving connection");
    observer.join().expect("serving drainer must exit cleanly");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn capture_pause_begin_never_binds_dead_sender_under_disconnect_race() {
    use std::sync::atomic::{AtomicBool, Ordering};

    // Focused concurrency seam for the bind/disconnect race: the
    // disconnect side records the fence (`gone`) and then runs the
    // drainer's release hook, exactly like the serving drainer. The
    // bind checks the fence inside the same state-lock critical
    // section as the insert, so in every interleaving the dead
    // sender ends unbound: either the bind refuses, or it binds
    // first and the hook releases it. A check-then-lock bind could
    // slip between the fence record and the hook's empty fast path
    // and stay bound until TTL; this loop must never observe that.
    let bus = PrivateBus::start();
    let connection = bus.session();
    let async_connection = connection.inner().clone();
    for _ in 0..100 {
        let capture = super::capture_pause::CapturePause::new(Host::Kde);
        let gone = Arc::new(AtomicBool::new(false));
        let barrier = Arc::new(std::sync::Barrier::new(3));

        let begin_capture = Arc::clone(&capture);
        let begin_gone = Arc::clone(&gone);
        let begin_barrier = Arc::clone(&barrier);
        let begin_connection = async_connection.clone();
        let begin_thread = std::thread::spawn(move || {
            let check = move || begin_gone.load(Ordering::SeqCst);
            begin_barrier.wait();
            async_io::block_on(begin_capture.begin(&begin_connection, ":1.42", 7, 10_000, &check))
        });

        let release_capture = Arc::clone(&capture);
        let release_gone = Arc::clone(&gone);
        let release_barrier = Arc::clone(&barrier);
        let release_connection = async_connection.clone();
        let release_thread = std::thread::spawn(move || {
            release_barrier.wait();
            release_gone.store(true, Ordering::SeqCst);
            release_capture.release_on_disconnect(":1.42", &release_connection);
        });

        barrier.wait();
        let _ = begin_thread.join().expect("begin thread must finish");
        release_thread.join().expect("release thread must finish");
        assert!(
            !capture.is_paused(),
            "a sender disconnected mid-begin must never stay bound"
        );
    }
}

#[test]
fn capture_pause_introspect_advertises_changed_signal() {
    let bus = PrivateBus::start();
    let (server, _auth, observer, _capture, root) = serve_gnome_capture_endpoint(&bus);
    let client = bus.session();

    let reply = client
        .call_method(
            Some(SERVICE),
            OBJECT,
            Some("org.freedesktop.DBus.Introspectable"),
            "Introspect",
            &(),
        )
        .expect("introspect must answer");
    let xml: String = reply.body().deserialize().expect("introspection is XML");
    assert!(
        xml.contains(r#"<signal name="CapturePauseChanged">"#),
        "introspection must advertise the signal: {xml}"
    );
    assert!(
        xml.contains(r#"<arg name="paused" type="b"#),
        "the signal argument must be boolean `paused`: {xml}"
    );
    for method in ["BeginCapturePause", "RenewCapturePause", "EndCapturePause"] {
        assert!(
            xml.contains(&format!(r#"<method name="{method}">"#)),
            "introspection must advertise {method}: {xml}"
        );
    }

    drop(client);
    server.close().expect("close serving connection");
    observer.join().expect("serving drainer must exit cleanly");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn capture_pause_kde_host_begin_is_unsupported_without_gnome_signal() {
    let bus = PrivateBus::start();
    let endpoint = PlannerEndpoint::without_intent_store();
    let capture = endpoint.capture_pause.clone();
    let (server, _auth, observer) = serve_world_armed(&bus, endpoint);
    let listener = CapturePauseListener::start(&bus);
    let pid = std::process::id();

    let client = bus.session();
    let proxy = intent_proxy(&client);
    capture_pause_warm(&proxy);
    // No KGlobalAccel block exists in this slice, so KDE must not
    // claim a direct pause it cannot effect: after same-UID auth the
    // route answers the fixed unsupported-operation error and no
    // lease or signal ever appears.
    assert_eq!(
        capture_pause_error_name(
            capture_pause_begin(&proxy, pid, 51, 10_000).expect_err("kde begin unsupported")
        ),
        "com.omnitiler.Planner1.UnsupportedOperation"
    );
    assert!(!capture.is_paused(), "kde begin arms nothing");
    listener.assert_none("kde must not emit the GNOME signal");
    assert_eq!(
        capture_pause_error_name(
            capture_pause_renew(&proxy, 51, 10_000).expect_err("kde renew unsupported")
        ),
        "com.omnitiler.Planner1.UnsupportedOperation"
    );
    assert_eq!(
        capture_pause_error_name(capture_pause_end(&proxy, 51).expect_err("kde end unsupported")),
        "com.omnitiler.Planner1.UnsupportedOperation"
    );
    listener.assert_none("kde end must not emit the GNOME signal");

    drop(proxy);
    drop(client);
    listener.close();
    server.close().expect("close serving connection");
    observer.join().expect("serving drainer must exit cleanly");
}
