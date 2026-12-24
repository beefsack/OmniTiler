//! Window and screen row decoders, including held-row retention and
//! reference (`workspace`/`detached`/`view`) spellings.

use tiler_core::bounds::is_opaque_id;
use tiler_core::connection::RawSettingValue;
use tiler_core::connection::{valid_identity_text, valid_process_identity_text};
use tiler_core::directional::{OutputId, WindowId, WorkspaceId};
use tiler_core::ids::{DetachedSurfaceId, MAX_NATIVE_WORKSPACE_ID_LEN, NativeWorkspaceId};
use tiler_core::world_report::{
    AuthorityScope, DetachedRef, HeldScreenRow, HeldWindowRow, OutputIdentity, RowDiagnostic,
    RowDiagnosticKind, RowDiagnosticLane, ScreenReport, ViewRef, VisibilityFact, VisibilitySample,
    WindowFact, WorkspaceRef, check_screen_structure,
};

use super::error::{KIND_SNAPSHOT, Result, WorldProtocolError, malformed, unknown_value};
use super::values::{
    as_object, check_keys, check_keys_with_optional, opt_rect_or_null, req_bool, req_str,
    req_u64_str,
};

/// Strict v4 window-row outcome: either a usable row or an identifiable
/// row held narrowly with its carried fields retained. Anything
/// unidentifiable (bad `win`) or structurally wrong (unknown non-retired
/// keys, bad `out` shape, duplicate lifetime, bad `rect`, bad `hints`)
/// refuses the whole report.
#[allow(clippy::large_enum_variant)] // Keep held evidence inline rather than allocate per held row.
pub(crate) enum WindowRowOutcome {
    Valid(Box<WindowFact>),
    Held {
        row: HeldWindowRow,
        fields: crate::world_report_residual::HeldFields,
    },
}

/// Nullable bounded native text (`role`, `appId`, `executable`, `class`,
/// `title`): the key is required; `null` is unknown; strings must be
/// nonempty, NUL-free, and within the metadata bound. Overbound text is
/// reported as held by the caller (identifiable value failure), never
/// refused here: this helper refuses only empty/NUL text
/// (`unknown-value`) and wrong types (`malformed`).
pub(crate) fn opt_text_or_null(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<String>> {
    match map.get(key) {
        None => Err(malformed()),
        Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(text)) => {
            if !valid_identity_text(text) {
                return Err(unknown_value());
            }
            Ok(Some(text.clone()))
        }
        Some(_) => Err(malformed()),
    }
}

/// v4-only nullable bounded text (`role`, `appId`, `class`, `title`):
/// normative bounded-text type accepts arbitrary UTF-8 including empty,
/// NUL, and C0 controls within the metadata bound (general wire rules
/// allow C0 including NUL JSON-escaped). Only wrong types refuse here
/// (`malformed`); overbound refuses (`unknown-value`, held by the caller).
/// v3 `opt_text_or_null` above stays exact (nonempty NUL-free identity
/// grammar).
pub(crate) fn opt_bounded_text_or_null(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<String>> {
    match map.get(key) {
        None => Err(malformed()),
        Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(text)) => {
            if text.len() > tiler_core::world_report::MAX_METADATA_TEXT_BYTES {
                return Err(unknown_value());
            }
            Ok(Some(text.clone()))
        }
        Some(_) => Err(malformed()),
    }
}

/// Nullable native process identity: the key is required; `null` is
/// unknown; strings must satisfy the opaque process-identity grammar.
/// Wrong types refuse (`malformed`); bad grammar refuses
/// (`unknown-value`).
pub(crate) fn opt_process_or_null(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<String>> {
    match map.get(key) {
        None => Err(malformed()),
        Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(text)) => {
            if !valid_process_identity_text(text) {
                return Err(unknown_value());
            }
            Ok(Some(text.clone()))
        }
        Some(_) => Err(malformed()),
    }
}

/// Nullable window/output reference (`owner`, `parent`): the key is
/// required; `null` is an unbound relationship; strings must be opaque
/// lifetime ids. Wrong types refuse (`malformed`); bad grammar refuses
/// (`unknown-value`).
pub(crate) fn opt_window_or_null(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<WindowId>> {
    match map.get(key) {
        None => Err(malformed()),
        Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(text)) => {
            if !is_opaque_id(text) {
                return Err(unknown_value());
            }
            Ok(Some(WindowId(text.clone())))
        }
        Some(_) => Err(malformed()),
    }
}

