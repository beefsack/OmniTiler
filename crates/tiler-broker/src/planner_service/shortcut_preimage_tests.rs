// Production D-Bus tests for `RestoreShortcutPreimage` and the
// fresh-handshake reapply on the private bus harness. Every endpoint
// is configured with a temp ledger path through the builder seam, so
// no test touches the user's real `$XDG_CONFIG_HOME` ledger.

fn shortcut_restore_error_name(error: zbus::Error) -> String {
    match error {
        zbus::Error::MethodError(name, _, _) => name.to_string(),
        other => panic!("expected a D-Bus method error, got {other:?}"),
    }
}

fn shortcut_restore_call(proxy: &zbus::blocking::Proxy<'_>) -> Result<(), zbus::Error> {
    proxy.call("RestoreShortcutPreimage", &())
}

fn claim_gnome_shell_name(connection: &Connection) {
    let service: zbus::names::BusName<'_> = Host::Gnome
        .trusted_owner_name()
        .try_into()
        .expect("gnome shell service name");
    connection
        .request_name(service.clone())
        .expect("request GNOME Shell name on private bus");
    let proxy = zbus::blocking::fdo::DBusProxy::new(connection).expect("bus proxy");
    let ours = connection.unique_name().map(|name| name.to_string());
    let start = std::time::Instant::now();
    loop {
        match proxy.get_name_owner(service.clone()) {
            Ok(owner) if Some(owner.to_string()) == ours => return,
            _ if start.elapsed() < std::time::Duration::from_secs(5) => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            _ => panic!("could not claim GNOME Shell name on private bus"),
        }
    }
}

fn shortcut_ledger_path(root: &std::path::Path) -> std::path::PathBuf {
    root.join("gnome-shortcut-preimage.json")
}

fn serve_shortcut_endpoint(
    server: &Connection,
    host: Host,
    ledger_path: &std::path::Path,
) -> std::path::PathBuf {
    let root = fresh_intent_root().expect("create shortcut intent root");
    let endpoint = PlannerEndpoint::with_host_and_intent_root(host, root.clone())
        .with_shortcut_preimage_path(ledger_path.to_path_buf());
    serve_intent_endpoint(server, endpoint);
    root
}

fn write_pending_shortcut_ledger(path: &std::path::Path) {
    use tiler_settings::preimage_ledger::ShortcutPreimageLedger;
    let mut ledger =
        ShortcutPreimageLedger::<Vec<String>>::open(path).expect("open temp shortcut ledger");
    ledger
        .prepare(
            "test-key",
            vec!["<Super>Tab".to_owned()],
            vec!["<Alt>Tab".to_owned()],
        )
        .expect("prepare pending shortcut entry");
}

fn write_empty_shortcut_ledger(path: &std::path::Path) {
    use tiler_settings::preimage_ledger::ShortcutPreimageLedger;
    let mut ledger =
        ShortcutPreimageLedger::<Vec<String>>::open(path).expect("open temp shortcut ledger");
    ledger
        .prepare(
            "test-key",
            vec!["<Super>Tab".to_owned()],
            vec!["<Alt>Tab".to_owned()],
        )
        .expect("prepare shortcut entry");
    ledger
        .confirm_restored("test-key", &vec!["<Super>Tab".to_owned()])
        .expect("confirm restored back to empty");
}

#[test]
fn shortcut_restore_gnome_owner_succeeds_with_no_ledger() {
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = fresh_intent_root().expect("create shortcut root");
    let ledger = shortcut_ledger_path(&root);
    let intent_root = serve_shortcut_endpoint(&server, Host::Gnome, &ledger);
    let client = bus.session();
    claim_gnome_shell_name(&client);
    let proxy = intent_proxy(&client);
    shortcut_restore_call(&proxy).expect("empty missing ledger must succeed");
    assert!(!ledger.exists(), "no-ledger restore must create nothing");
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&intent_root);
}

#[test]
fn shortcut_restore_gnome_owner_succeeds_with_empty_ledger() {
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = fresh_intent_root().expect("create shortcut root");
    let ledger = shortcut_ledger_path(&root);
    write_empty_shortcut_ledger(&ledger);
    let before = std::fs::read(&ledger).expect("read empty ledger bytes");
    let intent_root = serve_shortcut_endpoint(&server, Host::Gnome, &ledger);
    let client = bus.session();
    claim_gnome_shell_name(&client);
    let proxy = intent_proxy(&client);
    shortcut_restore_call(&proxy).expect("valid empty ledger must succeed");
    assert_eq!(
        std::fs::read(&ledger).expect("re-read empty ledger"),
        before
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&intent_root);
}

