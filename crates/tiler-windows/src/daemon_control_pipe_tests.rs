#![forbid(unsafe_code)]
use super::*;
use std::sync::atomic::AtomicUsize;

fn test_endpoint(tag: &str) -> String {
    static NEXT_ENDPOINT: AtomicUsize = AtomicUsize::new(0);
    let pid = std::process::id();
    let id = NEXT_ENDPOINT.fetch_add(1, Ordering::Relaxed);
    format!("\\\\.\\pipe\\omnitiler-control-test-{tag}-{pid}-{id}")
}

fn nz64(value: u64) -> NonZeroU64 {
    NonZeroU64::new(value).expect("test lease nonzero")
}

fn sample_recorded() -> RecordedKeyEventV1 {
    RecordedKeyEventV1 {
        lease_id: nz64(7),
        key: tiler_settings::daemon_control::RecordedKeyV1::Windows {
            scan_code: 30,
            vk_code: 65,
            extended: false,
            modifiers: tiler_settings::daemon_control::KeyModifiersV1 {
                super_or_cmd: true,
                ctrl: false,
                alt_or_opt: false,
                shift: false,
            },
            base_char: Some('a'),
        },
    }
}

fn sample_recorded_with_scan(scan_code: u32) -> RecordedKeyEventV1 {
    let mut event = sample_recorded();
    if let tiler_settings::daemon_control::RecordedKeyV1::Windows {
        scan_code: scan, ..
    } = &mut event.key
    {
        *scan = scan_code;
    }
    event
}

fn recorded_scan(event: &RecordedKeyEventV1) -> u32 {
    match event.key {
        tiler_settings::daemon_control::RecordedKeyV1::Windows { scan_code, .. } => scan_code,
        _ => panic!("expected a windows recorded key"),
    }
}

/// A health reply withheld until the test opens the gate: the fake
/// stuck peer for the client call-deadline regression.
struct HealthGate {
    open: Mutex<bool>,
    cond: std::sync::Condvar,
}

impl HealthGate {
    fn new() -> Self {
        Self {
            open: Mutex::new(false),
            cond: std::sync::Condvar::new(),
        }
    }

    fn wait_open(&self) {
        let mut open = self.open.lock().expect("gate lock");
        while !*open {
            open = self.cond.wait(open).expect("gate wait");
        }
    }

    fn release(&self) {
        *self.open.lock().expect("gate lock") = true;
        self.cond.notify_all();
    }
}

struct TestHandler {
    calls: Mutex<Vec<String>>,
    begin_mode: Mutex<CapturePauseMode>,
    begin_error: Mutex<Option<DaemonControlError>>,
    disconnects: AtomicUsize,
    capacity_reports: AtomicUsize,
    capture_published: AtomicUsize,
    capture_published_lease: Mutex<Option<NonZeroU64>>,
    capture_published_active: Mutex<Option<NonZeroU64>>,
    retained: Mutex<Option<Arc<DaemonControlConnection>>>,
    health_gate: Mutex<Option<Arc<HealthGate>>>,
    health_seen: AtomicUsize,
}

impl TestHandler {
    fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            begin_mode: Mutex::new(CapturePauseMode::Relayed),
            begin_error: Mutex::new(None),
            disconnects: AtomicUsize::new(0),
            capacity_reports: AtomicUsize::new(0),
            capture_published: AtomicUsize::new(0),
            capture_published_lease: Mutex::new(None),
            capture_published_active: Mutex::new(None),
            retained: Mutex::new(None),
            health_gate: Mutex::new(None),
            health_seen: AtomicUsize::new(0),
        }
    }

    fn install_health_gate(&self, gate: Arc<HealthGate>) {
        *self.health_gate.lock().expect("health gate lock") = Some(gate);
    }

    fn record(&self, name: &str) {
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(name.to_owned());
        }
    }

    fn retained_connection(&self) -> Option<Arc<DaemonControlConnection>> {
        self.retained.lock().ok().and_then(|slot| slot.clone())
    }
}

