//! Whole-report v4 decoding: implicit/explicit command decoding, the
//! staged report envelope, section decoding, and the host capability gate.

use crate::world_roster_wire;
use tiler_core::boundary::CoreCommand;
use tiler_core::bounds::is_opaque_id;
use tiler_core::connection::HostCapabilities;
use tiler_core::directional::{OutputId, WindowId, WindowSubject, WorkspaceId};
use tiler_core::ids::{MAX_CORRELATION_LEN, MAX_GENERATION_LEN};
use tiler_core::world_report::{
    AttemptLaneV4, BatchedCommand, FocusDirectionalSubject, IntentRecord, MAX_INTENT_RECORDS,
    RendererInput, WorldCommand, WorldReportV4, check_screen_structure,
};

use super::error::{
    KIND_OVERSIZED, KIND_SNAPSHOT, KIND_VERSION, MSG_OVERSIZED, MSG_VERSION, Result,
    WORLD_MAX_REQUEST_BYTES, WorldProtocolError, malformed, snapshot_invalid, unknown_value,
};
use super::presentation::{
    decode_focus_changes, decode_focus_feedback, decode_gesture_ingress, decode_renderer_input,
};
use super::report_rows::{
    AttemptRowOutcome, NativeRowOutcome, decode_creation_attempt_v4, decode_fact_v4,
    decode_native_v4, decode_presentation_v4, is_current_focus_marker,
};
use super::request::{
    CreationReceiptWire, CursorHitWire, DecodedReportV4, GestureIngressWire, ReportWireOptionals,
    WORLD_PROTOCOL_VERSION_V4, decode_command,
};
use super::rows::{ScreenRowOutcome, WindowRowOutcome, decode_closed_ids, decode_screen};
use super::values::{
    as_object, check_keys, check_keys_with_optional, decode_send_source, is_correlation_text,
    is_generation_text, opt_point_or_null, opt_rect_or_null, opt_u64_or_null, parse_direction,
    parse_resize_selector, parse_u64_decimal, req_bool, req_bounded, req_id, req_str, req_u64_str,
};

