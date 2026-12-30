// GN5 GNOME lock lifecycle regressions over the real armed serving
// path on a private bus: DiscoverWorld lifecycle arms, the
// DescribeWorld first-capture proof, and Queue/Take/Read/Wait
// retirement. No settle sleeps: every causal barrier is a reply.

fn lcgn_caps(above: bool) -> String {
    format!(
        "{{\"hostOwned\":true,\"equalCount\":true,\"sharedNativeRoster\":false,\"birthClear\":true,\
          \"nativeSelectorScope\":\"all-outputs\",\"windowSuppression\":true,\
          \"maximize\":true,\"fullscreen\":true,\"nativeSticky\":true,\"above\":{above},\
          \"warp\":false,\"tiledFloatTransfer\":true,\"unavailableFacts\":[],\"detachedFullscreenView\":false,\"nonOverlayPager\":false,\"nativeDynamicRoster\":false,\"stateNeutralSuppression\":false,\"levelTriggeredVisibility\":false,\"clearFocus\":false,\"attachedModalDialogs\":false}}"
    )
}

const LCGN_IDENTITY: &str =
    "{\"appId\":\"example.app\",\"executable\":\"example\",\"processId\":\"pid-own-1\"}";

fn lcgn_handshake(adapter: &str, req: &str) -> String {
    format!(
        "{{\"type\":\"handshake\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"{req}\",\
          \"applicationIdentity\":{LCGN_IDENTITY},\"capabilities\":{}}}",
        lcgn_caps(false)
    )
}

fn lcgn_settings(adapter: &str, generation: &str, req: &str, rev: u64) -> String {
    format!(
        "{{\"type\":\"settings\",\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
          \"req\":\"{req}\",\"rev\":\"{rev}\",\"values\":{{}}}}"
    )
}

fn lcgn_suspend_hint(adapter: &str, req: &str, generation: &str) -> String {
    format!(
        "{{\"type\":\"suspend-for-lock\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"{req}\",\"gen\":\"{generation}\"}}"
    )
}

fn lcgn_reset_hint(adapter: &str, req: &str, generation: &str) -> String {
    format!(
        "{{\"type\":\"reset\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"{req}\",\"gen\":\"{generation}\"}}"
    )
}

fn lcgn_resume_request(adapter: &str, req: &str, count: u64, above: bool) -> String {
    format!(
        "{{\"type\":\"resume\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"{req}\",\
          \"applicationIdentity\":{LCGN_IDENTITY},\"capabilities\":{},\"workspaceCount\":{count}}}",
        lcgn_caps(above)
    )
}

fn lcgn_win_row(win: &str, native: &str, x: i32) -> String {
    format!(
        "{{\"win\":\"{win}\",\"out\":\"DP-1\",\"nativeWs\":\"{native}\",\"rect\":[{x},0,960,1040],\"minimized\":false,\"maximized\":false,\"fullscreen\":false,\"sticky\":false,\
        \"hints\":{{\"minW\":null,\"minH\":null,\"maxW\":null,\"maxH\":null}},\"hostHidden\":false,\"privileged\":false,\"managed\":true,\"acceptsInput\":true,\
        \"activationInhibited\":false,\"toolWindow\":false,\"owned\":false,\"transient\":false,\"modal\":false,\"resizable\":true,\"above\":false,\"below\":false,\
        \"owner\":null,\"parent\":null,\"role\":null,\"appId\":null,\"executable\":null,\"processId\":\"pid-foreign-1\",\
        \"class\":\"Synthetic\",\"title\":null,\"type\":\"normal\",\"activationPolicy\":\"regular\",\"layer\":0,\"shellSurface\":false,\"fullscreenOwner\":null,\
        \"fullscreenExitable\":null,\"suppressionAvailable\":true,\"visibility\":{{\"visible\":true,\"suppressionOwned\":false}},\"detachedSurface\":null,\"homeSeed\":null}}"
    )
}

fn lcgn_envelope_rows(
    adapter: &str,
    generation: &str,
    source: &str,
    seq: u64,
    rows: &str,
    focused: &str,
) -> String {
    format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\"source\":\"{source}\",\
          \"sourceSeq\":\"{seq}\",\"nativeInvalid\":\"{seq}\",\
          \"report\":{{\"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
          \"identity\":{{\"manufacturer\":null,\"model\":null,\"serial\":null,\"connector\":null}}}}],\
          \"windows\":[{rows}],\"closed\":[],\
          \"native\":[{{\"out\":\"DP-1\",\"order\":[\"native-1\",\"native-2\"],\"current\":\"native-1\",\
          \"occupancy\":[{{\"native\":\"native-1\",\"count\":1}},{{\"native\":\"native-2\",\"count\":1}}],\"currentKnown\":true,\"detachedCurrent\":null}}],\
          \"focused\":\"{focused}\",\"foregroundKnown\":true,\"complete\":true,\"gesture\":false,\"cursor\":null,\
          \"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\"actionCached\":null,\"actionOutputs\":[\"DP-1\"],\
          \"presentation\":{{\"foreground\":\"\",\"minimized\":false,\"maximized\":false,\"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\"frame\":null,\"chordHeld\":false,\"moveWindow\":\"\",\"pagerOrder\":[],\"pagerFrames\":[],\"witness\":null,\"foregroundOut\":null}},\
          \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\"rendererInput\":null}}}}"
    )
}

fn lcgn_envelope(
    adapter: &str,
    generation: &str,
    source: &str,
    seq: u64,
    windows: &[(&str, &str)],
) -> String {
    let rows = windows
        .iter()
        .enumerate()
        .map(|(index, (win, native))| lcgn_win_row(win, native, (index as i32) * 960))
        .collect::<Vec<_>>()
        .join(",");
    let focused = windows.first().map(|(win, _)| *win).unwrap_or("");
    lcgn_envelope_rows(adapter, generation, source, seq, &rows, focused)
}

fn lcgn_call(proxy: &zbus::blocking::Proxy<'_>, method: &str, request: &str) -> serde_json::Value {
    serde_json::from_str(&call_intent(proxy, method, request)).expect("reply is JSON")
}

fn lcgn_discover(proxy: &zbus::blocking::Proxy<'_>, request: &str) -> serde_json::Value {
    use crate::world_service::DISCOVERY_METHOD;
    lcgn_call(proxy, DISCOVERY_METHOD, request)
}

fn lcgn_capture(proxy: &zbus::blocking::Proxy<'_>, envelope: &str) -> serde_json::Value {
    use crate::world_service::WORLD_METHOD;
    lcgn_call(proxy, WORLD_METHOD, envelope)
}

