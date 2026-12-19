//! Typed broker call metadata carried alongside the existing wire JSON.
//!
//! Every broker route builds one [`BrokerCallSummary`] at its decision
//! point instead of letting callers re-parse request or reply bytes. The
//! summary carries only closed vocabulary (route, outcome, reason, signal
//! kind), broker-minted exact numbers, and the serving generation. No
//! caller-provided text is ever retained here.

use std::sync::Arc;

use tiler_core::world_report::CommandRejectKind;

/// One broker route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BrokerRoute {
    /// Connection-family discovery (`handshake`/`settings`).
    Discover,
    /// Capture/actuator dispatch.
    Capture,
    /// External command filing.
    Queue,
    /// Terminal command-result collection.
    Take,
    /// Cached presentation read.
    Read,
    /// Long-held wake wait.
    Wait,
}

impl BrokerRoute {
    /// Fixed diagnostic token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Discover => "discover",
            Self::Capture => "capture",
            Self::Queue => "queue",
            Self::Take => "take",
            Self::Read => "read",
            Self::Wait => "wait",
        }
    }
}

/// Closed outcome vocabulary of one broker call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BrokerOutcome {
    /// Discovery handshake accepted (world still not ready).
    Handshake,
    /// Discovery settings applied under their revision rules.
    Settings,
    /// GNOME lock lifecycle hint acknowledged or resume grant minted.
    Lifecycle,
    /// Fresh ready capture accepted.
    Accepted,
    /// Ready capture that also consumed the bound command.
    Consumed,
    /// Pre-ready capture accepted as a bootstrap observation.
    Bootstrap,
    /// Byte-identical replay of a remembered capture or a defensive core
    /// duplicate publication.
    Replayed,
    /// New external command parked.
    Queued,
    /// Duplicate command identity or forgotten terminal result.
    Duplicate,
    /// Take lane has not dispatched the command yet.
    Pending,
    /// Terminal command success (possibly a null result).
    Ready,
    /// Terminal command semantic failure.
    Failed,
    /// Cached accepted presentation.
    Presentation,
    /// Wait completed because pending work can drain.
    Wake,
    /// Wait lease expired without consuming work.
    Lease,
    /// Wait was replaced by a newer waiter.
    Superseded,
    /// Bounded in-band rejection.
    Rejected,
}

impl BrokerOutcome {
    /// Fixed diagnostic token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Handshake => "handshake",
            Self::Settings => "settings",
            Self::Lifecycle => "lifecycle",
            Self::Accepted => "accepted",
            Self::Consumed => "consumed",
            Self::Bootstrap => "bootstrap",
            Self::Replayed => "replayed",
            Self::Queued => "queued",
            Self::Duplicate => "duplicate",
            Self::Pending => "pending",
            Self::Ready => "ready",
            Self::Failed => "failed",
            Self::Presentation => "presentation",
            Self::Wake => "wake",
            Self::Lease => "lease",
            Self::Superseded => "superseded",
            Self::Rejected => "rejected",
        }
    }
}

/// Closed reason vocabulary for rejections and terminal command failures.
///
/// Core check tokens are mapped into this enum so diagnostic summaries never
/// retain a caller-controlled or payload-derived string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BrokerReason {
    Malformed,
    UnknownField,
    UnsupportedVersion,
    UnknownValue,
    Oversized,
    Unauthorized,
    GenerationMismatch,
    UnknownAdapter,
    StaleWatermark,
    StaleSource,
    SourceReused,
    QueueFull,
    UnknownCommand,
    NotReady,
    SnapshotInvalid,
    RequestReused,
    ObservationStale,
    RequestSuperseded,
    OwnerInvalid,
    CorrelationInvalid,
    ReplyOversize,
    RevisionExhausted,
    CreationExhausted,
    LifecycleUnavailable,
    ResumeUnavailable,
    ResumeProofFailed,
    NativeWithoutCapability,
    ArrivalHostMismatch,
    DetachedCapabilityFalse,
    /// Closed command-refusal token (shared with the v4 command lane).
    Command(CommandRejectKind),
    /// A kind outside this build's closed vocabulary. The token itself is
    /// deliberately not retained.
    Unclassified,
}

