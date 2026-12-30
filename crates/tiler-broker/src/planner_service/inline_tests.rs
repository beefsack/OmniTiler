/// Insert the optional inline lane just before the capture envelope's
/// closing brace. Tests derive absent, empty, invalid, and batched
/// variants from the same binding bytes.
fn with_inline_commands(envelope: &str, inline_commands: &str) -> String {
    let body = envelope
        .strip_suffix('}')
        .expect("capture envelope ends with a closing brace");
    format!("{body},\"inlineCommands\":{inline_commands}}}")
}

/// A ready two-window capture, optionally carrying the inline lane.
fn window_capture(
    adapter: &str,
    generation: &str,
    source: &str,
    seq: u64,
    focused: &str,
    inline_commands: Option<&str>,
) -> String {
    let base = two_window_capture_envelope(adapter, generation, source, seq, focused);
    match inline_commands {
        Some(commands) => with_inline_commands(&base, commands),
        None => base,
    }
}

/// A ready no-window capture, optionally carrying the inline lane.
fn empty_capture(
    adapter: &str,
    generation: &str,
    source: &str,
    seq: u64,
    inline_commands: Option<&str>,
) -> String {
    let base = capture_envelope(adapter, generation, source, seq);
    match inline_commands {
        Some(commands) => with_inline_commands(&base, commands),
        None => base,
    }
}

fn parse_json(reply: &str) -> serde_json::Value {
    serde_json::from_str(reply).expect("intent reply is JSON")
}

fn call_json(proxy: &zbus::blocking::Proxy<'_>, method: &str, request: &str) -> serde_json::Value {
    parse_json(&call_intent(proxy, method, request))
}

fn call_world_text(proxy: &zbus::blocking::Proxy<'_>, request: &str) -> String {
    call_intent(proxy, crate::world_service::WORLD_METHOD, request)
}

fn call_world(proxy: &zbus::blocking::Proxy<'_>, request: &str) -> serde_json::Value {
    parse_json(&call_world_text(proxy, request))
}

/// The two-window fixture carries native state facts, so the adapter must
/// advertise the properties its rows exercise or the core holds each
/// window as a `conflicting-fact` before commands can target it.
fn handshake_with_window_capabilities(adapter: &str, request: &str) -> String {
    handshake_request(adapter, request)
        .replacen("\"maximize\":false", "\"maximize\":true", 1)
        .replacen("\"fullscreen\":false", "\"fullscreen\":true", 1)
        .replacen("\"nativeSticky\":false", "\"nativeSticky\":true", 1)
}

fn discover_inline(proxy: &zbus::blocking::Proxy<'_>, adapter: &str) -> String {
    let handshake = call_json(
        proxy,
        crate::world_service::DISCOVERY_METHOD,
        &handshake_with_window_capabilities(adapter, &format!("d-{adapter}")),
    );
    assert_eq!(handshake["ready"], false, "{handshake}");
    let generation = handshake["gen"].as_str().expect("generation").to_owned();
    let settings = call_json(
        proxy,
        crate::world_service::DISCOVERY_METHOD,
        &settings_request(adapter, &generation, "settings-1"),
    );
    assert_eq!(settings["status"], "accepted", "{settings}");
    generation
}

/// Private-bus serving fixture shared by the inline batch tests. Field
/// order drops the connections before the daemon.
struct InlineBus {
    _server: Connection,
    owner: Connection,
    bus: PrivateBus,
}

impl InlineBus {
    fn start() -> Self {
        Self::start_endpoint(PlannerEndpoint::without_intent_store())
    }

    fn start_with_world() -> (Self, WorldService) {
        let endpoint = PlannerEndpoint::without_intent_store();
        let world = endpoint.world.clone();
        (Self::start_endpoint(endpoint), world)
    }

    fn start_endpoint(endpoint: PlannerEndpoint) -> Self {
        let bus = PrivateBus::start();
        let server = bus.session();
        serve_intent_endpoint(&server, endpoint);
        let owner = bus.session();
        owner
            .request_name(kwin_service())
            .expect("claim KWin name on private bus");
        Self {
            _server: server,
            owner,
            bus,
        }
    }

    fn discover(&self, adapter: &str) -> (zbus::blocking::Proxy<'_>, String) {
        let proxy = intent_proxy(&self.owner);
        let generation = discover_inline(&proxy, adapter);
        (proxy, generation)
    }

    fn monitor(&self) -> crate::test_private_bus::BusMonitor {
        crate::test_private_bus::BusMonitor::start(&self.bus)
    }
}

/// Seed a ready two-window world with both fixture windows incorporated.
fn seed_two_windows(
    proxy: &zbus::blocking::Proxy<'_>,
    adapter: &str,
    generation: &str,
    source: &str,
) -> serde_json::Value {
    let seed = window_capture(adapter, generation, source, 1, "win-a", None);
    let reply = call_world(proxy, &seed);
    assert_eq!(reply["ready"], true, "{reply}");
    assert_eq!(reply["rev"], "1", "{reply}");
    assert_eq!(
        reply["windows"].as_array().map(Vec::len),
        Some(2),
        "the fixture windows must incorporate, not hold as conflicting facts: {reply}"
    );
    reply
}