fn lcgn_boot(proxy: &zbus::blocking::Proxy<'_>, adapter: &str, req: &str) -> String {
    let handshake = lcgn_discover(proxy, &lcgn_handshake(adapter, req));
    assert_eq!(handshake["type"], "handshake-reply", "{handshake}");
    assert_eq!(handshake["ready"], false, "{handshake}");
    let generation = handshake["gen"].as_str().expect("gen").to_owned();
    let settings = lcgn_discover(
        proxy,
        &lcgn_settings(adapter, &generation, "settings-lc-1", 1),
    );
    assert_eq!(settings["status"], "accepted", "{settings}");
    generation
}

type TestGateSlot<T> = Arc<std::sync::Mutex<Option<Arc<T>>>>;
type GnomeLifecycleServer = (
    Connection,
    Arc<ServingAuth>,
    ServingObserver,
    WorldService,
    TestGateSlot<super::TestQueueAuthGate>,
    TestGateSlot<super::TestDiscoveryCommitGate>,
);

fn lcgn_serve_gnome(bus: &PrivateBus) -> GnomeLifecycleServer {
    let root = fresh_intent_root().expect("intent root");
    let endpoint = PlannerEndpoint::with_host_and_intent_root(Host::Gnome, root);
    let world = endpoint.world.clone();
    let queue_gate = endpoint.queue_auth_gate.clone();
    let discovery_gate = endpoint.discovery_commit_gate.clone();
    let (server, auth, observer) = serve_world_armed(bus, endpoint);
    (server, auth, observer, world, queue_gate, discovery_gate)
}

fn lcgn_install_discovery_gate(
    slot: &TestGateSlot<super::TestDiscoveryCommitGate>,
    match_req: &str,
) -> (std::sync::mpsc::Receiver<()>, Arc<async_lock::Mutex<()>>) {
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let release_lock = Arc::new(async_lock::Mutex::new(()));
    *slot.lock().unwrap_or_else(|poison| poison.into_inner()) =
        Some(Arc::new(super::TestDiscoveryCommitGate {
            match_substr: format!("\"req\":\"{match_req}\""),
            entered_tx,
            release_lock: Arc::clone(&release_lock),
        }));
    (entered_rx, release_lock)
}

fn lcgn_spawn_discover(conn: Connection, request: String) -> std::sync::mpsc::Receiver<String> {
    use crate::world_service::DISCOVERY_METHOD;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let proxy = intent_proxy(&conn);
        let reply: (String,) = proxy
            .call(DISCOVERY_METHOD, &(request,))
            .expect("discover answers");
        let _ = tx.send(reply.0);
    });
    rx
}

