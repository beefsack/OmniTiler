//! Core-owned connection, handshake, and settings vocabulary.

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FactName {
    Privileged,
    Managed,
    AcceptsInput,
    ActivationInhibited,
    ToolWindow,
    Owned,
    Transient,
    Modal,
    Resizable,
    Above,
    Below,
    Owner,
    Parent,
    Role,
    AppId,
    Executable,
    ProcessId,
    Class,
    Title,
    ActivationPolicy,
    Layer,
    ShellSurface,
}

impl FactName {
    pub const ALL: [Self; 22] = [
        Self::Privileged,
        Self::Managed,
        Self::AcceptsInput,
        Self::ActivationInhibited,
        Self::ToolWindow,
        Self::Owned,
        Self::Transient,
        Self::Modal,
        Self::Resizable,
        Self::Above,
        Self::Below,
        Self::Owner,
        Self::Parent,
        Self::Role,
        Self::AppId,
        Self::Executable,
        Self::ProcessId,
        Self::Class,
        Self::Title,
        Self::ActivationPolicy,
        Self::Layer,
        Self::ShellSurface,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Privileged => "privileged",
            Self::Managed => "managed",
            Self::AcceptsInput => "acceptsInput",
            Self::ActivationInhibited => "activationInhibited",
            Self::ToolWindow => "toolWindow",
            Self::Owned => "owned",
            Self::Transient => "transient",
            Self::Modal => "modal",
            Self::Resizable => "resizable",
            Self::Above => "above",
            Self::Below => "below",
            Self::Owner => "owner",
            Self::Parent => "parent",
            Self::Role => "role",
            Self::AppId => "appId",
            Self::Executable => "executable",
            Self::ProcessId => "processId",
            Self::Class => "class",
            Self::Title => "title",
            Self::ActivationPolicy => "activationPolicy",
            Self::Layer => "layer",
            Self::ShellSurface => "shellSurface",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == value)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeSelectorScope {
    PerOutput,
    AllOutputs,
    PrimaryOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCapabilities {
    pub host_owned: bool,
    pub equal_count: bool,
    pub shared_native_roster: bool,
    pub birth_clear: bool,
    pub native_selector_scope: NativeSelectorScope,
    pub window_suppression: bool,
    /// Suppression leaves window state untouched:
    /// maximised, fullscreen and minimised windows may hide, hides
    /// confirm on owned host-hidden facts, and the apply rule's focus
    /// clear applies. `true` requires `host_owned: false` and
    /// `window_suppression: true`
    /// ([`Self::state_neutral_suppression_valid`]).
    pub state_neutral_suppression: bool,
    /// Core publishes visibility for every eligible window on every
    /// publication from its home: shown iff
    /// its home is its output's current view. `true` requires
    /// `host_owned: false` and `window_suppression: true`
    /// ([`Self::level_triggered_visibility_valid`]).
    pub level_triggered_visibility: bool,
    pub maximize: bool,
    pub fullscreen: bool,
    pub native_sticky: bool,
    pub above: bool,
    pub warp: bool,
    pub tiled_float_transfer: bool,
    /// Detached fullscreen view grants/evidence are meaningful only on a
    /// host-owned per-output selector (`true` requires both).
    pub detached_fullscreen_view: bool,
    /// Host owns native workspace create/prune (GN4): core adopts
    /// observed additions/prunes truthfully, mints no automatic
    /// trailing spare or native create/remove desire, and refuses an
    /// unbacked trailing select/send instead of minting a logical row.
    /// `true` requires host-owned all-outputs or primary-only selector
    /// scope (see [`Self::native_dynamic_roster_valid`]).
    pub native_dynamic_roster: bool,
    /// Static host fact: the pager lives in OS chrome that never draws over
    /// fullscreen content. It is not a suspension opt-in; `suspendedOutput`
    /// stays unconditional. When true, core retains the suspended output's
    /// logical ring in the pager as ring-only rows: no miniatures and no
    /// focused-workspace flag, with no current row while a detached surface
    /// covers that output's Desktop.
    pub non_overlay_pager: bool,
    /// Host can spend a `clear` focus request (unset the foreground
    /// without naming a window). Defaults `false`; a host declaring it
    /// must be able to act on a clear request or refuse it through the
    /// ordinary feedback lane.
    pub clear_focus: bool,
    /// Host can keep modal dialogs attached to their parent window.
    /// Required; no missing-key default.
    pub attached_modal_dialogs: bool,
    pub unavailable_facts: Vec<FactName>,
}

impl Default for HostCapabilities {
    fn default() -> Self {
        Self {
            host_owned: false,
            equal_count: false,
            shared_native_roster: false,
            birth_clear: false,
            native_selector_scope: NativeSelectorScope::PerOutput,
            window_suppression: false,
            state_neutral_suppression: false,
            level_triggered_visibility: false,
            maximize: false,
            fullscreen: false,
            native_sticky: false,
            above: false,
            warp: false,
            tiled_float_transfer: false,
            detached_fullscreen_view: false,
            native_dynamic_roster: false,
            non_overlay_pager: false,
            clear_focus: false,
            attached_modal_dialogs: false,
            unavailable_facts: Vec::new(),
        }
    }
}

impl HostCapabilities {
    pub(crate) fn host_owned_selector_scope(&self) -> Option<NativeSelectorScope> {
        self.host_owned.then_some(self.native_selector_scope)
    }

    /// Closed detached-view capability invariant: an enabled detached
    /// fullscreen view requires a host-owned per-output selector. Shared by
    /// the typed engine handshake and the wire handshake codec.
    #[must_use]
    pub fn detached_fullscreen_view_valid(&self) -> bool {
        !self.detached_fullscreen_view
            || (self.host_owned && self.native_selector_scope == NativeSelectorScope::PerOutput)
    }

    /// Closed native-dynamic-roster capability invariant (GN4): an
    /// enabled host-owned dynamic roster requires host-owned
    /// all-outputs or primary-only selector scope. Shared by the typed
    /// engine handshake and the wire handshake codec.
    #[must_use]
    pub fn native_dynamic_roster_valid(&self) -> bool {
        !self.native_dynamic_roster
            || (self.host_owned
                && matches!(
                    self.native_selector_scope,
                    NativeSelectorScope::AllOutputs | NativeSelectorScope::PrimaryOnly
                ))
    }

    /// Closed state-neutral-suppression capability invariant: hiding
    /// must leave window state untouched, so an enabled declaration
    /// requires a non-host-owned suppression-capable host. Shared by
    /// the typed engine handshake, the wire handshake codec, and the
    /// GN5 resume declaration gate.
    #[must_use]
    pub fn state_neutral_suppression_valid(&self) -> bool {
        !self.state_neutral_suppression || (!self.host_owned && self.window_suppression)
    }

    /// Closed level-triggered-visibility capability invariant: core
    /// owns publication of every eligible window's visibility from its
    /// home, so an enabled declaration requires a non-host-owned
    /// suppression-capable host. Shared by the typed engine handshake,
    /// the wire handshake codec, and the GN5 resume declaration gate.
    #[must_use]
    pub fn level_triggered_visibility_valid(&self) -> bool {
        !self.level_triggered_visibility || (!self.host_owned && self.window_suppression)
    }

    /// Test/support helper: default capabilities for a connection with no
    /// native identity producers. Declares `executable` and `processId`
    /// unavailable so a null [`ApplicationIdentity`] stays support-consistent
    /// with the strict handshake gate.
    #[doc(hidden)]
    #[must_use]
    pub fn without_native_identity() -> Self {
        Self {
            unavailable_facts: vec![FactName::Executable, FactName::ProcessId],
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplicationIdentity {
    pub app_id: Option<String>,
    pub executable: Option<String>,
    pub process_id: Option<String>,
}

impl ApplicationIdentity {
    /// Own-identity support consistency (mirrors the strict handshake gate):
    /// declaring `executable`/`processId` unavailable requires the matching
    /// own value to be null; support requires it non-null. `appId` carries
    /// no unavailable coupling. Process identity is never inferred from
    /// executable/appId/class or metadata spelling.
    #[must_use]
    pub fn support_consistent(&self, unavailable: &[FactName]) -> bool {
        (unavailable.contains(&FactName::Executable) == self.executable.is_none())
            && (unavailable.contains(&FactName::ProcessId) == self.process_id.is_none())
    }

    /// Grammar gate for carried own identity text. This is the single source
    /// the strict wire codec calls: `appId`/`executable` accept any
    /// non-empty text within the metadata bound without NUL, while
    /// `processId` lives in the opaque Id namespace minus the window-only
    /// [`ABSENT_PROCESS_ID`] token. Nulls carry no text and always pass;
    /// support coupling stays in [`Self::support_consistent`].
    #[must_use]
    pub fn grammar_valid(&self) -> bool {
        self.app_id.as_deref().is_none_or(valid_identity_text)
            && self.executable.as_deref().is_none_or(valid_identity_text)
            && self
                .process_id
                .as_deref()
                .is_none_or(valid_own_process_identity_text)
    }
}

/// Carried `appId`/`executable` text grammar shared with the wire codec:
/// non-empty, within the metadata bound, and NUL-free.
#[must_use]
pub fn valid_identity_text(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= crate::world_report::MAX_METADATA_TEXT_BYTES
        && !value.contains('\0')
}

/// Carried window `processId` grammar shared with the wire codec: the
/// existing opaque Id namespace, unchanged (the reserved
/// [`ABSENT_PROCESS_ID`] token is already an opaque Id), never a JSON
/// number on the wire and never inferred from executable/appId/class.
#[must_use]
pub fn valid_process_identity_text(value: &str) -> bool {
    crate::bounds::is_opaque_id(value)
}

/// Window-only process identity token for a native PID known to be absent
/// or incomparable (for example a sandboxed client). It is not a process
/// identity: it never equals a valid own identity, so a window carrying it
/// is known-not-own and neither excludes nor holds by itself. A supported
/// but merely unreadable PID remains null and holds; declaring
/// `ProcessId` unavailable still requires the null.
pub const ABSENT_PROCESS_ID: &str = "pid-absent";

/// Carried own `processId` grammar shared with the wire codec: the opaque
/// Id namespace minus the window-only [`ABSENT_PROCESS_ID`] token. Own
/// identity can never be known-absent.
#[must_use]
pub fn valid_own_process_identity_text(value: &str) -> bool {
    value != ABSENT_PROCESS_ID && valid_process_identity_text(value)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtocolKind {
    Malformed,
    Oversized,
    SnapshotInvalid,
    UnknownField,
    UnknownValue,
    UnsupportedVersion,
    OwnerInvalid,
    CorrelationInvalid,
    GenerationMismatch,
    ObservationStale,
    RequestSuperseded,
    RequestReused,
    ReplyOversize,
    RevisionExhausted,
    CreationExhausted,
}

impl ProtocolKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Malformed => "malformed",
            Self::Oversized => "oversized",
            Self::SnapshotInvalid => "snapshot-invalid",
            Self::UnknownField => "unknown-field",
            Self::UnknownValue => "unknown-value",
            Self::UnsupportedVersion => "unsupported-version",
            Self::OwnerInvalid => "owner-invalid",
            Self::CorrelationInvalid => "correlation-invalid",
            Self::GenerationMismatch => "generation-mismatch",
            Self::ObservationStale => "observation-stale",
            Self::RequestSuperseded => "request-superseded",
            Self::RequestReused => "request-reused",
            Self::ReplyOversize => "reply-oversize",
            Self::RevisionExhausted => "revision-exhausted",
            Self::CreationExhausted => "creation-exhausted",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakeRequest {
    pub adapter: String,
    pub request: String,
    pub application_identity: ApplicationIdentity,
    pub capabilities: HostCapabilities,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakeReply {
    pub adapter: String,
    pub request: String,
    pub generation: Option<String>,
    pub ready: bool,
    pub kind: Option<ProtocolKind>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RawSettingValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Self>),
    Object(Vec<(String, Self)>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct SettingsRequest {
    pub adapter: String,
    pub generation: String,
    pub request: String,
    pub revision: u64,
    pub values: Vec<(String, RawSettingValue)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsStatus {
    Accepted,
    Stale,
    RevisionReused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsDiagnosticKind {
    Missing,
    UnknownField,
    WrongType,
    OutOfRange,
    UnknownValue,
    RestartRequired,
    UnsupportedMode,
    UnsupportedCapability,
}

impl SettingsDiagnosticKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::UnknownField => "unknown-field",
            Self::WrongType => "wrong-type",
            Self::OutOfRange => "out-of-range",
            Self::UnknownValue => "unknown-value",
            Self::RestartRequired => "restart-required",
            Self::UnsupportedMode => "unsupported-mode",
            Self::UnsupportedCapability => "unsupported-capability",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsDiagnostic {
    pub key: String,
    pub kind: SettingsDiagnosticKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsReply {
    pub adapter: String,
    pub generation: String,
    pub request: String,
    pub revision: u64,
    pub status: SettingsStatus,
    pub diagnostics: Vec<SettingsDiagnostic>,
}