#[test]
fn shortcut_restore_gnome_owner_invalid_holder_ledger_is_unavailable() {
    // The seeded entry key is not an allowlisted `<schema>/<key>`
    // holder: the backend refuses before any host write and the wire
    // answer stays the fixed S1 `Unavailable`, ledger bytes intact.
    // (A valid nonempty holder is exercised end-to-end by the real
    // GSettings fixture subprocess test below.)
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = fresh_intent_root().expect("create shortcut root");
    let ledger = shortcut_ledger_path(&root);
    write_pending_shortcut_ledger(&ledger);
    let before = std::fs::read(&ledger).expect("read pending ledger bytes");
    let intent_root = serve_shortcut_endpoint(&server, Host::Gnome, &ledger);
    let client = bus.session();
    claim_gnome_shell_name(&client);
    let proxy = intent_proxy(&client);
    let error = shortcut_restore_call(&proxy).expect_err("invalid holder must refuse");
    assert_eq!(
        shortcut_restore_error_name(error),
        "com.omnitiler.Planner1.Unavailable"
    );
    assert_eq!(
        std::fs::read(&ledger).expect("re-read pending ledger"),
        before,
        "pending ledger bytes must be preserved"
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&intent_root);
}

#[test]
fn shortcut_restore_gnome_owner_corrupt_ledger_is_unavailable() {
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = fresh_intent_root().expect("create shortcut root");
    let ledger = shortcut_ledger_path(&root);
    std::fs::write(&ledger, b"not a ledger").expect("write corrupt ledger");
    let intent_root = serve_shortcut_endpoint(&server, Host::Gnome, &ledger);
    let client = bus.session();
    claim_gnome_shell_name(&client);
    let proxy = intent_proxy(&client);
    let error = shortcut_restore_call(&proxy).expect_err("corrupt ledger must not succeed");
    assert_eq!(
        shortcut_restore_error_name(error),
        "com.omnitiler.Planner1.Unavailable"
    );
    assert_eq!(
        std::fs::read(&ledger).expect("re-read corrupt ledger"),
        b"not a ledger",
        "corrupt ledger bytes must be preserved"
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&intent_root);
}

#[test]
fn shortcut_restore_gnome_non_owner_is_unauthorized_before_filesystem() {
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = fresh_intent_root().expect("create shortcut root");
    let ledger = shortcut_ledger_path(&root);
    // A corrupt ledger would answer Unavailable if the filesystem were
    // consulted first; Unauthorized proves auth runs before any access.
    std::fs::write(&ledger, b"not a ledger").expect("write corrupt ledger");
    let intent_root = serve_shortcut_endpoint(&server, Host::Gnome, &ledger);
    // The Shell name is owned by a different connection: this caller is
    // same-UID but not the current selected GNOME Shell owner.
    let shell = bus.session();
    claim_gnome_shell_name(&shell);
    let outsider = bus.session();
    let proxy = intent_proxy(&outsider);
    let error = shortcut_restore_call(&proxy).expect_err("non-owner must be unauthorized");
    assert_eq!(
        shortcut_restore_error_name(error),
        "com.omnitiler.Planner1.Unauthorized"
    );
    assert_eq!(
        std::fs::read(&ledger).expect("re-read corrupt ledger"),
        b"not a ledger"
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&intent_root);
}

#[test]
fn shortcut_restore_kde_same_uid_is_unsupported_operation() {
    let bus = PrivateBus::start();
    let server = bus.session();
    let root = fresh_intent_root().expect("create shortcut root");
    let ledger = shortcut_ledger_path(&root);
    // Corrupt on purpose: UnsupportedOperation (not Unavailable) proves
    // the KDE host gate runs before any filesystem access.
    std::fs::write(&ledger, b"not a ledger").expect("write corrupt ledger");
    let intent_root = serve_shortcut_endpoint(&server, Host::Kde, &ledger);
    let client = bus.session();
    let proxy = intent_proxy(&client);
    let error = shortcut_restore_call(&proxy).expect_err("KDE host must be unsupported");
    assert_eq!(
        shortcut_restore_error_name(error),
        "com.omnitiler.Planner1.UnsupportedOperation"
    );
    assert_eq!(
        std::fs::read(&ledger).expect("re-read corrupt ledger"),
        b"not a ledger",
        "KDE refusal must preserve ledger bytes"
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&intent_root);
}

