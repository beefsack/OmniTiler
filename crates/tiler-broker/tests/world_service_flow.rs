//! Broker-level world flow: sole-broker capture/discovery, generation and
//! capture-lifetime binding, watermark monotonicity, source-nonce replay and
//! reuse, sender-bound command namespaces, terminal success/failure
//! settlement, presentation projection without one-shot lanes or write
//! tokens, foreign-epoch clock gating, and overbound fail-closed behavior.
//! Offline only: no D-Bus, no KWin.
//!
//! Boundary values are realistic: UUID native desktop ids, opaque window
//! and output ids, D-Bus unique-name senders, canonical decimal counters.

use tiler_broker::world_broker::{MAX_REMEMBERED_SOURCES, WorldBroker, parse_wait_request};
use tiler_broker::world_service::{WORLD_SERVICE_MAX_REPLY, WorldService, WorldServiceError};

const UUID_A: &str = "550e8400-e29b-41d4-a716-446655440001";
const UUID_B: &str = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";
const SENDER_A: &str = ":1.42";
const SENDER_B: &str = ":1.77";
const ADAPTER: &str = "kwin-actuator-1";

fn disabled_presentation() -> String {
    "{\"foreground\":\"\",\"minimized\":false,\"maximized\":false,\
     \"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\
     \"frame\":null,\"chordHeld\":false,\"moveWindow\":\"\",\
     \"pagerOrder\":[],\"pagerFrames\":[],\"witness\":null,\
     \"foregroundOut\":null}"
        .to_owned()
}

fn window_json(id: &str, rect: &str, native_ws: Option<&str>) -> String {
    let native_lane = native_ws.map_or(String::new(), |native| {
        format!(",\"nativeWs\":\"{native}\"")
    });
    let frame = rect
        .trim_matches(|c| c == '[' || c == ']')
        .split(',')
        .map(str::trim)
        .collect::<Vec<_>>();
    assert_eq!(frame.len(), 4, "raw test rects are [x,y,w,h]");
    format!(
        "{{\"win\":\"{id}\",\"out\":\"DP-1\",\
          \"rect\":[{x},{y},{w},{h}],\
          \"fullscreen\":false,\"maximized\":false,\"sticky\":false,\
          \"minimized\":false,\
          \"hints\":{{\"minW\":null,\"minH\":null,\"maxW\":null,\"maxH\":null}}{native_lane},\
          \"hostHidden\":false,\"privileged\":false,\"managed\":true,\
          \"acceptsInput\":true,\"activationInhibited\":false,\
          \"toolWindow\":false,\"owned\":false,\"transient\":false,\
          \"modal\":false,\"resizable\":true,\"above\":false,\"below\":false,\
          \"owner\":null,\"parent\":null,\"role\":null,\"appId\":null,\
          \"executable\":null,\"processId\":\"pid-foreign-1\",\"class\":\"Synthetic\",\
          \"title\":null,\"type\":\"normal\",\"activationPolicy\":\"regular\",\
          \"layer\":0,\"shellSurface\":false,\"fullscreenOwner\":null,\"fullscreenExitable\":null,\
          \"suppressionAvailable\":null,\
          \"visibility\":{{\"visible\":true,\"suppressionOwned\":null}},\
          \"detachedSurface\":null,\"homeSeed\":null}}",
        x = frame[0],
        y = frame[1],
        w = frame[2],
        h = frame[3],
    )
}

/// Minimal v4 inner report: one complete screen, caller-chosen windows.
/// Native desktop evidence rides the `native` section plus per-window
/// `nativeWs`; the host-owned capability lives in the handshake (always
/// declared by these helpers), never in this report. Birth-clear is a
/// handshake capability, never an inner key. Broker-owned sequencing keys
/// are never carried. Strict v4 ingress:
/// no `mode`, `views`, `hostOwned`, `predicate`, `refill`, `bornMaximized`
/// or float-intent lanes; the broker stamps the sequencing namespace.
fn inner_report(windows: &[String], complete: bool, host_owned: bool, native: &str) -> String {
    inner_report_with_attempts(windows, complete, host_owned, native, "", false)
}

/// Producer inner report with the birth-clear capability opted in. In v4
/// `birthClear` is a handshake capability, never an inner key, so this
/// helper is signature-compatible only; the flag is ignored here.
fn inner_report_birth(
    windows: &[String],
    complete: bool,
    host_owned: bool,
    native: &str,
) -> String {
    inner_report_with_attempts(windows, complete, host_owned, native, "", true)
}

fn inner_report_with_attempts(
    windows: &[String],
    complete: bool,
    host_owned: bool,
    native: &str,
    attempts: &str,
    birth_clear: bool,
) -> String {
    let _ = host_owned;
    let _ = birth_clear;
    let property_attempts = attempts.to_owned();
    let native_json = if native.is_empty() {
        String::new()
    } else {
        native.to_owned()
    };
    format!(
        "{{\
          \"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
          \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
          \"identity\":{{\"manufacturer\":null,\"model\":null,\
          \"serial\":null,\"connector\":null}}}}],\
          \"windows\":[{}],\"closed\":[],\"native\":[{native_json}],\
          \"focused\":\"\",\"foregroundKnown\":false,\
          \"complete\":{complete},\"gesture\":false,\
          \"cursor\":null,\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\"actionCached\":null,\
          \"actionOutputs\":[\"DP-1\"],\
          \"presentation\":{},\
          \"intentRecords\":[],\"propertyAttempts\":[{property_attempts}],\"focusFeedback\":[],\"focusChanges\":null,\
          \"rendererInput\":null}}",
        windows.join(","),
        disabled_presentation()
    )
}

fn capture(adapter: &str, generation: &str, seq: u64, watermark: u64, inner: &str) -> String {
    capture_source(adapter, generation, &js_source(seq), seq, watermark, inner)
}

/// Raw capture envelope with explicit correlation and sequence, for
/// adversarial shapes (reused sources, rewound sequences) the producer
/// never mints.
fn capture_source(
    adapter: &str,
    generation: &str,
    source: &str,
    seq: u64,
    watermark: u64,
    inner: &str,
) -> String {
    format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
          \"source\":\"{source}\",\"sourceSeq\":\"{seq}\",\
          \"nativeInvalid\":\"{watermark}\",\"report\":{inner}}}"
    )
}

/// JS producer correlation for capture `seq`: `src-<counter36>-<rand36>`
/// from `kwin/src/world-entry.ts` `mintSource` (the counter half in base 36,
/// the random half opaque transport randomness, fixed to `t` here for
/// determinism). The decimal `seq` rides alongside as `sourceSeq`.
fn js_source(seq: u64) -> String {
    format!("src-{}-t", to_base36(seq))
}

fn to_base36(mut value: u64) -> String {
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if value == 0 {
        return "0".to_owned();
    }
    let mut out = Vec::new();
    while value > 0 {
        out.push(DIGITS[(value % 36) as usize]);
        value /= 36;
    }
    out.reverse();
    String::from_utf8(out).expect("base36 is ascii")
}

fn parse(reply: &str) -> serde_json::Value {
    serde_json::from_str(reply).expect("reply is JSON")
}

/// v4 connection handshake for the discovery route (dispatched by type
/// through the connection router). Producer lifetime is the opaque
/// actuator incarnation; every handshake resets onto a fresh generation.
/// The fixture identity is generic on purpose: no machine-local app
/// executable paths. Host capabilities declare the facts these tests
/// carry: host-owned native desktops plus native fullscreen/maximized/
/// sticky facts (otherwise those facts grade to conflicting holds or
/// refuse as native-without-capability).
fn handshake_req(adapter: &str, req: &str) -> String {
    format!(
        "{{\"type\":\"handshake\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"{req}\",\
          \"applicationIdentity\":{{\"appId\":null,\"executable\":\"fixture-actuator\",\
          \"processId\":\"pid-own-1\"}},\
          \"capabilities\":{{\"hostOwned\":true,\"equalCount\":false,\"sharedNativeRoster\":false,\"birthClear\":false,\
          \"nativeSelectorScope\":\"per-output\",\"windowSuppression\":false,\
          \"maximize\":true,\"fullscreen\":true,\"nativeSticky\":true,\"above\":false,\
          \"warp\":false,\"tiledFloatTransfer\":false,\"unavailableFacts\":[],\"detachedFullscreenView\":false,\"nonOverlayPager\":false,\"nativeDynamicRoster\":false,\"stateNeutralSuppression\":false,\"levelTriggeredVisibility\":false,\"clearFocus\":false,\"attachedModalDialogs\":false}}}}"
    )
}

/// v4 settings for the discovery route. Reports wait for initial settings:
/// the handshake binds the lifetime and settings unlock report readiness.
/// Settings never reset the lifetime. Values use the short wire names;
/// the baseline carries the ordinary tiling seed.
fn settings_req(adapter: &str, generation: &str, req: &str) -> String {
    format!(
        "{{\"type\":\"settings\",\"v\":4,\"adapter\":\"{adapter}\",\
          \"gen\":\"{generation}\",\"req\":\"{req}\",\"rev\":\"1\",\
          \"values\":{{\"mode\":\"per-output-local\",\"gap\":8,\"outer\":8,\
          \"bornMaximized\":\"tile-on-launch\"}}}}"
    )
}

fn handshake_discover(service: &WorldService, adapter: &str, req: &str) -> String {
    service
        .discover(&handshake_req(adapter, req))
        .expect("handshake routes")
}

fn discover_settings(service: &WorldService, adapter: &str, generation: &str, req: &str) -> String {
    service
        .discover(&settings_req(adapter, generation, req))
        .expect("settings routes")
}

fn handshake_discover_broker(broker: &mut WorldBroker, adapter: &str, req: &str) -> String {
    broker
        .discover_connection(&handshake_req(adapter, req))
        .expect("handshake routes")
}

/// Queue-lane request bound to the serving generation: strict v4
/// {v:4,gen,client,clientCmd,command}.
fn queue_req(generation: &str, client: &str, client_cmd: &str, command: &str) -> String {
    format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"{client}\",\
          \"clientCmd\":\"{client_cmd}\",\"command\":{command}}}"
    )
}

/// Take-lane request bound to the serving generation: strict v4
/// {v:4,gen,client,clientCmd}.
fn take_req(generation: &str, client: &str, client_cmd: &str) -> String {
    format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"{client}\",\
          \"clientCmd\":\"{client_cmd}\"}}"
    )
}

/// Fresh service with a discovered actuator binding. Returns the service
/// plus its serving generation (read from the handshake: the first
/// discovery binds the lifetime and mints its generation, then settings
/// unlock report readiness).
fn discovered_service() -> (WorldService, String) {
    let service = WorldService::new();
    let discovery = parse(&handshake_discover(&service, ADAPTER, "req-0"));
    assert_eq!(discovery["ready"], false);
    let generation = discovery["gen"].as_str().expect("gen").to_owned();
    assert!(!generation.is_empty());
    let settings = parse(&discover_settings(
        &service,
        ADAPTER,
        &generation,
        "settings-0",
    ));
    assert_eq!(settings["status"], "accepted");
    (service, generation)
}

fn is_canonical_u64(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 20
        && (text == "0" || (text.as_bytes()[0] != b'0' && text.bytes().all(|b| b.is_ascii_digit())))
        && (text.len() < 20 || text <= "18446744073709551615")
}

#[test]
fn discovery_binds_generation_and_broker_incarnation() {
    let (service, generation) = discovered_service();
    let rediscovery = parse(&handshake_discover(&service, ADAPTER, "req-1"));
    // The reply echoes the producer lifetime verbatim, never a broker
    // incarnation.
    assert_eq!(rediscovery["adapter"], ADAPTER);
    let rotated = rediscovery["gen"].as_str().expect("gen").to_owned();
    assert_ne!(
        rotated, generation,
        "same-lifetime rebind rotates generation"
    );
    let settings = parse(&discover_settings(
        &service,
        ADAPTER,
        &rotated,
        "settings-1",
    ));
    assert_eq!(settings["status"], "accepted");
    // No accepted capture yet on the rotated generation: the presentation
    // route stays not-ready.
    let reply = service
        .read_presentation("{\"v\":4,\"req\":\"read-0\"}")
        .expect("in-band");
    let parsed = parse(&reply);
    assert_eq!(parsed["outcome"], "rejected");
    assert_eq!(parsed["kind"], "not-ready");
    assert_eq!(parsed["gen"].as_str(), Some(rotated.as_str()));
    // v1 and v3 envelopes refuse on the strict v4 boundary.
    let v1 = "{\"v\":1,\"adapter\":\"a\",\"gen\":\"g\",\"source\":\"src-1\",\
        \"sourceSeq\":\"1\",\"nativeInvalid\":\"1\",\"report\":{\"v\":4}}";
    let reply = service.evaluate_capture(v1).expect("in-band");
    let parsed = parse(&reply);
    assert_eq!(parsed["outcome"], "rejected");
    assert_eq!(parsed["kind"], "unsupported-version");
    let v3 = "{\"v\":3,\"adapter\":\"a\",\"gen\":\"g\",\"source\":\"src-1\",\
        \"sourceSeq\":\"1\",\"nativeInvalid\":\"1\",\"report\":{\"v\":4}}";
    let reply = service.evaluate_capture(v3).expect("in-band");
    let parsed = parse(&reply);
    assert_eq!(parsed["outcome"], "rejected");
    assert_eq!(parsed["kind"], "unsupported-version");
    // Captures from undiscovered adapters refuse without applying.
    let inner = inner_report(&[], true, false, "");
    let reply = service
        .evaluate_capture(&capture_source(
            "never-discovered",
            &rotated,
            &js_source(1),
            1,
            1,
            &inner,
        ))
        .expect("in-band");
    let parsed = parse(&reply);
    assert_eq!(parsed["outcome"], "rejected");
    assert_eq!(parsed["kind"], "unknown-adapter");
    // The bound adapter is the producer lifetime, stable across captures.
    let reply = service
        .evaluate_capture(&capture(ADAPTER, &rotated, 1, 1, &inner))
        .expect("accepted");
    let parsed = parse(&reply);
    assert_eq!(parsed["adapter"].as_str(), Some(ADAPTER));
}

#[test]
fn stale_generation_refuses_without_applying() {
    let (first, gen_first) = discovered_service();
    let (second, gen_second) = discovered_service();
    assert_ne!(gen_first, gen_second);
    let inner = inner_report(&[], true, false, "");
    // A capture bound to another generation refuses on this broker.
    let foreign = capture(ADAPTER, &gen_first, 1, 1, &inner);
    let reply = second.evaluate_capture(&foreign).expect("in-band");
    let parsed = parse(&reply);
    assert_eq!(parsed["outcome"], "rejected");
    assert_eq!(parsed["kind"], "generation-mismatch");
    assert_eq!(parsed["gen"].as_str(), Some(gen_second.as_str()));
    // The refusing broker is untouched: a valid capture starts at rev 1.
    let reply = second
        .evaluate_capture(&capture(ADAPTER, &gen_second, 1, 1, &inner))
        .expect("accepted");
    assert_eq!(parse(&reply)["rev"], "1");
    // Malformed generation tokens refuse as values, never as matches.
    let bad_gen = capture(ADAPTER, "GEN STALE!", 1, 1, &inner);
    let reply = first.evaluate_capture(&bad_gen).expect("in-band");
    assert_eq!(parse(&reply)["kind"], "unknown-value");
}

#[test]
fn capture_accepts_and_binds_source_watermark_clock() {
    let (service, generation) = discovered_service();
    let inner = inner_report(&[], true, false, "");
    let reply = service
        .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
        .expect("accepted");
    let parsed = parse(&reply);
    assert_eq!(parsed["ready"], true);
    assert_eq!(parsed["rev"], "1");
    assert_eq!(parsed["obs"], "1");
    assert_eq!(parsed["req"], js_source(1));
    assert_eq!(parsed["source"], js_source(1));
    assert_eq!(parsed["nativeInvalid"], "1");
    assert!(is_canonical_u64(
        parsed["clock"].as_str().expect("dispatch clock")
    ));
    assert_eq!(parsed["gen"].as_str(), Some(generation.as_str()));
}

#[test]
fn shared_roster_append_feedback_settles_and_replays_the_bound_publication() {
    use serde_json::json;
    use tiler_core::world_roster::RosterSlot;
    use tiler_protocol::world_protocol::decode_reply_v4;

    let service = WorldService::new();
    let handshake = handshake_req(ADAPTER, "shared-roster")
        .replace("\"equalCount\":false", "\"equalCount\":true")
        .replace(
            "\"sharedNativeRoster\":false",
            "\"sharedNativeRoster\":true",
        );
    let discovery = parse(&service.discover(&handshake).expect("handshake"));
    let generation = discovery["gen"].as_str().expect("generation");
    service
        .discover(&settings_req(ADAPTER, generation, "settings-roster"))
        .expect("settings");
    let windows = [window_json("win-roster", "[0,0,400,300]", Some(UUID_A))];
    let native = |order: &[&str]| {
        json!({
            "out": "DP-1", "order": order, "current": UUID_A,
            "currentKnown": true, "detachedCurrent": null,
            "occupancy": order.iter().map(|native| {
                json!({"native": native, "count": u8::from(*native == UUID_A)})
            }).collect::<Vec<_>>()
        })
        .to_string()
    };
    let first = inner_report(&windows, true, true, &native(&[UUID_A]));
    let first = capture(ADAPTER, generation, 1, 1, &first);
    let publication = service
        .evaluate_capture(&first)
        .expect("append publication");
    let bound = parse(&publication);
    let mut unbound = bound.clone();
    for key in [
        "source",
        "nativeInvalid",
        "clock",
        "gestureAssoc",
        "gestureSettledAssoc",
    ] {
        unbound.as_object_mut().unwrap().remove(key);
    }
    let decoded = decode_reply_v4(&unbound.to_string()).expect("strict v4 reply");
    let plan = decoded.roster_plan.expect("shared-roster append");
    let [RosterSlot::Existing(existing), RosterSlot::Append(step)] = plan.slots.as_slice() else {
        panic!("expected the native floor append: {plan:?}");
    };
    assert_eq!(existing, UUID_A);
    assert!(decoded.reply.native_creations.is_empty());
    assert_eq!(service.evaluate_capture(&first).unwrap(), publication);
    assert!(
        preview_read(&service, "roster-preview")
            .get("rosterPlan")
            .is_none()
    );

    // The new native order alone cannot prove the append, even though the
    // settled order will be identical to this raw observation.
    let second = inner_report(&windows, true, true, &native(&[UUID_A, UUID_B]));
    let second_bytes = service
        .evaluate_capture(&capture(ADAPTER, generation, 2, 2, &second))
        .expect("unproved observation");
    assert_eq!(parse(&second_bytes)["rosterPlan"], bound["rosterPlan"]);
    let mut third = parse(&second);
    third["rosterFeedback"] = json!({
        "op": plan.operation_id, "gen": plan.generation, "rev": plan.revision.to_string(),
        "steps": [{
            "step": step, "status": "appended",
            "before": {"kind": "order", "order": [UUID_A]},
            "after": {"kind": "order", "order": [UUID_A, UUID_B]}
        }]
    });
    let third = capture(ADAPTER, generation, 3, 3, &third.to_string());
    let settled = service.evaluate_capture(&third).expect("proved append");
    let settled_value = parse(&settled);
    assert_eq!(settled_value["ready"], true);
    assert!(settled_value.get("rosterPlan").is_none(), "{settled_value}");
    assert_eq!(service.evaluate_capture(&third).unwrap(), settled);
    assert_eq!(service.evaluate_capture(&first).unwrap(), publication);
}

fn assert_shared_roster_member_view_mismatch_cannot_settle(case: &str) {
    use serde_json::json;

    let service = WorldService::new();
    let handshake = handshake_req(ADAPTER, "shared-roster-mismatch")
        .replace("\"equalCount\":false", "\"equalCount\":true")
        .replace(
            "\"sharedNativeRoster\":false",
            "\"sharedNativeRoster\":true",
        );
    let discovery = parse(&service.discover(&handshake).expect("handshake"));
    let generation = discovery["gen"].as_str().expect("generation").to_owned();
    service
        .discover(&settings_req(ADAPTER, &generation, "settings-roster"))
        .expect("settings");
    let native = |order: &[&str], current: &str, occ: &[(&str, u32)]| {
        json!({
            "out": "DP-1",
            "order": order,
            "current": current,
            "currentKnown": true,
            "detachedCurrent": null,
            "occupancy": occ.iter().map(|(n, c)| json!({"native": n, "count": c})).collect::<Vec<_>>()
        })
        .to_string()
    };
    let base_windows = [
        window_json("win-a", "[0,0,400,300]", Some(UUID_A)),
        window_json("win-b", "[400,0,400,300]", Some(UUID_A)),
    ];
    let boot = inner_report(
        &base_windows,
        true,
        true,
        &native(&[UUID_A, UUID_B], UUID_A, &[(UUID_A, 2), (UUID_B, 0)]),
    )
    .replace(
        "\"focused\":\"\",\"foregroundKnown\":false",
        "\"focused\":\"win-a\",\"foregroundKnown\":true",
    );
    let boot_reply = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &boot))
            .expect("boot"),
    );
    assert!(boot_reply.get("rosterPlan").is_none(), "{boot_reply}");
    let req = queue_req(
        &generation,
        "roster-test",
        "1",
        "{\"op\":\"send-numbered\",\"win\":\"win-a\",\"source\":{\"explicit\":\"DP-1\"},\"index\":2,\"follow\":true}",
    );
    service
        .queue_command(SENDER_A, &req)
        .expect("queue send-numbered");
    let planned = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &boot))
            .expect("plan"),
    );
    let plan = &planned["rosterPlan"];
    let append_step = plan["slots"][2]["step"]
        .as_str()
        .unwrap_or_else(|| panic!("append step in {planned}"));
    let member_step = plan["members"][0]["step"].as_str().expect("member step");
    let view_step = plan["views"][0]["step"].as_str().expect("view step");
    let arrived_windows = [
        window_json("win-a", "[0,0,400,300]", Some(UUID_B)),
        window_json("win-b", "[400,0,400,300]", Some(UUID_A)),
    ];
    let mut bad = parse(&inner_report(
        &arrived_windows,
        true,
        true,
        &native(
            &[UUID_A, UUID_B, UUID_C],
            UUID_B,
            &[(UUID_A, 1), (UUID_B, 1), (UUID_C, 0)],
        ),
    ));
    let (member_before, member_after, view_before, view_after) = if case == "wrong-kind" {
        (
            json!({"kind": "current", "native": UUID_A}),
            json!({"kind": "current", "native": UUID_B}),
            json!({"kind": "home", "out": "DP-1", "native": UUID_A}),
            json!({"kind": "home", "out": "DP-1", "native": UUID_B}),
        )
    } else {
        (
            json!({"kind": "home", "out": "DP-1", "native": UUID_A}),
            json!({"kind": "home", "out": "DP-1", "native": UUID_C}),
            json!({"kind": "current", "native": UUID_A}),
            json!({"kind": "current", "native": UUID_C}),
        )
    };
    bad["rosterFeedback"] = json!({
        "op": plan["op"], "gen": plan["gen"], "rev": plan["rev"],
        "steps": [
            {"step": append_step, "status": "appended",
             "before": {"kind": "order", "order": [UUID_A, UUID_B]},
             "after": {"kind": "order", "order": [UUID_A, UUID_B, UUID_C]}},
            {"step": member_step, "status": "applied", "before": member_before, "after": member_after},
            {"step": view_step, "status": "applied", "before": view_before, "after": view_after},
        ]
    });
    let reply = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 3, 3, &bad.to_string()))
            .expect("bad feedback reply"),
    );
    assert_eq!(
        reply["rosterPlan"]["op"], plan["op"],
        "{case} must not settle epoch: {reply}"
    );
}

#[test]
fn shared_roster_wrong_append_order_feedback_cannot_settle_epoch() {
    use serde_json::json;

    let service = WorldService::new();
    let handshake = handshake_req(ADAPTER, "shared-roster-order")
        .replace("\"equalCount\":false", "\"equalCount\":true")
        .replace(
            "\"sharedNativeRoster\":false",
            "\"sharedNativeRoster\":true",
        );
    let discovery = parse(&service.discover(&handshake).expect("handshake"));
    let generation = discovery["gen"].as_str().expect("generation").to_owned();
    service
        .discover(&settings_req(ADAPTER, &generation, "settings-roster"))
        .expect("settings");
    let native = |order: &[&str], current: &str, occ: &[(&str, u32)]| {
        json!({
            "out": "DP-1",
            "order": order,
            "current": current,
            "currentKnown": true,
            "detachedCurrent": null,
            "occupancy": occ.iter().map(|(n, c)| json!({"native": n, "count": c})).collect::<Vec<_>>()
        })
        .to_string()
    };
    let windows = [window_json("win-roster", "[0,0,400,300]", Some(UUID_A))];
    let first = inner_report(
        &windows,
        true,
        true,
        &native(&[UUID_A], UUID_A, &[(UUID_A, 1)]),
    );
    let pub1 = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &first))
            .expect("append plan"),
    );
    let plan = &pub1["rosterPlan"];
    let step = plan["slots"][1]["step"].as_str().expect("append step");
    let mut wrong_order = parse(&inner_report(
        &windows,
        true,
        true,
        &native(&[UUID_A, UUID_B], UUID_A, &[(UUID_A, 1), (UUID_B, 0)]),
    ));
    wrong_order["rosterFeedback"] = json!({
        "op": plan["op"], "gen": plan["gen"], "rev": plan["rev"],
        "steps": [{
            "step": step, "status": "appended",
            "before": {"kind": "order", "order": [UUID_C]},
            "after": {"kind": "order", "order": [UUID_C, UUID_B]}
        }]
    });
    let reply = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                2,
                2,
                &wrong_order.to_string(),
            ))
            .expect("wrong order reply"),
    );
    assert_eq!(
        reply["rosterPlan"]["op"], plan["op"],
        "wrong preimage order must not settle append: {reply}"
    );
}

#[test]
fn shared_roster_wrong_kind_feedback_cannot_settle_epoch() {
    assert_shared_roster_member_view_mismatch_cannot_settle("wrong-kind");
}

#[test]
fn shared_roster_wrong_target_feedback_cannot_settle_epoch() {
    assert_shared_roster_member_view_mismatch_cannot_settle("wrong-target");
}

#[test]
fn shared_roster_correct_proof_with_delayed_observation_settles_on_arrival() {
    use serde_json::json;

    let service = WorldService::new();
    let handshake = handshake_req(ADAPTER, "shared-roster-delayed")
        .replace("\"equalCount\":false", "\"equalCount\":true")
        .replace(
            "\"sharedNativeRoster\":false",
            "\"sharedNativeRoster\":true",
        );
    let discovery = parse(&service.discover(&handshake).expect("handshake"));
    let generation = discovery["gen"].as_str().expect("generation");
    service
        .discover(&settings_req(ADAPTER, generation, "settings-roster"))
        .expect("settings");
    let windows = [window_json("win-roster", "[0,0,400,300]", Some(UUID_A))];
    let native = |order: &[&str]| {
        json!({
            "out": "DP-1", "order": order, "current": UUID_A,
            "currentKnown": true, "detachedCurrent": null,
            "occupancy": order.iter().map(|n| json!({"native": n, "count": u8::from(*n == UUID_A)})).collect::<Vec<_>>()
        })
        .to_string()
    };
    let first = inner_report(&windows, true, true, &native(&[UUID_A]));
    let pub1 = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, generation, 1, 1, &first))
            .expect("append plan"),
    );
    let plan = &pub1["rosterPlan"];
    let step = plan["slots"][1]["step"].as_str().expect("append step");

    // Feedback arrives while observation still shows the pre-append order.
    let mut proof_early = parse(&first);
    proof_early["rosterFeedback"] = json!({
        "op": plan["op"], "gen": plan["gen"], "rev": plan["rev"],
        "steps": [{
            "step": step, "status": "appended",
            "before": {"kind": "order", "order": [UUID_A]},
            "after": {"kind": "order", "order": [UUID_A, UUID_B]}
        }]
    });
    let waiting = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                generation,
                2,
                2,
                &proof_early.to_string(),
            ))
            .expect("early proof"),
    );
    assert_eq!(waiting["rosterPlan"]["op"], plan["op"]);

    // Later fresh observation without redelivered feedback settles the epoch.
    let arrived = inner_report(&windows, true, true, &native(&[UUID_A, UUID_B]));
    let settled = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, generation, 3, 3, &arrived))
            .expect("delayed arrival"),
    );
    assert!(settled.get("rosterPlan").is_none(), "{settled}");
}