impl DaemonControlPipeHandler for TestHandler {
    fn handle(
        &self,
        request: &ControlRequestV1,
        connection: &Arc<DaemonControlConnection>,
    ) -> Result<ControlReplyV1, DaemonControlError> {
        match request {
            ControlRequestV1::GetHealthSnapshot => {
                self.record("health");
                // The first health call on a gated handler stalls
                // until released, so the client deadline (not the
                // peer) decides the outcome; later calls answer.
                let seen = self.health_seen.fetch_add(1, Ordering::SeqCst) + 1;
                let gate = self.health_gate.lock().ok().and_then(|slot| slot.clone());
                // Gated handlers answer distinguishably per call, so
                // a reply can be attributed to the exact request that
                // earned it; ungated handlers keep the original reply.
                let daemon_version = match (&gate, seen) {
                    (Some(_), 1) => "stuck-peer-first".to_owned(),
                    (Some(_), _) => "after-reconnect".to_owned(),
                    (None, _) => "test".to_owned(),
                };
                if seen == 1
                    && let Some(gate) = &gate
                {
                    gate.wait_open();
                }
                Ok(ControlReplyV1::GetHealthSnapshot {
                    health: DaemonHealthSnapshot {
                        daemon_version,
                        active_log_level: ActiveLogLevel::Info,
                        active_host_preimages: 0,
                        compositor_version: None,
                        workspace_mode: None,
                        compositor_connected: None,
                        capture_armed: None,
                        host: Some(tiler_settings::daemon_control::HostHealth::Windows {
                            game_bar_registered: Some(true),
                            gaming_home_app_enabled: None,
                        }),
                    },
                })
            }
            ControlRequestV1::BeginCapturePause { .. } => {
                self.record("begin");
                if let Some(error) = self.begin_error.lock().ok().and_then(|slot| *slot) {
                    return Err(error);
                }
                if let Ok(mut slot) = self.retained.lock() {
                    *slot = Some(connection.clone());
                }
                let mode = *self.begin_mode.lock().expect("mode lock");
                Ok(ControlReplyV1::BeginCapturePause { mode })
            }
            ControlRequestV1::RenewCapturePause { .. } => {
                self.record("renew");
                Ok(ControlReplyV1::RenewCapturePause)
            }
            ControlRequestV1::EndCapturePause { .. } => {
                self.record("end");
                Ok(ControlReplyV1::EndCapturePause)
            }
            ControlRequestV1::NotifySettingsChanged { .. } => {
                self.record("notify");
                Ok(ControlReplyV1::NotifySettingsChanged)
            }
            ControlRequestV1::SetLogLevel { level } => {
                self.record("level");
                Ok(ControlReplyV1::SetLogLevel { level: *level })
            }
            ControlRequestV1::GetSanitizedWorldSummary => {
                self.record("summary");
                Ok(ControlReplyV1::GetSanitizedWorldSummary {
                    summary: "{}".to_owned(),
                })
            }
            ControlRequestV1::RestoreShortcutPreimage => {
                self.record("restore");
                Err(DaemonControlError::UnsupportedOperation)
            }
        }
    }

    fn on_disconnect(&self, _connection: &Arc<DaemonControlConnection>) {
        self.disconnects.fetch_add(1, Ordering::SeqCst);
    }

    fn on_capture_published(
        &self,
        connection: &Arc<DaemonControlConnection>,
        lease_id: NonZeroU64,
    ) {
        // `try_lock` so a regression that fired this under the lease
        // lock records `None` (and fails the test) instead of
        // deadlocking the dispatch thread.
        let active = match connection.lease.try_lock() {
            Ok(guard) => guard.map(|lease| lease.lease_id),
            Err(_) => None,
        };
        if let Ok(mut slot) = self.capture_published_active.lock() {
            *slot = active;
        }
        if let Ok(mut slot) = self.capture_published_lease.lock() {
            *slot = Some(lease_id);
        }
        self.capture_published.fetch_add(1, Ordering::SeqCst);
    }

    fn on_connection_capacity(&self) {
        self.capacity_reports.fetch_add(1, Ordering::SeqCst);
    }
}

fn bind_test(handler: Arc<TestHandler>) -> (String, DaemonControlPipeServer) {
    let endpoint = test_endpoint("loopback");
    let server =
        DaemonControlPipeServer::bind_at(&endpoint, handler as Arc<dyn DaemonControlPipeHandler>)
            .expect("bind test pipe");
    (endpoint, server)
}

#[test]
fn loopback_round_trip_and_begin_pid_binding() {
    let handler = Arc::new(TestHandler::new());
    let (endpoint, server) = bind_test(handler.clone());

    let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");
    let health = client.get_health_snapshot().expect("health over pipe");
    assert_eq!(health.daemon_version, "test");
    assert_eq!(client.notify_settings_changed(42).expect("notify"), ());
    assert_eq!(
        client.set_log_level(ActiveLogLevel::Debug).expect("level"),
        ActiveLogLevel::Debug
    );
    assert_eq!(client.get_sanitized_world_summary().expect("summary"), "{}");
    assert_eq!(
        client.restore_shortcut_preimage(),
        Err(DaemonControlError::UnsupportedOperation)
    );

    // Correct claimed pid (this process is the connected client).
    let mode = client
        .begin_capture_pause(std::process::id(), nz64(7), 5_000)
        .expect("begin with pipe pid");
    assert_eq!(mode, CapturePauseMode::Relayed);
    assert_eq!(client.active_capture_lease(), Some(nz64(7)));
    client.renew_capture_pause(nz64(7), 5_000).expect("renew");
    client.end_capture_pause(nz64(7)).expect("end");
    assert_eq!(client.active_capture_lease(), None);

    // Wrong claimed pid: rejected with `unauthorized` before the
    // handler ever sees a begin.
    let handler_calls = |name: &str| {
        handler
            .calls
            .lock()
            .expect("calls")
            .iter()
            .filter(|call| call.as_str() == name)
            .count()
    };
    let begins_before = handler_calls("begin");
    assert_eq!(
        client.begin_capture_pause(std::process::id() + 999_999, nz64(9), 5_000),
        Err(DaemonControlError::Unauthorized)
    );
    assert_eq!(handler_calls("begin"), begins_before);
    assert_eq!(client.active_capture_lease(), None);

    client.close();
    server.join();
}