/// Nullable `i32` layer: the key is required; `null` is unknown; numbers
/// must fit `i32`. Wrong types refuse (`malformed`); out-of-range numbers
/// refuse (`unknown-value`).
pub(crate) fn opt_layer_or_null(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<i32>> {
    match map.get(key) {
        None => Err(malformed()),
        Some(serde_json::Value::Null) => Ok(None),
        Some(value) => value
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| {
                if value.is_number() {
                    unknown_value()
                } else {
                    malformed()
                }
            }),
    }
}

/// Nullable closed token decoder: the key is required; `null` is unknown;
/// strings parse through `parse`, unknown tokens refuse
/// (`unknown-value`), wrong types refuse (`malformed`).
pub(crate) fn opt_token_or_null<T>(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    parse: fn(&str) -> Option<T>,
) -> Result<Option<T>> {
    match map.get(key) {
        None => Err(malformed()),
        Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(text)) => parse(text).map(Some).ok_or_else(unknown_value),
        Some(_) => Err(malformed()),
    }
}

/// Strict nested `VisibilityFact` decode: both keys required and nullable;
/// wrong types refuse (`malformed`).
pub(crate) fn decode_visibility(value: &serde_json::Value) -> Result<VisibilityFact> {
    let map = as_object(value)?;
    check_keys(map, &["visible", "suppressionOwned"])?;
    Ok(VisibilityFact {
        visible: opt_bool_or_null(map, "visible")?,
        suppression_owned: opt_bool_or_null(map, "suppressionOwned")?,
    })
}

/// Strict nested `VisibilitySample` decode: `obs` is a required canonical
/// decimal counter string; every other key is required and nullable;
/// wrong types and bad counters refuse.
pub(crate) fn decode_visibility_sample(value: &serde_json::Value) -> Result<VisibilitySample> {
    let map = as_object(value)?;
    check_keys(
        map,
        &[
            "obs",
            "lifetimeMatched",
            "visibility",
            "minimized",
            "hostHidden",
        ],
    )?;
    Ok(VisibilitySample {
        obs: req_u64_str(map, "obs")?,
        lifetime_matched: opt_bool_or_null(map, "lifetimeMatched")?,
        visibility: decode_visibility(map.get("visibility").ok_or_else(malformed)?)?,
        minimized: opt_bool_or_null(map, "minimized")?,
        host_hidden: opt_bool_or_null(map, "hostHidden")?,
    })
}