/// Decode one execution-time (`win:{"currentFocus":true}`) v4 command: the adapter names
/// the payload only. The wrapped explicit command carries a placeholder
/// empty subject that never executes; the core substitutes the retained
/// canonical focus at execution time.
pub(crate) fn decode_implicit_command_v4(
    map: &serde_json::Map<String, serde_json::Value>,
    op: &str,
) -> Result<WorldCommand> {
    use tiler_core::world_report::WorldCommand as C;
    match op {
        "focus" => {
            check_keys(map, &["op", "win"])?;
            Ok(C::Focus {
                window: WindowSubject::CurrentFocus,
            })
        }
        "send" => {
            check_keys(map, &["op", "win", "out", "ws", "follow"])?;
            Ok(C::Send {
                window: WindowSubject::CurrentFocus,
                target_output: OutputId(req_id(map, "out")?),
                target_workspace: WorkspaceId(req_id(map, "ws")?),
                follow: req_bool(map, "follow")?,
            })
        }
        "send-relative" => {
            check_keys(map, &["op", "win", "source", "delta", "follow"])?;
            let delta = map
                .get("delta")
                .and_then(serde_json::Value::as_i64)
                .and_then(|v| i32::try_from(v).ok())
                .ok_or_else(malformed)?;
            if delta != -1 && delta != 1 {
                return Err(unknown_value());
            }
            let source = decode_send_source(map, "source")?;
            Ok(C::SendRelative {
                window: WindowSubject::CurrentFocus,
                source,
                delta,
                follow: req_bool(map, "follow")?,
            })
        }
        "send-numbered" => {
            check_keys(map, &["op", "win", "source", "index", "follow"])?;
            let index = map
                .get("index")
                .and_then(serde_json::Value::as_u64)
                .and_then(|v| u8::try_from(v).ok())
                .ok_or_else(malformed)?;
            if index > 9 {
                return Err(unknown_value());
            }
            let source = decode_send_source(map, "source")?;
            Ok(C::SendNumbered {
                window: WindowSubject::CurrentFocus,
                source,
                index,
                follow: req_bool(map, "follow")?,
            })
        }
        "focus-directional" => {
            check_keys(map, &["op", "win", "direction"])?;
            Ok(C::FocusDirectional {
                window: FocusDirectionalSubject::CurrentFocus,
                direction: parse_direction(req_str(map, "direction")?)?,
            })
        }
        "move-directional" => {
            check_keys(map, &["op", "win", "direction", "sameAxis"])?;
            let same_axis =
                tiler_core::directional::SameAxisMove::parse_wire(req_str(map, "sameAxis")?)
                    .ok_or_else(unknown_value)?;
            Ok(C::MoveDirectional {
                window: WindowSubject::CurrentFocus,
                direction: parse_direction(req_str(map, "direction")?)?,
                same_axis,
            })
        }
        "send-directional" => {
            check_keys(map, &["op", "win", "direction", "follow"])?;
            Ok(C::SendDirectional {
                window: WindowSubject::CurrentFocus,
                direction: parse_direction(req_str(map, "direction")?)?,
                follow: req_bool(map, "follow")?,
            })
        }
        "toggle-maximize" => {
            check_keys(map, &["op", "win"])?;
            Ok(C::ToggleMaximize {
                window: WindowSubject::CurrentFocus,
            })
        }
        "set-sticky" => {
            check_keys(map, &["op", "win", "value"])?;
            Ok(C::SetSticky {
                window: WindowSubject::CurrentFocus,
                value: req_bool(map, "value")?,
            })
        }
        "toggle-sticky" => {
            check_keys(map, &["op", "win"])?;
            Ok(C::ToggleSticky {
                window: WindowSubject::CurrentFocus,
            })
        }
        "set-fullscreen" => {
            check_keys(map, &["op", "win", "value"])?;
            Ok(C::SetFullscreen {
                window: WindowSubject::CurrentFocus,
                value: req_bool(map, "value")?,
            })
        }
        "toggle-fullscreen" => {
            check_keys(map, &["op", "win"])?;
            Ok(C::ToggleFullscreen {
                window: WindowSubject::CurrentFocus,
            })
        }
        "toggle-float" => {
            check_keys(map, &["op", "win", "rect"])?;
            Ok(C::Operation(CoreCommand::ToggleFloat {
                window: WindowSubject::CurrentFocus,
                float_rect: opt_rect_or_null(map, "rect")?,
            }))
        }
        "toggle-orientation" => {
            check_keys(map, &["op", "win"])?;
            Ok(C::Operation(CoreCommand::ToggleOrientation {
                window: WindowSubject::CurrentFocus,
            }))
        }
        "resize" => {
            check_keys(map, &["op", "win", "direction", "mode", "press"])?;
            let mode = parse_resize_selector(req_str(map, "mode")?)?;
            let press = map
                .get("press")
                .and_then(serde_json::Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(malformed)?;
            Ok(C::Operation(CoreCommand::Resize {
                window: WindowSubject::CurrentFocus,
                direction: parse_direction(req_str(map, "direction")?)?,
                mode,
                press_index: press,
            }))
        }
        _ => Err(unknown_value()),
    }
}

/// Decode one bare v4 command value (queue-lane ingress): the same
/// `win:{"currentFocus":true}` execution-time spelling the report lane
/// accepts. Shape-only; execution resolves the subject from retained
/// canonical focus.
pub fn decode_command_value_v4(value: &serde_json::Value) -> Result<WorldCommand> {
    decode_command_v4(value)
}

/// Decode one broker inline entry: the flat v4 command object with an
/// optional embedded `"rendererInput"` proof key. Absent proof is proofless;
/// a present proof must be a valid [`RendererInput`] object (null refuses,
/// as do malformed or extra-keyed proofs). The proof key never reaches the
/// closed command decoder: it is validated here and stripped, so every
/// other key keeps its existing vocabulary. The bare report-lane command
/// stays closed and never accepts this key.
pub fn decode_inline_entry_v4(seq: u64, value: &serde_json::Value) -> Result<BatchedCommand> {
    let map = as_object(value)?;
    let proof = match map.get("rendererInput") {
        None => None,
        Some(proof) => Some(decode_renderer_input(proof)?),
    };
    let command = if proof.is_some() {
        let mut stripped = map.clone();
        stripped.remove("rendererInput");
        decode_command_v4(&serde_json::Value::Object(stripped))?
    } else {
        decode_command_v4(value)?
    };
    Ok(BatchedCommand {
        seq,
        command,
        renderer_input: proof,
    })
}

/// Decode the optional proof half of one queued command envelope: the
/// envelope carries `"rendererInput"` alongside `"command"`, never inside
/// the command payload. Absent proof is proofless; a present proof must be
/// a valid [`RendererInput`] object (null refuses).
pub fn decode_queue_entry_proof_v4(
    value: Option<&serde_json::Value>,
) -> Result<Option<RendererInput>> {
    match value {
        None => Ok(None),
        Some(proof) => Ok(Some(decode_renderer_input(proof)?)),
    }
}

/// Staged v4 command decode: every v3 direct world-command arm except the
/// removed `switch-view` alias (which refuses as an unknown value).
/// The removed `operation` wrapper refuses as well; its three promoted
/// payloads (`toggle-float`, `toggle-orientation`, `resize`) decode
/// directly into the equivalent [`CoreCommand`] operation instead.
/// A `win:{"currentFocus":true}` subject on any windowed op decodes to the
/// execution-time core-focus wrapper (resolved from retained canonical focus at
/// execution); explicit strings keep their by-id meaning, and the empty
/// `focus-directional` win keeps its genuine no-focus meaning. Missing,
/// null, or otherwise malformed subjects refuse exactly as before.
pub(crate) fn decode_command_v4(value: &serde_json::Value) -> Result<WorldCommand> {
    let map = as_object(value)?;
    if is_current_focus_marker(map.get("win")) {
        let op = req_str(map, "op")?;
        return decode_implicit_command_v4(map, op);
    }
    let op = req_str(map, "op")?;
    match op {
        "switch-view" | "operation" => Err(unknown_value()),
        // By-id focus has no direction; an extra `direction` key refuses.
        "focus" => {
            check_keys(map, &["op", "win"])?;
            Ok(WorldCommand::Focus {
                window: WindowSubject::Window(WindowId(req_id(map, "win")?)),
            })
        }
        "toggle-float" => {
            check_keys(map, &["op", "win", "rect"])?;
            Ok(WorldCommand::Operation(CoreCommand::ToggleFloat {
                window: WindowSubject::Window(WindowId(req_id(map, "win")?)),
                float_rect: opt_rect_or_null(map, "rect")?,
            }))
        }
        "toggle-orientation" => {
            check_keys(map, &["op", "win"])?;
            Ok(WorldCommand::Operation(CoreCommand::ToggleOrientation {
                window: WindowSubject::Window(WindowId(req_id(map, "win")?)),
            }))
        }
        "resize" => {
            check_keys(map, &["op", "win", "direction", "mode", "press"])?;
            let mode = parse_resize_selector(req_str(map, "mode")?)?;
            let press = map
                .get("press")
                .and_then(serde_json::Value::as_u64)
                .and_then(|v| u32::try_from(v).ok())
                .ok_or_else(malformed)?;
            Ok(WorldCommand::Operation(CoreCommand::Resize {
                window: WindowSubject::Window(WindowId(req_id(map, "win")?)),
                direction: parse_direction(req_str(map, "direction")?)?,
                mode,
                press_index: press,
            }))
        }
        _ => decode_command(value),
    }
}

/// Decode one JSON v4 world request into the staged core report plus its
/// optional wire metadata. Enforces byte length first (4 MiB), the v4
/// envelope keys (`rendererInput` required, `views` refused), the v4
/// contract version, per-lane row decodes with narrow holds, and the
/// structural decoder gate (section caps, id/duplicate/rect shape,
/// closed/live overlap, native binding coverage, attempt identity dupes,
/// renderer/command pairing). Never logs or echoes payload bytes. The
/// staged report is shape-only: capability-context verdicts (sticky,
/// unavailable facts, host-owned arm selection) stay valid typed rows for
/// the staged engine use.
pub fn decode_report_v4(json: &str) -> std::result::Result<DecodedReportV4, WorldProtocolError> {
    if json.len() > WORLD_MAX_REQUEST_BYTES {
        return Err(WorldProtocolError {
            kind: KIND_OVERSIZED,
            message: MSG_OVERSIZED,
        });
    }
    let value: serde_json::Value =
        crate::connection_protocol::parse_strict_json(json).map_err(|e| {
            if e.0 == "oversized" {
                WorldProtocolError {
                    kind: KIND_OVERSIZED,
                    message: MSG_OVERSIZED,
                }
            } else {
                malformed()
            }
        })?;
    let map = as_object(&value)?;
    decode_report_v4_map(map)
}

/// Decode one already-parsed, duplicate-checked JSON object map into the typed
/// core v4 report plus its optional wire metadata.
///
/// Caller contract: `map` must come from a strict duplicate-rejecting JSON
/// parse (such as [`crate::connection_protocol::parse_strict_json`]) and the
/// caller must enforce the [`WORLD_MAX_REQUEST_BYTES`] compact-encoding byte
/// limit before calling this entry point. Raw wire callers should use
/// [`decode_report_v4`] / [`decode_request_with_wire`].
pub fn decode_report_v4_map(
    map: &serde_json::Map<String, serde_json::Value>,
) -> std::result::Result<DecodedReportV4, WorldProtocolError> {
    decode_report_v4_map_with_context(map, true)
}

/// Capability-bound variant of [`decode_report_v4_map`], with the same
/// caller requirements. A false `detached_allowed` holds identifiable report
/// rows carrying detached evidence and rejects ordered detached focus events.
pub fn decode_report_v4_map_with_context(
    map: &serde_json::Map<String, serde_json::Value>,
    detached_allowed: bool,
) -> std::result::Result<DecodedReportV4, WorldProtocolError> {
    check_keys_with_optional(
        map,
        &[
            "v",
            "adapter",
            "gen",
            "obs",
            "reqSeq",
            "req",
            "cmdSeq",
            "command",
            "screens",
            "windows",
            "closed",
            "native",
            "focused",
            "foregroundKnown",
            "focusChanges",
            "complete",
            "gesture",
            "cursor",
            "actionForeground",
            "actionCached",
            "actionOutputs",
            "presentation",
            "intentRecords",
            "propertyAttempts",
            "focusFeedback",
            "rendererInput",
            "pointerActivity",
            "warpSpent",
        ],
        &[
            "cursorHit",
            "monotonicMs",
            "primary",
            "creationAttempts",
            "gestureIngress",
            "rosterFeedback",
        ],
    )?;
    let version = map
        .get("v")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(malformed)?;
    if version != u64::from(WORLD_PROTOCOL_VERSION_V4) {
        return Err(WorldProtocolError {
            kind: KIND_VERSION,
            message: MSG_VERSION,
        });
    }
    let command_seq = opt_u64_or_null(map, "cmdSeq")?;
    let command = match map.get("command") {
        None => return Err(malformed()),
        Some(serde_json::Value::Null) => None,
        Some(value) => Some(decode_command_v4(value)?),
    };
    if command_seq.is_none() != command.is_none() {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: "command-pair-invalid",
        });
    }
    // No `valid_command` verdict gate here: every typed command shape is
    // enforced at decode above (unknown ops/tokens, ranges, id grammar),
    // and command verdicts belong to the staged engine use. In particular
    // the v4 direction-less focus spells absence as the empty direction,
    // which the legacy direction vocabulary would misread as invalid.
    let screens_value = map.get("screens").ok_or_else(malformed)?;
    let mut screens = Vec::new();
    let mut held_screens = Vec::new();
    let mut held_screen_fields = Vec::new();
    for (ordinal, item) in screens_value
        .as_array()
        .ok_or_else(malformed)?
        .iter()
        .enumerate()
    {
        match decode_screen(item, ordinal)? {
            ScreenRowOutcome::Valid(screen) => screens.push(screen),
            ScreenRowOutcome::Held { row, fields } => {
                held_screen_fields.push((row.ordinal, fields));
                held_screens.push(row);
            }
        }
    }
    if screens.len().saturating_add(held_screens.len())
        > tiler_core::world_report::MAX_WORLD_SCREENS
    {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: "section-over-cap",
        });
    }
    // Shared cross-row screen gate: duplicate outputs refuse across valid
    // and held rows (rect-pair/complete shapes already gated per row).
    {
        let mut seen_outputs = std::collections::BTreeSet::new();
        for screen in &screens {
            if let Some(reason) = check_screen_structure(screen, &mut seen_outputs) {
                return Err(WorldProtocolError {
                    kind: KIND_SNAPSHOT,
                    message: reason,
                });
            }
        }
        for held in &held_screens {
            if !seen_outputs.insert(held.output.0.clone()) {
                return Err(WorldProtocolError {
                    kind: KIND_SNAPSHOT,
                    message: "duplicate-screen",
                });
            }
        }
    }
    let windows_value = map.get("windows").ok_or_else(malformed)?;
    let mut windows = Vec::new();
    let mut held_windows = Vec::new();
    let mut held_window_fields = Vec::new();
    let mut seen_windows = std::collections::BTreeSet::new();
    for (ordinal, item) in windows_value
        .as_array()
        .ok_or_else(malformed)?
        .iter()
        .enumerate()
    {
        match decode_fact_v4(item, ordinal, &mut seen_windows, detached_allowed)? {
            WindowRowOutcome::Valid(fact) => windows.push(*fact),
            WindowRowOutcome::Held { row, fields } => {
                held_window_fields.push((row.ordinal, fields));
                held_windows.push(row);
            }
        }
    }
    if windows.len().saturating_add(held_windows.len()) > tiler_core::world_report::MAX_WORLD_FACTS
    {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: "section-over-cap",
        });
    }
    let closed_value = map.get("closed").ok_or_else(malformed)?;
    let closed = decode_closed_ids(closed_value)?;
    if closed.len() > tiler_core::world_report::MAX_WORLD_CLOSED {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: "section-over-cap",
        });
    }
    {
        let mut seen_closed = std::collections::BTreeSet::new();
        for id in &closed {
            if !seen_closed.insert(id.0.clone()) {
                return Err(WorldProtocolError {
                    kind: KIND_SNAPSHOT,
                    message: "duplicate-closed",
                });
            }
            // Closed ids must not also be live: one id cannot be both
            // observed (valid or held) and reported closed.
            if seen_windows.contains(&id.0) {
                return Err(WorldProtocolError {
                    kind: KIND_SNAPSHOT,
                    message: "closed-overlaps-live",
                });
            }
        }
    }
    let native_value = map.get("native").ok_or_else(malformed)?;
    let mut native = Vec::new();
    let mut held_native = Vec::new();
    let mut held_native_fields = Vec::new();
    let mut seen_native_outputs = std::collections::BTreeSet::new();
    for (ordinal, item) in native_value
        .as_array()
        .ok_or_else(malformed)?
        .iter()
        .enumerate()
    {
        match decode_native_v4(item, ordinal, &mut seen_native_outputs, detached_allowed)? {
            NativeRowOutcome::Valid(row) => native.push(row),
            NativeRowOutcome::Held { row, fields } => {
                held_native_fields.push((row.ordinal, fields));
                held_native.push(row);
            }
        }
    }
    if native.len().saturating_add(held_native.len()) > tiler_core::world_report::MAX_WORLD_SCREENS
    {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: "section-over-cap",
        });
    }
    // Native binding gate over valid and held rows (mirrors the core
    // gate): known screen outputs (valid or held) only, exact occupancy
    // coverage, native id budget across both row kinds.
    {
        let mut known_outputs: std::collections::BTreeSet<&str> =
            screens.iter().map(|row| row.output.0.as_str()).collect();
        for held in &held_screens {
            known_outputs.insert(held.output.0.as_str());
        }
        let mut total_native = 0usize;
        for row in &native {
            if !known_outputs.contains(row.output.0.as_str()) {
                return Err(WorldProtocolError {
                    kind: KIND_SNAPSHOT,
                    message: "native-output-unknown",
                });
            }
            if row.native_order.len() != row.occupancy.len() {
                return Err(WorldProtocolError {
                    kind: KIND_SNAPSHOT,
                    message: "native-occupancy-incomplete",
                });
            }
            total_native += row.native_order.len();
        }
        for held in &held_native {
            if !known_outputs.contains(held.output.0.as_str()) {
                return Err(WorldProtocolError {
                    kind: KIND_SNAPSHOT,
                    message: "native-output-unknown",
                });
            }
            total_native = total_native.saturating_add(held.order_len);
        }
        if total_native > tiler_core::world_report::MAX_WORLD_NATIVE {
            return Err(WorldProtocolError {
                kind: KIND_SNAPSHOT,
                message: "native-over-cap",
            });
        }
    }
    // Tolerant monotonic clock: missing backfills 0 (unreported). A
    // present value must be a canonical decimal string; JSON numbers
    // refuse.
    let monotonic_ms = match map.get("monotonicMs") {
        None => 0,
        Some(serde_json::Value::String(text)) => {
            parse_u64_decimal(text).ok_or_else(unknown_value)?
        }
        Some(_) => return Err(unknown_value()),
    };
    let property_attempts_value = map.get("propertyAttempts").ok_or_else(malformed)?;
    let property_items = property_attempts_value.as_array().ok_or_else(malformed)?;
    let decoded_properties =
        crate::world_property_attempts::decode_property_attempts(property_items, detached_allowed)?;
    let frames = decoded_properties.frames;
    let member_attempts = decoded_properties.member_attempts;
    let view_attempts = decoded_properties.view_attempts;
    let state_attempts = decoded_properties.state_attempts;
    let visibility_attempts = decoded_properties.visibility_attempts;
    let mut held_attempts = decoded_properties.held_attempts;
    let mut held_attempt_fields = decoded_properties.held_attempt_fields;
    let property_attempt_order = decoded_properties.property_attempt_order;
    let pre_creation_held_len = held_attempts.len();
    let mut creation_attempts = Vec::new();
    let mut creation_receipts = Vec::new();
    let mut seen_creations: std::collections::BTreeMap<String, Option<(String, String)>> =
        std::collections::BTreeMap::new();
    let mut seen_receipts = std::collections::BTreeSet::new();
    let mut total_creation_ids = 0usize;
    if let Some(value) = map.get("creationAttempts") {
        let items = value.as_array().ok_or_else(malformed)?;
        if items.len() > tiler_core::world_report::MAX_WORLD_CREATION_ATTEMPTS {
            return Err(WorldProtocolError {
                kind: KIND_SNAPSHOT,
                message: "section-over-cap",
            });
        }
        for (ordinal, item) in items.iter().enumerate() {
            let spelling = match item.get("created") {
                None => CreationReceiptWire::Absent,
                Some(serde_json::Value::Null) => CreationReceiptWire::Null,
                Some(serde_json::Value::String(text)) if text.is_empty() => {
                    CreationReceiptWire::Empty
                }
                Some(_) => CreationReceiptWire::Id,
            };
            match decode_creation_attempt_v4(
                item,
                ordinal,
                &mut seen_creations,
                &mut seen_receipts,
                &mut total_creation_ids,
            )? {
                AttemptRowOutcome::Valid(attempt) => {
                    creation_attempts.push(attempt);
                    creation_receipts.push(spelling);
                }
                AttemptRowOutcome::Held { row, fields } => {
                    held_attempt_fields.push((AttemptLaneV4::Creation, row.ordinal, fields));
                    held_attempts.push(row);
                }
            }
        }
    }
    // Keep legacy creation-before-visibility order for diagnostic presentation
    // while `held_attempt_fields` stays in `AttemptLaneV4` order for binary search.
    if held_attempts.len() > pre_creation_held_len {
        let vis_start = held_attempts[..pre_creation_held_len]
            .partition_point(|row| row.lane != AttemptLaneV4::Visibility);
        if vis_start < pre_creation_held_len {
            held_attempts[vis_start..].rotate_left(pre_creation_held_len - vis_start);
        }
    }
    // Required correlated focus evidence: closed mechanical rows, no
    // missing tolerance. Both arms decode context-free here; the engine
    // host gate owns the native/output check.
    let focus_feedback_value = map.get("focusFeedback").ok_or_else(malformed)?;
    let mut focus_feedback = Vec::new();
    for item in focus_feedback_value.as_array().ok_or_else(malformed)? {
        focus_feedback.push(decode_focus_feedback(item)?);
    }
    if focus_feedback.len() > tiler_core::world_report::MAX_WORLD_FOCUS_FEEDBACK
        || focus_feedback
            .iter()
            .map(|row| row.arrival.len())
            .sum::<usize>()
            > tiler_core::world_report::MAX_ARRIVAL_BRACKETS_TOTAL
    {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: "section-over-cap",
        });
    }
    // Tolerant gesture ingress: missing backfills observation-only
    // (`None`); a present value carries the normalized shape.
    let gesture = match map.get("gestureIngress") {
        None => None,
        Some(serde_json::Value::Null) => None,
        Some(value) => Some(decode_gesture_ingress(value)?),
    };
    // Required opaque host storage return: closed `{"win","data"}` rows.
    let intent_records_value = map.get("intentRecords").ok_or_else(malformed)?;
    let intent_records_items = intent_records_value.as_array().ok_or_else(malformed)?;
    if intent_records_items.len() > MAX_INTENT_RECORDS {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: "section-over-cap",
        });
    }
    let mut intent_records = Vec::with_capacity(intent_records_items.len());
    for item in intent_records_items {
        let row = as_object(item)?;
        check_keys(row, &["win", "data"])?;
        let win = WindowId(req_id(row, "win")?);
        let data = match row.get("data") {
            Some(serde_json::Value::String(data)) => data.clone(),
            _ => return Err(malformed()),
        };
        if data.len() > tiler_core::intent_data::MAX_INTENT_DATA_BYTES {
            return Err(WorldProtocolError {
                kind: KIND_SNAPSHOT,
                message: "intent-data-invalid",
            });
        }
        intent_records.push(IntentRecord { win, data });
    }
    let (presentation, held_presentation_fields) =
        decode_presentation_v4(map.get("presentation").ok_or_else(malformed)?)?;
    let renderer_input = match map.get("rendererInput") {
        None => return Err(malformed()),
        Some(serde_json::Value::Null) => None,
        Some(value) => Some(decode_renderer_input(value)?),
    };
    // Renderer/command pairing: a carried renderer input requires a carried
    // command (one direction only; observation-only commands without a
    // renderer stay valid).
    if renderer_input.is_some() && command.is_none() {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: "command-pair-invalid",
        });
    }
    let report = WorldReportV4 {
        contract_version: WORLD_PROTOCOL_VERSION_V4,
        adapter_incarnation: req_id(map, "adapter")?,
        core_generation: req_bounded(map, "gen", MAX_GENERATION_LEN, is_generation_text)?,
        observation_seq: req_u64_str(map, "obs")?,
        request_seq: req_u64_str(map, "reqSeq")?,
        request_id: req_bounded(map, "req", MAX_CORRELATION_LEN, is_correlation_text)?,
        command_seq,
        command,
        screens,
        held_screens,
        windows,
        held_windows,
        closed,
        native,
        held_native,
        cursor: opt_point_or_null(map, "cursor")?,
        pointer_activity: match map.get("pointerActivity") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(text)) => {
                Some(parse_u64_decimal(text).ok_or_else(unknown_value)?)
            }
            Some(_) => return Err(unknown_value()),
        },
        warp_spent: match map.get("warpSpent") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(text)) => {
                if !is_opaque_id(text) {
                    return Err(unknown_value());
                }
                Some(text.clone())
            }
            Some(_) => return Err(unknown_value()),
        },
        cursor_hit: match map.get("cursorHit") {
            None => None,
            Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(text)) if text.is_empty() => None,
            Some(serde_json::Value::String(text)) => {
                if !is_opaque_id(text) {
                    return Err(unknown_value());
                }
                Some(WindowId(text.clone()))
            }
            Some(_) => return Err(unknown_value()),
        },
        action_foreground: match map.get("actionForeground") {
            Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(text)) => {
                if !is_opaque_id(text) {
                    return Err(unknown_value());
                }
                Some(OutputId(text.clone()))
            }
            _ => return Err(malformed()),
        },
        action_cached: match map.get("actionCached") {
            Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(text)) => {
                if !is_opaque_id(text) {
                    return Err(unknown_value());
                }
                Some(OutputId(text.clone()))
            }
            _ => return Err(malformed()),
        },
        action_outputs: match map.get("actionOutputs") {
            Some(serde_json::Value::Array(items)) => {
                if items.len() > tiler_core::world_report::MAX_WORLD_SCREENS {
                    return Err(WorldProtocolError {
                        kind: KIND_SNAPSHOT,
                        message: "section-over-cap",
                    });
                }
                let mut outputs = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        serde_json::Value::String(text) => {
                            if !is_opaque_id(text) {
                                return Err(unknown_value());
                            }
                            outputs.push(OutputId(text.clone()));
                        }
                        _ => return Err(malformed()),
                    }
                }
                outputs
            }
            _ => return Err(malformed()),
        },
        focused_global: {
            let text = req_str(map, "focused")?;
            if !text.is_empty() && !is_opaque_id(text) {
                return Err(unknown_value());
            }
            text.to_owned()
        },
        foreground_known: req_bool(map, "foregroundKnown")?,
        focus_changes: decode_focus_changes(&map["focusChanges"], detached_allowed)?,
        inventory_complete: req_bool(map, "complete")?,
        gesture_barrier: req_bool(map, "gesture")?,
        gesture,
        monotonic_ms,
        frames,
        member_attempts,
        view_attempts,
        creation_attempts,
        held_attempts,
        presentation,
        intent_records,
        state_attempts,
        visibility_attempts,
        focus_feedback,
        primary_output: match map.get("primary") {
            None => None,
            Some(serde_json::Value::Null) => return Err(malformed()),
            Some(serde_json::Value::String(text)) => {
                if !is_opaque_id(text) {
                    return Err(unknown_value());
                }
                Some(OutputId(text.clone()))
            }
            Some(_) => return Err(malformed()),
        },
        renderer_input,
    };
    // Common cross-checks (mirror the core gate): the cursor hit needs the
    // cursor position and a reported valid window (held rows are not
    // reported facts), and action outputs stay unique.
    if let Some(hit) = report.cursor_hit.as_ref() {
        if report.cursor.is_none() {
            return Err(WorldProtocolError {
                kind: KIND_SNAPSHOT,
                message: "cursor-hit-without-cursor",
            });
        }
        if !report.windows.iter().any(|fact| fact.window == *hit) {
            return Err(WorldProtocolError {
                kind: KIND_SNAPSHOT,
                message: "cursor-hit-unknown",
            });
        }
    }
    {
        let mut seen_action_outputs = std::collections::BTreeSet::new();
        for output in &report.action_outputs {
            if !seen_action_outputs.insert(output.0.clone()) {
                return Err(WorldProtocolError {
                    kind: KIND_SNAPSHOT,
                    message: "duplicate-action-output",
                });
            }
        }
    }
    if !report.foreground_known && !report.focused_global.is_empty() {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: "focused-unknown-mismatch",
        });
    }
    let wire = ReportWireOptionals {
        cursor_hit: match map.get("cursorHit") {
            None => CursorHitWire::Absent,
            Some(serde_json::Value::Null) => CursorHitWire::Null,
            Some(serde_json::Value::String(text)) if text.is_empty() => CursorHitWire::Empty,
            Some(serde_json::Value::String(_)) => CursorHitWire::Id,
            Some(_) => return Err(unknown_value()),
        },
        monotonic_ms_present: map.contains_key("monotonicMs"),
        creation_attempts_present: map.contains_key("creationAttempts"),
        gesture_ingress: match map.get("gestureIngress") {
            None => GestureIngressWire::Absent,
            Some(serde_json::Value::Null) => GestureIngressWire::Null,
            Some(_) => GestureIngressWire::Present,
        },
    };
    let roster_feedback = map
        .get("rosterFeedback")
        .map(world_roster_wire::decode_feedback)
        .transpose()?;
    let residual = if held_screen_fields.is_empty()
        && held_window_fields.is_empty()
        && held_native_fields.is_empty()
        && held_attempt_fields.is_empty()
        && held_presentation_fields.is_none()
        && roster_feedback.is_none()
    {
        None
    } else {
        Some(std::sync::Arc::new(
            crate::world_report_residual::WorldReportResidual {
                held_screen_fields,
                held_window_fields,
                held_native_fields,
                held_attempt_fields,
                held_presentation_fields,
                roster_feedback,
            },
        ))
    };
    Ok(DecodedReportV4 {
        report,
        wire,
        property_attempt_order,
        creation_receipts,
        residual,
    })
}

