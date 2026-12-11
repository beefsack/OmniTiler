//! Scalar JSON value decoders and canonical push writers shared by the
//! world-protocol row, report, and reply codecs.

use tiler_core::bounds::{is_opaque_id, valid_carried_rect};
use tiler_core::directional::{Direction, OutputId, ResizeSelector, WorkspaceId};
use tiler_core::geometry::Rect;
use tiler_core::ids::{MAX_CORRELATION_LEN, MAX_GENERATION_LEN};
use tiler_core::world_report::AuthorityScope;

use super::error::{Result, malformed, unknown_field, unknown_value};

pub(crate) fn as_object(
    value: &serde_json::Value,
) -> Result<&serde_json::Map<String, serde_json::Value>> {
    value.as_object().ok_or_else(malformed)
}

pub(crate) fn check_keys(
    map: &serde_json::Map<String, serde_json::Value>,
    known: &[&str],
) -> Result<()> {
    check_keys_with_optional(map, known, &[])
}

/// Exact-shape check with optional keys: every present key must be in the
/// required or optional vocabulary, and every required key must be present.
/// Unknown keys refuse as `unknown-field`; missing required keys are
/// `malformed`. Absent optional keys are fine (callers backfill defaults).
pub(crate) fn check_keys_with_optional(
    map: &serde_json::Map<String, serde_json::Value>,
    required: &[&str],
    optional: &[&str],
) -> Result<()> {
    if map
        .keys()
        .any(|k| !required.contains(&k.as_str()) && !optional.contains(&k.as_str()))
    {
        return Err(unknown_field());
    }
    if !required.iter().all(|k| map.contains_key(*k)) {
        return Err(malformed());
    }
    Ok(())
}

pub(crate) fn req_str<'a>(
    map: &'a serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<&'a str> {
    map.get(key)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(malformed)
}

pub(crate) fn req_bool(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<bool> {
    map.get(key)
        .and_then(serde_json::Value::as_bool)
        .ok_or_else(malformed)
}

/// Decode a closed v4 scope union. The output arm and workspace arm have
/// intentionally disjoint key sets; no string/composite compatibility form
/// is accepted.
pub fn decode_authority_scope(value: &serde_json::Value) -> Result<AuthorityScope> {
    let map = as_object(value)?;
    let kind = req_str(map, "kind")?;
    match kind {
        "output" => {
            check_keys(map, &["kind", "out"])?;
            let output = req_str(map, "out")?;
            if !is_opaque_id(output) {
                return Err(malformed());
            }
            Ok(AuthorityScope::Output(OutputId(output.to_owned())))
        }
        "workspace" => {
            check_keys(map, &["kind", "out", "ws"])?;
            let output = req_str(map, "out")?;
            let workspace = req_str(map, "ws")?;
            if !is_opaque_id(output) || !is_opaque_id(workspace) {
                return Err(malformed());
            }
            Ok(AuthorityScope::Workspace {
                output: OutputId(output.to_owned()),
                workspace: WorkspaceId(workspace.to_owned()),
            })
        }
        _ => Err(unknown_value()),
    }
}

/// Bounded canonical decimal `u64` string: `0` or `[1-9][0-9]{0,19}` with a
/// value at or below `u64::MAX`. JSON numbers refuse (no `f64` precision
/// loss); leading zeros, signs, whitespace, and empty strings refuse.
pub(crate) fn parse_u64_decimal(text: &str) -> Option<u64> {
    if text.is_empty() || text.len() > 20 {
        return None;
    }
    if text == "0" {
        return Some(0);
    }
    if !text
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_digit() && b != b'0')
    {
        return None;
    }
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse::<u64>().ok()
}

