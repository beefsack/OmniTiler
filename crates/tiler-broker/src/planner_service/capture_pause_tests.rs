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
    // Keep handshakes on the test shortcut backend and an isolated
    // ledger: these tests assert bootstrap ordering only, and the
    // production reapply would do real-session/GSettings work before
    // the reply.
    let endpoint = PlannerEndpoint::with_host_and_intent_root(Host::Gnome, root.clone())
        .with_shortcut_preimage_path(shortcut_ledger_path(&root))
        .with_shortcut_backend_for_test(Arc::new(|_, _, _| Ok(())));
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
/// One ordered message off the joined owner's unfiltered socket
/// stream: either a `CapturePauseChanged` signal (with header
/// destination: `None` = broadcast transition, `Some` = unicast
/// bootstrap) and payload, or a method reply correlated by
/// reply-serial, each stamped with its receive position so
/// signal-before-reply order is asserted on the same stream, not
/// inferred from separate channels completing at unknown times.
enum JoinedMessage {
    Signal {
        position: zbus::message::Sequence,
        destination: Option<String>,
        paused: bool,
    },
    Reply {
        position: zbus::message::Sequence,
        serial: std::num::NonZeroU32,
        body: String,
    },
}

/// The owner's stdin for raw observations: one thread owns the
/// connection's unfiltered [`zbus::MessageStream`] - the same
/// plumbing shape as [`CapturePauseListener`], minus its
/// signal-only filtering - and forwards every correlated reply
/// and `CapturePauseChanged` signal in stream order. The socket
/// reader broadcasts every received message to this stream
/// before completing any pending call, so stream order here is
/// socket receive order. `DiscoverWorld` is sent as an ordinary
/// pending call on the async connection (no `NoReplyExpected`
/// reader race: the reply future carries its `recv_position`,
/// and the stream forwards the same message by reply-serial).
struct JoinedCapturePauseListener {
    signals: Receiver<JoinedMessage>,
    async_connection: zbus::Connection,
}

