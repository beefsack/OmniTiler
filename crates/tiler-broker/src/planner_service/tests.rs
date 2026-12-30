// Subject tests live in adjacent files for navigability. `include!`
// flattens them into this module so the fully qualified test paths stay
// `planner_service::tests::<name>` and no test target moves.
use super::*;

use std::sync::Arc;

use tiler_log::Level;
use zbus::blocking::Connection;

use crate::broker_log::{BrokerFault, BrokerSession};
use crate::host::Host;
use crate::serving_auth::ServingAuth;
use crate::test_private_bus::{PrivateBus, prove_dispatch_registered};
use crate::world_service::{WORLD_SERVICE_MAX_REPLY, WorldService};

use super::admission::*;
use super::serving::*;

fn kwin_service() -> &'static str {
    Host::default().trusted_owner_name()
}

fn fresh_intent_root_with_nanos(nanos: u128) -> std::io::Result<std::path::PathBuf> {
    static NEXT_INTENT_ROOT_SEQ: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    let seq = NEXT_INTENT_ROOT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!(
        "omnitiler-test-intent-root-{}-{}-{}",
        std::process::id(),
        nanos,
        seq
    ));
    let mut builder = std::fs::DirBuilder::new();
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&root)?;
    Ok(root)
}

fn fresh_intent_root() -> std::io::Result<std::path::PathBuf> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    fresh_intent_root_with_nanos(nanos)
}

fn serve_intent_endpoint(server: &Connection, endpoint: PlannerEndpoint) {
    server
        .object_server()
        .at(OBJECT, endpoint)
        .expect("serve intent endpoint");
    // `at` subscribes the dispatch channel asynchronously; prove
    // registration before claiming the name so no client call can
    // arrive at a connection whose dispatch is not yet live.
    prove_dispatch_registered(server);
    server
        .request_name(SERVICE)
        .expect("request planner name on private bus");
}

fn intent_proxy(client: &Connection) -> zbus::blocking::Proxy<'_> {
    zbus::blocking::Proxy::new(client, SERVICE, OBJECT, INTERFACE).expect("intent proxy")
}

fn call_intent(proxy: &zbus::blocking::Proxy<'_>, method: &str, request: &str) -> String {
    let reply: (String,) = proxy
        .call(method, &(request.to_owned(),))
        .expect("intent call answers");
    reply.0
}

/// Claim the KWin name on the private bus, waiting for a prior owner's
/// disconnect to release it. Panics (never silently skips) when the
/// name cannot become primary here.
fn claim_kwin_name(connection: &Connection) {
    connection
        .request_name(kwin_service())
        .expect("request KWin name on private bus");
    let proxy = zbus::blocking::fdo::DBusProxy::new(connection).expect("bus proxy");
    let service: zbus::names::BusName<'_> = kwin_service().try_into().expect("service name");
    let ours = connection.unique_name().map(|name| name.to_string());
    let start = std::time::Instant::now();
    loop {
        match proxy.get_name_owner(service.clone()) {
            Ok(owner) if Some(owner.to_string()) == ours => return,
            _ if start.elapsed() < std::time::Duration::from_secs(5) => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            _ => panic!("could not claim KWin name on private bus"),
        }
    }
}

fn handshake_request(adapter: &str, req: &str) -> String {
    format!(
        "{{\"type\":\"handshake\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"{req}\",\
              \"applicationIdentity\":{{\"appId\":null,\"executable\":\"/usr/bin/kwin\",\
              \"processId\":\"pid-own-1\"}},\
              \"capabilities\":{{\"hostOwned\":false,\"equalCount\":false,\"sharedNativeRoster\":false,\"birthClear\":false,\
              \"nativeSelectorScope\":\"per-output\",\"windowSuppression\":false,\
              \"maximize\":false,\"fullscreen\":false,\"nativeSticky\":false,\"above\":false,\
              \"warp\":false,\"tiledFloatTransfer\":false,\"unavailableFacts\":[],\"detachedFullscreenView\":false,\"nonOverlayPager\":false,\"nativeDynamicRoster\":false,\"stateNeutralSuppression\":false,\"levelTriggeredVisibility\":false,\"clearFocus\":false,\"attachedModalDialogs\":false}}}}"
    )
}

fn settings_request(adapter: &str, generation: &str, req: &str) -> String {
    format!(
        "{{\"type\":\"settings\",\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
              \"req\":\"{req}\",\"rev\":\"1\",\"values\":{{}}}}"
    )
}

