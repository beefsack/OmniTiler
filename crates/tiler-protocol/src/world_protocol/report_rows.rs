//! V4 report row decoders: held attempt/native/presentation rows,
//! window facts, native observations, creation attempts, and the
//! presentation row structure gate.

use tiler_core::bounds::is_opaque_id;
use tiler_core::connection::RawSettingValue;
use tiler_core::connection::valid_identity_text;
use tiler_core::directional::{OutputId, WindowId};
use tiler_core::world_report::{
    ActivationPolicy, AttemptLaneV4, AuthorityScope, FullscreenOwner, HeldAttemptRow,
    HeldNativeRow, HeldPresentationRow, NativeObservation, NativeWorkspaceFact, PresentationRowV4,
    RowDiagnostic, RowDiagnosticKind, RowDiagnosticLane, VisibilityFact, WindowFact, WindowType,
    check_window_structure,
};

use super::error::{
    KIND_SNAPSHOT, Result, WorldProtocolError, malformed, unknown_field, unknown_value,
};
use super::presentation::{
    decode_creation_attempt, decode_frame_witness, decode_presentation_ingress_v4, req_empty_or_id,
};
use super::rows::{
    RETIRED_WINDOW_KEYS, WindowRowOutcome, decode_detached_ref, decode_visibility, held_window_row,
    opt_bool_or_null, opt_bounded_text_or_null, opt_layer_or_null, opt_process_or_null,
    opt_text_or_null, opt_token_or_null, opt_window_or_null, raw_setting_value,
};
use super::values::{
    as_object, check_keys, decode_hints, opt_rect_or_null, req_bool, req_id, req_rect_value,
};

/// Staged v4 attempt-row outcome: either a usable row or an identifiable
/// row held narrowly with its carried fields retained in protocol residual.
pub(crate) enum AttemptRowOutcome<T> {
    Valid(T),
    Held {
        row: HeldAttemptRow,
        fields: crate::world_report_residual::HeldFields,
    },
}

/// Staged v4 native-row outcome: either a usable row or an identifiable
/// row held narrowly with its carried fields retained in protocol residual.
pub(crate) enum NativeRowOutcome {
    Valid(NativeObservation),
    Held {
        row: HeldNativeRow,
        fields: crate::world_report_residual::HeldFields,
    },
}

/// Retain one identifiable-but-bad v4 attempt row: every carried key in
/// the lane's canonical schema order, then any other carried keys
/// lexicographically, as JSON-agnostic retained facts.
pub(crate) fn held_attempt_row(
    lane: AttemptLaneV4,
    ordinal: usize,
    map: &serde_json::Map<String, serde_json::Value>,
    schema: &[&str],
    identity: Vec<String>,
    diagnostic: Option<RowDiagnostic>,
) -> (HeldAttemptRow, crate::world_report_residual::HeldFields) {
    let mut fields = Vec::with_capacity(map.len());
    for key in schema {
        if let Some(value) = map.get(*key) {
            fields.push((key.to_string(), raw_setting_value(value)));
        }
    }
    let mut extra: Vec<&String> = map
        .keys()
        .filter(|key| !schema.contains(&key.as_str()))
        .collect();
    extra.sort();
    for key in extra {
        fields.push((key.clone(), raw_setting_value(&map[key])));
    }
    let has_native_ref = lane == AttemptLaneV4::Member
        && ["pre", "post"].iter().any(|key| {
            matches!(
                map.get(*key),
                Some(serde_json::Value::Object(entries))
                    if matches!(entries.get("kind"), Some(serde_json::Value::String(kind)) if kind == "native")
            )
        });
    (
        HeldAttemptRow {
            lane,
            ordinal,
            identity,
            has_native_ref,
            diagnostic,
            kind: RowDiagnosticKind::InvalidFact,
        },
        fields,
    )
}

/// Attempt-hold scope: the row's actual reported target output, when the
/// carried `out` is a valid opaque id. Rows without an output (frame
/// attempts name none) carry no scope authority (`None`).
pub(crate) fn attempt_hold_scope(
    map: &serde_json::Map<String, serde_json::Value>,
) -> Option<RowDiagnostic> {
    match map.get("out") {
        Some(serde_json::Value::String(text)) if is_opaque_id(text) => Some(RowDiagnostic {
            scope: AuthorityScope::Output(OutputId(text.clone())),
            row: RowDiagnosticLane::Attempt,
            id: Some(text.clone()),
            kind: RowDiagnosticKind::InvalidFact,
        }),
        _ => None,
    }
}

/// Reorder one retained raw object value into canonical wire order: the
/// ordered keys first, then any other carried keys lexicographically.
/// Non-object values pass through untouched.
pub(crate) fn order_raw_fields(
    entries: Vec<(String, RawSettingValue)>,
    order: &[&str],
) -> Vec<(String, RawSettingValue)> {
    let mut rest: std::collections::BTreeMap<String, RawSettingValue> =
        entries.into_iter().collect();
    let mut ordered = Vec::with_capacity(rest.len());
    for key in order {
        if let Some(value) = rest.remove(*key) {
            ordered.push((key.to_string(), value));
        }
    }
    for (key, value) in rest {
        ordered.push((key, value));
    }
    ordered
}