fn inline_rows(reply: &serde_json::Value) -> &[serde_json::Value] {
    reply
        .get("inlineResults")
        .and_then(serde_json::Value::as_array)
        .map(Vec::as_slice)
        .expect("capture reply carries inlineResults")
}

fn assert_closed_inline_row(row: &serde_json::Value, expected: &[&str]) {
    let object = row
        .as_object()
        .unwrap_or_else(|| panic!("inline result row must be an object: {row}"));
    let mut actual: Vec<&str> = object.keys().map(String::as_str).collect();
    actual.sort_unstable();
    let mut expected = expected.to_vec();
    expected.sort_unstable();
    assert_eq!(
        actual, expected,
        "inline result row must carry only its closed fields: {row}"
    );
}

fn window_is_maximized(reply: &serde_json::Value, window: &str) -> bool {
    reply
        .get("windows")
        .and_then(serde_json::Value::as_array)
        .and_then(|windows| {
            windows
                .iter()
                .find(|row| row.get("win").and_then(serde_json::Value::as_str) == Some(window))
        })
        .and_then(|row| row.get("state").and_then(serde_json::Value::as_array))
        .is_some_and(|states| {
            states.iter().any(|state| {
                state.get("property").and_then(serde_json::Value::as_str) == Some("maximized")
                    && state.get("value").and_then(serde_json::Value::as_bool) == Some(true)
            })
        })
}

fn focus_target(reply: &serde_json::Value) -> Option<&str> {
    reply.get("focusRequest")?.get("target")?.as_str()
}

fn queue_focus(
    proxy: &zbus::blocking::Proxy<'_>,
    generation: &str,
    client: &str,
    client_cmd: &str,
    window: &str,
) -> serde_json::Value {
    let request = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"{client}\",\
              \"clientCmd\":\"{client_cmd}\",\
              \"command\":{{\"op\":\"focus\",\"win\":\"{window}\"}}}}"
    );
    call_json(proxy, crate::world_service::QUEUE_METHOD, &request)
}

fn take_reply(
    proxy: &zbus::blocking::Proxy<'_>,
    generation: &str,
    client: &str,
    client_cmd: &str,
) -> serde_json::Value {
    let request = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"{client}\",\
              \"clientCmd\":\"{client_cmd}\"}}"
    );
    call_json(proxy, crate::world_service::TAKE_METHOD, &request)
}

fn read_presentation_reply(proxy: &zbus::blocking::Proxy<'_>, request: &str) -> serde_json::Value {
    call_json(proxy, crate::world_service::READ_METHOD, request)
}

fn inline_focus_commands(window: &str, count: usize) -> String {
    let command = format!("{{\"op\":\"focus\",\"win\":\"{window}\"}}");
    format!("[{}]", vec![command; count].join(","))
}

fn inline_toggle_maximize_commands(window: &str, count: usize) -> String {
    let command = format!("{{\"op\":\"toggle-maximize\",\"win\":\"{window}\"}}");
    format!("[{}]", vec![command; count].join(","))
}

fn discovered_service(adapter: &str) -> (WorldService, String) {
    let service = WorldService::new();
    let discovery = parse_json(
        &service
            .discover(&handshake_with_window_capabilities(
                adapter,
                "inline-bound-handshake",
            ))
            .expect("handshake routes"),
    );
    assert_eq!(discovery["ready"], false, "{discovery}");
    let generation = discovery["gen"].as_str().expect("generation").to_owned();
    let settings = parse_json(
        &service
            .discover(&settings_request(
                adapter,
                &generation,
                "inline-bound-settings",
            ))
            .expect("settings routes"),
    );
    assert_eq!(settings["status"], "accepted", "{settings}");
    (service, generation)
}

/// Measure the serialized capture reply with and without the nonempty
/// inline lane under identical seed and parked-work bindings. The bound
/// test picks a limit between the two, so a nonempty batch alone pushes
/// the reply over the seam.
fn inline_bound_probe(inline_commands: Option<&str>) -> (usize, serde_json::Value) {
    let adapter = "inline-bound-probe";
    let (service, generation) = discovered_service(adapter);
    let seed = two_window_capture_envelope(adapter, &generation, "src-bound-seed", 1, "win-a");
    let seed_reply = parse_json(
        &service
            .evaluate_capture(&seed)
            .expect("bound probe seed routes"),
    );
    assert_eq!(seed_reply["ready"], true, "{seed_reply}");
    let queue = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"bound-client\",\
              \"clientCmd\":\"1\",\
              \"command\":{{\"op\":\"focus\",\"win\":\"win-b\"}}}}"
    );
    let queued = parse_json(
        &service
            .queue_command(":1.42", &queue)
            .expect("bound probe queue routes"),
    );
    assert_eq!(queued["outcome"], "queued", "{queued}");
    let capture = window_capture(
        adapter,
        &generation,
        "src-bound-capture",
        2,
        "win-a",
        inline_commands,
    );
    let reply = service
        .evaluate_capture(&capture)
        .expect("bound probe capture routes");
    let parsed = parse_json(&reply);
    assert_eq!(parsed["ready"], true, "{parsed}");
    assert_eq!(parsed["rev"], "2", "{parsed}");
    (reply.len(), parsed)
}