#[test]
fn shared_roster_refusal_and_partial_application_replan_from_fresh_observation() {
    use serde_json::json;

    let setup = || {
        let service = WorldService::new();
        let handshake = handshake_req(ADAPTER, "shared-roster-refusal")
            .replace("\"equalCount\":false", "\"equalCount\":true")
            .replace(
                "\"sharedNativeRoster\":false",
                "\"sharedNativeRoster\":true",
            );
        let discovery = parse(&service.discover(&handshake).expect("handshake"));
        let generation = discovery["gen"].as_str().expect("generation").to_owned();
        service
            .discover(&settings_req(ADAPTER, &generation, "settings-roster"))
            .expect("settings");
        (service, generation)
    };
    let native = |order: &[&str], current: &str, occ: &[(&str, u32)]| {
        json!({
            "out": "DP-1",
            "order": order,
            "current": current,
            "currentKnown": true,
            "detachedCurrent": null,
            "occupancy": occ.iter().map(|(n, c)| json!({"native": n, "count": c})).collect::<Vec<_>>()
        })
        .to_string()
    };

    // 1) Refusal on incomplete observation holds recovery (and stops publishing
    //    the refused plan), then a fresh complete observation replans a new op.
    {
        let (service, generation) = setup();
        let windows = [window_json("win-roster", "[0,0,400,300]", Some(UUID_A))];
        let first = inner_report(
            &windows,
            true,
            true,
            &native(&[UUID_A], UUID_A, &[(UUID_A, 1)]),
        );
        let pub1 = parse(
            &service
                .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &first))
                .expect("append plan"),
        );
        let plan = &pub1["rosterPlan"];
        let step = plan["slots"][1]["step"].as_str().expect("append step");

        let mut incomplete_refusal = parse(&inner_report(
            &windows,
            false,
            true,
            &native(&[UUID_A], UUID_A, &[(UUID_A, 1)]),
        ));
        incomplete_refusal["rosterFeedback"] = json!({
            "op": plan["op"], "gen": plan["gen"], "rev": plan["rev"],
            "steps": [{
                "step": step, "status": "refused",
                "before": {"kind": "order", "order": [UUID_A]},
                "after": {"kind": "order", "order": [UUID_A]}
            }]
        });
        let held = parse(
            &service
                .evaluate_capture(&capture(
                    ADAPTER,
                    &generation,
                    2,
                    2,
                    &incomplete_refusal.to_string(),
                ))
                .expect("incomplete refusal"),
        );
        assert!(
            held.get("rosterPlan").is_none(),
            "refused plan must not be re-emitted while waiting for fresh complete observation: {held}"
        );

        let fresh = parse(
            &service
                .evaluate_capture(&capture(ADAPTER, &generation, 3, 3, &first))
                .expect("fresh recovery"),
        );
        let replanned = fresh
            .get("rosterPlan")
            .expect("fresh complete observation should replan");
        assert_ne!(
            replanned["op"], plan["op"],
            "replanned epoch must mint a new op"
        );
    }

    // 2) Partial application (append applied, member refused) replans from
    //    the fresh observation's actual partial order without re-appending.
    {
        let (service, generation) = setup();
        let base_windows = [
            window_json("win-a", "[0,0,400,300]", Some(UUID_A)),
            window_json("win-b", "[400,0,400,300]", Some(UUID_A)),
        ];
        let boot = inner_report(
            &base_windows,
            true,
            true,
            &native(&[UUID_A, UUID_B], UUID_A, &[(UUID_A, 2), (UUID_B, 0)]),
        )
        .replace(
            "\"focused\":\"\",\"foregroundKnown\":false",
            "\"focused\":\"win-a\",\"foregroundKnown\":true",
        );
        service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &boot))
            .expect("boot");
        let req = queue_req(
            &generation,
            "roster-test",
            "1",
            "{\"op\":\"send-numbered\",\"win\":\"win-a\",\"source\":{\"explicit\":\"DP-1\"},\"index\":2,\"follow\":true}",
        );
        service
            .queue_command(SENDER_A, &req)
            .expect("queue send-numbered");
        let planned = parse(
            &service
                .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &boot))
                .expect("plan"),
        );
        let plan = &planned["rosterPlan"];
        let append_step = plan["slots"][2]["step"]
            .as_str()
            .unwrap_or_else(|| panic!("append step in {planned}"));
        let member_step = plan["members"][0]["step"].as_str().expect("member step");

        let mut partial = parse(&inner_report(
            &base_windows,
            true,
            true,
            &native(
                &[UUID_A, UUID_B, UUID_C],
                UUID_A,
                &[(UUID_A, 2), (UUID_B, 0), (UUID_C, 0)],
            ),
        ));
        partial["rosterFeedback"] = json!({
            "op": plan["op"], "gen": plan["gen"], "rev": plan["rev"],
            "steps": [
                {"step": append_step, "status": "appended",
                 "before": {"kind": "order", "order": [UUID_A, UUID_B]},
                 "after": {"kind": "order", "order": [UUID_A, UUID_B, UUID_C]}},
                {"step": member_step, "status": "refused",
                 "before": {"kind": "home", "out": "DP-1", "native": UUID_A},
                 "after": {"kind": "home", "out": "DP-1", "native": UUID_A}},
            ]
        });
        let replanned = parse(
            &service
                .evaluate_capture(&capture(ADAPTER, &generation, 3, 3, &partial.to_string()))
                .expect("partial refusal"),
        );
        let next_plan = replanned
            .get("rosterPlan")
            .expect("should replan remaining member/view work from actual partial state");
        assert_ne!(next_plan["op"], plan["op"]);
        assert_eq!(
            next_plan["baseline"]["order"],
            json!([UUID_A, UUID_B, UUID_C]),
            "replan baseline must reflect actual partial order: {next_plan}"
        );
        assert!(
            next_plan["slots"]
                .as_array()
                .expect("slots")
                .iter()
                .all(|slot| slot["kind"] == "existing"),
            "no re-append when partial append already landed: {next_plan}"
        );
    }
}

#[test]
fn invalidation_watermark_is_monotonic_per_adapter() {
    let (service, generation) = discovered_service();
    let inner = inner_report(&[], true, false, "");
    let first = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
            .expect("accepted"),
    );
    assert_eq!(first["obs"], "1");
    // Invalidation during flight is fenced client-side: the actuator bumps
    // the watermark and the broker binds the new one with fresher
    // observation sequencing.
    let second = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 3, &inner))
            .expect("accepted"),
    );
    assert_eq!(second["obs"], "2");
    assert_eq!(second["nativeInvalid"], "3");
    // A regressed watermark refuses: delayed captures cannot roll back
    // native invalidation.
    let stale = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 3, 2, &inner))
            .expect("in-band"),
    );
    assert_eq!(stale["outcome"], "rejected");
    assert_eq!(stale["kind"], "stale-watermark");
    // An equal watermark is a fresh observation sample, not a regression.
    let same = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 4, 3, &inner))
            .expect("accepted"),
    );
    assert_eq!(same["obs"], "3");
}

#[test]
fn source_correlation_replays_exactly_and_rejects_mutation() {
    let (service, generation) = discovered_service();
    let inner = inner_report(&[], true, false, "");
    let envelope = capture(ADAPTER, &generation, 1, 1, &inner);
    let first = service.evaluate_capture(&envelope).expect("accepted");
    let replay = service.evaluate_capture(&envelope).expect("replay");
    assert_eq!(replay, first, "redelivery replays byte-identically");
    assert_eq!(parse(&replay)["rev"], "1");
    // Same source with a different body refuses as reused.
    let mutated = capture_source(ADAPTER, &generation, &js_source(1), 1, 2, &inner);
    assert_ne!(mutated, envelope);
    let refused = parse(&service.evaluate_capture(&mutated).expect("in-band"));
    assert_eq!(refused["outcome"], "rejected");
    assert_eq!(refused["kind"], "source-reused");
}

#[test]
fn replay_never_drains_from_an_old_capture() {
    let (service, generation) = discovered_service();
    let inner = inner_report(&[], true, false, "");
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "1",
                "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
            ),
        )
        .expect("queued");
    // Fresh capture drains the queued command.
    let first_envelope = capture(ADAPTER, &generation, 1, 1, &inner);
    let dispatched = parse(&service.evaluate_capture(&first_envelope).expect("accepted"));
    assert_eq!(dispatched["rev"], "1");
    let ready = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(ready["outcome"], "ready");
    // A new command queues; redelivering the OLD capture replays exactly
    // instead of draining.
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "2",
                "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
            ),
        )
        .expect("queued");
    let replay = service.evaluate_capture(&first_envelope).expect("replay");
    assert_eq!(parse(&replay)["rev"], "1");
    let pending = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "2"))
            .expect("in-band"),
    );
    assert_eq!(pending["outcome"], "pending");
    // Only a fresh source drains.
    let drained = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &inner))
            .expect("accepted"),
    );
    assert_eq!(drained["rev"], "2");
    assert_eq!(
        parse(
            &service
                .take_result(SENDER_A, &take_req(&generation, "panel-1", "2"))
                .expect("in-band")
        )["outcome"],
        "ready"
    );
}

#[test]
fn queued_command_drains_exactly_once_with_terminal_result() {
    let (service, generation) = discovered_service();
    let inner = inner_report(&[], true, false, "");
    // File a core-resolved numbered selection from an independent client.
    let queued = parse(
        &service
            .queue_command(
                SENDER_A,
                &queue_req(
                    &generation,
                    "panel-1",
                    "1",
                    "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
                ),
            )
            .expect("in-band"),
    );
    assert_eq!(queued["outcome"], "queued");
    assert_eq!(queued["globalCmd"], "1");
    // Collection before dispatch reports pending, never a result.
    let pending = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(pending["outcome"], "pending");
    // The next fresh capture drains the single queued command.
    let dispatched = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
            .expect("accepted"),
    );
    assert_eq!(dispatched["consumed"], false);
    assert_eq!(dispatched["rev"], "1");
    // Exactly-once collection for the issuer; a lost reply re-take
    // re-serves the same settlement verbatim.
    let ready = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(ready["outcome"], "ready");
    assert_eq!(ready["globalCmd"], "1");
    assert!(ready.get("result").is_some());
    let retake = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(retake, ready, "lost take replies re-serve verbatim");
    // Re-queueing the same per-sender per-client id never re-executes: the
    // next capture dispatches nothing new.
    let duplicate = parse(
        &service
            .queue_command(
                SENDER_A,
                &queue_req(
                    &generation,
                    "panel-1",
                    "1",
                    "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
                ),
            )
            .expect("in-band"),
    );
    assert_eq!(duplicate["outcome"], "duplicate");
    assert_eq!(duplicate["globalCmd"], "1");
    let after = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &inner))
            .expect("accepted"),
    );
    assert_eq!(after["rev"], "2");
    // Unknown client commands reject instead of inventing state.
    let unknown = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "9"))
            .expect("in-band"),
    );
    assert_eq!(unknown["outcome"], "rejected");
    assert_eq!(unknown["kind"], "unknown-command");
}

#[test]
fn cross_sender_commands_never_steal_or_move_highwater() {
    let (service, generation) = discovered_service();
    // Single-spare fixture: minimized occupant on the second native desktop
    // mints the second numbered slot (occupied final supplies the trailing
    // spare) while taking no switch target, preserving both independent
    // valid selections (indices 1/2).
    let native = format!(
        "{{\"out\":\"DP-1\",\"order\":[\"{UUID_A}\",\"{UUID_B}\"],\"current\":\"{UUID_A}\",\"occupancy\":[{{\"native\":\"{UUID_A}\",\"count\":null}},{{\"native\":\"{UUID_B}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}}"
    );
    let occupant = window_json("win-stay", "[0,0,200,200]", Some(UUID_B))
        .replace("\"minimized\":false", "\"minimized\":true");
    let inner = inner_report(&[occupant], true, true, &native);
    // Sender A files; sender B can neither collect it nor observe it.
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "1",
                "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
            ),
        )
        .expect("queued");
    let theft = parse(
        &service
            .take_result(SENDER_B, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(theft["outcome"], "rejected");
    assert_eq!(theft["kind"], "unknown-command");
    // The same client id under another sender is an independent namespace
    // with its own global sequence.
    let other = parse(
        &service
            .queue_command(
                SENDER_B,
                &queue_req(
                    &generation,
                    "panel-1",
                    "1",
                    "{\"op\":\"select-numbered\",\"out\":null,\"index\":2}",
                ),
            )
            .expect("in-band"),
    );
    assert_eq!(other["outcome"], "queued");
    assert_eq!(other["globalCmd"], "2");
    let dispatched = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
            .expect("accepted"),
    );
    assert_eq!(dispatched["rev"], "1");
    // Each issuer collects only its own settlement. One capture drains the
    // whole batch, so both settlements are ready after the first capture.
    let ready_a = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(ready_a["outcome"], "ready");
    assert_eq!(ready_a["globalCmd"], "1");
    let ready_b = parse(
        &service
            .take_result(SENDER_B, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(ready_b["outcome"], "ready");
    assert_eq!(ready_b["globalCmd"], "2");
    // The second capture drains nothing; re-takes re-serve identical
    // settlements without re-execution.
    let drained = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &inner))
            .expect("accepted"),
    );
    assert_eq!(drained["rev"], "2");
    let again_a = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(again_a, ready_a);
    let again_b = parse(
        &service
            .take_result(SENDER_B, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(again_b, ready_b);
}

#[test]
fn semantic_rejection_settles_terminally_and_stream_continues() {
    let (service, generation) = discovered_service();
    let inner = inner_report(&[], true, false, "");
    // Index 9 names no workspace of this world: shape-valid, so it queues,
    // but the world rejects it semantically at dispatch.
    let queued = parse(
        &service
            .queue_command(
                SENDER_A,
                &queue_req(
                    &generation,
                    "panel-1",
                    "1",
                    "{\"op\":\"select-numbered\",\"out\":null,\"index\":9}",
                ),
            )
            .expect("in-band"),
    );
    assert_eq!(queued["outcome"], "queued");
    // The dispatch runs the same fresh facts observation-only after
    // settling the command: the actuator lane stays usable and the stream
    // never wedges.
    let observed = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
            .expect("in-band"),
    );
    assert_eq!(observed["ready"], true);
    assert_eq!(observed["rev"], "1");
    // The issuer collects a truthful terminal failure, never a null
    // result masquerading as success.
    let failed = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(failed["outcome"], "failed");
    assert_eq!(failed["globalCmd"], "1");
    assert_eq!(failed["kind"], "selection-unknown");
    assert!(failed.get("result").is_none());
    // The stream continues observation-only on the next fresh capture.
    let accepted = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &inner))
            .expect("accepted"),
    );
    assert_eq!(accepted["ready"], true);
    // Repeat takes re-serve the failure; other senders see nothing.
    let again = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(again, failed);
    let theft = parse(
        &service
            .take_result(SENDER_B, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(theft["kind"], "unknown-command");
}

#[test]
fn invalid_capture_never_retires_a_good_queued_command() {
    let (service, generation) = discovered_service();
    let inner = inner_report(&[], true, false, "");
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "1",
                "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
            ),
        )
        .expect("queued");
    // A syntactically invalid capture (bad window id grammar)
    // rejects without touching the engine or the queue.
    let bad_window = window_json("has space", "[0,0,960,1040]", None);
    let bad_inner = inner_report(&[bad_window], true, false, "");
    let refused = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &bad_inner))
            .expect("in-band"),
    );
    assert_eq!(refused["outcome"], "rejected");
    let pending = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(pending["outcome"], "pending");
    // The next valid capture drains the still-queued command.
    let accepted = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &inner))
            .expect("accepted"),
    );
    assert_eq!(accepted["rev"], "1");
    assert_eq!(
        parse(
            &service
                .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
                .expect("in-band")
        )["outcome"],
        "ready"
    );
}

#[test]
fn invalid_queued_commands_fail_closed_before_dispatch() {
    let (service, generation) = discovered_service();
    // Unknown ops refuse at queue time through the strict codec.
    let refused = parse(
        &service
            .queue_command(
                SENDER_A,
                &queue_req(&generation, "panel-1", "1", "{\"op\":\"no-such-op\"}"),
            )
            .expect("in-band"),
    );
    assert_eq!(refused["outcome"], "rejected");
    assert_eq!(refused["kind"], "snapshot-invalid");
}

#[test]
fn actuator_reply_carries_no_terminal_result_but_presentation_hides_tokens() {
    let (service, generation) = discovered_service();
    let native = format!(
        "{{\"out\":\"DP-1\",\"order\":[\"{UUID_A}\",\"{UUID_B}\"],\"current\":\"{UUID_A}\",\"occupancy\":[{{\"native\":\"{UUID_A}\",\"count\":null}},{{\"native\":\"{UUID_B}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}}"
    );
    let inner = inner_report(
        &[window_json("win-001", "[0,0,960,1040]", Some(UUID_A))],
        true,
        true,
        &native,
    );
    // Dispatch an intentional-float placement (terminal result expected).
    let queued_body = service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "1",
                "{\"op\":\"toggle-float\",\
                 \"win\":\"win-001\",\"rect\":[100,100,400,300]}",
            ),
        )
        .expect("queued");
    assert_eq!(
        parse(&queued_body)["outcome"],
        "queued",
        "queue body: {queued_body}"
    );
    let dispatched_text = service
        .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
        .expect("accepted");
    let dispatched = parse(&dispatched_text);
    assert_eq!(dispatched["consumed"], false);
    // The actuator lane keeps its native work (transfers, focusRequest) but never
    // the requester-correlated terminal result, even though no separate
    // issuer exists here.
    assert!(
        dispatched.get("effects").is_none(),
        "retired effects key omitted"
    );
    assert!(dispatched.get("transfers").is_some());
    assert!(
        dispatched.get("result").is_none(),
        "actuator reply carries no result field"
    );
    // The issuer collects the real verdict via take.
    let ready = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(ready["outcome"], "ready", "take body: {ready}");
    assert!(!ready["result"].is_null());
    assert_eq!(ready["result"]["op"], "toggle-float");
    // Subscribers read the cached snapshot plus presentation only: no
    // one-shot lanes and no native write tokens in window rows.
    let projection = parse(
        &service
            .read_presentation("{\"v\":4,\"req\":\"pager-1\"}")
            .expect("in-band"),
    );
    assert_eq!(projection["outcome"], "presentation");
    for key in ["windows", "presentation", "preview"] {
        assert!(projection.get(key).is_some(), "projection carries {key}");
    }
    for key in ["scopes", "workspaces", "outputs"] {
        assert!(projection.get(key).is_none(), "projection drops {key}");
    }
    for key in [
        "effects",
        "transfers",
        "result",
        "operationSettled",
        "gestureSettled",
        "cursorWarp",
    ] {
        assert!(
            projection.get(key).is_none(),
            "projection never replays {key}"
        );
    }
    for window in projection["windows"].as_array().expect("windows") {
        assert!(
            window.get("frame_op").is_none(),
            "no float write token leaks to subscribers"
        );
        assert!(
            window.get("clear_op").is_none(),
            "no clear write token leaks to subscribers"
        );
    }
}

#[test]
fn foreign_epoch_attempt_stamps_ignored_above_the_dispatch_clock() {
    let (service, generation) = discovered_service();
    let inner = inner_report(&[], true, false, "");
    // A baseline capture publishes the broker clock.
    let baseline = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
            .expect("accepted"),
    );
    let clock = baseline["clock"].as_str().expect("dispatch clock");
    assert!(is_canonical_u64(clock));
    assert_eq!(baseline["rev"], "1");
    // A raw attempt stamped past the dispatch clock (foreign epoch) is ignored
    // as evidence while the capture itself is accepted and advances revision.
    let future_attempt = "{\"kind\":\"frame\",\"win\":\"win-001\",\"target\":[0,0,100,100],\
          \"disposition\":{\"kind\":\"called\",\"setter\":\"accepted\"},\
          \"readback\":[0,0,100,100],\"dpiBefore\":null,\"dpiAfter\":null,\
          \"attemptId\":\"1\",\"attemptMs\":\"18446744073709551615\",\"purpose\":{\"kind\":\"layout\"}}"
        .to_owned();
    let future_inner = inner_report_with_attempts(&[], true, false, "", &future_attempt, false);
    let future_env = capture(ADAPTER, &generation, 2, 2, &future_inner);
    let accepted_future = parse(&service.evaluate_capture(&future_env).expect("accepted"));
    assert_ne!(accepted_future["outcome"], "rejected");
    assert_eq!(accepted_future["rev"], "2");
    assert!(
        accepted_future["clock"]
            .as_str()
            .is_some_and(is_canonical_u64)
    );
    // Byte-identical redelivery of the same source replays the exact response.
    let replayed = parse(&service.evaluate_capture(&future_env).expect("replay"));
    assert_eq!(replayed, accepted_future);
    // Changing only a field of the ignored attempt (frame target) with the
    // same stamp and source refuses as source-reused, proving omitted facts
    // are not conflated at the replay boundary.
    let changed_attempt = "{\"kind\":\"frame\",\"win\":\"win-001\",\"target\":[0,0,200,200],\
          \"disposition\":{\"kind\":\"called\",\"setter\":\"accepted\"},\
          \"readback\":[0,0,100,100],\"dpiBefore\":null,\"dpiAfter\":null,\
          \"attemptId\":\"1\",\"attemptMs\":\"18446744073709551615\",\"purpose\":{\"kind\":\"layout\"}}"
        .to_owned();
    let changed_inner = inner_report_with_attempts(&[], true, false, "", &changed_attempt, false);
    let reused = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &changed_inner))
            .expect("in-band"),
    );
    assert_eq!(reused["outcome"], "rejected");
    assert_eq!(reused["kind"], "source-reused");
    // The next valid capture continues from the advanced revision.
    let next = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 3, 3, &inner))
            .expect("accepted"),
    );
    assert_eq!(next["rev"], "3");
}

#[test]
fn bounded_result_memory_forgets_without_reexecution() {
    let (service, generation) = discovered_service();
    let inner = inner_report(&[], true, false, "");
    // Settle more commands than the bounded result memory holds.
    for index in 1..=1030_u64 {
        service
            .queue_command(
                SENDER_A,
                &queue_req(
                    &generation,
                    "bulk",
                    &index.to_string(),
                    "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
                ),
            )
            .expect("queued");
        service
            .evaluate_capture(&capture(ADAPTER, &generation, index, index, &inner))
            .expect("accepted");
    }
    // The evicted head is forgotten: duplicate, never re-executed.
    let forgotten = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "bulk", "1"))
            .expect("in-band"),
    );
    assert_eq!(forgotten["outcome"], "duplicate");
    // The retained tail still collects.
    let retained = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "bulk", "1030"))
            .expect("in-band"),
    );
    assert_eq!(retained["outcome"], "ready");
}

#[test]
fn host_owned_native_capture_adopts_uuid_desktops_truthfully() {
    let (service, generation) = discovered_service();
    let native = format!(
        "{{\"out\":\"DP-1\",\"order\":[\"{UUID_A}\",\"{UUID_B}\"],\"current\":\"{UUID_A}\",\"occupancy\":[{{\"native\":\"{UUID_A}\",\"count\":null}},{{\"native\":\"{UUID_B}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}}"
    );
    let inner = inner_report(
        &[
            window_json("win-001", "[0,0,960,1040]", Some(UUID_A)),
            window_json("win-002", "[960,0,960,1040]", Some(UUID_B)),
        ],
        true,
        true,
        &native,
    );
    let reply = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
            .expect("accepted"),
    );
    assert_eq!(reply["ready"], true);
    let workspaces = reply["workspaces"].as_array().expect("workspaces");
    assert!(
        workspaces.len() >= 2,
        "native desktops adopt in native order: {workspaces:?}"
    );
    let windows = reply["windows"].as_array().expect("windows");
    assert_eq!(windows.len(), 2, "complete inventory, no silent absence");
}

#[test]
fn unreadable_frames_hold_without_fabricated_allocations() {
    let (service, generation) = discovered_service();
    // An unreadable frame never rides the raw lane: the producer skips the
    // window and marks the inventory incomplete, so the scope holds with
    // no fabricated geometry.
    let inner = inner_report(&[], false, false, "");
    let reply = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
            .expect("accepted"),
    );
    let windows = reply["windows"].as_array().expect("windows");
    assert_eq!(
        windows.len(),
        0,
        "no fabricated allocation for unreadable facts"
    );
}

#[test]
fn constructions_mint_fresh_namespaces() {
    let (first, _) = discovered_service();
    let (second, _) = discovered_service();
    assert_ne!(first.generation(), second.generation());
    // Command state never crosses generations or senders.
    first
        .queue_command(
            SENDER_A,
            &queue_req(
                &first.generation(),
                "panel-1",
                "1",
                "{\"op\":\"select-numbered\",\"out\":null,\"index\":2}",
            ),
        )
        .expect("queued");
    let unknown = parse(
        &second
            .take_result(SENDER_A, &take_req(&second.generation(), "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(unknown["outcome"], "rejected");
    assert_eq!(unknown["kind"], "unknown-command");
}

#[test]
fn overbound_capture_fails_closed_without_touching_backend() {
    let (service, generation) = discovered_service();
    let big = "x".repeat(4 * 1024 * 1024 + 1);
    match service.evaluate_capture(&big) {
        Err(WorldServiceError::Oversized) => {}
        other => panic!("expected oversized, got {other:?}"),
    }
    assert_eq!(service.generation(), generation);
    // Backend untouched: a valid capture still starts at revision 1.
    let inner = inner_report(&[], true, false, "");
    let reply = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
            .expect("accepted"),
    );
    assert_eq!(reply["rev"], "1");
}

#[test]
fn bootstrap_discovery_and_full_capture_match_the_js_producer_shape() {
    // Producer contract end to end through the real discovery route: the
    // handshake request names the producer lifetime, the handshake reply
    // echoes that producer identity (no broker incarnation) with a fresh
    // generation, and the capture envelope binds the lifetime, the serving
    // generation, the JS correlation (`src-<counter36>-<rand36>`) with its
    // decimal sequence, the local watermark, and the commandless inner
    // report. Stable schemas: handshake
    // {type,v,adapter,req,applicationIdentity,capabilities}; capture
    // {v,adapter,gen,source,sourceSeq,nativeInvalid,report}; replies bind
    // source/nativeInvalid/clock only (no sourceSeq echo).
    let service = WorldService::new();
    let lifetime = "kwin-world-adapter-1";
    let discovery = parse(&handshake_discover(&service, lifetime, "disc-1"));
    assert_eq!(discovery["type"], "handshake-reply");
    assert_eq!(discovery["v"], 4);
    assert_eq!(discovery["ready"], false);
    assert_eq!(discovery["kind"], "");
    assert_eq!(discovery["req"], "disc-1");
    let generation = discovery["gen"].as_str().expect("gen").to_owned();
    assert!(!generation.is_empty());
    assert_eq!(service.generation(), generation);
    // The reply echoes the producer lifetime verbatim, never a broker
    // incarnation.
    assert_eq!(discovery["adapter"], lifetime);
    let settings = parse(&discover_settings(
        &service,
        lifetime,
        &generation,
        "settings-1",
    ));
    assert_eq!(settings["status"], "accepted");

    let native = format!(
        "{{\"out\":\"DP-1\",\"order\":[\"{UUID_A}\",\"{UUID_B}\"],\"current\":\"{UUID_A}\",\"occupancy\":[{{\"native\":\"{UUID_A}\",\"count\":null}},{{\"native\":\"{UUID_B}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}}"
    );
    let inner = inner_report(
        &[window_json("win-001", "[0,0,960,1040]", Some(UUID_A))],
        true,
        true,
        &native,
    );
    let envelope = capture(lifetime, &generation, 1, 1, &inner);
    let body: serde_json::Value = serde_json::from_str(&envelope).expect("envelope is JSON");
    let mut keys: Vec<&str> = body
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "adapter",
            "gen",
            "nativeInvalid",
            "report",
            "source",
            "sourceSeq",
            "v"
        ],
        "exact stable capture schema"
    );
    assert_eq!(body["source"], js_source(1));
    assert_eq!(body["sourceSeq"], "1");
    let reply = parse(&service.evaluate_capture(&envelope).expect("accepted"));
    assert_eq!(reply["ready"], true);
    assert_eq!(reply["rev"], "1");
    assert_eq!(reply["obs"], "1");
    assert_eq!(reply["req"], js_source(1));
    assert_eq!(reply["source"], js_source(1));
    assert_eq!(reply["nativeInvalid"], "1");
    assert!(
        reply.get("sourceSeq").is_none(),
        "no sequence echo in replies"
    );
    assert!(reply["clock"].as_str().is_some_and(is_canonical_u64));
    assert_eq!(reply["adapter"].as_str(), Some(lifetime));
    assert_eq!(reply["gen"].as_str(), Some(generation.as_str()));
    assert_eq!(
        reply["windows"].as_array().map(Vec::len),
        Some(1),
        "homed window admits, no silent absence"
    );
}

#[test]
fn redelivered_older_capture_never_drains_a_newer_queue() {
    // A,B,A with a drain: A dispatches the first queued command, B the
    // second, then a third command queues and A is redelivered byte
    // identically. The redelivery replays A's own bound outcome (rev 1),
    // never dispatches, and never drains the newer queue; only a fresh
    // sequence drains it. The cached replay fits the expanded reply cap.
    let (service, generation) = discovered_service();
    let inner = inner_report(&[], true, false, "");
    let queue = |client_cmd: &str| {
        service
            .queue_command(
                SENDER_A,
                &queue_req(
                    &generation,
                    "panel-1",
                    client_cmd,
                    "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
                ),
            )
            .expect("queued")
    };
    let take = |client_cmd: &str| {
        parse(
            &service
                .take_result(SENDER_A, &take_req(&generation, "panel-1", client_cmd))
                .expect("in-band"),
        )
    };
    queue("1");
    let envelope_a = capture(ADAPTER, &generation, 1, 1, &inner);
    let accepted_a = service.evaluate_capture(&envelope_a).expect("accepted");
    assert_eq!(parse(&accepted_a)["rev"], "1");
    assert_eq!(take("1")["outcome"], "ready");
    queue("2");
    let envelope_b = capture(ADAPTER, &generation, 2, 2, &inner);
    let accepted_b = service.evaluate_capture(&envelope_b).expect("accepted");
    assert_eq!(parse(&accepted_b)["rev"], "2");
    assert_eq!(take("2")["outcome"], "ready");
    // A third command queues; redelivering A replays A's bytes exactly.
    queue("3");
    let replay = service.evaluate_capture(&envelope_a).expect("replay");
    assert_eq!(
        replay, accepted_a,
        "older redelivery replays, never dispatches"
    );
    assert_eq!(parse(&replay)["rev"], "1");
    assert!(
        replay.len() <= WORLD_SERVICE_MAX_REPLY,
        "cached capture replay fits the expanded reply cap"
    );
    assert_eq!(
        take("3")["outcome"],
        "pending",
        "older redelivery drains nothing"
    );
    // Only the fresh sequence drains the newer queue.
    let drained = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 3, 3, &inner))
            .expect("accepted"),
    );
    assert_eq!(drained["rev"], "3");
    assert_eq!(take("3")["outcome"], "ready");
}