/// Reorder every object item of a retained raw array value into canonical
/// wire order (see [`order_raw_fields`]). Non-array values and non-object
/// items pass through untouched.
pub(crate) fn reorder_retained_items(value: &mut RawSettingValue, order: &[&str]) {
    let RawSettingValue::Array(items) = value else {
        return;
    };
    for item in items.iter_mut() {
        if let RawSettingValue::Object(entries) = item {
            let taken = std::mem::take(entries);
            *entries = order_raw_fields(taken, order);
        }
    }
}

/// Retain one identifiable-but-bad v4 native row: every carried key in
/// canonical schema key order (`out`, `order`, `current`, `occupancy`),
/// then any other carried keys lexicographically, with an `InvalidFact`
/// diagnostic over the output scope naming the output. The nested
/// `occupancy` items are retained in wire order (`native`, `count`, then
/// unknown sub-keys lexicographically) so the canonical writer spells the
/// exact carried row.
pub(crate) fn held_native_row(
    output: &OutputId,
    ordinal: usize,
    map: &serde_json::Map<String, serde_json::Value>,
) -> (HeldNativeRow, crate::world_report_residual::HeldFields) {
    const SCHEMA_ORDER: &[&str] = &[
        "out",
        "order",
        "current",
        "occupancy",
        "currentKnown",
        "detachedCurrent",
    ];
    let mut fields = Vec::with_capacity(map.len());
    for key in SCHEMA_ORDER {
        if let Some(value) = map.get(*key) {
            fields.push((key.to_string(), raw_setting_value(value)));
        }
    }
    let mut extra: Vec<&String> = map
        .keys()
        .filter(|key| !SCHEMA_ORDER.contains(&key.as_str()))
        .collect();
    extra.sort();
    for key in extra {
        fields.push((key.clone(), raw_setting_value(&map[key])));
    }
    for (key, value) in fields.iter_mut() {
        if key == "occupancy" {
            reorder_retained_items(value, &["native", "count"]);
        }
    }
    let order_len = match map.get("order") {
        Some(serde_json::Value::Array(items)) => items.len(),
        _ => 0,
    };
    (
        HeldNativeRow {
            output: output.clone(),
            ordinal,
            order_len,
            diagnostic: RowDiagnostic {
                scope: AuthorityScope::Output(output.clone()),
                row: RowDiagnosticLane::Native,
                id: Some(output.0.clone()),
                kind: RowDiagnosticKind::InvalidFact,
            },
        },
        fields,
    )
}

/// Retain one held v4 presentation ingress: every carried key in canonical
/// contract table order, then any other carried keys lexicographically.
/// The nested `pagerFrames` items are retained in wire order (`win`,
/// `live`, then unknown sub-keys lexicographically) and the `witness`
/// object in wire order (`win`, `obs`, `frame`, `foreground`, then unknown
/// sub-keys lexicographically) so the canonical writer spells the exact
/// carried row.
/// The diagnostic is `Some` only when the carried `foregroundOut` names a
/// truthful output scope, otherwise `None` (no scope is fabricated).
pub(crate) fn held_presentation_row(
    map: &serde_json::Map<String, serde_json::Value>,
) -> (HeldPresentationRow, Vec<(String, RawSettingValue)>) {
    const SCHEMA_ORDER: &[&str] = &[
        "foreground",
        "minimized",
        "maximized",
        "fullscreen",
        "hostHidden",
        "hiddenWorkspace",
        "frame",
        "chordHeld",
        "moveWindow",
        "pagerOrder",
        "pagerFrames",
        "witness",
        "foregroundOut",
    ];
    let mut fields = Vec::with_capacity(map.len());
    for key in SCHEMA_ORDER {
        if let Some(value) = map.get(*key) {
            fields.push((key.to_string(), raw_setting_value(value)));
        }
    }
    let mut extra: Vec<&String> = map
        .keys()
        .filter(|key| !SCHEMA_ORDER.contains(&key.as_str()))
        .collect();
    extra.sort();
    for key in extra {
        fields.push((key.clone(), raw_setting_value(&map[key])));
    }
    for (key, value) in fields.iter_mut() {
        if key == "pagerFrames" {
            reorder_retained_items(value, &["win", "live"]);
        } else if key == "witness"
            && let RawSettingValue::Object(entries) = value
        {
            let taken = std::mem::take(entries);
            *entries = order_raw_fields(taken, &["win", "obs", "frame", "foreground"]);
        }
    }
    let diagnostic = match map.get("foregroundOut") {
        Some(serde_json::Value::String(text)) if is_opaque_id(text) => Some(RowDiagnostic {
            scope: AuthorityScope::Output(OutputId(text.clone())),
            row: RowDiagnosticLane::Presentation,
            id: Some(text.clone()),
            kind: RowDiagnosticKind::InvalidFact,
        }),
        _ => None,
    };
    (
        HeldPresentationRow {
            kind: RowDiagnosticKind::InvalidFact,
            diagnostic,
        },
        fields,
    )
}