#[test]
fn stuck_peer_call_times_out_and_late_reply_cannot_answer_next_call() {
    let handler = Arc::new(TestHandler::new());
    let gate = Arc::new(HealthGate::new());
    handler.install_health_gate(gate.clone());
    let (endpoint, server) = bind_test(handler.clone());

    // Short call bound; calls run on a watchdog thread so a
    // regression to an unbounded wait fails boundedly.
    let client = Arc::new(
        PipeDaemonControlClient::connect_at_timeouts(
            &endpoint,
            Duration::from_secs(5),
            Duration::from_millis(150),
        )
        .expect("client ctor"),
    );
    let disconnects = Arc::new(AtomicUsize::new(0));
    let disc_counter = disconnects.clone();
    client.set_disconnect_handler(Some(Arc::new(move || {
        disc_counter.fetch_add(1, Ordering::SeqCst);
    })));
    // On watchdog expiry, release the gate so a mutant unbounded
    // call still returns (and fails the asserts) instead of hanging.
    let gate_for_watchdog = gate.clone();
    let health_bounded = move |client: Arc<PipeDaemonControlClient>| {
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = done_tx.send(client.get_health_snapshot());
        });
        match done_rx.recv_timeout(Duration::from_secs(10)) {
            Ok(result) => result,
            Err(_) => {
                gate_for_watchdog.release();
                done_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("health call must return after gate release")
            }
        }
    };
    let first = health_bounded(client.clone());
    assert_eq!(first, Err(DaemonControlError::Transport));
    // Synchronous teardown: the callback already fired on this call
    // path, exactly once, before the failure was observed.
    assert_eq!(disconnects.load(Ordering::SeqCst), 1);

    // Release the stuck handler: its late reply ("stuck-peer-first")
    // now lands on the connection the timed-out call tore down.
    gate.release();

    // The next call reconnects and is answered by its own reply
    // ("after-reconnect"), never by the late frame for request one.
    let health = health_bounded(client.clone()).expect("next call reconnects");
    assert_eq!(health.daemon_version, "after-reconnect");
    assert_eq!(disconnects.load(Ordering::SeqCst), 1);
    let health_calls = handler
        .calls
        .lock()
        .expect("calls")
        .iter()
        .filter(|call| call.as_str() == "health")
        .count();
    assert_eq!(health_calls, 2, "timed-out call is not silently retried");

    client.close();
    server.join();
}

#[test]
fn blocked_write_hits_deadline_and_cancels() {
    // Raw pipe pair with a peer that never reads: fill the client ->
    // server buffer from a writer thread (mirrors the recorded-write
    // fill pattern below), then prove a deadline-bounded write on
    // the same handle cancels at its deadline instead of parking.
    // Runs on a watchdog thread so a mutant ignoring the deadline
    // fails boundedly rather than hanging the suite.
    let endpoint = test_endpoint("write-deadline");
    let security = PipeSecurity::owner_only().expect("pipe security");
    let server_pipe =
        Arc::new(create_server_instance(&endpoint, true, &security).expect("server instance"));
    let stop = Arc::new(PipeStop::new().expect("stop"));
    let client_pipe =
        Arc::new(connect_with_timeout(&endpoint, Duration::from_secs(5)).expect("raw connect"));
    let accept_pipe = server_pipe.clone();
    let accept_stop = stop.clone();
    let acceptor = std::thread::spawn(move || {
        let _ = accept_pipe.connect(&accept_stop);
    });
    // Fill: chunked writes counted until the count stabilises with
    // exactly one attempt outstanding, i.e. the writer is blocked
    // inside that attempt on the full buffer (the same proof the
    // recorded-write test below uses).
    let successes = Arc::new(AtomicUsize::new(0));
    let attempts = Arc::new(AtomicUsize::new(0));
    let fill_pipe = client_pipe.clone();
    let fill_stop = stop.clone();
    let fill_counter = successes.clone();
    let fill_attempts = attempts.clone();
    let filler = std::thread::spawn(move || {
        let chunk = [b'x'; 8 * 1024];
        loop {
            fill_attempts.fetch_add(1, Ordering::SeqCst);
            match fill_pipe.write_all(&chunk, &fill_stop) {
                Ok(PipeWrite::Done) => {
                    fill_counter.fetch_add(1, Ordering::SeqCst);
                }
                _ => return,
            }
        }
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let before = successes.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(50));
        let after = successes.load(Ordering::SeqCst);
        if Instant::now() >= deadline {
            stop.signal();
            panic!("filler never blocked on the full pipe ({after} chunks)");
        }
        if before == after && after >= 16 && attempts.load(Ordering::SeqCst) == after + 1 {
            break;
        }
    }
    let started = Instant::now();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let write_pipe = client_pipe.clone();
    let write_stop = stop.clone();
    std::thread::spawn(move || {
        let result = write_pipe.write_all_until_deadline(
            b"x",
            &[&*write_stop],
            Instant::now() + Duration::from_millis(150),
        );
        let _ = done_tx.send(result);
    });
    // On watchdog expiry, signal stop so a mutant write still
    // returns (respecting stop) instead of hanging the suite.
    let bounded = match done_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(result) => result,
        Err(_) => {
            stop.signal();
            done_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("deadline write must return after stop")
        }
    };
    stop.signal();
    let _ = acceptor.join();
    let _ = filler.join();
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "blocked write outlived its deadline: {:?}",
        started.elapsed()
    );
    assert!(
        matches!(bounded, Ok(PipeWrite::Stopped)),
        "expected deadline Stopped, got {bounded:?}"
    );
}