/// Staged v4 connection-context gate for decoder composition: decodes the
/// shape with the bound handshake capability, holding identifiable rows that
/// carry detached evidence when `detachedFullscreenView` is false. An
/// ordered focus event has no hold lane and rejects instead. This also applies
/// the arrival-arm rule the runtime owns (native arm only on host-owned hosts,
/// observed-output arm only elsewhere). The caller passes the bound
/// handshake capability; the context is never inferred from the report.
/// Both arms stay shape-valid in [`decode_report_v4`]; a wrong-host arm
/// here refuses as `snapshot-invalid`/`arrival-host-mismatch` with no new
/// error catalog or API metadata.
pub fn decode_report_v4_for_host(
    json: &str,
    host: &HostCapabilities,
) -> std::result::Result<DecodedReportV4, WorldProtocolError> {
    if json.len() > WORLD_MAX_REQUEST_BYTES {
        return Err(WorldProtocolError {
            kind: KIND_OVERSIZED,
            message: MSG_OVERSIZED,
        });
    }
    let value: serde_json::Value =
        crate::connection_protocol::parse_strict_json(json).map_err(|e| {
            if e.0 == "oversized" {
                WorldProtocolError {
                    kind: KIND_OVERSIZED,
                    message: MSG_OVERSIZED,
                }
            } else {
                malformed()
            }
        })?;
    let map = as_object(&value)?;
    let decoded = decode_report_v4_map_with_context(map, host.detached_fullscreen_view)?;
    if !host.host_owned && decoded.roster_feedback().is_some() {
        return Err(snapshot_invalid("roster-host-mismatch"));
    }
    let mismatch = decoded.report.focus_feedback.iter().any(|row| {
        row.arrival
            .iter()
            .any(|bracket| bracket.location.is_native() != host.host_owned)
    });
    if mismatch {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: "arrival-host-mismatch",
        });
    }
    Ok(decoded)
}