/// Staged v4 window-row decode: same carried keys as v3, but identifiable
/// value failures hold the row narrowly instead of refusing the envelope.
/// - Missing `win` refuses (`malformed`); a bad `win` id refuses
///   (`unknown-value`); duplicates refuse via the shared seen set.
/// - Missing `executable` refuses (`malformed`): process identity stays
///   required. Every other missing required-nullable value key holds.
/// - Missing/wrong-typed `out` refuses (`malformed`); a bad `out` id and
///   bad `owner`/`parent` grammar refuse (`unknown-value`) even with a hold
///   cause (existing rule).
/// - Unknown non-retired keys refuse (`unknown-field`); retired membership
///   keys hold; every other value failure (wrong types, unknown tokens,
///   out-of-range layers, empty/NUL text, bad rects, bad nested
///   `hints`/`visibility`/`lastWrite`) holds the identifiable row.
/// - Structural id/duplicate/rect violations refuse before any narrow hold
///   (shared policy with the core structural check).
pub(crate) fn decode_fact_v4(
    value: &serde_json::Value,
    ordinal: usize,
    seen_windows: &mut std::collections::BTreeSet<String>,
    detached_allowed: bool,
) -> Result<WindowRowOutcome> {
    const REQUIRED: &[&str] = &[
        "win",
        "out",
        "rect",
        "fullscreen",
        "maximized",
        "sticky",
        "minimized",
        "hints",
        "hostHidden",
        "privileged",
        "managed",
        "acceptsInput",
        "activationInhibited",
        "toolWindow",
        "owned",
        "transient",
        "modal",
        "resizable",
        "above",
        "below",
        "owner",
        "parent",
        "role",
        "appId",
        "executable",
        "processId",
        "class",
        "title",
        "type",
        "activationPolicy",
        "layer",
        "shellSurface",
        "fullscreenOwner",
        "fullscreenExitable",
        "suppressionAvailable",
        "visibility",
        "detachedSurface",
        "homeSeed",
    ];
    let map = as_object(value)?;
    // v4 tolerant envelope: unknown non-retired keys refuse, but missing
    // required-nullable keys hold (except identity/process keys which stay
    // strict: missing `win`/`out`/`executable` is `malformed`).
    const OPTIONAL_V4: &[&str] = &[
        "nativeWs",
        "floating",
        "fitExcluded",
        "fixedAuto",
        "fixedSuppress",
        "observedWs",
        "shell",
        "tool",
        "ownedDialog",
        "dialog",
        "noActivate",
        "cannotControl",
    ];
    if map
        .keys()
        .any(|k| !REQUIRED.contains(&k.as_str()) && !OPTIONAL_V4.contains(&k.as_str()))
    {
        return Err(unknown_field());
    }
    for key in ["win", "out", "executable"] {
        if !map.contains_key(key) {
            return Err(malformed());
        }
    }
    let window = match map.get("win") {
        Some(serde_json::Value::String(text)) if is_opaque_id(text) => WindowId(text.clone()),
        Some(serde_json::Value::String(_)) => return Err(unknown_value()),
        _ => return Err(malformed()),
    };
    // Lenient rect: a missing or bad frame holds the identifiable row
    // (never a guessed frame, never a refusal).
    let (rect, mut held) = match map.get("rect") {
        None => (None, true),
        Some(serde_json::Value::Null) => (None, false),
        Some(value) => match req_rect_value(value) {
            Ok(rect) => (Some(rect), false),
            Err(_) => (None, true),
        },
    };
    let output = match map.get("out") {
        None => return Err(malformed()),
        Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(text)) => {
            if !is_opaque_id(text) {
                return Err(unknown_value());
            }
            Some(OutputId(text.clone()))
        }
        Some(_) => return Err(malformed()),
    };
    // Lenient hints: a missing or bad hint set holds the identifiable row.
    let (hints, hints_held) = match map.get("hints") {
        None => (None, true),
        Some(serde_json::Value::Null) => (None, false),
        Some(value) => match decode_hints(value) {
            Ok(hints) => (Some(hints), false),
            Err(_) => (None, true),
        },
    };
    held |= hints_held;
    // Lenient native workspace: a bad shape holds the identifiable row.
    let (native_workspace, native_ws_held) = match map.get("nativeWs") {
        None => (NativeWorkspaceFact::Omitted, false),
        Some(serde_json::Value::Null) => (NativeWorkspaceFact::Null, false),
        Some(serde_json::Value::String(text)) if text.is_empty() => {
            (NativeWorkspaceFact::Value(String::new()), false)
        }
        Some(serde_json::Value::String(text)) => {
            if !is_opaque_id(text) {
                (NativeWorkspaceFact::Omitted, true)
            } else {
                (NativeWorkspaceFact::Value(text.clone()), false)
            }
        }
        Some(_) => (NativeWorkspaceFact::Omitted, true),
    };
    held |= native_ws_held;
    // Lenient detached membership: a missing key holds (required-nullable),
    // a bad shape holds, capability-false holds, and the row only accepts an
    // exact detached arm joined to its own output, `fullscreen: true`, and
    // the explicit-null native arm.
    let (detached_surface, mut detached_held) = match map.get("detachedSurface") {
        None => (None, true),
        Some(serde_json::Value::Null) => (None, false),
        Some(value) => match decode_detached_ref(value) {
            Ok(reference) => (Some(reference), false),
            Err(_) => (None, true),
        },
    };
    if let Some(reference) = detached_surface.as_ref() {
        let output_joined = output.as_ref() == Some(&reference.output);
        let fullscreen_true = matches!(map.get("fullscreen"), Some(serde_json::Value::Bool(true)));
        let native_null = matches!(map.get("nativeWs"), Some(serde_json::Value::Null));
        detached_held |= !detached_allowed || !output_joined || !fullscreen_true || !native_null;
    }
    held |= detached_held;
    // Lenient home seed: a missing key holds (required-nullable), null
    // is no seed, one unsigned index is the seed, and every other shape
    // (signed, fractional, over-u32, wrong type) holds the row.
    let (home_seed, seed_held) = match map.get("homeSeed") {
        None => (None, true),
        Some(serde_json::Value::Null) => (None, false),
        Some(value) => match value.as_u64().and_then(|n| u32::try_from(n).ok()) {
            Some(seed) if value.is_u64() => (Some(seed), false),
            _ => (None, true),
        },
    };
    held |= seed_held;
    // Retired membership verdicts hold the identifiable row (fail closed).
    held |= RETIRED_WINDOW_KEYS.iter().any(|key| map.contains_key(*key));
    // Wrong-typed value fields hold the identifiable row (same pre-scan
    // vocabulary as v3).
    fn is_wrong_bool(map: &serde_json::Map<String, serde_json::Value>, key: &str) -> bool {
        matches!(map.get(key), Some(v) if !v.is_null() && !v.is_boolean())
    }
    for key in [
        "fullscreen",
        "maximized",
        "sticky",
        "minimized",
        "hostHidden",
        "privileged",
        "managed",
        "acceptsInput",
        "activationInhibited",
        "toolWindow",
        "owned",
        "transient",
        "modal",
        "resizable",
        "above",
        "below",
        "shellSurface",
        "fullscreenExitable",
        "suppressionAvailable",
    ] {
        if is_wrong_bool(map, key) {
            held = true;
        }
    }
    for key in [
        "owner",
        "parent",
        "role",
        "appId",
        "executable",
        "processId",
        "class",
        "title",
        "type",
        "activationPolicy",
        "fullscreenOwner",
    ] {
        match map.get(key) {
            None | Some(serde_json::Value::Null) => {}
            Some(serde_json::Value::String(_)) => {}
            Some(_) => {
                held = true;
            }
        }
    }
    if matches!(map.get("layer"), Some(v) if !v.is_null() && !v.is_number()) {
        held = true;
    }
    if matches!(map.get("visibility"), Some(v) if !v.is_object()) {
        held = true;
    }
    for key in ["role", "appId", "executable", "class", "title"] {
        if let Some(serde_json::Value::String(text)) = map.get(key)
            && text.len() > tiler_core::world_report::MAX_METADATA_TEXT_BYTES
        {
            held = true;
        }
    }
    if let Some(serde_json::Value::String(text)) = map.get("processId")
        && !tiler_core::connection::valid_process_identity_text(text)
    {
        held = true;
    }
    // v4 deltas: unknown closed tokens, out-of-range layers, and
    // empty/NUL text hold the identifiable row instead of refusing it.
    if let Some(serde_json::Value::String(text)) = map.get("type")
        && WindowType::parse(text).is_none()
    {
        held = true;
    }
    if let Some(serde_json::Value::String(text)) = map.get("activationPolicy")
        && ActivationPolicy::parse(text).is_none()
    {
        held = true;
    }
    if let Some(serde_json::Value::String(text)) = map.get("fullscreenOwner")
        && FullscreenOwner::parse(text).is_none()
    {
        held = true;
    }
    if let Some(value) = map.get("layer")
        && !value.is_null()
        && value.as_i64().and_then(|n| i32::try_from(n).ok()).is_none()
    {
        held = true;
    }
    // v4 normative text split: `role`/`appId`/`class`/`title` are bounded
    // text and accept arbitrary UTF-8 including empty/NUL/controls within
    // the bound (no hold here); `executable` keeps the nonempty NUL-free
    // identity grammar and `processId` keeps the opaque-Id grammar (held
    // below when bad).
    if let Some(serde_json::Value::String(text)) = map.get("executable")
        && !valid_identity_text(text)
        && text.len() <= tiler_core::world_report::MAX_METADATA_TEXT_BYTES
    {
        held = true;
    }
    // Bad nested `visibility` shapes hold the row.
    if let Some(value) = map.get("visibility")
        && value.is_object()
        && decode_visibility(value).is_err()
    {
        held = true;
    }
    // v4 delta: missing required-nullable value keys hold the identifiable
    // row, except process identity (`executable`) which stays required.
    for key in REQUIRED {
        if *key == "win" || *key == "out" || *key == "executable" {
            continue;
        }
        if !map.contains_key(*key) {
            held = true;
        }
    }
    // Minimal identifiable candidate for the structural gate: win, out,
    // rect, and the duplicate check.
    let candidate = WindowFact {
        window: window.clone(),
        output: output.clone(),
        rect,
        fullscreen: None,
        maximized: None,
        sticky: None,
        minimized: None,
        hints,
        native_workspace,
        host_hidden: None,
        privileged: None,
        managed: None,
        accepts_input: None,
        activation_inhibited: None,
        tool_window: None,
        owned: None,
        transient: None,
        modal: None,
        resizable: None,
        above: None,
        below: None,
        owner: None,
        parent: None,
        role: None,
        app_id: None,
        executable: None,
        process_id: None,
        class: None,
        title: None,
        window_type: None,
        activation_policy: None,
        layer: None,
        shell_surface: None,
        fullscreen_owner: None,
        fullscreen_exitable: None,
        suppression_available: None,
        visibility: VisibilityFact {
            visible: None,
            suppression_owned: None,
        },
        detached_surface: None,
        home_seed: None,
    };
    if held {
        // Bad `owner`/`parent` grammar refuses even with a hold cause
        // (existing rule, kept): a hold must not mask it.
        for key in ["owner", "parent"] {
            if let Some(serde_json::Value::String(text)) = map.get(key)
                && !is_opaque_id(text)
            {
                return Err(unknown_value());
            }
        }
        if let Some(reason) = check_window_structure(&candidate, seen_windows) {
            return Err(WorldProtocolError {
                kind: KIND_SNAPSHOT,
                message: reason,
            });
        }
        let (row, fields) = held_window_row(&candidate, ordinal, map);
        return Ok(WindowRowOutcome::Held { row, fields });
    }
    let fact = WindowFact {
        window: candidate.window.clone(),
        output: candidate.output.clone(),
        rect: candidate.rect,
        fullscreen: opt_bool_or_null(map, "fullscreen")?,
        maximized: opt_bool_or_null(map, "maximized")?,
        sticky: opt_bool_or_null(map, "sticky")?,
        minimized: opt_bool_or_null(map, "minimized")?,
        hints: candidate.hints,
        native_workspace: candidate.native_workspace.clone(),
        host_hidden: opt_bool_or_null(map, "hostHidden")?,
        privileged: opt_bool_or_null(map, "privileged")?,
        managed: opt_bool_or_null(map, "managed")?,
        accepts_input: opt_bool_or_null(map, "acceptsInput")?,
        activation_inhibited: opt_bool_or_null(map, "activationInhibited")?,
        tool_window: opt_bool_or_null(map, "toolWindow")?,
        owned: opt_bool_or_null(map, "owned")?,
        transient: opt_bool_or_null(map, "transient")?,
        modal: opt_bool_or_null(map, "modal")?,
        resizable: opt_bool_or_null(map, "resizable")?,
        above: opt_bool_or_null(map, "above")?,
        below: opt_bool_or_null(map, "below")?,
        owner: opt_window_or_null(map, "owner")?,
        parent: opt_window_or_null(map, "parent")?,
        role: opt_bounded_text_or_null(map, "role")?,
        app_id: opt_bounded_text_or_null(map, "appId")?,
        executable: opt_text_or_null(map, "executable")?,
        process_id: opt_process_or_null(map, "processId")?,
        class: opt_bounded_text_or_null(map, "class")?,
        title: opt_bounded_text_or_null(map, "title")?,
        window_type: opt_token_or_null(map, "type", WindowType::parse)?,
        activation_policy: opt_token_or_null(map, "activationPolicy", ActivationPolicy::parse)?,
        layer: opt_layer_or_null(map, "layer")?,
        shell_surface: opt_bool_or_null(map, "shellSurface")?,
        fullscreen_owner: opt_token_or_null(map, "fullscreenOwner", FullscreenOwner::parse)?,
        fullscreen_exitable: opt_bool_or_null(map, "fullscreenExitable")?,
        suppression_available: opt_bool_or_null(map, "suppressionAvailable")?,
        visibility: decode_visibility(map.get("visibility").ok_or_else(malformed)?)?,
        detached_surface,
        home_seed,
    };
    if let Some(reason) = check_window_structure(&fact, seen_windows) {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: reason,
        });
    }
    Ok(WindowRowOutcome::Valid(Box::new(fact)))
}