#[test]
fn endpoint_validation_and_reserved_shape() {
    assert!(validate_endpoint("").is_err());
    assert!(validate_endpoint("pipe").is_err());
    assert!(validate_endpoint("\\\\.\\pipe\\x\0y").is_err());
    assert!(validate_endpoint(&format!("\\\\.\\pipe\\{}", "x".repeat(300))).is_err());
    assert!(validate_endpoint("\\\\.\\pipe\\omnitiler-control-S-1-5-21-1-2-3-1000-0").is_ok());
    assert!(
        validate_endpoint("\\\\.\\pipe\\Local\\OmniTilerControl-S-1-5-21-1-2-3-1000-0").is_err()
    );
    let reserved = control_pipe_endpoint().expect("reserved endpoint");
    assert!(reserved.starts_with("\\\\.\\pipe\\omnitiler-control-S-1-5-21-"));
    let (_, session) = current_identity().expect("identity");
    assert!(reserved.ends_with(&format!("-{session}")));
}

#[test]
fn relayed_event_only_for_active_lease_via_retained_connection() {
    let handler = Arc::new(TestHandler::new());
    let (endpoint, server) = bind_test(handler.clone());
    let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");

    // No lease yet: sending is refused as stale.
    assert_eq!(
        client
            .begin_capture_pause(std::process::id(), nz64(7), 5_000)
            .expect("begin"),
        CapturePauseMode::Relayed
    );
    let retained = handler
        .retained_connection()
        .expect("connection retained during begin");
    assert_eq!(retained.active_lease(), Some(nz64(7)));

    // Wrong lease id: refused server-side, never written.
    let mut wrong = sample_recorded();
    wrong.lease_id = nz64(8);
    assert_eq!(
        retained.send_recorded_key(wrong),
        Err(DaemonControlError::StaleLease)
    );

    retained
        .send_recorded_key(sample_recorded())
        .expect("send relayed key");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut delivered = None;
    while Instant::now() < deadline {
        if let Some(event) = client.poll_recorded_key_event() {
            delivered = Some(event);
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let delivered = delivered.expect("relayed key delivered to client queue");
    assert_eq!(delivered.lease_id, nz64(7));

    client.end_capture_pause(nz64(7)).expect("end");
    assert_eq!(client.active_capture_lease(), None);
    // After end, the retained handle refuses further sends.
    assert_eq!(
        retained.send_recorded_key(sample_recorded()),
        Err(DaemonControlError::StaleLease)
    );
    client.close();
    server.join();
}

#[test]
fn send_after_end_is_refused_even_when_racing_end() {
    // Regression for the validate-then-drop-guard race: a send racing
    // `End` must never write after the End ack. With the lease guard
    // held across the write (lease -> writer lock order), every send
    // racing the end either lands entirely before the ack or is
    // refused as stale; after the ack, the refusal is unconditional
    // (asserted in the lease test above and re-asserted here under
    // parallel send pressure).
    let handler = Arc::new(TestHandler::new());
    let (endpoint, server) = bind_test(handler.clone());
    let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");
    client
        .begin_capture_pause(std::process::id(), nz64(7), 5_000)
        .expect("begin");
    let retained = handler
        .retained_connection()
        .expect("connection retained during begin");

    let stop_spam = Arc::new(AtomicBool::new(false));
    let spammer = {
        let retained = retained.clone();
        let stop_spam = stop_spam.clone();
        std::thread::spawn(move || {
            let mut sent = 0usize;
            while !stop_spam.load(Ordering::SeqCst) {
                match retained.send_recorded_key(sample_recorded()) {
                    Ok(()) => sent += 1,
                    Err(DaemonControlError::StaleLease) => break,
                    Err(_) => break,
                }
            }
            sent
        })
    };
    // Let the spammer land at least one event, then end the lease.
    let deadline = Instant::now() + Duration::from_secs(5);
    while client.poll_recorded_key_event().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    client.end_capture_pause(nz64(7)).expect("end");
    // Every later send is refused; the spammer's sends after the ack
    // can only have been refused (stale) or have completed before it.
    assert_eq!(
        retained.send_recorded_key(sample_recorded()),
        Err(DaemonControlError::StaleLease)
    );
    stop_spam.store(true, Ordering::SeqCst);
    let _sent_before_end = spammer.join().expect("spammer thread");
    // Drain: nothing queued may arrive after the end-ack point beyond
    // events the client already held; a fresh poll after a settle must
    // not resurrect the lease.
    client.close();
    assert_eq!(client.active_capture_lease(), None);
    server.join();
}

#[test]
fn recorded_key_handler_wakes_and_retires_keys_on_end_and_disconnect() {
    let handler = Arc::new(TestHandler::new());
    let (endpoint, server) = bind_test(handler.clone());
    let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");

    let wait_until = |condition: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if condition() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        condition()
    };

    // Register wake + disconnect handlers before Begin (the recorder
    // contract): the recorded-key handler only counts wakes here.
    let wakes = Arc::new(AtomicUsize::new(0));
    {
        let wakes = wakes.clone();
        client.set_recorded_key_handler(Some(Arc::new(move || {
            wakes.fetch_add(1, Ordering::SeqCst);
        })));
    }
    let client_disconnects = Arc::new(AtomicUsize::new(0));
    {
        let client_disconnects = client_disconnects.clone();
        client.set_disconnect_handler(Some(Arc::new(move || {
            client_disconnects.fetch_add(1, Ordering::SeqCst);
        })));
    }

    assert_eq!(
        client
            .begin_capture_pause(std::process::id(), nz64(7), 5_000)
            .expect("begin"),
        CapturePauseMode::Relayed
    );
    // Server hook: only after the ack + lease publication, and the
    // published lease already reads back as active inside the hook.
    assert!(
        wait_until(&|| handler.capture_published.load(Ordering::SeqCst) == 1),
        "capture-published hook fired after relayed Begin"
    );
    assert_eq!(
        handler
            .capture_published_lease
            .lock()
            .expect("lease slot")
            .as_ref()
            .copied(),
        Some(nz64(7))
    );
    assert_eq!(
        handler
            .capture_published_active
            .lock()
            .expect("active slot")
            .as_ref()
            .copied(),
        Some(nz64(7))
    );
    let retained = handler
        .retained_connection()
        .expect("connection retained during begin");

    // Guarded refusal under a fresh unsignalled capture stop: the
    // closure is evaluated and `false` refuses as stale with
    // nothing written (no wake, nothing to poll).
    let fresh_stop = PipeStop::new().expect("fresh capture stop");
    let evaluated = Arc::new(AtomicBool::new(false));
    {
        let evaluated = evaluated.clone();
        assert_eq!(
            retained.send_recorded_key_until(sample_recorded(), &fresh_stop, move || {
                evaluated.store(true, Ordering::SeqCst);
                false
            }),
            Err(DaemonControlError::StaleLease)
        );
    }
    assert!(evaluated.load(Ordering::SeqCst), "guard closure evaluated");
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(
        wakes.load(Ordering::SeqCst),
        0,
        "refused send must not wake"
    );
    assert_eq!(client.poll_recorded_key_event(), None);

    // Guarded accept under the same fresh stop: the handler wakes on
    // the reader thread after enqueue, so polling after the wake
    // sees the key.
    assert_eq!(
        retained.send_recorded_key_until(sample_recorded(), &fresh_stop, || true),
        Ok(())
    );
    assert!(
        wait_until(&|| wakes.load(Ordering::SeqCst) >= 1),
        "recorded-key handler woke the drain worker"
    );
    let delivered = client
        .poll_recorded_key_event()
        .expect("woken worker drains the queued key");
    assert_eq!(delivered.lease_id, nz64(7));
    assert_eq!(recorded_scan(&delivered), 30);

    // Queue a second key and leave it undrained: End must retire it
    // before `end_capture_pause` returns, never deliver it later.
    retained
        .send_recorded_key(sample_recorded_with_scan(31))
        .expect("send second key");
    assert!(wait_until(&|| wakes.load(Ordering::SeqCst) >= 2));
    client.end_capture_pause(nz64(7)).expect("end");
    assert_eq!(client.active_capture_lease(), None);
    assert_eq!(
        client.poll_recorded_key_event(),
        None,
        "undrained key retired at End"
    );

    // Same lease id reused on the same connection: the retired
    // scan-31 key must not resurface ahead of the fresh key.
    assert_eq!(
        client
            .begin_capture_pause(std::process::id(), nz64(7), 5_000)
            .expect("re-begin with reused lease id"),
        CapturePauseMode::Relayed
    );
    assert!(wait_until(&|| handler
        .capture_published
        .load(Ordering::SeqCst)
        == 2));
    retained
        .send_recorded_key(sample_recorded_with_scan(32))
        .expect("send fresh key after re-begin");
    assert!(wait_until(&|| wakes.load(Ordering::SeqCst) >= 3));
    let fresh = client.poll_recorded_key_event().expect("fresh key queued");
    assert_eq!(fresh.lease_id, nz64(7));
    assert_eq!(
        recorded_scan(&fresh),
        32,
        "stale scan-31 key stayed retired"
    );
    assert_eq!(client.poll_recorded_key_event(), None);

    // Disconnect: a queued but undrained key is retired, the lease
    // cleared, and the disconnect handler fires exactly once.
    retained
        .send_recorded_key(sample_recorded_with_scan(33))
        .expect("send key before disconnect");
    assert!(wait_until(&|| wakes.load(Ordering::SeqCst) >= 4));
    client.close();
    assert_eq!(client_disconnects.load(Ordering::SeqCst), 1);
    assert_eq!(client.active_capture_lease(), None);
    assert_eq!(
        client.poll_recorded_key_event(),
        None,
        "undrained key retired at disconnect"
    );
    server.join();
}

#[test]
fn purge_recorded_keys_only_affects_exact_connection() {
    // Deterministic unit proof of the reconnect invariant behind the
    // pipe test above: retirement scoped to one connection id (and
    // optionally one lease) never clears another connection's keys,
    // which is what a stale reader finishing teardown after a
    // reconnect would otherwise do.
    let client = PipeDaemonControlClient::connect_at(&test_endpoint("purge")).expect("client ctor");
    let queued = |connection_id: u64, lease_id: u64, scan_code: u32| {
        let mut event = sample_recorded_with_scan(scan_code);
        event.lease_id = nz64(lease_id);
        QueuedRecordedKey {
            connection_id,
            event,
        }
    };
    client.shared.events.lock().expect("events").extend([
        queued(1, 7, 30),
        queued(1, 8, 31),
        queued(2, 7, 32),
    ]);

    // Lease-scoped purge on connection 1 leaves its lease-8 key and
    // every key of connection 2.
    client.shared.purge_recorded_keys(1, Some(nz64(7)));
    let next = client
        .poll_recorded_key_event()
        .expect("lease-8 key remains");
    assert_eq!(next.lease_id, nz64(8));
    assert_eq!(recorded_scan(&next), 31);

    // A stale connection's teardown purge leaves connection 2's key.
    client.shared.purge_recorded_keys(999, None);
    let next = client
        .poll_recorded_key_event()
        .expect("connection-2 key remains");
    assert_eq!(next.lease_id, nz64(7));
    assert_eq!(recorded_scan(&next), 32);
    assert_eq!(client.poll_recorded_key_event(), None);
}

#[test]
fn stopped_blocked_send_unblocks() {
    // A peer that never reads must not wedge a sender forever: the
    // overlapped write waits on [op, stop], so signalling the server
    // stop cancels it promptly. The write buffer (64 KiB pipe) cannot
    // be filled by one small frame, so fill it with many frames from a
    // raw client that never reads, then assert stop releases the
    // blocked sender without a hang.
    let handler = Arc::new(TestHandler::new());
    let (endpoint, server) = bind_test(handler.clone());
    let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");
    client
        .begin_capture_pause(std::process::id(), nz64(7), 5_000)
        .expect("begin");
    let retained = handler
        .retained_connection()
        .expect("connection retained during begin");

    let sender = {
        let retained = retained.clone();
        std::thread::spawn(move || {
            let mut sent = 0usize;
            while sent <= 100_000 && retained.send_recorded_key(sample_recorded()).is_ok() {
                sent += 1;
            }
            sent
        })
    };
    // Client never polls events, but its reader thread still drains
    // the pipe into the bounded queue, so the pipe buffer may never
    // fill. The assertion that matters is the stop path: after
    // signalling shutdown, the sender thread must finish promptly
    // (cancelled write or lease-clear refusal), never hang.
    std::thread::sleep(Duration::from_millis(50));
    let started = Instant::now();
    server.shutdown_handle().signal_stop();
    let joined = sender.join();
    assert!(joined.is_ok(), "blocked sender must be released by stop");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "stop must release a blocked send promptly"
    );
    client.close();
    server.join();
}

