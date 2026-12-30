//! Development-only retained strict-v4 production-broker eval seam: line-delimited world evaluation.
//!
//! Reads one JSON envelope per stdin line, evaluates each against a single
//! retained [`WorldService`], and writes one JSON reply per stdout line
//! (empty lines skipped). The envelope mirrors the raw engine seam:
//! `{"method":"DiscoverWorld","body":"<connection json>"}` carries a v4
//! connection message (`handshake` or `settings`, dispatched by its `type`),
//! `{"method":"DescribeWorld","body":"<capture envelope json>"}` runs one
//! broker capture through the true production route
//! ([`WorldService::evaluate_capture`], with broker/witness/proven-gesture
//! caching the engine-only seam lacks),
//! `{"method":"QueueWorldCommand","body":"<queue request json>"}` files one
//! external command through the true production route
//! ([`WorldService::queue_command`], parking it for the next fresh capture,
//! which drains the whole FIFO batch in order),
//! `{"method":"TakeCommandResult","body":"<take request json>"}` collects one
//! settled terminal result through the true production route
//! ([`WorldService::take_result`], per-command namespaced collection), and
//! `{"method":"ReadWorldPresentation","body":"<read request json>"}` reads
//! the cached accepted presentation via
//! [`WorldService::read_presentation`]. Same process preserves service state
//! across lines: one [`WorldService`] serves the whole session, so a
//! handshake binds the producer lifetime and later captures apply under it.
//!
//! Exactly five methods exist. Any other `method` refuses in-band with
//! `unknown-value` without touching service state (no mutation, no reset).
//! The wait route is deliberately absent: this seam records
//! stage-5 producer traffic (discovery, capture, presentation reads) plus the
//! adapter batch lanes (queue, take), never parked waiters. There is no
//! `_legacy` path, no v3 conversion, and no classification copy.
//!
//! Bounds: every stdin line (envelope plus overhead) is capped at
//! [`WORLD_SERVICE_MAX_REQUEST`] bytes (the exact 4 MiB service source
//! constant); overlong lines refuse in-band as `oversized` and the
//! remainder of the line is discarded. Every `body` is capped again by the
//! service itself at the same bound. Transport-level service failures
//! (`Oversized`, `Unavailable`), which production surfaces as D-Bus errors,
//! map to bounded in-band bodies here so stdout stays one JSON string per
//! input.
//!
//! In-process test seam only: no D-Bus, so no UID/current-owner/replay auth
//! is exercised or claimed. The queue/take lanes bind a constant test sender
//! (a single adapter namespace, never a D-Bus unique name): per-command
//! parking, batch drain order, duplicate suppression, and take collection
//! run the true production code under that fixed namespace. Not part of the
//! shipped service. Run with:
//!
//! ```sh
//! cargo run -p tiler-broker --example broker_world_eval
//! ```
//!
//! Host selection is explicit and opt-in: with no `--host` argument the
//! process is exactly the historical default ([`WorldService::new`], the
//! KDE host, unarmed routes) for every existing caller, regardless of
//! any desktop environment. `--host gnome` (or `--host=gnome`) instead
//! constructs the service on the GNOME host and routes the
//! discovery/capture lanes through the `test-support`-gated armed
//! wrappers ([`WorldService::discover_armed_for_test`],
//! [`WorldService::evaluate_capture_armed_for_test`]), so the GN5
//! lifecycle arms and the first-capture proof run through the true
//! production broker code in-process. The armed verdict is a property
//! of this local development seam only: it is never reachable from the
//! shipped service, which arms solely through its authenticated
//! serving receipts. `--host kde` selects the default explicitly. Any
//! other argument (including `auto`) refuses at startup before stdin
//! is read, so the mode can never follow ambient environment.

use std::io::{BufRead, Write};

use tiler_broker::host::Host;
use tiler_broker::world_service::{WORLD_SERVICE_MAX_REQUEST, WorldService, WorldServiceError};

/// Stdin envelope cap: the exact service request source constant. Envelope
/// overhead counts toward the gate, so a body at the bound refuses here
/// fail-closed before the service sees it.
const LINE_CAP: usize = WORLD_SERVICE_MAX_REQUEST;

/// Constant test sender binding the queue/take namespace. Production binds
/// the authenticated D-Bus unique name per call; this seam has no D-Bus, so
/// both lanes share one fixed sender and per-command (client, clientCmd)
/// semantics run unmodified under it.
const TEST_SENDER: &str = "test-sender";

/// Map a transport-level service failure onto a bounded in-band body.
/// Production surfaces these as D-Bus errors; the seam must still emit one
/// JSON string per input. Details never echo (fixed sentences only).
fn transport_error(service: &WorldService, error: WorldServiceError) -> String {
    match error {
        WorldServiceError::Oversized => {
            service.error_body("oversized", "request exceeds size bound")
        }
        WorldServiceError::ReplyOversize => {
            service.error_body("reply-oversize", "reply exceeds size bound")
        }
        WorldServiceError::InvalidReply(rule) => service.error_body("reply-invalid", rule),
        WorldServiceError::Unavailable(_) => {
            service.error_body("unavailable", "service unavailable")
        }
    }
}