#[test]
fn rewound_source_sequence_refuses_without_draining() {
    // A fresh capture advances the per-lifetime floor; an unremembered
    // source at or below the floor is an older capture (or a rewound
    // producer) and refuses as stale instead of re-dispatching.
    let (service, generation) = discovered_service();
    let inner = inner_report(&[], true, false, "");
    let fifth = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 5, 5, &inner))
            .expect("accepted"),
    );
    assert_eq!(fifth["rev"], "1");
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "1",
                "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
            ),
        )
        .expect("queued");
    let stale = parse(
        &service
            .evaluate_capture(&capture_source(
                ADAPTER,
                &generation,
                &js_source(99),
                3,
                6,
                &inner,
            ))
            .expect("in-band"),
    );
    assert_eq!(stale["outcome"], "rejected");
    assert_eq!(stale["kind"], "stale-source");
    assert_eq!(stale["source"], js_source(99));
    let pending = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(
        pending["outcome"], "pending",
        "stale capture drains nothing"
    );
    let drained = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 6, 7, &inner))
            .expect("accepted"),
    );
    assert_eq!(drained["rev"], "2");
}

#[test]
fn evicted_source_redelivery_refuses_without_draining() {
    // Fill the bounded per-source response memory past eviction, then prove
    // a forgotten redelivery cannot resurrect: it refuses as stale and never
    // drains a newer queue, while a remembered tail still replays exactly.
    let (service, generation) = discovered_service();
    let inner = inner_report(&[], true, false, "");
    let bound = u64::try_from(MAX_REMEMBERED_SOURCES).expect("bound fits");
    let mut first_envelope = String::new();
    let mut last_envelope = String::new();
    let mut last_reply = String::new();
    for seq in 1..=bound + 8 {
        let envelope = capture(ADAPTER, &generation, seq, seq, &inner);
        let reply = service.evaluate_capture(&envelope).expect("accepted");
        if seq == 1 {
            first_envelope.clone_from(&envelope);
        }
        last_envelope = envelope;
        last_reply = reply;
    }
    assert_eq!(parse(&last_reply)["rev"], (bound + 8).to_string());
    // The evicted head refuses without re-dispatching: its watermark
    // regressed (stale-watermark), and even a current watermark under the
    // forgotten sequence refuses through the floor (stale-source).
    let refused = parse(&service.evaluate_capture(&first_envelope).expect("in-band"));
    assert_eq!(refused["outcome"], "rejected");
    assert_eq!(refused["kind"], "stale-watermark");
    let mutated = capture_source(ADAPTER, &generation, &js_source(1), 1, bound + 8, &inner);
    let refused = parse(&service.evaluate_capture(&mutated).expect("in-band"));
    assert_eq!(refused["outcome"], "rejected");
    assert_eq!(refused["kind"], "stale-source");
    // The forgotten redelivery drains nothing queued after it.
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "1",
                "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
            ),
        )
        .expect("queued");
    let refused = parse(&service.evaluate_capture(&first_envelope).expect("in-band"));
    assert_eq!(refused["kind"], "stale-watermark");
    let pending = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(pending["outcome"], "pending");
    // The remembered tail still replays byte-identically (also cap-bound).
    let replay = service.evaluate_capture(&last_envelope).expect("replay");
    assert_eq!(replay, last_reply);
    assert!(replay.len() <= WORLD_SERVICE_MAX_REPLY);
    // Only a fresh sequence past the floor drains.
    let drained = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                bound + 9,
                bound + 10,
                &inner,
            ))
            .expect("accepted"),
    );
    assert_eq!(drained["rev"], (bound + 9).to_string());
    assert_eq!(
        parse(
            &service
                .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
                .expect("in-band")
        )["outcome"],
        "ready"
    );
}

#[test]
fn failed_drain_falls_back_to_fresh_facts_without_poisoning_cache() {
    // A queued command that is shape-valid but semantically rejected at
    // dispatch settles terminally as failed, then the same fresh facts
    // dispatch observation-only. The fallback binds a fresh full reply for
    // its source (never a stale cached full reply), the actuator lane keeps
    // a null result, the presentation cache holds the fresh projection, and
    // redelivery replays the fallback outcome without re-dispatching.
    let (service, generation) = discovered_service();
    let inner = inner_report(&[], true, false, "");
    // Index 9 names no workspace of this world: queues, then fails at
    // dispatch.
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "1",
                "{\"op\":\"select-numbered\",\"out\":null,\"index\":9}",
            ),
        )
        .expect("queued");
    let envelope = capture(ADAPTER, &generation, 1, 1, &inner);
    let observed_text = service
        .evaluate_capture(&envelope)
        .expect("fallback accepted");
    let observed = parse(&observed_text);
    assert_eq!(observed["ready"], true);
    assert_eq!(observed["rev"], "1");
    assert!(
        observed.get("result").is_none(),
        "actuator lane carries no result field"
    );
    let failed = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(failed["outcome"], "failed");
    assert_eq!(failed["globalCmd"], "1");
    assert_eq!(failed["kind"], "selection-unknown");
    assert!(failed.get("result").is_none());
    // The cached presentation is the fresh fallback projection, not a stale
    // full reply and not a poisoned null projection.
    let projection = parse(
        &service
            .read_presentation("{\"v\":4,\"req\":\"pager-1\"}")
            .expect("in-band"),
    );
    assert_eq!(projection["outcome"], "presentation");
    assert_eq!(projection["rev"], "1");
    assert!(projection.get("result").is_none());
    // Redelivery replays the fallback outcome byte-identically.
    let replay = service.evaluate_capture(&envelope).expect("replay");
    assert_eq!(replay, observed_text);
    // The stream continues on the next fresh capture.
    let next = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &inner))
            .expect("accepted"),
    );
    assert_eq!(next["rev"], "2");
}

#[test]
fn discovery_binds_a_single_lifetime_and_rotates_on_change() {
    // Discovery binds exactly one active capture lifetime, and every
    // handshake resets onto a fresh generation: same-lifetime rediscovery
    // rotates the generation and drops broker state (captures, watermarks,
    // queues, and presentations from the old generation are cancelled, so
    // no old capture can ever apply again), while a new lifetime rotates
    // the producer binding too.
    let service = WorldService::new();
    let inner = inner_report(&[], true, false, "");
    let boot_a = parse(&handshake_discover(&service, "lifetime-a", "req-0"));
    let gen_a = boot_a["gen"].as_str().expect("gen").to_owned();
    // The reply echoes the producer lifetime verbatim, never a broker
    // incarnation.
    assert_eq!(boot_a["adapter"], "lifetime-a");
    assert_eq!(
        parse(&discover_settings(
            &service,
            "lifetime-a",
            &gen_a,
            "settings-0"
        ))["status"],
        "accepted"
    );
    // Same-lifetime rediscovery resets: fresh generation, same producer
    // binding.
    let again = parse(&handshake_discover(&service, "lifetime-a", "req-1"));
    let gen_a2 = again["gen"].as_str().expect("gen").to_owned();
    assert_ne!(gen_a2, gen_a, "same-lifetime rebind rotates generation");
    assert_eq!(again["adapter"], "lifetime-a");
    assert_eq!(
        parse(&discover_settings(
            &service,
            "lifetime-a",
            &gen_a2,
            "settings-1"
        ))["status"],
        "accepted"
    );
    // The rotated generation cancels the old one: its captures, queues,
    // and takes refuse as mismatched, never applying.
    let stale_capture = parse(
        &service
            .evaluate_capture(&capture_source(
                "lifetime-a",
                &gen_a,
                &js_source(1),
                1,
                1,
                &inner,
            ))
            .expect("in-band"),
    );
    assert_eq!(stale_capture["outcome"], "rejected");
    assert_eq!(stale_capture["kind"], "generation-mismatch");
    // Accept on the serving generation, rediscover, and prove the reset:
    // the presentation cache clears and the revision restarts.
    let first = parse(
        &service
            .evaluate_capture(&capture_source(
                "lifetime-a",
                &gen_a2,
                &js_source(1),
                1,
                1,
                &inner,
            ))
            .expect("accepted"),
    );
    assert_eq!(first["rev"], "1");
    let same = parse(&handshake_discover(&service, "lifetime-a", "req-2"));
    let gen_a3 = same["gen"].as_str().expect("gen").to_owned();
    assert_ne!(gen_a3, gen_a2);
    assert_eq!(
        parse(&discover_settings(
            &service,
            "lifetime-a",
            &gen_a3,
            "settings-2"
        ))["status"],
        "accepted"
    );
    let cleared = parse(
        &service
            .read_presentation("{\"v\":4,\"req\":\"r-0\"}")
            .expect("in-band"),
    );
    assert_eq!(cleared["outcome"], "rejected");
    assert_eq!(cleared["kind"], "not-ready");
    let second = parse(
        &service
            .evaluate_capture(&capture_source(
                "lifetime-a",
                &gen_a3,
                &js_source(2),
                2,
                2,
                &inner,
            ))
            .expect("accepted"),
    );
    assert_eq!(second["rev"], "1", "reset restarts the revision");
    // A new lifetime rotates: fresh generation and producer binding.
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &gen_a3,
                "panel-1",
                "1",
                "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
            ),
        )
        .expect("queued");
    let boot_b = parse(&handshake_discover(&service, "lifetime-b", "req-3"));
    let gen_b = boot_b["gen"].as_str().expect("gen").to_owned();
    assert_ne!(gen_b, gen_a3);
    assert_eq!(service.generation(), gen_b);
    assert_eq!(boot_b["adapter"], "lifetime-b");
    assert_eq!(
        parse(&discover_settings(
            &service,
            "lifetime-b",
            &gen_b,
            "settings-3"
        ))["status"],
        "accepted"
    );
    // No old capture applies: the old lifetime under the new generation
    // refuses, and the old generation refuses outright.
    let stale_lifetime = parse(
        &service
            .evaluate_capture(&capture_source(
                "lifetime-a",
                &gen_b,
                &js_source(1),
                1,
                1,
                &inner,
            ))
            .expect("in-band"),
    );
    assert_eq!(stale_lifetime["outcome"], "rejected");
    assert_eq!(stale_lifetime["kind"], "unknown-adapter");
    let stale_gen = parse(
        &service
            .evaluate_capture(&capture_source(
                "lifetime-b",
                &gen_a3,
                &js_source(1),
                1,
                1,
                &inner,
            ))
            .expect("in-band"),
    );
    assert_eq!(stale_gen["outcome"], "rejected");
    assert_eq!(stale_gen["kind"], "generation-mismatch");
    // Queue/take requests bound to the dead generation refuse as
    // generation-mismatch (never unknown-command, never a silent drop):
    // issuers re-establish with fresh per-client command ids, and
    // presentations from the old lifetime are cancelled.
    let stale_queue = parse(
        &service
            .queue_command(
                SENDER_A,
                &queue_req(
                    &gen_a3,
                    "panel-1",
                    "1",
                    "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
                ),
            )
            .expect("in-band"),
    );
    assert_eq!(stale_queue["outcome"], "rejected");
    assert_eq!(stale_queue["kind"], "generation-mismatch");
    assert_eq!(stale_queue["gen"], gen_b.as_str());
    let dropped = parse(
        &service
            .take_result(SENDER_A, &take_req(&gen_a3, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(dropped["outcome"], "rejected");
    assert_eq!(dropped["kind"], "generation-mismatch");
    assert_eq!(dropped["gen"], gen_b.as_str());
    // The dead generation filed nothing: the same per-client id files
    // fresh under the new generation (global sequence restarts, never a
    // remint of the old intent).
    let refiled = parse(
        &service
            .queue_command(
                SENDER_A,
                &queue_req(
                    &gen_b,
                    "panel-1",
                    "1",
                    "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
                ),
            )
            .expect("in-band"),
    );
    assert_eq!(refiled["outcome"], "queued");
    assert_eq!(refiled["globalCmd"], "1");
    assert_eq!(refiled["gen"], gen_b.as_str());
    let not_ready = parse(
        &service
            .read_presentation("{\"v\":4,\"req\":\"r-1\"}")
            .expect("in-band"),
    );
    assert_eq!(not_ready["outcome"], "rejected");
    assert_eq!(not_ready["kind"], "not-ready");
    // The watermark floor restarts: the new lifetime observes from zero and
    // binds the producer lifetime.
    let fresh = parse(
        &service
            .evaluate_capture(&capture_source(
                "lifetime-b",
                &gen_b,
                &js_source(1),
                1,
                1,
                &inner,
            ))
            .expect("accepted"),
    );
    assert_eq!(fresh["rev"], "1");
    assert_eq!(fresh["adapter"].as_str(), Some("lifetime-b"));
}

/// Strict wait-request shape: exact keys, v4, generation binding, producer
/// lifetime, waiter correlation, canonical cursor.
fn wait_req(generation: &str, adapter: &str, nonce: &str, cursor: &str) -> String {
    format!(
        "{{\"v\":4,\"gen\":\"{generation}\",\"adapter\":\"{adapter}\",\
          \"nonce\":\"{nonce}\",\"cursor\":\"{cursor}\"}}"
    )
}

fn noop_park(broker: &mut WorldBroker, nonce: &str, cursor: u64) {
    broker.wait_park(nonce, cursor, None);
}

/// Fresh broker with a discovered actuator binding, plus its generation.
fn discovered_broker() -> (WorldBroker, String) {
    let mut broker = WorldBroker::new();
    let discovery: serde_json::Value =
        serde_json::from_str(&handshake_discover_broker(&mut broker, ADAPTER, "req-0"))
            .expect("bootstrap");
    assert_eq!(discovery["ready"], false);
    let generation = discovery["gen"].as_str().expect("gen").to_owned();
    let settings = broker
        .discover_connection(&settings_req(ADAPTER, &generation, "settings-0"))
        .expect("settings routes");
    assert_eq!(parse(&settings)["status"], "accepted");
    (broker, generation)
}

fn select_numbered_command() -> &'static str {
    "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}"
}

#[test]
fn wait_request_shape_is_strict_v4() {
    let (_, generation) = discovered_broker();
    let (wait_gen, adapter, nonce, cursor) =
        parse_wait_request(&wait_req(&generation, ADAPTER, "wait-1", "0"))
            .expect("producer wait parses");
    assert_eq!(wait_gen, generation);
    assert_eq!(adapter, ADAPTER);
    assert_eq!(nonce, "wait-1");
    assert_eq!(cursor, 0);
    // v1/v2/v3 refuse; unknown fields refuse; non-canonical cursors refuse.
    assert!(parse_wait_request("{\"v\":1}").is_err());
    assert!(parse_wait_request("{\"v\":2}").is_err());
    assert!(parse_wait_request("{\"v\":3}").is_err());
    assert!(
        parse_wait_request(&format!(
            "{},\"x\":1}}",
            wait_req(&generation, ADAPTER, "wait-1", "0").trim_end_matches('}')
        ))
        .is_err()
    );
    assert!(parse_wait_request(&wait_req(&generation, ADAPTER, "wait-1", "01")).is_err());
    assert!(parse_wait_request(&wait_req(&generation, ADAPTER, "", "0")).is_err());
}

#[test]
fn wait_rejects_stale_generation_and_unknown_lifetime() {
    let (mut broker, generation) = discovered_broker();
    let stale = broker
        .wait_immediate(ADAPTER, "w-stale", 0)
        .expect_err("stale generation rejects");
    let stale_value: serde_json::Value = serde_json::from_str(&stale).expect("in-band JSON");
    assert_eq!(stale_value["outcome"], "rejected");
    assert_eq!(stale_value["kind"], "generation-mismatch");
    let unknown = broker
        .wait_immediate("other-lifetime", &generation, 0)
        .expect_err("unknown lifetime rejects");
    let unknown_value: serde_json::Value = serde_json::from_str(&unknown).expect("in-band JSON");
    assert_eq!(unknown_value["outcome"], "rejected");
    assert_eq!(unknown_value["kind"], "unknown-adapter");
    assert_eq!(broker.waiter_nonce(), None, "rejections park nothing");
}

#[test]
fn wait_parks_while_idle_and_wakes_on_queued_command() {
    let (mut broker, generation) = discovered_broker();
    assert_eq!(
        broker
            .wait_immediate(ADAPTER, &generation, 0)
            .expect("parks"),
        None
    );
    noop_park(&mut broker, "wait-1", 0);
    assert_eq!(broker.waiter_nonce(), Some("wait-1"));
    assert_eq!(broker.take_wait_ready("wait-1"), None);
    // A newly queued command advances the epoch and completes the waiter.
    broker
        .queue_command(
            SENDER_A,
            &queue_req(&generation, "panel-1", "1", select_numbered_command()),
        )
        .expect("queued");
    let wake = broker.take_wait_ready("wait-1").expect("wake delivered");
    let wake_value: serde_json::Value = serde_json::from_str(&wake).expect("wake JSON");
    assert_eq!(wake_value["outcome"], "wake");
    assert_eq!(
        wake_value["gen"],
        serde_json::Value::String(generation.clone())
    );
    assert_eq!(wake_value["cursor"], "1");
    assert_eq!(broker.waiter_nonce(), None, "delivery clears the slot");
    // A foreign nonce collects nothing.
    assert_eq!(broker.take_wait_ready("wait-2"), None);
}

#[test]
fn wait_is_immediate_once_the_epoch_advanced_with_pending_work() {
    let (mut broker, generation) = discovered_broker();
    broker
        .queue_command(
            SENDER_A,
            &queue_req(&generation, "panel-1", "1", select_numbered_command()),
        )
        .expect("queued");
    let immediate = broker
        .wait_immediate(ADAPTER, &generation, 0)
        .expect("binds")
        .expect("immediate wake");
    let value: serde_json::Value = serde_json::from_str(&immediate).expect("wake JSON");
    assert_eq!(value["outcome"], "wake");
    assert_eq!(value["cursor"], "1");
    assert_eq!(broker.waiter_nonce(), None, "immediate wake parks nothing");
}

#[test]
fn wait_stays_parked_after_the_queue_drains() {
    let (mut broker, generation) = discovered_broker();
    broker
        .queue_command(
            SENDER_A,
            &queue_req(&generation, "panel-1", "1", select_numbered_command()),
        )
        .expect("queued");
    let inner = inner_report(&[], true, false, "");
    broker
        .dispatch_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
        .expect("drains");
    // The drain advanced the epoch, but nothing is pending: a waiter at the
    // older cursor still parks instead of hot-looping on a drained queue.
    assert_eq!(
        broker
            .wait_immediate(ADAPTER, &generation, 1)
            .expect("binds"),
        None
    );
    noop_park(&mut broker, "wait-drained", 1);
    assert_eq!(broker.take_wait_ready("wait-drained"), None);
    // Lease expiry keeps the cursor: re-arming with it can never skip work.
    assert_eq!(broker.expire_wait("wait-drained"), Some(1));
    assert_eq!(broker.waiter_nonce(), None);
    assert_eq!(broker.expire_wait("wait-drained"), None);
    let lease = broker.wait_lease_body(1);
    let lease_value: serde_json::Value = serde_json::from_str(&lease).expect("lease JSON");
    assert_eq!(lease_value["outcome"], "lease");
    assert_eq!(lease_value["cursor"], "1");
}

#[test]
fn rejected_capture_never_advances_the_epoch_or_wakes() {
    let (mut broker, generation) = discovered_broker();
    assert_eq!(
        broker
            .wait_immediate(ADAPTER, &generation, 0)
            .expect("parks"),
        None
    );
    noop_park(&mut broker, "wait-1", 0);
    // A malformed capture rejects without draining: the epoch is
    // untouched, so the waiter stays parked (no hot-loop on re-arm).
    let rejected = broker
        .dispatch_capture("{\"v\":3,\"bogus\":true}")
        .expect("in-band");
    let rejected_value: serde_json::Value =
        serde_json::from_str(&rejected).expect("rejection JSON");
    assert_eq!(rejected_value["outcome"], "rejected");
    assert_eq!(broker.waiter_nonce(), Some("wait-1"));
    assert_eq!(broker.take_wait_ready("wait-1"), None);
    // The next queue still wakes from the same cursor: nothing was lost.
    broker
        .queue_command(
            SENDER_A,
            &queue_req(&generation, "panel-1", "1", select_numbered_command()),
        )
        .expect("queued");
    let wake = broker.take_wait_ready("wait-1").expect("wake delivered");
    let wake_value: serde_json::Value = serde_json::from_str(&wake).expect("wake JSON");
    assert_eq!(wake_value["cursor"], "1");
}

#[test]
fn exact_capture_replay_never_wakes() {
    let (mut broker, generation) = discovered_broker();
    let inner = inner_report(&[], true, false, "");
    let envelope = capture(ADAPTER, &generation, 1, 1, &inner);
    let first = broker.dispatch_capture(&envelope).expect("accepted");
    // Park at the current epoch (no pending work, no epoch advance).
    assert_eq!(
        broker
            .wait_immediate(ADAPTER, &generation, 0)
            .expect("binds"),
        None
    );
    noop_park(&mut broker, "wait-replay", 0);
    let replayed = broker.dispatch_capture(&envelope).expect("replays");
    assert_eq!(replayed, first, "exact redelivery replays byte-identically");
    assert_eq!(broker.waiter_nonce(), Some("wait-replay"));
    assert_eq!(broker.take_wait_ready("wait-replay"), None);
}

#[test]
fn newer_waiter_supersedes_the_parked_one() {
    let (mut broker, generation) = discovered_broker();
    assert_eq!(
        broker
            .wait_immediate(ADAPTER, &generation, 0)
            .expect("parks"),
        None
    );
    noop_park(&mut broker, "wait-old", 0);
    noop_park(&mut broker, "wait-new", 0);
    assert_eq!(broker.waiter_nonce(), Some("wait-new"));
    assert_eq!(broker.take_wait_ready("wait-old"), None);
    let superseded = broker.wait_superseded_body();
    let value: serde_json::Value = serde_json::from_str(&superseded).expect("superseded JSON");
    assert_eq!(value["outcome"], "superseded");
    assert_eq!(value["gen"], serde_json::Value::String(generation));
}

#[test]
fn burst_commands_wake_capture_by_capture() {
    let (mut broker, generation) = discovered_broker();
    for client_cmd in ["1", "2", "3"] {
        broker
            .queue_command(
                SENDER_A,
                &queue_req(
                    &generation,
                    "panel-1",
                    client_cmd,
                    select_numbered_command(),
                ),
            )
            .expect("queued");
    }
    // One immediate wake covers the whole burst at the current epoch.
    let immediate = broker
        .wait_immediate(ADAPTER, &generation, 0)
        .expect("binds")
        .expect("immediate wake");
    let value: serde_json::Value = serde_json::from_str(&immediate).expect("wake JSON");
    assert_eq!(value["cursor"], "3");
    // Park at the delivered cursor; the first draining capture settles the
    // whole batch at once, leaving nothing pending so no tail wake fires.
    let inner = inner_report(&[], true, false, "");
    assert_eq!(
        broker
            .wait_immediate(ADAPTER, &generation, 3)
            .expect("binds"),
        None
    );
    noop_park(&mut broker, "wait-burst", 3);
    broker
        .dispatch_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
        .expect("drains all");
    assert_eq!(broker.take_wait_ready("wait-burst"), None);
    // One capture settles all three commands.
    for client_cmd in ["1", "2", "3"] {
        let settled = parse(
            &broker
                .take_result(SENDER_A, &take_req(&generation, "panel-1", client_cmd))
                .expect("in-band"),
        );
        assert_eq!(settled["outcome"], "ready");
    }
    // Nothing pending, so a waiter at the delivered cursor parks; the next
    // capture drains nothing and delivers no spurious wake.
    assert_eq!(
        broker
            .wait_immediate(ADAPTER, &generation, 3)
            .expect("binds"),
        None
    );
    noop_park(&mut broker, "wait-tail", 3);
    broker
        .dispatch_capture(&capture(ADAPTER, &generation, 2, 2, &inner))
        .expect("drains none");
    assert_eq!(broker.take_wait_ready("wait-tail"), None);
    // A newly queued command wakes the parked waiter.
    broker
        .queue_command(
            SENDER_A,
            &queue_req(&generation, "panel-1", "4", select_numbered_command()),
        )
        .expect("queued");
    assert!(
        broker
            .wait_immediate(ADAPTER, &generation, 3)
            .expect("binds")
            .is_some(),
        "new command wakes"
    );
}

#[test]
fn lifetime_rotation_drops_the_waiter_and_resets_the_epoch() {
    let (mut broker, generation) = discovered_broker();
    // Park while idle, then queue: the waiter wakes at the first epoch.
    assert_eq!(
        broker
            .wait_immediate(ADAPTER, &generation, 0)
            .expect("parks"),
        None
    );
    noop_park(&mut broker, "wait-1", 0);
    broker
        .queue_command(
            SENDER_A,
            &queue_req(&generation, "panel-1", "1", select_numbered_command()),
        )
        .expect("queued");
    let wake = broker.take_wait_ready("wait-1").expect("wake delivered");
    let wake_value: serde_json::Value = serde_json::from_str(&wake).expect("wake JSON");
    assert_eq!(wake_value["cursor"], "1");
    // Re-park at the delivered cursor; rotation drops the waiter and
    // resets the epoch under a fresh generation.
    assert_eq!(
        broker
            .wait_immediate(ADAPTER, &generation, 1)
            .expect("binds"),
        None
    );
    noop_park(&mut broker, "wait-2", 1);
    let rotated: serde_json::Value = serde_json::from_str(&handshake_discover_broker(
        &mut broker,
        "lifetime-b",
        "req-1",
    ))
    .expect("bootstrap");
    let fresh_generation = rotated["gen"].as_str().expect("gen").to_owned();
    assert_ne!(fresh_generation, generation);
    assert_eq!(broker.waiter_nonce(), None, "rotation drops the waiter");
    // The old cursor is past the reset epoch: no phantom wake, just park.
    assert_eq!(
        broker
            .wait_immediate("lifetime-b", &fresh_generation, 1)
            .expect("binds"),
        None
    );
    assert!(parse_wait_request(&wait_req(&generation, ADAPTER, "wait-1", "0")).is_ok());
}

#[test]
fn rotation_wakes_the_displaced_waiter_with_mismatch() {
    let (mut broker, generation) = discovered_broker();
    assert_eq!(
        broker
            .wait_immediate(ADAPTER, &generation, 0)
            .expect("parks"),
        None
    );
    noop_park(&mut broker, "wait-1", 0);
    // A new producer lifetime rotates the broker: the displaced waiter
    // wakes immediately with generation-mismatch against the fresh
    // generation instead of sleeping out its lease (and never superseded:
    // a stale generation answers mismatch).
    let rotated: serde_json::Value = serde_json::from_str(&handshake_discover_broker(
        &mut broker,
        "lifetime-b",
        "req-1",
    ))
    .expect("bootstrap");
    let fresh = rotated["gen"].as_str().expect("gen").to_owned();
    assert_ne!(fresh, generation);
    assert_eq!(broker.waiter_nonce(), None);
    let displaced = broker
        .take_wait_ready("wait-1")
        .expect("displaced waiter wakes");
    let value: serde_json::Value = serde_json::from_str(&displaced).expect("mismatch JSON");
    assert_eq!(value["outcome"], "rejected");
    assert_eq!(value["kind"], "generation-mismatch");
    assert_eq!(value["gen"], serde_json::Value::String(fresh.clone()));
    // The old generation stays mismatched (never superseded) after rotation.
    let stale = broker
        .wait_immediate(ADAPTER, &generation, 0)
        .expect_err("rotated generation mismatches");
    let stale_value: serde_json::Value = serde_json::from_str(&stale).expect("mismatch JSON");
    assert_eq!(stale_value["kind"], "generation-mismatch");
    assert_eq!(stale_value["gen"], serde_json::Value::String(fresh));
}

#[test]
fn park_clears_a_stale_ready_for_another_nonce() {
    let (mut broker, generation) = discovered_broker();
    assert_eq!(
        broker
            .wait_immediate(ADAPTER, &generation, 0)
            .expect("parks"),
        None
    );
    noop_park(&mut broker, "wait-orphan", 0);
    broker
        .queue_command(
            SENDER_A,
            &queue_req(&generation, "panel-1", "1", select_numbered_command()),
        )
        .expect("queued");
    assert!(broker.take_wait_ready("wait-orphan").is_some());
    // Re-parking under a new nonce drops the orphaned ready: the single
    // bounded slot never wedges on an uncollected reply.
    assert_eq!(
        broker
            .wait_immediate(ADAPTER, &generation, 1)
            .expect("binds"),
        None
    );
    noop_park(&mut broker, "wait-live", 1);
    assert_eq!(broker.take_wait_ready("wait-orphan"), None);
    // The live waiter still wakes on the next queued work: no lost work
    // for the live slot after the orphaned ready was dropped.
    broker
        .queue_command(
            SENDER_A,
            &queue_req(&generation, "panel-1", "2", select_numbered_command()),
        )
        .expect("queued");
    let wake = broker
        .take_wait_ready("wait-live")
        .expect("live waiter wakes");
    let value: serde_json::Value = serde_json::from_str(&wake).expect("wake JSON");
    assert_eq!(value["outcome"], "wake");
    assert_eq!(value["cursor"], "2");
}

#[test]
fn expiry_and_collection_touch_only_the_owned_nonce() {
    let (mut broker, generation) = discovered_broker();
    assert_eq!(
        broker
            .wait_immediate(ADAPTER, &generation, 0)
            .expect("parks"),
        None
    );
    noop_park(&mut broker, "wait-owned", 0);
    broker
        .queue_command(
            SENDER_A,
            &queue_req(&generation, "panel-1", "1", select_numbered_command()),
        )
        .expect("queued");
    // A foreign expiry or collection touches nothing: the owned ready and
    // waiter survive intact.
    assert_eq!(broker.expire_wait("wait-foreign"), None);
    assert_eq!(broker.take_wait_ready("wait-foreign"), None);
    assert_eq!(broker.waiter_nonce(), None, "delivery cleared the slot");
    let wake = broker
        .take_wait_ready("wait-owned")
        .expect("owned ready survives");
    let value: serde_json::Value = serde_json::from_str(&wake).expect("wake JSON");
    assert_eq!(value["cursor"], "1");
}

#[test]
fn dropped_waiter_cannot_displace_a_newer_one() {
    let (mut broker, generation) = discovered_broker();
    assert_eq!(
        broker
            .wait_immediate(ADAPTER, &generation, 0)
            .expect("parks"),
        None
    );
    noop_park(&mut broker, "wait-old", 0);
    noop_park(&mut broker, "wait-new", 0);
    // The dropped old waiter cleans up only its own nonce: the newer slot
    // survives, and the next drain still wakes it (no lost work).
    assert_eq!(broker.expire_wait("wait-old"), None);
    assert_eq!(broker.take_wait_ready("wait-old"), None);
    assert_eq!(broker.waiter_nonce(), Some("wait-new"));
    broker
        .queue_command(
            SENDER_A,
            &queue_req(&generation, "panel-1", "1", select_numbered_command()),
        )
        .expect("queued");
    let wake = broker
        .take_wait_ready("wait-new")
        .expect("newer waiter wakes");
    let value: serde_json::Value = serde_json::from_str(&wake).expect("wake JSON");
    assert_eq!(value["outcome"], "wake");
    assert_eq!(value["cursor"], "1");
}

#[test]
fn raw_capture_rejects_before_drain_without_consuming_counters() {
    // Strict v4 lane: missing/mismatched/extra/duplicate window facts
    // reject before any command drain and before the observation sequence
    // advances, so a queued command stays pending and the next valid
    // capture still mints the unskipped revision. (Retired verdict keys
    // and wrong-typed values hold the identifiable row instead of
    // refusing; only the refusal shapes below belong here.)
    let (service, generation) = discovered_service();
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "1",
                "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
            ),
        )
        .expect("queued");
    let good = window_json("win-001", "[0,0,960,1040]", None);
    let mutate = |from: &str, to: &str| inner_report(&[good.replace(from, to)], true, false, "");
    let cases: Vec<(&str, String, &str)> = vec![
        ("missing", mutate("\"out\":\"DP-1\",", ""), "malformed"),
        (
            "bad-id",
            mutate("\"win\":\"win-001\"", "\"win\":\"has space\""),
            "unknown-value",
        ),
        (
            "bad-out-id",
            mutate("\"out\":\"DP-1\"", "\"out\":\"has space\""),
            "unknown-value",
        ),
        (
            "unknown-key",
            mutate("\"minimized\":false", "\"minimized\":false,\"bogus\":1"),
            "unknown-field",
        ),
    ];
    for (seq, (name, inner, kind)) in cases.into_iter().enumerate() {
        let seq = (seq as u64) + 1;
        let refused = parse(
            &service
                .evaluate_capture(&capture(ADAPTER, &generation, seq, seq, &inner))
                .expect("in-band"),
        );
        assert_eq!(refused["outcome"], "rejected", "{name}");
        assert_eq!(refused["kind"], kind, "{name}");
        assert_eq!(
            parse(
                &service
                    .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
                    .expect("in-band")
            )["outcome"],
            "pending",
            "{name} drains nothing"
        );
    }
    // Duplicate native identities refuse with the core duplicate vocabulary.
    let dup_inner = inner_report(
        &[
            window_json("win-001", "[0,0,960,1040]", None),
            window_json("win-001", "[0,0,960,1040]", None),
        ],
        true,
        false,
        "",
    );
    let dup = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 6, 6, &dup_inner))
            .expect("in-band"),
    );
    assert_eq!(dup["outcome"], "rejected");
    assert_eq!(dup["kind"], "snapshot-invalid");
    assert_eq!(dup["message"], "duplicate-window");
    // The next valid capture still mints the unskipped revision and drains.
    let accepted = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                7,
                7,
                &inner_report(&[good], true, false, ""),
            ))
            .expect("accepted"),
    );
    assert_eq!(accepted["rev"], "1", "no counter consumed by raw rejects");
    assert_eq!(
        parse(
            &service
                .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
                .expect("in-band")
        )["outcome"],
        "ready"
    );
}

