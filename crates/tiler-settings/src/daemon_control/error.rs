//! Control-plane error kinds and decode failures.

use super::*;

/// Closed error kinds that can travel in a wire error frame. Client-side
/// transport and protocol failures (see [`DaemonControlError`]) have no token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DaemonControlErrorKind {
    UnsupportedVersion,
    InvalidArgument,
    Unauthorized,
    UnsupportedOperation,
    Unavailable,
    StaleLease,
    Busy,
    Internal,
}

impl DaemonControlErrorKind {
    /// Exact wire token.
    #[must_use]
    pub const fn token(self) -> &'static str {
        match self {
            Self::UnsupportedVersion => "unsupported-version",
            Self::InvalidArgument => "invalid-argument",
            Self::Unauthorized => "unauthorized",
            Self::UnsupportedOperation => "unsupported-operation",
            Self::Unavailable => "unavailable",
            Self::StaleLease => "stale-lease",
            Self::Busy => "busy",
            Self::Internal => "internal",
        }
    }

    /// Decode an exact wire token; anything else is `None`.
    #[must_use]
    pub fn from_token(token: &str) -> Option<Self> {
        match token {
            "unsupported-version" => Some(Self::UnsupportedVersion),
            "invalid-argument" => Some(Self::InvalidArgument),
            "unauthorized" => Some(Self::Unauthorized),
            "unsupported-operation" => Some(Self::UnsupportedOperation),
            "unavailable" => Some(Self::Unavailable),
            "stale-lease" => Some(Self::StaleLease),
            "busy" => Some(Self::Busy),
            "internal" => Some(Self::Internal),
            _ => None,
        }
    }
}

/// Failure of one logical control operation.
///
/// The first eight variants are the closed wire kinds. `Transport` covers a
/// local failure with no wire frame at all (unreachable daemon, EOF,
/// oversized or unparseable input, invalid UTF-8); an unreachable daemon is
/// this error, never a fabricated health snapshot. `ProtocolMismatch`
/// covers a reply/error/event whose correlation id or operation does not
/// match the pending request or active lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DaemonControlError {
    UnsupportedVersion,
    InvalidArgument,
    Unauthorized,
    UnsupportedOperation,
    Unavailable,
    StaleLease,
    Busy,
    Internal,
    Transport,
    ProtocolMismatch,
}

impl DaemonControlError {
    /// The wire kind, when this failure carries one.
    #[must_use]
    pub const fn wire_kind(self) -> Option<DaemonControlErrorKind> {
        match self {
            Self::UnsupportedVersion => Some(DaemonControlErrorKind::UnsupportedVersion),
            Self::InvalidArgument => Some(DaemonControlErrorKind::InvalidArgument),
            Self::Unauthorized => Some(DaemonControlErrorKind::Unauthorized),
            Self::UnsupportedOperation => Some(DaemonControlErrorKind::UnsupportedOperation),
            Self::Unavailable => Some(DaemonControlErrorKind::Unavailable),
            Self::StaleLease => Some(DaemonControlErrorKind::StaleLease),
            Self::Busy => Some(DaemonControlErrorKind::Busy),
            Self::Internal => Some(DaemonControlErrorKind::Internal),
            Self::Transport | Self::ProtocolMismatch => None,
        }
    }
}

impl From<DaemonControlErrorKind> for DaemonControlError {
    fn from(kind: DaemonControlErrorKind) -> Self {
        match kind {
            DaemonControlErrorKind::UnsupportedVersion => Self::UnsupportedVersion,
            DaemonControlErrorKind::InvalidArgument => Self::InvalidArgument,
            DaemonControlErrorKind::Unauthorized => Self::Unauthorized,
            DaemonControlErrorKind::UnsupportedOperation => Self::UnsupportedOperation,
            DaemonControlErrorKind::Unavailable => Self::Unavailable,
            DaemonControlErrorKind::StaleLease => Self::StaleLease,
            DaemonControlErrorKind::Busy => Self::Busy,
            DaemonControlErrorKind::Internal => Self::Internal,
        }
    }
}

impl fmt::Display for DaemonControlError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport => formatter.write_str("daemon control transport failed"),
            Self::ProtocolMismatch => {
                formatter.write_str("daemon control reply does not match the pending request")
            }
            other => formatter.write_str(
                other
                    .wire_kind()
                    .expect("wire-bearing error kinds are handled above")
                    .token(),
            ),
        }
    }
}

impl StdError for DaemonControlError {}

/// Why one raw line could not be decoded. `InvalidArgument` carries the
/// trusted nonzero request id whenever a valid, unambiguous v1 envelope
/// was readable, so an adapter echoes it directly in its error reply with
/// no second parse (`None` for events, which have no request id).
/// `UnsupportedVersion` likewise carries the echoed id when readable.
/// `Close` means the envelope itself is unreadable, ambiguous, oversized,
/// unterminated, or not a JSON object; the connection closes with no reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlDecodeError {
    InvalidArgument(Option<NonZeroU32>),
    UnsupportedVersion(Option<NonZeroU32>),
    Close,
}

impl ControlDecodeError {
    /// The trusted echoed id, when the failure carries one.
    #[must_use]
    pub const fn echoed_id(self) -> Option<NonZeroU32> {
        match self {
            Self::InvalidArgument(id) | Self::UnsupportedVersion(id) => id,
            Self::Close => None,
        }
    }
}

impl From<ControlDecodeError> for DaemonControlError {
    fn from(error: ControlDecodeError) -> Self {
        match error {
            ControlDecodeError::InvalidArgument(_) => Self::InvalidArgument,
            ControlDecodeError::UnsupportedVersion(_) => Self::UnsupportedVersion,
            ControlDecodeError::Close => Self::Transport,
        }
    }
}

impl fmt::Display for ControlDecodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidArgument(_) => formatter.write_str("invalid-argument"),
            Self::UnsupportedVersion(_) => formatter.write_str("unsupported-version"),
            Self::Close => formatter.write_str("close control connection without a reply"),
        }
    }
}

impl StdError for ControlDecodeError {}