/// Retain one identifiable-but-bad window row: every carried key in
/// canonical schema order, then any other carried keys lexicographically,
/// with an `InvalidFact` diagnostic only for the row's actual reported
/// output (an output-less row carries no scope authority: `None`). The nested `hints` and `visibility` objects are
/// retained in schema order with unknown sub-keys after in lexicographic
/// order so the canonical writer spells the exact carried row. `ordinal`
/// is the row's original index in the carried `windows` array.
pub(crate) fn held_window_row(
    fact: &WindowFact,
    ordinal: usize,
    map: &serde_json::Map<String, serde_json::Value>,
) -> (HeldWindowRow, crate::world_report_residual::HeldFields) {
    const SCHEMA_ORDER: &[&str] = &[
        "win",
        "out",
        "rect",
        "fullscreen",
        "maximized",
        "sticky",
        "minimized",
        "hints",
        "nativeWs",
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
    const HINTS_ORDER: &[&str] = &["minW", "minH", "maxW", "maxH"];
    const VISIBILITY_ORDER: &[&str] = &["visible", "suppressionOwned"];
    fn order_object(value: &serde_json::Value, order: &[&str]) -> RawSettingValue {
        let RawSettingValue::Object(entries) = raw_setting_value(value) else {
            return raw_setting_value(value);
        };
        let mut rest: std::collections::BTreeMap<String, RawSettingValue> =
            entries.into_iter().collect();
        let mut ordered = Vec::with_capacity(rest.len());
        for key in order {
            if let Some(item) = rest.remove(*key) {
                ordered.push((key.to_string(), item));
            }
        }
        for (key, item) in rest {
            ordered.push((key, item));
        }
        RawSettingValue::Object(ordered)
    }
    let mut fields = Vec::with_capacity(map.len());
    for key in SCHEMA_ORDER {
        if let Some(value) = map.get(*key) {
            let retained = match *key {
                "hints" => order_object(value, HINTS_ORDER),
                "visibility" => order_object(value, VISIBILITY_ORDER),
                _ => raw_setting_value(value),
            };
            fields.push((key.to_string(), retained));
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
    let has_native_workspace = matches!(
        map.get("nativeWs"),
        Some(serde_json::Value::String(id)) if !id.is_empty()
    );
    let row = HeldWindowRow {
        window: fact.window.clone(),
        ordinal,
        output: fact.output.clone(),
        has_native_workspace,
        diagnostic: fact.output.as_ref().map(|out| RowDiagnostic {
            scope: AuthorityScope::Output(out.clone()),
            row: RowDiagnosticLane::Window,
            id: Some(fact.window.0.clone()),
            kind: RowDiagnosticKind::InvalidFact,
        }),
        kind: RowDiagnosticKind::InvalidFact,
    };
    (row, fields)
}

/// Reorder a retained visibility sample object (`pre` or `post`) into
/// schema order in place, with its nested `visibility` object in
/// visibility order. Unknown sub-keys sort after in lexicographic order.
pub(crate) fn reorder_visibility_sample(value: &mut RawSettingValue) {
    const SAMPLE_ORDER: &[&str] = &[
        "obs",
        "lifetimeMatched",
        "visibility",
        "minimized",
        "hostHidden",
    ];
    const VISIBILITY_ORDER: &[&str] = &["visible", "suppressionOwned"];
    fn order_entries(
        entries: Vec<(String, RawSettingValue)>,
        order: &[&str],
    ) -> Vec<(String, RawSettingValue)> {
        let mut rest: std::collections::BTreeMap<String, RawSettingValue> =
            entries.into_iter().collect();
        let mut ordered = Vec::with_capacity(rest.len());
        for key in order {
            if let Some(item) = rest.remove(*key) {
                ordered.push((key.to_string(), item));
            }
        }
        for (key, item) in rest {
            ordered.push((key, item));
        }
        ordered
    }
    fn order_visibility(value: &mut RawSettingValue) {
        if let RawSettingValue::Object(entries) = value {
            let taken = std::mem::take(entries);
            *entries = order_entries(taken, VISIBILITY_ORDER);
        }
    }
    let RawSettingValue::Object(sample) = value else {
        return;
    };
    let taken = std::mem::take(sample);
    *sample = order_entries(taken, SAMPLE_ORDER);
    for (sub_key, sub_value) in sample.iter_mut() {
        if sub_key == "visibility" {
            order_visibility(sub_value);
        }
    }
}

/// Retired window keys: adapter membership verdicts the core now derives
/// (legacy floating/fit/fixed/observed plus legacy shell/tool/dialog
/// verdicts). Any carried retired key holds the identifiable row (fail
/// closed), never a silent drop and never an unknown-field refusal.
pub(crate) const RETIRED_WINDOW_KEYS: &[&str] = &[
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

/// Strict v4 screen-row outcome: either a usable row or an identifiable
/// row held narrowly with its carried fields retained. Anything
/// unidentifiable (bad `out`) or structurally wrong (unknown non-retired
/// keys, bad `full`/`work`/`complete`) refuses the whole report.
pub(crate) enum ScreenRowOutcome {
    Valid(ScreenReport),
    Held {
        row: HeldScreenRow,
        fields: crate::world_report_residual::HeldFields,
    },
}

/// Convert one carried JSON value into its JSON-agnostic retained fact.
/// JSON numbers always decode to finite `f64` (no arbitrary precision on
/// this boundary), so the conversion is total.
pub(crate) fn raw_setting_value(value: &serde_json::Value) -> RawSettingValue {
    match value {
        serde_json::Value::Null => RawSettingValue::Null,
        serde_json::Value::Bool(set) => RawSettingValue::Bool(*set),
        serde_json::Value::Number(number) => {
            RawSettingValue::Number(number.as_f64().unwrap_or(f64::NAN))
        }
        serde_json::Value::String(text) => RawSettingValue::String(text.clone()),
        serde_json::Value::Array(items) => {
            RawSettingValue::Array(items.iter().map(raw_setting_value).collect())
        }
        serde_json::Value::Object(entries) => RawSettingValue::Object(
            entries
                .iter()
                .map(|(key, item)| (key.clone(), raw_setting_value(item)))
                .collect(),
        ),
    }
}

/// Retain one identifiable-but-bad screen row: every carried key in
/// canonical schema order (`out`, `full`, `work`, `complete`, `scale`,
/// `identity`, then any other carried keys lexicographically), with an
/// `InvalidFact` diagnostic over the output scope naming the output. The
/// nested `identity` object is retained in schema order (`manufacturer`,
/// `model`, `serial`, `connector`, then unknown sub-keys lexicographically)
/// so the canonical writer spells the exact carried row. `ordinal` is the
/// row's original index in the carried `screens` array.
pub(crate) fn held_screen_row(
    output: &OutputId,
    ordinal: usize,
    map: &serde_json::Map<String, serde_json::Value>,
) -> (HeldScreenRow, crate::world_report_residual::HeldFields) {
    const SCHEMA_ORDER: &[&str] = &["out", "full", "work", "complete", "scale", "identity"];
    const IDENTITY_ORDER: &[&str] = &["manufacturer", "model", "serial", "connector"];
    fn order_identity(entries: Vec<(String, RawSettingValue)>) -> Vec<(String, RawSettingValue)> {
        let mut rest: std::collections::BTreeMap<String, RawSettingValue> =
            entries.into_iter().collect();
        let mut ordered = Vec::with_capacity(rest.len());
        for key in IDENTITY_ORDER {
            if let Some(value) = rest.remove(*key) {
                ordered.push((key.to_string(), value));
            }
        }
        for (key, value) in rest {
            ordered.push((key, value));
        }
        ordered
    }
    let mut fields = Vec::with_capacity(map.len());
    for key in SCHEMA_ORDER {
        if let Some(value) = map.get(*key) {
            let mut retained = raw_setting_value(value);
            if *key == "identity"
                && let RawSettingValue::Object(entries) = retained
            {
                retained = RawSettingValue::Object(order_identity(entries));
            }
            fields.push((key.to_string(), retained));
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
    let row = HeldScreenRow {
        output: output.clone(),
        ordinal,
        diagnostic: RowDiagnostic {
            scope: AuthorityScope::Output(output.clone()),
            row: RowDiagnosticLane::Screen,
            id: Some(output.0.clone()),
            kind: RowDiagnosticKind::InvalidFact,
        },
    };
    (row, fields)
}

/// Strict v4 screen-row decode: `{out, full, work, complete, scale,
/// identity}` with `identity = {manufacturer, model, serial, connector}`.
/// - Unknown top-level keys refuse (`unknown-field`), except the retired
///   `gap`/`outer`/`primary` keys which hold the identifiable row.
/// - A missing or non-opaque `out` refuses the whole report (missing is
///   `malformed`, a bad id is `unknown-value`).
/// - `full`/`work`/`complete` failures refuse like the other fact shapes.
///   Topology violations (half-carried rect pair, `complete` without both
///   rects) refuse before any narrow hold below, with the core reason.
/// - `scale` is required: absent refuses (`malformed`); present but not a
///   finite positive number holds the row.
/// - `identity` is a required object whose four keys are all required and
///   nullable: `null` is unknown, strings are bounded to 256 UTF-8 bytes
///   with empty text preserved as `Some("")` (never normalized to
///   unknown). A missing key, a wrong-typed value, an overbound string, a
///   non-object identity, or an unknown sub-key holds the row.
pub(crate) fn decode_screen(value: &serde_json::Value, ordinal: usize) -> Result<ScreenRowOutcome> {
    let map = as_object(value)?;
    check_keys_with_optional(
        map,
        &["out", "full", "work", "complete", "scale", "identity"],
        &["gap", "outer", "primary"],
    )?;
    let output = match map.get("out") {
        Some(serde_json::Value::String(text)) if is_opaque_id(text) => OutputId(text.clone()),
        Some(serde_json::Value::String(_)) => return Err(unknown_value()),
        _ => return Err(malformed()),
    };
    // Null rectangles stay representable for explicitly unreadable or
    // partial observations; `complete` claims require both (core gate).
    let full_rect = opt_rect_or_null(map, "full")?;
    let work_area = opt_rect_or_null(map, "work")?;
    let complete = req_bool(map, "complete")?;
    // Structural rect-pair/complete claims refuse before any narrow hold:
    // a bad scale, an overbound identity, or a retired key must not hide a
    // topology violation the core refuses directly (shared policy with the
    // core structural check; the dummy scale/identity never fire it, and
    // the fresh id set never reports a duplicate: this gate sees only the
    // rect-pair/complete shape, while id/duplicate refusal stays where it
    // is). Malformed numeric rects already refused above, unchanged.
    {
        let candidate = ScreenReport {
            output: output.clone(),
            full_rect,
            work_area,
            complete,
            scale: 1.0,
            identity: OutputIdentity::unknown(),
        };
        let mut seen = std::collections::BTreeSet::new();
        if let Some(reason) = check_screen_structure(&candidate, &mut seen) {
            return Err(WorldProtocolError {
                kind: KIND_SNAPSHOT,
                message: reason,
            });
        }
    }
    // Retired per-output physical tweaks are never valid rows: the core
    // derives physical gaps from the logical settings times scale.
    let retired = ["gap", "outer", "primary"]
        .iter()
        .any(|key| map.contains_key(*key));
    if retired {
        let (row, fields) = held_screen_row(&output, ordinal, map);
        return Ok(ScreenRowOutcome::Held { row, fields });
    }
    let scale = match map.get("scale") {
        None => return Err(malformed()),
        Some(serde_json::Value::Number(number)) => {
            let scale = number.as_f64().ok_or_else(malformed)?;
            if !scale.is_finite() || scale <= 0.0 {
                let (row, fields) = held_screen_row(&output, ordinal, map);
                return Ok(ScreenRowOutcome::Held { row, fields });
            }
            scale
        }
        Some(_) => {
            let (row, fields) = held_screen_row(&output, ordinal, map);
            return Ok(ScreenRowOutcome::Held { row, fields });
        }
    };
    let identity = match map.get("identity") {
        None => return Err(malformed()),
        Some(serde_json::Value::Object(identity_map)) => {
            match decode_identity_strict(identity_map) {
                Some(identity) => identity,
                None => {
                    let (row, fields) = held_screen_row(&output, ordinal, map);
                    return Ok(ScreenRowOutcome::Held { row, fields });
                }
            }
        }
        Some(_) => {
            let (row, fields) = held_screen_row(&output, ordinal, map);
            return Ok(ScreenRowOutcome::Held { row, fields });
        }
    };
    Ok(ScreenRowOutcome::Valid(ScreenReport {
        output,
        full_rect,
        work_area,
        complete,
        scale,
        identity,
    }))
}

/// Strict identity decode: the four keys are all required and nullable.
/// Returns `None` when the row must hold (missing key, wrong type,
/// overbound text, unknown sub-key). Empty text is preserved as
/// `Some("")`, never normalized to unknown.
pub(crate) fn decode_identity_strict(
    map: &serde_json::Map<String, serde_json::Value>,
) -> Option<OutputIdentity> {
    use tiler_core::world_report::MAX_IDENTITY_TEXT_BYTES;
    if map.len() != 4 {
        return None;
    }
    let text = |key: &str| -> Option<Option<String>> {
        match map.get(key) {
            None => None,
            Some(serde_json::Value::Null) => Some(None),
            Some(serde_json::Value::String(text)) => {
                if text.len() > MAX_IDENTITY_TEXT_BYTES {
                    return None;
                }
                Some(Some(text.clone()))
            }
            Some(_) => None,
        }
    };
    Some(OutputIdentity {
        manufacturer: text("manufacturer")?,
        model: text("model")?,
        serial: text("serial")?,
        connector: text("connector")?,
    })
}

pub(crate) fn decode_closed_ids(value: &serde_json::Value) -> Result<Vec<WindowId>> {
    let items = value.as_array().ok_or_else(malformed)?;
    let mut closed = Vec::with_capacity(items.len());
    for item in items {
        let id = item.as_str().ok_or_else(malformed)?;
        if !is_opaque_id(id) {
            return Err(unknown_value());
        }
        closed.push(WindowId(id.to_owned()));
    }
    Ok(closed)
}

pub(crate) fn opt_workspace_ref_or_null(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    native_only: bool,
) -> Result<Option<WorkspaceRef>> {
    match map.get(key).ok_or_else(malformed)? {
        serde_json::Value::Null => Ok(None),
        value => {
            let reference = as_object(value)?;
            let kind = req_str(reference, "kind")?;
            let output = req_str(reference, "out")?;
            let workspace = req_str(reference, "ws")?;
            if !is_opaque_id(output) || !is_opaque_id(workspace) {
                return Err(malformed());
            }
            match kind {
                "logical" if !native_only => {
                    check_keys(reference, &["kind", "out", "ws"])?;
                    Ok(Some(WorkspaceRef::Logical {
                        output: OutputId(output.to_owned()),
                        workspace: WorkspaceId(workspace.to_owned()),
                    }))
                }
                "native" => {
                    check_keys(reference, &["kind", "out", "ws"])?;
                    if workspace.len() > MAX_NATIVE_WORKSPACE_ID_LEN {
                        return Err(unknown_value());
                    }
                    let workspace =
                        NativeWorkspaceId::parse(workspace).ok_or_else(unknown_value)?;
                    Ok(Some(WorkspaceRef::Native {
                        output: OutputId(output.to_owned()),
                        workspace,
                    }))
                }
                "logical" => Err(unknown_value()),
                _ => Err(unknown_value()),
            }
        }
    }
}

/// Decode one exact `DetachedRef` object:
/// `{"kind":"detached","out":OutputId,"surface":NativeId}` with no extra
/// keys. `surface` is a bounded opaque detached-surface id, never parsed or
/// compared as a native workspace id.
pub(crate) fn decode_detached_ref(value: &serde_json::Value) -> Result<DetachedRef> {
    let map = as_object(value)?;
    check_keys(map, &["kind", "out", "surface"])?;
    if req_str(map, "kind")? != "detached" {
        return Err(unknown_value());
    }
    let output = req_str(map, "out")?;
    if !is_opaque_id(output) {
        return Err(unknown_value());
    }
    let surface = req_str(map, "surface")?;
    let surface = DetachedSurfaceId::parse(surface).ok_or_else(unknown_value)?;
    Ok(DetachedRef {
        output: OutputId(output.to_owned()),
        surface,
    })
}

/// Decode one `ViewRef`: the existing native shape or a `DetachedRef`. No
/// logical arm.
pub(crate) fn decode_view_ref(value: &serde_json::Value) -> Result<ViewRef> {
    let map = as_object(value)?;
    let kind = req_str(map, "kind")?;
    match kind {
        "native" => {
            check_keys(map, &["kind", "out", "ws"])?;
            let output = req_str(map, "out")?;
            let workspace = req_str(map, "ws")?;
            if !is_opaque_id(output) {
                return Err(unknown_value());
            }
            let workspace = NativeWorkspaceId::parse(workspace).ok_or_else(unknown_value)?;
            Ok(ViewRef::Native {
                output: OutputId(output.to_owned()),
                workspace,
            })
        }
        "detached" => Ok(ViewRef::Detached(decode_detached_ref(value)?)),
        _ => Err(unknown_value()),
    }
}

/// Decode one nullable `ViewRef` (missing key refuses; explicit `null` is
/// none).
pub(crate) fn opt_view_ref_or_null(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<ViewRef>> {
    match map.get(key).ok_or_else(malformed)? {
        serde_json::Value::Null => Ok(None),
        value => Ok(Some(decode_view_ref(value)?)),
    }
}

pub(crate) fn opt_u32_or_null(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<u32>> {
    match map.get(key) {
        None => Err(malformed()),
        Some(serde_json::Value::Null) => Ok(None),
        Some(value) => value
            .as_i64()
            .and_then(|v| u32::try_from(v).ok())
            .map(Some)
            .ok_or_else(malformed),
    }
}

pub(crate) fn opt_bool_or_null(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<bool>> {
    match map.get(key) {
        None => Err(malformed()),
        Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(malformed()),
    }
}