/// Parse the explicit host opt-in. No argument is the historical KDE
/// default; only `gnome` arms, and only for this process.
fn parse_gnome_opt_in(args: &[String]) -> Result<bool, String> {
    let mut gnome = false;
    let mut seen = false;
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        let value: &str = if let Some(value) = argument.strip_prefix("--host=") {
            value
        } else if argument == "--host" {
            index += 1;
            args.get(index)
                .map(String::as_str)
                .ok_or_else(|| "--host requires a value".to_owned())?
        } else {
            return Err(
                "broker_world_eval accepts only --host <kde|gnome> (or --host=<value>)".to_owned(),
            );
        };
        if seen {
            return Err("--host may appear only once".to_owned());
        }
        seen = true;
        match value {
            "gnome" => gnome = true,
            "kde" => gnome = false,
            other => return Err(format!("invalid --host value: {other}")),
        }
        index += 1;
    }
    Ok(gnome)
}

/// Armed discovery dispatch for the GNOME opt-in. Without the
/// `test-support` feature the armed wrappers do not exist and the
/// startup guard in `main` has already refused GNOME mode, so this
/// falls back to the unarmed route only for the default mode.
fn discover_mode(
    service: &WorldService,
    armed: bool,
    body: &str,
) -> Result<String, WorldServiceError> {
    #[cfg(feature = "test-support")]
    if armed {
        return service.discover_armed_for_test(body);
    }
    #[cfg(not(feature = "test-support"))]
    let _ = armed;
    service.discover(body)
}

/// Armed capture dispatch; see [`discover_mode`].
fn capture_mode(
    service: &WorldService,
    armed: bool,
    body: &str,
) -> Result<String, WorldServiceError> {
    #[cfg(feature = "test-support")]
    if armed {
        return service.evaluate_capture_armed_for_test(body);
    }
    #[cfg(not(feature = "test-support"))]
    let _ = armed;
    service.evaluate_capture(body)
}

fn evaluate(service: &WorldService, line: &str) -> String {
    evaluate_armed(service, line, false)
}