#[test]
fn raw_rejection_replays_exactly_while_changed_source_refuses_reuse() {
    // A remembered v4 rejection replays byte-identically (never draining);
    // the same source with different bytes refuses as reused.
    let (service, generation) = discovered_service();
    let bad_inner = inner_report(
        &[window_json("has space", "[0,0,960,1040]", None)],
        true,
        false,
        "",
    );
    let envelope = capture(ADAPTER, &generation, 1, 1, &bad_inner);
    let first = service.evaluate_capture(&envelope).expect("in-band");
    assert_eq!(parse(&first)["kind"], "unknown-value");
    let replay = service.evaluate_capture(&envelope).expect("replay");
    assert_eq!(replay, first, "exact redelivery replays");
    let changed_inner = inner_report(
        &[window_json("win-002", "[0,0,960,1040]", None)],
        true,
        false,
        "",
    );
    let changed = capture_source(ADAPTER, &generation, &js_source(1), 1, 1, &changed_inner);
    let refused = parse(&service.evaluate_capture(&changed).expect("in-band"));
    assert_eq!(refused["outcome"], "rejected");
    assert_eq!(refused["kind"], "source-reused");
}

#[test]
fn v4_facts_project_fixed_minimized_overlay_and_safety() {
    // Producer-shaped v4 facts: native UUID desktop ids, sanitized frame
    // hints (equal nonzero pin, zero/sentinel bounds, settled minimum with
    // unbounded maximum), minimized retention, a fullscreen overlay, and a
    // homed non-normal non-dialog native kind. The core derives
    // float/fixed verdicts from the carried frame hints and owns explicit
    // overrides; the homed menu kind holds with no frame and no actuation
    // (only actual dialogs open the non-normal retained lane).
    let (service, generation) = discovered_service();
    let native = format!(
        "{{\"out\":\"DP-1\",\"order\":[\"{UUID_A}\",\"{UUID_B}\"],\"current\":\"{UUID_A}\",\"occupancy\":[{{\"native\":\"{UUID_A}\",\"count\":null}},{{\"native\":\"{UUID_B}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}}"
    );
    let fixed = window_json("win-fixed", "[0,0,408,308]", Some(UUID_A)).replace(
        "\"hints\":{\"minW\":null,\"minH\":null,\"maxW\":null,\"maxH\":null}",
        "\"hints\":{\"minW\":408,\"minH\":308,\"maxW\":408,\"maxH\":308}",
    );
    let sentinel = window_json("win-sentinel", "[0,0,200,200]", Some(UUID_A)).replace(
        "\"hints\":{\"minW\":null,\"minH\":null,\"maxW\":null,\"maxH\":null}",
        "\"hints\":{\"minW\":0,\"minH\":0,\"maxW\":16777215,\"maxH\":16777215}",
    );
    let unbounded = window_json("win-unbounded", "[0,0,200,200]", Some(UUID_A)).replace(
        "\"hints\":{\"minW\":null,\"minH\":null,\"maxW\":null,\"maxH\":null}",
        "\"hints\":{\"minW\":176,\"minH\":150,\"maxW\":2147483647,\"maxH\":2147483647}",
    );
    let minimized = window_json("win-min", "[0,0,200,200]", Some(UUID_B))
        .replace("\"minimized\":false", "\"minimized\":true");
    let overlay = window_json("win-full", "[0,0,1920,1080]", Some(UUID_B))
        .replace("\"fullscreen\":false", "\"fullscreen\":true");
    let menu = window_json("win-menu", "[0,0,200,200]", Some(UUID_B))
        .replace("\"type\":\"normal\"", "\"type\":\"menu\"");
    // The fullscreen member rides a non-current desktop: the overlay is
    // retained there while the current scope stays controlled.
    let inner = inner_report(
        &[fixed, sentinel, unbounded, minimized, overlay, menu],
        true,
        true,
        &native,
    );
    let reply = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
            .expect("accepted"),
    );
    assert_eq!(reply["ready"], true);
    let windows = reply["windows"].as_array().expect("windows");
    assert_eq!(windows.len(), 6, "homed menu holds as a row, rest project");
    let row = |id: &str| {
        windows
            .iter()
            .find(|w| w["win"] == id)
            .unwrap_or_else(|| panic!("projected row {id}"))
            .clone()
    };
    // A homed non-dialog native kind holds its row with no frame and no
    // actuation: geometry and membership stay held, no frame or clear
    // write rides, no state write is desired, yet the row homes on its
    // native desktop (never confused with an unknown home). The probe
    // rides the non-current desktop so the current scope still lays out
    // the float and hint rows below: a held kind holds its own scope.
    let menu_row = row("win-menu");
    assert_eq!(menu_row["ws"], "ws-2", "held kind keeps its home");
    assert!(menu_row["frame"].is_null(), "held kind takes no frame");
    assert!(menu_row["alloc"].is_null(), "held kind takes no allocation");
    assert_eq!(menu_row["frame_auth"], "hold", "held kind geometry holds");
    assert_eq!(
        menu_row["member_auth"], "hold",
        "held kind membership holds"
    );
    assert_eq!(menu_row["frame_op"], "", "held kind writes no frame");
    assert!(
        menu_row.get("clear_op").is_none(),
        "held kind binds no clear"
    );
    assert!(
        menu_row["state"].as_array().expect("state").is_empty(),
        "held kind desires no state write"
    );
    // Equal nonzero frame pin floats automatically.
    let fixed_row = row("win-fixed");
    assert_eq!(fixed_row["floating"], true);
    // Zero/sentinel hints ride for core-side sanitize without floating.
    assert_eq!(row("win-sentinel")["floating"], false);
    // Ordinary resizable client with a settled minimum and an unbounded
    // maximum stays an ordinary tiled client: no automatic float, and the
    // engine still allocates it a frame.
    let unbounded_row = row("win-unbounded");
    assert_eq!(unbounded_row["floating"], false);
    assert!(
        !unbounded_row["alloc"].is_null(),
        "ordinary client keeps its allocation"
    );
    // Minimized facts are retained on their native home, never excluded
    // by the safety predicate.
    let min_row = row("win-min");
    assert_eq!(min_row["ws"], "ws-2");
    // Overlays ride truthfully on their native home; the retired pause
    // lane carries nothing (no any-fullscreen-game heuristic): the v4
    // ingress has no `paused` key even with a fullscreen member present.
    let full_row = row("win-full");
    assert_eq!(full_row["ws"], "ws-2");
    let inner_value: serde_json::Value = serde_json::from_str(&inner).expect("inner parses");
    assert!(
        inner_value["presentation"].get("paused").is_none(),
        "no retired pause lane in v4 ingress"
    );
    assert_eq!(inner_value["presentation"]["fullscreen"], false);
    assert!(
        reply["presentation"].get("paused").is_none(),
        "no inferred pause in the projection"
    );
}

#[test]
fn v4_intent_records_restore_explicit_float_and_tile_override() {
    // Core-owned opaque intent returns in the first admissible report
    // (preadmission import, never adapter verdict lanes): an explicit
    // float floats a plain window and an explicit tile override
    // suppresses a fixed pin's automatic float. The opaque data strings
    // apply as retained explicit classifications; no verdict lane leaks
    // into the reply.
    let (service, generation) = discovered_service();
    let native = format!(
        "{{\"out\":\"DP-1\",\"order\":[\"{UUID_A}\"],\"current\":\"{UUID_A}\",\
          \"occupancy\":[{{\"native\":\"{UUID_A}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}}"
    );
    let fixed = window_json("win-fixed", "[0,0,400,300]", Some(UUID_A)).replace(
        "\"hints\":{\"minW\":null,\"minH\":null,\"maxW\":null,\"maxH\":null}",
        "\"hints\":{\"minW\":400,\"minH\":300,\"maxW\":400,\"maxH\":300}",
    );
    let plain = window_json("win-plain", "[0,0,400,300]", Some(UUID_A));
    let inner = inner_report(&[fixed, plain], true, true, &native).replace(
        "\"intentRecords\":[]",
        "\"intentRecords\":[\
          {\"win\":\"win-plain\",\"data\":\"{\\\"v\\\":1,\\\"float\\\":true,\\\"stickyPrior\\\":null}\"},\
          {\"win\":\"win-fixed\",\"data\":\"{\\\"v\\\":1,\\\"float\\\":false,\\\"stickyPrior\\\":null}\"}]",
    );
    let reply = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
            .expect("accepted"),
    );
    let windows = reply["windows"].as_array().expect("windows");
    let row = |id: &str| {
        windows
            .iter()
            .find(|w| w["win"] == id)
            .unwrap_or_else(|| panic!("projected row {id}"))
            .clone()
    };
    assert_eq!(row("win-plain")["floating"], true, "intent floats");
    let fixed_row = row("win-fixed");
    assert_eq!(fixed_row["floating"], false, "tile override suppresses");
}

/// N6 born-clear journey over the genuine v4 wire: producer-shaped v4 window
/// facts (normalized frame/hints, nativeWs, boolean states) -> broker
/// stamping/sequencing -> core `WorldEngine` -> `clear_op` desires ->
/// simulated native actuation as v4 `clearAttempts` -> core settlement.
/// Lifecycle rides the explicit v4 lanes: closes ride top-level `closed`
/// ids, unmanaged rides `managed:false` facts. The retired raw `deleted`
/// mapping stays adapter-side: no `deleted` key ever rides this wire.
/// Birth-clear opts in through the handshake `birthClear` capability and
/// the genuine `bornMaximized` settings short key, never through inner
/// keys. UUID native desktop ids and opaque window ids throughout.
const BORN_WIN_A: &str = "550e8400-e29b-41d4-a716-4466554400a1";
const BORN_WIN_B: &str = "550e8400-e29b-41d4-a716-4466554400a2";
const BORN_WIN_C: &str = "550e8400-e29b-41d4-a716-4466554400a3";

/// v4 connection handshake carrying the birth-clear capability. Mirrors
/// `handshake_req` exactly except `birthClear:true`: the born lane mints
/// only when the producer declares it.
fn handshake_req_birth(adapter: &str, req: &str) -> String {
    format!(
        "{{\"type\":\"handshake\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"{req}\",\
          \"applicationIdentity\":{{\"appId\":null,\"executable\":\"fixture-actuator\",\
          \"processId\":\"pid-own-1\"}},\
          \"capabilities\":{{\"hostOwned\":true,\"equalCount\":false,\"sharedNativeRoster\":false,\"birthClear\":true,\
          \"nativeSelectorScope\":\"per-output\",\"windowSuppression\":false,\
          \"maximize\":true,\"fullscreen\":true,\"nativeSticky\":true,\"above\":false,\
          \"warp\":false,\"tiledFloatTransfer\":false,\"unavailableFacts\":[],\"detachedFullscreenView\":false,\"nonOverlayPager\":false,\"nativeDynamicRoster\":false,\"stateNeutralSuppression\":false,\"levelTriggeredVisibility\":false,\"clearFocus\":false,\"attachedModalDialogs\":false}}}}"
    )
}

/// v4 settings carrying the genuine `bornMaximized` short key with a
/// caller-chosen mode and settings revision. Mirrors `settings_req`
/// exactly except the mode.
fn settings_req_born(adapter: &str, generation: &str, req: &str, mode: &str, rev: &str) -> String {
    format!(
        "{{\"type\":\"settings\",\"v\":4,\"adapter\":\"{adapter}\",\
          \"gen\":\"{generation}\",\"req\":\"{req}\",\"rev\":\"{rev}\",\
          \"values\":{{\"mode\":\"per-output-local\",\"gap\":8,\"outer\":8,\
          \"bornMaximized\":\"{mode}\"}}}}"
    )
}

/// Fresh service with a birth-clear-capable actuator binding under the
/// given `bornMaximized` mode. Returns the service plus its serving
/// generation.
fn discovered_born_service_with_mode(mode: &str) -> (WorldService, String) {
    let service = WorldService::new();
    let discovery = parse(
        &service
            .discover(&handshake_req_birth(ADAPTER, "req-born-0"))
            .expect("handshake routes"),
    );
    assert_eq!(discovery["ready"], false);
    let generation = discovery["gen"].as_str().expect("gen").to_owned();
    assert!(!generation.is_empty());
    let settings = parse(
        &service
            .discover(&settings_req_born(
                ADAPTER,
                &generation,
                "settings-born-0",
                mode,
                "1",
            ))
            .expect("settings routes"),
    );
    assert_eq!(settings["status"], "accepted");
    (service, generation)
}

/// Fresh birth-clear service under the default `tile-on-launch` mode.
fn discovered_born_service() -> (WorldService, String) {
    discovered_born_service_with_mode("tile-on-launch")
}

/// Genuine v4 maximized birth fact: normalized frame, null hints for an
/// ordinary resizable client, native desktop home, maximized boolean set.
/// Mirrors `window_json` exactly (never raw geometry enums).
fn born_maximized_fact(win: &str, native_ws: &str) -> String {
    window_json(win, "[0,0,1920,1040]", Some(native_ws))
        .replace("\"maximized\":false", "\"maximized\":true")
}

/// Genuine v4 restored (unmaximized) fact for the same lifetime.
fn born_restored_fact(win: &str, native_ws: &str) -> String {
    window_json(win, "[100,100,960,500]", Some(native_ws))
}

/// Genuine v4 fullscreen birth fact.
fn born_fullscreen_fact(win: &str, native_ws: &str) -> String {
    window_json(win, "[0,0,1920,1080]", Some(native_ws))
        .replace("\"fullscreen\":false", "\"fullscreen\":true")
}

/// Genuine v4 fixed-size maximized fact: the equal nonzero hint pin floats
/// it automatically with no clear.
fn born_fixed_maximized_fact(win: &str, native_ws: &str) -> String {
    window_json(win, "[0,0,408,308]", Some(native_ws))
        .replace("\"maximized\":false", "\"maximized\":true")
        .replace(
            "\"hints\":{\"minW\":null,\"minH\":null,\"maxW\":null,\"maxH\":null}",
            "\"hints\":{\"minW\":408,\"minH\":308,\"maxW\":408,\"maxH\":308}",
        )
}

/// Genuine v4 unmanaged fact: application-handled, absent from projection
/// without any close verdict.
fn born_unmanaged_fact(win: &str, native_ws: &str) -> String {
    window_json(win, "[0,0,1920,1040]", Some(native_ws))
        .replace("\"managed\":true", "\"managed\":false")
}

fn born_native_order() -> String {
    format!(
        "{{\"out\":\"DP-1\",\"order\":[\"{UUID_A}\",\"{UUID_B}\"],\"current\":\"{UUID_A}\",\"occupancy\":[{{\"native\":\"{UUID_A}\",\"count\":null}},{{\"native\":\"{UUID_B}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}}"
    )
}

/// Inject a genuine v4 `clearAttempts` lane (the mechanical maximize-clear
/// write/proof facts: `{op,win,setter,pre,post,attemptMs}` with a
/// decimal-string clock stamp) into a built inner report ahead of the
/// required `intentRecords` lane.
fn with_clear_attempts(inner: &str, attempts: &str) -> String {
    inner.replace(
        "\"propertyAttempts\":[]",
        &format!("\"propertyAttempts\":[{attempts}]"),
    )
}

fn clear_attempt(rev: &str, win: &str, setter: &str, pre: bool, post: Option<bool>) -> String {
    let post_json = post.map_or("null".to_owned(), |v| v.to_string());
    format!(
        "{{\"kind\":\"state\",\"win\":\"{win}\",\"property\":\"maximized\",\"target\":false,\
          \"rev\":\"{rev}\",\"disposition\":{{\"kind\":\"called\",\"setter\":\"{setter}\"}},\
          \"pre\":{pre},\"post\":{post_json},\"attemptMs\":\"0\"}}"
    )
}

/// Inject explicit `closed` ids into a built inner report (the event-gated
/// explicit-close lane the producer carries alongside raw rows).
fn with_closed(inner: &str, ids: &[&str]) -> String {
    let list = ids
        .iter()
        .map(|id| format!("\"{id}\""))
        .collect::<Vec<_>>()
        .join(",");
    inner.replace("\"closed\":[]", &format!("\"closed\":[{list}]"))
}

/// Assert no born-clear token rides any projected row: the lifecycle
/// boundary authorizes no `op-born-*` desire.
fn assert_no_born_clear(reply: &serde_json::Value, context: &str) {
    for row in reply["windows"].as_array().expect("windows") {
        let has_born = row["state"].as_array().is_some_and(|targets| {
            targets.iter().any(|t| {
                t["property"] == "maximized"
                    && t["value"] == false
                    && t["auth"] == "controlled"
                    && t["automaticClear"] == true
                    && t["cmdSeq"].is_null()
            })
        });
        assert!(!has_born, "{context}: no born clear authorized");
    }
}

fn reply_row(reply: &serde_json::Value, win: &str) -> serde_json::Value {
    reply["windows"]
        .as_array()
        .expect("windows")
        .iter()
        .find(|w| w["win"] == win)
        .unwrap_or_else(|| panic!("reply row {win}: {}", reply["windows"]))
        .clone()
}

fn controlled_auto_clear_rev<'a>(reply: &'a serde_json::Value, win: &str) -> Option<&'a str> {
    let row = reply_row(reply, win);
    let has_controlled_clear = row["state"].as_array().is_some_and(|targets| {
        targets.iter().any(|t| {
            t["property"] == "maximized"
                && t["value"] == false
                && t["auth"] == "controlled"
                && t["automaticClear"] == true
        })
    });
    has_controlled_clear.then(|| reply["rev"].as_str().expect("rev string"))
}

/// Maximized, non-fixed birth facts: full-work-area frame, ordinary
/// resizable null hints, native desktop home, maximized boolean set.
fn born_maximized_row(win: &str, desktop: &str) -> String {
    born_maximized_fact(win, desktop)
}

fn born_restored_row(win: &str, desktop: &str) -> String {
    born_restored_fact(win, desktop)
}

#[test]
fn born_startup_maximized_survivor_keeps_overlay_and_later_born_clears() {
    let (service, generation) = discovered_born_service();
    let native = born_native_order();
    let startup = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                1,
                1,
                &inner_report_birth(
                    &[born_maximized_row(BORN_WIN_A, UUID_A)],
                    true,
                    true,
                    &native,
                ),
            ))
            .expect("accepted"),
    );
    assert_eq!(startup["ready"], true);
    assert_eq!(controlled_auto_clear_rev(&startup, BORN_WIN_A), None);
    let startup_row = reply_row(&startup, BORN_WIN_A);
    assert!(
        !startup_row["alloc"].is_null(),
        "startup survivor reserves slot"
    );
    assert_eq!(startup_row["frame_auth"], "controlled");
    assert_eq!(startup_row["member_auth"], "controlled");
    let later = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                2,
                2,
                &inner_report_birth(
                    &[
                        born_maximized_row(BORN_WIN_A, UUID_A),
                        born_maximized_row(BORN_WIN_B, UUID_A),
                    ],
                    true,
                    true,
                    &native,
                ),
            ))
            .expect("accepted"),
    );
    assert_eq!(controlled_auto_clear_rev(&later, BORN_WIN_A), None);
    let rev_b = controlled_auto_clear_rev(&later, BORN_WIN_B);
    assert!(rev_b.is_some(), "later born clears once, got {rev_b:?}");
}

#[test]
fn born_maximized_cohort_clears_and_settles_through_broker() {
    // Same-desktop maximized cohort: after the empty startup baseline,
    // the next complete captured-shaped report binds both births through
    // the broker/core lane, the reply rides both one-shot `clear_op`
    // tokens with no geometry while held, and correlated accepted attempts
    // plus restored facts settle both with no re-mint.
    let (service, generation) = discovered_born_service();
    let native = born_native_order();
    let baseline = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                1,
                1,
                &inner_report_birth(&[], true, true, &native),
            ))
            .expect("accepted"),
    );
    assert_eq!(baseline["ready"], true);
    let first_inner = inner_report_birth(
        &[
            born_maximized_row(BORN_WIN_A, UUID_A),
            born_maximized_row(BORN_WIN_B, UUID_A),
        ],
        true,
        true,
        &native,
    );
    let first = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &first_inner))
            .expect("accepted"),
    );
    assert_eq!(first["ready"], true);
    let opa = controlled_auto_clear_rev(&first, BORN_WIN_A).expect("born state rev present for A");
    let opb = controlled_auto_clear_rev(&first, BORN_WIN_B).expect("born state rev present for B");
    assert_eq!(opa, first["rev"].as_str().expect("rev"));
    assert_eq!(opb, first["rev"].as_str().expect("rev"));
    for win in [BORN_WIN_A, BORN_WIN_B] {
        let row = reply_row(&first, win);
        assert!(row["alloc"].is_null(), "{win}: no geometry while held");
        assert_eq!(row["frame_auth"], "hold", "{win}: frame stays held");
        assert_eq!(row["member_auth"], "hold", "{win}: membership stays held");
        assert_eq!(row["frame_op"], "", "{win}: no frame write rides");
        assert!(row.get("clear_op").is_none(), "{win}: clear_op retired");
    }
    let ws = reply_row(&first, BORN_WIN_A)["ws"]
        .as_str()
        .expect("ws")
        .to_owned();
    let scope = first["scopes"]
        .as_array()
        .expect("scopes")
        .iter()
        .find(|s| s["scope"]["out"] == "DP-1" && s["scope"]["ws"] == ws.as_str())
        .unwrap_or_else(|| panic!("cohort scope: {}", first["scopes"]))
        .clone();
    assert_eq!(scope["auth"], "hold", "cohort geometry hold stands");
    // Simulated native actuation: both clears dispatch, then restored facts
    // plus the correlated v4 attempts ride the next capture.
    let second_inner = with_clear_attempts(
        &inner_report_birth(
            &[
                born_restored_row(BORN_WIN_A, UUID_A),
                born_restored_row(BORN_WIN_B, UUID_A),
            ],
            true,
            true,
            &native,
        ),
        &format!(
            "{},{}",
            clear_attempt(opa, BORN_WIN_A, "accepted", true, Some(false)),
            clear_attempt(opb, BORN_WIN_B, "accepted", true, Some(false)),
        ),
    );
    let second = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 3, 3, &second_inner))
            .expect("accepted"),
    );
    assert_eq!(
        controlled_auto_clear_rev(&second, BORN_WIN_A),
        None,
        "proof retires a"
    );
    assert_eq!(
        controlled_auto_clear_rev(&second, BORN_WIN_B),
        None,
        "proof retires b"
    );
    let scope = second["scopes"]
        .as_array()
        .expect("scopes")
        .iter()
        .find(|s| s["scope"]["kind"] == "output" && s["scope"]["out"] == "DP-1")
        .unwrap_or_else(|| panic!("converged scope: {}", second["scopes"]))
        .clone();
    assert_eq!(scope["auth"], "controlled", "proven frames converge");
    for win in [BORN_WIN_A, BORN_WIN_B] {
        assert!(
            !reply_row(&second, win)["alloc"].is_null(),
            "{win}: allocation resumes after the clear lands"
        );
    }
    // A further unchanged report never re-mints: at-most-once holds.
    let third = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 4, 4, &second_inner))
            .expect("accepted"),
    );
    assert_eq!(controlled_auto_clear_rev(&third, BORN_WIN_A), None);
    assert_eq!(controlled_auto_clear_rev(&third, BORN_WIN_B), None);
}

#[test]
fn born_fullscreen_first_exit_clears_under_both_modes() {
    // Fullscreen birth holds slotless with no clear; its first exit to
    // maximized binds the held-exit lane under tile-on-launch and under
    // keep-maximized-overlay, then an accepted attempt plus restored facts
    // retires it.
    for mode in ["tile-on-launch", "keep-maximized-overlay"] {
        let (service, generation) = discovered_born_service_with_mode(mode);
        let native = born_native_order();
        let birth = born_fullscreen_fact(BORN_WIN_C, UUID_A);
        let birth_inner = inner_report_birth(&[birth], true, true, &native);
        let birth_reply = parse(
            &service
                .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &birth_inner))
                .expect("accepted"),
        );
        assert_eq!(
            controlled_auto_clear_rev(&birth_reply, BORN_WIN_C),
            None,
            "{mode}: fullscreen birth never clears"
        );
        let exit_inner = inner_report_birth(
            &[born_maximized_row(BORN_WIN_C, UUID_A)],
            true,
            true,
            &native,
        );
        let exit_reply = parse(
            &service
                .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &exit_inner))
                .expect("accepted"),
        );
        let op = controlled_auto_clear_rev(&exit_reply, BORN_WIN_C)
            .unwrap_or_else(|| panic!("{mode}: held exit binds"));
        let settled_inner = with_clear_attempts(
            &inner_report_birth(
                &[born_restored_row(BORN_WIN_C, UUID_A)],
                true,
                true,
                &native,
            ),
            &clear_attempt(op, BORN_WIN_C, "accepted", true, Some(false)),
        );
        let settled = parse(
            &service
                .evaluate_capture(&capture(ADAPTER, &generation, 3, 3, &settled_inner))
                .expect("accepted"),
        );
        assert_eq!(
            controlled_auto_clear_rev(&settled, BORN_WIN_C),
            None,
            "{mode}: exit retires"
        );
    }
}

