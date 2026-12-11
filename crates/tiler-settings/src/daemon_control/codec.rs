//! v1 JSON-lines wire shapes, envelope probe, and encode/decode entry points.

use super::*;

// ---------------------------------------------------------------------------
// Wire shapes: one strict internally tagged enum per frame kind. Fields are
// declared once per operation; `version`/`id` are plain integers here so
// classification can distinguish unsupported-version, invalid id, and
// invalid argument instead of collapsing them into a parse error.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "request", rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum RequestWireV1 {
    GetHealthSnapshot {
        version: u32,
        id: u64,
    },
    NotifySettingsChanged {
        version: u32,
        id: u64,
        revision: u64,
    },
    BeginCapturePause {
        version: u32,
        id: u64,
        client_pid: u32,
        lease_id: u64,
        ttl_ms: u32,
    },
    RenewCapturePause {
        version: u32,
        id: u64,
        lease_id: u64,
        ttl_ms: u32,
    },
    EndCapturePause {
        version: u32,
        id: u64,
        lease_id: u64,
    },
    SetLogLevel {
        version: u32,
        id: u64,
        level: ActiveLogLevel,
    },
    GetSanitizedWorldSummary {
        version: u32,
        id: u64,
    },
    RestoreShortcutPreimage {
        version: u32,
        id: u64,
    },
}

/// Generic over the two payloads that can be large: decoding owns them
/// (`DaemonHealthSnapshot`, `String`), encoding borrows them (`&`, `&str`)
/// so a world summary is never cloned onto the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "kebab-case", deny_unknown_fields)]
pub(super) enum ReplyWireV1<H, S> {
    GetHealthSnapshot {
        version: u32,
        id: u64,
        health: H,
    },
    NotifySettingsChanged {
        version: u32,
        id: u64,
    },
    BeginCapturePause {
        version: u32,
        id: u64,
        mode: CapturePauseMode,
    },
    RenewCapturePause {
        version: u32,
        id: u64,
    },
    EndCapturePause {
        version: u32,
        id: u64,
    },
    SetLogLevel {
        version: u32,
        id: u64,
        level: ActiveLogLevel,
    },
    GetSanitizedWorldSummary {
        version: u32,
        id: u64,
        summary: S,
    },
    RestoreShortcutPreimage {
        version: u32,
        id: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "error", deny_unknown_fields)]
pub(super) enum ErrorWireV1 {
    #[serde(rename = "unsupported-version")]
    UnsupportedVersion { version: u32, id: u64 },
    #[serde(rename = "invalid-argument")]
    InvalidArgument { version: u32, id: u64 },
    #[serde(rename = "unauthorized")]
    Unauthorized { version: u32, id: u64 },
    #[serde(rename = "unsupported-operation")]
    UnsupportedOperation { version: u32, id: u64 },
    #[serde(rename = "unavailable")]
    Unavailable { version: u32, id: u64 },
    #[serde(rename = "stale-lease")]
    StaleLease { version: u32, id: u64 },
    #[serde(rename = "busy")]
    Busy { version: u32, id: u64 },
    #[serde(rename = "internal")]
    Internal { version: u32, id: u64 },
}

/// Generic over the key so encoding borrows it instead of cloning it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", deny_unknown_fields)]
pub(super) enum EventWireV1<K> {
    #[serde(rename = "recorded-key")]
    RecordedKey { version: u32, lease_id: u64, key: K },
}

/// Minimal envelope. Unknown fields are ignored here on purpose: this probe
/// is never trusted payload, it only classifies a line whose typed parse
/// already failed. Duplicate `version`/`id` still fail, because the derive
/// sees each known key twice.
#[derive(Debug, Deserialize)]
pub(super) struct FrameEnvelopeWire {
    version: u64,
    id: u64,
}

/// Event counterpart of [`FrameEnvelopeWire`]; field presence is the
/// signal (duplicate `version`/`lease_id` fails the parse).
#[derive(Debug, Deserialize)]
#[allow(dead_code)]
pub(super) struct EventEnvelopeWire {
    version: u64,
    lease_id: u64,
}

/// One LF-terminated line: the LF is required (unterminated input closes),
/// no LF may appear inside the payload, the payload is at most
/// [`MAX_CONTROL_LINE_BYTES`], valid UTF-8, and a JSON object — a positional
/// array never decodes as a frame.
pub(super) fn line_text(line: &[u8]) -> Result<&str, ControlDecodeError> {
    let Some(payload) = line.strip_suffix(b"\n") else {
        return Err(ControlDecodeError::Close);
    };
    if payload.len() > MAX_CONTROL_LINE_BYTES || payload.contains(&b'\n') {
        return Err(ControlDecodeError::Close);
    }
    let text = std::str::from_utf8(payload).map_err(|_| ControlDecodeError::Close)?;
    let first = text
        .bytes()
        .find(|byte| !matches!(byte, b' ' | b'\t' | b'\r'));
    if first != Some(b'{') {
        return Err(ControlDecodeError::Close);
    }
    Ok(text)
}

/// `Ok` only for a v1 frame with a valid nonzero u32 id. An unsupported
/// version with a readable id is `UnsupportedVersion`; an invalid id (or an
/// unsupported version without a readable id) is `Close`.
pub(super) fn classify_envelope(version: u64, id: u64) -> Result<NonZeroU32, ControlDecodeError> {
    let valid_id = u32::try_from(id).ok().and_then(NonZeroU32::new);
    if version != u64::from(CONTROL_PROTOCOL_VERSION) {
        return Err(match valid_id {
            Some(id) => ControlDecodeError::UnsupportedVersion(Some(id)),
            None => ControlDecodeError::Close,
        });
    }
    valid_id.ok_or(ControlDecodeError::Close)
}

pub(super) fn fallback_envelope_error(text: &str) -> ControlDecodeError {
    match serde_json::from_str::<FrameEnvelopeWire>(text) {
        Ok(envelope) => match classify_envelope(envelope.version, envelope.id) {
            Ok(id) => ControlDecodeError::InvalidArgument(Some(id)),
            Err(error) => error,
        },
        Err(_) => ControlDecodeError::Close,
    }
}

pub(super) fn fallback_event_envelope_error(text: &str) -> ControlDecodeError {
    match serde_json::from_str::<EventEnvelopeWire>(text) {
        Ok(envelope) => {
            if envelope.version != u64::from(CONTROL_PROTOCOL_VERSION) {
                ControlDecodeError::UnsupportedVersion(None)
            } else {
                ControlDecodeError::InvalidArgument(None)
            }
        }
        Err(_) => ControlDecodeError::Close,
    }
}