fn evaluate_armed(service: &WorldService, line: &str, armed: bool) -> String {
    let malformed = || service.error_body("malformed", "request is malformed");
    let envelope: serde_json::Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(_) => return malformed(),
    };
    let (method, body) = match (
        envelope.get("method").and_then(|value| value.as_str()),
        envelope.get("body").and_then(|value| value.as_str()),
    ) {
        (Some(method), Some(body)) => (method, body),
        _ => return malformed(),
    };
    let outcome = match method {
        "DiscoverWorld" => discover_mode(service, armed, body),
        "DescribeWorld" => capture_mode(service, armed, body),
        "QueueWorldCommand" => service.queue_command(TEST_SENDER, body),
        "TakeCommandResult" => service.take_result(TEST_SENDER, body),
        "ReadWorldPresentation" => service.read_presentation(body),
        _ => {
            return service.error_body("unknown-value", "request contains an unknown value");
        }
    };
    match outcome {
        Ok(reply) => reply,
        Err(error) => transport_error(service, error),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let gnome = match parse_gnome_opt_in(&args) {
        Ok(gnome) => gnome,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    #[cfg(not(feature = "test-support"))]
    {
        if gnome {
            eprintln!("broker_world_eval GNOME mode requires the test-support feature");
            std::process::exit(2);
        }
    }
    let service = if gnome {
        WorldService::with_host(Host::Gnome)
    } else {
        WorldService::new()
    };
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut buf: Vec<u8> = Vec::new();
    loop {
        buf.clear();
        let mut oversize = false;
        let mut complete = false;
        let mut clean_eof = false;
        while !complete {
            // Copy out of the `fill_buf` borrow so `consume` can follow;
            // each chunk is buffer-sized, so memory stays bounded.
            enum Step {
                Eof,
                Chunk(Vec<u8>, bool),
            }
            let step = match input.fill_buf() {
                Ok([]) => Step::Eof,
                Ok(chunk) => match chunk.iter().position(|&b| b == b'\n') {
                    Some(pos) => Step::Chunk(chunk[..pos + 1].to_vec(), true),
                    None => Step::Chunk(chunk.to_vec(), false),
                },
                Err(_) => return,
            };
            match step {
                Step::Eof => {
                    if buf.is_empty() && !oversize {
                        clean_eof = true;
                    }
                    complete = true;
                }
                Step::Chunk(bytes, newline) => {
                    input.consume(bytes.len());
                    if oversize {
                        if newline {
                            complete = true;
                        }
                        continue;
                    }
                    if buf.len() + bytes.len() > LINE_CAP + 1 {
                        oversize = true;
                        buf.clear();
                        if newline {
                            complete = true;
                        }
                        continue;
                    }
                    buf.extend_from_slice(&bytes);
                    if newline {
                        complete = true;
                    }
                }
            }
        }
        if clean_eof {
            break;
        }
        if oversize {
            let reply = service.error_body("oversized", "request exceeds size bound");
            out.write_all(reply.as_bytes()).expect("stdout is writable");
            out.write_all(b"\n").expect("stdout is writable");
            out.flush().expect("stdout is writable");
            continue;
        }
        while buf.last().is_some_and(|&b| b == b'\n' || b == b'\r') {
            buf.pop();
        }
        if buf.iter().all(|b| b.is_ascii_whitespace()) {
            continue;
        }
        let reply = match std::str::from_utf8(&buf) {
            Ok(line) => {
                if gnome {
                    evaluate_armed(&service, line, true)
                } else {
                    evaluate(&service, line)
                }
            }
            Err(_) => service.error_body("malformed", "request is malformed"),
        };
        out.write_all(reply.as_bytes()).expect("stdout is writable");
        out.write_all(b"\n").expect("stdout is writable");
        out.flush().expect("stdout is writable");
    }
    out.flush().ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope(method: &str, body: &str) -> String {
        serde_json::json!({"method": method, "body": body}).to_string()
    }

    // Exact handshake shape from the service unit tests
    // (`src/world_service.rs` handshake_request).
    fn handshake_body(adapter: &str, req: &str) -> String {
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

    // Exact settings shape from the service unit tests
    // (`src/world_service.rs` suspension_settings).
    fn settings_body(generation: &str) -> String {
        format!(
            "{{\"type\":\"settings\",\"v\":4,\"adapter\":\"adapter-1\",\"gen\":\"{generation}\",\
              \"req\":\"settings-1\",\"rev\":\"1\",\"values\":{{}}}}"
        )
    }

    #[test]
    fn malformed_and_unknown_preserve_generation() {
        let service = WorldService::new();
        let before = service.generation();
        let malformed: serde_json::Value =
            serde_json::from_str(&evaluate(&service, "not json")).expect("valid JSON");
        assert_eq!(malformed["outcome"], "rejected");
        assert_eq!(malformed["kind"], "malformed");
        // The wait lane stays absent: only discovery, capture, queue, take,
        // and presentation reads exist on this seam.
        let unknown: serde_json::Value =
            serde_json::from_str(&evaluate(&service, &envelope("WaitWorldWake", "{}")))
                .expect("valid JSON");
        assert_eq!(unknown["outcome"], "rejected");
        assert_eq!(unknown["kind"], "unknown-value");
        assert_eq!(service.generation(), before);
    }

    #[test]
    fn queue_lane_routes_to_production_broker() {
        let service = WorldService::new();
        let before = service.generation();
        // Malformed queue body refuses in-band through the broker lane (not
        // unknown-value): the seam routes QueueWorldCommand to
        // `queue_command` under the constant test sender.
        let refused: serde_json::Value =
            serde_json::from_str(&evaluate(&service, &envelope("QueueWorldCommand", "{}")))
                .expect("valid JSON");
        assert_eq!(refused["outcome"], "rejected");
        assert_eq!(refused["kind"], "malformed");
        assert_eq!(service.generation(), before);
        // Same for the take lane.
        let take_refused: serde_json::Value =
            serde_json::from_str(&evaluate(&service, &envelope("TakeCommandResult", "{}")))
                .expect("valid JSON");
        assert_eq!(take_refused["outcome"], "rejected");
        assert_eq!(take_refused["kind"], "malformed");
        assert_eq!(service.generation(), before);
    }

    #[test]
    fn handshake_settings_then_read_not_ready() {
        let service = WorldService::new();
        let discovery: serde_json::Value = serde_json::from_str(&evaluate(
            &service,
            &envelope("DiscoverWorld", &handshake_body("adapter-1", "req-0")),
        ))
        .expect("valid JSON");
        assert_eq!(discovery["ready"], false);
        let generation = discovery["gen"].as_str().expect("gen").to_owned();
        assert!(!generation.is_empty());
        let settings: serde_json::Value = serde_json::from_str(&evaluate(
            &service,
            &envelope("DiscoverWorld", &settings_body(&generation)),
        ))
        .expect("valid JSON");
        assert_eq!(settings["status"], "accepted");
        // Exact read shape (`src/world_service.rs` suspension_read); no
        // accepted capture yet, so the presentation route stays not-ready.
        let read: serde_json::Value = serde_json::from_str(&evaluate(
            &service,
            &envelope("ReadWorldPresentation", "{\"v\":4,\"req\":\"read-1\"}"),
        ))
        .expect("valid JSON");
        assert_eq!(read["outcome"], "rejected");
        assert_eq!(read["kind"], "not-ready");
        assert_eq!(read["gen"].as_str(), Some(generation.as_str()));
    }

    // Minimal valid v4 inner report: one complete screen, no windows.
    // Same valid shape the service broker tests admit.
    fn empty_inner() -> String {
        "{\
          \"screens\":[{\"out\":\"DP-1\",\"full\":[0,0,1920,1080],\
          \"work\":[0,0,1920,1040],\"complete\":true,\"scale\":1,\
          \"identity\":{\"manufacturer\":null,\"model\":null,\
          \"serial\":null,\"connector\":null}}],\
          \"windows\":[],\"closed\":[],\"native\":[],\
          \"focused\":\"\",\"foregroundKnown\":false,\
          \"complete\":true,\"gesture\":false,\
          \"cursor\":null,\"pointerActivity\":null,\"warpSpent\":null,\"actionForeground\":null,\"actionCached\":null,\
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

    fn capture_body(generation: &str, seq: u64, inner: &str) -> String {
        format!(
            "{{\"v\":4,\"adapter\":\"adapter-1\",\"gen\":\"{generation}\",\
              \"source\":\"src-{seq}\",\"sourceSeq\":\"{seq}\",\
              \"nativeInvalid\":\"{seq}\",\"report\":{inner}}}"
        )
    }

    fn queue_body(generation: &str, client_cmd: &str, command: &str) -> String {
        format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\
              \"clientCmd\":\"{client_cmd}\",\"command\":{command}}}"
        )
    }

    fn take_body(generation: &str, client_cmd: &str) -> String {
        format!(
            "{{\"v\":4,\"gen\":\"{generation}\",\"client\":\"panel-1\",\
              \"clientCmd\":\"{client_cmd}\"}}"
        )
    }

    #[test]
    fn queued_pair_drains_on_one_capture_with_distinct_takes_and_stable_replay() {
        // Positive batch smoke through the true production broker lanes:
        // two queued commands park (takes pending), ONE capture drains
        // both FIFO with one revision, each take collects ready under its
        // own key, and a byte-identical capture replays without
        // re-execution.
        let service = WorldService::new();
        let discovery: serde_json::Value = serde_json::from_str(&evaluate(
            &service,
            &envelope("DiscoverWorld", &handshake_body("adapter-1", "req-0")),
        ))
        .expect("valid JSON");
        assert_eq!(discovery["ready"], false);
        let generation = discovery["gen"].as_str().expect("gen").to_owned();
        let settings: serde_json::Value = serde_json::from_str(&evaluate(
            &service,
            &envelope("DiscoverWorld", &settings_body(&generation)),
        ))
        .expect("valid JSON");
        assert_eq!(settings["status"], "accepted");
        let inner = empty_inner();
        let first: serde_json::Value = serde_json::from_str(&evaluate(
            &service,
            &envelope("DescribeWorld", &capture_body(&generation, 1, &inner)),
        ))
        .expect("valid JSON");
        assert_eq!(first["ready"], true);
        for id in ["1", "2"] {
            let filed: serde_json::Value = serde_json::from_str(&evaluate(
                &service,
                &envelope(
                    "QueueWorldCommand",
                    &queue_body(
                        &generation,
                        id,
                        "{\"op\":\"select-numbered\",\"out\":null,\"index\":1}",
                    ),
                ),
            ))
            .expect("valid JSON");
            assert_eq!(filed["outcome"], "queued", "command {id} parks");
            let parked: serde_json::Value = serde_json::from_str(&evaluate(
                &service,
                &envelope("TakeCommandResult", &take_body(&generation, id)),
            ))
            .expect("valid JSON");
            assert_eq!(
                parked["outcome"], "pending",
                "command {id} parks until capture"
            );
        }
        let drain_envelope = envelope("DescribeWorld", &capture_body(&generation, 2, &inner));
        let drain: serde_json::Value =
            serde_json::from_str(&evaluate(&service, &drain_envelope)).expect("valid JSON");
        assert_eq!(drain["rev"], "2", "one capture advances one revision");
        for id in ["1", "2"] {
            let settled: serde_json::Value = serde_json::from_str(&evaluate(
                &service,
                &envelope("TakeCommandResult", &take_body(&generation, id)),
            ))
            .expect("valid JSON");
            assert_eq!(
                settled["outcome"], "ready",
                "command {id} settles from the single capture"
            );
        }
        let replay: serde_json::Value =
            serde_json::from_str(&evaluate(&service, &drain_envelope)).expect("valid JSON");
        assert_eq!(
            replay, drain,
            "duplicate capture replays byte-identically (no re-execution)"
        );
        for id in ["1", "2"] {
            let settled: serde_json::Value = serde_json::from_str(&evaluate(
                &service,
                &envelope("TakeCommandResult", &take_body(&generation, id)),
            ))
            .expect("valid JSON");
            assert_eq!(settled["outcome"], "ready", "takes stay settled");
        }
    }

    // GNOME opt-in shapes mirror the armed serving-path fixtures in
    // `src/planner_service/lifecycle_tests.rs` (`lcgn_*`): the fixed
    // declaration must match between handshake and resume verbatim.
    fn gnome_caps(above: bool) -> String {
        format!(
            "{{\"hostOwned\":true,\"equalCount\":true,\"sharedNativeRoster\":false,\"birthClear\":true,\
              \"nativeSelectorScope\":\"all-outputs\",\"windowSuppression\":true,\
              \"maximize\":true,\"fullscreen\":true,\"nativeSticky\":true,\"above\":{above},\
              \"warp\":false,\"tiledFloatTransfer\":true,\"unavailableFacts\":[],\"detachedFullscreenView\":false,\"nonOverlayPager\":false,\"nativeDynamicRoster\":false,\"stateNeutralSuppression\":false,\"levelTriggeredVisibility\":false,\"clearFocus\":false,\"attachedModalDialogs\":false}}"
        )
    }

    const GNOME_IDENTITY: &str =
        "{\"appId\":\"example.app\",\"executable\":\"example\",\"processId\":\"pid-own-1\"}";

    fn gnome_handshake_body(adapter: &str, req: &str) -> String {
        format!(
            "{{\"type\":\"handshake\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"{req}\",\
              \"applicationIdentity\":{GNOME_IDENTITY},\"capabilities\":{}}}",
            gnome_caps(false)
        )
    }

    fn gnome_settings_body(adapter: &str, generation: &str, req: &str, rev: u64) -> String {
        format!(
            "{{\"type\":\"settings\",\"v\":4,\"adapter\":\"{adapter}\",\"gen\":\"{generation}\",\
              \"req\":\"{req}\",\"rev\":\"{rev}\",\"values\":{{}}}}"
        )
    }

    fn gnome_suspend_body(adapter: &str, req: &str, generation: &str) -> String {
        format!(
            "{{\"type\":\"suspend-for-lock\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"{req}\",\"gen\":\"{generation}\"}}"
        )
    }

    fn gnome_resume_body(adapter: &str, req: &str, count: u64, above: bool) -> String {
        format!(
            "{{\"type\":\"resume\",\"v\":4,\"adapter\":\"{adapter}\",\"req\":\"{req}\",\
              \"applicationIdentity\":{GNOME_IDENTITY},\"capabilities\":{},\"workspaceCount\":{count}}}",
            gnome_caps(above)
        )
    }

    fn gnome_win_row_minimized(win: &str, native: &str, x: i32, minimized: bool) -> String {
        format!(
            "{{\"win\":\"{win}\",\"out\":\"DP-1\",\"nativeWs\":\"{native}\",\"rect\":[{x},0,960,1040],\"minimized\":{minimized},\"maximized\":false,\"fullscreen\":false,\"sticky\":false,\
            \"hints\":{{\"minW\":null,\"minH\":null,\"maxW\":null,\"maxH\":null}},\"hostHidden\":false,\"privileged\":false,\"managed\":true,\"acceptsInput\":true,\
            \"activationInhibited\":false,\"toolWindow\":false,\"owned\":false,\"transient\":false,\"modal\":false,\"resizable\":true,\"above\":false,\"below\":false,\
            \"owner\":null,\"parent\":null,\"role\":null,\"appId\":null,\"executable\":null,\"processId\":\"pid-foreign-1\",\
            \"class\":\"Synthetic\",\"title\":null,\"type\":\"normal\",\"activationPolicy\":\"regular\",\"layer\":0,\"shellSurface\":false,\"fullscreenOwner\":null,\
            \"fullscreenExitable\":null,\"suppressionAvailable\":true,\"visibility\":{{\"visible\":true,\"suppressionOwned\":false}},\"detachedSurface\":null,\"homeSeed\":null}}"
        )
    }

    // Generalised envelope for multi-row fixtures: `(win, native, x,
    // minimized)` rows with occupancy recounted per native, the
    // first row focused, and a caller-supplied raw `intentRecords`
    // array so intent staging rides the real decode/ingestion path.
    fn gnome_envelope_rows(
        adapter: &str,
        generation: &str,
        source: &str,
        seq: u64,
        windows: &[(&str, &str, i32, bool)],
        intent_records: &str,
    ) -> String {
        let rows: Vec<serde_json::Value> = windows
            .iter()
            .map(|(win, native, x, minimized)| {
                serde_json::from_str(&gnome_win_row_minimized(win, native, *x, *minimized))
                    .expect("fixture row is valid JSON")
            })
            .collect();
        let intent: serde_json::Value =
            serde_json::from_str(intent_records).expect("fixture intent records are valid JSON");
        let count = |native: &str| windows.iter().filter(|row| row.1 == native).count();
        let report = serde_json::json!({
            "screens": [{
                "out": "DP-1", "full": [0, 0, 1920, 1080], "work": [0, 0, 1920, 1040],
                "complete": true, "scale": 1,
                "identity": {"manufacturer": null, "model": null, "serial": null, "connector": null}
            }],
            "windows": rows,
            "closed": [],
            "native": [{
                "out": "DP-1", "order": ["native-1", "native-2"], "current": "native-1",
                "occupancy": [
                    {"native": "native-1", "count": count("native-1")},
                    {"native": "native-2", "count": count("native-2")}
                ],
                "currentKnown": true, "detachedCurrent": null
            }],
            "focused": windows.first().map_or("", |row| row.0),
            "foregroundKnown": true, "complete": true, "gesture": false, "cursor": null,
            "pointerActivity": null, "warpSpent": null, "actionForeground": null, "actionCached": null,
            "actionOutputs": ["DP-1"],
            "presentation": {
                "foreground": "", "minimized": false, "maximized": false, "fullscreen": false,
                "hostHidden": false, "hiddenWorkspace": false, "frame": null, "chordHeld": false,
                "moveWindow": "", "pagerOrder": [], "pagerFrames": [], "witness": null,
                "foregroundOut": null
            },
            "intentRecords": intent,
            "propertyAttempts": [], "focusFeedback": [], "focusChanges": null, "rendererInput": null
        });
        serde_json::json!({
            "v": 4, "adapter": adapter, "gen": generation, "source": source,
            "sourceSeq": seq.to_string(), "nativeInvalid": seq.to_string(), "report": report
        })
        .to_string()
    }

    fn gnome_envelope(adapter: &str, generation: &str, source: &str, seq: u64) -> String {
        gnome_envelope_rows(
            adapter,
            generation,
            source,
            seq,
            &[("win-a", "native-1", 0, false)],
            "[]",
        )
    }

    fn eval_discover(service: &WorldService, armed: bool, body: &str) -> serde_json::Value {
        serde_json::from_str(&evaluate_armed(
            service,
            &envelope("DiscoverWorld", body),
            armed,
        ))
        .expect("valid JSON")
    }

    fn eval_capture(service: &WorldService, armed: bool, body: &str) -> serde_json::Value {
        serde_json::from_str(&evaluate_armed(
            service,
            &envelope("DescribeWorld", body),
            armed,
        ))
        .expect("valid JSON")
    }

    fn gnome_boot(service: &WorldService, armed: bool) -> String {
        let handshake = eval_discover(
            service,
            armed,
            &gnome_handshake_body("adapter-1", "hs-gn-1"),
        );
        assert_eq!(handshake["ready"], false, "{handshake}");
        let generation = handshake["gen"].as_str().expect("gen").to_owned();
        let settings = eval_discover(
            service,
            armed,
            &gnome_settings_body("adapter-1", &generation, "settings-gn-1", 1),
        );
        assert_eq!(settings["status"], "accepted", "{settings}");
        for seq in [1_u64, 2] {
            let accepted = eval_capture(
                service,
                armed,
                &gnome_envelope("adapter-1", &generation, &format!("src-gn-{seq}"), seq),
            );
            assert_eq!(accepted["ready"], true, "{accepted}");
        }
        generation
    }

    #[test]
    fn gnome_armed_suspend_resume_proof_through_evaluator() {
        // Focused real-broker smoke for the `--host gnome` opt-in: the
        // GN5 suspend/resume arms and the first-capture proof run
        // through the production broker in-process. An initial resume
        // and a wrong-count resume refuse `resume-unavailable`; the
        // exact-count resume grants under a fresh generation and the
        // settings-fresh proof capture restores active authority.
        let service = WorldService::with_host(Host::Gnome);
        assert_eq!(service.host(), Host::Gnome);
        let gen1 = gnome_boot(&service, true);

        let early = eval_discover(
            &service,
            true,
            &gnome_resume_body("adapter-2", "resume-early", 2, false),
        );
        assert_eq!(early["kind"], "resume-unavailable", "{early}");
        assert_eq!(early["gen"], "", "{early}");

        let suspended = eval_discover(
            &service,
            true,
            &gnome_suspend_body("adapter-1", "susp-gn-1", &gen1),
        );
        assert_eq!(suspended["type"], "lifecycle-reply", "{suspended}");
        assert_eq!(suspended["gen"], gen1.as_str(), "{suspended}");

        let wrong_count = eval_discover(
            &service,
            true,
            &gnome_resume_body("adapter-2", "resume-x", 3, false),
        );
        assert_eq!(wrong_count["kind"], "resume-unavailable", "{wrong_count}");
        assert_eq!(wrong_count["gen"], "", "{wrong_count}");

        // Distinct causal refusals on the same suspended session:
        // a flipped fixed capability (`above`) and a mismatched
        // application identity each refuse `resume-unavailable`
        // without consuming the slot, so the exact resume below
        // still grants.
        let wrong_caps = eval_discover(
            &service,
            true,
            &gnome_resume_body("adapter-2", "resume-caps", 2, true),
        );
        assert_eq!(wrong_caps["kind"], "resume-unavailable", "{wrong_caps}");
        assert_eq!(wrong_caps["gen"], "", "{wrong_caps}");

        let wrong_identity_body = format!(
            "{{\"type\":\"resume\",\"v\":4,\"adapter\":\"adapter-2\",\"req\":\"resume-ident\",\
              \"applicationIdentity\":{{\"appId\":\"other.app\",\"executable\":\"example\",\"processId\":\"pid-own-1\"}},\"capabilities\":{},\"workspaceCount\":2}}",
            gnome_caps(false)
        );
        let wrong_identity = eval_discover(&service, true, &wrong_identity_body);
        assert_eq!(
            wrong_identity["kind"], "resume-unavailable",
            "{wrong_identity}"
        );
        assert_eq!(wrong_identity["gen"], "", "{wrong_identity}");

        let grant = eval_discover(
            &service,
            true,
            &gnome_resume_body("adapter-2", "resume-1", 2, false),
        );
        assert_eq!(grant["type"], "resume-reply", "{grant}");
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

        for rev in [1_u64, 2] {
            let settings = eval_discover(
                &service,
                true,
                &gnome_settings_body("adapter-2", &gen2, &format!("settings-gn-{rev}"), rev),
            );
            assert_eq!(settings["status"], "accepted", "{settings}");
        }
        let proof = eval_capture(
            &service,
            true,
            &gnome_envelope("adapter-2", &gen2, "src-gn-3", 3),
        );
        assert_eq!(proof["ready"], true, "{proof}");
        assert_eq!(proof["gen"], gen2.as_str(), "{proof}");

        let read: serde_json::Value = serde_json::from_str(&evaluate_armed(
            &service,
            &envelope("ReadWorldPresentation", "{\"v\":4,\"req\":\"read-gn-1\"}"),
            true,
        ))
        .expect("valid JSON");
        assert_eq!(read["outcome"], "presentation", "{read}");
        assert_eq!(read["gen"], gen2.as_str(), "{read}");
    }

    fn reply_window<'a>(reply: &'a serde_json::Value, win: &str) -> &'a serde_json::Value {
        reply["windows"]
            .as_array()
            .expect("reply windows")
            .iter()
            .find(|row| row["win"] == win)
            .unwrap_or_else(|| panic!("reply carries {win}: {reply}"))
    }

    #[test]
    fn gnome_armed_retained_pending_intent_holds_through_resume_proof() {
        // Retained pending intent across lock/resume, staged through
        // the real report decode/ingestion path: the GNOME producer
        // never imports intentRecords, so this fixture stages one
        // valid persisted record (float:true) for a temporarily
        // minimised retained member. Minimised placeholders never
        // latch admission, so the record stays pending -- neither
        // the staged capture nor the post-resume proof (which must
        // ride intent-free) may act on it. Once fresh facts
        // un-minimise the member after the proof, the retained
        // record applies consumer-visibly (floating, untouched
        // frame) while the intent-free control window keeps tiling.
        // Proof and later captures carry intentRecords:[], so any
        // application there can only come from the staged record.
        let service = WorldService::with_host(Host::Gnome);
        let handshake = eval_discover(
            &service,
            true,
            &gnome_handshake_body("adapter-1", "hs-pi-1"),
        );
        assert_eq!(handshake["ready"], false, "{handshake}");
        let gen1 = handshake["gen"].as_str().expect("gen").to_owned();
        let settings = eval_discover(
            &service,
            true,
            &gnome_settings_body("adapter-1", &gen1, "settings-pi-1", 1),
        );
        assert_eq!(settings["status"], "accepted", "{settings}");

        const FLOAT_TRUE: &str = "{\"v\":1,\"float\":true,\"stickyPrior\":null}";
        let staged_intent = format!(
            "[{}]",
            serde_json::json!({"win": "win-a", "data": FLOAT_TRUE})
        );
        let minimized_rows: &[(&str, &str, i32, bool)] = &[
            ("win-a", "native-1", 0, true),
            ("win-ctrl", "native-1", 960, false),
        ];
        let live_rows: &[(&str, &str, i32, bool)] = &[
            ("win-a", "native-1", 0, false),
            ("win-ctrl", "native-1", 960, false),
        ];
        let tile_alloc = serde_json::json!([8, 8, 1904, 1024]);
        let has_intent_desire = |reply: &serde_json::Value| {
            reply["intentDesired"].as_array().is_some_and(|rows| {
                rows.iter()
                    .any(|row| row["win"] == "win-a" && row["data"] == FLOAT_TRUE)
            })
        };

        // Stage the record on the minimised member: ingestion is
        // visible in the save lane, but the member stays held
        // minimised -- pending, not applied.
        let staged = eval_capture(
            &service,
            true,
            &gnome_envelope_rows(
                "adapter-1",
                &gen1,
                "src-pi-1",
                1,
                minimized_rows,
                &staged_intent,
            ),
        );
        assert_eq!(staged["ready"], true, "{staged}");
        assert!(
            has_intent_desire(&staged),
            "staged record ingested: {staged}"
        );
        let subject = reply_window(&staged, "win-a");
        assert_eq!(subject["floating"], false, "{subject}");
        assert_eq!(subject["frame_hold"], "minimized", "{subject}");
        let control = reply_window(&staged, "win-ctrl");
        assert_eq!(control["floating"], false, "{control}");
        assert_eq!(control["alloc"], tile_alloc, "{control}");

        // A second minimised capture without the record still
        // holds pending (ingestion happened exactly once, above).
        let held = eval_capture(
            &service,
            true,
            &gnome_envelope_rows("adapter-1", &gen1, "src-pi-2", 2, minimized_rows, "[]"),
        );
        assert_eq!(held["ready"], true, "{held}");
        assert_eq!(reply_window(&held, "win-a")["floating"], false, "{held}");

        let suspended = eval_discover(
            &service,
            true,
            &gnome_suspend_body("adapter-1", "susp-pi-1", &gen1),
        );
        assert_eq!(suspended["type"], "lifecycle-reply", "{suspended}");
        assert_eq!(suspended["gen"], gen1.as_str(), "{suspended}");

        let grant = eval_discover(
            &service,
            true,
            &gnome_resume_body("adapter-2", "resume-pi-1", 2, false),
        );
        assert_eq!(grant["type"], "resume-reply", "{grant}");
        assert_eq!(grant["ready"], false, "{grant}");
        assert_eq!(grant["sourceFloor"], "2", "{grant}");
        assert_eq!(
            grant["nativeRoster"],
            serde_json::json!(["native-1", "native-2"]),
            "{grant}"
        );
        let gen2 = grant["gen"].as_str().expect("grant gen").to_owned();
        assert_ne!(gen2, gen1);
        for rev in [2_u64, 3] {
            let refused = eval_discover(
                &service,
                true,
                &gnome_settings_body("adapter-2", &gen2, &format!("settings-pi-{rev}"), rev),
            );
            assert_eq!(refused["status"], "accepted", "{refused}");
        }

        // The proof rides the same still-minimised fresh facts and
        // no intent records: ready, but the old intent must not
        // act -- the subject stays held while its desire is
        // retained across the resume.
        let proof = eval_capture(
            &service,
            true,
            &gnome_envelope_rows("adapter-2", &gen2, "src-pi-3", 3, minimized_rows, "[]"),
        );
        assert_eq!(proof["ready"], true, "{proof}");
        assert_eq!(proof["gen"], gen2.as_str(), "{proof}");
        assert!(has_intent_desire(&proof), "intent retained: {proof}");
        let subject = reply_window(&proof, "win-a");
        assert_eq!(subject["floating"], false, "{subject}");
        assert_eq!(subject["frame_hold"], "minimized", "{subject}");
        assert_eq!(
            reply_window(&proof, "win-ctrl")["alloc"],
            tile_alloc,
            "{proof}"
        );

        // Changed fresh facts (un-minimised) apply the retained
        // record consumer-visibly; the control keeps tiling.
        let applied = eval_capture(
            &service,
            true,
            &gnome_envelope_rows("adapter-2", &gen2, "src-pi-4", 4, live_rows, "[]"),
        );
        assert_eq!(applied["ready"], true, "{applied}");
        assert_eq!(applied["gen"], gen2.as_str(), "{applied}");
        let subject = reply_window(&applied, "win-a");
        assert_eq!(subject["floating"], true, "{subject}");
        assert_eq!(subject["frame_auth"], "untouched", "{subject}");
        assert_eq!(subject["member_auth"], "untouched", "{subject}");
        assert_eq!(subject["alloc"], serde_json::Value::Null, "{subject}");
        let control = reply_window(&applied, "win-ctrl");
        assert_eq!(control["floating"], false, "{control}");
        assert_eq!(control["alloc"], tile_alloc, "{control}");

        // Stable on the next capture, not a one-shot.
        let settled = eval_capture(
            &service,
            true,
            &gnome_envelope_rows("adapter-2", &gen2, "src-pi-5", 5, live_rows, "[]"),
        );
        assert_eq!(settled["ready"], true, "{settled}");
        assert_eq!(
            reply_window(&settled, "win-a")["floating"],
            true,
            "{settled}"
        );
    }

    #[test]
    fn gnome_armed_unready_session_refuses_suspend_and_resume() {
        // Readiness causal case: a bound but never-ready session
        // refuses suspend (`lifecycle-unavailable`, readiness is
        // the suspend gate) and therefore resume
        // (`resume-unavailable`); neither refusal mutates the
        // session, which then boots ready under its own generation.
        let service = WorldService::with_host(Host::Gnome);
        let handshake = eval_discover(
            &service,
            true,
            &gnome_handshake_body("adapter-1", "hs-ur-1"),
        );
        assert_eq!(handshake["ready"], false, "{handshake}");
        let gen1 = handshake["gen"].as_str().expect("gen").to_owned();

        let suspended = eval_discover(
            &service,
            true,
            &gnome_suspend_body("adapter-1", "susp-ur-1", &gen1),
        );
        assert_eq!(suspended["kind"], "lifecycle-unavailable", "{suspended}");
        assert_eq!(suspended["gen"], gen1.as_str(), "{suspended}");

        let refused = eval_discover(
            &service,
            true,
            &gnome_resume_body("adapter-2", "resume-ur-1", 2, false),
        );
        assert_eq!(refused["kind"], "resume-unavailable", "{refused}");
        assert_eq!(refused["gen"], "", "{refused}");

        let settings = eval_discover(
            &service,
            true,
            &gnome_settings_body("adapter-1", &gen1, "settings-ur-1", 1),
        );
        assert_eq!(settings["status"], "accepted", "{settings}");
        let ready = eval_capture(
            &service,
            true,
            &gnome_envelope("adapter-1", &gen1, "src-ur-1", 1),
        );
        assert_eq!(ready["ready"], true, "{ready}");
        assert_eq!(ready["gen"], gen1.as_str(), "{ready}");
    }

    #[test]
    fn gnome_host_alone_does_not_arm_evaluator() {
        // Host selection without the armed opt-in keeps the direct
        // entry refusals: no retention opt-in, every lifecycle arm
        // refuses in-band, and ordinary captures still route.
        let service = WorldService::with_host(Host::Gnome);
        let generation = gnome_boot(&service, false);
        let refused = eval_discover(
            &service,
            false,
            &gnome_suspend_body("adapter-1", "susp-gn-u1", &generation),
        );
        assert_eq!(refused["kind"], "lifecycle-unavailable", "{refused}");
        let accepted = eval_capture(
            &service,
            false,
            &gnome_envelope("adapter-1", &generation, "src-gn-u3", 3),
        );
        assert_eq!(accepted["ready"], true, "{accepted}");
    }

    #[test]
    fn default_evaluator_stays_kde_unarmed_and_host_opt_in_is_explicit() {
        // The historical default every existing spawner relies on:
        // no argument (and an explicit kde) stays the KDE unarmed
        // service, lifecycle arms refuse, and captures still route.
        let args = |values: &[&str]| values.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(parse_gnome_opt_in(&args(&[])), Ok(false));
        assert_eq!(parse_gnome_opt_in(&args(&["--host", "kde"])), Ok(false));
        assert_eq!(parse_gnome_opt_in(&args(&["--host=gnome"])), Ok(true));
        assert_eq!(parse_gnome_opt_in(&args(&["--host", "gnome"])), Ok(true));
        assert!(parse_gnome_opt_in(&args(&["--host", "auto"])).is_err());
        assert!(parse_gnome_opt_in(&args(&["--bogus"])).is_err());
        assert!(parse_gnome_opt_in(&args(&["--host=kde", "--host=gnome"])).is_err());

        let service = WorldService::new();
        assert_eq!(service.host(), Host::Kde);
        let discovery: serde_json::Value = serde_json::from_str(&evaluate(
            &service,
            &envelope("DiscoverWorld", &handshake_body("adapter-1", "req-0")),
        ))
        .expect("valid JSON");
        assert_eq!(discovery["ready"], false);
        let generation = discovery["gen"].as_str().expect("gen").to_owned();
        let settings: serde_json::Value = serde_json::from_str(&evaluate(
            &service,
            &envelope("DiscoverWorld", &settings_body(&generation)),
        ))
        .expect("valid JSON");
        assert_eq!(settings["status"], "accepted");

        let refused_suspend: serde_json::Value = serde_json::from_str(&evaluate(
            &service,
            &envelope(
                "DiscoverWorld",
                &gnome_suspend_body("adapter-1", "susp-def-1", &generation),
            ),
        ))
        .expect("valid JSON");
        assert_eq!(
            refused_suspend["kind"], "lifecycle-unavailable",
            "{refused_suspend}"
        );
        let refused_resume: serde_json::Value = serde_json::from_str(&evaluate(
            &service,
            &envelope(
                "DiscoverWorld",
                &gnome_resume_body("adapter-2", "resume-def-1", 2, false),
            ),
        ))
        .expect("valid JSON");
        assert_eq!(
            refused_resume["kind"], "lifecycle-unavailable",
            "{refused_resume}"
        );

        let accepted: serde_json::Value = serde_json::from_str(&evaluate(
            &service,
            &envelope(
                "DescribeWorld",
                &capture_body(&generation, 1, &empty_inner()),
            ),
        ))
        .expect("valid JSON");
        assert_eq!(accepted["ready"], true, "{accepted}");
    }
}