#[test]
fn born_fixed_birth_and_fixed_exit_float_without_clear() {
    // Fixed-size maximized birth floats beneath its overlay with no clear;
    // a held fullscreen birth whose exit still carries fixed hints floats
    // automatic with no clear, consuming the hold.
    let (service, generation) = discovered_born_service();
    let native = born_native_order();
    let fixed_birth = born_fixed_maximized_fact(BORN_WIN_A, UUID_A);
    let reply = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                1,
                1,
                &inner_report_birth(&[fixed_birth], true, true, &native),
            ))
            .expect("accepted"),
    );
    let row = reply_row(&reply, BORN_WIN_A);
    assert_eq!(row["floating"], true, "fixed birth floats");
    assert_eq!(
        controlled_auto_clear_rev(&reply, BORN_WIN_A),
        None,
        "fixed birth never clears"
    );
    // Fullscreen birth, then a fixed exit: no clear, hold consumed.
    let (service, generation) = discovered_born_service();
    let birth = born_fullscreen_fact(BORN_WIN_B, UUID_A);
    service
        .evaluate_capture(&capture(
            ADAPTER,
            &generation,
            1,
            1,
            &inner_report_birth(&[birth], true, true, &native),
        ))
        .expect("accepted");
    let fixed_exit = born_fixed_maximized_fact(BORN_WIN_B, UUID_A);
    let exit_reply = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                2,
                2,
                &inner_report_birth(&[fixed_exit], true, true, &native),
            ))
            .expect("accepted"),
    );
    let row = reply_row(&exit_reply, BORN_WIN_B);
    assert_eq!(row["floating"], true, "fixed exit floats automatic");
    assert_eq!(
        controlled_auto_clear_rev(&exit_reply, BORN_WIN_B),
        None,
        "fixed exit never clears"
    );
}

#[test]
fn born_keep_overlay_skips_birth_but_latches_per_lifetime() {
    // Under keep-maximized-overlay a tiled-first born maximized window keeps
    // its overlay with no clear, and a later flip to tile-on-launch never
    // reclears the latched lifetime. The mode rides the genuine settings
    // short key; the flip re-discovers settings on the same lifetime.
    let (service, generation) = discovered_born_service_with_mode("keep-maximized-overlay");
    let native = born_native_order();
    let kept_inner = inner_report_birth(
        &[born_maximized_row(BORN_WIN_A, UUID_A)],
        true,
        true,
        &native,
    );
    let kept = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &kept_inner))
            .expect("accepted"),
    );
    assert!(
        reply_row(&kept, BORN_WIN_A).get("win").is_some(),
        "kept birth keeps its row"
    );
    assert_eq!(
        controlled_auto_clear_rev(&kept, BORN_WIN_A),
        None,
        "keep mode never clears births"
    );
    // Flip the genuine setting back to tile-on-launch on the same
    // lifetime: the latched lifetime never reclears.
    let flipped_settings = parse(
        &service
            .discover(&settings_req_born(
                ADAPTER,
                &generation,
                "settings-born-1",
                "tile-on-launch",
                "2",
            ))
            .expect("settings routes"),
    );
    assert_eq!(flipped_settings["status"], "accepted");
    let flipped = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                2,
                2,
                &inner_report_birth(
                    &[born_maximized_row(BORN_WIN_A, UUID_A)],
                    true,
                    true,
                    &native,
                ),
            ))
            .expect("accepted"),
    );
    assert_eq!(
        controlled_auto_clear_rev(&flipped, BORN_WIN_A),
        None,
        "latched lifetime never reclears after the mode flips"
    );
}

#[test]
fn born_async_accepted_then_later_read_settles_without_reactuation() {
    // Setter acceptance is never synchronous completion: the binding holds
    // while the window still reads maximized, then retires when later
    // readable facts prove the async clear landed. The pending attempt never
    // re-actuates: the follow-up carries no desire.
    let (service, generation) = discovered_born_service();
    let native = born_native_order();
    service
        .evaluate_capture(&capture(
            ADAPTER,
            &generation,
            1,
            1,
            &inner_report_birth(&[], true, true, &native),
        ))
        .expect("accepted");
    let first = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                2,
                2,
                &inner_report_birth(
                    &[born_maximized_row(BORN_WIN_A, UUID_A)],
                    true,
                    true,
                    &native,
                ),
            ))
            .expect("accepted"),
    );
    let op = controlled_auto_clear_rev(&first, BORN_WIN_A).expect("born state rev");
    // Accepted attempt, but the frame still reads maximized: hold, and the
    // spent operation withholds its desire on the follow-up.
    let second_inner = with_clear_attempts(
        &inner_report_birth(
            &[born_maximized_row(BORN_WIN_A, UUID_A)],
            true,
            true,
            &native,
        ),
        &clear_attempt(op, BORN_WIN_A, "accepted", true, Some(true)),
    );
    let second = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 3, 3, &second_inner))
            .expect("accepted"),
    );
    assert_eq!(
        controlled_auto_clear_rev(&second, BORN_WIN_A),
        None,
        "spent operation never re-actuates while maximized"
    );
    // Later readable restored facts retire the binding even though this
    // capture carries no new attempt: the staged pending attempt survives.
    let third = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                4,
                4,
                &inner_report_birth(
                    &[born_restored_row(BORN_WIN_A, UUID_A)],
                    true,
                    true,
                    &native,
                ),
            ))
            .expect("accepted"),
    );
    assert_eq!(controlled_auto_clear_rev(&third, BORN_WIN_A), None);
    assert!(
        !reply_row(&third, BORN_WIN_A)["alloc"].is_null(),
        "proven frames converge after the async clear lands"
    );
    // A re-maximized lifetime never re-mints: at-most-once holds.
    let fourth = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                5,
                5,
                &inner_report_birth(
                    &[born_maximized_row(BORN_WIN_A, UUID_A)],
                    true,
                    true,
                    &native,
                ),
            ))
            .expect("accepted"),
    );
    assert_eq!(
        controlled_auto_clear_rev(&fourth, BORN_WIN_A),
        None,
        "resolved lifetimes never re-clear"
    );
}

#[test]
fn born_refused_attempt_retires_without_retry() {
    // An explicit refusal with an unchanged readable maximized preimage
    // proves refusal: the binding retires and later maximized reports never
    // re-mint.
    let (service, generation) = discovered_born_service();
    let native = born_native_order();
    service
        .evaluate_capture(&capture(
            ADAPTER,
            &generation,
            1,
            1,
            &inner_report_birth(&[], true, true, &native),
        ))
        .expect("accepted");
    let first = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                2,
                2,
                &inner_report_birth(
                    &[born_maximized_row(BORN_WIN_A, UUID_A)],
                    true,
                    true,
                    &native,
                ),
            ))
            .expect("accepted"),
    );
    let op = controlled_auto_clear_rev(&first, BORN_WIN_A).expect("born state rev");
    let second_inner = with_clear_attempts(
        &inner_report_birth(
            &[born_maximized_row(BORN_WIN_A, UUID_A)],
            true,
            true,
            &native,
        ),
        &clear_attempt(op, BORN_WIN_A, "refused", true, Some(true)),
    );
    let second = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 3, 3, &second_inner))
            .expect("accepted"),
    );
    assert_eq!(controlled_auto_clear_rev(&second, BORN_WIN_A), None);
    let third = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                4,
                4,
                &inner_report_birth(
                    &[born_maximized_row(BORN_WIN_A, UUID_A)],
                    true,
                    true,
                    &native,
                ),
            ))
            .expect("accepted"),
    );
    assert_eq!(
        controlled_auto_clear_rev(&third, BORN_WIN_A),
        None,
        "refused never retries"
    );
}

#[test]
fn born_safety_boundary_holds_non_normal_kind_and_holds_minimized() {
    // The roster contract over genuine v4 facts: a homed non-dialog
    // native kind holds its row with no frame and no actuation (geometry
    // and membership held, no frame or clear write, no state write),
    // minimized facts retain with no clear. The held kind rides its
    // native home, never a missing home: classification safety, not
    // absent-home substitution. Lifecycle rides the explicit lanes:
    // closes ride `closed`, unmanaged rides `managed:false`; the
    // dedicated lifecycle tests below pin that boundary.
    let (service, generation) = discovered_born_service();
    let native = born_native_order();
    let menu = window_json(BORN_WIN_A, "[100,100,400,300]", Some(UUID_A))
        .replace("\"type\":\"normal\"", "\"type\":\"menu\"");
    let minimized = window_json(BORN_WIN_B, "[100,100,400,300]", Some(UUID_B))
        .replace("\"maximized\":false", "\"maximized\":true")
        .replace("\"minimized\":false", "\"minimized\":true");
    let reply = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                1,
                1,
                &inner_report_birth(&[menu, minimized], true, true, &native),
            ))
            .expect("accepted"),
    );
    let windows = reply["windows"].as_array().expect("windows");
    let menu_row = windows
        .iter()
        .find(|w| w["win"] == BORN_WIN_A)
        .unwrap_or_else(|| panic!("held kind keeps its row: {}", reply["windows"]))
        .clone();
    assert_eq!(menu_row["ws"], "ws-1", "held kind keeps its home");
    assert!(menu_row["frame"].is_null(), "held kind takes no frame");
    assert!(menu_row["alloc"].is_null(), "held kind takes no allocation");
    assert_eq!(menu_row["frame_auth"], "hold", "held kind geometry holds");
    assert_eq!(
        menu_row["member_auth"], "hold",
        "held kind membership holds"
    );
    assert_eq!(menu_row["frame_op"], "", "held kind writes no frame");
    assert!(
        menu_row.get("clear_op").is_none(),
        "held kind binds no clear"
    );
    assert!(
        menu_row["state"].as_array().expect("state").is_empty(),
        "held kind desires no state write"
    );
    assert_eq!(
        controlled_auto_clear_rev(&reply, BORN_WIN_B),
        None,
        "minimized proves no birth"
    );
}

#[test]
fn born_closed_closes_without_candidate_or_clear() {
    // Explicit close semantics over genuine v4 facts: an id on the
    // top-level `closed` lane (already gone, never a live fact) means
    // CLOSE. It never projects a row and mints no born clear; the close
    // retires through the existing roster machinery.
    let (service, generation) = discovered_born_service();
    let native = born_native_order();
    let inner = with_closed(&inner_report(&[], true, true, &native), &[BORN_WIN_C]);
    let reply = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
            .expect("accepted"),
    );
    assert_eq!(reply["ready"], true);
    let windows = reply["windows"].as_array().expect("windows");
    assert!(
        windows.iter().all(|w| w["win"] != BORN_WIN_C),
        "closed never a candidate: {}",
        reply["windows"]
    );
    assert_no_born_clear(&reply, "closed");
}

#[test]
fn born_unmanaged_absent_without_close_or_clear() {
    // Explicit lifecycle fact over genuine v4 facts: `managed:false`
    // (application-handled override-redirect: menus, tooltips, DnD icons)
    // means absent. The row never projects, mints no born clear, and
    // reports no close: unmanaged absence is NOT a membership-policy
    // verdict.
    let (service, generation) = discovered_born_service();
    let native = born_native_order();
    let row = born_unmanaged_fact(BORN_WIN_C, UUID_A);
    let reply = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                1,
                1,
                &inner_report_birth(&[row], true, true, &native),
            ))
            .expect("accepted"),
    );
    assert_eq!(reply["ready"], true);
    let windows = reply["windows"].as_array().expect("windows");
    assert!(
        windows.iter().all(|w| w["win"] != BORN_WIN_C),
        "unmanaged never projects: {}",
        reply["windows"]
    );
    assert_no_born_clear(&reply, "unmanaged");
}

#[test]
fn born_closed_overlaps_live_refuses_without_drain() {
    // A capture that reports the same id as both a live fact and an
    // explicit close refuses fail-closed (`closed-overlaps-live`): the
    // boundary never guesses absent or closed. The queued command stays
    // pending, and the next valid capture still mints the unskipped
    // revision.
    let (service, generation) = discovered_born_service();
    let native = born_native_order();
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "1",
                "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
            ),
        )
        .expect("queued");
    let inner = with_closed(
        &inner_report_birth(
            &[born_restored_row(BORN_WIN_C, UUID_A)],
            true,
            true,
            &native,
        ),
        &[BORN_WIN_C],
    );
    let refused = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
            .expect("in-band"),
    );
    assert_eq!(refused["outcome"], "rejected");
    assert_eq!(refused["kind"], "snapshot-invalid");
    assert_eq!(refused["message"], "closed-overlaps-live");
    assert_eq!(
        parse(
            &service
                .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
                .expect("in-band")
        )["outcome"],
        "pending",
        "overlapping close drains nothing"
    );
    let accepted = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                2,
                2,
                &inner_report_birth(
                    &[born_restored_row(BORN_WIN_C, UUID_A)],
                    true,
                    true,
                    &native,
                ),
            ))
            .expect("accepted"),
    );
    assert_eq!(
        accepted["rev"], "1",
        "no counter consumed by the overlap refusal"
    );
    assert_eq!(
        parse(
            &service
                .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
                .expect("in-band")
        )["outcome"],
        "ready"
    );
}

#[test]
fn born_closed_retires_roster_slot_for_re_admission() {
    // An admitted roster member that reports an explicit close leaves the
    // roster (no row, no clear), and the close prunes the born lifetime so
    // a later re-admission evaluates as a fresh lifetime that may clear
    // again.
    let (service, generation) = discovered_born_service();
    let native = born_native_order();
    let first = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                1,
                1,
                &inner_report_birth(
                    &[born_restored_row(BORN_WIN_A, UUID_A)],
                    true,
                    true,
                    &native,
                ),
            ))
            .expect("accepted"),
    );
    assert_eq!(
        controlled_auto_clear_rev(&first, BORN_WIN_A),
        None,
        "tiled admission clears nothing"
    );
    let tombstone = with_closed(&inner_report(&[], true, true, &native), &[BORN_WIN_A]);
    let second = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &tombstone))
            .expect("accepted"),
    );
    assert!(
        second["windows"]
            .as_array()
            .expect("windows")
            .iter()
            .all(|w| w["win"] != BORN_WIN_A),
        "closed roster member leaves: {}",
        second["windows"]
    );
    assert_no_born_clear(&second, "roster-close");
    // Re-admission after the close starts a fresh lifetime: a maximized
    // arrival binds a born clear again.
    let third = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                3,
                3,
                &inner_report_birth(
                    &[born_maximized_row(BORN_WIN_A, UUID_A)],
                    true,
                    true,
                    &native,
                ),
            ))
            .expect("accepted"),
    );
    assert!(
        controlled_auto_clear_rev(&third, BORN_WIN_A).is_some(),
        "retired slot re-admits as a fresh lifetime"
    );
}

#[test]
fn born_closed_authoritative_on_partial_inventory() {
    // An explicit close applies even when the inventory is partial: the
    // lifecycle fact never holds the scope waiting for geometry.
    let (service, generation) = discovered_born_service();
    let native = born_native_order();
    let inner = with_closed(&inner_report(&[], false, true, &native), &[BORN_WIN_C]);
    let reply = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
            .expect("accepted"),
    );
    assert!(
        reply["windows"]
            .as_array()
            .expect("windows")
            .iter()
            .all(|w| w["win"] != BORN_WIN_C),
        "partial-inventory close still applies: {}",
        reply["windows"]
    );
    assert_no_born_clear(&reply, "partial-close");
}

#[test]
fn born_duplicate_closed_refuses_without_drain() {
    // A doubled explicit close never double-applies: duplicate ids on the
    // `closed` lane refuse fail-closed (`duplicate-closed`), the queued
    // command stays pending, and the next valid capture still mints the
    // unskipped revision. (The retired raw lane merged the event-gated
    // explicit close with the native deleted row broker-side and accepted
    // once; the v4 producer carries each close exactly once and the
    // boundary refuses doubles instead of merging them.)
    let (service, generation) = discovered_born_service();
    let native = born_native_order();
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "1",
                "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
            ),
        )
        .expect("queued");
    let inner = with_closed(
        &inner_report(&[], true, true, &native),
        &[BORN_WIN_C, BORN_WIN_C],
    );
    let refused = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
            .expect("in-band"),
    );
    assert_eq!(refused["outcome"], "rejected");
    assert_eq!(refused["kind"], "snapshot-invalid");
    assert_eq!(refused["message"], "duplicate-closed");
    assert_eq!(
        parse(
            &service
                .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
                .expect("in-band")
        )["outcome"],
        "pending",
        "doubled close drains nothing"
    );
    let close = with_closed(&inner_report(&[], true, true, &native), &[BORN_WIN_C]);
    let accepted = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &close))
            .expect("accepted"),
    );
    assert_eq!(
        accepted["rev"], "1",
        "no counter consumed by the doubled close"
    );
    assert!(
        accepted["windows"]
            .as_array()
            .expect("windows")
            .iter()
            .all(|w| w["win"] != BORN_WIN_C),
        "single close still applies: {}",
        accepted["windows"]
    );
    assert_no_born_clear(&accepted, "dedup-close");
    assert_eq!(
        parse(
            &service
                .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
                .expect("in-band")
        )["outcome"],
        "ready"
    );
}

#[test]
fn born_lifecycle_close_keeps_queue_and_replay() {
    // A lifecycle close drains like any fresh capture: the queued command
    // settles, and redelivery replays byte-identically without re-draining.
    let (service, generation) = discovered_born_service();
    let native = born_native_order();
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "1",
                "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
            ),
        )
        .expect("queued");
    let inner = with_closed(&inner_report(&[], true, true, &native), &[BORN_WIN_C]);
    let envelope = capture(ADAPTER, &generation, 1, 1, &inner);
    let first_text = service.evaluate_capture(&envelope).expect("accepted");
    let first = parse(&first_text);
    assert_eq!(first["rev"], "1");
    assert_no_born_clear(&first, "drain-close");
    assert_eq!(
        parse(
            &service
                .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
                .expect("in-band")
        )["outcome"],
        "ready",
        "lifecycle close drains the queue"
    );
    let replay = service.evaluate_capture(&envelope).expect("replay");
    assert_eq!(replay, first_text, "redelivery replays byte-identically");
}

#[test]
fn born_unknown_closed_ids_refuse() {
    // Unknown lifecycle facts never fabricate: a non-id close token
    // refuses as a value, a missing `closed` lane refuses as malformed,
    // the queued command stays pending, and the next valid capture still
    // mints the unskipped revision.
    let (service, generation) = discovered_born_service();
    let native = born_native_order();
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "1",
                "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
            ),
        )
        .expect("queued");
    let good = inner_report(&[], true, true, &native);
    let bad_id = with_closed(&good, &["has space"]);
    let refused = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &bad_id))
            .expect("in-band"),
    );
    assert_eq!(refused["outcome"], "rejected");
    assert_eq!(refused["kind"], "unknown-value");
    let bad_missing = good.replace(",\"closed\":[]", "");
    let refused = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &bad_missing))
            .expect("in-band"),
    );
    assert_eq!(refused["outcome"], "rejected");
    assert_eq!(refused["kind"], "malformed");
    assert_eq!(
        parse(
            &service
                .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
                .expect("in-band")
        )["outcome"],
        "pending",
        "invalid lifecycle captures drain nothing"
    );
    let accepted = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                3,
                3,
                &inner_report_birth(
                    &[born_restored_row(BORN_WIN_C, UUID_A)],
                    true,
                    true,
                    &native,
                ),
            ))
            .expect("accepted"),
    );
    assert_eq!(
        accepted["rev"], "1",
        "no counter consumed by lifecycle rejects"
    );
    assert_eq!(
        parse(
            &service
                .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
                .expect("in-band")
        )["outcome"],
        "ready"
    );
}

fn preview_native() -> String {
    format!(
        "{{\"out\":\"DP-1\",\"order\":[\"{UUID_A}\",\"{UUID_B}\"],\"current\":\"{UUID_A}\",\"occupancy\":[{{\"native\":\"{UUID_A}\",\"count\":null}},{{\"native\":\"{UUID_B}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}}"
    )
}

fn preview_windows() -> Vec<String> {
    vec![
        window_json("win-001", "[0,0,200,200]", Some(UUID_A)),
        window_json("win-002", "[300,0,200,200]", Some(UUID_A)),
    ]
}

fn preview_inner(windows: &[String]) -> String {
    inner_report(windows, true, false, &preview_native())
}

fn preview_read(service: &WorldService, req: &str) -> serde_json::Value {
    parse(
        &service
            .read_presentation(&format!("{{\"v\":4,\"req\":\"{req}\"}}"))
            .expect("in-band"),
    )
}

/// Raw native gesture lane (the broker-retained v4 lane): the exact shape
/// from the migrated gesture-transport tests, homed on the preview mover.
fn preview_gesture_raw(
    instance: &str,
    serial: &str,
    rev: &str,
    phase: &str,
    cursor: &str,
) -> String {
    format!(
        "{{\"v\":1,\"instance\":\"{instance}\",\"serial\":\"{serial}\",\"revision\":\"{rev}\",\
          \"phase\":\"{phase}\",\"win\":\"win-001\",\"kind\":\"move\",\
          \"startRect\":[0,0,200,200],\"startCursor\":[10,10],\"cursor\":{cursor},\
          \"modalMove\":1,\"changed\":1,\"superseded\":0,\"available\":1}}"
    )
}

/// Fold a raw native gesture lane plus the same-capture script cursor into a
/// built inner report: inject the retained broker lanes, flip the gesture
/// flag, and carry the live script pointer.
fn with_preview_gesture(inner: &str, native: &str, script_cursor: &str) -> String {
    let stepped = inner.replacen(
        "\"rendererInput\":null",
        &format!(
            "\"rendererInput\":null,\"gestureIngress\":null,\
             \"nativeGesture\":{native},\"cursorWindow\":null,\
             \"nativeInvalidWitness\":null"
        ),
        1,
    );
    let stepped = stepped.replacen("\"gesture\":false", "\"gesture\":true", 1);
    stepped.replacen("\"cursor\":null", &format!("\"cursor\":{script_cursor}"), 1)
}

/// v4 settings carrying a caller-chosen workspace mode on the genuine short
/// wire key. Mirrors `settings_req` exactly except the mode.
fn settings_req_mode(adapter: &str, generation: &str, req: &str, mode: &str) -> String {
    format!(
        "{{\"type\":\"settings\",\"v\":4,\"adapter\":\"{adapter}\",\
          \"gen\":\"{generation}\",\"req\":\"{req}\",\"rev\":\"1\",\
          \"values\":{{\"mode\":\"{mode}\",\"gap\":8,\"outer\":8,\
          \"bornMaximized\":\"tile-on-launch\"}}}}"
    )
}

/// v4 connection handshake carrying the equal-count capability. Mirrors
/// `handshake_req` exactly except `equalCount:true`: the all-mode probe
/// carries equal host counts, so rings pad to equal length without linking.
fn handshake_req_equal_count(adapter: &str, req: &str) -> String {
    format!(
        "{{\"type\":\"handshake\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"{req}\",\
          \"applicationIdentity\":{{\"appId\":null,\"executable\":\"fixture-actuator\",\
          \"processId\":\"pid-own-1\"}},\
          \"capabilities\":{{\"hostOwned\":true,\"equalCount\":true,\"sharedNativeRoster\":false,\"birthClear\":false,\
          \"nativeSelectorScope\":\"per-output\",\"windowSuppression\":false,\
          \"maximize\":true,\"fullscreen\":true,\"nativeSticky\":true,\"above\":false,\
          \"warp\":false,\"tiledFloatTransfer\":false,\"unavailableFacts\":[],\"detachedFullscreenView\":false,\"nonOverlayPager\":false,\"nativeDynamicRoster\":false,\"stateNeutralSuppression\":false,\"levelTriggeredVisibility\":false,\"clearFocus\":false,\"attachedModalDialogs\":false}}}}"
    )
}

fn discovered_equal_count_service_with_mode(mode: &str) -> (WorldService, String) {
    let service = WorldService::new();
    let discovery = parse(
        &service
            .discover(&handshake_req_equal_count(ADAPTER, "req-0"))
            .expect("handshake routes"),
    );
    assert_eq!(discovery["ready"], false);
    let generation = discovery["gen"].as_str().expect("gen").to_owned();
    let settings = parse(
        &service
            .discover(&settings_req_mode(ADAPTER, &generation, "settings-0", mode))
            .expect("settings routes"),
    );
    assert_eq!(settings["status"], "accepted");
    (service, generation)
}

fn preview_keys(value: &serde_json::Value) -> Vec<String> {
    let mut keys = value
        .as_object()
        .expect("preview is an object")
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    keys.sort();
    keys
}

/// Renderer-only preview shape: paint geometry plus subject proof, plus
/// the producing-gesture identity. Live native gestures are the only preview
/// source: every served preview names its producing gesture, and a
/// preview-less accept publishes null (last accepted capture wins).
/// Issuer correlation (`hover`, result tag) and core provenance (session
/// revision, resolution domain) never ride alongside the snapshot.
fn assert_trimmed_preview(preview: &serde_json::Value) {
    assert_eq!(
        preview_keys(preview),
        [
            "producerInstance",
            "producerSerial",
            "rect",
            "sourceOut",
            "sourceWs",
            "win"
        ]
    );
    assert!(preview["rect"].is_array());
    for excluded in ["op", "hover", "rev", "domainOut", "domainWs"] {
        assert!(
            preview.get(excluded).is_none(),
            "issuer/provenance field {excluded} never rides the preview"
        );
    }
}

/// A gesture-produced preview names its producing native gesture identity:
/// the broker-mapped instance/serial of the live gesture lane.
fn assert_proven_producer(preview: &serde_json::Value, instance: &str, serial: &str) {
    assert_eq!(
        preview["producerInstance"].as_str(),
        Some(instance),
        "proven preview names its instance"
    );
    assert_eq!(
        preview["producerSerial"].as_str(),
        Some(serial),
        "proven preview names its serial"
    );
}

/// Retired direct drag-preview vocabulary (bare or operation-wrapped): kept
/// only as a queue-refusal probe. The v4 queue holds no drag-preview
/// vocabulary, so queueing this refuses strict and settles nothing; live
/// native gestures stay the only preview source.
fn drag_preview_command() -> &'static str {
    "{\"op\":\"operation\",\"command\":{\"op\":\"drag-preview\",\
      \"win\":\"win-001\",\"x\":155,\"y\":50,\"hover\":null,\"source\":null}}"
}

#[test]
fn drop_preview_projection_is_shared_read_only_and_cleared_by_fresh_facts() {
    // Stage 5 consumer contract over the genuine v4 wire: the preview
    // lifecycle rides the retained native-gesture lane (started/updated
    // publishes a proven preview; a preview-less accept clears it), while
    // the shared read-only presentation carries only the trimmed renderer
    // geometry beside the snapshot (never the result lane, never hover,
    // never write tokens). The retired direct drag-preview command refuses
    // strict at queue time and settles nothing: live gestures stay the only
    // preview source. The next preview-less accept clears it: the last
    // accepted capture wins.
    let (service, generation) = discovered_service();
    let inner = preview_inner(&preview_windows());
    service
        .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
        .expect("admit");
    // The retired direct vocabulary fails closed at queue time (strict v4
    // refusal, never a drain, never a take settlement).
    let refused = parse(
        &service
            .queue_command(
                SENDER_A,
                &queue_req(&generation, "drag-1", "1", drag_preview_command()),
            )
            .expect("in-band"),
    );
    assert_eq!(refused["outcome"], "rejected");
    assert_eq!(refused["kind"], "snapshot-invalid");
    let missing = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "drag-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(missing["outcome"], "rejected");
    assert_eq!(missing["kind"], "unknown-command");
    // Gesture open: started binds the association, updated publishes the
    // proven preview.
    let started_inner = with_preview_gesture(
        &inner,
        &preview_gesture_raw("gesture-1", "1", "1", "started", "[150,50]"),
        "[150,50]",
    );
    let opened = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &started_inner))
            .expect("accepted"),
    );
    assert_eq!(opened["gestureAssoc"]["instance"], "gesture-1");
    assert_eq!(opened["gestureAssoc"]["serial"], "1");
    let updated_inner = with_preview_gesture(
        &inner,
        &preview_gesture_raw("gesture-1", "1", "2", "updated", "[155,50]"),
        "[155,50]",
    );
    let drained = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 3, 3, &updated_inner))
            .expect("preview drained"),
    );
    assert_eq!(drained["rev"], "3");
    assert!(
        drained.get("result").is_none(),
        "actuator lane carries no result field"
    );
    // Any subscriber reads the shared trimmed preview beside the snapshot:
    // paint geometry plus subject proof with the producing-gesture identity,
    // no result lane, no hover chain, no write tokens.
    let projection = preview_read(&service, "sub-1");
    assert_eq!(projection["outcome"], "presentation");
    assert_eq!(
        projection["gen"].as_str(),
        Some(generation.as_str()),
        "read binds the serving generation"
    );
    assert!(projection.get("result").is_none());
    assert_trimmed_preview(&projection["preview"]);
    assert_proven_producer(&projection["preview"], "gesture-1", "1");
    // Subject proof: the neighbor identity names a live row of the same
    // cached snapshot, homed on the mover's own workspace.
    let live: Vec<&str> = projection["windows"]
        .as_array()
        .expect("windows")
        .iter()
        .filter_map(|row| row.get("win").and_then(serde_json::Value::as_str))
        .collect();
    let subject = projection["preview"]["win"]
        .as_str()
        .expect("preview subject");
    assert!(
        live.contains(&subject),
        "preview subject names a live snapshot row"
    );
    let home = projection["windows"]
        .as_array()
        .expect("windows")
        .iter()
        .find(|row| row["win"] == subject)
        .expect("subject row")["ws"]
        .as_str()
        .expect("ws")
        .to_owned();
    assert_eq!(projection["preview"]["sourceWs"], home);
    assert_eq!(projection["preview"]["sourceOut"], "DP-1");
    for window in projection["windows"].as_array().expect("windows") {
        assert!(window.get("frame_op").is_none());
        assert!(window.get("clear_op").is_none());
    }
    // Terminating the drag (cancelled) clears the shared preview: last
    // accepted capture wins, snapshot stays fresh.
    let cancelled_inner = with_preview_gesture(
        &inner,
        &preview_gesture_raw("gesture-1", "1", "3", "cancelled", "[155,50]"),
        "[155,50]",
    );
    let next = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 4, 4, &cancelled_inner))
            .expect("accepted"),
    );
    assert_eq!(next["rev"], "4");
    let cleared = preview_read(&service, "sub-2");
    assert_eq!(cleared["outcome"], "presentation");
    assert!(cleared["preview"].is_null());
    assert_eq!(cleared["rev"], "4");
    // A non-preview terminal never rides the preview lane.
    let queued_toggle = service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "1",
                "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
            ),
        )
        .expect("in-band");
    assert_eq!(parse(&queued_toggle)["outcome"], "queued");
    let toggled = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 5, 5, &inner))
            .expect("drained"),
    );
    assert!(toggled.get("result").is_none());
    let settled = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(settled["outcome"], "ready");
    let projection = preview_read(&service, "sub-3");
    assert!(
        projection["preview"].is_null(),
        "only gesture previews ride the preview lane"
    );
}