#[test]
fn gnome_lifecycle_suspend_resume_proof_and_retirements() {
    use crate::world_service::{QUEUE_METHOD, READ_METHOD, TAKE_METHOD, WAIT_METHOD};
    let bus = PrivateBus::start();
    let (server, _auth, observer, _world, queue_gate, _discovery_gate) = lcgn_serve_gnome(&bus);
    let owner = bus.session();
    owner
        .request_name(gnome_trusted_name())
        .expect("claim GNOME Shell name");
    let proxy = intent_proxy(&owner);
    let issuer = bus.session();
    let issuer_proxy = intent_proxy(&issuer);

    let gen1 = lcgn_boot(&proxy, "adapter-1", "hs-lc-1");
    let boot1 = lcgn_envelope("adapter-1", &gen1, "src-lc-1", 1, &[("win-a", "native-1")]);
    let accepted = lcgn_capture(&proxy, &boot1);
    assert_eq!(accepted["ready"], true, "{accepted}");
    let boot2 = lcgn_envelope("adapter-1", &gen1, "src-lc-2", 2, &[("win-a", "native-1")]);
    let accepted = lcgn_capture(&proxy, &boot2);
    assert_eq!(accepted["ready"], true, "{accepted}");

    // A parked external command and a parked actuator wait retire at
    // suspend. The wait cursor is the epoch after exactly one queue.
    let queued = lcgn_call(
        &issuer_proxy,
        QUEUE_METHOD,
        &format!(
            "{{\"v\":4,\"gen\":\"{gen1}\",\"client\":\"panel-1\",\"clientCmd\":\"1\",\
              \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
        ),
    );
    assert_eq!(queued["outcome"], "queued", "{queued}");
    let (tx, rx) = std::sync::mpsc::channel();
    let waiter_conn = owner.clone();
    let wait_req = format!(
        "{{\"v\":4,\"gen\":\"{gen1}\",\"adapter\":\"adapter-1\",\"nonce\":\"wait-lc-1\",\"cursor\":\"1\"}}"
    );
    std::thread::spawn(move || {
        let proxy = intent_proxy(&waiter_conn);
        let reply: (String,) = proxy.call(WAIT_METHOD, &(wait_req,)).expect("wait answers");
        let _ = tx.send(reply.0);
    });

    // An in-flight issuer ticket blocked after authorization retires
    // at suspend: releasing it after the lifecycle commit must not
    // admit or publish the command.
    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (result_tx, result_rx) = std::sync::mpsc::channel();
    let release_lock = Arc::new(async_lock::Mutex::new(()));
    let held_release = release_lock.lock_blocking();
    *queue_gate
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = Some(Arc::new(super::TestQueueAuthGate {
        entered_tx,
        release_lock: Arc::clone(&release_lock),
        result_tx: Some(result_tx),
    }));
    let ticket_conn = issuer.clone();
    let ticket_req = format!(
        "{{\"v\":4,\"gen\":\"{gen1}\",\"client\":\"panel-1\",\"clientCmd\":\"ticket-1\",\
          \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
    );
    let ticket_thread = std::thread::spawn(move || {
        let proxy = intent_proxy(&ticket_conn);
        let _ = proxy.call_method(QUEUE_METHOD, &(ticket_req,));
    });
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("queue handler reached post-auth barrier");

    let suspended = lcgn_discover(&proxy, &lcgn_suspend_hint("adapter-1", "susp-1", &gen1));
    assert_eq!(suspended["type"], "lifecycle-reply", "{suspended}");
    assert_eq!(suspended["adapter"], "adapter-1", "{suspended}");
    assert_eq!(suspended["req"], "susp-1", "{suspended}");
    assert_eq!(suspended["gen"], gen1.as_str(), "{suspended}");

    // The retired ticket refuses on release and never admits, even
    // though its authorization completed before suspend.
    drop(held_release);
    let ticket_reply: serde_json::Value = serde_json::from_str(
        &result_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("blocked queue handler completes after release"),
    )
    .expect("ticket reply is JSON");
    assert_eq!(ticket_reply["outcome"], "rejected", "{ticket_reply}");
    assert_eq!(ticket_reply["kind"], "unauthorized", "{ticket_reply}");
    ticket_thread.join().expect("ticket thread finishes");

    // Every interleaving resolves to the lifecycle refusal; the
    // reply itself is the barrier (no lease sleep).
    let wait_reply: serde_json::Value = serde_json::from_str(
        &rx.recv_timeout(std::time::Duration::from_secs(10))
            .expect("parked wait finishes at suspend"),
    )
    .expect("wait reply is JSON");
    assert_eq!(wait_reply["outcome"], "rejected", "{wait_reply}");
    assert_eq!(wait_reply["kind"], "lifecycle-unavailable", "{wait_reply}");

    // Queue/take/read/wait and captures retire in phase; prior
    // source replay is guarded, never republished.
    let queued2 = lcgn_call(
        &issuer_proxy,
        QUEUE_METHOD,
        &format!(
            "{{\"v\":4,\"gen\":\"{gen1}\",\"client\":\"panel-1\",\"clientCmd\":\"2\",\
              \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
        ),
    );
    assert_eq!(queued2["kind"], "lifecycle-unavailable", "{queued2}");
    let taken = lcgn_call(
        &issuer_proxy,
        TAKE_METHOD,
        &format!("{{\"v\":4,\"gen\":\"{gen1}\",\"client\":\"panel-1\",\"clientCmd\":\"1\"}}"),
    );
    assert_eq!(taken["kind"], "lifecycle-unavailable", "{taken}");
    let read = lcgn_call(&issuer_proxy, READ_METHOD, r#"{"v":4,"req":"read-lc-1"}"#);
    assert_eq!(read["kind"], "lifecycle-unavailable", "{read}");
    let replayed = lcgn_capture(&proxy, &boot2);
    assert_eq!(replayed["outcome"], "rejected", "{replayed}");
    assert_eq!(replayed["kind"], "lifecycle-unavailable", "{replayed}");
    let fresh = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-1", &gen1, "src-lc-3", 3, &[("win-a", "native-1")]),
    );
    assert_eq!(fresh["kind"], "lifecycle-unavailable", "{fresh}");
    let waited = lcgn_call(
        &proxy,
        WAIT_METHOD,
        &format!(
            "{{\"v\":4,\"gen\":\"{gen1}\",\"adapter\":\"adapter-1\",\"nonce\":\"wait-lc-2\",\"cursor\":\"0\"}}"
        ),
    );
    assert_eq!(waited["kind"], "lifecycle-unavailable", "{waited}");
    let duplicate_hint = lcgn_discover(&proxy, &lcgn_suspend_hint("adapter-1", "susp-2", &gen1));
    assert_eq!(
        duplicate_hint["kind"], "lifecycle-unavailable",
        "{duplicate_hint}"
    );
    assert_eq!(duplicate_hint["gen"], gen1.as_str(), "{duplicate_hint}");

    // Settings for the suspended binding refuse in phase: the grant
    // floor below must stay at rev 1, never advanced while suspended.
    let suspended_settings = lcgn_discover(
        &proxy,
        &lcgn_settings("adapter-1", &gen1, "settings-lc-x", 2),
    );
    assert_eq!(
        suspended_settings["outcome"], "rejected",
        "{suspended_settings}"
    );
    assert_eq!(
        suspended_settings["kind"], "lifecycle-unavailable",
        "{suspended_settings}"
    );
    assert_eq!(
        suspended_settings["gen"],
        gen1.as_str(),
        "{suspended_settings}"
    );

    // Resume refusals leave the suspended session unchanged.
    let wrong_count = lcgn_discover(
        &proxy,
        &lcgn_resume_request("adapter-2", "resume-x", 3, false),
    );
    assert_eq!(wrong_count["kind"], "resume-unavailable", "{wrong_count}");
    assert_eq!(wrong_count["gen"], "", "{wrong_count}");
    let wrong_caps = lcgn_discover(
        &proxy,
        &lcgn_resume_request("adapter-2", "resume-y", 2, true),
    );
    assert_eq!(wrong_caps["kind"], "resume-unavailable", "{wrong_caps}");

    let grant = lcgn_discover(
        &proxy,
        &lcgn_resume_request("adapter-2", "resume-1", 2, false),
    );
    assert_eq!(grant["type"], "resume-reply", "{grant}");
    assert_eq!(grant["adapter"], "adapter-2", "{grant}");
    assert_eq!(grant["req"], "resume-1", "{grant}");
    assert_eq!(grant["ready"], false, "{grant}");
    assert_eq!(grant["sourceFloor"], "2", "{grant}");
    assert_eq!(grant["settingsRev"], "1", "{grant}");
    assert_eq!(
        grant["nativeRoster"],
        serde_json::json!(["native-1", "native-2"]),
        "{grant}"
    );
    let gen2 = grant["gen"].as_str().expect("grant gen").to_owned();
    assert_ne!(gen2, gen1);

    // Duplicate/lost grant: no replay, explicitly unavailable.
    let duplicate_grant = lcgn_discover(
        &proxy,
        &lcgn_resume_request("adapter-2", "resume-1", 2, false),
    );
    assert_eq!(
        duplicate_grant["kind"], "resume-unavailable",
        "{duplicate_grant}"
    );
    assert_eq!(duplicate_grant["gen"], "", "{duplicate_grant}");

    // Queueing is closed during proof; wrong adapter fences before
    // the proof slot; proof before fresh settings is phase-blocked
    // and does not consume the slot.
    let queued_proof = lcgn_call(
        &issuer_proxy,
        QUEUE_METHOD,
        &format!(
            "{{\"v\":4,\"gen\":\"{gen2}\",\"client\":\"panel-1\",\"clientCmd\":\"1\",\
              \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
        ),
    );
    assert_eq!(
        queued_proof["kind"], "lifecycle-unavailable",
        "{queued_proof}"
    );
    let wrong_adapter = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-1", &gen2, "src-lc-4", 3, &[("win-a", "native-1")]),
    );
    assert_eq!(wrong_adapter["kind"], "unknown-adapter", "{wrong_adapter}");
    let early_proof = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-2", &gen2, "src-lc-5", 3, &[("win-a", "native-1")]),
    );
    assert_eq!(
        early_proof["kind"], "lifecycle-unavailable",
        "{early_proof}"
    );
    let duplicate_settings = lcgn_discover(
        &proxy,
        &lcgn_settings("adapter-2", &gen2, "settings-lc-2", 1),
    );
    assert_eq!(
        duplicate_settings["status"], "accepted",
        "{duplicate_settings}"
    );
    let still_early = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-2", &gen2, "src-lc-6", 4, &[("win-a", "native-1")]),
    );
    assert_eq!(
        still_early["kind"], "lifecycle-unavailable",
        "{still_early}"
    );
    let fresh_settings = lcgn_discover(
        &proxy,
        &lcgn_settings("adapter-2", &gen2, "settings-lc-3", 2),
    );
    assert_eq!(fresh_settings["status"], "accepted", "{fresh_settings}");

    // Stale source and malformed proof refuse without consuming.
    let stale = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-2", &gen2, "src-lc-7", 4, &[("win-a", "native-1")]),
    );
    assert_eq!(stale["kind"], "stale-source", "{stale}");
    let malformed = lcgn_capture(
        &proxy,
        &lcgn_envelope_rows(
            "adapter-2",
            &gen2,
            "src-lc-8",
            5,
            "{\"out\":\"DP-1\"}",
            "win-a",
        ),
    );
    assert_eq!(malformed["outcome"], "rejected", "{malformed}");
    assert_eq!(malformed["kind"], "malformed", "{malformed}");

    // The verified proof commits through the ordinary capture route
    // and active authority returns.
    let proof = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-2", &gen2, "src-lc-9", 6, &[("win-a", "native-1")]),
    );
    assert_eq!(proof["ready"], true, "{proof}");
    assert_eq!(proof["gen"], gen2.as_str(), "{proof}");
    let read = lcgn_call(&issuer_proxy, READ_METHOD, r#"{"v":4,"req":"read-lc-2"}"#);
    assert_eq!(read["outcome"], "presentation", "{read}");
    assert_eq!(read["gen"], gen2.as_str(), "{read}");

    // Command scopes reset across the rebind: the pre-suspend
    // clientCmd files fresh under the new generation and drains.
    let queued_after = lcgn_call(
        &issuer_proxy,
        QUEUE_METHOD,
        &format!(
            "{{\"v\":4,\"gen\":\"{gen2}\",\"client\":\"panel-1\",\"clientCmd\":\"1\",\
              \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
        ),
    );
    assert_eq!(queued_after["outcome"], "queued", "{queued_after}");
    let drained = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-2", &gen2, "src-lc-10", 7, &[("win-a", "native-1")]),
    );
    assert_eq!(drained["ready"], true, "{drained}");
    let taken_after = lcgn_call(
        &issuer_proxy,
        TAKE_METHOD,
        &format!("{{\"v\":4,\"gen\":\"{gen2}\",\"client\":\"panel-1\",\"clientCmd\":\"1\"}}"),
    );
    assert_eq!(taken_after["outcome"], "ready", "{taken_after}");
    // The retired in-flight ticket never filed work under either
    // generation: collecting it under the adopted generation finds
    // no admitted command.
    let ticket_take = lcgn_call(
        &issuer_proxy,
        TAKE_METHOD,
        &format!(
            "{{\"v\":4,\"gen\":\"{gen2}\",\"client\":\"panel-1\",\"clientCmd\":\"ticket-1\"}}"
        ),
    );
    assert_eq!(ticket_take["outcome"], "rejected", "{ticket_take}");
    assert!(ticket_take["kind"] != "queued", "{ticket_take}");

    drop(issuer_proxy);
    drop(proxy);
    drop(issuer);
    drop(owner);
    server.close().expect("close serving connection");
    observer.join().expect("drainer exits");
    drop(bus);
}