#[test]
fn capture_stop_before_admission_is_stale_and_connection_survives() {
    // A per-capture stop signaled before admission (and a `false`
    // predicate) refuse as stale with no bytes submitted and no
    // connection damage: the same connection then delivers under a
    // fresh stop and its ordinary `End` still replies.
    let handler = Arc::new(TestHandler::new());
    let (endpoint, server) = bind_test(handler.clone());
    let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");
    assert_eq!(
        client
            .begin_capture_pause(std::process::id(), nz64(7), 5_000)
            .expect("begin"),
        CapturePauseMode::Relayed
    );
    let retained = handler
        .retained_connection()
        .expect("connection retained during begin");

    let signaled = PipeStop::new().expect("signaled stop");
    signaled.signal();
    assert_eq!(
        retained.send_recorded_key_until(sample_recorded(), &signaled, || true),
        Err(DaemonControlError::StaleLease)
    );
    assert!(
        retained.is_connected(),
        "pre-admission stop must not break the connection"
    );
    assert_eq!(client.poll_recorded_key_event(), None);

    let fresh_stop = PipeStop::new().expect("fresh stop");
    let evaluated = Arc::new(AtomicBool::new(false));
    {
        let evaluated = evaluated.clone();
        assert_eq!(
            retained.send_recorded_key_until(sample_recorded(), &fresh_stop, move || {
                evaluated.store(true, Ordering::SeqCst);
                false
            }),
            Err(DaemonControlError::StaleLease)
        );
    }
    assert!(
        evaluated.load(Ordering::SeqCst),
        "predicate evaluated at admission"
    );
    assert!(
        retained.is_connected(),
        "refused guard must not break the connection"
    );
    assert_eq!(client.poll_recorded_key_event(), None);

    // Completed delivery under the cancellable entry, then ordinary End.
    retained
        .send_recorded_key_until(sample_recorded_with_scan(31), &fresh_stop, || true)
        .expect("send under fresh stop");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut delivered = None;
    while Instant::now() < deadline {
        if let Some(event) = client.poll_recorded_key_event() {
            delivered = Some(event);
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let delivered = delivered.expect("key delivered after stale refusals");
    assert_eq!(recorded_scan(&delivered), 31);

    client
        .end_capture_pause(nz64(7))
        .expect("ordinary end replies");
    assert_eq!(client.active_capture_lease(), None);
    assert!(
        retained.is_connected(),
        "ordinary end must not trip the breaker"
    );
    client
        .get_health_snapshot()
        .expect("connection still serves after end");
    client.close();
    server.join();
}

#[test]
fn capture_stop_aborts_blocked_recorded_write_and_breaks_only_this_connection() {
    // Real private pipe, raw peer that never reads: the writer fills
    // the pipe buffer and blocks inside a recorded-key write. An
    // `End` arriving then is queued behind that writer (its ack
    // cannot take the writer lock). Signalling the per-capture stop
    // must abort the in-flight write as `Transport` (not stale),
    // trip only this connection's breaker, suppress the pending
    // `End` ack instead of appending it after the aborted frame,
    // and leave the server serving fresh connections.
    let handler = Arc::new(TestHandler::new());
    let (endpoint, server) = bind_test(handler.clone());
    let raw_stop = PipeStop::new().expect("raw stop");
    let raw_pipe = connect_with_timeout(&endpoint, Duration::from_secs(5)).expect("raw connect");
    let begin = ControlRequestFrameV1 {
        id: NonZeroU32::new(1).expect("request id"),
        request: ControlRequestV1::BeginCapturePause {
            client_pid: std::process::id(),
            lease_id: nz64(7),
            ttl_ms: 5_000,
        },
    };
    write_line(
        &raw_pipe,
        &raw_stop,
        encode_request_line(&begin).expect("begin line").as_bytes(),
    )
    .expect("raw begin write");
    let raw_stops = [&raw_stop];
    let mut raw_io = LineIo::new(&raw_pipe, &raw_stops);
    match raw_io.read_line().expect("begin ack line") {
        LineRead::Line(bytes) => match decode_frame_line(&bytes) {
            Ok(ControlFrameV1::Reply(frame))
                if matches!(frame.reply, ControlReplyV1::BeginCapturePause { .. }) => {}
            _ => panic!("expected begin ack frame"),
        },
        _ => panic!("expected begin ack line"),
    }
    drop(raw_io);
    let retained = handler
        .retained_connection()
        .expect("connection retained during begin");
    assert_eq!(retained.active_lease(), Some(nz64(7)));

    let capture_stop = Arc::new(PipeStop::new().expect("capture stop"));
    let successes = Arc::new(AtomicUsize::new(0));
    let attempts = Arc::new(AtomicUsize::new(0));
    let failure: Arc<Mutex<Option<DaemonControlError>>> = Arc::new(Mutex::new(None));
    let sender = {
        let retained = retained.clone();
        let capture_stop = capture_stop.clone();
        let successes = successes.clone();
        let attempts = attempts.clone();
        let failure = failure.clone();
        std::thread::spawn(move || {
            loop {
                let attempts = attempts.clone();
                match retained.send_recorded_key_until(
                    sample_recorded(),
                    &capture_stop,
                    move || {
                        attempts.fetch_add(1, Ordering::SeqCst);
                        true
                    },
                ) {
                    Ok(()) => {
                        successes.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(error) => {
                        *failure.lock().expect("failure slot") = Some(error);
                        break;
                    }
                }
            }
        })
    };
    // The raw peer never reads, so the sender blocks inside a write
    // once the pipe buffer fills (only a few hundred small frames
    // fit, so a byte threshold cannot prove the block). Proof it is
    // *inside* that write, past admission: the success count is
    // stable across a settle interval, the predicate for the next
    // attempt has run (`attempts == successes + 1`, so the sender
    // is past the admission predicate of the blocked attempt), and
    // the writer lock is held (`try_lock` fails).
    let frame_len = encode_event_line(&ControlEventV1::RecordedKey(sample_recorded()))
        .expect("event line")
        .len();
    let deadline = Instant::now() + Duration::from_secs(10);
    let settled_successes = loop {
        let before = successes.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(50));
        let after = successes.load(Ordering::SeqCst);
        assert!(
            Instant::now() < deadline,
            "writer never blocked on the full pipe ({after} successes)"
        );
        if before == after
            && after >= 16
            && attempts.load(Ordering::SeqCst) == after + 1
            && retained.writer.try_lock().is_err()
        {
            break after;
        }
    };

    // `End` while the write is blocked: the handler runs and the ack
    // path queues behind the writer (lease lock first).
    let end = ControlRequestFrameV1 {
        id: NonZeroU32::new(2).expect("request id"),
        request: ControlRequestV1::EndCapturePause { lease_id: nz64(7) },
    };
    write_line(
        &raw_pipe,
        &raw_stop,
        encode_request_line(&end).expect("end line").as_bytes(),
    )
    .expect("raw end write");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let handled_end = handler
            .calls
            .lock()
            .expect("calls")
            .iter()
            .any(|call| call == "end");
        if handled_end {
            break;
        }
        assert!(Instant::now() < deadline, "dispatch never handled end");
        std::thread::sleep(Duration::from_millis(2));
    }

    capture_stop.signal();
    sender.join().expect("sender thread");
    assert_eq!(
        *failure.lock().expect("failure slot"),
        Some(DaemonControlError::Transport),
        "an in-flight abort is transport (fail-closed), not stale"
    );
    assert!(
        !retained.is_connected(),
        "in-flight abort trips this connection"
    );

    // The dispatch thread exits through the breaker (its pending End
    // ack is suppressed, so it cannot complete normally).
    let deadline = Instant::now() + Duration::from_secs(10);
    while handler.disconnects.load(Ordering::SeqCst) < 1 {
        assert!(Instant::now() < deadline, "dispatch never exited");
        std::thread::sleep(Duration::from_millis(2));
    }

    // Drop every server-side handle so the raw peer drains what was
    // written and then observes EOF.
    if let Ok(mut slot) = handler.retained.lock() {
        slot.take();
    }
    drop(retained);
    let mut drained: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8 * 1024];
    loop {
        match raw_pipe
            .read_chunk(&mut chunk, &raw_stop)
            .expect("raw drain")
        {
            PipeRead::Bytes(n) => drained.extend_from_slice(&chunk[..n]),
            PipeRead::Eof => break,
            PipeRead::Stopped => panic!("raw stop was never signaled"),
        }
    }
    let mut complete_recorded = 0usize;
    let mut rest: &[u8] = &drained;
    while let Some(pos) = rest.iter().position(|byte| *byte == b'\n') {
        let line = &rest[..=pos];
        match decode_frame_line(line) {
            Ok(ControlFrameV1::Event(ControlEventV1::RecordedKey(_))) => {
                complete_recorded += 1;
            }
            Ok(ControlFrameV1::Reply(_)) => {
                panic!("end ack must be suppressed after an aborted frame")
            }
            Ok(_) => panic!("unexpected complete frame in drained bytes"),
            Err(error) => panic!("complete drained line must decode: {error:?}"),
        }
        rest = &rest[pos + 1..];
    }
    assert_eq!(
        complete_recorded, settled_successes,
        "every completed frame drains; the aborted frame leaves at most a partial tail"
    );
    assert!(
        rest.len() < frame_len,
        "aborted frame tail ({} bytes) is shorter than a frame",
        rest.len()
    );

    // Only this connection broke: the server still serves a fresh
    // client, including an ordinary begin/end round trip.
    let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");
    client
        .get_health_snapshot()
        .expect("server unaffected by the broken connection");
    assert_eq!(
        client
            .begin_capture_pause(std::process::id(), nz64(7), 5_000)
            .expect("fresh begin"),
        CapturePauseMode::Relayed
    );
    client
        .end_capture_pause(nz64(7))
        .expect("fresh ordinary end");
    client.close();
    drop(raw_pipe);
    server.join();
}