#[test]
fn preview_survives_rejected_captures_but_fallback_clears_it() {
    // Freshness: in-band rejections never touch the cached preview, while a
    // failed-drain fallback accept publishes its own preview-less
    // projection (last accepted capture wins, never a stale preview). The
    // preview rides the live native-gesture lane throughout.
    let (service, generation) = discovered_service();
    let inner = preview_inner(&preview_windows());
    service
        .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
        .expect("admit");
    let started_inner = with_preview_gesture(
        &inner,
        &preview_gesture_raw("gesture-1", "1", "1", "started", "[150,50]"),
        "[150,50]",
    );
    service
        .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &started_inner))
        .expect("gesture binds");
    let updated_inner = with_preview_gesture(
        &inner,
        &preview_gesture_raw("gesture-1", "1", "2", "updated", "[155,50]"),
        "[155,50]",
    );
    service
        .evaluate_capture(&capture(ADAPTER, &generation, 3, 3, &updated_inner))
        .expect("preview drained");
    let seeded = preview_read(&service, "seed");
    assert_trimmed_preview(&seeded["preview"]);
    assert_proven_producer(&seeded["preview"], "gesture-1", "1");
    // A malformed envelope rejects without touching the cache.
    let malformed = parse(&service.evaluate_capture("{\"v\":3}").expect("in-band"));
    assert_eq!(malformed["outcome"], "rejected");
    // A remembered source with different bytes refuses as reused.
    let stale_inner = inner_report(&preview_windows(), false, false, &preview_native());
    let reused = parse(
        &service
            .evaluate_capture(&capture_source(
                ADAPTER,
                &generation,
                &js_source(3),
                3,
                3,
                &stale_inner,
            ))
            .expect("in-band"),
    );
    assert_eq!(reused["outcome"], "rejected");
    assert_eq!(reused["kind"], "source-reused");
    let kept = preview_read(&service, "kept");
    assert_eq!(
        kept["preview"], seeded["preview"],
        "rejections never touch the cached preview"
    );
    // A failed drain settles terminally, then the same fresh facts (with the
    // gesture cancelled) dispatch observation-only: the fallback accept
    // clears the preview.
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "1",
                "{\"op\":\"select-numbered\",\"out\":null,\"index\":9}",
            ),
        )
        .expect("queued");
    let cancelled_inner = with_preview_gesture(
        &inner,
        &preview_gesture_raw("gesture-1", "1", "3", "cancelled", "[155,50]"),
        "[155,50]",
    );
    let fallback = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 4, 4, &cancelled_inner))
            .expect("fallback accepted"),
    );
    assert_eq!(fallback["rev"], "4");
    assert!(fallback.get("result").is_none());
    let failed = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(failed["outcome"], "failed");
    let cleared = preview_read(&service, "after-fallback");
    assert_eq!(cleared["outcome"], "presentation");
    assert_eq!(cleared["rev"], "4");
    assert!(
        cleared["preview"].is_null(),
        "fallback accept publishes no stale preview"
    );
}

const UUID_C: &str = "6ba7b811-9dad-11d1-80b4-00c04fd430c8";
const UUID_D: &str = "6ba7b812-9dad-11d1-80b4-00c04fd430c8";

/// Two-output genuine v4 inner report for the all-mode probe: DP-1 plus
/// DP-2 screens, per-output host-owned native rows with the same global
/// 4-native order and a shared current, and the caller-retained window riding
/// DP-2's fourth native (B/ws4 occupied, B1-3 empty). Strict v4 ingress: no
/// `mode`, `views`, `hostOwned`, `predicate`, `refill`, `bornMaximized` or
/// float-intent lanes; the workspace mode rides genuine settings on the
/// DiscoverWorld short wire key instead.
fn two_output_all_mode_inner(window: &str) -> String {
    format!(
        "{{\
          \"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
          \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
          \"identity\":{{\"manufacturer\":null,\"model\":null,\
          \"serial\":null,\"connector\":null}}}},\
          {{\"out\":\"DP-2\",\"full\":[1920,0,1920,1080],\
          \"work\":[1920,0,1920,1040],\"complete\":true,\"scale\":1,\
          \"identity\":{{\"manufacturer\":null,\"model\":null,\
          \"serial\":null,\"connector\":null}}}}],\
          \"windows\":[{window}],\"closed\":[],\
          \"native\":[{{\"out\":\"DP-1\",\"order\":[\"{UUID_A}\",\"{UUID_B}\",\"{UUID_C}\",\"{UUID_D}\"],\
          \"current\":\"{UUID_A}\",\"occupancy\":[{{\"native\":\"{UUID_A}\",\"count\":null}},{{\"native\":\"{UUID_B}\",\"count\":null}},{{\"native\":\"{UUID_C}\",\"count\":null}},{{\"native\":\"{UUID_D}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}},\
          {{\"out\":\"DP-2\",\"order\":[\"{UUID_A}\",\"{UUID_B}\",\"{UUID_C}\",\"{UUID_D}\"],\
          \"current\":\"{UUID_A}\",\"occupancy\":[{{\"native\":\"{UUID_A}\",\"count\":null}},{{\"native\":\"{UUID_B}\",\"count\":null}},{{\"native\":\"{UUID_C}\",\"count\":null}},{{\"native\":\"{UUID_D}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}}],\
          \"focused\":\"\",\"foregroundKnown\":false,\
          \"complete\":true,\"gesture\":false,\
          \"cursor\":null,\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\"actionCached\":null,\
          \"actionOutputs\":[\"DP-1\",\"DP-2\"],\
          \"presentation\":{},\
          \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\
          \"rendererInput\":null}}",
        disabled_presentation()
    )
}

#[test]
fn all_modes_two_output_native_rings_through_service() {
    // Stage 7 all-mode REAL broker/native outcomes through WorldService: the
    // same genuine v4 report (2 outputs, one global 4-native list observed
    // per output, retained win-b on DP-2's fourth native) under each
    // workspace mode, where the mode rides genuine settings on the
    // DiscoverWorld short wire key. Separate modes keep disjoint per-output
    // logical rings with distinct current receipts; shared links one ring
    // and one view. Local vs global-unique share one public shape here
    // (the swap discriminator lives at engine-command level, not in this
    // reply); shared is the observed distinction.
    let window = window_json("win-b", "[1920,0,960,1040]", Some(UUID_D))
        .replace("\"out\":\"DP-1\"", "\"out\":\"DP-2\"");
    for mode in ["per-output-local", "global-unique", "shared"] {
        let (service, generation) = discovered_equal_count_service_with_mode(mode);
        let reply = parse(
            &service
                .evaluate_capture(&capture(
                    ADAPTER,
                    &generation,
                    1,
                    1,
                    &two_output_all_mode_inner(&window),
                ))
                .expect("accepted"),
        );
        assert_eq!(reply["ready"], true, "{mode}");
        assert_eq!(reply["rev"], "1", "{mode}");
        let workspaces = reply["workspaces"].as_array().expect("workspaces");
        let ring = |out: &str| {
            workspaces
                .iter()
                .filter(|w| w["out"] == out)
                .map(|w| w["id"].as_str().expect("id").to_owned())
                .collect::<Vec<_>>()
        };
        let bind_of = |out: &str, native: &str| {
            workspaces
                .iter()
                .find(|w| w["out"] == out && w["bind"] == native)
                .unwrap_or_else(|| panic!("{mode}: {out} binds {native}: {workspaces:?}"))["id"]
                .as_str()
                .expect("id")
                .to_owned()
        };
        let view_of = |out: &str| {
            reply["outputs"]
                .as_array()
                .expect("outputs")
                .iter()
                .find(|o| o["out"] == out)
                .unwrap_or_else(|| panic!("{mode}: output {out}"))["view"]
                .as_str()
                .expect("view")
                .to_owned()
        };
        let ring_a = ring("DP-1");
        let ring_b = ring("DP-2");
        let view_a = view_of("DP-1");
        let view_b = view_of("DP-2");
        // Both outputs observed all four natives, so both bind four.
        assert_eq!(
            ring_a.len(),
            ring_b.len(),
            "{mode}: parity {ring_a:?} {ring_b:?}"
        );
        // Current receipts map per output onto the first-native logical.
        assert_eq!(view_a, bind_of("DP-1", UUID_A), "{mode}: DP-1 receipt");
        assert_eq!(view_b, bind_of("DP-2", UUID_A), "{mode}: DP-2 receipt");
        // The retained window truths DP-2's fourth native; B1-3 stay empty
        // and DP-1 stays fully empty (padded, never fabricated).
        let home = reply_row(&reply, "win-b")["ws"]
            .as_str()
            .expect("ws")
            .to_owned();
        assert_eq!(home, bind_of("DP-2", UUID_D), "{mode}: B/ws4 occupied");
        assert!(
            !bind_of("DP-2", UUID_D).is_empty(),
            "{mode}: truthful backing"
        );
        for native in [UUID_A, UUID_B, UUID_C] {
            assert_ne!(home, bind_of("DP-2", native), "{mode}: B1-3 empty");
        }
        assert!(
            reply["windows"]
                .as_array()
                .expect("windows")
                .iter()
                .all(|w| w["out"] == "DP-2"),
            "{mode}: DP-1 holds no window row"
        );
        // Truthful per-output backing: every observed native binds exactly
        // once per output, in observed order (both outputs observed the
        // same global list, so both bind all four, including shared).
        let binds = |out: &str| {
            workspaces
                .iter()
                .filter(|w| w["out"] == out && !w["bind"].as_str().unwrap_or("").is_empty())
                .map(|w| w["bind"].as_str().expect("bind").to_owned())
                .collect::<Vec<_>>()
        };
        let global = vec![
            UUID_A.to_owned(),
            UUID_B.to_owned(),
            UUID_C.to_owned(),
            UUID_D.to_owned(),
        ];
        assert_eq!(binds("DP-1"), global, "{mode}: DP-1 backing");
        assert_eq!(binds("DP-2"), global, "{mode}: DP-2 backing");
        if mode == "shared" {
            assert_eq!(ring_a, ring_b, "shared: one linked set");
            assert_eq!(view_a, view_b, "shared: one linked view");
        } else {
            assert!(
                !ring_a.contains(&home),
                "{mode}: separate DP-1 ring holds no member id"
            );
            assert!(
                ring_a.iter().all(|id| !ring_b.contains(id)),
                "{mode}: separate rings stay disjoint despite equal counts"
            );
            assert_ne!(view_a, view_b, "{mode}: distinct current receipts");
        }
    }
}
#[test]
fn preview_drops_on_rotation_and_reseeds_for_the_new_lifetime() {
    // Generation fencing and reconnect seeding: rotation drops the cached
    // preview (not-ready under the fresh generation), a stale take refuses,
    // and the new lifetime re-seeds its own gesture preview after
    // re-discovery. The old preview never leaks across. Each lifetime binds
    // through the genuine handshake plus settings flow.
    let service = WorldService::new();
    let inner = preview_inner(&preview_windows());
    let boot_a = parse(&handshake_discover(&service, "lifetime-a", "req-0"));
    let gen_a = boot_a["gen"].as_str().expect("gen").to_owned();
    assert_eq!(
        parse(
            &service
                .discover(&settings_req("lifetime-a", &gen_a, "settings-a"))
                .expect("settings routes")
        )["status"],
        "accepted"
    );
    service
        .evaluate_capture(&capture_source(
            "lifetime-a",
            &gen_a,
            &js_source(1),
            1,
            1,
            &inner,
        ))
        .expect("admit");
    // The retired direct vocabulary refuses on the old lifetime too: no
    // command preview can seed the cache.
    let refused = parse(
        &service
            .queue_command(
                SENDER_A,
                &queue_req(&gen_a, "drag-1", "1", drag_preview_command()),
            )
            .expect("in-band"),
    );
    assert_eq!(refused["outcome"], "rejected");
    assert_eq!(refused["kind"], "snapshot-invalid");
    let started_a = with_preview_gesture(
        &inner,
        &preview_gesture_raw("gesture-1", "1", "1", "started", "[150,50]"),
        "[150,50]",
    );
    service
        .evaluate_capture(&capture_source(
            "lifetime-a",
            &gen_a,
            &js_source(2),
            2,
            2,
            &started_a,
        ))
        .expect("gesture binds");
    let updated_a = with_preview_gesture(
        &inner,
        &preview_gesture_raw("gesture-1", "1", "2", "updated", "[155,50]"),
        "[155,50]",
    );
    service
        .evaluate_capture(&capture_source(
            "lifetime-a",
            &gen_a,
            &js_source(3),
            3,
            3,
            &updated_a,
        ))
        .expect("preview drained");
    let seeded = preview_read(&service, "seed-a");
    assert_trimmed_preview(&seeded["preview"]);
    assert_proven_producer(&seeded["preview"], "gesture-1", "1");
    assert_eq!(seeded["gen"].as_str(), Some(gen_a.as_str()));
    let boot_b = parse(&handshake_discover(&service, "lifetime-b", "req-1"));
    let gen_b = boot_b["gen"].as_str().expect("gen").to_owned();
    assert_ne!(gen_b, gen_a);
    assert_eq!(
        parse(
            &service
                .discover(&settings_req("lifetime-b", &gen_b, "settings-b"))
                .expect("settings routes")
        )["status"],
        "accepted"
    );
    let not_ready = preview_read(&service, "seed-b");
    assert_eq!(not_ready["outcome"], "rejected");
    assert_eq!(not_ready["kind"], "not-ready");
    assert_eq!(not_ready["gen"].as_str(), Some(gen_b.as_str()));
    let stale_take = parse(
        &service
            .take_result(SENDER_A, &take_req(&gen_a, "drag-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(stale_take["outcome"], "rejected");
    assert_eq!(stale_take["kind"], "generation-mismatch");
    // The new lifetime re-seeds from its own first gesture-carrying accept.
    service
        .evaluate_capture(&capture_source(
            "lifetime-b",
            &gen_b,
            &js_source(1),
            1,
            1,
            &inner,
        ))
        .expect("admit");
    let started_b = with_preview_gesture(
        &inner,
        &preview_gesture_raw("gesture-1", "1", "1", "started", "[150,50]"),
        "[150,50]",
    );
    service
        .evaluate_capture(&capture_source(
            "lifetime-b",
            &gen_b,
            &js_source(2),
            2,
            2,
            &started_b,
        ))
        .expect("gesture binds");
    let updated_b = with_preview_gesture(
        &inner,
        &preview_gesture_raw("gesture-1", "1", "2", "updated", "[155,50]"),
        "[155,50]",
    );
    service
        .evaluate_capture(&capture_source(
            "lifetime-b",
            &gen_b,
            &js_source(3),
            3,
            3,
            &updated_b,
        ))
        .expect("preview drained");
    let reseeded = preview_read(&service, "seed-b2");
    assert_eq!(reseeded["outcome"], "presentation");
    assert_trimmed_preview(&reseeded["preview"]);
    assert_proven_producer(&reseeded["preview"], "gesture-1", "1");
    assert_eq!(reseeded["gen"].as_str(), Some(gen_b.as_str()));
}

#[test]
fn take_retains_across_commandless_captures_isolates_senders_and_evicts_at_1024() {
    let (service, generation) = discovered_service();
    let inner = preview_inner(&preview_windows());
    service
        .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
        .expect("admit");

    // Queue on distinct (sender, client) namespaces.
    assert_eq!(
        parse(
            &service
                .queue_command(
                    SENDER_A,
                    &queue_req(
                        &generation,
                        "panel-1",
                        "1",
                        "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
                    ),
                )
                .expect("in-band"),
        )["outcome"],
        "queued"
    );
    assert_eq!(
        parse(
            &service
                .queue_command(
                    SENDER_A,
                    &queue_req(
                        &generation,
                        "panel-2",
                        "1",
                        "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
                    ),
                )
                .expect("in-band"),
        )["outcome"],
        "queued"
    );
    assert_eq!(
        parse(
            &service
                .queue_command(
                    SENDER_B,
                    &queue_req(
                        &generation,
                        "panel-1",
                        "1",
                        "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
                    ),
                )
                .expect("in-band"),
        )["outcome"],
        "queued"
    );

    let drained = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &inner))
            .expect("drained"),
    );
    assert!(drained.get("result").is_none());

    // Later commandless captures never clear or overwrite settled Take outcomes.
    let mut seq = 3u64;
    for _ in 0..3 {
        let idle = parse(
            &service
                .evaluate_capture(&capture(ADAPTER, &generation, seq, seq, &inner))
                .expect("commandless"),
        );
        assert!(idle.get("result").is_none());
        seq += 1;
    }

    // Sender/client isolation: SENDER_B cannot take SENDER_A's panel-2 cmd 1.
    let cross_sender = parse(
        &service
            .take_result(SENDER_B, &take_req(&generation, "panel-2", "1"))
            .expect("in-band"),
    );
    assert_eq!(cross_sender["outcome"], "rejected");
    assert_eq!(cross_sender["kind"], "unknown-command");

    // Both senders/clients retain their own ready outcomes across commandless captures.
    assert_eq!(
        parse(
            &service
                .take_result(SENDER_A, &take_req(&generation, "panel-2", "1"))
                .expect("in-band"),
        )["outcome"],
        "ready"
    );
    assert_eq!(
        parse(
            &service
                .take_result(SENDER_B, &take_req(&generation, "panel-1", "1"))
                .expect("in-band"),
        )["outcome"],
        "ready"
    );

    // Fill SENDER_A/panel-1 past MAX_SETTLED_RESULTS (1024) in bounded batches
    // without taking cmd 1 first: oldest-first eviction drops cmd 1 from
    // `settled`, while cmd 1 is still remembered via high-water as `duplicate`.
    let mut next_cmd = 2u64;
    for _ in 0..11 {
        for _ in 0..100 {
            let cmd_id = next_cmd.to_string();
            next_cmd += 1;
            let queued = parse(
                &service
                    .queue_command(
                        SENDER_A,
                        &queue_req(
                            &generation,
                            "panel-1",
                            &cmd_id,
                            "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
                        ),
                    )
                    .expect("in-band"),
            );
            assert_eq!(queued["outcome"], "queued");
        }
        service
            .evaluate_capture(&capture(ADAPTER, &generation, seq, seq, &inner))
            .expect("drain batch");
        seq += 1;
    }

    let evicted = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
            .expect("in-band"),
    );
    assert_eq!(evicted["outcome"], "duplicate");

    let newest_id = (next_cmd - 1).to_string();
    let newest = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", &newest_id))
            .expect("in-band"),
    );
    assert_eq!(newest["outcome"], "ready");
}

#[test]
fn service_capture_bound_and_projection_match_legacy_serde_bytes() {
    let (service, generation) = discovered_service();
    let inner = inner_report(
        &[
            window_json("win-a", "[0,0,400,600]", None),
            window_json("win-b", "[400,0,400,600]", None),
        ],
        true,
        false,
        "",
    );
    let bound_bytes = service
        .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
        .expect("accepted");

    let mut bound_val: serde_json::Value = serde_json::from_str(&bound_bytes).expect("bound json");
    let clock = bound_val["clock"].as_str().expect("clock").to_owned();
    let mut inner_val = bound_val.clone();
    let inner_map = inner_val.as_object_mut().expect("object");
    for k in [
        "source",
        "nativeInvalid",
        "clock",
        "gestureAssoc",
        "gestureSettledAssoc",
    ] {
        inner_map.remove(k);
    }
    let decoded = tiler_protocol::world_protocol::decode_reply_v4(&inner_val.to_string())
        .expect("decoded inner");
    let canonical_inner =
        tiler_protocol::world_protocol::encode_reply_v4(&decoded).expect("canonical inner");
    let mut oracle_val: serde_json::Value =
        serde_json::from_str(&canonical_inner).expect("oracle inner");
    let oracle_map = oracle_val.as_object_mut().expect("object");
    oracle_map.insert("source".to_owned(), serde_json::json!("src-1-t"));
    oracle_map.insert("nativeInvalid".to_owned(), serde_json::json!("1"));
    oracle_map.insert("clock".to_owned(), serde_json::json!(clock));
    oracle_map.insert("gestureAssoc".to_owned(), serde_json::Value::Null);
    oracle_map.insert("gestureSettledAssoc".to_owned(), serde_json::Value::Null);
    assert_eq!(bound_bytes, oracle_val.to_string());

    let proj_bytes = service
        .read_presentation("{\"v\":4,\"req\":\"read-1\"}")
        .expect("projection");
    let mut windows = oracle_val["windows"].clone();
    if let Some(rows) = windows.as_array_mut() {
        for row in rows {
            if let Some(m) = row.as_object_mut() {
                m.remove("frame_op");
                if let Some(states) = m.get_mut("state").and_then(serde_json::Value::as_array_mut) {
                    states.retain(|item| {
                        item.get("automaticClear") != Some(&serde_json::json!(true))
                    });
                }
            }
        }
    }
    let proj_oracle = serde_json::json!({
        "v": 4,
        "outcome": "presentation",
        "gen": generation,
        "req": "read-1",
        "rev": oracle_val["rev"],
        "obs": oracle_val["obs"],
        "windows": windows,
        "presentation": {
            "foreground": oracle_val["presentation"]["foreground"],
            "border": oracle_val["presentation"]["border"],
            "underlay": oracle_val["presentation"]["underlay"],
        },
        "preview": serde_json::Value::Null,
        "coveredInstance": serde_json::Value::Null,
        "coveredInvalid": serde_json::Value::Null,
    })
    .to_string();
    assert_eq!(proj_bytes, proj_oracle);
    let _ = bound_val.take();
}

#[test]
fn checked_broker_publishes_x16392_and_recaptures_closed_half_open_bounds() {
    let (service, generation) = discovered_service();
    let make_report = |screen_rect: &str, win_rect: &str| -> String {
        let native = format!(
            "{{\"out\":\"DP-1\",\"order\":[\"{UUID_A}\"],\"current\":\"{UUID_A}\",\
              \"occupancy\":[{{\"native\":\"{UUID_A}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}}"
        );
        format!(
            "{{\"screens\":[{{\"out\":\"DP-1\",\"full\":{screen_rect},\"work\":{screen_rect},\
              \"complete\":true,\"scale\":1,\"identity\":{{\"manufacturer\":null,\"model\":null,\
              \"serial\":null,\"connector\":null}}}}],\
              \"windows\":[{}],\"closed\":[],\"native\":[{native}],\"focused\":\"win-a\",\"foregroundKnown\":true,\
              \"complete\":true,\"gesture\":false,\"cursor\":[16400,20],\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":\"DP-1\",\
              \"actionCached\":\"DP-1\",\"actionOutputs\":[\"DP-1\"],\"presentation\":{},\
              \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\"rendererInput\":null}}",
            window_json("win-a", win_rect, Some(UUID_A)),
            disabled_presentation()
        )
    };

    // Screen at x=16384 with outer inset 8 publishes x=16392.
    let first = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                1,
                1,
                &make_report("[16384,0,800,600]", "[16384,0,400,300]"),
            ))
            .expect("x=16384 screen accepted"),
    );
    assert_eq!(first["ready"], true);
    assert_eq!(
        first["windows"][0]["frame"],
        serde_json::json!([16392, 8, 784, 584])
    );

    // Recapturing the published non-clamped frame x=16392 converges cleanly.
    let second = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                2,
                2,
                &make_report("[16384,0,800,600]", "[16392,8,784,584]"),
            ))
            .expect("x=16392 recapture accepted"),
    );
    assert_eq!(second["ready"], true);
    assert_eq!(
        second["windows"][0]["frame"],
        serde_json::json!([16392, 8, 784, 584])
    );

    // Negative control (-16384) and exact edges (-32768..=32768) accept; off-edge refuses.
    let neg_ctrl = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                3,
                3,
                &make_report("[-16384,0,800,600]", "[-16376,8,784,584]"),
            ))
            .expect("-16384 control accepted"),
    );
    assert_eq!(
        neg_ctrl["windows"][0]["frame"],
        serde_json::json!([-16376, 8, 784, 584])
    );
    let exact_edge = service.evaluate_capture(&capture(
        ADAPTER,
        &generation,
        4,
        4,
        &make_report("[-32768,-32768,16384,16384]", "[-32760,-32760,16368,16368]"),
    ));
    assert!(
        exact_edge.is_ok(),
        "exact -32768 edge accepted: {exact_edge:?}"
    );

    let off_edge = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                5,
                5,
                &make_report("[32768,0,1,1]", "[32768,0,1,1]"),
            ))
            .expect("in-band refusal"),
    );
    assert_eq!(
        off_edge["outcome"], "rejected",
        "off-edge x+w=32769 must refuse: {off_edge}"
    );
    assert_eq!(off_edge["kind"], "unknown-value");
}