impl BrokerReason {
    /// Fixed diagnostic token.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Malformed => "malformed",
            Self::UnknownField => "unknown-field",
            Self::UnsupportedVersion => "unsupported-version",
            Self::UnknownValue => "unknown-value",
            Self::Oversized => "oversized",
            Self::Unauthorized => "unauthorized",
            Self::GenerationMismatch => "generation-mismatch",
            Self::UnknownAdapter => "unknown-adapter",
            Self::StaleWatermark => "stale-watermark",
            Self::StaleSource => "stale-source",
            Self::SourceReused => "source-reused",
            Self::QueueFull => "queue-full",
            Self::UnknownCommand => "unknown-command",
            Self::NotReady => "not-ready",
            Self::SnapshotInvalid => "snapshot-invalid",
            Self::RequestReused => "request-reused",
            Self::ObservationStale => "observation-stale",
            Self::RequestSuperseded => "request-superseded",
            Self::OwnerInvalid => "owner-invalid",
            Self::CorrelationInvalid => "correlation-invalid",
            Self::ReplyOversize => "reply-oversize",
            Self::RevisionExhausted => "revision-exhausted",
            Self::CreationExhausted => "creation-exhausted",
            Self::LifecycleUnavailable => "lifecycle-unavailable",
            Self::ResumeUnavailable => "resume-unavailable",
            Self::ResumeProofFailed => "resume-proof-failed",
            Self::NativeWithoutCapability => "native-without-capability",
            Self::ArrivalHostMismatch => "arrival-host-mismatch",
            Self::DetachedCapabilityFalse => "detached-capability-false",
            Self::Command(kind) => kind.as_str(),
            Self::Unclassified => "unclassified",
        }
    }

    /// Map one fixed check/refusal token into the closed vocabulary.
    #[must_use]
    pub fn from_kind(kind: &str) -> Self {
        match kind {
            "malformed" => Self::Malformed,
            "unknown-field" => Self::UnknownField,
            "unsupported-version" => Self::UnsupportedVersion,
            "unknown-value" => Self::UnknownValue,
            "oversized" => Self::Oversized,
            "unauthorized" => Self::Unauthorized,
            "generation-mismatch" => Self::GenerationMismatch,
            "unknown-adapter" => Self::UnknownAdapter,
            "stale-watermark" => Self::StaleWatermark,
            "stale-source" => Self::StaleSource,
            "source-reused" => Self::SourceReused,
            "queue-full" => Self::QueueFull,
            "unknown-command" => Self::UnknownCommand,
            "not-ready" => Self::NotReady,
            "snapshot-invalid" => Self::SnapshotInvalid,
            "request-reused" => Self::RequestReused,
            "observation-stale" => Self::ObservationStale,
            "request-superseded" => Self::RequestSuperseded,
            "owner-invalid" => Self::OwnerInvalid,
            "correlation-invalid" => Self::CorrelationInvalid,
            "reply-oversize" => Self::ReplyOversize,
            "revision-exhausted" => Self::RevisionExhausted,
            "creation-exhausted" => Self::CreationExhausted,
            "lifecycle-unavailable" => Self::LifecycleUnavailable,
            "resume-unavailable" => Self::ResumeUnavailable,
            "resume-proof-failed" => Self::ResumeProofFailed,
            "native-without-capability" => Self::NativeWithoutCapability,
            "arrival-host-mismatch" => Self::ArrivalHostMismatch,
            "detached-capability-false" => Self::DetachedCapabilityFalse,
            _ => CommandRejectKind::parse(kind)
                .map(Self::Command)
                .unwrap_or(Self::Unclassified),
        }
    }
}

/// Closed signal kind the service may emit after a broker call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BrokerSignalKind {
    /// Accepted capture: subscribers re-read the presentation.
    PresentationUpdated,
    /// New queued command: the actuator sends a fresh capture.
    CommandQueued,
}