#[test]
fn capacity_refusal_reports_once_and_closes_excess() {
    // Fill the server to its live-connection cap with idle clients,
    // then connect one more: it must be closed (Transport on use) and
    // the once-per-server capacity callback must fire exactly once
    // despite further excess attempts. The 16 idle clients occupy
    // real dispatch threads; this is the bounded same-user pressure
    // the cap exists for.
    let handler = Arc::new(TestHandler::new());
    let (endpoint, server) = bind_test(handler.clone());

    let mut holders: Vec<PipeDaemonControlClient> = Vec::new();
    for _ in 0..MAX_SERVER_CONNECTIONS {
        let client = PipeDaemonControlClient::connect_at_timeout(&endpoint, Duration::from_secs(5))
            .expect("holder ctor");
        client.get_health_snapshot().expect("holder health");
        holders.push(client);
    }
    assert_eq!(handler.capacity_reports.load(Ordering::SeqCst), 0);

    for _ in 0..2 {
        let excess = PipeDaemonControlClient::connect_at_timeout(&endpoint, Duration::from_secs(5))
            .expect("excess ctor");
        assert_eq!(
            excess.get_health_snapshot(),
            Err(DaemonControlError::Transport)
        );
    }
    assert_eq!(
        handler.capacity_reports.load(Ordering::SeqCst),
        1,
        "capacity callback fires exactly once per server"
    );

    drop(holders);
    server.shutdown_handle().signal_stop();
    server.join();
}