// Reports wait for initial settings: handshake binds the producer
// lifetime, settings unlock readiness, and only then do captures
// evaluate. Returns the serving generation.
fn discover_full(proxy: &zbus::blocking::Proxy<'_>, adapter: &str, req: &str) -> String {
    use crate::world_service::DISCOVERY_METHOD;
    let discovery: serde_json::Value = serde_json::from_str(&call_intent(
        proxy,
        DISCOVERY_METHOD,
        &handshake_request(adapter, req),
    ))
    .expect("discovery reply is JSON");
    assert_eq!(discovery["ready"], false);
    let generation = discovery["gen"].as_str().expect("gen").to_owned();
    let settings: serde_json::Value = serde_json::from_str(&call_intent(
        proxy,
        DISCOVERY_METHOD,
        &settings_request(adapter, &generation, "settings-1"),
    ))
    .expect("settings reply is JSON");
    assert_eq!(settings["status"], "accepted");
    generation
}

// Genuine v4 capture facts: one complete screen, no inventory, the
// strict v4 presentation ingress plus `rendererInput`, no `views` or
// settings keys. The broker stamps the sequencing namespace.
fn capture_inner() -> String {
    "{\
          \"screens\":[{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
          \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
          \"identity\":{\"manufacturer\":null,\"model\":null,\"serial\":null,\
          \"connector\":null}}],\
          \"windows\":[],\"closed\":[],\"native\":[],\
          \"focused\":\"\",\"foregroundKnown\":false,\
          \"complete\":true,\"gesture\":false,\"cursor\":null,\
          \"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\"actionCached\":null,\
          \"actionOutputs\":[\"DP-1\"],\
          \"presentation\":{\"foreground\":\"\",\"minimized\":false,\"maximized\":false,\
          \"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\
          \"frame\":null,\"chordHeld\":false,\"moveWindow\":\"\",\
          \"pagerOrder\":[],\"pagerFrames\":[],\"witness\":null,\
          \"foregroundOut\":null},\
          \"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\
          \"rendererInput\":null}"
            .to_owned()
}

fn capture_envelope(adapter: &str, generation: &str, source: &str, seq: u64) -> String {
    format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
              \"source\":\"{source}\",\"sourceSeq\":\"{seq}\",\
              \"nativeInvalid\":\"{seq}\",\"report\":{}}}",
        capture_inner(),
    )
}

fn two_window_capture_envelope(
    adapter: &str,
    generation: &str,
    source: &str,
    seq: u64,
    focused: &str,
) -> String {
    let win_row = |win: &str, x: i32| {
        format!(
            "{{\"win\":\"{win}\",\"out\":\"DP-1\",\"rect\":[{x},0,960,1040],\"minimized\":false,\"maximized\":false,\"fullscreen\":false,\"sticky\":false,\
                \"hints\":{{\"minW\":null,\"minH\":null,\"maxW\":null,\"maxH\":null}},\"hostHidden\":false,\"privileged\":false,\"managed\":true,\"acceptsInput\":true,\
                \"activationInhibited\":false,\"toolWindow\":false,\"owned\":false,\"transient\":false,\"modal\":false,\"resizable\":true,\"above\":false,\"below\":false,\
                \"owner\":null,\"parent\":null,\"role\":null,\"appId\":null,\"executable\":null,\"processId\":\"pid-foreign-1\",\
                \"class\":\"Synthetic\",\"title\":null,\"type\":\"normal\",\"activationPolicy\":\"regular\",\"layer\":0,\"shellSurface\":false,\"fullscreenOwner\":null,\
                \"fullscreenExitable\":null,\"suppressionAvailable\":false,\"visibility\":{{\"visible\":true,\"suppressionOwned\":false}},\"detachedSurface\":null,\"homeSeed\":null}}"
        )
    };
    format!(
        "{{\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\"source\":\"{source}\",\"sourceSeq\":\"{seq}\",\"nativeInvalid\":\"{seq}\",\
            \"report\":{{\"screens\":[{{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
            \"identity\":{{\"manufacturer\":\"Synthetic\",\"model\":\"Panel\",\"serial\":\"s-1\",\"connector\":\"DP-1\"}}}}],\
            \"windows\":[{},{}],\"closed\":[],\"native\":[],\"focused\":\"{focused}\",\"foregroundKnown\":true,\"complete\":true,\"gesture\":false,\"cursor\":null,\
            \"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\"actionCached\":null,\"actionOutputs\":[\"DP-1\"],\"presentation\":{{\"foreground\":\"\",\"minimized\":false,\
            \"maximized\":false,\"fullscreen\":false,\"hostHidden\":false,\"hiddenWorkspace\":false,\"frame\":null,\"chordHeld\":false,\"moveWindow\":\"\",\
            \"pagerOrder\":[],\"pagerFrames\":[],\"witness\":null,\"foregroundOut\":null}},\"intentRecords\":[],\"propertyAttempts\":[],\"focusFeedback\":[],\"focusChanges\":null,\"rendererInput\":null,\
            \"gestureIngress\":null,\"nativeGesture\":null,\"cursorWindow\":null,\"nativeInvalidWitness\":null}}}}",
        win_row("win-a", 0),
        win_row("win-b", 960),
    )
}