/// Staged v4 native-row decode: same carried keys as v3, but a missing,
/// empty, or bad-grammar `current` and any carried extra key hold the
/// identifiable row instead of refusing the envelope. A missing or
/// bad-grammar `out` refuses (unidentifiable); row-local order and
/// occupancy coverage refuse before any narrow hold (structural binding
/// evidence, never masked by the hold).
pub(crate) fn decode_native_v4(
    value: &serde_json::Value,
    ordinal: usize,
    seen_native_outputs: &mut std::collections::BTreeSet<String>,
    detached_allowed: bool,
) -> Result<NativeRowOutcome> {
    const REQUIRED: &[&str] = &[
        "out",
        "order",
        "current",
        "occupancy",
        "currentKnown",
        "detachedCurrent",
    ];
    let map = as_object(value)?;
    for key in REQUIRED {
        if !map.contains_key(*key)
            && !matches!(*key, "current" | "currentKnown" | "detachedCurrent")
        {
            // `current`, `currentKnown`, and `detachedCurrent` may be absent
            // (held); every other missing key is malformed.
            return Err(malformed());
        }
    }
    let output = match map.get("out") {
        Some(serde_json::Value::String(text)) if is_opaque_id(text) => OutputId(text.clone()),
        Some(serde_json::Value::String(_)) => return Err(unknown_value()),
        _ => return Err(malformed()),
    };
    let order_value = map.get("order").ok_or_else(malformed)?;
    let order_items = order_value.as_array().ok_or_else(malformed)?;
    let mut order = Vec::with_capacity(order_items.len());
    for item in order_items {
        let id = item.as_str().ok_or_else(malformed)?;
        if !is_opaque_id(id) {
            return Err(unknown_value());
        }
        order.push(id.to_owned());
    }
    // Lenient current: missing, empty, or bad-grammar holds the row.
    let (current_native, current_held) = match map.get("current") {
        None => (None, true),
        Some(serde_json::Value::Null) => (None, false),
        Some(serde_json::Value::String(text)) => {
            if text.is_empty() || !is_opaque_id(text) {
                (None, true)
            } else {
                (Some(text.clone()), false)
            }
        }
        Some(_) => (None, true),
    };
    let (current_known, current_known_held) = match map.get("currentKnown") {
        Some(serde_json::Value::Bool(value)) => (*value, false),
        None | Some(_) => (false, true),
    };
    let (detached_current, detached_held) = match map.get("detachedCurrent") {
        None => (None, true),
        Some(serde_json::Value::Null) => (None, false),
        Some(value) => match decode_detached_ref(value) {
            Ok(reference) => (Some(reference), false),
            Err(_) => (None, true),
        },
    };
    // Observation tri-state: a gap never carries a physical arm, both arms
    // never coexist, a detached arm is joined to its own output, and a
    // capability-false host holds the row rather than binding it.
    let mut tri_held = current_known_held || detached_held;
    if current_native.is_some() && !current_known {
        tri_held = true;
    }
    if let Some(reference) = detached_current.as_ref() {
        tri_held |= !detached_allowed
            || !current_known
            || current_native.is_some()
            || reference.output != output;
    }
    let extra_held = map.keys().any(|key| !REQUIRED.contains(&key.as_str()));
    let held = current_held || extra_held || tri_held;
    // Strict occupancy shape (structural binding evidence): wrong shapes
    // refuse even on the hold path.
    let occupancy_value = map.get("occupancy").ok_or_else(malformed)?;
    let occupancy_items = occupancy_value.as_array().ok_or_else(malformed)?;
    let mut occupancy = Vec::with_capacity(occupancy_items.len());
    for item in occupancy_items {
        let row = as_object(item)?;
        check_keys(row, &["native", "count"])?;
        let native_id = match row.get("native") {
            Some(serde_json::Value::String(text)) => {
                if !is_opaque_id(text) {
                    return Err(unknown_value());
                }
                text.clone()
            }
            _ => return Err(malformed()),
        };
        let count = match row.get("count") {
            None => return Err(malformed()),
            Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::Number(number)) => {
                let count = number.as_u64().ok_or_else(unknown_value)?;
                let count = u32::try_from(count).map_err(|_| unknown_value())?;
                if count > tiler_core::world_report::MAX_NATIVE_OCCUPANTS_PER_DESKTOP {
                    return Err(unknown_value());
                }
                Some(count)
            }
            Some(_) => return Err(unknown_value()),
        };
        occupancy.push(tiler_core::world_report::NativeOccupancy {
            native: native_id,
            count,
        });
    }
    if !seen_native_outputs.insert(output.0.clone()) {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: "duplicate-native",
        });
    }
    // Row-local structural coverage refuses before any narrow hold
    // (mirrors the core gate): per-output order bound, order uniqueness,
    // exact occupancy coverage.
    if order.len() > tiler_core::world_report::MAX_NATIVE_PER_OUTPUT {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: "native-invalid",
        });
    }
    {
        let mut seen_ids = std::collections::BTreeSet::new();
        for id in &order {
            if !seen_ids.insert(id.clone()) {
                return Err(WorldProtocolError {
                    kind: KIND_SNAPSHOT,
                    message: "duplicate-native",
                });
            }
        }
    }
    if occupancy.len() != order.len() {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: "native-occupancy-incomplete",
        });
    }
    {
        let mut seen_occupancy = std::collections::BTreeSet::new();
        for row in &occupancy {
            if !seen_occupancy.insert(row.native.clone()) {
                return Err(WorldProtocolError {
                    kind: KIND_SNAPSHOT,
                    message: "duplicate-native-occupancy",
                });
            }
        }
        for id in &order {
            if !seen_occupancy.contains(id) {
                return Err(WorldProtocolError {
                    kind: KIND_SNAPSHOT,
                    message: "native-occupancy-incomplete",
                });
            }
        }
    }
    if held {
        let (row, fields) = held_native_row(&output, ordinal, map);
        return Ok(NativeRowOutcome::Held { row, fields });
    }
    Ok(NativeRowOutcome::Valid(NativeObservation {
        output,
        native_order: order,
        current_native,
        occupancy,
        current_known,
        detached_current,
    }))
}