#[test]
fn gnome_lifecycle_proof_failure_seals_and_handshake_recovers() {
    let bus = PrivateBus::start();
    let (server, _auth, observer, _world, _queue_gate, _discovery_gate) = lcgn_serve_gnome(&bus);
    let owner = bus.session();
    owner
        .request_name(gnome_trusted_name())
        .expect("claim GNOME Shell name");
    let proxy = intent_proxy(&owner);

    let gen1 = lcgn_boot(&proxy, "adapter-1", "hs-lc-b1");
    let accepted = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-1", &gen1, "src-b1", 1, &[("win-a", "native-1")]),
    );
    assert_eq!(accepted["ready"], true, "{accepted}");
    let suspended = lcgn_discover(&proxy, &lcgn_suspend_hint("adapter-1", "susp-b1", &gen1));
    assert_eq!(suspended["type"], "lifecycle-reply", "{suspended}");
    let grant = lcgn_discover(
        &proxy,
        &lcgn_resume_request("adapter-2", "resume-b1", 2, false),
    );
    assert_eq!(grant["type"], "resume-reply", "{grant}");
    let gen2 = grant["gen"].as_str().expect("grant gen").to_owned();
    let settings = lcgn_discover(&proxy, &lcgn_settings("adapter-2", &gen2, "settings-b1", 2));
    assert_eq!(settings["status"], "accepted", "{settings}");

    // Syntax refuses without consuming; a well-formed birth during
    // suspension seals the proof slot as resume-proof-failed.
    let malformed = lcgn_capture(
        &proxy,
        &lcgn_envelope_rows(
            "adapter-2",
            &gen2,
            "src-b2",
            2,
            "{\"out\":\"DP-1\"}",
            "win-a",
        ),
    );
    assert_eq!(malformed["kind"], "malformed", "{malformed}");
    let birth = lcgn_capture(
        &proxy,
        &lcgn_envelope(
            "adapter-2",
            &gen2,
            "src-b3",
            3,
            &[("win-a", "native-1"), ("win-b", "native-2")],
        ),
    );
    assert_eq!(birth["outcome"], "rejected", "{birth}");
    assert_eq!(birth["kind"], "resume-proof-failed", "{birth}");
    assert_eq!(birth["gen"], gen2.as_str(), "{birth}");
    assert_eq!(birth["source"], "src-b3", "{birth}");
    // Sealed: even a now-correct capture cannot reopen the slot.
    let retry = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-2", &gen2, "src-b4", 4, &[("win-a", "native-1")]),
    );
    assert_eq!(retry["kind"], "resume-proof-failed", "{retry}");
    // Sealed-phase settings for the current binding refuse like
    // suspended-phase settings, without mutation.
    let sealed_settings =
        lcgn_discover(&proxy, &lcgn_settings("adapter-2", &gen2, "settings-b2", 3));
    assert_eq!(
        sealed_settings["kind"], "lifecycle-unavailable",
        "{sealed_settings}"
    );
    assert_eq!(sealed_settings["gen"], gen2.as_str(), "{sealed_settings}");
    let read = lcgn_call(
        &proxy,
        crate::world_service::READ_METHOD,
        r#"{"v":4,"req":"read-b1"}"#,
    );
    assert_eq!(read["kind"], "lifecycle-unavailable", "{read}");

    // Recovery is the ordinary fresh handshake.
    let gen3 = lcgn_boot(&proxy, "adapter-3", "hs-lc-b2");
    assert_ne!(gen3, gen2);
    let recovered = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-3", &gen3, "src-b5", 1, &[("win-a", "native-1")]),
    );
    assert_eq!(recovered["ready"], true, "{recovered}");

    drop(proxy);
    drop(owner);
    server.close().expect("close serving connection");
    observer.join().expect("drainer exits");
    drop(bus);
}