#[test]
fn typed_and_checked_broker_match_unreadable_output_hold_beside_healthy_neighbor() {
    let (service, generation) = discovered_service();
    let native_1 = format!(
        "{{\"out\":\"DP-1\",\"order\":[\"{UUID_A}\"],\"current\":\"{UUID_A}\",\
          \"occupancy\":[{{\"native\":\"{UUID_A}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}}"
    );
    let native_2 = format!(
        "{{\"out\":\"DP-2\",\"order\":[\"{UUID_B}\"],\"current\":\"{UUID_B}\",\
          \"occupancy\":[{{\"native\":\"{UUID_B}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}}"
    );
    let ready_report = format!(
        "{{\"screens\":[\
          {{\"out\":\"DP-1\",\"full\":[0,0,800,600],\"work\":[0,0,800,600],\"complete\":true,\"scale\":1,\
            \"identity\":{{\"manufacturer\":null,\"model\":null,\"serial\":null,\"connector\":null}}}},\
          {{\"out\":\"DP-2\",\"full\":[800,0,800,600],\"work\":[800,0,800,600],\"complete\":true,\"scale\":1,\
            \"identity\":{{\"manufacturer\":null,\"model\":null,\"serial\":null,\"connector\":null}}}}\
          ],\"windows\":[{},{}],\"closed\":[],\"native\":[{native_1},{native_2}],\"focused\":\"win-a\",\"foregroundKnown\":true,\
          \"complete\":true,\"gesture\":false,\"cursor\":[100,100],\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":\"DP-1\",\
          \"actionCached\":\"DP-1\",\"actionOutputs\":[\"DP-1\",\"DP-2\"],\"presentation\":{},\
          \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\"rendererInput\":null}}",
        window_json("win-a", "[0,0,400,300]", Some(UUID_A)),
        window_json("win-b", "[800,0,400,300]", Some(UUID_B))
            .replace("\"out\":\"DP-1\"", "\"out\":\"DP-2\""),
        disabled_presentation()
    );
    let ready_reply = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &ready_report))
            .expect("ready two-output"),
    );
    assert_eq!(ready_reply["ready"], true);

    // Next capture: DP-2 has unreadable scale (-1.0) -> graded to HeldScreenRow; DP-1 stays healthy.
    let bad_report = ready_report.replace(
        "\"out\":\"DP-2\",\"full\":[800,0,800,600],\"work\":[800,0,800,600],\"complete\":true,\"scale\":1",
        "\"out\":\"DP-2\",\"full\":[800,0,800,600],\"work\":[800,0,800,600],\"complete\":true,\"scale\":-1",
    );
    let broker_reply = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &bad_report))
            .expect("held bad screen beside healthy neighbor"),
    );
    assert_eq!(broker_reply["ready"], true);

    // Compare against typed WorldEngine on the same decoded report.
    let wrap_flat = |inner: &str, seq: u64| -> String {
        inner.replacen(
            "{",
            &format!(
                "{{\"v\":4,\"adapter\":\"{ADAPTER}\",\"gen\":\"gen-1\",\
                  \"obs\":\"{seq}\",\"reqSeq\":\"{seq}\",\"req\":\"req-{seq}\",\
                  \"cmdSeq\":null,\"command\":null,"
            ),
            1,
        )
    };
    let decoded_ready =
        tiler_protocol::world_protocol::decode_report_v4(&wrap_flat(&ready_report, 1))
            .expect("decode ready");
    let decoded_bad = tiler_protocol::world_protocol::decode_report_v4(&wrap_flat(&bad_report, 2))
        .expect("decode bad");
    let mut engine = tiler_core::world_engine::WorldEngine::new_test_bound_with_capabilities(
        "gen-1",
        ADAPTER,
        tiler_core::connection::HostCapabilities {
            host_owned: true,
            maximize: true,
            fullscreen: true,
            native_sticky: true,
            ..Default::default()
        },
    )
    .expect("engine");
    engine
        .apply_test_settings(
            1,
            vec![
                (
                    "mode".to_owned(),
                    tiler_core::connection::RawSettingValue::String("per-output-local".to_owned()),
                ),
                (
                    "gap".to_owned(),
                    tiler_core::connection::RawSettingValue::Number(8.0),
                ),
                (
                    "outer".to_owned(),
                    tiler_core::connection::RawSettingValue::Number(8.0),
                ),
            ],
        )
        .expect("settings applied");
    let _ = match tiler_protocol::world_admission::handle_report_decoded_checked(
        &mut engine,
        &decoded_ready,
        &[],
    )
    .outcome
    {
        tiler_core::world_engine::WorldOutcome::Accepted(reply) => reply,
        other => panic!("typed ready: {other:?}"),
    };
    let typed_reply = match tiler_protocol::world_admission::handle_report_decoded_checked(
        &mut engine,
        &decoded_bad,
        &[],
    )
    .outcome
    {
        tiler_core::world_engine::WorldOutcome::Accepted(reply) => reply,
        other => panic!("typed accepted: {other:?}"),
    };

    let broker_scopes = broker_reply["scopes"].as_array().expect("scopes");
    let dp1_scope = broker_scopes
        .iter()
        .find(|s| s["scope"]["kind"] == "output" && s["scope"]["out"] == "DP-1")
        .expect("DP-1 scope");
    let dp2_scope = broker_scopes
        .iter()
        .find(|s| s["scope"]["kind"] == "output" && s["scope"]["out"] == "DP-2")
        .expect("DP-2 scope");
    assert_eq!(dp1_scope["auth"], "controlled");
    assert_eq!(dp2_scope["auth"], "hold");
    assert_eq!(dp2_scope["reason"], "unreadable");

    let broker_wins = broker_reply["windows"].as_array().expect("windows");
    let b_win_a = broker_wins
        .iter()
        .find(|w| w["win"] == "win-a")
        .expect("win-a");
    let b_win_b = broker_wins
        .iter()
        .find(|w| w["win"] == "win-b")
        .expect("win-b");
    assert!(
        typed_reply.ready,
        "typed_reply not ready: scopes={:?}",
        typed_reply.scopes
    );
    let t_win_a = typed_reply
        .windows
        .iter()
        .find(|w| w.output.0 == "DP-1")
        .unwrap_or_else(|| panic!("typed DP-1 window in {:?}", typed_reply.windows));
    let t_win_b = typed_reply
        .windows
        .iter()
        .find(|w| w.output.0 == "DP-2")
        .unwrap_or_else(|| panic!("typed DP-2 window in {:?}", typed_reply.windows));

    assert_eq!(b_win_a["frame_auth"], "controlled");
    assert!(b_win_a["frame"].is_array());
    assert_eq!(
        b_win_a["frame"],
        serde_json::json!([
            t_win_a.effective_frame.unwrap().x,
            t_win_a.effective_frame.unwrap().y,
            t_win_a.effective_frame.unwrap().w,
            t_win_a.effective_frame.unwrap().h,
        ])
    );
    assert_eq!(b_win_b["frame_auth"], "hold");
    assert!(b_win_b["frame"].is_null());
    assert!(b_win_b["alloc"].is_null());
    assert!(t_win_b.effective_frame.is_none());
    assert!(t_win_b.allocation.is_none());
    let desired = broker_reply["intentDesired"]
        .as_array()
        .expect("intentDesired");
    assert_eq!(desired.len(), typed_reply.intent_desired.len());
    assert!(!desired.iter().any(|d| d["win"] == "win-b"));
}

#[test]
fn gnome_null_scale_screen_row_holds_narrowly_restores_and_never_promotes_held_primary() {
    // Exact GNOME producer shape ("o-<connector>" outs, real scale on
    // healthy rows, explicit "scale":null on the held row, complete
    // window inventory throughout) through broker decoder + core.
    let (service, generation) = discovered_service();
    let make_report = |primary: &str,
                       scale_a: &str,
                       complete_a: bool,
                       scale_b: &str,
                       complete_b: bool|
     -> String {
        let native_a = format!(
            "{{\"out\":\"o-DP-1\",\"order\":[\"{UUID_A}\"],\"current\":\"{UUID_A}\",\
              \"occupancy\":[{{\"native\":\"{UUID_A}\",\"count\":1}}],\"currentKnown\":true,\"detachedCurrent\":null}}"
        );
        let native_b = format!(
            "{{\"out\":\"o-HDMI-1\",\"order\":[\"{UUID_B}\"],\"current\":\"{UUID_B}\",\
              \"occupancy\":[{{\"native\":\"{UUID_B}\",\"count\":1}}],\"currentKnown\":true,\"detachedCurrent\":null}}"
        );
        format!(
            "{{\"screens\":[\
              {{\"out\":\"o-DP-1\",\"full\":[0,0,800,600],\"work\":[0,0,800,600],\"complete\":{complete_a},\"scale\":{scale_a},\
                \"identity\":{{\"manufacturer\":null,\"model\":null,\"serial\":null,\"connector\":\"DP-1\"}}}},\
              {{\"out\":\"o-HDMI-1\",\"full\":[800,0,800,600],\"work\":[800,0,800,600],\"complete\":{complete_b},\"scale\":{scale_b},\
                \"identity\":{{\"manufacturer\":null,\"model\":null,\"serial\":null,\"connector\":\"HDMI-1\"}}}}],\
              \"windows\":[{},{}],\"closed\":[],\"native\":[{native_a},{native_b}],\"focused\":\"win-a\",\"foregroundKnown\":true,\
              \"complete\":true,\"gesture\":false,\"cursor\":[100,100],\"pointerActivity\":null,\"warpSpent\":null,\
              \"actionForeground\":\"o-DP-1\",\"actionCached\":\"o-DP-1\",\"actionOutputs\":[\"o-DP-1\",\"o-HDMI-1\"],\
              \"primary\":\"{primary}\",\"presentation\":{},\"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\
              \"focusChanges\":null,\"rendererInput\":null}}",
            window_json("win-a", "[0,0,400,300]", Some(UUID_A))
                .replace("\"out\":\"DP-1\"", "\"out\":\"o-DP-1\""),
            window_json("win-b", "[800,0,400,300]", Some(UUID_B))
                .replace("\"out\":\"DP-1\"", "\"out\":\"o-HDMI-1\""),
            disabled_presentation()
        )
    };
    let wrap_flat = |inner: &str, seq: u64| -> String {
        inner.replacen(
            "{",
            &format!(
                "{{\"v\":4,\"adapter\":\"{ADAPTER}\",\"gen\":\"gen-1\",\
                  \"obs\":\"{seq}\",\"reqSeq\":\"{seq}\",\"req\":\"req-{seq}\",\
                  \"cmdSeq\":null,\"command\":null,"
            ),
            1,
        )
    };
    let scope_of = |reply: &serde_json::Value, out: &str| -> serde_json::Value {
        reply["scopes"]
            .as_array()
            .expect("scopes")
            .iter()
            .find(|s| s["scope"]["kind"] == "output" && s["scope"]["out"] == out)
            .unwrap_or_else(|| panic!("{out} scope in {reply}"))
            .clone()
    };
    let window_of = |reply: &serde_json::Value, win: &str| -> serde_json::Value {
        reply["windows"]
            .as_array()
            .expect("windows")
            .iter()
            .find(|w| w["win"] == win)
            .unwrap_or_else(|| panic!("{win} window in {reply}"))
            .clone()
    };

    // Seq 1: both healthy at their real scales; both controlled.
    let ready = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                1,
                1,
                &make_report("o-DP-1", "1.25", true, "1", true),
            ))
            .expect("ready both-good"),
    );
    assert_eq!(ready["ready"], true, "ready reply: {ready}");
    assert_eq!(window_of(&ready, "win-a")["frame_auth"], "controlled");
    assert_eq!(window_of(&ready, "win-b")["frame_auth"], "controlled");

    // Seq 2: o-HDMI-1 scale unreadable ("scale":null, as GNOME emits).
    // Only that output holds; the healthy sibling still plans, win-b
    // rides (no close, no rehoming), and inventory stays complete.
    let bad_secondary = make_report("o-DP-1", "1.25", true, "null", false);
    let decoded_bad =
        tiler_protocol::world_protocol::decode_report_v4(&wrap_flat(&bad_secondary, 2))
            .expect("decode null-scale report");
    assert_eq!(decoded_bad.report.screens.len(), 1);
    assert_eq!(decoded_bad.report.screens[0].output.0, "o-DP-1");
    assert_eq!(decoded_bad.report.held_screens.len(), 1);
    assert_eq!(decoded_bad.report.held_screens[0].output.0, "o-HDMI-1");
    assert_eq!(decoded_bad.report.windows.len(), 2);
    assert!(decoded_bad.report.inventory_complete);
    let held_reply = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &bad_secondary))
            .expect("held secondary beside healthy primary"),
    );
    assert_eq!(held_reply["ready"], true, "held reply: {held_reply}");
    assert_eq!(scope_of(&held_reply, "o-DP-1")["auth"], "controlled");
    let held_b_scope = scope_of(&held_reply, "o-HDMI-1");
    assert_eq!(held_b_scope["auth"], "hold");
    assert_eq!(held_b_scope["reason"], "unreadable");
    assert_eq!(window_of(&held_reply, "win-a")["frame_auth"], "controlled");
    assert!(window_of(&held_reply, "win-a")["frame"].is_array());
    let held_win_b = window_of(&held_reply, "win-b");
    assert_eq!(held_win_b["frame_auth"], "hold");
    assert!(held_win_b["frame"].is_null());
    assert!(held_win_b["alloc"].is_null());
    let desired = held_reply["intentDesired"]
        .as_array()
        .expect("intentDesired");
    assert!(!desired.iter().any(|d| d["win"] == "win-b"));

    // Seq 3: scale proved again; win-b restores in place (same
    // lifetime and output, no close/rehoming fired in between).
    let restored = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                3,
                3,
                &make_report("o-DP-1", "1.25", true, "1", true),
            ))
            .expect("restored"),
    );
    assert_eq!(window_of(&restored, "win-b")["frame_auth"], "controlled");
    assert!(window_of(&restored, "win-b")["frame"].is_array());

    // Seq 4: held primary. The designated primary rides held; core
    // authority must not promote the lone healthy secondary (it falls
    // back only when no held row rides), while the report is still
    // accepted beside the healthy sibling.
    let held_primary = make_report("o-DP-1", "null", false, "1", true);
    let held_primary_reply = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 4, 4, &held_primary))
            .expect("held primary beside healthy secondary"),
    );
    assert_eq!(
        held_primary_reply["ready"], true,
        "held-primary reply: {held_primary_reply}"
    );
    let held_a_scope = scope_of(&held_primary_reply, "o-DP-1");
    assert_eq!(held_a_scope["auth"], "hold");
    assert_eq!(held_a_scope["reason"], "unreadable");
    assert_eq!(
        scope_of(&held_primary_reply, "o-HDMI-1")["auth"],
        "controlled"
    );
    assert_eq!(
        window_of(&held_primary_reply, "win-a")["frame_auth"],
        "hold"
    );
    assert!(window_of(&held_primary_reply, "win-a")["frame"].is_null());
    assert_eq!(
        window_of(&held_primary_reply, "win-b")["frame_auth"],
        "controlled"
    );
}

#[test]
fn projected_tiled_windows_order_matches_bytewise_lifetime_across_12_leaves_over_broker() {
    let (service, generation) = discovered_service();
    let native_1 = format!(
        "{{\"out\":\"DP-1\",\"order\":[\"{UUID_A}\"],\"current\":\"{UUID_A}\",\
          \"occupancy\":[{{\"native\":\"{UUID_A}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}}"
    );
    let admission_order = [
        "win-11", "win-02", "win-10", "win-01", "win-09", "win-03", "win-08", "win-04", "win-07",
        "win-05", "win-06", "win-00",
    ];
    let mut windows_json = Vec::new();
    let mut last_reply = serde_json::Value::Null;
    for (idx, id) in admission_order.iter().enumerate() {
        let seq = u64::try_from(idx + 1).expect("seq");
        windows_json.push(window_json(id, "[0,0,400,300]", Some(UUID_A)));
        let inner = format!(
            "{{\"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1600,1200],\
              \"work\":[0,0,1600,1200],\"complete\":true,\"scale\":1,\
              \"identity\":{{\"manufacturer\":null,\"model\":null,\"serial\":null,\"connector\":null}}}}],\
              \"windows\":[{}],\"closed\":[],\"native\":[{native_1}],\"focused\":\"{id}\",\
              \"foregroundKnown\":true,\"complete\":true,\"gesture\":false,\"cursor\":[100,100],\
              \"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":\"DP-1\",\"actionCached\":\"DP-1\",\"actionOutputs\":[\"DP-1\"],\
              \"presentation\":{},\"intentRecords\":[],\"propertyAttempts\":[],\
              \"focusFeedback\":[],\"focusChanges\":null,\"rendererInput\":null}}",
            windows_json.join(","),
            disabled_presentation(),
        );
        last_reply = parse(
            &service
                .evaluate_capture(&capture(ADAPTER, &generation, seq, seq, &inner))
                .expect("evaluate_capture"),
        );
    }
    assert_eq!(last_reply["ready"], true, "reply: {last_reply}");
    let win_ids: Vec<&str> = last_reply["windows"]
        .as_array()
        .expect("windows array")
        .iter()
        .map(|w| w["win"].as_str().expect("win string"))
        .collect();
    assert_eq!(
        win_ids,
        vec![
            "win-00", "win-01", "win-02", "win-03", "win-04", "win-05", "win-06", "win-07",
            "win-08", "win-09", "win-10", "win-11",
        ]
    );
}

#[test]
fn projected_tiled_windows_preserve_nonlexical_workspace_ring_order_ws2_before_ws10_over_broker() {
    let (service, generation) = discovered_service();
    let order: Vec<String> = (1..=10).map(|i| format!("n-{i}")).collect();
    let order_json = order
        .iter()
        .map(|n| format!("\"{n}\""))
        .collect::<Vec<_>>()
        .join(",");
    let occupancy_json = order
        .iter()
        .map(|n| format!("{{\"native\":\"{n}\",\"count\":null}}"))
        .collect::<Vec<_>>()
        .join(",");
    let native = format!(
        "{{\"out\":\"DP-1\",\"order\":[{order_json}],\"current\":\"n-2\",\"occupancy\":[{occupancy_json}],\"currentKnown\":true,\"detachedCurrent\":null}}"
    );
    let inner = inner_report(
        &[
            window_json("win-b2", "[0,0,400,300]", Some("n-2")),
            window_json("win-a2", "[0,0,400,300]", Some("n-2")),
            window_json("win-b10", "[0,0,400,300]", Some("n-10")),
            window_json("win-a10", "[0,0,400,300]", Some("n-10")),
        ],
        true,
        true,
        &native,
    );

    let final_reply = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
            .expect("final"),
    );
    assert_eq!(final_reply["ready"], true);
    let pairs: Vec<(&str, &str)> = final_reply["windows"]
        .as_array()
        .expect("windows array")
        .iter()
        .map(|w| {
            (
                w["ws"].as_str().expect("ws"),
                w["win"].as_str().expect("win"),
            )
        })
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("ws-2", "win-a2"),
            ("ws-2", "win-b2"),
            ("ws-10", "win-a10"),
            ("ws-10", "win-b10"),
        ]
    );
}

#[test]
fn unit_p_service_and_dbus_error_classification_and_recovery() {
    use tiler_broker::planner_service::PlannerError;
    use tiler_broker::world_service::{WORLD_SERVICE_MAX_REQUEST, WorldServiceError};
    use zbus::DBusError;

    // 1. D-Bus error name separation: InvalidReply ("reply-invalid") vs Unavailable.
    let invalid_err = PlannerError::InvalidReply("reply-invalid".to_owned());
    assert_eq!(invalid_err.name(), "com.omnitiler.Planner1.InvalidReply");
    assert_eq!(invalid_err.description(), Some("reply-invalid"));
    let unavail_err = PlannerError::Unavailable("reply exceeds size bound".to_owned());
    assert_eq!(unavail_err.name(), "com.omnitiler.Planner1.Unavailable");

    // 2. Real service: inbound oversize stays WorldServiceError::Oversized separate from snapshot-invalid.
    let (service, generation) = discovered_service();
    let inner = inner_report(
        &[window_json("win-a", "[0,0,400,300]", None)],
        true,
        true,
        "",
    );
    let cap1 = capture(ADAPTER, &generation, 1, 1, &inner);
    let r1 = parse(&service.evaluate_capture(&cap1).expect("cap1"));
    assert_eq!(r1["rev"], "1");

    let huge = " ".repeat(WORLD_SERVICE_MAX_REQUEST + 1);
    assert_eq!(
        service
            .evaluate_capture(&huge)
            .expect_err("inbound oversize"),
        WorldServiceError::Oversized
    );
}

#[test]
fn global_unique_swap_minimized_incoming_and_outgoing_over_checked_broker() {
    let make_inner = |windows: &[String], focused: &str| -> String {
        let windows_json = windows.join(",");
        format!(
            "{{\
              \"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
              \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
              \"identity\":{{\"manufacturer\":null,\"model\":null,\
              \"serial\":null,\"connector\":null}}}},\
              {{\"out\":\"DP-2\",\"full\":[1920,0,1920,1080],\
              \"work\":[1920,0,1920,1040],\"complete\":true,\"scale\":1,\
              \"identity\":{{\"manufacturer\":null,\"model\":null,\
              \"serial\":null,\"connector\":null}}}}],\
              \"windows\":[{windows_json}],\"closed\":[],\
              \"native\":[{{\"out\":\"DP-1\",\"order\":[\"{UUID_A}\",\"{UUID_B}\",\"{UUID_C}\",\"{UUID_D}\"],\
              \"current\":\"{UUID_A}\",\"occupancy\":[{{\"native\":\"{UUID_A}\",\"count\":null}},{{\"native\":\"{UUID_B}\",\"count\":null}},{{\"native\":\"{UUID_C}\",\"count\":null}},{{\"native\":\"{UUID_D}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}},\
              {{\"out\":\"DP-2\",\"order\":[\"{UUID_A}\",\"{UUID_B}\",\"{UUID_C}\",\"{UUID_D}\"],\
              \"current\":\"{UUID_B}\",\"occupancy\":[{{\"native\":\"{UUID_A}\",\"count\":null}},{{\"native\":\"{UUID_B}\",\"count\":null}},{{\"native\":\"{UUID_C}\",\"count\":null}},{{\"native\":\"{UUID_D}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}}],\
              \"focused\":\"{focused}\",\"foregroundKnown\":true,\
              \"complete\":true,\"gesture\":false,\
              \"cursor\":null,\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\"actionCached\":null,\
              \"actionOutputs\":[\"DP-1\",\"DP-2\"],\
              \"presentation\":{},\
              \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\
              \"rendererInput\":null}}",
            disabled_presentation()
        )
    };
    let tiled = |win: &str, out: &str, rect: &str, native: &str| -> String {
        window_json(win, rect, Some(native))
            .replace("\"out\":\"DP-1\"", &format!("\"out\":\"{out}\""))
    };
    let minimized = |win: &str, out: &str, native: &str| -> String {
        window_json(win, "[0,0,400,300]", Some(native))
            .replace("\"out\":\"DP-1\"", &format!("\"out\":\"{out}\""))
            .replace("\"rect\":[0,0,400,300]", "\"rect\":null")
            .replace("\"minimized\":false", "\"minimized\":true")
    };
    fn find_row<'a>(reply: &'a serde_json::Value, win: &str) -> &'a serde_json::Value {
        reply["windows"]
            .as_array()
            .expect("windows array")
            .iter()
            .find(|r| r["win"] == win)
            .unwrap_or_else(|| panic!("missing window {win}: {reply}"))
    }

    // 1. Incoming minimized: DP-1 has A1/A2 tiled; DP-2 has B1 minimized + B2 focused tiled.
    let (service, generation) = discovered_equal_count_service_with_mode("global-unique");
    let incoming_inner = make_inner(
        &[
            tiled("win-a1", "DP-1", "[0,0,960,1040]", UUID_A),
            tiled("win-a2", "DP-1", "[960,0,960,1040]", UUID_A),
            minimized("win-b1", "DP-2", UUID_B),
            tiled("win-b2", "DP-2", "[1920,0,1920,1040]", UUID_B),
        ],
        "win-b2",
    );
    let r1 = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &incoming_inner))
            .expect("cap1"),
    );
    let view_a = r1["outputs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["out"] == "DP-1")
        .unwrap()["view"]
        .as_str()
        .unwrap()
        .to_owned();
    let view_b = r1["outputs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["out"] == "DP-2")
        .unwrap()["view"]
        .as_str()
        .unwrap()
        .to_owned();
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "1",
                &format!("{{\"op\":\"select-workspace\",\"out\":\"DP-1\",\"ws\":\"{view_b}\"}}"),
            ),
        )
        .expect("queue swap");
    let swapped = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &incoming_inner))
            .expect("swap"),
    );
    assert_eq!(swapped["windows"].as_array().unwrap().len(), 4, "{swapped}");
    for win in ["win-a1", "win-a2"] {
        let row = find_row(&swapped, win);
        assert_eq!(row["out"], "DP-2", "{win}: {row}");
        assert_eq!(row["ws"], view_a, "{win}: {row}");
        assert_eq!(row["member_auth"], "controlled", "{win}: {row}");
        assert_eq!(row["frame_auth"], "controlled", "{win}: {row}");
        assert!(!row["alloc"].is_null(), "{win}: {row}");
    }
    let b1 = find_row(&swapped, "win-b1");
    assert_eq!(b1["out"], "DP-1", "{b1}");
    assert_eq!(b1["ws"], view_b, "{b1}");
    assert_eq!(b1["member_auth"], "controlled", "{b1}");
    assert_eq!(b1["frame_auth"], "hold", "{b1}");
    assert_eq!(b1["frame_hold"], "minimized", "{b1}");
    assert!(b1["alloc"].is_null(), "{b1}");
    let b2 = find_row(&swapped, "win-b2");
    assert_eq!(b2["out"], "DP-1", "{b2}");
    assert_eq!(b2["ws"], view_b, "{b2}");
    assert_eq!(b2["member_auth"], "controlled", "{b2}");
    assert_eq!(b2["frame_auth"], "controlled", "{b2}");
    assert!(!b2["alloc"].is_null(), "{b2}");
    assert_eq!(swapped["focusRequest"]["target"], "win-b2", "{swapped}");

    // 2. Outgoing minimized: DP-1 has A1 minimized + A2 focused tiled; DP-2 has B1/B2 tiled.
    let (service2, gen2) = discovered_equal_count_service_with_mode("global-unique");
    let outgoing_inner = make_inner(
        &[
            minimized("win-a1", "DP-1", UUID_A),
            tiled("win-a2", "DP-1", "[0,0,1920,1040]", UUID_A),
            tiled("win-b1", "DP-2", "[1920,0,960,1040]", UUID_B),
            tiled("win-b2", "DP-2", "[2880,0,960,1040]", UUID_B),
        ],
        "win-a2",
    );
    let r2 = parse(
        &service2
            .evaluate_capture(&capture(ADAPTER, &gen2, 1, 1, &outgoing_inner))
            .expect("cap1"),
    );
    let ov_a = r2["outputs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["out"] == "DP-1")
        .unwrap()["view"]
        .as_str()
        .unwrap()
        .to_owned();
    let ov_b = r2["outputs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["out"] == "DP-2")
        .unwrap()["view"]
        .as_str()
        .unwrap()
        .to_owned();
    service2
        .queue_command(
            SENDER_A,
            &queue_req(
                &gen2,
                "panel-1",
                "1",
                &format!("{{\"op\":\"select-workspace\",\"out\":\"DP-1\",\"ws\":\"{ov_b}\"}}"),
            ),
        )
        .expect("queue swap");
    let swapped2 = parse(
        &service2
            .evaluate_capture(&capture(ADAPTER, &gen2, 2, 2, &outgoing_inner))
            .expect("swap"),
    );
    assert_eq!(
        swapped2["windows"].as_array().unwrap().len(),
        4,
        "{swapped2}"
    );
    let oa1 = find_row(&swapped2, "win-a1");
    assert_eq!(oa1["out"], "DP-2", "{oa1}");
    assert_eq!(oa1["ws"], ov_a, "{oa1}");
    assert_eq!(oa1["member_auth"], "controlled", "{oa1}");
    assert_eq!(oa1["frame_auth"], "hold", "{oa1}");
    assert_eq!(oa1["frame_hold"], "minimized", "{oa1}");
    assert!(oa1["alloc"].is_null(), "{oa1}");
    let oa2 = find_row(&swapped2, "win-a2");
    assert_eq!(oa2["out"], "DP-2", "{oa2}");
    assert_eq!(oa2["ws"], ov_a, "{oa2}");
    assert_eq!(oa2["member_auth"], "controlled", "{oa2}");
    assert_eq!(oa2["frame_auth"], "controlled", "{oa2}");
    assert!(!oa2["alloc"].is_null(), "{oa2}");
    for win in ["win-b1", "win-b2"] {
        let row = find_row(&swapped2, win);
        assert_eq!(row["out"], "DP-1", "{win}: {row}");
        assert_eq!(row["ws"], ov_b, "{win}: {row}");
        assert_eq!(row["member_auth"], "controlled", "{win}: {row}");
        assert_eq!(row["frame_auth"], "controlled", "{win}: {row}");
        assert!(!row["alloc"].is_null(), "{win}: {row}");
    }
}

#[test]
fn global_unique_swap_float_carries_member_auth_without_frame_write_over_checked_broker() {
    let make_inner = |windows: &[String], focused: &str| -> String {
        let windows_json = windows.join(",");
        format!(
            "{{\
              \"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
              \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
              \"identity\":{{\"manufacturer\":null,\"model\":null,\
              \"serial\":null,\"connector\":null}}}},\
              {{\"out\":\"DP-2\",\"full\":[1920,0,1920,1080],\
              \"work\":[1920,0,1920,1040],\"complete\":true,\"scale\":1,\
              \"identity\":{{\"manufacturer\":null,\"model\":null,\
              \"serial\":null,\"connector\":null}}}}],\
              \"windows\":[{windows_json}],\"closed\":[],\
              \"native\":[{{\"out\":\"DP-1\",\"order\":[\"{UUID_A}\",\"{UUID_B}\",\"{UUID_C}\",\"{UUID_D}\"],\
              \"current\":\"{UUID_A}\",\"occupancy\":[{{\"native\":\"{UUID_A}\",\"count\":null}},{{\"native\":\"{UUID_B}\",\"count\":null}},{{\"native\":\"{UUID_C}\",\"count\":null}},{{\"native\":\"{UUID_D}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}},\
              {{\"out\":\"DP-2\",\"order\":[\"{UUID_A}\",\"{UUID_B}\",\"{UUID_C}\",\"{UUID_D}\"],\
              \"current\":\"{UUID_B}\",\"occupancy\":[{{\"native\":\"{UUID_A}\",\"count\":null}},{{\"native\":\"{UUID_B}\",\"count\":null}},{{\"native\":\"{UUID_C}\",\"count\":null}},{{\"native\":\"{UUID_D}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}}],\
              \"focused\":\"{focused}\",\"foregroundKnown\":true,\
              \"complete\":true,\"gesture\":false,\
              \"cursor\":null,\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\"actionCached\":null,\
              \"actionOutputs\":[\"DP-1\",\"DP-2\"],\
              \"presentation\":{},\
              \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\
              \"rendererInput\":null}}",
            disabled_presentation()
        )
    };
    let tiled = |win: &str, out: &str, rect: &str, native: &str| -> String {
        window_json(win, rect, Some(native))
            .replace("\"out\":\"DP-1\"", &format!("\"out\":\"{out}\""))
    };
    let float = |win: &str, out: &str, rect: &str, native: &str| -> String {
        window_json(win, rect, Some(native))
            .replace("\"out\":\"DP-1\"", &format!("\"out\":\"{out}\""))
            .replace("\"transient\":false", "\"transient\":true")
    };
    fn find_row<'a>(reply: &'a serde_json::Value, win: &str) -> &'a serde_json::Value {
        reply["windows"]
            .as_array()
            .expect("windows array")
            .iter()
            .find(|r| r["win"] == win)
            .unwrap_or_else(|| panic!("missing window {win}: {reply}"))
    }
    let assert_carried_float = |reply: &serde_json::Value, view_a: &str| {
        let has_migration = reply["transfers"]
            .as_array()
            .expect("transfers array")
            .iter()
            .any(|t| t["kind"] == "migration" && t["out"] == "DP-2" && t["ws"] == view_a);
        assert!(
            has_migration,
            "outstanding migration to DP-2/{view_a}: {}",
            reply["transfers"]
        );
        let row = find_row(reply, "win-af");
        assert_eq!(row["out"], "DP-2", "{row}");
        assert_eq!(row["ws"], view_a, "{row}");
        assert_eq!(row["floating"], true, "{row}");
        assert_eq!(row["member_auth"], "controlled", "{row}");
        assert_eq!(row["member_hold"], "", "{row}");
        assert_eq!(row["frame_auth"], "untouched", "{row}");
        assert_eq!(row["frame_hold"], "", "{row}");
        assert!(row["alloc"].is_null(), "{row}");
        assert_eq!(row["frame_op"], "", "{row}");
    };

    let (service, generation) = discovered_equal_count_service_with_mode("global-unique");
    let inner = make_inner(
        &[
            tiled("win-a1", "DP-1", "[0,0,1920,1040]", UUID_A),
            float("win-af", "DP-1", "[200,150,400,300]", UUID_A),
            tiled("win-b1", "DP-2", "[1920,0,1920,1040]", UUID_B),
        ],
        "win-a1",
    );
    let r1 = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
            .expect("cap1"),
    );
    let view_a = r1["outputs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["out"] == "DP-1")
        .unwrap()["view"]
        .as_str()
        .unwrap()
        .to_owned();
    let view_b = r1["outputs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|o| o["out"] == "DP-2")
        .unwrap()["view"]
        .as_str()
        .unwrap()
        .to_owned();
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "1",
                &format!("{{\"op\":\"select-workspace\",\"out\":\"DP-1\",\"ws\":\"{view_b}\"}}"),
            ),
        )
        .expect("queue swap");
    let issuing = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &inner))
            .expect("issuing swap"),
    );
    assert_carried_float(&issuing, &view_a);

    let delayed = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 3, 3, &inner))
            .expect("delayed capture"),
    );
    assert_carried_float(&delayed, &view_a);
}