// --- Broker-decision tests with an injected shortcut backend ---------
//
// The armed serving path arms production receipts (ordered cache plus
// receive positions); the injected backend replaces only the
// `tiler-settings` dispatch, so admission order, gate verdicts, and
// bootstrap ordering are the production broker's, proven causally
// (channel barriers + the fence admission count), never by durations.

fn shortcut_op_events() -> Arc<std::sync::Mutex<Vec<String>>> {
    Arc::new(std::sync::Mutex::new(Vec::new()))
}

fn shortcut_op_event(events: &Arc<std::sync::Mutex<Vec<String>>>, event: &str) {
    events
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(event.to_owned());
}

fn shortcut_op_event_snapshot(events: &Arc<std::sync::Mutex<Vec<String>>>) -> Vec<String> {
    events
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

fn wait_shortcut_admitted(fence: &Arc<super::shortcut_preimage::ShortcutOpFence>, count: u64) {
    let start = std::time::Instant::now();
    while fence.admitted_count() < count {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(10),
            "shortcut op admission #{count} timed out"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn spawn_shortcut_restore(connection: Connection) -> std::sync::mpsc::Receiver<Result<(), String>> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let proxy = intent_proxy(&connection);
        let result = shortcut_restore_call(&proxy).map_err(shortcut_restore_error_name);
        let _ = tx.send(result);
    });
    rx
}

fn serve_gnome_shortcut_armed(
    bus: &PrivateBus,
    backend: ShortcutBackendFn,
) -> (
    Connection,
    Arc<ServingAuth>,
    ServingObserver,
    Arc<super::shortcut_preimage::ShortcutOpFence>,
    std::path::PathBuf,
) {
    let root = fresh_intent_root().expect("create shortcut intent root");
    let ledger = shortcut_ledger_path(&root);
    let endpoint = PlannerEndpoint::with_host_and_intent_root(Host::Gnome, root.clone())
        .with_shortcut_preimage_path(ledger)
        .with_shortcut_backend_for_test(backend);
    let fence = Arc::clone(&endpoint.shortcut_fence);
    let (server, auth, observer) = serve_world_armed(bus, endpoint);
    (server, auth, observer, fence, root)
}