#[test]
fn gnome_lifecycle_binding_refusals_and_late_hints() {
    let bus = PrivateBus::start();
    let (server, _auth, observer, _world, _queue_gate, _discovery_gate) = lcgn_serve_gnome(&bus);
    let owner = bus.session();
    owner
        .request_name(gnome_trusted_name())
        .expect("claim GNOME Shell name");
    let proxy = intent_proxy(&owner);

    let gen1 = lcgn_boot(&proxy, "adapter-1", "hs-lc-c1");
    let accepted = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-1", &gen1, "src-c1", 1, &[("win-a", "native-1")]),
    );
    assert_eq!(accepted["ready"], true, "{accepted}");

    // Missed hint: resume without a prior suspend is unavailable.
    let missed = lcgn_discover(
        &proxy,
        &lcgn_resume_request("adapter-2", "resume-c0", 2, false),
    );
    assert_eq!(missed["kind"], "resume-unavailable", "{missed}");
    assert_eq!(missed["gen"], "", "{missed}");

    // Generation fences first; a wrong adapter fences next; neither
    // disturbs the live session.
    let wrong_gen = lcgn_discover(&proxy, &lcgn_suspend_hint("adapter-1", "susp-c1", "gen-9"));
    assert_eq!(wrong_gen["kind"], "generation-mismatch", "{wrong_gen}");
    assert_eq!(wrong_gen["gen"], gen1.as_str(), "{wrong_gen}");
    let wrong_adapter = lcgn_discover(&proxy, &lcgn_suspend_hint("adapter-x", "susp-c2", &gen1));
    assert_eq!(wrong_adapter["kind"], "unknown-adapter", "{wrong_adapter}");
    let accepted = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-1", &gen1, "src-c2", 2, &[("win-a", "native-1")]),
    );
    assert_eq!(accepted["ready"], true, "{accepted}");

    let suspended = lcgn_discover(&proxy, &lcgn_suspend_hint("adapter-1", "susp-c3", &gen1));
    assert_eq!(suspended["type"], "lifecycle-reply", "{suspended}");
    let grant = lcgn_discover(
        &proxy,
        &lcgn_resume_request("adapter-2", "resume-c1", 2, false),
    );
    assert_eq!(grant["type"], "resume-reply", "{grant}");
    let gen2 = grant["gen"].as_str().expect("grant gen").to_owned();

    // Wrong adapter proof fences on the lifetime; the slot stays.
    let wrong_proof = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-1", &gen2, "src-c3", 3, &[("win-a", "native-1")]),
    );
    assert_eq!(wrong_proof["kind"], "unknown-adapter", "{wrong_proof}");
    let settings = lcgn_discover(&proxy, &lcgn_settings("adapter-2", &gen2, "settings-c1", 2));
    assert_eq!(settings["status"], "accepted", "{settings}");
    let proof = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-2", &gen2, "src-c4", 3, &[("win-a", "native-1")]),
    );
    assert_eq!(proof["ready"], true, "{proof}");

    // Late hints for the retired binding fence on generation and
    // never disturb the rebound session.
    let late_suspend = lcgn_discover(&proxy, &lcgn_suspend_hint("adapter-1", "susp-c4", &gen1));
    assert_eq!(
        late_suspend["kind"], "generation-mismatch",
        "{late_suspend}"
    );
    let late_reset = lcgn_discover(&proxy, &lcgn_reset_hint("adapter-1", "reset-c1", &gen1));
    assert_eq!(late_reset["kind"], "generation-mismatch", "{late_reset}");
    let accepted = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-2", &gen2, "src-c5", 4, &[("win-a", "native-1")]),
    );
    assert_eq!(accepted["ready"], true, "{accepted}");

    drop(proxy);
    drop(owner);
    server.close().expect("close serving connection");
    observer.join().expect("drainer exits");
    drop(bus);
}

#[test]
fn gnome_lifecycle_owner_loss_mid_suspend_drops_session() {
    let bus = PrivateBus::start();
    let (server, _auth, observer, world, _queue_gate, _discovery_gate) = lcgn_serve_gnome(&bus);
    let owner_a = bus.session();
    owner_a
        .request_name(gnome_trusted_name())
        .expect("claim GNOME Shell name");
    let proxy_a = intent_proxy(&owner_a);
    let gen1 = lcgn_boot(&proxy_a, "adapter-1", "hs-lc-d1");
    let accepted = lcgn_capture(
        &proxy_a,
        &lcgn_envelope("adapter-1", &gen1, "src-d1", 1, &[("win-a", "native-1")]),
    );
    assert_eq!(accepted["ready"], true, "{accepted}");
    let suspended = lcgn_discover(&proxy_a, &lcgn_suspend_hint("adapter-1", "susp-d1", &gen1));
    assert_eq!(suspended["type"], "lifecycle-reply", "{suspended}");

    owner_a
        .release_name(gnome_trusted_name())
        .expect("release GNOME Shell name mid-suspend");

    // Causal barrier: the ordered read proves the loss teardown ran.
    let barrier = read_world_barrier(&proxy_a);
    assert_eq!(barrier["kind"], "not-ready", "{barrier}");
    let rotated = barrier["gen"].as_str().expect("barrier gen").to_owned();
    assert_ne!(rotated, gen1, "mid-suspend loss drops the retained session");
    assert_eq!(world.generation(), rotated);

    // The successor cannot resume the dropped session; only a fresh
    // handshake recovers.
    let owner_b = bus.session();
    owner_b
        .request_name(gnome_trusted_name())
        .expect("successor claims GNOME Shell name");
    let proxy_b = intent_proxy(&owner_b);
    let resume = lcgn_discover(
        &proxy_b,
        &lcgn_resume_request("adapter-2", "resume-d1", 2, false),
    );
    assert_eq!(resume["kind"], "resume-unavailable", "{resume}");
    let gen2 = lcgn_boot(&proxy_b, "adapter-2", "hs-lc-d2");
    let accepted = lcgn_capture(
        &proxy_b,
        &lcgn_envelope("adapter-2", &gen2, "src-d2", 1, &[("win-a", "native-1")]),
    );
    assert_eq!(accepted["ready"], true, "{accepted}");

    drop(proxy_a);
    drop(proxy_b);
    drop(owner_a);
    drop(owner_b);
    server.close().expect("close serving connection");
    observer.join().expect("drainer exits");
    drop(bus);
}