pub(super) fn nonzero_lease(
    id: NonZeroU32,
    lease_id: u64,
) -> Result<NonZeroU64, ControlDecodeError> {
    NonZeroU64::new(lease_id).ok_or(ControlDecodeError::InvalidArgument(Some(id)))
}

pub(super) fn checked_ttl(id: NonZeroU32, ttl_ms: u32) -> Result<u32, ControlDecodeError> {
    validate_capture_pause_ttl(ttl_ms)
        .map(|()| ttl_ms)
        .map_err(|_| ControlDecodeError::InvalidArgument(Some(id)))
}

/// Encodes a wire shape as one LF-terminated line. An encoded frame over
/// the line limit (in practice only an oversized world summary or health
/// value) is `unavailable`, never a partial frame.
pub(super) fn encode_wire_line<T>(wire: &T) -> Result<String, DaemonControlError>
where
    T: Serialize,
{
    let mut line = serde_json::to_string(wire).map_err(|_| DaemonControlError::Internal)?;
    if line.len() > MAX_CONTROL_LINE_BYTES {
        return Err(DaemonControlError::Unavailable);
    }
    line.push('\n');
    Ok(line)
}

/// Encodes one request frame as an LF-terminated line.
pub fn encode_request_line(frame: &ControlRequestFrameV1) -> Result<String, DaemonControlError> {
    frame.request.validate()?;
    let version = CONTROL_PROTOCOL_VERSION;
    let id = u64::from(frame.id.get());
    let wire = match &frame.request {
        ControlRequestV1::GetHealthSnapshot => RequestWireV1::GetHealthSnapshot { version, id },
        ControlRequestV1::NotifySettingsChanged { revision } => {
            RequestWireV1::NotifySettingsChanged {
                version,
                id,
                revision: *revision,
            }
        }
        ControlRequestV1::BeginCapturePause {
            client_pid,
            lease_id,
            ttl_ms,
        } => RequestWireV1::BeginCapturePause {
            version,
            id,
            client_pid: *client_pid,
            lease_id: lease_id.get(),
            ttl_ms: *ttl_ms,
        },
        ControlRequestV1::RenewCapturePause { lease_id, ttl_ms } => {
            RequestWireV1::RenewCapturePause {
                version,
                id,
                lease_id: lease_id.get(),
                ttl_ms: *ttl_ms,
            }
        }
        ControlRequestV1::EndCapturePause { lease_id } => RequestWireV1::EndCapturePause {
            version,
            id,
            lease_id: lease_id.get(),
        },
        ControlRequestV1::SetLogLevel { level } => RequestWireV1::SetLogLevel {
            version,
            id,
            level: *level,
        },
        ControlRequestV1::GetSanitizedWorldSummary => {
            RequestWireV1::GetSanitizedWorldSummary { version, id }
        }
        ControlRequestV1::RestoreShortcutPreimage => {
            RequestWireV1::RestoreShortcutPreimage { version, id }
        }
    };
    encode_wire_line(&wire)
}

/// Encodes one reply frame as an LF-terminated line, borrowing the health
/// snapshot and world summary instead of cloning them.
pub fn encode_reply_line(frame: &ControlReplyFrameV1) -> Result<String, DaemonControlError> {
    let version = CONTROL_PROTOCOL_VERSION;
    let id = u64::from(frame.id.get());
    let wire = match &frame.reply {
        ControlReplyV1::GetHealthSnapshot { health } => ReplyWireV1::GetHealthSnapshot {
            version,
            id,
            health,
        },
        ControlReplyV1::NotifySettingsChanged => {
            ReplyWireV1::<&DaemonHealthSnapshot, &str>::NotifySettingsChanged { version, id }
        }
        ControlReplyV1::BeginCapturePause { mode } => {
            ReplyWireV1::<&DaemonHealthSnapshot, &str>::BeginCapturePause {
                version,
                id,
                mode: *mode,
            }
        }
        ControlReplyV1::RenewCapturePause => {
            ReplyWireV1::<&DaemonHealthSnapshot, &str>::RenewCapturePause { version, id }
        }
        ControlReplyV1::EndCapturePause => {
            ReplyWireV1::<&DaemonHealthSnapshot, &str>::EndCapturePause { version, id }
        }
        ControlReplyV1::SetLogLevel { level } => {
            ReplyWireV1::<&DaemonHealthSnapshot, &str>::SetLogLevel {
                version,
                id,
                level: *level,
            }
        }
        ControlReplyV1::GetSanitizedWorldSummary { summary } => {
            ReplyWireV1::GetSanitizedWorldSummary {
                version,
                id,
                summary: summary.as_str(),
            }
        }
        ControlReplyV1::RestoreShortcutPreimage => {
            ReplyWireV1::<&DaemonHealthSnapshot, &str>::RestoreShortcutPreimage { version, id }
        }
    };
    encode_wire_line(&wire)
}

/// Encodes one error frame as an LF-terminated line.
pub fn encode_error_line(frame: &ControlErrorFrameV1) -> Result<String, DaemonControlError> {
    let version = CONTROL_PROTOCOL_VERSION;
    let id = u64::from(frame.id.get());
    let wire = match frame.kind {
        DaemonControlErrorKind::UnsupportedVersion => {
            ErrorWireV1::UnsupportedVersion { version, id }
        }
        DaemonControlErrorKind::InvalidArgument => ErrorWireV1::InvalidArgument { version, id },
        DaemonControlErrorKind::Unauthorized => ErrorWireV1::Unauthorized { version, id },
        DaemonControlErrorKind::UnsupportedOperation => {
            ErrorWireV1::UnsupportedOperation { version, id }
        }
        DaemonControlErrorKind::Unavailable => ErrorWireV1::Unavailable { version, id },
        DaemonControlErrorKind::StaleLease => ErrorWireV1::StaleLease { version, id },
        DaemonControlErrorKind::Busy => ErrorWireV1::Busy { version, id },
        DaemonControlErrorKind::Internal => ErrorWireV1::Internal { version, id },
    };
    encode_wire_line(&wire)
}

/// Encodes one event frame as an LF-terminated line, borrowing the key.
pub fn encode_event_line(event: &ControlEventV1) -> Result<String, DaemonControlError> {
    match event {
        ControlEventV1::RecordedKey(recorded) => encode_wire_line(&EventWireV1::RecordedKey {
            version: CONTROL_PROTOCOL_VERSION,
            lease_id: recorded.lease_id.get(),
            key: &recorded.key,
        }),
    }
}