/// Staged v4 frame-attempt decode: same carried keys as v3, but a missing
/// `op`, a missing `pre`, a `pre` without an operation, and any carried
/// extra key hold the identifiable row instead of refusing the envelope.
/// Lenient attempt identity: carried `op`/`win` strings when present and
/// opaque, otherwise `None` (the strict error then refuses the envelope).
pub(crate) fn attempt_identity(
    map: &serde_json::Map<String, serde_json::Value>,
    want_op: bool,
    want_win: bool,
) -> (Option<String>, Option<String>) {
    let op = if want_op {
        match map.get("op") {
            Some(serde_json::Value::String(text)) if is_opaque_id(text) => Some(text.clone()),
            _ => None,
        }
    } else {
        None
    };
    let win = if want_win {
        match map.get("win") {
            Some(serde_json::Value::String(text)) if is_opaque_id(text) => Some(text.clone()),
            _ => None,
        }
    } else {
        None
    };
    (op, win)
}

/// Staged v4 member-attempt decode: strict shapes from v3, but any carried
/// Staged v4 creation-attempt decode: structural preflight over the readable
/// fields first (mirrors the core creation gate: bad ids, per-row caps and
/// dupes, op uniqueness, receipt reuse, aggregate budget), then the strict
/// v3 shape. A wrong-typed `created` receipt, any carried extra key, or any
/// other identifiable value failure holds the identifiable (`op`) row
/// instead of refusing the envelope; the preflight above still refuses
/// before such a hold can mask it.
pub(crate) fn decode_creation_attempt_v4(
    value: &serde_json::Value,
    ordinal: usize,
    seen_creations: &mut std::collections::BTreeMap<String, Option<(String, String)>>,
    seen_receipts: &mut std::collections::BTreeSet<String>,
    total_creation_ids: &mut usize,
) -> Result<AttemptRowOutcome<tiler_core::world_report::NativeCreationAttempt>> {
    const SCHEMA: &[&str] = &[
        "op",
        "ws",
        "out",
        "setter",
        "before",
        "after",
        "created",
        "attemptMs",
    ];
    let map = as_object(value)?;
    let extra = map.keys().any(|key| !SCHEMA.contains(&key.as_str()));
    // Structural preflight over the readable fields (mirrors the core
    // creation gate): bad ids, per-row caps and dupes, op uniqueness,
    // receipt reuse, and the aggregate budget refuse before any narrow hold
    // can mask them. Unreadable shapes keep the legacy type vocabulary.
    let read_ids = |key: &str| -> Result<Vec<String>> {
        match map.get(key) {
            None => Ok(Vec::new()),
            Some(serde_json::Value::Array(items)) => {
                let mut ids = Vec::with_capacity(items.len());
                for item in items {
                    let id = item.as_str().ok_or_else(malformed)?;
                    if !is_opaque_id(id) {
                        return Err(WorldProtocolError {
                            kind: KIND_SNAPSHOT,
                            message: "creation-id-invalid",
                        });
                    }
                    ids.push(id.to_owned());
                }
                Ok(ids)
            }
            Some(_) => Err(malformed()),
        }
    };
    let before = read_ids("before")?;
    let after = read_ids("after")?;
    // Receipt spelling: absent/null/empty normalize to none; a bad-grammar
    // string refuses; any other JSON type is a hold cause (tolerated below,
    // never a fabricated receipt).
    let created: Option<String> = match map.get("created") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(text)) if text.is_empty() => None,
        Some(serde_json::Value::String(text)) => {
            if !is_opaque_id(text) {
                return Err(WorldProtocolError {
                    kind: KIND_SNAPSHOT,
                    message: "creation-id-invalid",
                });
            }
            Some(text.clone())
        }
        Some(_) => None,
    };
    if before.len() > tiler_core::world_report::MAX_NATIVE_PER_OUTPUT
        || after.len() > tiler_core::world_report::MAX_NATIVE_PER_OUTPUT
    {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: "creation-order-over-cap",
        });
    }
    {
        let mut seen_before = std::collections::BTreeSet::new();
        for id in &before {
            if !seen_before.insert(id.clone()) {
                return Err(WorldProtocolError {
                    kind: KIND_SNAPSHOT,
                    message: "duplicate-creation-attempt",
                });
            }
        }
        let mut seen_after = std::collections::BTreeSet::new();
        for id in &after {
            if !seen_after.insert(id.clone()) {
                return Err(WorldProtocolError {
                    kind: KIND_SNAPSHOT,
                    message: "duplicate-creation-attempt",
                });
            }
        }
    }
    let op = match map.get("op") {
        Some(serde_json::Value::String(text)) if is_opaque_id(text) => Some(text.clone()),
        _ => None,
    };
    let triple: Option<(String, String)> = match (map.get("ws"), map.get("out")) {
        (Some(serde_json::Value::String(ws)), Some(serde_json::Value::String(out)))
            if is_opaque_id(ws) && is_opaque_id(out) =>
        {
            Some((ws.clone(), out.clone()))
        }
        _ => None,
    };
    // Op uniqueness joins every identifiable row, even one missing ws/out:
    // only fully-carried triples that differ keep the mismatch refusal.
    if let Some(op) = op.as_deref() {
        match seen_creations.insert(op.to_owned(), triple.clone()) {
            None => {}
            Some(prev) => match (prev, triple) {
                (Some(first), Some(second)) if first != second => {
                    return Err(WorldProtocolError {
                        kind: KIND_SNAPSHOT,
                        message: "creation-triple-mismatch",
                    });
                }
                _ => {
                    return Err(WorldProtocolError {
                        kind: KIND_SNAPSHOT,
                        message: "duplicate-creation-attempt",
                    });
                }
            },
        }
    }
    *total_creation_ids = total_creation_ids
        .saturating_add(before.len())
        .saturating_add(after.len());
    if let Some(receipt) = created.as_deref() {
        *total_creation_ids = total_creation_ids.saturating_add(1);
        if !seen_receipts.insert(receipt.to_owned()) {
            return Err(WorldProtocolError {
                kind: KIND_SNAPSHOT,
                message: "creation-receipt-reused",
            });
        }
    }
    if *total_creation_ids > tiler_core::world_report::MAX_WORLD_NATIVE.saturating_mul(2) {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: "creation-over-cap",
        });
    }
    match decode_creation_attempt(value) {
        Ok(attempt) => {
            if extra {
                let diagnostic = attempt_hold_scope(map);
                let (row, fields) = held_attempt_row(
                    AttemptLaneV4::Creation,
                    ordinal,
                    map,
                    SCHEMA,
                    vec![attempt.operation_id],
                    diagnostic,
                );
                return Ok(AttemptRowOutcome::Held { row, fields });
            }
            Ok(AttemptRowOutcome::Valid(attempt))
        }
        Err(reason) => match op {
            Some(op) => {
                let (row, fields) = held_attempt_row(
                    AttemptLaneV4::Creation,
                    ordinal,
                    map,
                    SCHEMA,
                    vec![op],
                    attempt_hold_scope(map),
                );
                Ok(AttemptRowOutcome::Held { row, fields })
            }
            None => Err(reason),
        },
    }
}