#[test]
fn kde_lifecycle_arms_refused() {
    let bus = PrivateBus::start();
    let endpoint = PlannerEndpoint::without_intent_store();
    let (server, observer) = serve_world_with_owner_monitor(&bus, endpoint);
    let owner = bus.session();
    claim_kwin_name(&owner);
    let proxy = intent_proxy(&owner);
    let generation = discover_full(&proxy, "kde-lc-adapter", "hs-lc-k1");
    let accepted = lcgn_capture(
        &proxy,
        &capture_envelope("kde-lc-adapter", &generation, "src-k1", 1),
    );
    assert_eq!(accepted["ready"], true, "{accepted}");

    let suspended = lcgn_discover(
        &proxy,
        &lcgn_suspend_hint("kde-lc-adapter", "susp-k1", &generation),
    );
    assert_eq!(suspended["outcome"], "rejected", "{suspended}");
    assert_eq!(suspended["kind"], "lifecycle-unavailable", "{suspended}");
    assert_eq!(suspended["gen"], generation.as_str(), "{suspended}");
    let resumed = lcgn_discover(
        &proxy,
        &lcgn_resume_request("adapter-2", "resume-k1", 2, false),
    );
    assert_eq!(resumed["kind"], "lifecycle-unavailable", "{resumed}");
    let reset = lcgn_discover(
        &proxy,
        &lcgn_reset_hint("kde-lc-adapter", "reset-k1", &generation),
    );
    assert_eq!(reset["kind"], "lifecycle-unavailable", "{reset}");

    // The KDE session is untouched by the refused arms.
    let accepted = lcgn_capture(
        &proxy,
        &capture_envelope("kde-lc-adapter", &generation, "src-k2", 2),
    );
    assert_eq!(accepted["ready"], true, "{accepted}");

    drop(proxy);
    drop(owner);
    server.close().expect("close serving connection");
    observer.join().expect("drainer exits");
    drop(bus);
}

#[test]
fn gnome_lifecycle_pause_lease_survives_suspend_and_reset() {
    let bus = PrivateBus::start();
    let (server, _auth, observer, capture, _root) = serve_gnome_capture_endpoint(&bus);
    let owner = bus.session();
    owner
        .request_name(gnome_trusted_name())
        .expect("claim GNOME Shell name");
    let proxy = intent_proxy(&owner);
    let gen1 = lcgn_boot(&proxy, "adapter-1", "hs-lc-f1");
    let accepted = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-1", &gen1, "src-f1", 1, &[("win-a", "native-1")]),
    );
    assert_eq!(accepted["ready"], true, "{accepted}");

    let pid = std::process::id();
    capture_pause_warm(&proxy);
    capture_pause_begin(&proxy, pid, 7, 10_000).expect("authorized begin");
    assert!(capture.is_paused());

    let suspended = lcgn_discover(&proxy, &lcgn_suspend_hint("adapter-1", "susp-f1", &gen1));
    assert_eq!(suspended["type"], "lifecycle-reply", "{suspended}");
    capture_pause_renew(&proxy, 7, 10_000).expect("lease survives suspend");

    let grant = lcgn_discover(
        &proxy,
        &lcgn_resume_request("adapter-2", "resume-f1", 2, false),
    );
    assert_eq!(grant["type"], "resume-reply", "{grant}");
    let gen2 = grant["gen"].as_str().expect("grant gen").to_owned();
    let settings = lcgn_discover(&proxy, &lcgn_settings("adapter-2", &gen2, "settings-f1", 2));
    assert_eq!(settings["status"], "accepted", "{settings}");
    let proof = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-2", &gen2, "src-f2", 2, &[("win-a", "native-1")]),
    );
    assert_eq!(proof["ready"], true, "{proof}");
    capture_pause_renew(&proxy, 7, 10_000).expect("lease survives resume");

    let reset = lcgn_discover(&proxy, &lcgn_reset_hint("adapter-2", "reset-f1", &gen2));
    assert_eq!(reset["type"], "lifecycle-reply", "{reset}");
    assert_eq!(reset["gen"], gen2.as_str(), "{reset}");
    capture_pause_renew(&proxy, 7, 10_000).expect("lease survives reset");
    capture_pause_end(&proxy, 7).expect("lease still ends cleanly");

    drop(proxy);
    drop(owner);
    server.close().expect("close serving connection");
    observer.join().expect("drainer exits");
    drop(bus);
}

#[test]
fn gnome_lifecycle_unarmed_direct_entry_refused() {
    let service = WorldService::with_host(Host::Gnome);
    let handshake = service
        .discover(&lcgn_handshake("adapter-1", "hs-lc-g1"))
        .expect("direct handshake routes");
    let handshake: serde_json::Value = serde_json::from_str(&handshake).expect("JSON");
    let generation = handshake["gen"].as_str().expect("gen").to_owned();
    let settings = service
        .discover(&lcgn_settings("adapter-1", &generation, "settings-g1", 1))
        .expect("direct settings route");
    let settings: serde_json::Value = serde_json::from_str(&settings).expect("JSON");
    assert_eq!(settings["status"], "accepted", "{settings}");
    let accepted = service
        .evaluate_capture(&lcgn_envelope(
            "adapter-1",
            &generation,
            "src-g1",
            1,
            &[("win-a", "native-1")],
        ))
        .expect("direct capture routes");
    let accepted: serde_json::Value = serde_json::from_str(&accepted).expect("JSON");
    assert_eq!(accepted["ready"], true, "{accepted}");

    // Direct/unarmed entry never grants the lifecycle exception:
    // no retention opt-in was taken and every arm refuses in-band.
    for request in [
        lcgn_suspend_hint("adapter-1", "susp-g1", &generation),
        lcgn_resume_request("adapter-2", "resume-g1", 2, false),
        lcgn_reset_hint("adapter-1", "reset-g1", &generation),
    ] {
        let refused = service.discover(&request).expect("in-band refusal");
        let refused: serde_json::Value = serde_json::from_str(&refused).expect("JSON");
        assert_eq!(refused["kind"], "lifecycle-unavailable", "{refused}");
    }
    let accepted = service
        .evaluate_capture(&lcgn_envelope(
            "adapter-1",
            &generation,
            "src-g2",
            2,
            &[("win-a", "native-1")],
        ))
        .expect("direct capture still routes");
    let accepted: serde_json::Value = serde_json::from_str(&accepted).expect("JSON");
    assert_eq!(accepted["ready"], true, "{accepted}");
}