pub(crate) fn req_u64_str(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<u64> {
    let text = req_str(map, key)?;
    // A JSON number here would already have failed `req_str`: counters are
    // strings only, so no float decoding ever applies.
    parse_u64_decimal(text).ok_or_else(unknown_value)
}

pub(crate) fn opt_u64_or_null(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<u64>> {
    match map.get(key) {
        None => Err(malformed()),
        Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(text)) => {
            parse_u64_decimal(text).map(Some).ok_or_else(unknown_value)
        }
        Some(_) => Err(unknown_value()),
    }
}

pub(crate) fn opt_rect_or_null(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<Rect>> {
    match map.get(key) {
        None => Err(malformed()),
        Some(serde_json::Value::Null) => Ok(None),
        Some(value) => req_rect_value(value).map(Some),
    }
}

pub(crate) fn req_rect_value(value: &serde_json::Value) -> Result<Rect> {
    let items = value.as_array().ok_or_else(malformed)?;
    if items.len() != 4 {
        return Err(malformed());
    }
    let mut nums = [0i32; 4];
    for (i, item) in items.iter().enumerate() {
        nums[i] = item
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(malformed)?;
    }
    if !valid_carried_rect(nums[0], nums[1], nums[2], nums[3]) {
        return Err(unknown_value());
    }
    Ok(Rect {
        x: nums[0],
        y: nums[1],
        w: nums[2],
        h: nums[3],
    })
}

pub(crate) fn req_id(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<String> {
    req_id_ref(map, key).map(str::to_owned)
}

pub(crate) fn req_id_ref<'a>(
    map: &'a serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<&'a str> {
    let text = req_str(map, key)?;
    if !is_opaque_id(text) {
        return Err(unknown_value());
    }
    Ok(text)
}

pub(crate) fn req_bounded(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    max: usize,
    alphabet: fn(&str) -> bool,
) -> Result<String> {
    let text = req_str(map, key)?;
    if text.len() > max || !alphabet(text) {
        return Err(unknown_value());
    }
    Ok(text.to_owned())
}

pub(crate) fn is_correlation_text(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_CORRELATION_LEN
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

/// Adapter incarnation alphabet for discovery: opaque bounded token.
/// Shared with the service so both gates stay identical.
#[must_use]
pub fn is_valid_adapter_id(value: &str) -> bool {
    is_opaque_id(value)
}

/// Request id alphabet for discovery: correlation bounded token. Shared
/// with the service so both gates stay identical.
#[must_use]
pub fn is_valid_request_id(value: &str) -> bool {
    is_correlation_text(value)
}

pub(crate) fn is_generation_text(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAX_GENERATION_LEN
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub(crate) fn parse_frame_setter(text: &str) -> Result<tiler_core::world_report::FrameSetter> {
    match text {
        "accepted" => Ok(tiler_core::world_report::FrameSetter::Accepted),
        "refused" => Ok(tiler_core::world_report::FrameSetter::Refused),
        "threw" => Ok(tiler_core::world_report::FrameSetter::Threw),
        _ => Err(unknown_value()),
    }
}

pub(crate) fn parse_direction(text: &str) -> Result<Direction> {
    Direction::parse_wire(text).ok_or_else(unknown_value)
}

pub(crate) fn parse_resize_selector(text: &str) -> Result<ResizeSelector> {
    ResizeSelector::parse_wire(text).ok_or_else(unknown_value)
}

pub(crate) fn decode_hints(
    value: &serde_json::Value,
) -> Result<tiler_core::size_hints::WindowSizeHints> {
    let map = as_object(value)?;
    check_keys(map, &["minW", "minH", "maxW", "maxH"])?;
    let mut hint = tiler_core::size_hints::WindowSizeHints::none();
    for (key, slot) in [
        ("minW", &mut hint.min_w),
        ("minH", &mut hint.min_h),
        ("maxW", &mut hint.max_w),
        ("maxH", &mut hint.max_h),
    ] {
        *slot = match map.get(key) {
            None => return Err(malformed()),
            Some(serde_json::Value::Null) => None,
            Some(v) => Some(
                v.as_i64()
                    .and_then(|n| i32::try_from(n).ok())
                    .ok_or_else(malformed)?,
            ),
        };
    }
    Ok(hint)
}

pub(crate) fn opt_id_or_null(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<String>> {
    match map.get(key) {
        None => Err(malformed()),
        Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(text)) => {
            if !is_opaque_id(text) {
                return Err(unknown_value());
            }
            Ok(Some(text.to_owned()))
        }
        Some(_) => Err(unknown_value()),
    }
}

/// Typed send source: `{"explicit": id}` names a genuinely semantic
/// explicit output; `{"implicit": "home-then-action"}` selects the
/// core-owned fallback chain. Any
/// other shape is malformed; non-opaque ids and unknown tokens are
/// unknown values. Legacy string/null `out` payloads refuse here (no
/// compatibility route).
pub(crate) fn decode_send_source(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<tiler_core::world_report::SendSource> {
    use tiler_core::world_report::SendSource;
    let inner = as_object(map.get(key).ok_or_else(malformed)?)?;
    if let Some(value) = inner.get("explicit") {
        check_keys(inner, &["explicit"])?;
        match value {
            serde_json::Value::String(text) => {
                if !is_opaque_id(text) {
                    return Err(unknown_value());
                }
                Ok(SendSource::Explicit(OutputId(text.clone())))
            }
            _ => Err(unknown_value()),
        }
    } else if let Some(value) = inner.get("implicit") {
        check_keys(inner, &["implicit"])?;
        match value {
            serde_json::Value::String(token) => match token.as_str() {
                "home-then-action" => Ok(SendSource::HomeThenAction),
                _ => Err(unknown_value()),
            },
            _ => Err(unknown_value()),
        }
    } else {
        Err(unknown_value())
    }
}

/// Nullable cursor point: `null` when the adapter could not read it, else
/// an exact `[x, y]` pair of carried-geometry integers in adapter units
/// (the same space as screen FULL rectangles and fact frames).
pub(crate) fn opt_point_or_null(
    map: &serde_json::Map<String, serde_json::Value>,
    key: &str,
) -> Result<Option<(i32, i32)>> {
    match map.get(key) {
        None => Err(malformed()),
        Some(serde_json::Value::Null) => Ok(None),
        Some(value) => {
            let items = value.as_array().ok_or_else(malformed)?;
            if items.len() != 2 {
                return Err(malformed());
            }
            let mut nums = [0i32; 2];
            for (i, item) in items.iter().enumerate() {
                nums[i] = item
                    .as_i64()
                    .and_then(|v| i32::try_from(v).ok())
                    .ok_or_else(malformed)?;
            }
            if !tiler_core::bounds::valid_carried_point(nums[0], nums[1]) {
                return Err(unknown_value());
            }
            Ok(Some((nums[0], nums[1])))
        }
    }
}

pub(crate) fn push_rect(out: &mut String, rect: &Rect) {
    out.push('[');
    out.push_str(&rect.x.to_string());
    out.push(',');
    out.push_str(&rect.y.to_string());
    out.push(',');
    out.push_str(&rect.w.to_string());
    out.push(',');
    out.push_str(&rect.h.to_string());
    out.push(']');
}

pub(crate) fn push_opt_rect(out: &mut String, rect: &Option<Rect>) {
    match rect {
        None => out.push_str("null"),
        Some(rect) => push_rect(out, rect),
    }
}

pub(crate) fn push_opt_bool(out: &mut String, value: &Option<bool>) {
    match value {
        None => out.push_str("null"),
        Some(true) => out.push_str("true"),
        Some(false) => out.push_str("false"),
    }
}

/// Canonical JSON string writer for replies and errors: `"` and `\` escape,
/// C0 controls become `lcase \u00XX`, every other char passes through.
/// Byte-identical to the core canonical writer over the ASCII-validated
/// wire alphabet.
pub(crate) fn push_json_string(out: &mut String, value: &str) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\0'..='\u{1f}' => {
                const HEX: &[u8; 16] = b"0123456789abcdef";
                let byte = c as u8;
                out.push_str("\\u00");
                out.push(char::from(HEX[usize::from(byte >> 4)]));
                out.push(char::from(HEX[usize::from(byte & 0x0F)]));
            }
            _ => out.push(c),
        }
    }
    out.push('"');
}