/// Staged v4 presentation-ingress decode: structural preflight over the
/// known fields first (missing keys, bad identities, bad geometry, bad
/// witness-object internals), then the narrow hold for a removed key, a
/// pager frame echo (`float`/`tile`), or a non-object `witness`. Only those
/// three hold causes still hold; every other value failure stays strict.
pub(crate) fn decode_presentation_v4(
    value: &serde_json::Value,
) -> Result<(
    PresentationRowV4,
    Option<crate::world_report_residual::HeldFields>,
)> {
    use tiler_core::world_report::MAX_PRESENTATION_ORDER;
    let map = as_object(value)?;
    const SCHEMA: &[&str] = &[
        "foreground",
        "minimized",
        "maximized",
        "fullscreen",
        "hostHidden",
        "hiddenWorkspace",
        "frame",
        "chordHeld",
        "moveWindow",
        "pagerOrder",
        "pagerFrames",
        "witness",
        "foregroundOut",
    ];
    // Section caps refuse before any narrow hold.
    if let Some(serde_json::Value::Array(items)) = map.get("pagerOrder")
        && items.len() > MAX_PRESENTATION_ORDER
    {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: "presentation-order-over-cap",
        });
    }
    if let Some(serde_json::Value::Array(items)) = map.get("pagerFrames")
        && items.len() > MAX_PRESENTATION_ORDER
    {
        return Err(WorldProtocolError {
            kind: KIND_SNAPSHOT,
            message: "presentation-frames-over-cap",
        });
    }
    check_presentation_structure_v4(map, SCHEMA)?;
    let extra_key = map.keys().any(|key| !SCHEMA.contains(&key.as_str()));
    let pager_extra = match map.get("pagerFrames") {
        Some(serde_json::Value::Array(items)) => items.iter().any(|item| match item {
            serde_json::Value::Object(row) => row.keys().any(|key| key != "win" && key != "live"),
            _ => false,
        }),
        _ => false,
    };
    let witness_held = match map.get("witness") {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Object(row)) => {
            decode_frame_witness(&serde_json::Value::Object(row.clone())).is_err()
        }
        Some(_) => true,
    };
    if extra_key || pager_extra || witness_held {
        let (held, fields) = held_presentation_row(map);
        return Ok((PresentationRowV4::Held(held), Some(fields)));
    }
    decode_presentation_ingress_v4(value).map(|ingress| (PresentationRowV4::Valid(ingress), None))
}

