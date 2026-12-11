//! Protocol error vocabulary, size budgets, and version constants.

use super::values::push_json_string;

pub const WORLD_PROTOCOL_VERSION: u32 = tiler_core::world_report::WORLD_CONTRACT_VERSION;
/// D4 transport budget mirror: 4 MiB request cap.
pub const WORLD_MAX_REQUEST_BYTES: usize = 4 * 1024 * 1024;
/// D4 transport budget mirror: 4 MiB reply cap.
pub const WORLD_MAX_REPLY_BYTES: usize = 4 * 1024 * 1024;

/// Bounded decode/validation failure. `kind`/`message` are fixed
/// vocabularies that never echo payload bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldProtocolError {
    pub kind: &'static str,
    pub message: &'static str,
}

pub(crate) const KIND_OVERSIZED: &str = "oversized";
pub(crate) const KIND_MALFORMED: &str = "malformed";
pub(crate) const KIND_UNKNOWN_FIELD: &str = "unknown-field";
pub(crate) const KIND_UNKNOWN_VALUE: &str = "unknown-value";
pub(crate) const KIND_VERSION: &str = "unsupported-version";
pub(crate) const KIND_SNAPSHOT: &str = "snapshot-invalid";

pub(crate) const MSG_OVERSIZED: &str = "request exceeds size bound";
pub(crate) const MSG_MALFORMED: &str = "request is malformed";
pub(crate) const MSG_UNKNOWN_FIELD: &str = "request contains an unknown field";
pub(crate) const MSG_UNKNOWN_VALUE: &str = "request contains an unknown value";
pub(crate) const MSG_VERSION: &str = "unsupported contract version";

pub(crate) fn malformed() -> WorldProtocolError {
    WorldProtocolError {
        kind: KIND_MALFORMED,
        message: MSG_MALFORMED,
    }
}

pub(crate) fn unknown_field() -> WorldProtocolError {
    WorldProtocolError {
        kind: KIND_UNKNOWN_FIELD,
        message: MSG_UNKNOWN_FIELD,
    }
}

pub(crate) fn unknown_value() -> WorldProtocolError {
    WorldProtocolError {
        kind: KIND_UNKNOWN_VALUE,
        message: MSG_UNKNOWN_VALUE,
    }
}

/// Fixed bounded error body for the world route. Never echoes payload: only
/// the fixed kind/message plus the serving generation so the adapter can
/// detect rotation.
#[must_use]
pub fn encode_error(kind: &str, message: &str, core_generation: &str) -> String {
    let mut out = String::new();
    out.push_str("{\"v\":4,\"outcome\":\"rejected\",\"kind\":");
    push_json_string(&mut out, kind);
    out.push_str(",\"message\":");
    push_json_string(&mut out, message);
    out.push_str(",\"gen\":");
    push_json_string(&mut out, core_generation);
    out.push('}');
    out
}

pub(crate) type Result<T> = std::result::Result<T, WorldProtocolError>;

pub(crate) fn reply_snapshot(message: &'static str) -> WorldProtocolError {
    WorldProtocolError {
        kind: KIND_SNAPSHOT,
        message,
    }
}

/// Fixed-message refusal for the staged v4 report writer: every writer
/// refusal is `snapshot-invalid` with a fixed message, never a payload
/// echo.
pub(crate) fn snapshot_invalid(message: &'static str) -> WorldProtocolError {
    WorldProtocolError {
        kind: KIND_SNAPSHOT,
        message,
    }
}