fn serve_world_armed(
    bus: &PrivateBus,
    endpoint: PlannerEndpoint,
) -> (Connection, Arc<ServingAuth>, ServingObserver) {
    let server = bus.session();
    let (auth, observer) =
        publish_serving_endpoint(&server, endpoint).expect("publish planner endpoint");
    (server, auth, observer)
}

fn serve_world_with_owner_monitor(
    bus: &PrivateBus,
    endpoint: PlannerEndpoint,
) -> (Connection, ServingObserver) {
    let (server, _auth, handle) = serve_world_armed(bus, endpoint);
    (server, handle)
}

const INLINE_FOCUS_A: &str = r#"{"op":"focus","win":"win-a"}"#;
const INLINE_FOCUS_B: &str = r#"{"op":"focus","win":"win-b"}"#;
const INLINE_FOCUS_MISSING: &str = r#"{"op":"focus","win":"win-missing"}"#;
const INLINE_TOGGLE_MAX_CURRENT: &str = r#"{"op":"toggle-maximize","win":{"currentFocus":true}}"#;

fn daemon_call_count(calls: &[String], member: &str) -> usize {
    calls.iter().filter(|call| call.as_str() == member).count()
}

fn assert_no_auth_queries(calls: &[String], context: &str) {
    for member in ["GetId", "GetNameOwner", "GetConnectionUnixUser"] {
        assert_eq!(
            daemon_call_count(calls, member),
            0,
            "{context}: expected no {member} after warmup, observed {calls:?}"
        );
    }
}

fn discovery_accepted(
    proxy: &zbus::blocking::Proxy<'_>,
    adapter: &str,
    sequence: u64,
) -> serde_json::Value {
    use crate::world_service::DISCOVERY_METHOD;
    let reply: serde_json::Value = serde_json::from_str(&call_intent(
        proxy,
        DISCOVERY_METHOD,
        &handshake_request(adapter, &format!("auth-cache-{sequence}")),
    ))
    .expect("discovery reply is JSON");
    assert_eq!(reply["type"], "handshake-reply", "{reply}");
    assert_eq!(reply["kind"], "", "{reply}");
    assert_eq!(reply["ready"], false, "{reply}");
    assert!(
        reply["gen"]
            .as_str()
            .is_some_and(|generation| !generation.is_empty()),
        "successful discovery must carry the serving generation: {reply}"
    );
    reply
}

fn discovery_rejected(
    proxy: &zbus::blocking::Proxy<'_>,
    adapter: &str,
    sequence: u64,
    kind: &str,
) -> serde_json::Value {
    use crate::world_service::DISCOVERY_METHOD;
    let reply: serde_json::Value = serde_json::from_str(&call_intent(
        proxy,
        DISCOVERY_METHOD,
        &handshake_request(adapter, &format!("auth-cache-{sequence}")),
    ))
    .expect("discovery reply is JSON");
    assert_eq!(reply["outcome"], "rejected", "{reply}");
    assert_eq!(reply["kind"], kind, "{reply}");
    reply
}

include!("endpoint_tests.rs");
include!("admission_tests.rs");
include!("world_tests.rs");
include!("intent_tests.rs");
include!("preimage_tests.rs");
include!("inline_tests.rs");
include!("serving_tests.rs");
include!("diagnostics_tests.rs");
include!("health_tests.rs");
include!("capture_pause_tests.rs");
include!("lifecycle_tests.rs");
include!("shortcut_preimage_tests.rs");