/// Structural preflight for one staged v4 presentation-ingress object:
/// every schema key must be present, and every known field must carry its
/// strict shape (identities, key presence, geometry, witness-object
/// internals). Only the three narrow-hold causes are tolerated here: extra
/// top-level keys, extra pager-frame keys, and a non-object `witness` (a
/// constant string carries no inspectable fields). Dangling but well-formed
/// ids stay accepted (shape only; causal join belongs to a later unit).
pub(crate) fn check_presentation_structure_v4(
    map: &serde_json::Map<String, serde_json::Value>,
    schema: &[&str],
) -> Result<()> {
    for key in schema {
        if !map.contains_key(*key) {
            return Err(malformed());
        }
    }
    req_empty_or_id(map, "foreground")?;
    opt_bool_or_null(map, "minimized")?;
    opt_bool_or_null(map, "maximized")?;
    opt_bool_or_null(map, "fullscreen")?;
    opt_bool_or_null(map, "hostHidden")?;
    opt_bool_or_null(map, "hiddenWorkspace")?;
    opt_rect_or_null(map, "frame")?;
    req_bool(map, "chordHeld")?;
    req_empty_or_id(map, "moveWindow")?;
    let order_items = map
        .get("pagerOrder")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(malformed)?;
    for item in order_items {
        let id = item.as_str().ok_or_else(malformed)?;
        if !is_opaque_id(id) {
            return Err(unknown_value());
        }
    }
    let frame_items = map
        .get("pagerFrames")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(malformed)?;
    for item in frame_items {
        let row = as_object(item)?;
        req_id(row, "win")?;
        opt_rect_or_null(row, "live")?;
    }
    match map.get("witness") {
        None | Some(serde_json::Value::Null) => {}
        Some(serde_json::Value::Object(row)) => {
            decode_frame_witness(&serde_json::Value::Object(row.clone()))?;
        }
        Some(_) => {}
    }
    match map.get("foregroundOut") {
        None => return Err(malformed()),
        Some(serde_json::Value::Null) => {}
        Some(serde_json::Value::String(text)) => {
            if !is_opaque_id(text) {
                return Err(unknown_value());
            }
        }
        Some(_) => return Err(malformed()),
    }
    Ok(())
}

/// Closed execution-time core-focus marker (`win:{"currentFocus":true}`):
/// exactly one key `currentFocus` with boolean `true`. Every other shape
/// (missing, null, string, empty object, extra keys, false/null/wrong-type
/// values) is not the marker and follows the normal by-id path (which
/// refuses null/non-string subjects exactly as before).
pub(crate) fn is_current_focus_marker(value: Option<&serde_json::Value>) -> bool {
    let Some(serde_json::Value::Object(map)) = value else {
        return false;
    };
    if map.len() != 1 {
        return false;
    }
    matches!(map.get("currentFocus"), Some(serde_json::Value::Bool(true)))
}