impl BrokerSignalKind {
    /// Fixed diagnostic/wire token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PresentationUpdated => "presentation-updated",
            Self::CommandQueued => "command-queued",
        }
    }
}

/// One typed wake signal carried by a call summary. `revision` is the exact
/// broker/core number the existing wire signal carries (`rev` for a
/// presentation update, `globalCmd` for a queued command).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BrokerSignal {
    pub kind: BrokerSignalKind,
    pub revision: u64,
}

/// Typed metadata built at one broker decision point. Applicable numeric
/// fields are `None` where the route/outcome carries no such number; no
/// field is guessed from wire text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokerCallSummary {
    /// Route that produced this call.
    pub route: BrokerRoute,
    /// Closed outcome.
    pub outcome: BrokerOutcome,
    /// True only for a byte-identical remembered-source replay (or the
    /// defensive core duplicate path).
    pub replayed: bool,
    /// Closed rejection or terminal-failure reason; `None` on success
    /// outcomes other than terminal command failure.
    pub reason: Option<BrokerReason>,
    /// Exact serving generation minted by the broker/core. One broker-owned
    /// handle is cloned per call; never a per-call string copy.
    pub generation: Arc<str>,
    /// Capture source native-invalidation watermark.
    pub watermark: Option<u64>,
    /// Accepted world state revision.
    pub state_revision: Option<u64>,
    /// Accepted observation sequence.
    pub observation_seq: Option<u64>,
    /// Broker global command sequence for queued/duplicate/take outcomes.
    pub command_seq: Option<u64>,
    /// Wait cursor for wake/lease outcomes.
    pub cursor: Option<u64>,
    /// Signal the existing service layer would emit for this call.
    pub signal: Option<BrokerSignal>,
    /// True only at the retained resume-mint site: this call minted a
    /// resume grant. Set typed at the decision point so the service
    /// layer never re-parses reply bytes to tell a grant from a
    /// lifecycle hint acknowledgement (which shares the outcome).
    pub resume_grant: bool,
}

impl BrokerCallSummary {
    pub(crate) fn new(route: BrokerRoute, outcome: BrokerOutcome, generation: Arc<str>) -> Self {
        Self {
            route,
            outcome,
            replayed: false,
            reason: None,
            generation,
            watermark: None,
            state_revision: None,
            observation_seq: None,
            command_seq: None,
            cursor: None,
            signal: None,
            resume_grant: false,
        }
    }

    pub(crate) fn rejected(route: BrokerRoute, generation: Arc<str>, reason: BrokerReason) -> Self {
        let mut summary = Self::new(route, BrokerOutcome::Rejected, generation);
        summary.reason = Some(reason);
        summary
    }

    pub(crate) fn with_watermark(mut self, watermark: u64) -> Self {
        self.watermark = Some(watermark);
        self
    }

    pub(crate) fn with_observation(mut self, state_revision: u64, observation_seq: u64) -> Self {
        self.state_revision = Some(state_revision);
        self.observation_seq = Some(observation_seq);
        self
    }

    pub(crate) fn with_command_seq(mut self, command_seq: u64) -> Self {
        self.command_seq = Some(command_seq);
        self
    }

    pub(crate) fn with_cursor(mut self, cursor: u64) -> Self {
        self.cursor = Some(cursor);
        self
    }

    pub(crate) fn with_signal(mut self, kind: BrokerSignalKind, revision: u64) -> Self {
        self.signal = Some(BrokerSignal { kind, revision });
        self
    }

    pub(crate) fn replayed(mut self) -> Self {
        self.replayed = true;
        self
    }

    pub(crate) fn resume_grant(mut self) -> Self {
        self.resume_grant = true;
        self
    }
}

/// One broker reply: the unchanged wire bytes plus typed metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokerCall {
    pub body: String,
    pub summary: BrokerCallSummary,
}

impl BrokerCall {
    pub(crate) fn new(body: String, summary: BrokerCallSummary) -> Self {
        Self { body, summary }
    }
}