#[test]
fn ac3_cross_client_fifo_and_issuer_specific_settlements() {
    let (service, generation) = discovered_service();
    let native = "{\"out\":\"DP-1\",\"order\":[\"n-1\"],\"current\":\"n-1\",\"occupancy\":[{\"native\":\"n-1\",\"count\":null}],\"currentKnown\":true,\"detachedCurrent\":null}";
    let inner = inner_report(
        &[
            window_json("win-a", "[0,0,960,1040]", Some("n-1")),
            window_json("win-b", "[960,0,960,1040]", Some("n-1")),
        ],
        true,
        true,
        native,
    );
    let seed = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &inner))
            .expect("seed"),
    );
    assert_eq!(seed["ready"], true);

    // Single authenticated sender SENDER_A, separate issuer namespaces:
    // file client-a local 9 (focus unknown) BEFORE client-b local 1 (focus known).
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "client-a",
                "9",
                "{\"op\":\"focus\",\"win\":\"win-missing\"}",
            ),
        )
        .expect("queue a");
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "client-b",
                "1",
                "{\"op\":\"focus\",\"win\":\"win-b\"}",
            ),
        )
        .expect("queue b");

    let reply = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &inner))
            .expect("drain"),
    );

    let res_a = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "client-a", "9"))
            .expect("take a"),
    );
    assert_eq!(res_a["outcome"], "failed", "{res_a}");
    assert_eq!(res_a["kind"], "focus-unknown", "{res_a}");

    let res_b = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "client-b", "1"))
            .expect("take b"),
    );
    assert_eq!(res_b["outcome"], "ready", "{res_b}");
    assert_eq!(reply["focusRequest"]["target"], "win-b", "{reply}");
    let g_a: u64 = res_a["globalCmd"].as_str().unwrap().parse().unwrap();
    let g_b: u64 = res_b["globalCmd"].as_str().unwrap().parse().unwrap();
    assert!(
        g_a < g_b,
        "client-a local 9 executed before client-b local 1: {g_a} vs {g_b}"
    );
}

#[test]
fn a5_supported_routes_refuse_v3_and_frozen_v4_missing_property_attempts() {
    let (service, generation) = discovered_service();

    // v3 message refuses across supported discover/capture/queue/take routes.
    let v3_handshake = handshake_req("a", "r-0").replacen("\"v\":4", "\"v\":3", 1);
    let d_reply = parse(&service.discover(&v3_handshake).expect("in-band"));
    assert_eq!(d_reply["outcome"], "rejected", "{d_reply}");
    assert_eq!(d_reply["kind"], "malformed", "{d_reply}");

    let v3_capture = "{\"v\":3,\"adapter\":\"a\",\"gen\":\"g\",\"source\":\"s-1\",\
        \"sourceSeq\":\"1\",\"nativeInvalid\":\"1\",\"report\":{\"v\":4}}";
    let c_reply = parse(&service.evaluate_capture(v3_capture).expect("in-band"));
    assert_eq!(c_reply["outcome"], "rejected", "{c_reply}");
    assert_eq!(c_reply["kind"], "unsupported-version", "{c_reply}");

    let v3_queue = format!(
        "{{\"v\":3,\"gen\":\"{generation}\",\"client\":\"c-1\",\"clientCmd\":\"1\",\
          \"command\":{{\"op\":\"focus\",\"win\":\"win-a\"}}}}"
    );
    let q_reply = parse(&service.queue_command(SENDER_A, &v3_queue).expect("in-band"));
    assert_eq!(q_reply["outcome"], "rejected", "{q_reply}");
    assert_eq!(q_reply["kind"], "unsupported-version", "{q_reply}");

    let v3_take =
        format!("{{\"v\":3,\"gen\":\"{generation}\",\"client\":\"c-1\",\"clientCmd\":\"1\"}}");
    let t_reply = parse(&service.take_result(SENDER_A, &v3_take).expect("in-band"));
    assert_eq!(t_reply["outcome"], "rejected", "{t_reply}");
    assert_eq!(t_reply["kind"], "unsupported-version", "{t_reply}");

    // Frozen v4 report missing the required `propertyAttempts` lane refuses.
    let valid_inner = inner_report(
        &[window_json("win-a", "[0,0,400,300]", None)],
        true,
        false,
        "win-a",
    );
    let missing_attempts_inner = valid_inner.replace("\"propertyAttempts\":[],", "");
    assert_ne!(valid_inner, missing_attempts_inner);
    let frozen_v4_capture = capture(ADAPTER, &generation, 1, 1, &missing_attempts_inner);
    let frozen_reply = parse(
        &service
            .evaluate_capture(&frozen_v4_capture)
            .expect("in-band"),
    );
    assert_eq!(frozen_reply["outcome"], "rejected", "{frozen_reply}");
    assert_eq!(frozen_reply["kind"], "malformed", "{frozen_reply}");
}

#[test]
fn edge_output_unrepresentable_underlay_hides_without_blocking_ready_or_neighbor() {
    let service = WorldService::new();
    let handshake =
        handshake_req(ADAPTER, "req-0").replacen("\"hostOwned\":true", "\"hostOwned\":false", 1);
    let discovery = parse(&service.discover(&handshake).expect("handshake routes"));
    let generation = discovery["gen"].as_str().expect("gen").to_owned();
    let settings_body = format!(
        "{{\"type\":\"settings\",\"v\":4,\"adapter\":\"{ADAPTER}\",\
          \"gen\":\"{generation}\",\"req\":\"settings-0\",\"rev\":\"1\",\
          \"values\":{{\"mode\":\"per-output-local\",\"gap\":8,\"outer\":8,\
          \"underlayExtension\":32,\"bornMaximized\":\"tile-on-launch\"}}}}"
    );
    let settings = parse(&service.discover(&settings_body).expect("settings routes"));
    assert_eq!(settings["status"], "accepted", "{settings}");

    let win_a = window_json("win-a", "[-32760,8,948,1024]", None);
    let win_b = window_json("win-b", "[-31804,8,948,1024]", None);
    let win_c = window_json("win-c", "[8,8,1904,1024]", None).replacen(
        "\"out\":\"DP-1\"",
        "\"out\":\"HDMI-1\"",
        1,
    );
    let windows = format!("{win_a},{win_b},{win_c}");
    let make_inner = |obs: u64| {
        format!(
            "{{\
              \"screens\":[\
                {{\"out\":\"DP-1\",\"full\":[-32768,0,1920,1080],\
                  \"work\":[-32768,0,1920,1040],\"complete\":true,\"scale\":1,\
                  \"identity\":{{\"manufacturer\":null,\"model\":null,\
                  \"serial\":null,\"connector\":null}}}},\
                {{\"out\":\"HDMI-1\",\"full\":[0,0,1920,1080],\
                  \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
                  \"identity\":{{\"manufacturer\":null,\"model\":null,\
                  \"serial\":null,\"connector\":null}}}}\
              ],\
              \"windows\":[{windows}],\"closed\":[],\"native\":[],\
              \"focused\":\"win-a\",\"foregroundKnown\":true,\
              \"complete\":true,\"gesture\":false,\
              \"cursor\":null,\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\"actionCached\":null,\
              \"actionOutputs\":[\"DP-1\",\"HDMI-1\"],\
              \"presentation\":{{\"foreground\":\"win-a\",\"minimized\":false,\
                \"maximized\":false,\"fullscreen\":false,\"hostHidden\":false,\
                \"hiddenWorkspace\":false,\"frame\":[-32760,8,948,1024],\
                \"chordHeld\":true,\"moveWindow\":\"\",\
                \"pagerOrder\":[],\"pagerFrames\":[],\
                \"witness\":{{\"win\":\"win-a\",\"obs\":\"{obs}\",\
                  \"frame\":[-32760,8,948,1024],\"foreground\":\"win-a\"}},\
                \"foregroundOut\":\"DP-1\"}},\
              \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\
              \"rendererInput\":null}}"
        )
    };

    let raw_1 = service
        .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &make_inner(1)))
        .expect("capture 1");
    let reply_1 = parse(&raw_1);
    assert_eq!(reply_1["ready"], true, "{reply_1}");

    let raw_2 = service
        .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &make_inner(2)))
        .expect("capture 2");
    assert!(
        raw_2.contains("\"reason\":\"unrepresentable\""),
        "wire bytes carry unrepresentable reason: {raw_2}"
    );
    let reply_2 = parse(&raw_2);
    assert_eq!(reply_2["ready"], true, "{reply_2}");
    assert_eq!(
        reply_2["presentation"]["underlay"]["status"], "hidden",
        "{reply_2}"
    );
    assert_eq!(
        reply_2["presentation"]["underlay"]["reason"], "unrepresentable",
        "{reply_2}"
    );
    let scopes_2 = reply_2["scopes"].as_array().expect("scopes array");
    assert!(
        scopes_2.iter().any(|row| {
            row["scope"]["kind"] == "output"
                && row["scope"]["out"] == "HDMI-1"
                && row["auth"] == "controlled"
        }),
        "healthy neighbor HDMI-1 retains controlled authority: {reply_2}"
    );

    let queued = parse(
        &service
            .queue_command(
                SENDER_A,
                &queue_req(
                    &generation,
                    "client-a",
                    "1",
                    "{\"op\":\"focus\",\"win\":\"win-c\"}",
                ),
            )
            .expect("queue focus"),
    );
    assert_eq!(queued["outcome"], "queued", "{queued}");

    let raw_3 = service
        .evaluate_capture(&capture(ADAPTER, &generation, 3, 3, &make_inner(3)))
        .expect("capture 3");
    assert!(
        raw_3.contains("\"reason\":\"unrepresentable\""),
        "chord remains held on fresh capture 3: {raw_3}"
    );
    let reply_3 = parse(&raw_3);
    assert_eq!(reply_3["ready"], true, "{reply_3}");
    assert_eq!(
        reply_3["presentation"]["underlay"]["reason"], "unrepresentable",
        "{reply_3}"
    );
    assert_eq!(reply_3["focusRequest"]["target"], "win-c", "{reply_3}");

    let taken = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "client-a", "1"))
            .expect("take focus result"),
    );
    assert_eq!(taken["outcome"], "ready", "{taken}");
}

#[test]
fn migration_refill_parent_carries_through_issuing_and_retained_checked_broker() {
    let (service, generation) = discovered_equal_count_service_with_mode("per-output-local");
    let make_inner = || -> String {
        let win_a = window_json("win-a1", "[0,0,1920,1040]", Some(UUID_A));
        let win_b = window_json("win-b1", "[1920,0,1920,1040]", Some(UUID_C))
            .replace("\"out\":\"DP-1\"", "\"out\":\"DP-2\"");
        format!(
            "{{\
              \"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
              \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
              \"identity\":{{\"manufacturer\":null,\"model\":null,\
              \"serial\":null,\"connector\":null}}}},\
              {{\"out\":\"DP-2\",\"full\":[1920,0,1920,1080],\
              \"work\":[1920,0,1920,1040],\"complete\":true,\"scale\":1,\
              \"identity\":{{\"manufacturer\":null,\"model\":null,\
              \"serial\":null,\"connector\":null}}}}],\
              \"windows\":[{win_a},{win_b}],\"closed\":[],\
              \"native\":[{{\"out\":\"DP-1\",\"order\":[\"{UUID_A}\",\"{UUID_B}\"],\
              \"current\":\"{UUID_A}\",\"occupancy\":[{{\"native\":\"{UUID_A}\",\"count\":null}},{{\"native\":\"{UUID_B}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}},\
              {{\"out\":\"DP-2\",\"order\":[\"{UUID_C}\",\"{UUID_D}\"],\
              \"current\":\"{UUID_C}\",\"occupancy\":[{{\"native\":\"{UUID_C}\",\"count\":null}},{{\"native\":\"{UUID_D}\",\"count\":null}}],\"currentKnown\":true,\"detachedCurrent\":null}}],\
              \"focused\":\"win-a1\",\"foregroundKnown\":true,\
              \"complete\":true,\"gesture\":false,\
              \"cursor\":null,\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\"actionCached\":null,\
              \"actionOutputs\":[\"DP-1\",\"DP-2\"],\
              \"presentation\":{},\
              \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\
              \"rendererInput\":null}}",
            disabled_presentation()
        )
    };

    let seed = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &make_inner()))
            .expect("seed"),
    );
    assert_eq!(seed["ready"], true, "seed reply ready: {seed}");
    assert!(
        seed["scopes"]
            .as_array()
            .expect("scopes")
            .iter()
            .all(|s| s["auth"] == "controlled"),
        "supported capabilities / controlled scopes: {seed}"
    );

    let queued = parse(
        &service
            .queue_command(
                SENDER_A,
                &queue_req(
                    &generation,
                    "panel-1",
                    "1",
                    "{\"op\":\"migrate-directional\",\"direction\":\"right\"}",
                ),
            )
            .expect("queue migrate"),
    );
    assert_eq!(
        queued["outcome"], "queued",
        "queue outcome accepted: {queued}"
    );

    let assert_parent_link = |reply: &serde_json::Value, phase: &str| {
        let transfers = reply["transfers"].as_array().expect("transfers array");
        let migration = transfers
            .iter()
            .find(|t| t["kind"] == "migration")
            .unwrap_or_else(|| panic!("{phase}: missing migration transfer: {transfers:?}"));
        assert!(
            migration["parent"].is_null(),
            "{phase}: migration parent must be null: {migration}"
        );
        let mig_op = migration["op"].as_str().expect("migration op");
        let refill = transfers
            .iter()
            .find(|t| t["kind"] == "view" && t["parent"].as_str() == Some(mig_op))
            .unwrap_or_else(|| panic!("{phase}: missing paired refill transfer: {transfers:?}"));
        assert_eq!(refill["out"], "DP-1", "{phase}: refill targets source DP-1");
        for row in transfers {
            if row["op"] != refill["op"] {
                assert!(
                    row["parent"].is_null(),
                    "{phase}: non-refill row must have null parent: {row}"
                );
            }
        }
        (
            mig_op.to_owned(),
            refill["op"].as_str().expect("refill op").to_owned(),
        )
    };

    let issuing = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &make_inner()))
            .expect("issuing capture"),
    );
    assert_eq!(issuing["ready"], true, "issuing reply ready: {issuing}");
    let (mig_op_1, refill_op_1) = assert_parent_link(&issuing, "issuing");

    let retained = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 3, 3, &make_inner()))
            .expect("retained capture"),
    );
    assert_eq!(retained["ready"], true, "retained reply ready: {retained}");
    let (mig_op_2, refill_op_2) = assert_parent_link(&retained, "retained");
    assert_eq!(mig_op_2, mig_op_1);
    assert_eq!(refill_op_2, refill_op_1);
}

#[test]
fn f4_post_drain_pre_inspection_not_admitted_reparks_fifo_in_order() {
    let service = WorldService::new();
    let handshake =
        handshake_req(ADAPTER, "req-0").replacen("\"hostOwned\":true", "\"hostOwned\":false", 1);
    let discovery = parse(&service.discover(&handshake).expect("handshake routes"));
    let generation = discovery["gen"].as_str().expect("gen").to_owned();
    let settings = parse(&discover_settings(
        &service,
        ADAPTER,
        &generation,
        "settings-0",
    ));
    assert_eq!(settings["status"], "accepted", "{settings}");

    let win_a = window_json("win-a", "[0,0,960,1040]", None);
    let win_b = window_json("win-b", "[960,0,960,1040]", None);
    let valid_inner = inner_report(&[win_a, win_b], true, false, "").replacen(
        "\"focused\":\"\",\"foregroundKnown\":false",
        "\"focused\":\"win-a\",\"foregroundKnown\":true",
        1,
    );

    let seed = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &valid_inner))
            .expect("seed capture"),
    );
    assert_eq!(seed["ready"], true, "seed ready: {seed}");
    assert_eq!(seed["rev"], "1", "seed rev: {seed}");

    // Queue two valid noncommuting commands: focus win-b, then toggle-maximize currentFocus.
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "1",
                "{\"op\":\"focus\",\"win\":\"win-b\"}",
            ),
        )
        .expect("queue focus");
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "2",
                "{\"op\":\"toggle-maximize\",\"win\":{\"currentFocus\":true}}",
            ),
        )
        .expect("queue maximize");

    // Protocol-decodable capture carrying native evidence under a native-free handshake:
    // broker drains the FIFO, core refuses before queue inspection with NotAdmitted
    // (`native-without-capability`), and broker reparks both commands at FIFO head.
    let native_inner = inner_report(
        &[
            window_json("win-a", "[0,0,960,1040]", Some("ws-1")),
            window_json("win-b", "[960,0,960,1040]", Some("ws-1")),
        ],
        true,
        false,
        "",
    )
    .replacen(
        "\"focused\":\"\",\"foregroundKnown\":false",
        "\"focused\":\"win-a\",\"foregroundKnown\":true",
        1,
    );
    let refused = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 2, 2, &native_inner))
            .expect("in-band refusal"),
    );
    assert_eq!(refused["outcome"], "rejected", "{refused}");
    assert_eq!(refused["kind"], "snapshot-invalid", "{refused}");
    assert_eq!(refused["message"], "native-without-capability", "{refused}");

    for cmd_id in ["1", "2"] {
        let taken = parse(
            &service
                .take_result(SENDER_A, &take_req(&generation, "panel-1", cmd_id))
                .expect("in-band take"),
        );
        assert_eq!(
            taken["outcome"], "pending",
            "cmd {cmd_id} must remain pending after NotAdmitted refusal: {taken}"
        );
    }

    // Next valid fresh capture drains and executes both commands once in FIFO order.
    let accepted = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 3, 3, &valid_inner))
            .expect("accepted capture"),
    );
    assert_eq!(accepted["ready"], true, "accepted ready: {accepted}");
    assert_eq!(accepted["rev"], "2", "no revision skipped by NotAdmitted");

    let res_1 = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
            .expect("take 1"),
    );
    let res_2 = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "2"))
            .expect("take 2"),
    );
    assert_eq!(res_1["outcome"], "ready", "{res_1}");
    assert_eq!(res_2["outcome"], "ready", "{res_2}");
    let g_1: u64 = res_1["globalCmd"].as_str().unwrap().parse().unwrap();
    let g_2: u64 = res_2["globalCmd"].as_str().unwrap().parse().unwrap();
    assert!(g_1 < g_2, "FIFO order preserved: {g_1} vs {g_2}");

    assert_eq!(accepted["focusRequest"]["target"], "win-b", "{accepted}");
    let max_entry = |reply: &serde_json::Value, win: &str| {
        reply_row(reply, win)["state"]
            .as_array()
            .expect("state")
            .iter()
            .find(|s| s["property"] == "maximized" && s["value"] == true)
            .cloned()
    };
    let max_b = max_entry(&accepted, "win-b").unwrap_or_else(|| {
        panic!("focus B then maximize currentFocus must maximize win-b: {accepted}")
    });
    assert_eq!(
        max_b["cmdSeq"].as_str(),
        Some(res_2["globalCmd"].as_str().unwrap()),
        "win-b maximized state must record toggle-maximize cmdSeq: {max_b}"
    );
    assert!(
        max_entry(&accepted, "win-a").is_none(),
        "win-a must not be maximized: {accepted}"
    );

    // Follow-up fresh capture proves neither command re-executes (exactly once).
    let follow_up = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 4, 4, &valid_inner))
            .expect("follow-up capture"),
    );
    assert_eq!(follow_up["ready"], true, "{follow_up}");
    assert!(
        max_entry(&follow_up, "win-b").is_some(),
        "win-b stays maximized (toggle-maximize ran once): {follow_up}"
    );
    assert!(max_entry(&follow_up, "win-a").is_none());
}

#[test]
fn retained_membership_cap_checked_broker_refuses_preserves_fifo_and_recovers_on_close() {
    let service = WorldService::new();
    let handshake =
        handshake_req(ADAPTER, "req-0").replacen("\"hostOwned\":true", "\"hostOwned\":false", 1);
    let discovery = parse(&service.discover(&handshake).expect("handshake routes"));
    let generation = discovery["gen"].as_str().expect("gen").to_owned();
    let settings = parse(&discover_settings(
        &service,
        ADAPTER,
        &generation,
        "settings-0",
    ));
    assert_eq!(settings["status"], "accepted", "{settings}");

    let win_a = window_json("win-a", "[0,0,960,1040]", None);
    let win_b = window_json("win-b", "[960,0,960,1040]", None);
    let valid_inner = inner_report(&[win_a.clone(), win_b.clone()], true, false, "").replacen(
        "\"focused\":\"\",\"foregroundKnown\":false",
        "\"focused\":\"win-a\",\"foregroundKnown\":true",
        1,
    );

    let seed = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, 1, 1, &valid_inner))
            .expect("seed capture"),
    );
    assert_eq!(seed["ready"], true, "seed ready: {seed}");
    assert_eq!(seed["rev"], "1", "seed rev: {seed}");

    // Saturate retained lifetime membership to exactly 10,000 across 40
    // incomplete-inventory captures (2 initial + 39*250 + 248 = 10,000).
    let mut seq = 2u64;
    let mut next_id = 0usize;
    for batch_size in std::iter::repeat_n(250usize, 39).chain(std::iter::once(248)) {
        let wins: Vec<String> = (0..batch_size)
            .map(|_| {
                let id = format!("win-c-{next_id}");
                next_id += 1;
                window_json(&id, "[0,0,400,400]", None)
            })
            .collect();
        let batch_inner = inner_report(&wins, false, false, "");
        let reply = parse(
            &service
                .evaluate_capture(&capture(ADAPTER, &generation, seq, seq, &batch_inner))
                .expect("saturate capture"),
        );
        assert_eq!(reply["ready"], true, "batch seq {seq} ready: {reply}");
        assert_eq!(reply["rev"], seq.to_string(), "batch seq {seq} rev");
        seq += 1;
    }
    assert_eq!(next_id, 9_998);
    let saturated_rev = (seq - 1).to_string();

    let pre_proj = parse(
        &service
            .read_presentation("{\"v\":4,\"req\":\"proj-pre\"}")
            .expect("pre-refusal presentation"),
    );
    assert_eq!(pre_proj["outcome"], "presentation", "{pre_proj}");
    assert_eq!(pre_proj["rev"], saturated_rev, "{pre_proj}");

    // Queue two valid noncommuting commands while at the 10,000 cap.
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "1",
                "{\"op\":\"focus\",\"win\":\"win-b\"}",
            ),
        )
        .expect("queue focus");
    service
        .queue_command(
            SENDER_A,
            &queue_req(
                &generation,
                "panel-1",
                "2",
                "{\"op\":\"toggle-maximize\",\"win\":{\"currentFocus\":true}}",
            ),
        )
        .expect("queue maximize");

    // Over-cap capture (10,001st member) refuses with structural
    // `snapshot-invalid` / `membership-over-cap` (never `reply-oversize`).
    let over_inner = inner_report(
        &[
            win_a.clone(),
            win_b.clone(),
            window_json("win-over-10001", "[100,100,400,400]", None),
        ],
        false,
        false,
        "",
    );
    let over_cap_env = capture(ADAPTER, &generation, seq, seq, &over_inner);
    let refused_raw = service
        .evaluate_capture(&over_cap_env)
        .expect("over-cap refusal");
    let refused = parse(&refused_raw);
    assert_eq!(refused["outcome"], "rejected", "{refused}");
    assert_eq!(refused["kind"], "snapshot-invalid", "{refused}");
    assert_eq!(refused["message"], "membership-over-cap", "{refused}");

    // Exact replay of the refused capture returns identical raw response bytes.
    let replayed_raw = service
        .evaluate_capture(&over_cap_env)
        .expect("over-cap replay");
    assert_eq!(replayed_raw, refused_raw);

    // Readiness remains intact with no result or projection adoption on refusal.
    let post_proj = parse(
        &service
            .read_presentation("{\"v\":4,\"req\":\"proj-post\"}")
            .expect("post-refusal presentation"),
    );
    assert_eq!(post_proj["outcome"], "presentation", "{post_proj}");
    assert_eq!(post_proj["rev"], saturated_rev, "{post_proj}");
    assert!(
        !post_proj["windows"]
            .as_array()
            .expect("windows")
            .iter()
            .any(|w| w["win"] == "win-over-10001"),
        "refused window must not enter cached presentation: {post_proj}"
    );
    for cmd_id in ["1", "2"] {
        let taken = parse(
            &service
                .take_result(SENDER_A, &take_req(&generation, "panel-1", cmd_id))
                .expect("take pending"),
        );
        assert_eq!(taken["outcome"], "pending", "cmd {cmd_id}: {taken}");
    }

    // Fitting capture in the same generation: exact authoritative close frees
    // 1 slot so the new lifetime fits at 10,000. The refused capture advanced
    // only the ingress source floor (so this capture uses seq + 1), never the
    // adopted world revision/watermark (world advances from rev 41 -> 42 with
    // no skipped revision), and both queued FIFO commands drain once in order.
    let fit_inner = inner_report(
        &[
            win_a,
            win_b,
            window_json("win-recovered", "[200,200,400,400]", None),
        ],
        false,
        false,
        "",
    )
    .replacen("\"closed\":[]", "\"closed\":[\"win-c-0\"]", 1)
    .replacen(
        "\"focused\":\"\",\"foregroundKnown\":false",
        "\"focused\":\"win-a\",\"foregroundKnown\":true",
        1,
    );
    let accepted = parse(
        &service
            .evaluate_capture(&capture(ADAPTER, &generation, seq + 1, seq + 1, &fit_inner))
            .expect("fitting recovery capture"),
    );
    assert_eq!(accepted["ready"], true, "accepted ready: {accepted}");
    assert_eq!(
        accepted["rev"], "42",
        "no revision skipped by refusal: {accepted}"
    );
    assert_eq!(
        reply_row(&accepted, "win-recovered")["win"],
        "win-recovered",
        "new lifetime admitted: {accepted}"
    );

    let res_1 = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "1"))
            .expect("take 1"),
    );
    let res_2 = parse(
        &service
            .take_result(SENDER_A, &take_req(&generation, "panel-1", "2"))
            .expect("take 2"),
    );
    assert_eq!(res_1["outcome"], "ready", "{res_1}");
    assert_eq!(res_2["outcome"], "ready", "{res_2}");
    let g_1: u64 = res_1["globalCmd"].as_str().unwrap().parse().unwrap();
    let g_2: u64 = res_2["globalCmd"].as_str().unwrap().parse().unwrap();
    assert!(g_1 < g_2, "FIFO order preserved: {g_1} vs {g_2}");

    let max_entry = |reply: &serde_json::Value, win: &str| {
        reply_row(reply, win)["state"]
            .as_array()
            .expect("state")
            .iter()
            .find(|s| s["property"] == "maximized" && s["value"] == true)
            .cloned()
    };
    let max_b = max_entry(&accepted, "win-b").unwrap_or_else(|| {
        panic!("focus B then maximize currentFocus must maximize win-b: {accepted}")
    });
    assert_eq!(
        max_b["cmdSeq"].as_str(),
        Some(res_2["globalCmd"].as_str().unwrap()),
        "win-b maximized state must record toggle-maximize cmdSeq: {max_b}"
    );
    assert!(max_entry(&accepted, "win-a").is_none());

    // Follow-up capture confirms neither command re-executes.
    let follow_up = parse(
        &service
            .evaluate_capture(&capture(
                ADAPTER,
                &generation,
                seq + 2,
                seq + 2,
                &valid_inner,
            ))
            .expect("follow-up capture"),
    );
    assert_eq!(follow_up["ready"], true, "{follow_up}");
    assert!(max_entry(&follow_up, "win-b").is_some());
    assert!(max_entry(&follow_up, "win-a").is_none());
}