/// Encodes any frame category as an LF-terminated line.
pub fn encode_frame_line(frame: &ControlFrameV1) -> Result<String, DaemonControlError> {
    match frame {
        ControlFrameV1::Request(frame) => encode_request_line(frame),
        ControlFrameV1::Reply(frame) => encode_reply_line(frame),
        ControlFrameV1::Error(frame) => encode_error_line(frame),
        ControlFrameV1::Event(event) => encode_event_line(event),
    }
}

/// Decodes one LF-terminated request line. Unterminated input is `Close`.
pub fn decode_request_line(line: &[u8]) -> Result<ControlRequestFrameV1, ControlDecodeError> {
    let text = line_text(line)?;
    let wire: RequestWireV1 = match serde_json::from_str(text) {
        Ok(wire) => wire,
        Err(_) => return Err(fallback_envelope_error(text)),
    };
    let (frame_id, request) = match wire {
        RequestWireV1::GetHealthSnapshot { version, id } => (
            classify_envelope(u64::from(version), id)?,
            ControlRequestV1::GetHealthSnapshot,
        ),
        RequestWireV1::NotifySettingsChanged {
            version,
            id,
            revision,
        } => (
            classify_envelope(u64::from(version), id)?,
            ControlRequestV1::NotifySettingsChanged { revision },
        ),
        RequestWireV1::BeginCapturePause {
            version,
            id,
            client_pid,
            lease_id,
            ttl_ms,
        } => {
            let id = classify_envelope(u64::from(version), id)?;
            let lease_id = nonzero_lease(id, lease_id)?;
            let ttl_ms = checked_ttl(id, ttl_ms)?;
            (
                id,
                ControlRequestV1::BeginCapturePause {
                    client_pid,
                    lease_id,
                    ttl_ms,
                },
            )
        }
        RequestWireV1::RenewCapturePause {
            version,
            id,
            lease_id,
            ttl_ms,
        } => {
            let id = classify_envelope(u64::from(version), id)?;
            let lease_id = nonzero_lease(id, lease_id)?;
            let ttl_ms = checked_ttl(id, ttl_ms)?;
            (id, ControlRequestV1::RenewCapturePause { lease_id, ttl_ms })
        }
        RequestWireV1::EndCapturePause {
            version,
            id,
            lease_id,
        } => {
            let id = classify_envelope(u64::from(version), id)?;
            let lease_id = nonzero_lease(id, lease_id)?;
            (id, ControlRequestV1::EndCapturePause { lease_id })
        }
        RequestWireV1::SetLogLevel { version, id, level } => (
            classify_envelope(u64::from(version), id)?,
            ControlRequestV1::SetLogLevel { level },
        ),
        RequestWireV1::GetSanitizedWorldSummary { version, id } => (
            classify_envelope(u64::from(version), id)?,
            ControlRequestV1::GetSanitizedWorldSummary,
        ),
        RequestWireV1::RestoreShortcutPreimage { version, id } => (
            classify_envelope(u64::from(version), id)?,
            ControlRequestV1::RestoreShortcutPreimage,
        ),
    };
    Ok(ControlRequestFrameV1 {
        id: frame_id,
        request,
    })
}

/// Decodes one LF-terminated reply line. Unterminated input is `Close`.
pub fn decode_reply_line(line: &[u8]) -> Result<ControlReplyFrameV1, ControlDecodeError> {
    let text = line_text(line)?;
    let wire: ReplyWireV1<DaemonHealthSnapshot, String> = match serde_json::from_str(text) {
        Ok(wire) => wire,
        Err(_) => return Err(fallback_envelope_error(text)),
    };
    let (frame_id, reply) = match wire {
        ReplyWireV1::GetHealthSnapshot {
            version,
            id,
            health,
        } => (
            classify_envelope(u64::from(version), id)?,
            ControlReplyV1::GetHealthSnapshot { health },
        ),
        ReplyWireV1::NotifySettingsChanged { version, id } => (
            classify_envelope(u64::from(version), id)?,
            ControlReplyV1::NotifySettingsChanged,
        ),
        ReplyWireV1::BeginCapturePause { version, id, mode } => (
            classify_envelope(u64::from(version), id)?,
            ControlReplyV1::BeginCapturePause { mode },
        ),
        ReplyWireV1::RenewCapturePause { version, id } => (
            classify_envelope(u64::from(version), id)?,
            ControlReplyV1::RenewCapturePause,
        ),
        ReplyWireV1::EndCapturePause { version, id } => (
            classify_envelope(u64::from(version), id)?,
            ControlReplyV1::EndCapturePause,
        ),
        ReplyWireV1::SetLogLevel { version, id, level } => (
            classify_envelope(u64::from(version), id)?,
            ControlReplyV1::SetLogLevel { level },
        ),
        ReplyWireV1::GetSanitizedWorldSummary {
            version,
            id,
            summary,
        } => (
            classify_envelope(u64::from(version), id)?,
            ControlReplyV1::GetSanitizedWorldSummary { summary },
        ),
        ReplyWireV1::RestoreShortcutPreimage { version, id } => (
            classify_envelope(u64::from(version), id)?,
            ControlReplyV1::RestoreShortcutPreimage,
        ),
    };
    Ok(ControlReplyFrameV1 {
        id: frame_id,
        reply,
    })
}

/// Decodes one LF-terminated error line. Unterminated input is `Close`.
pub fn decode_error_line(line: &[u8]) -> Result<ControlErrorFrameV1, ControlDecodeError> {
    let text = line_text(line)?;
    let wire: ErrorWireV1 = match serde_json::from_str(text) {
        Ok(wire) => wire,
        Err(_) => return Err(fallback_envelope_error(text)),
    };
    let (version, id, kind) = match wire {
        ErrorWireV1::UnsupportedVersion { version, id } => {
            (version, id, DaemonControlErrorKind::UnsupportedVersion)
        }
        ErrorWireV1::InvalidArgument { version, id } => {
            (version, id, DaemonControlErrorKind::InvalidArgument)
        }
        ErrorWireV1::Unauthorized { version, id } => {
            (version, id, DaemonControlErrorKind::Unauthorized)
        }
        ErrorWireV1::UnsupportedOperation { version, id } => {
            (version, id, DaemonControlErrorKind::UnsupportedOperation)
        }
        ErrorWireV1::Unavailable { version, id } => {
            (version, id, DaemonControlErrorKind::Unavailable)
        }
        ErrorWireV1::StaleLease { version, id } => {
            (version, id, DaemonControlErrorKind::StaleLease)
        }
        ErrorWireV1::Busy { version, id } => (version, id, DaemonControlErrorKind::Busy),
        ErrorWireV1::Internal { version, id } => (version, id, DaemonControlErrorKind::Internal),
    };
    let id = classify_envelope(u64::from(version), id)?;
    Ok(ControlErrorFrameV1 { id, kind })
}