fn strip_capture_bindings(reply: &str, generation: &str) -> String {
    let parsed: serde_json::Value = serde_json::from_str(reply).expect("capture reply is JSON");
    let clock = parsed["clock"]
        .as_str()
        .expect("capture reply carries a clock binding");
    reply
        .replace(
            &format!("\"gen\":\"{generation}\""),
            "\"gen\":\"<generation>\"",
        )
        .replace(&format!("\"clock\":\"{clock}\""), "\"clock\":\"<clock>\"")
}

#[test]
fn private_bus_inline_batch_is_one_rtt_orders_fifo_before_input_and_isolates_failure() {
    let harness = InlineBus::start();
    let (owner_proxy, generation) = harness.discover("inline-order");
    let _seed = seed_two_windows(&owner_proxy, "inline-order", &generation, "src-order-seed");

    // Parked FIFO focus win-b makes the order discriminating: running the
    // inline batch first would leave currentFocus on win-b.
    let queued = queue_focus(&owner_proxy, &generation, "inline-order", "1", "win-b");
    assert_eq!(queued["outcome"], "queued", "{queued}");

    let monitor = harness.monitor();
    let _ = monitor.segment_calls(&harness.owner, 1);

    // The first inline entry fails semantically; later siblings must still
    // execute in input order over the parked FIFO.
    let inline = format!("[{INLINE_FOCUS_MISSING},{INLINE_FOCUS_A},{INLINE_TOGGLE_MAX_CURRENT}]");
    let capture = window_capture(
        "inline-order",
        &generation,
        "src-order-batch",
        2,
        "win-a",
        Some(&inline),
    );
    let reply = call_world(&owner_proxy, &capture);
    assert_eq!(reply["ready"], true, "{reply}");
    assert_eq!(reply["gen"], generation.as_str(), "{reply}");
    assert_eq!(
        reply["rev"], "2",
        "the whole batch rides one prepared capture: {reply}"
    );
    assert!(
        reply.get("result").is_none(),
        "capture replies carry no top-level result: {reply}"
    );
    let rows = inline_rows(&reply);
    assert_eq!(rows.len(), 3, "{reply}");
    assert_eq!(rows[0]["outcome"], "failed", "{reply}");
    assert_closed_inline_row(&rows[0], &["outcome", "kind", "message"]);
    assert_eq!(rows[0]["kind"], "focus-unknown", "{reply}");
    assert!(
        rows[0]["message"]
            .as_str()
            .is_some_and(|message| !message.is_empty()),
        "a semantic refusal carries its message: {reply}"
    );
    assert_eq!(rows[1]["outcome"], "ready", "{reply}");
    assert_closed_inline_row(&rows[1], &["outcome", "result"]);
    assert!(
        rows[1]["result"].is_null(),
        "focus has no correlated result: {reply}"
    );
    assert_eq!(rows[2]["outcome"], "ready", "{reply}");
    assert_closed_inline_row(&rows[2], &["outcome", "result"]);
    assert!(
        rows[2]["result"].is_object(),
        "the sibling after the refusal still executes: {reply}"
    );
    assert_eq!(
        focus_target(&reply),
        Some("win-a"),
        "inline input order must leave win-a focused: {reply}"
    );
    assert!(
        window_is_maximized(&reply, "win-a"),
        "FIFO focus win-b, then inline focus win-a and toggle currentFocus must maximize win-a: {reply}"
    );
    assert!(!window_is_maximized(&reply, "win-b"), "{reply}");

    let calls = monitor.segment_calls(&harness.owner, 2);
    assert_eq!(
        calls
            .iter()
            .filter(|call| call.as_str() == "DescribeWorld")
            .count(),
        1,
        "the batch must cross one planner round trip: {calls:?}"
    );
    assert!(
        !calls
            .iter()
            .any(|call| matches!(call.as_str(), "QueueWorldCommand" | "TakeCommandResult")),
        "the batch must not use the queue/take lanes: {calls:?}"
    );

    let taken = take_reply(&owner_proxy, &generation, "inline-order", "1");
    assert_eq!(
        taken["outcome"], "ready",
        "the parked FIFO entry settles exactly once: {taken}"
    );

    // The semantic refusal never rotates the serving generation.
    let follow = window_capture(
        "inline-order",
        &generation,
        "src-order-follow",
        3,
        "win-a",
        None,
    );
    let follow_reply = call_world(&owner_proxy, &follow);
    assert_eq!(follow_reply["ready"], true, "{follow_reply}");
    assert_eq!(follow_reply["rev"], "3", "{follow_reply}");
}

