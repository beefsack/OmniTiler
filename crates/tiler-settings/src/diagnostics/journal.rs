//! Fail-closed projection for the compositor journal lane.
//!
//! Only closed structural fields survive. Prose, unknown fields, and
//! title-like fields never reach the archive; values are scrubbed while
//! readable then re-encoded with the shared log grammar.

use super::{AppRedactor, Scrubber, decode_log_value, encode_log_value};

/// Detect only explicit title/caption tags in the raw journal lane. Actual
/// title values cannot be inferred; tagged input is refused rather than
/// guessed at.
const TITLE_TAG_MARKERS: [&str; 8] = [
    "title=",
    "caption=",
    "window_title",
    "wm_name",
    "wm_title",
    "axtitle",
    "window_name=",
    "_net_wm_name=",
];

/// Journal fields that are proven structural/trace values. Prose and any
/// unknown field are dropped; title-like fields reject the whole record.
const JOURNAL_SAFE_FIELD_KEYS: &[&str] = &[
    "app",
    "attempt",
    "attemptMs",
    "authorized",
    "available",
    "branch",
    "bundle",
    "bytes",
    "cap",
    "cause",
    "class",
    "cleared",
    "col",
    "committed",
    "complete",
    "component",
    "conflicts",
    "consumed",
    "count",
    "decision",
    "direction",
    "dirty",
    "disabled",
    "dur_us",
    "echo",
    "ev",
    "event",
    "executable",
    "floating",
    "fullscreen",
    "gen",
    "h",
    "host",
    "idx",
    "kind",
    "lane",
    "line",
    "maximized",
    "minimized",
    "mode",
    "obs",
    "op",
    "outcome",
    "output",
    "phase",
    "pre",
    "primary",
    "proof",
    "proven",
    "reason",
    "ref",
    "refresh_hz",
    "req",
    "result",
    "rev",
    "role",
    "scale",
    "seq",
    "set",
    "stage",
    "state",
    "sticky",
    "t",
    "target",
    "tiled",
    "version",
    "w",
    "win",
    "workspace",
    "ws",
    "x",
    "y",
];

pub(super) fn contains_title_tag(message: &str) -> bool {
    let lowered = message.to_ascii_lowercase();
    TITLE_TAG_MARKERS
        .iter()
        .any(|marker| lowered.contains(marker))
}

fn is_title_like_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "title"
            | "caption"
            | "name"
            | "label"
            | "text"
            | "message"
            | "wm_name"
            | "wm_title"
            | "window_title"
            | "window_name"
            | "axtitle"
            | "_net_wm_name"
    )
}

/// Keep only closed, structural journal fields. Prose is discarded; unknown
/// fields are discarded; title-like fields reject the record before any of it
/// is emitted. Values are scrubbed while readable, then re-encoded with the
/// shared log grammar and the whole line is scrubbed once more.
pub(super) fn sanitize_fields(
    message: &str,
    scrubber: &Scrubber,
    redactor: Option<&AppRedactor>,
) -> Option<String> {
    let mut fields = Vec::new();
    for token in message.split_ascii_whitespace() {
        let Some((key, value)) = token.split_once('=') else {
            // Only known OmniTiler event prefixes may appear as prose. Any
            // other unstructured token rejects the record so a free-form
            // title cannot be split into a retained first word.
            if token.starts_with("omnitiler:")
                || token.starts_with("omnitiler.")
                || token.contains("omnitiler-kwin")
                || matches!(token, "[omnitiler]" | "[omnitiler-kwin]")
            {
                continue;
            }
            return None;
        };
        if is_title_like_key(key) {
            return None;
        }
        if !JOURNAL_SAFE_FIELD_KEYS.contains(&key)
            || value.is_empty()
            || value.len() > 512
            || !value.is_ascii()
        {
            continue;
        }
        let decoded = decode_log_value(value)?;
        if decoded
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        {
            return None;
        }
        let value = match redactor {
            Some(redactor) if matches!(key, "app" | "bundle" | "executable" | "class") => {
                redactor.alias_for(&decoded).unwrap_or(decoded.as_str())
            }
            _ => decoded.as_str(),
        };
        let scrubbed = scrubber.scrub(value);
        fields.push(format!("{key}={}", encode_log_value(&scrubbed)));
    }
    if fields.is_empty() {
        None
    } else {
        Some(fields.join(" "))
    }
}