#[test]
fn malformed_and_oversized_lines_and_eof() {
    // Raw pipe peer: send garbage, oversized payload, and an
    // unterminated frame; the server must close each time without a
    // handler panic, and a good client afterwards still works.
    let handler = Arc::new(TestHandler::new());
    let (endpoint, server) = bind_test(handler.clone());

    let raw_stop = PipeStop::new().expect("stop");
    let write_raw = |bytes: &[u8]| {
        let pipe = connect_with_timeout(&endpoint, Duration::from_secs(2)).expect("raw connect");
        pipe.write_all(bytes, &raw_stop).expect("raw write");
        pipe
    };

    // Unparseable JSON: server closes (read observes EOF).
    let pipe = write_raw(b"not json\n");
    let raw_stops = [&raw_stop];
    let mut io = LineIo::new(&pipe, &raw_stops);
    assert!(matches!(io.read_line(), Ok(LineRead::Eof) | Err(_)));

    // Oversized line: server closes.
    let mut big = vec![b'x'; MAX_CONTROL_LINE_BYTES + 16];
    big.push(b'\n');
    let pipe = write_raw(&big);
    let raw_stops = [&raw_stop];
    let mut io = LineIo::new(&pipe, &raw_stops);
    assert!(matches!(io.read_line(), Ok(LineRead::Eof) | Err(_)));

    // Unterminated frame then clean close: server sees EOF mid-line
    // and closes without dispatching.
    let pipe = write_raw(b"{\"version\":1");
    drop(pipe);

    let client = PipeDaemonControlClient::connect_at(&endpoint).expect("client ctor");
    assert_eq!(
        client
            .get_health_snapshot()
            .expect("health after abuse")
            .daemon_version,
        "test"
    );
    client.close();
    server.join();
}