#[test]
fn gnome_lifecycle_delayed_discovery_receipts_fenced_by_position() {
    let bus = PrivateBus::start();
    let (server, _auth, observer, _world, _queue_gate, discovery_gate) = lcgn_serve_gnome(&bus);
    let owner = bus.session();
    owner
        .request_name(gnome_trusted_name())
        .expect("claim GNOME Shell name");
    let proxy = intent_proxy(&owner);

    let gen1 = lcgn_boot(&proxy, "adapter-1", "hs-lc-o1");
    let accepted = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-1", &gen1, "src-o1", 1, &[("win-a", "native-1")]),
    );
    assert_eq!(accepted["ready"], true, "{accepted}");
    let suspended = lcgn_discover(&proxy, &lcgn_suspend_hint("adapter-1", "susp-o1", &gen1));
    assert_eq!(suspended["type"], "lifecycle-reply", "{suspended}");

    // Causal order: an older handshake handler is authorized and
    // parked before the backend commit; a newer resume grant commits
    // first. Releasing the older handler must fence it stale instead
    // of replacing the resumed binding.
    let (entered_rx, release_lock) = lcgn_install_discovery_gate(&discovery_gate, "hs-delayed");
    let held_release = release_lock.lock_blocking();
    let delayed_rx = lcgn_spawn_discover(owner.clone(), lcgn_handshake("adapter-1", "hs-delayed"));
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("delayed handshake reached commit barrier");

    let grant = lcgn_discover(
        &proxy,
        &lcgn_resume_request("adapter-2", "resume-o1", 2, false),
    );
    assert_eq!(grant["type"], "resume-reply", "{grant}");
    let gen2 = grant["gen"].as_str().expect("grant gen").to_owned();
    let settings = lcgn_discover(&proxy, &lcgn_settings("adapter-2", &gen2, "settings-o1", 2));
    assert_eq!(settings["status"], "accepted", "{settings}");
    let proof = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-2", &gen2, "src-o2", 2, &[("win-a", "native-1")]),
    );
    assert_eq!(proof["ready"], true, "{proof}");

    drop(held_release);
    let delayed: serde_json::Value = serde_json::from_str(
        &delayed_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("delayed handshake completes"),
    )
    .expect("delayed reply is JSON");
    assert_eq!(delayed["outcome"], "rejected", "{delayed}");
    assert_eq!(delayed["kind"], "request-superseded", "{delayed}");
    assert_eq!(delayed["gen"], gen2.as_str(), "{delayed}");
    // The resumed binding is untouched by the fenced handshake.
    let accepted = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-2", &gen2, "src-o3", 3, &[("win-a", "native-1")]),
    );
    assert_eq!(accepted["ready"], true, "{accepted}");

    // A malformed newer operation never supersedes: an older valid
    // handshake parked across it still commits.
    let (entered_rx, release_lock) = lcgn_install_discovery_gate(&discovery_gate, "hs-old2");
    let held_release = release_lock.lock_blocking();
    let delayed_rx = lcgn_spawn_discover(owner.clone(), lcgn_handshake("adapter-9", "hs-old2"));
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("older handshake reached commit barrier");
    let malformed = lcgn_discover(
        &proxy,
        "{\"type\":\"resume\",\"v\":4,\"adapter\":\"adapter-2\",\"req\":\"bad-1\"}",
    );
    assert_eq!(malformed["outcome"], "rejected", "{malformed}");
    assert_eq!(malformed["kind"], "malformed", "{malformed}");
    // Wrong-generation and wrong-adapter newer operations cannot
    // poison the scope either: they must run while the older
    // handshake is still parked before its commit.
    let wrong_gen = lcgn_discover(&proxy, &lcgn_suspend_hint("adapter-2", "susp-o4", "gen-9"));
    assert_eq!(wrong_gen["kind"], "generation-mismatch", "{wrong_gen}");
    let wrong_adapter = lcgn_discover(&proxy, &lcgn_suspend_hint("adapter-x", "susp-o5", &gen2));
    assert_eq!(wrong_adapter["kind"], "unknown-adapter", "{wrong_adapter}");
    drop(held_release);
    let delayed: serde_json::Value = serde_json::from_str(
        &delayed_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("older handshake completes"),
    )
    .expect("delayed reply is JSON");
    assert_eq!(delayed["type"], "handshake-reply", "{delayed}");
    let gen9 = delayed["gen"]
        .as_str()
        .expect("old handshake gen")
        .to_owned();
    assert_ne!(gen9, gen2);

    // The older broad handshake cannot reset a newer grant either:
    // park a handshake received before a resume and release it
    // after the grant commits.
    let settings9 = lcgn_discover(&proxy, &lcgn_settings("adapter-9", &gen9, "settings-o3", 1));
    assert_eq!(settings9["status"], "accepted", "{settings9}");
    let accepted9 = lcgn_capture(
        &proxy,
        &lcgn_envelope("adapter-9", &gen9, "src-o6", 1, &[("win-a", "native-1")]),
    );
    assert_eq!(accepted9["ready"], true, "{accepted9}");
    let suspended = lcgn_discover(&proxy, &lcgn_suspend_hint("adapter-9", "susp-o3", &gen9));
    assert_eq!(suspended["type"], "lifecycle-reply", "{suspended}");
    let (entered_rx, release_lock) = lcgn_install_discovery_gate(&discovery_gate, "hs-old3");
    let held_release = release_lock.lock_blocking();
    let delayed_rx = lcgn_spawn_discover(owner.clone(), lcgn_handshake("adapter-9", "hs-old3"));
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("pre-grant handshake reached commit barrier");
    let grant = lcgn_discover(
        &proxy,
        &lcgn_resume_request("adapter-4", "resume-o4", 2, false),
    );
    assert_eq!(grant["type"], "resume-reply", "{grant}");
    drop(held_release);
    let delayed: serde_json::Value = serde_json::from_str(
        &delayed_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("pre-grant handshake completes"),
    )
    .expect("delayed reply is JSON");
    assert_eq!(delayed["kind"], "request-superseded", "{delayed}");

    drop(proxy);
    drop(owner);
    server.close().expect("close serving connection");
    observer.join().expect("drainer exits");
    drop(bus);
}