#[test]
fn private_bus_inline_bootstrap_returns_not_run_and_never_parks() {
    use crate::world_service::{DISCOVERY_METHOD, TAKE_METHOD};

    let harness = InlineBus::start();
    let owner_proxy = intent_proxy(&harness.owner);

    // Handshake only: no settings, so capturing is still pre-ready.
    let discovery = call_json(
        &owner_proxy,
        DISCOVERY_METHOD,
        &handshake_with_window_capabilities("inline-bootstrap", "d-inline-bootstrap"),
    );
    assert_eq!(discovery["ready"], false, "{discovery}");
    let generation = discovery["gen"].as_str().expect("generation").to_owned();

    let inline = format!(
        "[{},{}]",
        r#"{"op":"toggle-maximize","win":"win-b"}"#, INLINE_FOCUS_B
    );
    let bootstrap = window_capture(
        "inline-bootstrap",
        &generation,
        "src-bootstrap",
        1,
        "win-a",
        Some(&inline),
    );
    let reply = call_world(&owner_proxy, &bootstrap);
    assert_eq!(
        reply["ready"], false,
        "bootstrap incorporates but stays pre-ready: {reply}"
    );
    let rows = inline_rows(&reply);
    assert_eq!(rows.len(), 2, "{reply}");
    for row in rows {
        assert_eq!(row["outcome"], "not-run", "{reply}");
        assert_closed_inline_row(row, &["outcome"]);
    }
    assert!(
        reply.get("result").is_none(),
        "bootstrap replies carry no top-level result: {reply}"
    );

    let settings = call_json(
        &owner_proxy,
        DISCOVERY_METHOD,
        &settings_request("inline-bootstrap", &generation, "settings-1"),
    );
    assert_eq!(settings["status"], "accepted", "{settings}");

    // The not-run entries were never parked: a fresh commandless capture
    // publishes the bootstrap state without executing them.
    let follow = window_capture(
        "inline-bootstrap",
        &generation,
        "src-bootstrap-ready",
        2,
        "win-a",
        None,
    );
    let follow_reply = call_world(&owner_proxy, &follow);
    assert_eq!(follow_reply["ready"], true, "{follow_reply}");
    assert!(
        !window_is_maximized(&follow_reply, "win-b"),
        "bootstrap inline commands must never execute: {follow_reply}"
    );
    assert_ne!(
        focus_target(&follow_reply),
        Some("win-b"),
        "bootstrap inline focus must never execute: {follow_reply}"
    );
    let take = call_json(
        &owner_proxy,
        TAKE_METHOD,
        &format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"inline-bootstrap\",\
                  \"clientCmd\":\"1\"}}"
        ),
    );
    assert_eq!(
        take["outcome"], "rejected",
        "bootstrap inline entries never create queue results: {take}"
    );
    assert_eq!(take["kind"], "unknown-command", "{take}");
}

