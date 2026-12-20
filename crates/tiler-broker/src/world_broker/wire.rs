//! Strict v4 request parsing and bounded reply construction.
//!
//! Pure over strings: capture-envelope/queue/take/read parsing binds the
//! serving generation, canonical counters, and closed vocabulary before any
//! broker state moves. Reply builders bind only correlation, watermark, and
//! clock; unknown envelopes never match a real source.

use serde_json::Map;

use tiler_core::world_report_v4_checks::valid_command_v4;
use tiler_protocol::world_protocol::{
    decode_inline_entry_v4, encode_error, is_valid_adapter_id, is_valid_request_id,
};

use super::WorldBroker;
use super::state::{
    BROKER_KEYS, BROKER_VERSION, BrokerError, MAX_PENDING_COMMANDS, Settlement, is_canonical_u64,
};
use super::summary::{BrokerCall, BrokerCallSummary, BrokerReason, BrokerRoute};

impl WorldBroker {
    /// Bounded in-band rejection bound to the serving generation, with the
    /// source watermark and clock binding (empty/zero when the envelope
    /// never parsed).
    #[must_use]
    pub fn error_body(&self, kind: &str, message: &str) -> String {
        bind_response(
            &encode_error(kind, message, self.generation()),
            "",
            0,
            self.monotonic_ms(),
        )
    }

    /// Bounded route rejection with typed metadata for non-capture lanes.
    pub(super) fn route_error_call(
        &self,
        route: BrokerRoute,
        kind: &str,
        message: &str,
    ) -> BrokerCall {
        BrokerCall::new(
            self.error_body(kind, message),
            BrokerCallSummary::rejected(
                route,
                self.generation_token.clone(),
                BrokerReason::from_kind(kind),
            ),
        )
    }
}

/// Strict-parse failure: the source watermark binding when the outer
/// envelope parsed that far (empty/zero when even the envelope is broken,
/// which never matches a real source).
#[derive(Debug)]
pub(super) struct CaptureFailure {
    pub(super) source: String,
    pub(super) native_invalid: u64,
    pub(super) kind: &'static str,
    pub(super) message: &'static str,
}

impl CaptureFailure {
    fn blind(kind: &'static str, message: &'static str) -> Self {
        Self {
            source: String::new(),
            native_invalid: 0,
            kind,
            message,
        }
    }
}

/// Strict-parsed capture envelope: discovery-bound producer lifetime,
/// generation binding, per-capture source correlation plus its per-lifetime
/// monotonic sequence, native invalidation watermark, and the broker-key-
/// free inner observation object.
#[derive(Debug)]
pub(super) struct ParsedCapture {
    pub(super) adapter: String,
    pub(super) generation: String,
    pub(super) source: String,
    pub(super) source_seq: u64,
    pub(super) native_invalid: u64,
    pub(super) inner: serde_json::Map<String, serde_json::Value>,
    /// Raw optional capture-local command array. Shape and command validity
    /// are checked after capture binding/replay gates so invalid input can
    /// refuse in-band without advancing the source floor or draining.
    pub(super) inline_commands: Option<serde_json::Value>,
}

/// Strict-parsed queue request: serving generation binding, opaque
/// client, canonical per-client command id, the object command, and the
/// optional sibling renderer proof value.
#[derive(Debug)]
pub(super) struct ParsedQueueRequest {
    pub(super) generation: String,
    pub(super) client: String,
    pub(super) client_cmd: u64,
    pub(super) command: serde_json::Value,
    pub(super) proof: Option<serde_json::Value>,
}

