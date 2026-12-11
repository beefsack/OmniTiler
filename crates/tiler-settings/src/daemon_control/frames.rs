//! Logical requests, replies, frames, and their pairing validators.

use super::*;

/// How `BeginCapturePause` is satisfied: the daemon captures keys directly
/// for this client, or relays typed presses over the control connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CapturePauseMode {
    Direct,
    Relayed,
}

/// Validates a capture-pause TTL against the wire range `1..=10_000`.
pub fn validate_capture_pause_ttl(ttl_ms: u32) -> Result<(), DaemonControlError> {
    if (MIN_CAPTURE_PAUSE_TTL_MS..=MAX_CAPTURE_PAUSE_TTL_MS).contains(&ttl_ms) {
        Ok(())
    } else {
        Err(DaemonControlError::InvalidArgument)
    }
}

/// One logical control request (the eight operations of the v1 contract).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlRequestV1 {
    GetHealthSnapshot,
    NotifySettingsChanged {
        revision: u64,
    },
    BeginCapturePause {
        client_pid: u32,
        lease_id: NonZeroU64,
        ttl_ms: u32,
    },
    RenewCapturePause {
        lease_id: NonZeroU64,
        ttl_ms: u32,
    },
    EndCapturePause {
        lease_id: NonZeroU64,
    },
    SetLogLevel {
        level: ActiveLogLevel,
    },
    GetSanitizedWorldSummary,
    RestoreShortcutPreimage,
}

impl ControlRequestV1 {
    /// Validates the fields the wire constrains (`ttl_ms` range; lease and
    /// request ids are nonzero by construction).
    pub fn validate(&self) -> Result<(), DaemonControlError> {
        match self {
            Self::BeginCapturePause { ttl_ms, .. } | Self::RenewCapturePause { ttl_ms, .. } => {
                validate_capture_pause_ttl(*ttl_ms)
            }
            _ => Ok(()),
        }
    }
}

/// The reply paired with one [`ControlRequestV1`] operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlReplyV1 {
    GetHealthSnapshot { health: DaemonHealthSnapshot },
    NotifySettingsChanged,
    BeginCapturePause { mode: CapturePauseMode },
    RenewCapturePause,
    EndCapturePause,
    SetLogLevel { level: ActiveLogLevel },
    GetSanitizedWorldSummary { summary: String },
    RestoreShortcutPreimage,
}

/// Central pairing rule: a reply operation only ever answers its own
/// request operation, so a mismatched reply cannot silently succeed.
pub fn validate_reply_for_request(
    request: &ControlRequestV1,
    reply: &ControlReplyV1,
) -> Result<(), DaemonControlError> {
    let paired = matches!(
        (request, reply),
        (
            ControlRequestV1::GetHealthSnapshot,
            ControlReplyV1::GetHealthSnapshot { .. }
        ) | (
            ControlRequestV1::NotifySettingsChanged { .. },
            ControlReplyV1::NotifySettingsChanged
        ) | (
            ControlRequestV1::BeginCapturePause { .. },
            ControlReplyV1::BeginCapturePause { .. }
        ) | (
            ControlRequestV1::RenewCapturePause { .. },
            ControlReplyV1::RenewCapturePause
        ) | (
            ControlRequestV1::EndCapturePause { .. },
            ControlReplyV1::EndCapturePause
        ) | (
            ControlRequestV1::SetLogLevel { .. },
            ControlReplyV1::SetLogLevel { .. }
        ) | (
            ControlRequestV1::GetSanitizedWorldSummary,
            ControlReplyV1::GetSanitizedWorldSummary { .. }
        ) | (
            ControlRequestV1::RestoreShortcutPreimage,
            ControlReplyV1::RestoreShortcutPreimage
        )
    );
    if paired {
        Ok(())
    } else {
        Err(DaemonControlError::ProtocolMismatch)
    }
}

/// A request on the wire: correlation id plus the logical request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlRequestFrameV1 {
    pub id: NonZeroU32,
    pub request: ControlRequestV1,
}

/// A reply on the wire: correlation id echoed from its request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlReplyFrameV1 {
    pub id: NonZeroU32,
    pub reply: ControlReplyV1,
}

/// An error frame on the wire: correlation id echoed, one closed kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControlErrorFrameV1 {
    pub id: NonZeroU32,
    pub kind: DaemonControlErrorKind,
}

/// Central correlation + pairing rule for one pending request.
pub fn validate_reply_frame_for_request(
    request: &ControlRequestFrameV1,
    reply: &ControlReplyFrameV1,
) -> Result<(), DaemonControlError> {
    if request.id != reply.id {
        return Err(DaemonControlError::ProtocolMismatch);
    }
    validate_reply_for_request(&request.request, &reply.reply)
}

/// Every decoded wire frame category.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlFrameV1 {
    Request(ControlRequestFrameV1),
    Reply(ControlReplyFrameV1),
    Error(ControlErrorFrameV1),
    Event(ControlEventV1),
}