#[test]
fn private_bus_inline_cap_and_invalid_refusals_keep_floor_queue_and_generation() {
    let harness = InlineBus::start();
    let (owner_proxy, generation) = harness.discover("inline-refuse");
    let _seed = seed_two_windows(
        &owner_proxy,
        "inline-refuse",
        &generation,
        "src-refuse-seed",
    );

    // Exactly 128 total entries (1 parked + 127 inline) is admitted.
    let queued = queue_focus(&owner_proxy, &generation, "refuse-client", "1", "win-b");
    assert_eq!(queued["outcome"], "queued", "{queued}");
    let boundary = window_capture(
        "inline-refuse",
        &generation,
        "src-refuse-boundary",
        2,
        "win-a",
        Some(&inline_focus_commands("win-a", 127)),
    );
    let boundary_reply = call_world(&owner_proxy, &boundary);
    assert_eq!(boundary_reply["ready"], true, "{boundary_reply}");
    assert_eq!(boundary_reply["rev"], "2", "{boundary_reply}");
    let boundary_rows = inline_rows(&boundary_reply);
    assert_eq!(boundary_rows.len(), 127, "{boundary_reply}");
    assert!(
        boundary_rows.iter().all(|row| row["outcome"] == "ready"),
        "{boundary_reply}"
    );
    let taken = take_reply(&owner_proxy, &generation, "refuse-client", "1");
    assert_eq!(taken["outcome"], "ready", "{taken}");

    // 129 total entries (1 parked + 128 inline) refuses the whole capture.
    let queued = queue_focus(&owner_proxy, &generation, "refuse-client", "2", "win-b");
    assert_eq!(queued["outcome"], "queued", "{queued}");
    let over = window_capture(
        "inline-refuse",
        &generation,
        "src-refuse-over",
        3,
        "win-a",
        Some(&inline_focus_commands("win-a", 128)),
    );
    let over_reply = call_world(&owner_proxy, &over);
    assert_eq!(over_reply["outcome"], "rejected", "{over_reply}");
    assert_eq!(over_reply["kind"], "queue-full", "{over_reply}");

    // Structural and decoded refusals are in-band too, and none of the
    // three advances the source floor or drains the parked FIFO.
    let structural = empty_capture(
        "inline-refuse",
        &generation,
        "src-refuse-structural",
        3,
        Some("{}"),
    );
    let structural_reply = call_world(&owner_proxy, &structural);
    assert_eq!(
        structural_reply["outcome"], "rejected",
        "{structural_reply}"
    );
    assert_eq!(
        structural_reply["gen"],
        generation.as_str(),
        "a refusal must not rotate the generation: {structural_reply}"
    );
    assert!(
        structural_reply["kind"]
            .as_str()
            .is_some_and(|kind| !kind.is_empty()),
        "an in-band refusal carries its kind: {structural_reply}"
    );
    let decoded = empty_capture(
        "inline-refuse",
        &generation,
        "src-refuse-decoded",
        3,
        Some(r#"[{"op":"not-a-command"}]"#),
    );
    let decoded_reply = call_world(&owner_proxy, &decoded);
    assert_eq!(decoded_reply["outcome"], "rejected", "{decoded_reply}");
    assert_eq!(decoded_reply["kind"], "snapshot-invalid", "{decoded_reply}");

    let pending = take_reply(&owner_proxy, &generation, "refuse-client", "2");
    assert_eq!(
        pending["outcome"], "pending",
        "refusals must leave the parked FIFO intact: {pending}"
    );
    let presentation = read_presentation_reply(&owner_proxy, r#"{"v":4,"req":"refuse-after"}"#);
    assert_eq!(
        presentation["rev"], "2",
        "refusals must not publish: {presentation}"
    );

    // Reusing the refused captures' sourceSeq proves the floor did not
    // advance; the surviving FIFO entry drains on this fresh capture.
    let recover = window_capture(
        "inline-refuse",
        &generation,
        "src-refuse-recover",
        3,
        "win-a",
        None,
    );
    let recovered = call_world(&owner_proxy, &recover);
    assert_eq!(recovered["ready"], true, "{recovered}");
    assert_eq!(recovered["rev"], "3", "{recovered}");
    assert_eq!(
        focus_target(&recovered),
        Some("win-b"),
        "the parked FIFO entry must survive every refusal: {recovered}"
    );
    let taken = take_reply(&owner_proxy, &generation, "refuse-client", "2");
    assert_eq!(taken["outcome"], "ready", "{taken}");
}

#[test]
fn private_bus_inline_exact_replay_and_source_reuse_do_not_reexecute() {
    let harness = InlineBus::start();
    let (owner_proxy, generation) = harness.discover("inline-replay");

    let inline = r#"[{"op":"toggle-maximize","win":"win-a"}]"#;
    let capture = window_capture(
        "inline-replay",
        &generation,
        "src-replay",
        1,
        "win-a",
        Some(inline),
    );
    let first_text = call_world_text(&owner_proxy, &capture);
    let first = parse_json(&first_text);
    assert_eq!(first["ready"], true, "{first}");
    assert_eq!(first["rev"], "1", "{first}");
    assert!(
        window_is_maximized(&first, "win-a"),
        "the first batch must execute its inline toggle: {first}"
    );

    // Byte-identical replay returns the bound bytes and never re-executes
    // the inline toggle.
    let replay_text = call_world_text(&owner_proxy, &capture);
    assert_eq!(
        replay_text, first_text,
        "exact source replay must return the same bound bytes"
    );
    let replay = parse_json(&replay_text);
    assert!(
        window_is_maximized(&replay, "win-a"),
        "replay must not toggle win-a back: {replay}"
    );
    assert_eq!(
        inline_rows(&replay),
        inline_rows(&first),
        "replay carries the remembered inline outcomes: {replay}"
    );

    // Replay never drains the queue, even when work is parked.
    let queued = queue_focus(&owner_proxy, &generation, "replay-client", "1", "win-b");
    assert_eq!(queued["outcome"], "queued", "{queued}");
    let replay_text = call_world_text(&owner_proxy, &capture);
    assert_eq!(replay_text, first_text, "{replay_text}");
    let pending = take_reply(&owner_proxy, &generation, "replay-client", "1");
    assert_eq!(
        pending["outcome"], "pending",
        "replay must not drain parked work: {pending}"
    );
    let fresh = window_capture(
        "inline-replay",
        &generation,
        "src-replay-fresh",
        2,
        "win-a",
        None,
    );
    let fresh_reply = call_world(&owner_proxy, &fresh);
    assert_eq!(fresh_reply["ready"], true, "{fresh_reply}");
    assert_eq!(focus_target(&fresh_reply), Some("win-b"), "{fresh_reply}");
    let taken = take_reply(&owner_proxy, &generation, "replay-client", "1");
    assert_eq!(taken["outcome"], "ready", "{taken}");

    // The same source with different bytes is source-reused: it neither
    // re-executes inline work nor drains the queue.
    let queued = queue_focus(&owner_proxy, &generation, "replay-client", "2", "win-a");
    assert_eq!(queued["outcome"], "queued", "{queued}");
    let changed = window_capture(
        "inline-replay",
        &generation,
        "src-replay",
        3,
        "win-a",
        Some(inline),
    );
    let changed_reply = call_world(&owner_proxy, &changed);
    assert_eq!(changed_reply["outcome"], "rejected", "{changed_reply}");
    assert_eq!(changed_reply["kind"], "source-reused", "{changed_reply}");
    assert_eq!(changed_reply["gen"], generation.as_str(), "{changed_reply}");
    let pending = take_reply(&owner_proxy, &generation, "replay-client", "2");
    assert_eq!(
        pending["outcome"], "pending",
        "a reused source must not drain parked work: {pending}"
    );

    let recover = window_capture(
        "inline-replay",
        &generation,
        "src-replay-recover",
        3,
        "win-a",
        None,
    );
    let recovered = call_world(&owner_proxy, &recover);
    assert_eq!(recovered["ready"], true, "{recovered}");
    assert!(
        window_is_maximized(&recovered, "win-a"),
        "the reused-source refusal must not re-execute the toggle: {recovered}"
    );
    assert_eq!(focus_target(&recovered), Some("win-a"), "{recovered}");
    let taken = take_reply(&owner_proxy, &generation, "replay-client", "2");
    assert_eq!(taken["outcome"], "ready", "{taken}");
}

#[test]
fn private_bus_inline_untrusted_same_uid_cannot_send() {
    let harness = InlineBus::start();
    let (owner_proxy, generation) = harness.discover("inline-untrusted");
    let _seed = seed_two_windows(
        &owner_proxy,
        "inline-untrusted",
        &generation,
        "src-untrusted-seed",
    );
    let outsider = harness.bus.session();
    let outsider_proxy = intent_proxy(&outsider);

    // Same UID, but not the selected compositor owner: the batch is
    // refused before touching broker state.
    let inline = r#"[{"op":"toggle-maximize","win":"win-a"}]"#;
    let denied_capture = window_capture(
        "inline-untrusted",
        &generation,
        "src-untrusted",
        2,
        "win-a",
        Some(inline),
    );
    let denied = call_world(&outsider_proxy, &denied_capture);
    assert_eq!(denied["outcome"], "rejected", "{denied}");
    assert_eq!(denied["kind"], "not-compositor-owner", "{denied}");

    // The refused call did not advance the source floor, rotate, or
    // execute anything: the owner's same-sequence capture is admitted and
    // still sees an unmaximized window.
    let owner_capture = window_capture(
        "inline-untrusted",
        &generation,
        "src-untrusted-owner",
        2,
        "win-a",
        None,
    );
    let accepted = call_world(&owner_proxy, &owner_capture);
    assert_eq!(accepted["ready"], true, "{accepted}");
    assert_eq!(accepted["rev"], "2", "{accepted}");
    assert!(
        !window_is_maximized(&accepted, "win-a"),
        "an untrusted same-UID sender must never execute inline work: {accepted}"
    );
    assert!(
        accepted.get("inlineResults").is_none(),
        "an inline-free capture keeps the existing reply shape: {accepted}"
    );
}

#[test]
fn private_bus_inline_bound_oversize_rolls_back_publication_and_keeps_queue() {
    let inline = inline_toggle_maximize_commands("win-a", 15);
    let (base_len, _) = inline_bound_probe(None);
    let (inline_len, probe_reply) = inline_bound_probe(Some(&inline));
    assert_eq!(
        probe_reply["inlineResults"]
            .as_array()
            .map(|rows| rows.len()),
        Some(15),
        "the bound probe must carry every inline outcome: {probe_reply}"
    );
    let gap = inline_len.saturating_sub(base_len);
    assert!(
        gap > 1024,
        "the nonempty inline results must open a measurable overrun window: \
             base={base_len} inline={inline_len}"
    );
    let limit = base_len + gap / 4;
    assert!(
        limit > base_len && limit < inline_len,
        "limit {limit} must sit between the fitting base {base_len} and the \
             overflowing inline reply {inline_len}"
    );

    let (harness, world) = InlineBus::start_with_world();
    let (owner_proxy, generation) = harness.discover("inline-bound");
    let _seed = seed_two_windows(&owner_proxy, "inline-bound", &generation, "src-bound-seed");
    let queued = queue_focus(&owner_proxy, &generation, "bound-client", "1", "win-b");
    assert_eq!(queued["outcome"], "queued", "{queued}");
    let before = read_presentation_reply(&owner_proxy, r#"{"v":4,"req":"bound-before"}"#);
    assert_eq!(before["rev"], "1", "{before}");

    world.set_max_reply_bytes_for_test(limit);
    let over = window_capture(
        "inline-bound",
        &generation,
        "src-bound-over",
        2,
        "win-a",
        Some(&inline),
    );
    let err = owner_proxy
        .call::<_, _, (String,)>(crate::world_service::WORLD_METHOD, &(over,))
        .expect_err("a nonempty inline reply past the seam must fail closed");
    assert!(
        err.to_string().contains("reply exceeds size bound"),
        "the seam reports a reply-size failure: {err}"
    );

    let after = read_presentation_reply(&owner_proxy, r#"{"v":4,"req":"bound-after"}"#);
    assert_eq!(
        after["rev"], before["rev"],
        "an over-bound inline capture must not publish: {after}"
    );
    assert_eq!(
        after["windows"], before["windows"],
        "an over-bound inline capture must not adopt inline effects: {after}"
    );
    assert!(
        !window_is_maximized(&after, "win-a"),
        "15 toggles would leave win-a maximized if any were adopted: {after}"
    );
    let pending = take_reply(&owner_proxy, &generation, "bound-client", "1");
    assert_eq!(
        pending["outcome"], "pending",
        "the parked FIFO entry must survive the over-bound reply: {pending}"
    );

    world.set_max_reply_bytes_for_test(WORLD_SERVICE_MAX_REPLY);
    let recover = window_capture(
        "inline-bound",
        &generation,
        "src-bound-recover",
        3,
        "win-a",
        None,
    );
    let recovered = call_world(&owner_proxy, &recover);
    assert_eq!(recovered["ready"], true, "{recovered}");
    assert_eq!(recovered["rev"], "2", "{recovered}");
    assert_eq!(
        focus_target(&recovered),
        Some("win-b"),
        "queued work must survive the over-bound rollback: {recovered}"
    );
    let taken = take_reply(&owner_proxy, &generation, "bound-client", "1");
    assert_eq!(taken["outcome"], "ready", "{taken}");
}

#[test]
fn private_bus_inline_absent_and_empty_replies_are_byte_equivalent() {
    let normalized = |inline_commands: Option<&str>| {
        let harness = InlineBus::start();
        let (owner_proxy, generation) = harness.discover("inline-equivalence");
        let capture = empty_capture(
            "inline-equivalence",
            &generation,
            "src-equivalence",
            1,
            inline_commands,
        );
        let reply = call_world_text(&owner_proxy, &capture);
        let parsed = parse_json(&reply);
        assert_eq!(parsed["ready"], true, "{parsed}");
        assert!(
            parsed.get("inlineResults").is_none(),
            "an absent or empty lane must not appear in the reply: {parsed}"
        );
        strip_capture_bindings(&reply, &generation)
    };
    let absent = normalized(None);
    let empty = normalized(Some("[]"));

    // Both captures use the same adapter, source, sourceSeq, watermark,
    // and report facts. The only per-serving bindings are the generation
    // and dispatch clock, which are stripped before the raw comparison:
    // an empty inline array must not change any other reply byte.
    assert_eq!(
        absent, empty,
        "an empty inline array must leave every non-binding reply byte unchanged"
    );
}

#[test]
fn private_bus_b6_strict_ingress_precedence_and_no_state_effects() {
    use crate::world_service::{
        QUEUE_METHOD, READ_METHOD, TAKE_METHOD, WAIT_METHOD, WORLD_METHOD,
        WORLD_SERVICE_MAX_REQUEST,
    };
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

    let generation = discover_full(&owner_proxy, "test-adapter", "d-b6-1");
    let stale_gen = "stale-gen-0";

    let call_rejected_kind = |proxy: &zbus::blocking::Proxy<'_>, method: &str, body: &str| {
        let reply: serde_json::Value =
            serde_json::from_str(&call_intent(proxy, method, body)).expect("json reply");
        assert_eq!(reply["outcome"], "rejected", "{method}: {reply}");
        reply["kind"].as_str().expect("kind").to_owned()
    };

    // Oversize beats auth and malformed/duplicate JSON on all four endpoints.
    let oversize = format!(
        "{{\"v\":3,\"v\":4,\"pad\":\"{}\"}}",
        "x".repeat(WORLD_SERVICE_MAX_REQUEST)
    );
    for (proxy, method) in [
        (&outsider_proxy, QUEUE_METHOD),
        (&outsider_proxy, TAKE_METHOD),
        (&outsider_proxy, READ_METHOD),
        (&outsider_proxy, WAIT_METHOD),
    ] {
        let err = proxy
            .call::<_, _, (String,)>(method, &(oversize.clone(),))
            .expect_err("oversize request must fail closed");
        assert!(
            err.to_string().contains("request exceeds size bound"),
            "{method}: {err}"
        );
    }

    // Observed authorization on WaitWorldWake beats duplicate/malformed JSON.
    let dup_wait = format!(
        "{{\"v\":3,\"v\":4,\"gen\":\"{generation}\",\"adapter\":\"test-adapter\",\
              \"nonce\":\"w-dup\",\"cursor\":\"0\"}}"
    );
    assert_eq!(
        call_rejected_kind(&outsider_proxy, WAIT_METHOD, &dup_wait),
        "not-compositor-owner"
    );

    // Authorized top-level duplicates on all four endpoints -> malformed.
    let dup_queue = format!(
        "{{\"v\":3,\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\
              \"clientCmd\":\"1\",\"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
    );
    assert_eq!(
        call_rejected_kind(&outsider_proxy, QUEUE_METHOD, &dup_queue),
        "malformed"
    );
    let dup_take = format!(
        "{{\"v\":3,\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\"}}"
    );
    assert_eq!(
        call_rejected_kind(&outsider_proxy, TAKE_METHOD, &dup_take),
        "malformed"
    );
    assert_eq!(
        call_rejected_kind(&owner_proxy, WAIT_METHOD, &dup_wait),
        "malformed"
    );
    let dup_read = r#"{"v":3,"v":4,"req":"r-dup"}"#;
    assert_eq!(
        call_rejected_kind(&outsider_proxy, READ_METHOD, dup_read),
        "malformed"
    );

    // Nested and escaped-equivalent duplicate keys on QueueWorldCommand.
    let nested_escaped_queue = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\",\
              \"command\":{{\"op\":\"select-numbered\",\"\\u006fp\":\"focus\",\"out\":null,\"index\":1}}}}"
    );
    assert_eq!(
        call_rejected_kind(&outsider_proxy, QUEUE_METHOD, &nested_escaped_queue),
        "malformed"
    );

    // WaitWorldWake precedence: duplicate > unknown-field > unsupported-version > unknown-value > generation-mismatch.
    assert_eq!(
        call_rejected_kind(
            &owner_proxy,
            WAIT_METHOD,
            &format!(
                "{{\"v\":3,\"v\":4,\"extra\":1,\"gen\":\"{stale_gen}\",\"adapter\":\"\",\
                      \"nonce\":\"\",\"cursor\":\"01\"}}"
            ),
        ),
        "malformed"
    );
    assert_eq!(
        call_rejected_kind(
            &owner_proxy,
            WAIT_METHOD,
            &format!(
                "{{\"v\":3,\"extra\":1,\"gen\":\"{stale_gen}\",\"adapter\":\"\",\
                      \"nonce\":\"\",\"cursor\":\"01\"}}"
            ),
        ),
        "unknown-field"
    );
    assert_eq!(
        call_rejected_kind(
            &owner_proxy,
            WAIT_METHOD,
            &format!(
                "{{\"v\":3,\"gen\":\"{stale_gen}\",\"adapter\":\"\",\
                      \"nonce\":\"\",\"cursor\":\"01\"}}"
            ),
        ),
        "unsupported-version"
    );
    assert_eq!(
        call_rejected_kind(
            &owner_proxy,
            WAIT_METHOD,
            &format!(
                "{{\"v\":4,\"gen\":\"{stale_gen}\",\"adapter\":\"test-adapter\",\
                      \"nonce\":\"w-bad\",\"cursor\":\"01\"}}"
            ),
        ),
        "unknown-value"
    );
    assert_eq!(
        call_rejected_kind(
            &owner_proxy,
            WAIT_METHOD,
            &format!(
                "{{\"v\":4,\"gen\":\"{stale_gen}\",\"adapter\":\"test-adapter\",\
                      \"nonce\":\"w-stale\",\"cursor\":\"0\"}}"
            ),
        ),
        "generation-mismatch"
    );

    // Refusals did not park a waiter or queue work: a clean WaitWorldWake parks and wakes on valid QueueWorldCommand.
    let waiter_conn = owner.clone();
    let waiter_req = format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"adapter\":\"test-adapter\",\
              \"nonce\":\"w-ok\",\"cursor\":\"0\"}}"
    );
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let proxy = intent_proxy(&waiter_conn);
        let reply: (String,) = proxy
            .call(WAIT_METHOD, &(waiter_req,))
            .expect("wait answers");
        let _ = tx.send(reply.0);
    });
    std::thread::sleep(std::time::Duration::from_millis(150));
    assert!(
        rx.try_recv().is_err(),
        "refusals must not cause immediate phantom wake"
    );

    let queued: serde_json::Value = serde_json::from_str(&call_intent(
        &outsider_proxy,
        QUEUE_METHOD,
        &format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\",\
                  \"command\":{{\"op\":\"select-numbered\",\"out\":null,\"index\":1}}}}"
        ),
    ))
    .expect("queue reply");
    assert_eq!(queued["outcome"], "queued");
    assert_eq!(queued["globalCmd"], "1");

    let wake: serde_json::Value = serde_json::from_str(
        &rx.recv_timeout(std::time::Duration::from_secs(10))
            .expect("parked wait wakes on valid queue"),
    )
    .expect("wake json");
    assert_eq!(wake["outcome"], "wake");
    assert_eq!(wake["cursor"], "1");

    // Capture drains the single valid command; Take refusal does not consume; Read refusal does not disturb presentation.
    let envelope = capture_envelope("test-adapter", &generation, "actuator-1", 1);
    let accepted: serde_json::Value =
        serde_json::from_str(&call_intent(&owner_proxy, WORLD_METHOD, &envelope))
            .expect("capture reply");
    assert_eq!(accepted["ready"], true);

    assert_eq!(
        call_rejected_kind(&outsider_proxy, TAKE_METHOD, &dup_take),
        "malformed"
    );
    let take_ok: serde_json::Value = serde_json::from_str(&call_intent(
        &outsider_proxy,
        TAKE_METHOD,
        &format!("{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\"clientCmd\":\"1\"}}"),
    ))
    .expect("take reply");
    assert_eq!(take_ok["outcome"], "ready");

    assert_eq!(
        call_rejected_kind(&outsider_proxy, READ_METHOD, dup_read),
        "malformed"
    );
    let read_ok: serde_json::Value = serde_json::from_str(&call_intent(
        &outsider_proxy,
        READ_METHOD,
        r#"{"v":4,"req":"r-ok"}"#,
    ))
    .expect("read reply");
    assert_eq!(read_ok["outcome"], "presentation");
    assert_eq!(read_ok["rev"], "1");

    drop(outsider_proxy);
    drop(outsider);
    drop(owner_proxy);
    drop(owner);
    server.close().expect("close server connection");
    drop(bus);
}