/// Decodes one LF-terminated event line. Unterminated input is `Close`.
/// Events have no request id, so their fallback envelope is
/// `{version, lease_id}` and failures carry no echoed id.
pub fn decode_event_line(line: &[u8]) -> Result<ControlEventV1, ControlDecodeError> {
    let text = line_text(line)?;
    let wire: EventWireV1<RecordedKeyV1> = match serde_json::from_str(text) {
        Ok(wire) => wire,
        Err(_) => return Err(fallback_event_envelope_error(text)),
    };
    match wire {
        EventWireV1::RecordedKey {
            version,
            lease_id,
            key,
        } => {
            if version != CONTROL_PROTOCOL_VERSION {
                return Err(ControlDecodeError::UnsupportedVersion(None));
            }
            let lease_id =
                NonZeroU64::new(lease_id).ok_or(ControlDecodeError::InvalidArgument(None))?;
            Ok(ControlEventV1::RecordedKey(RecordedKeyEventV1 {
                lease_id,
                key,
            }))
        }
    }
}

/// Frame categories, for dispatching one line to its single typed parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FrameKind {
    Request,
    Reply,
    Error,
    Event,
}

/// Finds the frame-kind tag among the top-level keys of a JSON object by
/// scanning bytes only (strings and nested values are skipped, nothing is
/// built). Key order and escapes are irrelevant to correctness: when this
/// scan finds no tag, or names the wrong kind, the sequential typed attempts
/// in [`decode_frame_line`] rescue the line; on the normal path it makes a
/// good payload parse exactly once, in its own kind.
pub(super) fn top_level_frame_kind(text: &str) -> Option<FrameKind> {
    let bytes = text.as_bytes();
    let mut depth: i32 = 0;
    let mut in_string = false;
    let mut escaped = false;
    let mut expecting_key = false;
    let mut key_candidate = false;
    let mut key_start = 0usize;

    for (index, byte) in bytes.iter().enumerate() {
        let byte = *byte;
        if in_string {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = false;
                if key_candidate && depth == 1 {
                    match &text[key_start..index] {
                        "request" => return Some(FrameKind::Request),
                        "reply" => return Some(FrameKind::Reply),
                        "error" => return Some(FrameKind::Error),
                        "event" => return Some(FrameKind::Event),
                        _ => {}
                    }
                }
                key_candidate = false;
            }
            continue;
        }
        match byte {
            b'"' => {
                in_string = true;
                escaped = false;
                key_candidate = depth == 1 && expecting_key;
                key_start = index + 1;
            }
            b'{' | b'[' => {
                depth += 1;
                if depth == 1 {
                    expecting_key = true;
                }
            }
            b'}' | b']' => {
                depth = (depth - 1).max(0);
                if depth == 1 {
                    expecting_key = false;
                }
                if depth == 0 {
                    break;
                }
            }
            b',' if depth == 1 => expecting_key = true,
            b':' if depth == 1 => expecting_key = false,
            _ => {}
        }
    }
    None
}