impl JoinedCapturePauseListener {
    fn start(connection: &Connection) -> Self {
        let async_connection = connection.inner().clone();
        // Unfiltered stream first, so no signal can race the match
        // registration below (same ordering as CapturePauseListener).
        let stream = zbus::MessageStream::from(&async_connection);
        connection
            .call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus"),
                "AddMatch",
                &("type='signal',path='/com/omnitiler/Planner',\
                     interface='com.omnitiler.Planner1',member='CapturePauseChanged'",),
            )
            .expect("joined listener AddMatch must register");
        let (sender, signals) = mpsc::channel();
        std::thread::spawn(move || {
            let mut stream = stream;
            while let Some(message) = async_io::block_on(std::future::poll_fn(|cx| {
                <_ as zbus::export::futures_core::stream::Stream>::poll_next(
                    std::pin::Pin::new(&mut stream),
                    cx,
                )
            })) {
                let Ok(message) = message else { break };
                let header = message.header();
                let position = message.recv_position();
                if header.message_type() == zbus::message::Type::Signal
                    && header
                        .member()
                        .is_some_and(|member| member.as_str() == "CapturePauseChanged")
                {
                    let Ok((paused,)): Result<(bool,), _> = message.body().deserialize() else {
                        continue;
                    };
                    let destination = header.destination().map(|name| name.to_string());
                    if sender
                        .send(JoinedMessage::Signal {
                            position,
                            destination,
                            paused,
                        })
                        .is_err()
                    {
                        break;
                    }
                } else if header.message_type() == zbus::message::Type::MethodReturn {
                    let Ok((body,)): Result<(String,), _> = message.body().deserialize() else {
                        continue;
                    };
                    let Some(reply_serial) = header.reply_serial() else {
                        continue;
                    };
                    if sender
                        .send(JoinedMessage::Reply {
                            position,
                            serial: reply_serial,
                            body,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }
        });
        Self {
            signals,
            async_connection,
        }
    }

    /// Send a `DiscoverWorld` call ordinary-fashion and return
    /// its serial; the reply is correlated on this stream by
    /// reply-serial. (zbus 5.19's pending-call future is
    /// crate-private, so the stream copy is the observable.)
    fn discover(&self, request: &str) -> std::num::NonZeroU32 {
        let message =
            zbus::message::Message::method_call(OBJECT, crate::world_service::DISCOVERY_METHOD)
                .expect("discover message path")
                .destination(SERVICE)
                .expect("discover destination")
                .interface(INTERFACE)
                .expect("discover interface")
                .build(&(request.to_owned(),))
                .expect("discover body");
        let serial = message.header().primary().serial_num();
        async_io::block_on(self.async_connection.send(&message)).expect("discover send");
        serial
    }

    fn next_message(&self, context: &str) -> JoinedMessage {
        self.signals
            .recv_timeout(Duration::from_secs(3))
            .unwrap_or_else(|error| panic!("{context}: expected joined message: {error}"))
    }

    /// Read until the reply for `serial`: returns every signal
    /// seen first, in stream order, plus the reply body and its
    /// receive position. The caller asserts positions, so a
    /// bootstrap behind its reply fails instead of passing on
    /// channel timing.
    fn reply_with_prior_signals(
        &self,
        serial: std::num::NonZeroU32,
        context: &str,
    ) -> (Vec<PositionedPauseSignal>, zbus::message::Sequence, String) {
        let mut prior = Vec::new();
        loop {
            match self.next_message(context) {
                JoinedMessage::Signal {
                    position,
                    destination,
                    paused,
                } => prior.push((position, destination, paused)),
                JoinedMessage::Reply {
                    position,
                    serial: reply_serial,
                    body,
                } if reply_serial == serial => return (prior, position, body),
                JoinedMessage::Reply { .. } => {}
            }
        }
    }
}

type PositionedPauseSignal = (zbus::message::Sequence, Option<String>, bool);

fn reply_and_replay_completion(
    joined: &JoinedCapturePauseListener,
    serial: std::num::NonZeroU32,
    owner: &str,
    lease_paused: bool,
    context: &str,
) -> String {
    let (prior, reply_position, body) = joined.reply_with_prior_signals(serial, context);
    let Some(((position, destination, paused), rest)) = prior.split_first() else {
        panic!("{context}: replay bootstrap must precede the reply");
    };
    assert!(*position < reply_position, "{context}: bootstrap order");
    assert_eq!(destination.as_deref(), Some(owner), "{context}: bootstrap owner");
    assert!(*paused, "{context}: bootstrap must pause the binder");
    match rest {
        [] => assert_completion_signal(joined, owner, lease_paused, context),
        [(completion_position, destination, paused)] => {
            assert!(
                *position < *completion_position && *completion_position < reply_position,
                "{context}: replay completion order"
            );
            assert_eq!(destination.as_deref(), Some(owner), "{context}: completion owner");
            assert_eq!(*paused, lease_paused, "{context}: completion lease state");
        }
        _ => panic!("{context}: unexpected replay signals before the reply: {prior:?}"),
    }
    body
}

#[test]
fn capture_pause_bootstrap_unicasts_current_state_to_joining_owner() {
    // Order is asserted on the joiner's single socket stream: the
    // raw iterator thread forwards signals and the correlated
    // `DiscoverWorld` reply in receive order, each stamped with
    // `recv_position`, so "bootstrap before reply" is a position
    // comparison on one stream, not channel-completion timing.
    // Absence checks ride the next correlated reply/transition
    // barriers instead of fixed timeouts: everything before that
    // barrier on the stream is already drained.
    let bus = PrivateBus::start();
    let (server, _auth, observer, _capture, root) = serve_gnome_capture_endpoint(&bus);
    let watcher = CapturePauseListener::start(&bus);
    let pid = std::process::id();

    // Lease holder on its own connection, warmed and armed.
    let client = bus.session();
    let client_proxy = intent_proxy(&client);
    capture_pause_warm(&client_proxy);
    assert_eq!(
        capture_pause_begin(&client_proxy, pid, 61, 10_000).expect("holder begin"),
        "direct"
    );
    assert!(watcher.next("holder begin pauses"));

    // Fresh joiner: claims the trusted name, starts the ordered
    // stream pre-handshake, warms through the blocking proxy (its
    // reply is demuxed by zbus and never reaches the iterator as a
    // forwarded message), then handshakes fire-and-forget so the
    // reply lands on this same stream.
    let owner = bus.session();
    owner
        .request_name(gnome_trusted_name())
        .expect("claim GNOME Shell name");
    let owner_unique = owner.unique_name().expect("owner unique name").to_string();
    let joined = JoinedCapturePauseListener::start(&owner);
    let proxy = intent_proxy(&owner);
    capture_pause_warm(&proxy);

    let serial = joined.discover(&lcgn_handshake("adapter-cap-1", "hs-cap-1"));
    let reply_body =
        reply_and_replay_completion(&joined, serial, &owner_unique, true, "handshake reply");
    let handshake: serde_json::Value =
        serde_json::from_str(&reply_body).expect("handshake reply is JSON");
    assert_eq!(handshake["type"], "handshake-reply", "{handshake}");
    assert_eq!(handshake["kind"], "", "{handshake}");

    watcher.assert_none("bootstrap and completion stay unicast");

    // Settings never bootstrap: the correlated settings reply
    // barrier proves no signal preceded it on this stream.
    let generation = handshake["gen"]
        .as_str()
        .expect("handshake generation")
        .to_owned();
    let settings_serial = joined.discover(&lcgn_settings(
        "adapter-cap-1",
        &generation,
        "settings-cap-1",
        1,
    ));
    let (prior, _settings_position, settings_body) =
        joined.reply_with_prior_signals(settings_serial, "settings reply");
    let settings: serde_json::Value =
        serde_json::from_str(&settings_body).expect("settings reply is JSON");
    assert_eq!(settings["status"], "accepted", "{settings}");
    assert!(prior.is_empty(), "settings must not bootstrap: {prior:?}");

    // Malformed discovery never bootstraps, same barrier proof.
    let malformed_serial = joined.discover("{\"type\":\"bogus\"");
    let (prior, _malformed_position, malformed_body) =
        joined.reply_with_prior_signals(malformed_serial, "malformed reply");
    let malformed: serde_json::Value =
        serde_json::from_str(&malformed_body).expect("malformed reply is JSON");
    assert_eq!(malformed["outcome"], "rejected", "{malformed}");
    assert!(
        prior.is_empty(),
        "rejected discovery must not bootstrap: {prior:?}"
    );

    // End the lease from the holder: the transition is broadcast
    // and reaches the joiner as exactly one signal.
    assert!(capture_pause_end(&client_proxy, 61).is_ok());
    assert!(!watcher.next("holder end releases"));
    match joined.next_message("broadcast release") {
        JoinedMessage::Signal {
            destination,
            paused,
            ..
        } => {
            assert_eq!(destination, None, "transitions stay broadcast");
            assert!(!paused, "release reports unpaused");
        }
        JoinedMessage::Reply { .. } => {
            panic!("expected broadcast release signal, got a reply")
        }
    }

    // A second accepted handshake bootstraps `true` again (the new
    // replay holds the pause), strictly before its correlated
    // reply; its sweep completion then unicasts the released
    // lease state, `false`.
    let serial2 = joined.discover(&lcgn_handshake("adapter-cap-1", "hs-cap-2"));
    let reply_body2 =
        reply_and_replay_completion(&joined, serial2, &owner_unique, false, "second handshake reply");
    let handshake2: serde_json::Value =
        serde_json::from_str(&reply_body2).expect("second handshake reply is JSON");
    assert_eq!(handshake2["type"], "handshake-reply", "{handshake2}");
    watcher.assert_none("second bootstrap stays unicast");

    watcher.close();
    drop(proxy);
    drop(client_proxy);
    drop(client);
    server.close().expect("close serving connection");
    observer.join().expect("serving drainer must exit cleanly");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn capture_pause_bootstrap_covers_resume_grant_only() {
    // The resume arm of the joining bootstrap: a refused resume and a
    // duplicate grant never bootstrap, a lifecycle hint never
    // bootstraps, and the accepted resume grant unicasts the live
    // pause state strictly before its correlated reply. A non-owner
    // handshake is refused before any broker call exists, so it can
    // never bootstrap on either stream. Bootstrap is a pure read:
    // the lease stays bound throughout.
    let bus = PrivateBus::start();
    let (server, _auth, observer, capture, root) = serve_gnome_capture_endpoint(&bus);
    let watcher = CapturePauseListener::start(&bus);
    let pid = std::process::id();

    let client = bus.session();
    let client_proxy = intent_proxy(&client);
    capture_pause_warm(&client_proxy);
    assert_eq!(
        capture_pause_begin(&client_proxy, pid, 63, 10_000).expect("holder begin"),
        "direct"
    );
    assert!(watcher.next("holder begin pauses"));

    let owner = bus.session();
    owner
        .request_name(gnome_trusted_name())
        .expect("claim GNOME Shell name");
    let owner_unique = owner.unique_name().expect("owner unique name").to_string();
    let joined = JoinedCapturePauseListener::start(&owner);
    let proxy = intent_proxy(&owner);
    capture_pause_warm(&proxy);

    let serial = joined.discover(&lcgn_handshake("adapter-cap-1", "hs-cap-r1"));
    let reply_body =
        reply_and_replay_completion(&joined, serial, &owner_unique, true, "handshake reply");
    let handshake: serde_json::Value =
        serde_json::from_str(&reply_body).expect("handshake reply is JSON");
    assert_eq!(handshake["type"], "handshake-reply", "{handshake}");
    let generation = handshake["gen"]
        .as_str()
        .expect("handshake generation")
        .to_owned();

    let settings_serial = joined.discover(&lcgn_settings(
        "adapter-cap-1",
        &generation,
        "settings-cap-r1",
        1,
    ));
    let (prior, _position, settings_body) =
        joined.reply_with_prior_signals(settings_serial, "settings reply");
    let settings: serde_json::Value =
        serde_json::from_str(&settings_body).expect("settings reply is JSON");
    assert_eq!(settings["status"], "accepted", "{settings}");
    assert!(prior.is_empty(), "settings must not bootstrap: {prior:?}");

    // Ready capture, then suspend: the hint acknowledgement is a
    // lifecycle-reply, never a bootstrap.
    let proof = lcgn_capture(
        &proxy,
        &lcgn_envelope(
            "adapter-cap-1",
            &generation,
            "src-cap-r1",
            1,
            &[("win-a", "native-1")],
        ),
    );
    assert_eq!(proof["ready"], true, "{proof}");

    let suspend_serial = joined.discover(&lcgn_suspend_hint(
        "adapter-cap-1",
        "susp-cap-r1",
        &generation,
    ));
    let (prior, _position, suspend_body) =
        joined.reply_with_prior_signals(suspend_serial, "suspend reply");
    let suspended: serde_json::Value =
        serde_json::from_str(&suspend_body).expect("suspend reply is JSON");
    assert_eq!(suspended["type"], "lifecycle-reply", "{suspended}");
    assert!(
        prior.is_empty(),
        "lifecycle hints must not bootstrap: {prior:?}"
    );

    // A refused resume leaves the suspended session unchanged and
    // bootstraps nothing; the grant that follows unicasts the live
    // pause strictly before its correlated reply.
    let refused_serial = joined.discover(&lcgn_resume_request(
        "adapter-cap-2",
        "resume-cap-r0",
        9,
        false,
    ));
    let (prior, _position, refused_body) =
        joined.reply_with_prior_signals(refused_serial, "refused resume reply");
    let refused: serde_json::Value =
        serde_json::from_str(&refused_body).expect("refused resume reply is JSON");
    assert_eq!(refused["kind"], "resume-unavailable", "{refused}");
    assert!(
        prior.is_empty(),
        "refused resume must not bootstrap: {prior:?}"
    );

    let grant_serial = joined.discover(&lcgn_resume_request(
        "adapter-cap-2",
        "resume-cap-r1",
        2,
        false,
    ));
    let (prior, grant_position, grant_body) =
        joined.reply_with_prior_signals(grant_serial, "resume grant reply");
    let grant: serde_json::Value =
        serde_json::from_str(&grant_body).expect("resume grant reply is JSON");
    assert_eq!(grant["type"], "resume-reply", "{grant}");
    assert_eq!(prior.len(), 1, "accepted resume bootstraps once: {prior:?}");
    let (bootstrap_position, destination, paused) = &prior[0];
    assert_eq!(
        destination.as_deref(),
        Some(owner_unique.as_str()),
        "resume bootstrap must unicast to the resuming owner"
    );
    assert!(*paused, "resume bootstrap reports the live pause");
    assert!(
        *bootstrap_position < grant_position,
        "resume bootstrap must precede its correlated reply on this stream"
    );

    // A duplicate grant is refused without replaying the bootstrap.
    let duplicate_serial = joined.discover(&lcgn_resume_request(
        "adapter-cap-2",
        "resume-cap-r1",
        2,
        false,
    ));
    let (prior, _position, duplicate_body) =
        joined.reply_with_prior_signals(duplicate_serial, "duplicate resume reply");
    let duplicate: serde_json::Value =
        serde_json::from_str(&duplicate_body).expect("duplicate resume reply is JSON");
    assert_eq!(duplicate["kind"], "resume-unavailable", "{duplicate}");
    assert!(
        prior.is_empty(),
        "duplicate resume must not bootstrap: {prior:?}"
    );

    // A non-owner handshake never reaches the bootstrap gate.
    let stranger = bus.session();
    let stranger_joined = JoinedCapturePauseListener::start(&stranger);
    let stranger_proxy = intent_proxy(&stranger);
    capture_pause_warm(&stranger_proxy);
    let stranger_serial = stranger_joined.discover(&lcgn_handshake("adapter-cap-1", "hs-cap-r9"));
    let (prior, _position, stranger_body) =
        stranger_joined.reply_with_prior_signals(stranger_serial, "non-owner handshake reply");
    let refusal: serde_json::Value =
        serde_json::from_str(&stranger_body).expect("non-owner handshake reply is JSON");
    assert_eq!(refusal["outcome"], "rejected", "{refusal}");
    assert!(
        prior.is_empty(),
        "non-owner handshake must not bootstrap: {prior:?}"
    );

    // Every bootstrap above was unicast: the broadcast watcher saw
    // nothing, and the lease itself was never touched.
    watcher.assert_none("no bootstrap ever broadcasts");
    assert!(capture.is_paused(), "bootstrap never releases the lease");
    assert!(capture_pause_end(&client_proxy, 63).is_ok());
    assert!(!watcher.next("holder end releases"));

    watcher.close();
    drop(proxy);
    drop(stranger_proxy);
    drop(client_proxy);
    drop(client);
    server.close().expect("close serving connection");
    observer.join().expect("serving drainer must exit cleanly");
    let _ = std::fs::remove_dir_all(root);
}

fn next_pause_signal(
    joined: &JoinedCapturePauseListener,
    context: &str,
) -> (Option<String>, bool) {
    match joined.next_message(context) {
        JoinedMessage::Signal {
            destination, paused, ..
        } => (destination, paused),
        JoinedMessage::Reply { .. } => panic!("{context}: expected signal, got a reply"),
    }
}

#[test]
fn capture_replay_install_ordered_by_fence_order_and_revoked_install_sends_nothing() {
    use super::shortcut_preimage::FenceOrder;
    use std::sync::atomic::{AtomicBool, Ordering};
    use super::capture_pause::ReplayInstall;
    let bus = PrivateBus::start();
    let (server, _auth, observer, capture, root) = serve_gnome_capture_endpoint(&bus);
    let serving = server.inner().clone();
    let owner = bus.session();
    let owner_unique = owner.unique_name().expect("owner unique").to_string();
    let joined = JoinedCapturePauseListener::start(&owner);

    let current = Arc::new(AtomicBool::new(true));
    let check = {
        let current = Arc::clone(&current);
        move || current.load(Ordering::SeqCst)
    };
    let order2 = FenceOrder::Local(2);
    let order1 = FenceOrder::Local(1);

    // Newer order installs first and owns the gate.
    let install2 = async_io::block_on(capture.begin_replay(
        &serving,
        &owner_unique,
        &order2,
        &check,
    ));
    let ReplayInstall::Installed(token2) = install2 else {
        panic!("newer install must succeed, got {install2:?}");
    };
    assert_eq!(
        next_pause_signal(&joined, "newer install bootstrap"),
        (Some(owner_unique.clone()), true)
    );

    // Delayed older order installs nothing and bootstraps only
    // the current effective state (`true` from the successor).
    let install1 = async_io::block_on(capture.begin_replay(
        &serving,
        &owner_unique,
        &order1,
        &check,
    ));
    assert!(
        matches!(install1, ReplayInstall::Superseded),
        "older install must be superseded, got {install1:?}"
    );
    assert_eq!(
        next_pause_signal(&joined, "older install bootstrap"),
        (Some(owner_unique.clone()), true)
    );

    // The successor finisher alone releases, reporting the lease
    // state (no lease: `false`); the older has no token to finish.
    let finished = async_io::block_on(capture.finish_replay(
        token2,
        &serving,
        &owner_unique,
        &check,
    ));
    assert!(finished, "installed finisher must clear");
    assert_eq!(
        next_pause_signal(&joined, "successor finish"),
        (Some(owner_unique.clone()), false)
    );

    // Revoked receipt at install: nothing installed, nothing
    // sent - the next signal is the emit_current barrier's own.
    current.store(false, Ordering::SeqCst);
    let revoked = async_io::block_on(capture.begin_replay(
        &serving,
        &owner_unique,
        &FenceOrder::Local(3),
        &check,
    ));
    assert!(
        matches!(revoked, ReplayInstall::Revoked),
        "revoked install must refuse, got {revoked:?}"
    );
    assert!(
        async_io::block_on(capture.emit_current_to(&serving, &owner_unique)),
        "emit_current barrier must send"
    );
    assert_eq!(
        next_pause_signal(&joined, "emit_current barrier after revoked install"),
        (Some(owner_unique.clone()), false),
        "revoked install must send nothing before the barrier"
    );

    drop(joined);
    drop(owner);
    server.close().expect("close serving connection");
    observer.join().expect("serving drainer must exit cleanly");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn capture_replay_finish_checks_receipt_inside_lock_and_reaps_expired_lease() {
    use super::shortcut_preimage::FenceOrder;
    use std::sync::atomic::{AtomicBool, Ordering};
    use super::capture_pause::ReplayInstall;
    let bus = PrivateBus::start();
    let (server, _auth, observer, capture, root) = serve_gnome_capture_endpoint(&bus);
    let serving = server.inner().clone();
    let watcher = CapturePauseListener::start(&bus);
    let pid = std::process::id();

    // Independent Settings lease stands before the replay install.
    let holder = bus.session();
    let holder_proxy = intent_proxy(&holder);
    capture_pause_warm(&holder_proxy);
    assert_eq!(
        capture_pause_begin(&holder_proxy, pid, 81, 10_000).expect("holder begin"),
        "direct"
    );
    assert!(watcher.next("holder begin pauses"));

    let owner = bus.session();
    let owner_unique = owner.unique_name().expect("owner unique").to_string();
    let joined = JoinedCapturePauseListener::start(&owner);

    let current = Arc::new(AtomicBool::new(true));
    let check = {
        let current = Arc::clone(&current);
        move || current.load(Ordering::SeqCst)
    };
    let install = async_io::block_on(capture.begin_replay(
        &serving,
        &owner_unique,
        &FenceOrder::Local(1),
        &check,
    ));
    let ReplayInstall::Installed(token) = install else {
        panic!("install must succeed, got {install:?}");
    };
    assert_eq!(
        next_pause_signal(&joined, "replay install bootstrap"),
        (Some(owner_unique.clone()), true)
    );

    // Park the finisher on the emission lock, rotate the receipt
    // stale while it is parked, then release: currency is judged
    // inside the lock, so it clears without sending. The lease
    // is expired in place first, so the matching finish must
    // also reap it silently (no later broadcast `false`).
    capture.expire_lease_in_place();
    let held = async_io::block_on(capture.acquire_emit_lock_for_test());
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (done_tx, done_rx) = mpsc::channel::<bool>();
    let finisher_capture = Arc::clone(&capture);
    let finisher_serving = serving.clone();
    let finisher_owner = owner_unique.clone();
    let finisher_current = Arc::clone(&current);
    std::thread::spawn(move || {
        let check = move || finisher_current.load(Ordering::SeqCst);
        let _ = entered_tx.send(());
        let cleared = async_io::block_on(finisher_capture.finish_replay(
            token,
            &finisher_serving,
            &finisher_owner,
            &check,
        ));
        let _ = done_tx.send(cleared);
    });
    entered_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("finisher reached finish_replay");
    current.store(false, Ordering::SeqCst);
    drop(held);
    let cleared = done_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("finisher completed");
    assert!(cleared, "matching finisher clears even when revoked");

    // Barrier: emit_current reports the cleared overlay and the
    // silently reaped lease as one unicast `false`. A stale
    // finisher send or a wedged overlay would prepend signals
    // (or report `true`) on this stream first.
    assert!(
        async_io::block_on(capture.emit_current_to(&serving, &owner_unique)),
        "emit_current barrier must send"
    );
    assert_eq!(
        next_pause_signal(&joined, "emit_current barrier after parked finish"),
        (Some(owner_unique.clone()), false)
    );
    assert!(!capture.is_paused(), "expired lease was reaped by finish");

    drop(joined);
    drop(holder_proxy);
    drop(holder);
    watcher.close();
    drop(owner);
    server.close().expect("close serving connection");
    observer.join().expect("serving drainer must exit cleanly");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn capture_pause_expired_lease_reaps_before_bootstrap_and_rearm_resignals() {
    // H2 closure, deterministic: hold the emission lock, expire the
    // bound lease in place (its watcher cannot reap while parked),
    // then drive the bootstrap body under the held lock. The lease
    // is reaped, its release broadcasts first, and only then does
    // the unicast follow. The re-arm after the reap still owes its
    // `true` because no live lease preceded it, while a direct
    // re-arm over an expired predecessor (no bootstrap reap) also
    // owes `true` because presence is not liveness.
    let bus = PrivateBus::start();
    let (server, _auth, observer, capture, root) = serve_gnome_capture_endpoint(&bus);
    let watcher = CapturePauseListener::start(&bus);
    let pid = std::process::id();

    let client = bus.session();
    let client_proxy = intent_proxy(&client);
    capture_pause_warm(&client_proxy);
    assert_eq!(
        capture_pause_begin(&client_proxy, pid, 71, 10_000).expect("holder begin"),
        "direct"
    );
    assert!(watcher.next("holder begin pauses"));

    let owner = bus.session();
    owner
        .request_name(gnome_trusted_name())
        .expect("claim GNOME Shell name");
    let owner_unique = owner.unique_name().expect("owner unique name").to_string();
    let joined = JoinedCapturePauseListener::start(&owner);
    let proxy = intent_proxy(&owner);
    capture_pause_warm(&proxy);

    // Hold the emission lock and expire in place: the watcher parks.
    let held = async_io::block_on(capture.acquire_emit_lock_for_test());
    capture.expire_lease_in_place();
    assert!(!capture.is_paused(), "expired lease reads unpaused");
    let serving = server.inner().clone();
    let sent = async_io::block_on(capture.emit_current_locked(&serving, &owner_unique));
    assert!(sent, "bootstrap send must queue");
    drop(held);

    // The reap broadcast precedes the unicast on the joiner stream:
    // correlated by receive position on the same socket, first the
    // broadcast `false`, then the unicast `false`, exactly once each.
    // (Reply frames on this stream, e.g. the warm-up reply, are
    // skipped: only signals carry the ordering under test.)
    let next_signal = |context: &str| loop {
        match joined.next_message(context) {
            JoinedMessage::Signal {
                position,
                destination,
                paused,
            } => break (position, destination, paused),
            JoinedMessage::Reply { .. } => continue,
        }
    };
    let (first_position, first_destination, first_paused) = next_signal("reap broadcast");
    assert_eq!(first_destination, None, "reap stays a broadcast transition");
    assert!(!first_paused, "reap reports unpaused");
    let (second_position, second_destination, second_paused) = next_signal("bootstrap after reap");
    assert!(
        first_position < second_position,
        "reap precedes its unicast"
    );
    assert_eq!(second_destination.as_deref(), Some(owner_unique.as_str()));
    assert!(!second_paused, "bootstrap reports the reaped pause");
    assert!(!watcher.next("watcher sees the reap broadcast"));

    // Re-arm from the holder: no live lease preceded it, so `true` is
    // owed again and the joiner is live-paused once more.
    assert_eq!(
        capture_pause_begin(&client_proxy, pid, 72, 10_000).expect("re-arm after reap"),
        "direct"
    );
    assert!(watcher.next("re-arm signals true"));
    let (_position, destination, paused) = next_signal("re-arm broadcast");
    assert_eq!(destination, None);
    assert!(paused, "re-arm reports paused");

    // Direct re-arm over an expired predecessor without a bootstrap:
    // expire in place again, then begin anew. Presence is not
    // liveness, so the fresh arm still owes `true`. The expired
    // predecessor's watcher either loses the emission lock to this
    // re-arm and goes silent on supersession, or wins it and reaps
    // first (one broadcast `false`): its thread may only read the
    // lease after the in-place expiry, so silence is not guaranteed.
    // Either way `true` is last; no stale `false` may follow it.
    assert!(capture_pause_end(&client_proxy, 72).is_ok());
    assert!(!watcher.next("end releases"));
    let (_position, destination, paused) = next_signal("end broadcast");
    assert_eq!(destination, None);
    assert!(!paused);
    assert_eq!(
        capture_pause_begin(&client_proxy, pid, 73, 10_000).expect("third begin"),
        "direct"
    );
    assert!(watcher.next("third begin pauses"));
    let (_position, destination, paused) = next_signal("third begin broadcast");
    assert_eq!(destination, None);
    assert!(paused);
    capture.expire_lease_in_place();
    assert_eq!(
        capture_pause_begin(&client_proxy, pid, 74, 10_000).expect("re-arm over expired"),
        "direct"
    );
    // Drain the watcher stream to the re-arm `true`, accepting at
    // most one preceding reap `false`, then prove nothing trails it.
    let mut watcher_reap = false;
    loop {
        if watcher.next("expired re-arm signals true") {
            break;
        }
        assert!(
            !watcher_reap,
            "at most one reap false precedes the re-arm true"
        );
        watcher_reap = true;
    }
    watcher.assert_none("no stale false after the re-arm true");
    // The joiner stream carries the same broadcast sequence; drain
    // it to its `true` so the final end stays aligned on both.
    let mut joiner_reap = false;
    loop {
        let (_position, destination, paused) = next_signal("expired re-arm broadcast");
        assert_eq!(destination, None);
        if paused {
            break;
        }
        assert!(
            !joiner_reap,
            "at most one reap false precedes the re-arm true"
        );
        joiner_reap = true;
    }
    assert_eq!(
        joiner_reap, watcher_reap,
        "both listeners carry the same broadcast sequence"
    );
    assert!(capture.is_paused(), "re-arm over expired predecessor holds");

    assert!(capture_pause_end(&client_proxy, 74).is_ok());
    assert!(!watcher.next("final end releases"));

    watcher.close();
    drop(proxy);
    drop(client_proxy);
    drop(client);
    server.close().expect("close serving connection");
    observer.join().expect("serving drainer must exit cleanly");
    let _ = std::fs::remove_dir_all(root);
}

// Deterministic reap-first ordering: expire the bound lease in
// place, wake its watcher, and observe the reap `false` before
// re-arming. Both watcher-thread starts reach the reap: one
// already parked in the expiry wait wakes, recomputes a zero wait
// from the moved deadline, and reaps; one that only starts running
// after the expiry reads the past deadline on its first pass and
// reaps the same way (the wake is lost, the first read is not).
// This is the ordering the expired-rearm test must tolerate: the
// reap `false` legitimately precedes the re-arm `true`, and no
// `false` may ever follow that `true`.
#[test]
fn capture_pause_watcher_reap_before_rearm_signals_false_then_true() {
    let bus = PrivateBus::start();
    let (server, _auth, observer, capture, root) = serve_gnome_capture_endpoint(&bus);
    let watcher = CapturePauseListener::start(&bus);
    let pid = std::process::id();

    let client = bus.session();
    let client_proxy = intent_proxy(&client);
    capture_pause_warm(&client_proxy);
    assert_eq!(
        capture_pause_begin(&client_proxy, pid, 81, 10_000).expect("begin"),
        "direct"
    );
    assert!(watcher.next("begin pauses"));

    capture.expire_lease_in_place();
    capture.wake_expiry_watchers_for_test();
    assert!(!watcher.next("watcher reap signals false"));

    assert_eq!(
        capture_pause_begin(&client_proxy, pid, 82, 10_000).expect("re-arm over expired"),
        "direct"
    );
    assert!(watcher.next("re-arm signals true"));
    watcher.assert_none("no stale false after the re-arm true");
    assert!(capture.is_paused(), "re-arm holds the lease");

    assert!(capture_pause_end(&client_proxy, 82).is_ok());
    assert!(!watcher.next("end releases"));

    watcher.close();
    drop(client_proxy);
    drop(client);
    server.close().expect("close serving connection");
    observer.join().expect("serving drainer must exit cleanly");
    let _ = std::fs::remove_dir_all(root);
}