#[test]
fn shortcut_fresh_handshake_reapplies_once_and_resume_does_not() {
    use super::shortcut_preimage::ShortcutOpKind;
    let bus = PrivateBus::start();
    let calls: Arc<std::sync::Mutex<Vec<(ShortcutOpKind, bool)>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let backend_calls = Arc::clone(&calls);
    let backend: ShortcutBackendFn = Arc::new(move |kind, _path, gate| {
        backend_calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((kind, gate()));
        Ok(())
    });
    let (server, _auth, observer, _fence, root) = serve_gnome_shortcut_armed(&bus, backend);
    let owner = bus.session();
    owner
        .request_name(gnome_trusted_name())
        .expect("claim GNOME Shell name");
    let owner_unique = owner.unique_name().expect("owner unique name").to_string();
    // The bootstrap is unicast to the joiner, so observe it on the
    // joiner's own stream (the joined listener from the
    // capture-pause tests): stream order is causal proof.
    let joined = JoinedCapturePauseListener::start(&owner);

    // Accepted fresh handshake: exactly one gated Reapply dispatch,
    // and exactly one unicast bootstrap (`false`: no lease armed),
    // strictly before the correlated reply.
    let serial = joined.discover(&lcgn_handshake("adapter-sc-1", "hs-sc-1"));
    let (prior, reply_position, reply_body) =
        joined.reply_with_prior_signals(serial, "fresh handshake reply");
    let handshake: serde_json::Value =
        serde_json::from_str(&reply_body).expect("handshake reply is JSON");
    assert_eq!(handshake["type"], "handshake-reply", "{handshake}");
    let generation = handshake["gen"].as_str().expect("gen").to_owned();
    assert_eq!(
        *calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        vec![(ShortcutOpKind::Reapply, true)],
        "fresh handshake must reapply exactly once with a current gate"
    );
    assert_eq!(prior.len(), 1, "one bootstrap before the reply: {prior:?}");
    let (bootstrap_position, destination, paused) = &prior[0];
    assert_eq!(
        destination.as_deref(),
        Some(owner_unique.as_str()),
        "bootstrap must unicast to the joining owner"
    );
    assert!(!*paused, "no lease armed: bootstrap reports not paused");
    assert!(
        *bootstrap_position < reply_position,
        "bootstrap must precede its correlated reply on this stream"
    );
    drop(joined);
    let proxy = intent_proxy(&owner);

    // A later settings record is not a fresh handshake: no reapply.
    let settings2 = lcgn_discover(
        &proxy,
        &lcgn_settings("adapter-sc-1", &generation, "settings-sc-2", 2),
    );
    assert_eq!(settings2["status"], "accepted", "{settings2}");
    assert_eq!(
        calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len(),
        1,
        "settings must not reapply"
    );

    // Suspend + resume grant: resume bootstraps but never reapplies.
    let boot1 = lcgn_capture(
        &proxy,
        &lcgn_envelope(
            "adapter-sc-1",
            &generation,
            "src-sc-1",
            1,
            &[("win-a", "native-1")],
        ),
    );
    assert_eq!(boot1["ready"], true, "{boot1}");
    let boot2 = lcgn_capture(
        &proxy,
        &lcgn_envelope(
            "adapter-sc-1",
            &generation,
            "src-sc-2",
            2,
            &[("win-a", "native-1")],
        ),
    );
    assert_eq!(boot2["ready"], true, "{boot2}");
    let suspended = lcgn_discover(
        &proxy,
        &lcgn_suspend_hint("adapter-sc-1", "susp-sc-1", &generation),
    );
    assert_eq!(suspended["type"], "lifecycle-reply", "{suspended}");
    let grant = lcgn_discover(
        &proxy,
        &lcgn_resume_request("adapter-sc-2", "resume-sc-1", 2, false),
    );
    assert_eq!(grant["type"], "resume-reply", "{grant}");
    assert_eq!(
        calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len(),
        1,
        "resume grant must not reapply"
    );

    server.close().expect("close server connection");
    observer.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn shortcut_blocked_reapply_finishes_before_bootstrap_and_yields_to_newer_restore() {
    use super::shortcut_preimage::{ShortcutOpFailure, ShortcutOpKind};
    let bus = PrivateBus::start();
    let events = shortcut_op_events();
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
    let backend_events = Arc::clone(&events);
    let backend: ShortcutBackendFn = Arc::new(move |kind, _path, gate| match kind {
        ShortcutOpKind::Reapply => {
            shortcut_op_event(&backend_events, "reapply-entered");
            let _ = entered_tx.send(());
            let _ = release_rx
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .recv();
            if gate() {
                shortcut_op_event(&backend_events, "reapply-applied");
                Ok(())
            } else {
                shortcut_op_event(&backend_events, "reapply-superseded");
                Err(ShortcutOpFailure::Superseded)
            }
        }
        ShortcutOpKind::Restore => {
            if gate() {
                shortcut_op_event(&backend_events, "restore-applied");
                Ok(())
            } else {
                shortcut_op_event(&backend_events, "restore-superseded");
                Err(ShortcutOpFailure::Superseded)
            }
        }
    });
    let (server, _auth, observer, fence, root) = serve_gnome_shortcut_armed(&bus, backend);
    let owner = bus.session();
    owner
        .request_name(gnome_trusted_name())
        .expect("claim GNOME Shell name");
    let owner_unique = owner.unique_name().expect("owner unique name").to_string();
    let joined = JoinedCapturePauseListener::start(&owner);

    // Fresh handshake: reapply dispatch starts and blocks; the
    // handshake reply and the capture-pause bootstrap must not
    // appear on the joiner's stream before it finishes (handler
    // program order: reapply completes before bootstrap, bootstrap
    // before the reply is returned).
    let serial = joined.discover(&lcgn_handshake("adapter-sc-b1", "hs-sc-b1"));
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("handshake reapply reached the backend");
    assert!(
        matches!(
            joined.signals.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ),
        "bootstrap must not be emitted while reapply is still running"
    );
    // The async event loop stays responsive while the worker thread
    // is blocked inside the backend: a same-UID call still answers.
    let warm_proxy = intent_proxy(&owner);
    let warm: (String,) = warm_proxy
        .call("SetLogLevel", &("info",))
        .expect("SetLogLevel answers while reapply is blocked");
    assert_eq!(warm.0, "info");

    // A newer restore receipt is admitted behind the blocked reapply.
    let restore_rx = spawn_shortcut_restore(owner.clone());
    wait_shortcut_admitted(&fence, 2);

    // Releasing the older reapply now finds its gate fenced by the
    // newer restore admission: zero further writes for it, the
    // handshake reply still lands, bootstrap follows, and the newer
    // restore then runs to completion.
    release_tx.send(()).expect("release blocked reapply");
    let (prior, _reply_position, reply_body) =
        joined.reply_with_prior_signals(serial, "handshake reply after reapply");
    let handshake: serde_json::Value =
        serde_json::from_str(&reply_body).expect("handshake reply is JSON");
    assert_eq!(handshake["type"], "handshake-reply", "{handshake}");
    assert_eq!(prior.len(), 1, "one bootstrap before the reply: {prior:?}");
    let (_bootstrap_position, destination, paused) = &prior[0];
    assert_eq!(
        destination.as_deref(),
        Some(owner_unique.as_str()),
        "bootstrap must unicast to the joining owner"
    );
    assert!(!*paused, "no lease armed: bootstrap reports not paused");
    let restore = restore_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("newer restore completes");
    assert_eq!(restore, Ok(()));
    assert_eq!(
        shortcut_op_event_snapshot(&events),
        vec!["reapply-entered", "reapply-superseded", "restore-applied"]
    );

    server.close().expect("close server connection");
    observer.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn shortcut_delayed_older_restore_cannot_undo_newer_reapply() {
    use super::shortcut_preimage::{ShortcutOpFailure, ShortcutOpKind};
    use std::sync::atomic::{AtomicBool, Ordering};
    let bus = PrivateBus::start();
    let events = shortcut_op_events();
    let block_restore = Arc::new(AtomicBool::new(false));
    let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(std::sync::Mutex::new(release_rx));
    let backend_events = Arc::clone(&events);
    let backend_block = Arc::clone(&block_restore);
    let backend: ShortcutBackendFn = Arc::new(move |kind, _path, gate| match kind {
        ShortcutOpKind::Reapply => {
            if gate() {
                shortcut_op_event(&backend_events, "reapply-applied");
                Ok(())
            } else {
                shortcut_op_event(&backend_events, "reapply-superseded");
                Err(ShortcutOpFailure::Superseded)
            }
        }
        ShortcutOpKind::Restore => {
            if backend_block.swap(false, Ordering::SeqCst) {
                shortcut_op_event(&backend_events, "restore-entered");
                let _ = entered_tx.send(());
                let _ = release_rx
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .recv();
            }
            if gate() {
                shortcut_op_event(&backend_events, "restore-applied");
                Ok(())
            } else {
                shortcut_op_event(&backend_events, "restore-superseded");
                Err(ShortcutOpFailure::Superseded)
            }
        }
    });
    let (server, _auth, observer, fence, root) = serve_gnome_shortcut_armed(&bus, backend);
    let owner = bus.session();
    owner
        .request_name(gnome_trusted_name())
        .expect("claim GNOME Shell name");
    let proxy = intent_proxy(&owner);

    // Boot consumes admission #1 (fresh-handshake reapply, pass-through).
    let _gen = lcgn_boot(&proxy, "adapter-sc-c1", "hs-sc-c1");
    assert_eq!(shortcut_op_event_snapshot(&events), vec!["reapply-applied"]);

    // Older restore receipt (admission #2) enters the backend and blocks.
    block_restore.store(true, Ordering::SeqCst);
    let restore_rx = spawn_shortcut_restore(owner.clone());
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("restore reached the backend");

    // Newer fresh handshake (admission #3) is admitted behind it; its
    // reapply waits for dispatch, and the restore's gate is fenced.
    let reply_rx = lcgn_spawn_discover(owner.clone(), lcgn_handshake("adapter-sc-c1", "hs-sc-c2"));
    wait_shortcut_admitted(&fence, 3);
    release_tx.send(()).expect("release blocked restore");

    // The delayed older restore refuses at its next gate check (the
    // fixed wire outcome is Unavailable) and the newer reapply lands
    // last, so the final foreign state is the reapplier's.
    let restore = restore_rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("older restore resolves");
    assert_eq!(
        restore,
        Err("com.omnitiler.Planner1.Unavailable".to_owned())
    );
    let handshake: serde_json::Value = serde_json::from_str(
        &reply_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("newer handshake reply"),
    )
    .expect("handshake reply is JSON");
    assert_eq!(handshake["type"], "handshake-reply", "{handshake}");
    assert_eq!(
        shortcut_op_event_snapshot(&events),
        vec![
            "reapply-applied",
            "restore-entered",
            "restore-superseded",
            "reapply-applied"
        ]
    );

    server.close().expect("close server connection");
    observer.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

// --- Real GSettings fixture via an isolated test subprocess ----------
//
// The production fenced entries resolve stock foreign schemas through
// the system-default `gsettings` store over the broker process
// environment, so a real nonempty fixture can only run with an
// isolated keyfile backend and compiled schemas. That environment is
// established by spawning this test binary as a subprocess with
// explicit per-child env (never by mutating the shared harness
// process). The child test is a no-op without the marker env.

const SHORTCUT_FIXTURE_ROOT_ENV: &str = "OMNITILER_TEST_SHORTCUT_FIXTURE_ROOT";

fn gsettings_fixture_run(args: &[&str]) -> String {
    let output = std::process::Command::new("gsettings")
        .args(args)
        .output()
        .expect("run gsettings fixture command");
    assert!(
        output.status.success(),
        "gsettings {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn gsettings_fixture_get(schema: &str, key: &str) -> String {
    // Whitespace-normalized: glib prints `['a', 'b']` with spaces; the
    // assertions compare values, not layout.
    gsettings_fixture_run(&["get", schema, key]).replace(' ', "")
}

fn gsettings_fixture_set(schema: &str, key: &str, value: &str) {
    let _ = gsettings_fixture_run(&["set", schema, key, value]);
}

#[test]
fn shortcut_gsettings_fixture_child() {
    use tiler_settings::preimage_ledger::ShortcutPreimageLedger;
    let Ok(root) = std::env::var(SHORTCUT_FIXTURE_ROOT_ENV) else {
        // Shared-harness run: the isolated fixture only ever runs in
        // the dedicated subprocess spawned by the parent test below.
        return;
    };
    assert_eq!(
        std::env::var("GSETTINGS_BACKEND").as_deref(),
        Ok("keyfile"),
        "fixture child must run on the isolated keyfile backend"
    );
    let root = std::path::PathBuf::from(root);
    let schemas = root.join("data/glib-2.0/schemas");
    std::fs::create_dir_all(&schemas).expect("create fixture schema dir");
    // Foreign fixture schemas: only the two holders this test drives.
    std::fs::write(
        schemas.join("org.omnitiler.testfixture.gschema.xml"),
        r#"<?xml version="1.0" encoding="UTF-8"?>
<schemalist>
  <schema id="org.gnome.desktop.wm.keybindings" path="/org/gnome/desktop/wm/keybindings/">
    <key name="minimize" type="as"><default>[]</default></key>
  </schema>
  <schema id="org.gnome.mutter.keybindings" path="/org/gnome/mutter/keybindings/">
    <key name="switch-windows" type="as"><default>[]</default></key>
  </schema>
</schemalist>
"#,
    )
    .expect("write fixture schemas");
    // Own schema: the production XML verbatim. Reapply resolves the
    // own schema through the GN3 probe, which requires every owned
    // catalog key present, so a one-key stub would (correctly) fail
    // closed as SchemaMissing before any approval is read.
    let prod_schema = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../gnome/schemas/org.gnome.shell.extensions.omnitiler.gschema.xml"
    );
    let content = std::fs::read_to_string(prod_schema)
        .unwrap_or_else(|error| panic!("read production schema {prod_schema}: {error}"));
    std::fs::write(
        schemas.join("org.gnome.shell.extensions.omnitiler.gschema.xml"),
        content,
    )
    .expect("write production own schema into fixture dir");
    let compiled = std::process::Command::new("glib-compile-schemas")
        .arg(&schemas)
        .output()
        .expect("run glib-compile-schemas");
    assert!(
        compiled.status.success(),
        "glib-compile-schemas failed: {}",
        String::from_utf8_lossy(&compiled.stderr)
    );

    const WM: &str = "org.gnome.desktop.wm.keybindings";
    const MUTTER: &str = "org.gnome.mutter.keybindings";
    // Foreign state before Apply: `minimize` holds the approved chord
    // plus an unrelated entry, `switch-windows` holds only an
    // external edit that no approved chord touches.
    gsettings_fixture_set(WM, "minimize", "['<Super>h','mystery-entry']");
    gsettings_fixture_set(MUTTER, "switch-windows", "['<Super>A']");

    // Produce the approvals through the real backend Apply so the
    // persisted payload is whatever production writes. The draft
    // explicitly unbinds every supported action except FocusLeft,
    // whose only chord is the primary+H chord already present in
    // `minimize`; no profile default or reserved chord can collide.
    use tiler_core::shortcuts::{
        ActionId, Chord, ConflictMode, KeyCode, ModifierMask, PrimaryModifierRole,
        ShortcutOverrides, ShortcutProfile,
    };
    use tiler_settings::host_backend::{SettingsHostBackend, ShortcutHostBackend};
    use tiler_settings::linux_gnome::{GnomeSettingsBackend, gnome_shortcut_preimage_path};
    use tiler_settings::schema_v2::ShortcutSettings;

    let backend =
        GnomeSettingsBackend::new().expect("fixture backend must resolve the compiled own schema");
    let shortcuts = backend.shortcuts();
    let capabilities = shortcuts.capabilities();
    let focus_left = Chord::new(
        ModifierMask {
            primary: true,
            ctrl: false,
            alt: false,
            shift: false,
        },
        KeyCode::KeyH,
    )
    .expect("build the primary+H focus-left chord");
    let mut overrides = ShortcutOverrides::new();
    for action in ActionId::ALL {
        if capabilities.supports(action) {
            overrides.insert(action, Vec::new());
        }
    }
    overrides.insert(ActionId::FocusLeft, vec![focus_left]);
    let draft = ShortcutSettings {
        profile: ShortcutProfile::Cosmic,
        conflict_mode: ConflictMode::OverrideOs,
        primary_modifier: PrimaryModifierRole::Super,
        overrides,
    };
    let apply_draft = |shortcuts: &dyn ShortcutHostBackend, draft: &ShortcutSettings| {
        let plan = shortcuts
            .plan_apply(draft)
            .expect("fixture Apply plan must succeed");
        shortcuts
            .execute_apply(&plan)
            .expect("fixture Apply must succeed");
        assert_eq!(
            gsettings_fixture_get(WM, "minimize"),
            "['mystery-entry']",
            "Apply must strip only the approved chord and keep the rest"
        );
        assert_eq!(
            gsettings_fixture_get(MUTTER, "switch-windows"),
            "['<Super>A']",
            "Apply must not touch holders without the approved chord"
        );
    };
    apply_draft(shortcuts, &draft);

    // One shared ledger: backend Apply and broker dispatch both
    // resolve the XDG-config path in this child environment (no
    // builder override), so the D-Bus restore below consumes the
    // exact entry Apply recorded.
    let shared_ledger = gnome_shortcut_preimage_path()
        .expect("fixture ledger path must resolve from the child XDG env");
    let recorded =
        ShortcutPreimageLedger::<Vec<String>>::open(&shared_ledger).expect("reopen shared ledger");
    let recorded_keys: Vec<String> = recorded.entries().keys().cloned().collect();
    assert_eq!(
        recorded_keys,
        vec!["org.gnome.desktop.wm.keybindings/minimize".to_owned()],
        "Apply must record exactly the stripped holder in the shared ledger"
    );

    let bus = PrivateBus::start();
    let intent_root = root.join("intent");
    let endpoint = PlannerEndpoint::with_host_and_intent_root(Host::Gnome, intent_root);
    let (server, _auth, observer) = serve_world_armed(&bus, endpoint);
    let owner = bus.session();
    claim_gnome_shell_name(&owner);
    let proxy = intent_proxy(&owner);

    // Actual D-Bus restore on the shared ledger before any reapply
    // assertion: the broker writes Apply's recorded original back,
    // leaves the untouched holder alone, and consumes the entry.
    shortcut_restore_call(&proxy).expect("owner restore must succeed");
    assert_eq!(
        gsettings_fixture_get(WM, "minimize"),
        "['<Super>h','mystery-entry']",
        "restore must write Apply's recorded original back"
    );
    assert_eq!(
        gsettings_fixture_get(MUTTER, "switch-windows"),
        "['<Super>A']",
        "restore must leave the unapproved holder untouched"
    );
    let reopened =
        ShortcutPreimageLedger::<Vec<String>>::open(&shared_ledger).expect("reopen shared ledger");
    assert!(
        reopened.entries().is_empty(),
        "restored entry must be consumed: {:?}",
        reopened.entries()
    );

    // The restore above left `minimize` holding exactly the recorded
    // before-vector and retained Apply's approvals, so no second
    // Apply or manual edit is needed: the fresh-handshake reapply
    // strips the approved chord from that vector.
    //
    // Accepted fresh handshake: reapply strips the approved pair and
    // preserves the drifted holder, before the reply returns.
    let _gen = lcgn_boot(&proxy, "fixture-adapter", "hs-fixture-1");
    assert_eq!(
        gsettings_fixture_get(WM, "minimize"),
        "['mystery-entry']",
        "fresh handshake must reapply the previously approved pair"
    );
    assert_eq!(
        gsettings_fixture_get(MUTTER, "switch-windows"),
        "['<Super>A']",
        "reapply must preserve external drift untouched"
    );

    // Explicit restore by the Shell owner: the recorded original is
    // written back, the drifted holder stays untouched, and the
    // ledger entry is consumed.
    shortcut_restore_call(&proxy).expect("owner restore must succeed");
    assert_eq!(
        gsettings_fixture_get(WM, "minimize"),
        "['<Super>h','mystery-entry']",
        "restore must write the recorded original back"
    );
    assert_eq!(
        gsettings_fixture_get(MUTTER, "switch-windows"),
        "['<Super>A']",
        "restore must leave external drift untouched"
    );
    let reopened =
        ShortcutPreimageLedger::<Vec<String>>::open(&shared_ledger).expect("reopen shared ledger");
    assert!(
        reopened.entries().is_empty(),
        "restored entry must be consumed: {:?}",
        reopened.entries()
    );

    server.close().expect("close fixture server");
    observer.shutdown();
    std::fs::write(root.join("child-done"), b"ok").expect("write fixture sentinel");
}

#[test]
fn shortcut_restore_and_reapply_real_gsettings_fixture() {
    for tool in ["gsettings", "glib-compile-schemas"] {
        // Launch only: gsettings exits 1 even for `--version` when the
        // host has no schemas installed. The child asserts real use.
        std::process::Command::new(tool)
            .arg("--version")
            .output()
            .unwrap_or_else(|error| panic!("fixture tool {tool} unavailable: {error}"));
    }
    let root = fresh_intent_root().expect("create fixture root");
    let schemas = root.join("data/glib-2.0/schemas");
    let exe = std::env::current_exe().expect("current test binary");
    let status = std::process::Command::new(exe)
        .args([
            "--exact",
            "planner_service::tests::shortcut_gsettings_fixture_child",
            "--nocapture",
        ])
        .env(SHORTCUT_FIXTURE_ROOT_ENV, &root)
        .env("GSETTINGS_BACKEND", "keyfile")
        // `GSETTINGS_SCHEMA_DIR` takes precedence over every
        // `XDG_DATA_DIRS` system schema (a host mutter schema without
        // the fixture keys must never shadow the compiled fixture);
        // both are per-child env, never process-wide mutation.
        .env("GSETTINGS_SCHEMA_DIR", &schemas)
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_RUNTIME_DIR", root.join("runtime"))
        .env("HOME", root.join("home"))
        .env("OMNITILER_GNOME_SCHEMADIR", &schemas)
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .status()
        .expect("spawn isolated GSettings fixture child");
    assert!(
        root.join("child-done").exists(),
        "fixture child did not complete (status {status}); \
         the child test no-ops without its marker env, so the \
         sentinel proves the isolated run actually happened"
    );
    assert!(status.success(), "fixture child failed: {status}");
    let _ = std::fs::remove_dir_all(&root);
}