/// Decodes one LF-terminated line of any frame category. The top-level tag
/// names the kind, so a good payload is parsed once, by its own kind; the
/// sequential attempts afterwards are the malformed-line rescue and the
/// classification fallback. A readable unsupported version in any category
/// wins immediately; otherwise the first readable v1 envelope with an
/// invalid body is reported ahead of `Close`.
pub fn decode_frame_line(line: &[u8]) -> Result<ControlFrameV1, ControlDecodeError> {
    let mut invalid_argument: Option<ControlDecodeError> = None;
    macro_rules! try_decode {
        ($decode:expr, $wrap:expr) => {
            match $decode {
                Ok(frame) => return Ok(($wrap)(frame)),
                Err(error @ ControlDecodeError::UnsupportedVersion(_)) => return Err(error),
                Err(error @ ControlDecodeError::InvalidArgument(_)) => {
                    if invalid_argument.is_none() {
                        invalid_argument = Some(error);
                    }
                }
                Err(ControlDecodeError::Close) => {}
            }
        };
    }
    if let Ok(text) = line_text(line) {
        match top_level_frame_kind(text) {
            Some(FrameKind::Request) => {
                try_decode!(decode_request_line(line), ControlFrameV1::Request)
            }
            Some(FrameKind::Reply) => try_decode!(decode_reply_line(line), ControlFrameV1::Reply),
            Some(FrameKind::Error) => try_decode!(decode_error_line(line), ControlFrameV1::Error),
            Some(FrameKind::Event) => {
                try_decode!(decode_event_line(line), ControlFrameV1::Event)
            }
            None => {}
        }
    }
    try_decode!(decode_request_line(line), ControlFrameV1::Request);
    try_decode!(decode_reply_line(line), ControlFrameV1::Reply);
    try_decode!(decode_error_line(line), ControlFrameV1::Error);
    try_decode!(decode_event_line(line), ControlFrameV1::Event);
    Err(invalid_argument.unwrap_or(ControlDecodeError::Close))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon_control::test_support::*;

    #[test]
    fn golden_request_each_operation() {
        let cases: Vec<(ControlRequestFrameV1, &str)> = vec![
            (
                ControlRequestFrameV1 {
                    id: nz32(1),
                    request: ControlRequestV1::GetHealthSnapshot,
                },
                r#"{"request":"get-health-snapshot","version":1,"id":1}"#,
            ),
            (
                ControlRequestFrameV1 {
                    id: nz32(2),
                    request: ControlRequestV1::NotifySettingsChanged {
                        revision: 9_007_199_254_740_993,
                    },
                },
                r#"{"request":"notify-settings-changed","version":1,"id":2,"revision":9007199254740993}"#,
            ),
            (
                ControlRequestFrameV1 {
                    id: nz32(3),
                    request: ControlRequestV1::BeginCapturePause {
                        client_pid: 1234,
                        lease_id: nz64(7),
                        ttl_ms: 10_000,
                    },
                },
                r#"{"request":"begin-capture-pause","version":1,"id":3,"client_pid":1234,"lease_id":7,"ttl_ms":10000}"#,
            ),
            (
                ControlRequestFrameV1 {
                    id: nz32(4),
                    request: ControlRequestV1::RenewCapturePause {
                        lease_id: nz64(7),
                        ttl_ms: 1,
                    },
                },
                r#"{"request":"renew-capture-pause","version":1,"id":4,"lease_id":7,"ttl_ms":1}"#,
            ),
            (
                ControlRequestFrameV1 {
                    id: nz32(5),
                    request: ControlRequestV1::EndCapturePause { lease_id: nz64(7) },
                },
                r#"{"request":"end-capture-pause","version":1,"id":5,"lease_id":7}"#,
            ),
            (
                ControlRequestFrameV1 {
                    id: nz32(6),
                    request: ControlRequestV1::SetLogLevel {
                        level: ActiveLogLevel::Debug,
                    },
                },
                r#"{"request":"set-log-level","version":1,"id":6,"level":"debug"}"#,
            ),
            (
                ControlRequestFrameV1 {
                    id: nz32(7),
                    request: ControlRequestV1::GetSanitizedWorldSummary,
                },
                r#"{"request":"get-sanitized-world-summary","version":1,"id":7}"#,
            ),
            (
                ControlRequestFrameV1 {
                    id: nz32(8),
                    request: ControlRequestV1::RestoreShortcutPreimage,
                },
                r#"{"request":"restore-shortcut-preimage","version":1,"id":8}"#,
            ),
        ];
        for (frame, golden) in cases {
            assert_eq!(
                encode_request_line(&frame).expect("encode request"),
                format!("{golden}\n")
            );
            assert_eq!(
                decode_request_line(&terminated(golden)),
                Ok(frame.clone()),
                "golden request: {golden}"
            );
            assert_eq!(
                decode_frame_line(&terminated(golden)),
                Ok(ControlFrameV1::Request(frame))
            );
        }
    }

    #[test]
    fn golden_reply_each_operation() {
        let health_golden = r#"{"reply":"get-health-snapshot","version":1,"id":1,"health":{"daemon_version":"0.1.0","active_log_level":"info","active_host_preimages":2,"compositor_version":"6.0","workspace_mode":"shared","compositor_connected":true,"capture_armed":false,"host":{"platform":"windows","game_bar_registered":true}}}"#;
        let cases: Vec<(ControlReplyFrameV1, String)> = vec![
            (
                ControlReplyFrameV1 {
                    id: nz32(1),
                    reply: ControlReplyV1::GetHealthSnapshot {
                        health: sample_health(),
                    },
                },
                health_golden.to_string(),
            ),
            (
                ControlReplyFrameV1 {
                    id: nz32(2),
                    reply: ControlReplyV1::NotifySettingsChanged,
                },
                r#"{"reply":"notify-settings-changed","version":1,"id":2}"#.to_string(),
            ),
            (
                ControlReplyFrameV1 {
                    id: nz32(3),
                    reply: ControlReplyV1::BeginCapturePause {
                        mode: CapturePauseMode::Relayed,
                    },
                },
                r#"{"reply":"begin-capture-pause","version":1,"id":3,"mode":"relayed"}"#.to_string(),
            ),
            (
                ControlReplyFrameV1 {
                    id: nz32(4),
                    reply: ControlReplyV1::RenewCapturePause,
                },
                r#"{"reply":"renew-capture-pause","version":1,"id":4}"#.to_string(),
            ),
            (
                ControlReplyFrameV1 {
                    id: nz32(5),
                    reply: ControlReplyV1::EndCapturePause,
                },
                r#"{"reply":"end-capture-pause","version":1,"id":5}"#.to_string(),
            ),
            (
                ControlReplyFrameV1 {
                    id: nz32(6),
                    reply: ControlReplyV1::SetLogLevel {
                        level: ActiveLogLevel::Info,
                    },
                },
                r#"{"reply":"set-log-level","version":1,"id":6,"level":"info"}"#.to_string(),
            ),
            (
                ControlReplyFrameV1 {
                    id: nz32(7),
                    reply: ControlReplyV1::GetSanitizedWorldSummary {
                        summary: r#"{"schema_version":1,"outputs":[],"windows":[]}"#.to_string(),
                    },
                },
                r#"{"reply":"get-sanitized-world-summary","version":1,"id":7,"summary":"{\"schema_version\":1,\"outputs\":[],\"windows\":[]}"}"#.to_string(),
            ),
            (
                ControlReplyFrameV1 {
                    id: nz32(8),
                    reply: ControlReplyV1::RestoreShortcutPreimage,
                },
                r#"{"reply":"restore-shortcut-preimage","version":1,"id":8}"#.to_string(),
            ),
        ];
        for (frame, golden) in cases {
            assert_eq!(
                encode_reply_line(&frame).expect("encode reply"),
                format!("{golden}\n")
            );
            assert_eq!(
                decode_reply_line(&terminated(&golden)),
                Ok(frame.clone()),
                "golden reply: {golden}"
            );
            assert_eq!(
                decode_frame_line(&terminated(&golden)),
                Ok(ControlFrameV1::Reply(frame))
            );
        }
    }

    #[test]
    fn golden_error_frame_each_kind() {
        for kind in [
            DaemonControlErrorKind::UnsupportedVersion,
            DaemonControlErrorKind::InvalidArgument,
            DaemonControlErrorKind::Unauthorized,
            DaemonControlErrorKind::UnsupportedOperation,
            DaemonControlErrorKind::Unavailable,
            DaemonControlErrorKind::StaleLease,
            DaemonControlErrorKind::Busy,
            DaemonControlErrorKind::Internal,
        ] {
            let frame = ControlErrorFrameV1 { id: nz32(9), kind };
            let golden = format!(r#"{{"error":"{}","version":1,"id":9}}"#, kind.token());
            assert_eq!(
                encode_error_line(&frame).expect("encode error"),
                format!("{golden}\n")
            );
            assert_eq!(decode_error_line(&terminated(&golden)), Ok(frame));
            assert_eq!(DaemonControlErrorKind::from_token(kind.token()), Some(kind));
        }
        assert_eq!(DaemonControlErrorKind::from_token("nope"), None);
        assert_eq!(
            decode_error_line(&terminated(
                r#"{"error":"host-secret-text","version":1,"id":9}"#
            )),
            Err(invalid(9))
        );
    }

    #[test]
    fn golden_event_windows_with_extended_and_base_char() {
        let event = ControlEventV1::RecordedKey(RecordedKeyEventV1 {
            lease_id: nz64(7),
            key: RecordedKeyV1::Windows {
                scan_code: 30,
                vk_code: 65,
                extended: false,
                modifiers: modifiers(),
                base_char: Some('a'),
            },
        });
        let golden = r#"{"event":"recorded-key","version":1,"lease_id":7,"key":{"source":"windows","scan_code":30,"vk_code":65,"extended":false,"modifiers":{"super_or_cmd":true,"ctrl":false,"alt_or_opt":false,"shift":false},"base_char":"a"}}"#;
        assert_eq!(
            encode_event_line(&event).expect("encode event"),
            format!("{golden}\n")
        );
        assert_eq!(decode_event_line(&terminated(golden)), Ok(event.clone()));
        assert_eq!(
            decode_frame_line(&terminated(golden)),
            Ok(ControlFrameV1::Event(event))
        );
    }

    #[test]
    fn golden_event_macos_typed_modifiers_and_absent_base_char() {
        let event = ControlEventV1::RecordedKey(RecordedKeyEventV1 {
            lease_id: nz64(11),
            key: RecordedKeyV1::Macos {
                cg_keycode: 36,
                modifiers: KeyModifiersV1 {
                    super_or_cmd: false,
                    ctrl: true,
                    alt_or_opt: false,
                    shift: true,
                },
                base_char: None,
            },
        });
        let golden = r#"{"event":"recorded-key","version":1,"lease_id":11,"key":{"source":"macos","cg_keycode":36,"modifiers":{"super_or_cmd":false,"ctrl":true,"alt_or_opt":false,"shift":true}}}"#;
        let encoded = encode_event_line(&event).expect("encode macos event");
        assert_eq!(encoded, format!("{golden}\n"));
        assert!(
            !encoded.contains("flags"),
            "raw OS flags stay in the adapter"
        );
        assert!(
            !encoded.contains("base_char"),
            "absent base_char is omitted"
        );
        assert_eq!(decode_event_line(&terminated(golden)), Ok(event));
    }

    #[test]
    fn decode_rejects_duplicates_unknowns_and_unknown_tags() {
        // Duplicate envelope keys are ambiguous: the connection closes.
        for line in [
            r#"{"version":1,"version":1,"id":1,"request":"get-health-snapshot"}"#,
            r#"{"version":1,"id":1,"id":1,"request":"get-health-snapshot"}"#,
        ] {
            assert_eq!(
                decode_request_line(&terminated(line)),
                Err(ControlDecodeError::Close),
                "{line}"
            );
        }
        // Duplicates beyond the envelope keep a readable v1 {version,id}
        // and carry its trusted id for the adapter to echo.
        for line in [
            // duplicate operation tag
            r#"{"request":"get-health-snapshot","request":"get-health-snapshot","version":1,"id":1}"#,
            // duplicate payload revision
            r#"{"request":"notify-settings-changed","version":1,"id":1,"revision":1,"revision":2}"#,
            // duplicate payload lease id
            r#"{"request":"begin-capture-pause","version":1,"id":1,"client_pid":1,"lease_id":7,"lease_id":8,"ttl_ms":5}"#,
            // duplicate payload level
            r#"{"request":"set-log-level","version":1,"id":1,"level":"info","level":"debug"}"#,
            // duplicate version (after the tag)
            r#"{"request":"get-health-snapshot","version":1,"version":1,"id":1}"#,
            // unknown field
            r#"{"request":"get-health-snapshot","version":1,"id":1,"extra":true}"#,
            // unknown operation tag
            r#"{"request":"self-destruct","version":1,"id":1}"#,
            // unknown log level token
            r#"{"request":"set-log-level","version":1,"id":1,"level":"trace"}"#,
            // missing payload
            r#"{"request":"notify-settings-changed","version":1,"id":1}"#,
        ] {
            let expected = if line.contains(r#""version":1,"version":1"#) {
                // Duplicate version makes the envelope itself ambiguous.
                ControlDecodeError::Close
            } else {
                invalid(1)
            };
            assert_eq!(
                decode_request_line(&terminated(line)),
                Err(expected),
                "{line}"
            );
            if expected != ControlDecodeError::Close {
                assert_eq!(
                    decode_frame_line(&terminated(line)),
                    Err(expected),
                    "{line}"
                );
            }
        }
        // Duplicate nested health field and duplicate key fields.
        assert_eq!(
            decode_reply_line(&terminated(
                r#"{"reply":"get-health-snapshot","version":1,"id":1,"health":{"daemon_version":"a","daemon_version":"b","active_log_level":"info","active_host_preimages":0}}"#
            )),
            Err(invalid(1))
        );
        assert_eq!(
            decode_reply_line(&terminated(
                r#"{"reply":"get-health-snapshot","version":1,"id":1,"health":{"daemon_version":"a","active_log_level":"info","active_host_preimages":0,"host":{"platform":"windows","game_bar_registered":true,"game_bar_registered":false}}}"#
            )),
            Err(invalid(1))
        );
        assert_eq!(
            decode_event_line(&terminated(
                r#"{"event":"recorded-key","version":1,"lease_id":7,"key":{"source":"windows","scan_code":30,"scan_code":31,"vk_code":65,"extended":false,"modifiers":{"super_or_cmd":true,"ctrl":false,"alt_or_opt":false,"shift":false}}}"#
            )),
            Err(ControlDecodeError::InvalidArgument(None))
        );
        assert_eq!(
            decode_event_line(&terminated(
                r#"{"event":"recorded-key","version":1,"lease_id":7,"key":{"source":"windows","scan_code":30,"vk_code":65,"extended":false,"modifiers":{"super_or_cmd":true,"ctrl":false,"alt_or_opt":false,"shift":false,"hyper":true}}}"#
            )),
            Err(ControlDecodeError::InvalidArgument(None))
        );
        assert_eq!(
            decode_event_line(&terminated(
                r#"{"event":"recorded-key","version":1,"lease_id":7,"key":{"source":"macos","cg_keycode":36,"flags":123,"modifiers":{"super_or_cmd":false,"ctrl":false,"alt_or_opt":false,"shift":false}}}"#
            )),
            Err(ControlDecodeError::InvalidArgument(None))
        );
    }

    #[test]
    fn decode_semantic_bounds_and_version_classification() {
        for line in [
            r#"{"request":"begin-capture-pause","version":1,"id":1,"client_pid":1,"lease_id":7,"ttl_ms":0}"#,
            r#"{"request":"begin-capture-pause","version":1,"id":1,"client_pid":1,"lease_id":7,"ttl_ms":10001}"#,
            r#"{"request":"renew-capture-pause","version":1,"id":1,"lease_id":7,"ttl_ms":0}"#,
            r#"{"request":"begin-capture-pause","version":1,"id":1,"client_pid":1,"lease_id":0,"ttl_ms":5}"#,
            r#"{"request":"renew-capture-pause","version":1,"id":1,"lease_id":0,"ttl_ms":5}"#,
            r#"{"request":"end-capture-pause","version":1,"id":1,"lease_id":0}"#,
        ] {
            assert_eq!(
                decode_request_line(&terminated(line)),
                Err(invalid(1)),
                "{line}"
            );
        }
        // Zero event lease is invalid-argument, not a dropped event.
        assert_eq!(
            decode_event_line(&terminated(
                r#"{"event":"recorded-key","version":1,"lease_id":0,"key":{"source":"macos","cg_keycode":36,"modifiers":{"super_or_cmd":false,"ctrl":false,"alt_or_opt":false,"shift":false}}}"#
            )),
            Err(ControlDecodeError::InvalidArgument(None))
        );
        // base_char must be exactly one scalar when present, never null.
        assert_eq!(
            decode_event_line(&terminated(
                r#"{"event":"recorded-key","version":1,"lease_id":7,"key":{"source":"windows","scan_code":30,"vk_code":65,"extended":false,"modifiers":{"super_or_cmd":false,"ctrl":false,"alt_or_opt":false,"shift":false},"base_char":"ab"}}"#
            )),
            Err(ControlDecodeError::InvalidArgument(None))
        );
        assert_eq!(
            decode_event_line(&terminated(
                r#"{"event":"recorded-key","version":1,"lease_id":7,"key":{"source":"macos","cg_keycode":36,"modifiers":{"super_or_cmd":false,"ctrl":false,"alt_or_opt":false,"shift":false},"base_char":null}}"#
            )),
            Err(ControlDecodeError::InvalidArgument(None))
        );

        // Readable unsupported version echoes the id; ambiguous does not.
        assert_eq!(
            decode_request_line(&terminated(
                r#"{"request":"get-health-snapshot","version":2,"id":41}"#
            )),
            Err(ControlDecodeError::UnsupportedVersion(Some(nz32(41))))
        );
        assert_eq!(
            decode_frame_line(&terminated(
                r#"{"reply":"end-capture-pause","version":2,"id":41}"#
            )),
            Err(ControlDecodeError::UnsupportedVersion(Some(nz32(41))))
        );
        assert_eq!(
            decode_request_line(&terminated(
                r#"{"request":"get-health-snapshot","version":2,"version":2,"id":41}"#
            )),
            Err(ControlDecodeError::Close)
        );
        assert_eq!(
            decode_event_line(&terminated(
                r#"{"event":"recorded-key","version":3,"lease_id":7,"key":{"source":"macos","cg_keycode":36,"modifiers":{"super_or_cmd":false,"ctrl":false,"alt_or_opt":false,"shift":false}}}"#
            )),
            Err(ControlDecodeError::UnsupportedVersion(None))
        );

        // Missing/invalid envelope pieces and unparseable input close.
        for line in [
            &terminated(r#"{"request":"get-health-snapshot","version":1}"#)[..],
            &terminated(r#"{"request":"get-health-snapshot","version":1,"id":0}"#)[..],
            &terminated(r#"{"request":"get-health-snapshot","id":1}"#)[..],
            &terminated(r#"{"request":"get-health-snapshot","version":"1","id":1}"#)[..],
            &terminated("not json")[..],
            &terminated("")[..],
            &[0xff, 0xfe, b'\n'][..],
        ] {
            assert_eq!(decode_request_line(line), Err(ControlDecodeError::Close));
            assert_eq!(decode_frame_line(line), Err(ControlDecodeError::Close));
        }
    }

    #[test]
    fn unterminated_and_multiline_input_closes() {
        let golden = r#"{"request":"get-health-snapshot","version":1,"id":1}"#;
        // No LF at all: unterminated, even though the JSON is valid.
        assert_eq!(
            decode_request_line(golden.as_bytes()),
            Err(ControlDecodeError::Close)
        );
        assert_eq!(
            decode_frame_line(golden.as_bytes()),
            Err(ControlDecodeError::Close)
        );
        // Two lines in one input are not one frame.
        assert_eq!(
            decode_request_line(format!("{golden}\n{golden}\n").as_bytes()),
            Err(ControlDecodeError::Close)
        );
        // A lone LF is an empty payload, not a frame.
        assert_eq!(decode_frame_line(b"\n"), Err(ControlDecodeError::Close));
    }

    #[test]
    fn arrays_never_decode_as_frames_or_nested_shapes() {
        // Positional arrays at the top level close, in every category.
        for line in [
            &terminated(r#"[1,1,"get-health-snapshot"]"#)[..],
            &terminated(r#"[1,1,"end-capture-pause"]"#)[..],
            &terminated(r#"["invalid-argument",1,1]"#)[..],
        ] {
            assert_eq!(decode_frame_line(line), Err(ControlDecodeError::Close));
        }
        assert_eq!(
            decode_request_line(&terminated(r#"[1,1,"get-health-snapshot"]"#)),
            Err(ControlDecodeError::Close)
        );
        // Health and modifiers as positional arrays are invalid bodies
        // under a readable v1 envelope, not alternate encodings.
        assert_eq!(
            decode_reply_line(&terminated(
                r#"{"reply":"get-health-snapshot","version":1,"id":1,"health":["0.1.0","info",0,null,null,null,null,null]}"#
            )),
            Err(invalid(1))
        );
        assert_eq!(
            decode_event_line(&terminated(
                r#"{"event":"recorded-key","version":1,"lease_id":7,"key":{"source":"windows","scan_code":30,"vk_code":65,"extended":false,"modifiers":[true,false,false,false]}}"#
            )),
            Err(ControlDecodeError::InvalidArgument(None))
        );
        assert_eq!(
            decode_event_line(&terminated(
                r#"{"event":"recorded-key","version":1,"lease_id":7,"key":["windows",30,65]}"#
            )),
            Err(ControlDecodeError::InvalidArgument(None))
        );
        // The public shapes themselves are map-only too.
        assert!(serde_json::from_str::<DaemonHealthSnapshot>(r#"["0.1.0","info",0]"#).is_err());
        assert!(serde_json::from_str::<KeyModifiersV1>("[true,false,false,false]").is_err());
    }

    #[test]
    fn decode_max_line_boundary_and_encode_oversize_summary() {
        let base = r#"{"request":"get-health-snapshot","version":1,"id":1}"#;
        let mut exact = base.to_string();
        exact.push_str(&" ".repeat(MAX_CONTROL_LINE_BYTES - base.len()));
        assert_eq!(exact.len(), MAX_CONTROL_LINE_BYTES);
        assert_eq!(
            decode_request_line(format!("{exact}\n").as_bytes()),
            Ok(ControlRequestFrameV1 {
                id: nz32(1),
                request: ControlRequestV1::GetHealthSnapshot,
            })
        );
        let mut over = exact.clone();
        over.push(' ');
        assert_eq!(
            decode_request_line(format!("{over}\n").as_bytes()),
            Err(ControlDecodeError::Close)
        );

        let oversized = ControlReplyFrameV1 {
            id: nz32(1),
            reply: ControlReplyV1::GetSanitizedWorldSummary {
                summary: "a".repeat(MAX_CONTROL_LINE_BYTES),
            },
        };
        assert_eq!(
            encode_reply_line(&oversized),
            Err(DaemonControlError::Unavailable)
        );

        let bad_ttl = ControlRequestFrameV1 {
            id: nz32(1),
            request: ControlRequestV1::RenewCapturePause {
                lease_id: nz64(7),
                ttl_ms: 10_001,
            },
        };
        assert_eq!(
            encode_request_line(&bad_ttl),
            Err(DaemonControlError::InvalidArgument)
        );
    }

    #[test]
    fn pairing_and_correlation_validators() {
        let begin = ControlRequestV1::BeginCapturePause {
            client_pid: 99,
            lease_id: nz64(7),
            ttl_ms: 5_000,
        };
        assert_eq!(
            validate_reply_for_request(
                &begin,
                &ControlReplyV1::BeginCapturePause {
                    mode: CapturePauseMode::Direct,
                }
            ),
            Ok(())
        );
        assert_eq!(
            validate_reply_for_request(
                &begin,
                &ControlReplyV1::SetLogLevel {
                    level: ActiveLogLevel::Info,
                }
            ),
            Err(DaemonControlError::ProtocolMismatch)
        );

        let request = ControlRequestFrameV1 {
            id: nz32(3),
            request: begin,
        };
        let matching = ControlReplyFrameV1 {
            id: nz32(3),
            reply: ControlReplyV1::BeginCapturePause {
                mode: CapturePauseMode::Relayed,
            },
        };
        assert_eq!(
            validate_reply_frame_for_request(&request, &matching),
            Ok(())
        );
        let wrong_id = ControlReplyFrameV1 {
            id: nz32(4),
            ..matching.clone()
        };
        assert_eq!(
            validate_reply_frame_for_request(&request, &wrong_id),
            Err(DaemonControlError::ProtocolMismatch)
        );

        let event = ControlEventV1::RecordedKey(RecordedKeyEventV1 {
            lease_id: nz64(7),
            key: RecordedKeyV1::Macos {
                cg_keycode: 36,
                modifiers: modifiers(),
                base_char: None,
            },
        });
        assert_eq!(validate_event_for_lease(&event, nz64(7)), Ok(()));
        assert_eq!(
            validate_event_for_lease(&event, nz64(8)),
            Err(DaemonControlError::ProtocolMismatch)
        );
        assert!(matches!(
            &event,
            ControlEventV1::RecordedKey(recorded) if recorded.is_for_lease(nz64(7))
        ));
    }

    #[test]
    fn decodes_spec_order_frames_from_other_peers() {
        // The normative examples put version/id before the tag; key order
        // is not significant and must decode identically.
        assert_eq!(
            decode_request_line(&terminated(
                r#"{"version":1,"id":1,"request":"set-log-level","level":"debug"}"#
            )),
            Ok(ControlRequestFrameV1 {
                id: nz32(1),
                request: ControlRequestV1::SetLogLevel {
                    level: ActiveLogLevel::Debug,
                },
            })
        );
        assert_eq!(
            decode_frame_line(&terminated(
                r#"{"version":1,"id":1,"reply":"begin-capture-pause","mode":"direct"}"#
            )),
            Ok(ControlFrameV1::Reply(ControlReplyFrameV1 {
                id: nz32(1),
                reply: ControlReplyV1::BeginCapturePause {
                    mode: CapturePauseMode::Direct,
                },
            }))
        );
        assert_eq!(
            decode_frame_line(&terminated(r#"{"version":1,"id":1,"error":"stale-lease"}"#)),
            Ok(ControlFrameV1::Error(ControlErrorFrameV1 {
                id: nz32(1),
                kind: DaemonControlErrorKind::StaleLease,
            }))
        );
        assert_eq!(
            decode_frame_line(&terminated(
                r#"{"version":1,"event":"recorded-key","lease_id":7,"key":{"source":"windows","scan_code":30,"vk_code":65,"extended":false,"modifiers":{"super_or_cmd":true,"ctrl":false,"alt_or_opt":false,"shift":false},"base_char":"a"}}"#
            )),
            Ok(ControlFrameV1::Event(ControlEventV1::RecordedKey(
                RecordedKeyEventV1 {
                    lease_id: nz64(7),
                    key: RecordedKeyV1::Windows {
                        scan_code: 30,
                        vk_code: 65,
                        extended: false,
                        modifiers: modifiers(),
                        base_char: Some('a'),
                    },
                }
            )))
        );
        // Tag-like text inside a string value is not a top-level tag: the
        // summary below contains escaped quotes and a nested-looking
        // "request" key, and the real reply tag comes after it.
        let summary = r#"{"request":"get-health-snapshot","note":"\"event\":\"recorded-key\""}"#;
        let mut line = format!(
            r#"{{"version":1,"id":5,"summary":{}"#,
            serde_json::to_string(summary).expect("quote summary")
        );
        line.push_str(r#","reply":"get-sanitized-world-summary"}"#);
        assert_eq!(
            decode_frame_line(&terminated(&line)),
            Ok(ControlFrameV1::Reply(ControlReplyFrameV1 {
                id: nz32(5),
                reply: ControlReplyV1::GetSanitizedWorldSummary {
                    summary: summary.to_string(),
                },
            }))
        );
    }
}