/// Generation id alphabet (lowercase/digit/dash, bounded): mirrors the core
/// gate so the broker can bind generations without touching the engine.
fn is_generation_token(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Count the same compact serde JSON encoding used for a stamped wire report.
pub(super) fn compact_json_exceeds_limit(
    map: &Map<String, serde_json::Value>,
    limit: usize,
) -> bool {
    struct CountingSink {
        count: usize,
        limit: usize,
    }

    impl std::io::Write for CountingSink {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.count = self.count.saturating_add(buf.len());
            if self.count > self.limit {
                return Err(std::io::ErrorKind::WriteZero.into());
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    let mut sink = CountingSink { count: 0, limit };
    serde_json::to_writer(&mut sink, map).is_err()
}

/// Strictly validate one optional capture-local inline batch before any
/// dispatch side effect. Absent and empty arrays are no-ops. A non-array
/// shape refuses malformed. Every entry must decode through the v4 codec and
/// pass the same v4 vocabulary/subject rules as a queued command
/// (`snapshot-invalid`/`command-invalid`), and that per-entry refusal takes
/// precedence over the combined capacity check so mixed invalid+oversize
/// input still names the structural fault. Only then does the combined
/// parked-plus-inline batch cap at [`MAX_PENDING_COMMANDS`] (`queue-full`);
/// typed entries are not retained when the count is already excessive. Pure
/// over the raw value: never advances the source floor, allocates a command
/// sequence, or touches the queue.
pub(super) fn decode_inline_commands(
    raw: Option<&serde_json::Value>,
    parked: usize,
) -> Result<Vec<tiler_core::world_report::BatchedCommand>, (&'static str, &'static str)> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    let Some(items) = raw.as_array() else {
        return Err(("malformed", "request is malformed"));
    };
    let over_capacity = parked.saturating_add(items.len()) > MAX_PENDING_COMMANDS;
    let mut commands = if over_capacity {
        Vec::new()
    } else {
        Vec::with_capacity(items.len())
    };
    for (index, item) in items.iter().enumerate() {
        // Sequence placeholder: the capture assigns the real staged range
        // after capacity and binding gates; proof and command ride
        // verbatim, never synthesised.
        let seq = u64::try_from(index).unwrap_or(u64::MAX);
        let Ok(entry) = decode_inline_entry_v4(seq, item) else {
            return Err(("snapshot-invalid", "command-invalid"));
        };
        if !valid_command_v4(&entry.command) {
            return Err(("snapshot-invalid", "command-invalid"));
        }
        if !over_capacity {
            commands.push(entry);
        }
    }
    if over_capacity {
        return Err(("queue-full", "command queue is full"));
    }
    Ok(commands)
}

/// Strict v4 capture envelope parse: exact keys
/// (`v,adapter,gen,source,sourceSeq,nativeInvalid,report`, plus optional
/// `inlineCommands`), v4 outer version,
/// opaque lifetime, generation alphabet, opaque source correlation, canonical
/// per-lifetime source sequence, canonical watermark, object report carrying
/// capture facts only (no nested `v` and no broker-owned stamp key).
/// Outer-envelope failures bind empty/zero; inner-report failures still bind
/// the parsed source watermark so the actuator can fence the rejection.
pub(super) fn parse_capture_envelope(envelope: &str) -> Result<ParsedCapture, CaptureFailure> {
    let failure = |kind: &'static str, message: &'static str| CaptureFailure::blind(kind, message);
    let value = tiler_protocol::connection_protocol::parse_strict_json(envelope)
        .map_err(|_| failure("malformed", "request is malformed"))?;
    let serde_json::Value::Object(mut map) = value else {
        return Err(failure("malformed", "request is malformed"));
    };
    let has_inline = map.contains_key("inlineCommands");
    if map.len() != 7 + usize::from(has_inline)
        || !map.contains_key("v")
        || !map.contains_key("adapter")
        || !map.contains_key("gen")
        || !map.contains_key("source")
        || !map.contains_key("sourceSeq")
        || !map.contains_key("nativeInvalid")
        || !map.contains_key("report")
    {
        if map.keys().any(|k| {
            k != "v"
                && k != "adapter"
                && k != "gen"
                && k != "source"
                && k != "sourceSeq"
                && k != "nativeInvalid"
                && k != "report"
                && k != "inlineCommands"
        }) {
            return Err(failure(
                "unknown-field",
                "request contains an unknown field",
            ));
        }
        return Err(failure("malformed", "request is malformed"));
    }
    if map.get("v").and_then(serde_json::Value::as_u64) != Some(u64::from(BROKER_VERSION)) {
        return Err(failure(
            "unsupported-version",
            "unsupported contract version",
        ));
    }
    let mut take_string = |key, valid: fn(&str) -> bool| match map.remove(key) {
        Some(serde_json::Value::String(text)) if valid(&text) => Ok(text),
        _ => Err(failure(
            "unknown-value",
            "request contains an unknown value",
        )),
    };
    let adapter = take_string("adapter", is_valid_adapter_id)?;
    let generation = take_string("gen", is_generation_token)?;
    let source = take_string("source", is_valid_request_id)?;
    let source_seq = map
        .get("sourceSeq")
        .and_then(serde_json::Value::as_str)
        .filter(|s| is_canonical_u64(s))
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or_else(|| failure("unknown-value", "request contains an unknown value"))?;
    let watermark = map
        .get("nativeInvalid")
        .and_then(serde_json::Value::as_str)
        .filter(|s| is_canonical_u64(s))
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or_else(|| failure("unknown-value", "request contains an unknown value"))?;
    let bound = |source, kind, message| CaptureFailure {
        source,
        native_invalid: watermark,
        kind,
        message,
    };
    let inner = match map.remove("report") {
        Some(serde_json::Value::Object(inner)) => inner,
        _ => return Err(bound(source, "malformed", "request is malformed")),
    };
    if inner.contains_key("v") || BROKER_KEYS.iter().any(|k| inner.contains_key(*k)) {
        return Err(bound(
            source,
            "unknown-field",
            "request contains an unknown field",
        ));
    }
    let inline_commands = map.remove("inlineCommands");
    Ok(ParsedCapture {
        adapter,
        generation,
        source,
        source_seq,
        native_invalid: watermark,
        inner,
        inline_commands,
    })
}

/// Strict queue-request parse: exact keys (plus optional sibling
/// `rendererInput` proof), v4, serving generation binding,
/// opaque client, canonical per-client command id, object command.
pub(super) fn parse_queue_request(
    request: &str,
) -> Result<ParsedQueueRequest, (&'static str, &'static str)> {
    let value = tiler_protocol::connection_protocol::parse_strict_json(request)
        .map_err(|_| ("malformed", "request is malformed"))?;
    let mut map = match value {
        serde_json::Value::Object(map) => map,
        _ => return Err(("malformed", "request is malformed")),
    };
    let has_proof = map.contains_key("rendererInput");
    if map.len() != 5 + usize::from(has_proof)
        || !map.contains_key("v")
        || !map.contains_key("gen")
        || !map.contains_key("client")
        || !map.contains_key("clientCmd")
        || !map.contains_key("command")
    {
        if map.keys().any(|k| {
            k != "v"
                && k != "gen"
                && k != "client"
                && k != "clientCmd"
                && k != "command"
                && k != "rendererInput"
        }) {
            return Err(("unknown-field", "request contains an unknown field"));
        }
        return Err(("malformed", "request is malformed"));
    }
    if map.get("v").and_then(serde_json::Value::as_u64) != Some(u64::from(BROKER_VERSION)) {
        return Err(("unsupported-version", "unsupported contract version"));
    }
    let generation = map
        .get("gen")
        .and_then(serde_json::Value::as_str)
        .filter(|s| is_generation_token(s))
        .ok_or(("unknown-value", "request contains an unknown value"))?;
    let client = map
        .get("client")
        .and_then(serde_json::Value::as_str)
        .filter(|s| is_valid_adapter_id(s))
        .ok_or(("unknown-value", "request contains an unknown value"))?;
    let client_cmd = map
        .get("clientCmd")
        .and_then(serde_json::Value::as_str)
        .filter(|s| is_canonical_u64(s))
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or(("unknown-value", "request contains an unknown value"))?;
    let generation = generation.to_owned();
    let client = client.to_owned();
    let command = map
        .remove("command")
        .ok_or(("malformed", "request is malformed"))?;
    if !command.is_object() {
        return Err(("unknown-value", "request contains an unknown value"));
    }
    Ok(ParsedQueueRequest {
        generation,
        client,
        client_cmd,
        command,
        proof: map.remove("rendererInput"),
    })
}

/// Strict take-request parse: exact keys, v4, serving generation binding,
/// opaque client, canonical id.
pub(super) fn parse_take_request(
    request: &str,
) -> Result<(String, String, u64), (&'static str, &'static str)> {
    let value = tiler_protocol::connection_protocol::parse_strict_json(request)
        .map_err(|_| ("malformed", "request is malformed"))?;
    let map = value
        .as_object()
        .ok_or(("malformed", "request is malformed"))?;
    if map.len() != 4
        || !map.contains_key("v")
        || !map.contains_key("gen")
        || !map.contains_key("client")
        || !map.contains_key("clientCmd")
    {
        if map
            .keys()
            .any(|k| k != "v" && k != "gen" && k != "client" && k != "clientCmd")
        {
            return Err(("unknown-field", "request contains an unknown field"));
        }
        return Err(("malformed", "request is malformed"));
    }
    if map.get("v").and_then(serde_json::Value::as_u64) != Some(u64::from(BROKER_VERSION)) {
        return Err(("unsupported-version", "unsupported contract version"));
    }
    let generation = map
        .get("gen")
        .and_then(serde_json::Value::as_str)
        .filter(|s| is_generation_token(s))
        .ok_or(("unknown-value", "request contains an unknown value"))?;
    let client = map
        .get("client")
        .and_then(serde_json::Value::as_str)
        .filter(|s| is_valid_adapter_id(s))
        .ok_or(("unknown-value", "request contains an unknown value"))?;
    let client_cmd = map
        .get("clientCmd")
        .and_then(serde_json::Value::as_str)
        .filter(|s| is_canonical_u64(s))
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or(("unknown-value", "request contains an unknown value"))?;
    Ok((generation.to_owned(), client.to_owned(), client_cmd))
}

/// Strict wait-request parse: exact keys (`v,gen,adapter,nonce,cursor`),
/// v4, serving-generation binding, discovery-bound producer lifetime,
/// opaque waiter correlation, canonical cursor.
pub fn parse_wait_request(
    request: &str,
) -> Result<(String, String, String, u64), (&'static str, &'static str)> {
    let value = tiler_protocol::connection_protocol::parse_strict_json(request)
        .map_err(|_| ("malformed", "request is malformed"))?;
    let map = value
        .as_object()
        .ok_or(("malformed", "request is malformed"))?;
    if map.len() != 5
        || !map.contains_key("v")
        || !map.contains_key("gen")
        || !map.contains_key("adapter")
        || !map.contains_key("nonce")
        || !map.contains_key("cursor")
    {
        if map
            .keys()
            .any(|k| k != "v" && k != "gen" && k != "adapter" && k != "nonce" && k != "cursor")
        {
            return Err(("unknown-field", "request contains an unknown field"));
        }
        return Err(("malformed", "request is malformed"));
    }
    if map.get("v").and_then(serde_json::Value::as_u64) != Some(u64::from(BROKER_VERSION)) {
        return Err(("unsupported-version", "unsupported contract version"));
    }
    let generation = map
        .get("gen")
        .and_then(serde_json::Value::as_str)
        .filter(|s| is_generation_token(s))
        .ok_or(("unknown-value", "request contains an unknown value"))?;
    let adapter = map
        .get("adapter")
        .and_then(serde_json::Value::as_str)
        .filter(|s| is_valid_adapter_id(s))
        .ok_or(("unknown-value", "request contains an unknown value"))?;
    let nonce = map
        .get("nonce")
        .and_then(serde_json::Value::as_str)
        .filter(|s| is_valid_request_id(s))
        .ok_or(("unknown-value", "request contains an unknown value"))?;
    let cursor = map
        .get("cursor")
        .and_then(serde_json::Value::as_str)
        .filter(|s| is_canonical_u64(s))
        .and_then(|s| s.parse::<u64>().ok())
        .ok_or(("unknown-value", "request contains an unknown value"))?;
    Ok((
        generation.to_owned(),
        adapter.to_owned(),
        nonce.to_owned(),
        cursor,
    ))
}

/// Strict read-request parse: exact keys, v4, opaque correlation.
pub(super) fn parse_read_request(request: &str) -> Result<String, (&'static str, &'static str)> {
    let value = tiler_protocol::connection_protocol::parse_strict_json(request)
        .map_err(|_| ("malformed", "request is malformed"))?;
    let map = value
        .as_object()
        .ok_or(("malformed", "request is malformed"))?;
    if map.len() != 2 || !map.contains_key("v") || !map.contains_key("req") {
        if map.keys().any(|k| k != "v" && k != "req") {
            return Err(("unknown-field", "request contains an unknown field"));
        }
        return Err(("malformed", "request is malformed"));
    }
    if map.get("v").and_then(serde_json::Value::as_u64) != Some(u64::from(BROKER_VERSION)) {
        return Err(("unsupported-version", "unsupported contract version"));
    }
    let req = map
        .get("req")
        .and_then(serde_json::Value::as_str)
        .filter(|s| is_valid_request_id(s))
        .ok_or(("unknown-value", "request contains an unknown value"))?;
    Ok(req.to_owned())
}

pub(super) fn map_protocol_reply_error(
    err: tiler_protocol::world_protocol::WorldProtocolError,
) -> BrokerError {
    let rule = if err.message == "request contains an unknown value" {
        err.kind
    } else {
        err.message
    };
    BrokerError::InvalidReply(rule)
}

/// Extend a core reply or in-band error object with the source watermark
/// and dispatch-clock binding. Pure over the strings; never echoes payload
/// beyond the correlation, watermark, and clock.
pub(super) fn bind_response(reply: &str, source: &str, watermark: u64, clock: u64) -> String {
    let mut value: serde_json::Value = serde_json::from_str(reply).unwrap_or_default();
    if let Some(map) = value.as_object_mut() {
        map.insert("source".to_owned(), json_string(source));
        map.insert(
            "nativeInvalid".to_owned(),
            json_string(&watermark.to_string()),
        );
        map.insert("clock".to_owned(), json_string(&clock.to_string()));
        // Broker-owned bound actuator associations default to null here;
        // the accepted-reply path overwrites them via `inject_gesture_assocs`
        // before binding. Rejections and errors always carry null (never a
        // fabricated binding), so the script can require the association
        // without a separate absence proof.
        if !map.contains_key("gestureAssoc") {
            map.insert("gestureAssoc".to_owned(), serde_json::Value::Null);
        }
        if !map.contains_key("gestureSettledAssoc") {
            map.insert("gestureSettledAssoc".to_owned(), serde_json::Value::Null);
        }
    }
    value.to_string()
}

/// Encode one per-command terminal result through the exact canonical lane:
/// `Rejected` never reaches here (the caller fails those with the core
/// kind); anything else (including `None`) readies with the encoded
/// outcome, null when the snapshot alone is the outcome.
pub(super) fn encode_result_value(
    result: &Option<tiler_core::world_report::CommandResult>,
) -> serde_json::Value {
    let mut encoded = String::new();
    tiler_protocol::world_command_result::encode_command_result(&mut encoded, result);
    serde_json::from_str(&encoded).unwrap_or(serde_json::Value::Null)
}

pub(super) fn queue_reply(
    outcome: &str,
    generation: &str,
    client: &str,
    client_cmd: &str,
    global: Option<u64>,
) -> String {
    let global_json = match global {
        Some(seq) => format!("\"{seq}\""),
        None => "null".to_owned(),
    };
    format!(
        "{{\"v\":4,\"outcome\":\"{outcome}\",\"gen\":\"{generation}\",\
          \"client\":\"{client}\",\"clientCmd\":\"{client_cmd}\",\
          \"globalCmd\":{global_json}}}"
    )
}

pub(super) fn take_pending_reply(generation: &str) -> String {
    format!("{{\"v\":4,\"outcome\":\"pending\",\"gen\":\"{generation}\"}}")
}

/// Terminal take reply for one settlement: `ready` with the core result
/// (possibly null when the snapshot alone is the outcome), or `failed`
/// with the explicit rejection kind/message. Never effects, never replay.
pub(super) fn take_settlement_reply(generation: &str, settlement: &Settlement) -> String {
    match settlement {
        Settlement::Ready { global_seq, result } => format!(
            "{{\"v\":4,\"outcome\":\"ready\",\"gen\":\"{generation}\",\
              \"globalCmd\":\"{global_seq}\",\"result\":{result}}}"
        ),
        Settlement::Failed {
            global_seq,
            kind,
            message,
        } => format!(
            "{{\"v\":4,\"outcome\":\"failed\",\"gen\":\"{generation}\",\
              \"globalCmd\":\"{global_seq}\",\"kind\":\"{kind}\",\"message\":\"{message}\"}}"
        ),
    }
}

pub(super) fn take_duplicate_reply(generation: &str) -> String {
    format!("{{\"v\":4,\"outcome\":\"duplicate\",\"gen\":\"{generation}\"}}")
}

pub(super) fn json_string(value: &str) -> serde_json::Value {
    serde_json::Value::String(value.to_owned())
}