#[test]
fn gnome_lifecycle_refused_newer_resume_does_not_supersede_older_suspend() {
    let bus = PrivateBus::start();
    let (server, _auth, observer, _world, _queue_gate, discovery_gate) = lcgn_serve_gnome(&bus);
    let owner = bus.session();
    owner
        .request_name(gnome_trusted_name())
        .expect("claim GNOME Shell name");
    let proxy = intent_proxy(&owner);

    let gen1 = lcgn_boot(&proxy, "adapter-1", "hs-refused-1");
    let accepted = lcgn_capture(
        &proxy,
        &lcgn_envelope(
            "adapter-1",
            &gen1,
            "src-refused-1",
            1,
            &[("win-a", "native-1")],
        ),
    );
    assert_eq!(accepted["ready"], true, "{accepted}");

    // An older valid suspend is parked after receipt authorization
    // and before its backend commit. A newer resume then commits
    // first but refuses in-band (`resume-unavailable` on the active
    // session): decodable, yet not an accepted binding change, so
    // it must not record a supersession horizon over the suspend.
    let (entered_rx, release_lock) =
        lcgn_install_discovery_gate(&discovery_gate, "susp-refused-old");
    let held_release = release_lock.lock_blocking();
    let delayed_rx = lcgn_spawn_discover(
        owner.clone(),
        lcgn_suspend_hint("adapter-1", "susp-refused-old", &gen1),
    );
    entered_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("older suspend reached commit barrier");
    let refused = lcgn_discover(
        &proxy,
        &lcgn_resume_request("adapter-2", "resume-refused-new", 2, false),
    );
    assert_eq!(refused["outcome"], "rejected", "{refused}");
    assert_eq!(refused["kind"], "resume-unavailable", "{refused}");

    drop(held_release);
    let delayed: serde_json::Value = serde_json::from_str(
        &delayed_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("older suspend completes"),
    )
    .expect("delayed reply is JSON");
    assert_eq!(delayed["type"], "lifecycle-reply", "{delayed}");
    assert_eq!(delayed["gen"], gen1.as_str(), "{delayed}");

    // The landed suspend retained the session, so the same resume
    // now grants under a fresh generation and proves active again.
    let grant = lcgn_discover(
        &proxy,
        &lcgn_resume_request("adapter-2", "resume-refused-grant", 2, false),
    );
    assert_eq!(grant["type"], "resume-reply", "{grant}");
    let gen2 = grant["gen"].as_str().expect("grant gen").to_owned();
    assert_ne!(gen2, gen1);
    let settings = lcgn_discover(
        &proxy,
        &lcgn_settings("adapter-2", &gen2, "settings-refused-1", 2),
    );
    assert_eq!(settings["status"], "accepted", "{settings}");
    let proof = lcgn_capture(
        &proxy,
        &lcgn_envelope(
            "adapter-2",
            &gen2,
            "src-refused-2",
            2,
            &[("win-a", "native-1")],
        ),
    );
    assert_eq!(proof["ready"], true, "{proof}");

    drop(proxy);
    drop(owner);
    server.close().expect("close serving connection");
    observer.join().expect("drainer exits");
    drop(bus);
}

#[test]
fn gnome_lifecycle_oversize_replies_leave_session_unchanged() {
    use crate::world_service::{WORLD_SERVICE_MAX_REPLY, WorldServiceError};
    let service = WorldService::with_host(Host::Gnome);
    let armed_discover = |request: &str| {
        service
            .discover_call_fenced_armed(request, Some(&|| true), true, None)
            .expect("in-band discovery")
            .expect("armed fence commits")
    };
    let armed_capture = |envelope: &str| {
        let call = service
            .evaluate_capture_call_fenced_armed(envelope, Some(&|| true), true)
            .expect("in-band capture")
            .expect("armed fence commits");
        serde_json::from_str::<serde_json::Value>(&call.body).expect("capture JSON")
    };

    let handshake: serde_json::Value =
        serde_json::from_str(&armed_discover(&lcgn_handshake("adapter-1", "hs-lc-p1")).body)
            .expect("JSON");
    let gen1 = handshake["gen"].as_str().expect("gen").to_owned();
    let settings: serde_json::Value = serde_json::from_str(
        &armed_discover(&lcgn_settings("adapter-1", &gen1, "settings-p1", 1)).body,
    )
    .expect("JSON");
    assert_eq!(settings["status"], "accepted", "{settings}");
    let accepted = armed_capture(&lcgn_envelope(
        "adapter-1",
        &gen1,
        "src-p1",
        1,
        &[("win-a", "native-1")],
    ));
    assert_eq!(accepted["ready"], true, "{accepted}");

    // Oversize suspend acknowledgement: byte-check before mutation,
    // so the bound session stays active.
    service.set_max_reply_bytes_for_test(48);
    let oversize = service.discover_call_fenced_armed(
        &lcgn_suspend_hint("adapter-1", "susp-p1", &gen1),
        Some(&|| true),
        true,
        None,
    );
    assert!(
        matches!(oversize, Err(WorldServiceError::ReplyOversize)),
        "oversize suspend must fail closed: {oversize:?}"
    );
    service.set_max_reply_bytes_for_test(WORLD_SERVICE_MAX_REPLY);
    let accepted = armed_capture(&lcgn_envelope(
        "adapter-1",
        &gen1,
        "src-p2",
        2,
        &[("win-a", "native-1")],
    ));
    assert_eq!(accepted["ready"], true, "{accepted}");
    let suspended = armed_discover(&lcgn_suspend_hint("adapter-1", "susp-p2", &gen1));
    let suspended: serde_json::Value = serde_json::from_str(&suspended.body).expect("JSON");
    assert_eq!(suspended["type"], "lifecycle-reply", "{suspended}");

    // Oversize resume grant: prepare byte-check leaves the session
    // suspended and the grant issuable again under the real ceiling.
    service.set_max_reply_bytes_for_test(48);
    let oversize = service.discover_call_fenced_armed(
        &lcgn_resume_request("adapter-2", "resume-p1", 2, false),
        Some(&|| true),
        true,
        None,
    );
    assert!(
        matches!(oversize, Err(WorldServiceError::ReplyOversize)),
        "oversize grant must fail closed: {oversize:?}"
    );
    service.set_max_reply_bytes_for_test(WORLD_SERVICE_MAX_REPLY);
    let still_suspended = armed_capture(&lcgn_envelope(
        "adapter-1",
        &gen1,
        "src-p3",
        3,
        &[("win-a", "native-1")],
    ));
    assert_eq!(
        still_suspended["kind"], "lifecycle-unavailable",
        "{still_suspended}"
    );
    let grant = armed_discover(&lcgn_resume_request("adapter-2", "resume-p2", 2, false));
    let grant: serde_json::Value = serde_json::from_str(&grant.body).expect("JSON");
    assert_eq!(grant["type"], "resume-reply", "{grant}");
    let gen2 = grant["gen"].as_str().expect("grant gen").to_owned();
    let settings: serde_json::Value = serde_json::from_str(
        &armed_discover(&lcgn_settings("adapter-2", &gen2, "settings-p2", 2)).body,
    )
    .expect("JSON");
    assert_eq!(settings["status"], "accepted", "{settings}");
    let proof = armed_capture(&lcgn_envelope(
        "adapter-2",
        &gen2,
        "src-p4",
        3,
        &[("win-a", "native-1")],
    ));
    assert_eq!(proof["ready"], true, "{proof}");

    // Oversize reset acknowledgement: no rotation, session stays bound.
    service.set_max_reply_bytes_for_test(48);
    let oversize = service.discover_call_fenced_armed(
        &lcgn_reset_hint("adapter-2", "reset-p1", &gen2),
        Some(&|| true),
        true,
        None,
    );
    assert!(
        matches!(oversize, Err(WorldServiceError::ReplyOversize)),
        "oversize reset must fail closed: {oversize:?}"
    );
    service.set_max_reply_bytes_for_test(WORLD_SERVICE_MAX_REPLY);
    let accepted = armed_capture(&lcgn_envelope(
        "adapter-2",
        &gen2,
        "src-p5",
        4,
        &[("win-a", "native-1")],
    ));
    assert_eq!(accepted["ready"], true, "{accepted}");
    assert_eq!(accepted["gen"], gen2.as_str(), "{accepted}");
}