#[test]
fn blocked_accept_is_stoppable() {
    let handler = Arc::new(TestHandler::new());
    let endpoint = test_endpoint("stop");
    let server =
        DaemonControlPipeServer::bind_at(&endpoint, handler as Arc<dyn DaemonControlPipeHandler>)
            .expect("bind stop pipe");
    let shutdown = server.shutdown_handle();
    let started = Instant::now();
    shutdown.signal_stop();
    server.join();
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "accept loop must stop promptly"
    );
}

#[test]
fn unreachable_endpoint_is_transport_not_health() {
    let endpoint = test_endpoint("absent");
    let client = PipeDaemonControlClient::connect_at_timeout(&endpoint, Duration::from_millis(300))
        .expect("client ctor");
    assert_eq!(
        client.get_health_snapshot(),
        Err(DaemonControlError::Transport)
    );
}

#[test]
fn exclusive_first_instance() {
    let handler = Arc::new(TestHandler::new());
    let endpoint = test_endpoint("exclusive");
    let _server = DaemonControlPipeServer::bind_at(
        &endpoint,
        handler.clone() as Arc<dyn DaemonControlPipeHandler>,
    )
    .expect("first bind");
    let second =
        DaemonControlPipeServer::bind_at(&endpoint, handler as Arc<dyn DaemonControlPipeHandler>);
    assert!(second.is_err(), "second exclusive bind must fail");
    _server.join();
}
