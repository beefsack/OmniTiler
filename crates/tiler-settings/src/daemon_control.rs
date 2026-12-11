//! Shared daemon control-plane contract and v1 JSON-lines codec.
//!
//! The eight logical operations mirror the Linux `com.omnitiler.Planner1`
//! methods and are carried on Windows/macOS as one UTF-8 JSON object per
//! LF-terminated line ([`MAX_CONTROL_LINE_BYTES`] payload bytes at most,
//! excluding LF). See `docs/porting/settings-control-plane.md`. There are no
//! native clients or D-Bus bindings here: transport adapters own peer
//! identity, connection handling, and routing replies/errors/events.
//!
//! Wire parsing is one strict, internally tagged `serde` enum per frame
//! kind, with `deny_unknown_fields`; there is no `serde_json::Value`
//! pre-parse, no flattening, and no untagged fallback, so duplicate fields
//! are rejected by the typed shapes themselves. A minimal envelope probe
//! runs only after a typed parse has already failed, and only decides
//! whether the line is `invalid-argument` (echo the carried id), an
//! unsupported version, or a line that must close the connection.

use std::error::Error as StdError;
use std::fmt;
use std::marker::PhantomData;
use std::num::{NonZeroU32, NonZeroU64};

use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, MapAccess, Visitor},
};
use tiler_core::workspace_scope::{WorkspaceMode, mode_token};

use crate::diagnostics::ActiveLogLevel;

/// Wire protocol version carried by every frame.
pub const CONTROL_PROTOCOL_VERSION: u32 = 1;

/// Maximum payload bytes in one LF-terminated line, excluding the LF.
pub const MAX_CONTROL_LINE_BYTES: usize = 4 * 1024 * 1024;

/// Smallest accepted capture-pause TTL.
pub const MIN_CAPTURE_PAUSE_TTL_MS: u32 = 1;

/// Largest accepted capture-pause TTL.
pub const MAX_CAPTURE_PAUSE_TTL_MS: u32 = 10_000;

/// Deserialize the diagnostics log level for the wire. The type already
/// serializes as `info`/`debug`; only those two tokens are valid here, so
/// the broader `tiler_log::Level` vocabulary is not reused on the wire.
impl<'de> Deserialize<'de> for ActiveLogLevel {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct LevelVisitor;

        impl<'de> Visitor<'de> for LevelVisitor {
            type Value = ActiveLogLevel;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("`info` or `debug`")
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                match value {
                    "info" => Ok(ActiveLogLevel::Info),
                    "debug" => Ok(ActiveLogLevel::Debug),
                    _ => Err(E::custom(
                        "unknown daemon log level; expected `info` or `debug`",
                    )),
                }
            }
        }

        deserializer.deserialize_str(LevelVisitor)
    }
}

/// Strict optional: an absent field is `None`, a present null is an error,
/// and a present value is decoded as `T`. Producers omit unavailable values.
fn deserialize_optional_strict<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    struct OptionalVisitor<T>(PhantomData<T>);

    impl<'de, T> Visitor<'de> for OptionalVisitor<T>
    where
        T: Deserialize<'de>,
    {
        type Value = Option<T>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an optional value; omit the field when unavailable")
        }

        fn visit_none<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Err(E::custom(
                "null is not allowed; omit the field when unavailable",
            ))
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E>
        where
            E: de::Error,
        {
            Err(E::custom(
                "null is not allowed; omit the field when unavailable",
            ))
        }

        fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
        where
            D: Deserializer<'de>,
        {
            T::deserialize(deserializer).map(Some)
        }
    }

    deserializer.deserialize_option(OptionalVisitor(PhantomData))
}

/// `Option<T>` decoded through [`deserialize_optional_strict`], for use as a
/// `MapAccess::next_value` type in manual visitors.
struct StrictOption<T>(Option<T>);

impl<'de, T> Deserialize<'de> for StrictOption<T>
where
    T: Deserialize<'de>,
{
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserialize_optional_strict(deserializer).map(StrictOption)
    }
}

fn deserialize_optional_workspace_mode<'de, D>(
    deserializer: D,
) -> Result<Option<WorkspaceMode>, D::Error>
where
    D: Deserializer<'de>,
{
    let token = deserialize_optional_strict::<D, String>(deserializer)?;
    match token.as_deref() {
        None => Ok(None),
        Some("per-output-local") => Ok(Some(WorkspaceMode::PerOutputLocal)),
        Some("global-unique") => Ok(Some(WorkspaceMode::GlobalUnique)),
        Some("shared") => Ok(Some(WorkspaceMode::Shared)),
        Some(_) => Err(de::Error::custom("unknown workspace_mode")),
    }
}

/// `Option<WorkspaceMode>` decoded strictly, for manual visitors.
struct StrictWorkspaceOption(Option<WorkspaceMode>);

impl<'de> Deserialize<'de> for StrictWorkspaceOption {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserialize_optional_workspace_mode(deserializer).map(StrictWorkspaceOption)
    }
}

fn serialize_optional_workspace_mode<S>(
    mode: &Option<WorkspaceMode>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match mode {
        Some(mode) => serializer.serialize_str(mode_token(*mode)),
        None => serializer.serialize_none(),
    }
}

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

/// Host-specific optional health flags, tagged by `platform`. Every flag is
/// omitted (never null) when unavailable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "platform", deny_unknown_fields)]
pub enum HostHealth {
    #[serde(rename = "linux-kde")]
    LinuxKde {
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_strict"
        )]
        effect_abi_compatible: Option<bool>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_strict"
        )]
        per_output_virtual_desktops: Option<bool>,
    },
    #[serde(rename = "linux-gnome")]
    LinuxGnome {
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_strict"
        )]
        workspaces_only_on_primary: Option<bool>,
    },
    #[serde(rename = "windows")]
    Windows {
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_strict"
        )]
        game_bar_registered: Option<bool>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_strict"
        )]
        gaming_home_app_enabled: Option<bool>,
    },
    #[serde(rename = "macos")]
    Macos {
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_strict"
        )]
        accessibility_trusted: Option<bool>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_strict"
        )]
        displays_have_separate_spaces: Option<bool>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_strict"
        )]
        mru_spaces: Option<bool>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_strict"
        )]
        stage_manager: Option<bool>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_strict"
        )]
        native_spaces_available: Option<bool>,
    },
}

/// One health snapshot from a reachable daemon. There is deliberately no
/// `running` field: reachability is proven by the call succeeding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DaemonHealthSnapshot {
    pub daemon_version: String,
    pub active_log_level: ActiveLogLevel,
    pub active_host_preimages: u32,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_strict"
    )]
    pub compositor_version: Option<String>,
    /// Active startup workspace scope, mirroring the daemon-side
    /// `tiler_core::workspace_scope::WorkspaceMode` tokens.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_workspace_mode",
        serialize_with = "serialize_optional_workspace_mode"
    )]
    pub workspace_mode: Option<WorkspaceMode>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_strict"
    )]
    pub compositor_connected: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_strict"
    )]
    pub capture_armed: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_strict"
    )]
    pub host: Option<HostHealth>,
}

// Manual map-only deserialization: a derived struct visitor also accepts
// positional sequences, which the object-per-line contract forbids for
// every nested shape. Only `visit_map` is implemented, with duplicate and
// unknown fields rejected.
impl<'de> Deserialize<'de> for DaemonHealthSnapshot {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        enum Field {
            DaemonVersion,
            ActiveLogLevel,
            ActiveHostPreimages,
            CompositorVersion,
            WorkspaceMode,
            CompositorConnected,
            CaptureArmed,
            Host,
        }

        impl<'de> Deserialize<'de> for Field {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                struct FieldVisitor;

                impl<'de> Visitor<'de> for FieldVisitor {
                    type Value = Field;

                    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                        formatter.write_str("field identifier")
                    }

                    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
                    where
                        E: de::Error,
                    {
                        match value {
                            "daemon_version" => Ok(Field::DaemonVersion),
                            "active_log_level" => Ok(Field::ActiveLogLevel),
                            "active_host_preimages" => Ok(Field::ActiveHostPreimages),
                            "compositor_version" => Ok(Field::CompositorVersion),
                            "workspace_mode" => Ok(Field::WorkspaceMode),
                            "compositor_connected" => Ok(Field::CompositorConnected),
                            "capture_armed" => Ok(Field::CaptureArmed),
                            "host" => Ok(Field::Host),
                            _ => Err(de::Error::unknown_field(
                                value,
                                &[
                                    "daemon_version",
                                    "active_log_level",
                                    "active_host_preimages",
                                    "compositor_version",
                                    "workspace_mode",
                                    "compositor_connected",
                                    "capture_armed",
                                    "host",
                                ],
                            )),
                        }
                    }

                    fn visit_bytes<E>(self, value: &[u8]) -> Result<Self::Value, E>
                    where
                        E: de::Error,
                    {
                        match std::str::from_utf8(value) {
                            Ok(value) => self.visit_str(value),
                            Err(_) => Err(de::Error::invalid_value(
                                de::Unexpected::Bytes(value),
                                &self,
                            )),
                        }
                    }
                }

                deserializer.deserialize_identifier(FieldVisitor)
            }
        }

        struct HealthVisitor;

        impl<'de> Visitor<'de> for HealthVisitor {
            type Value = DaemonHealthSnapshot;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("struct DaemonHealthSnapshot")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut daemon_version: Option<String> = None;
                let mut active_log_level: Option<ActiveLogLevel> = None;
                let mut active_host_preimages: Option<u32> = None;
                let mut compositor_version: Option<Option<String>> = None;
                let mut workspace_mode: Option<Option<WorkspaceMode>> = None;
                let mut compositor_connected: Option<Option<bool>> = None;
                let mut capture_armed: Option<Option<bool>> = None;
                let mut host: Option<Option<HostHealth>> = None;

                while let Some(field) = map.next_key::<Field>()? {
                    match field {
                        Field::DaemonVersion => {
                            if daemon_version.is_some() {
                                return Err(de::Error::duplicate_field("daemon_version"));
                            }
                            daemon_version = Some(map.next_value()?);
                        }
                        Field::ActiveLogLevel => {
                            if active_log_level.is_some() {
                                return Err(de::Error::duplicate_field("active_log_level"));
                            }
                            active_log_level = Some(map.next_value()?);
                        }
                        Field::ActiveHostPreimages => {
                            if active_host_preimages.is_some() {
                                return Err(de::Error::duplicate_field("active_host_preimages"));
                            }
                            active_host_preimages = Some(map.next_value()?);
                        }
                        Field::CompositorVersion => {
                            if compositor_version.is_some() {
                                return Err(de::Error::duplicate_field("compositor_version"));
                            }
                            compositor_version = Some(map.next_value::<StrictOption<String>>()?.0);
                        }
                        Field::WorkspaceMode => {
                            if workspace_mode.is_some() {
                                return Err(de::Error::duplicate_field("workspace_mode"));
                            }
                            workspace_mode = Some(map.next_value::<StrictWorkspaceOption>()?.0);
                        }
                        Field::CompositorConnected => {
                            if compositor_connected.is_some() {
                                return Err(de::Error::duplicate_field("compositor_connected"));
                            }
                            compositor_connected = Some(map.next_value::<StrictOption<bool>>()?.0);
                        }
                        Field::CaptureArmed => {
                            if capture_armed.is_some() {
                                return Err(de::Error::duplicate_field("capture_armed"));
                            }
                            capture_armed = Some(map.next_value::<StrictOption<bool>>()?.0);
                        }
                        Field::Host => {
                            if host.is_some() {
                                return Err(de::Error::duplicate_field("host"));
                            }
                            host = Some(map.next_value::<StrictOption<HostHealth>>()?.0);
                        }
                    }
                }

                Ok(DaemonHealthSnapshot {
                    daemon_version: daemon_version
                        .ok_or_else(|| de::Error::missing_field("daemon_version"))?,
                    active_log_level: active_log_level
                        .ok_or_else(|| de::Error::missing_field("active_log_level"))?,
                    active_host_preimages: active_host_preimages
                        .ok_or_else(|| de::Error::missing_field("active_host_preimages"))?,
                    compositor_version: compositor_version.unwrap_or(None),
                    workspace_mode: workspace_mode.unwrap_or(None),
                    compositor_connected: compositor_connected.unwrap_or(None),
                    capture_armed: capture_armed.unwrap_or(None),
                    host: host.unwrap_or(None),
                })
            }
        }

        deserializer.deserialize_map(HealthVisitor)
    }
}

/// The four typed modifier booleans carried by every relayed key press.
/// Raw OS event flags never leave their transport adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct KeyModifiersV1 {
    pub super_or_cmd: bool,
    pub ctrl: bool,
    pub alt_or_opt: bool,
    pub shift: bool,
}

// Map-only deserialization, as for [`DaemonHealthSnapshot`]: a positional
// JSON array must never decode as a modifier set.
impl<'de> Deserialize<'de> for KeyModifiersV1 {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        enum Field {
            SuperOrCmd,
            Ctrl,
            AltOrOpt,
            Shift,
        }

        impl<'de> Deserialize<'de> for Field {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: Deserializer<'de>,
            {
                struct FieldVisitor;

                impl<'de> Visitor<'de> for FieldVisitor {
                    type Value = Field;

                    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                        formatter.write_str("field identifier")
                    }

                    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
                    where
                        E: de::Error,
                    {
                        match value {
                            "super_or_cmd" => Ok(Field::SuperOrCmd),
                            "ctrl" => Ok(Field::Ctrl),
                            "alt_or_opt" => Ok(Field::AltOrOpt),
                            "shift" => Ok(Field::Shift),
                            _ => Err(de::Error::unknown_field(
                                value,
                                &["super_or_cmd", "ctrl", "alt_or_opt", "shift"],
                            )),
                        }
                    }

                    fn visit_bytes<E>(self, value: &[u8]) -> Result<Self::Value, E>
                    where
                        E: de::Error,
                    {
                        match std::str::from_utf8(value) {
                            Ok(value) => self.visit_str(value),
                            Err(_) => Err(de::Error::invalid_value(
                                de::Unexpected::Bytes(value),
                                &self,
                            )),
                        }
                    }
                }

                deserializer.deserialize_identifier(FieldVisitor)
            }
        }

        struct ModifiersVisitor;

        impl<'de> Visitor<'de> for ModifiersVisitor {
            type Value = KeyModifiersV1;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("struct KeyModifiersV1")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let mut super_or_cmd: Option<bool> = None;
                let mut ctrl: Option<bool> = None;
                let mut alt_or_opt: Option<bool> = None;
                let mut shift: Option<bool> = None;

                while let Some(field) = map.next_key::<Field>()? {
                    match field {
                        Field::SuperOrCmd => {
                            if super_or_cmd.is_some() {
                                return Err(de::Error::duplicate_field("super_or_cmd"));
                            }
                            super_or_cmd = Some(map.next_value()?);
                        }
                        Field::Ctrl => {
                            if ctrl.is_some() {
                                return Err(de::Error::duplicate_field("ctrl"));
                            }
                            ctrl = Some(map.next_value()?);
                        }
                        Field::AltOrOpt => {
                            if alt_or_opt.is_some() {
                                return Err(de::Error::duplicate_field("alt_or_opt"));
                            }
                            alt_or_opt = Some(map.next_value()?);
                        }
                        Field::Shift => {
                            if shift.is_some() {
                                return Err(de::Error::duplicate_field("shift"));
                            }
                            shift = Some(map.next_value()?);
                        }
                    }
                }

                Ok(KeyModifiersV1 {
                    super_or_cmd: super_or_cmd
                        .ok_or_else(|| de::Error::missing_field("super_or_cmd"))?,
                    ctrl: ctrl.ok_or_else(|| de::Error::missing_field("ctrl"))?,
                    alt_or_opt: alt_or_opt.ok_or_else(|| de::Error::missing_field("alt_or_opt"))?,
                    shift: shift.ok_or_else(|| de::Error::missing_field("shift"))?,
                })
            }
        }

        deserializer.deserialize_map(ModifiersVisitor)
    }
}

/// One relayed key press, tagged by `source`. `base_char` is one Unicode
/// scalar, omitted for absent/dead keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", deny_unknown_fields)]
pub enum RecordedKeyV1 {
    #[serde(rename = "windows")]
    Windows {
        scan_code: u32,
        vk_code: u32,
        extended: bool,
        modifiers: KeyModifiersV1,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_strict"
        )]
        base_char: Option<char>,
    },
    #[serde(rename = "macos")]
    Macos {
        cg_keycode: u16,
        modifiers: KeyModifiersV1,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_strict"
        )]
        base_char: Option<char>,
    },
}

/// A `recorded-key` event: one key press for one active relayed lease.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedKeyEventV1 {
    pub lease_id: NonZeroU64,
    pub key: RecordedKeyV1,
}

impl RecordedKeyEventV1 {
    /// Whether this event belongs to `lease_id` on this connection.
    #[must_use]
    pub const fn is_for_lease(&self, lease_id: NonZeroU64) -> bool {
        self.lease_id.get() == lease_id.get()
    }
}

/// Unsolicited control events. Events carry no request id; the lease id is
/// their correlation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlEventV1 {
    RecordedKey(RecordedKeyEventV1),
}

impl ControlEventV1 {
    /// The lease this event is scoped to.
    #[must_use]
    pub const fn lease_id(&self) -> NonZeroU64 {
        match self {
            Self::RecordedKey(event) => event.lease_id,
        }
    }
}

/// Accepts an event only for the named active lease on this connection.
pub fn validate_event_for_lease(
    event: &ControlEventV1,
    active_lease_id: NonZeroU64,
) -> Result<(), DaemonControlError> {
    if event.lease_id() == active_lease_id {
        Ok(())
    } else {
        Err(DaemonControlError::ProtocolMismatch)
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

/// Shared control client over the eight logical operations.
///
/// Implementations are transport adapters: Linux maps onto the named
/// `Planner1` D-Bus methods (where `notify_settings_changed` reports
/// [`DaemonControlError::UnsupportedOperation`] and recorded keys are
/// delivered directly, never relayed); Windows/macOS speak the JSON-lines
/// codec in this module. Relayed recorded-key events arrive out of band
/// from these request/reply calls and are correlated by
/// [`validate_event_for_lease`].
pub trait DaemonControlClient: Send + Sync {
    fn get_health_snapshot(&self) -> Result<DaemonHealthSnapshot, DaemonControlError>;
    fn notify_settings_changed(&self, revision: u64) -> Result<(), DaemonControlError>;
    fn begin_capture_pause(
        &self,
        client_pid: u32,
        lease_id: NonZeroU64,
        ttl_ms: u32,
    ) -> Result<CapturePauseMode, DaemonControlError>;
    fn renew_capture_pause(
        &self,
        lease_id: NonZeroU64,
        ttl_ms: u32,
    ) -> Result<(), DaemonControlError>;
    fn end_capture_pause(&self, lease_id: NonZeroU64) -> Result<(), DaemonControlError>;
    fn set_log_level(&self, level: ActiveLogLevel) -> Result<ActiveLogLevel, DaemonControlError>;
    /// The same v1 sanitized JSON text the Linux D-Bus method returns.
    fn get_sanitized_world_summary(&self) -> Result<String, DaemonControlError>;
    /// GNOME only; preserving later user edits is not an error.
    fn restore_shortcut_preimage(&self) -> Result<(), DaemonControlError>;
}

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

// ---------------------------------------------------------------------------
// Wire shapes: one strict internally tagged enum per frame kind. Fields are
// declared once per operation; `version`/`id` are plain integers here so
// classification can distinguish unsupported-version, invalid id, and
// invalid argument instead of collapsing them into a parse error.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "request", rename_all = "kebab-case", deny_unknown_fields)]
enum RequestWireV1 {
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
enum ReplyWireV1<H, S> {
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
enum ErrorWireV1 {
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
enum EventWireV1<K> {
    #[serde(rename = "recorded-key")]
    RecordedKey { version: u32, lease_id: u64, key: K },
}

/// Minimal envelope. Unknown fields are ignored here on purpose: this probe
/// is never trusted payload, it only classifies a line whose typed parse
/// already failed. Duplicate `version`/`id` still fail, because the derive
/// sees each known key twice.
#[derive(Debug, Deserialize)]
struct FrameEnvelopeWire {
    version: u64,
    id: u64,
}

/// Event counterpart of [`FrameEnvelopeWire`]; field presence is the
/// signal (duplicate `version`/`lease_id` fails the parse).
#[derive(Debug, Deserialize)]
#[allow(dead_code)]
struct EventEnvelopeWire {
    version: u64,
    lease_id: u64,
}

/// One LF-terminated line: the LF is required (unterminated input closes),
/// no LF may appear inside the payload, the payload is at most
/// [`MAX_CONTROL_LINE_BYTES`], valid UTF-8, and a JSON object — a positional
/// array never decodes as a frame.
fn line_text(line: &[u8]) -> Result<&str, ControlDecodeError> {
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
fn classify_envelope(version: u64, id: u64) -> Result<NonZeroU32, ControlDecodeError> {
    let valid_id = u32::try_from(id).ok().and_then(NonZeroU32::new);
    if version != u64::from(CONTROL_PROTOCOL_VERSION) {
        return Err(match valid_id {
            Some(id) => ControlDecodeError::UnsupportedVersion(Some(id)),
            None => ControlDecodeError::Close,
        });
    }
    valid_id.ok_or(ControlDecodeError::Close)
}

fn fallback_envelope_error(text: &str) -> ControlDecodeError {
    match serde_json::from_str::<FrameEnvelopeWire>(text) {
        Ok(envelope) => match classify_envelope(envelope.version, envelope.id) {
            Ok(id) => ControlDecodeError::InvalidArgument(Some(id)),
            Err(error) => error,
        },
        Err(_) => ControlDecodeError::Close,
    }
}

fn fallback_event_envelope_error(text: &str) -> ControlDecodeError {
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

fn nonzero_lease(id: NonZeroU32, lease_id: u64) -> Result<NonZeroU64, ControlDecodeError> {
    NonZeroU64::new(lease_id).ok_or(ControlDecodeError::InvalidArgument(Some(id)))
}

fn checked_ttl(id: NonZeroU32, ttl_ms: u32) -> Result<u32, ControlDecodeError> {
    validate_capture_pause_ttl(ttl_ms)
        .map(|()| ttl_ms)
        .map_err(|_| ControlDecodeError::InvalidArgument(Some(id)))
}

/// Encodes a wire shape as one LF-terminated line. An encoded frame over
/// the line limit (in practice only an oversized world summary or health
/// value) is `unavailable`, never a partial frame.
fn encode_wire_line<T>(wire: &T) -> Result<String, DaemonControlError>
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
enum FrameKind {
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
fn top_level_frame_kind(text: &str) -> Option<FrameKind> {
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

    fn nz32(value: u32) -> NonZeroU32 {
        NonZeroU32::new(value).expect("test id is nonzero")
    }

    fn nz64(value: u64) -> NonZeroU64 {
        NonZeroU64::new(value).expect("test lease is nonzero")
    }

    fn terminated(golden: &str) -> Vec<u8> {
        format!("{golden}\n").into_bytes()
    }

    fn invalid(id: u32) -> ControlDecodeError {
        ControlDecodeError::InvalidArgument(Some(nz32(id)))
    }

    fn modifiers() -> KeyModifiersV1 {
        KeyModifiersV1 {
            super_or_cmd: true,
            ctrl: false,
            alt_or_opt: false,
            shift: false,
        }
    }

    fn sample_health() -> DaemonHealthSnapshot {
        DaemonHealthSnapshot {
            daemon_version: "0.1.0".to_string(),
            active_log_level: ActiveLogLevel::Info,
            active_host_preimages: 2,
            compositor_version: Some("6.0".to_string()),
            workspace_mode: Some(WorkspaceMode::Shared),
            compositor_connected: Some(true),
            capture_armed: Some(false),
            host: Some(HostHealth::Windows {
                game_bar_registered: Some(true),
                gaming_home_app_enabled: None,
            }),
        }
    }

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
    fn health_omits_absent_optionals_and_host_platforms_round_trip() {
        let minimal = DaemonHealthSnapshot {
            daemon_version: "0.1.0".to_string(),
            active_log_level: ActiveLogLevel::Debug,
            active_host_preimages: 0,
            compositor_version: None,
            workspace_mode: None,
            compositor_connected: None,
            capture_armed: None,
            host: None,
        };
        let text = serde_json::to_string(&minimal).expect("serialize health");
        assert_eq!(
            text,
            r#"{"daemon_version":"0.1.0","active_log_level":"debug","active_host_preimages":0}"#
        );
        assert!(!text.contains("running"));
        assert_eq!(
            serde_json::from_str::<DaemonHealthSnapshot>(&text).expect("health round trip"),
            minimal
        );

        for (host, token) in [
            (
                HostHealth::LinuxKde {
                    effect_abi_compatible: Some(true),
                    per_output_virtual_desktops: None,
                },
                "linux-kde",
            ),
            (
                HostHealth::LinuxGnome {
                    workspaces_only_on_primary: Some(false),
                },
                "linux-gnome",
            ),
            (
                HostHealth::Windows {
                    game_bar_registered: None,
                    gaming_home_app_enabled: Some(false),
                },
                "windows",
            ),
            (
                HostHealth::Macos {
                    accessibility_trusted: Some(true),
                    displays_have_separate_spaces: None,
                    mru_spaces: Some(true),
                    stage_manager: None,
                    native_spaces_available: Some(false),
                },
                "macos",
            ),
        ] {
            let mut health = minimal.clone();
            health.host = Some(host);
            let text = serde_json::to_string(&health).expect("serialize host health");
            assert!(
                text.contains(&format!(r#""platform":"{token}""#)),
                "platform token in {text}"
            );
            assert_eq!(
                serde_json::from_str::<DaemonHealthSnapshot>(&text)
                    .expect("host health round trip"),
                health
            );
        }

        for (mode, token) in [
            (WorkspaceMode::PerOutputLocal, "per-output-local"),
            (WorkspaceMode::GlobalUnique, "global-unique"),
            (WorkspaceMode::Shared, "shared"),
        ] {
            let mut health = minimal.clone();
            health.workspace_mode = Some(mode);
            let text = serde_json::to_string(&health).expect("serialize workspace mode");
            assert!(text.contains(&format!(r#""workspace_mode":"{token}""#)));
            assert_eq!(
                serde_json::from_str::<DaemonHealthSnapshot>(&text)
                    .expect("workspace mode round trip"),
                health
            );
        }
    }

    #[test]
    fn health_rejects_unknown_null_and_unknown_workspace_mode() {
        assert!(
            serde_json::from_str::<DaemonHealthSnapshot>(
                r#"{"daemon_version":"0.1.0","active_log_level":"info","active_host_preimages":0,"running":true}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<DaemonHealthSnapshot>(
                r#"{"daemon_version":"0.1.0","active_log_level":"info","active_host_preimages":0,"compositor_version":null}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<DaemonHealthSnapshot>(
                r#"{"daemon_version":"0.1.0","active_log_level":"info","active_host_preimages":0,"workspace_mode":"host-owned"}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<DaemonHealthSnapshot>(
                r#"{"daemon_version":"0.1.0","active_log_level":"trace","active_host_preimages":0}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<DaemonHealthSnapshot>(
                r#"{"daemon_version":"0.1.0","active_log_level":"info","active_host_preimages":0,"host":{"platform":"windows","game_bar_registered":true,"surprise":true}}"#
            )
            .is_err(),
            "unknown host fields are rejected"
        );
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

    #[test]
    fn trait_is_usable_as_dyn_client() {
        struct Stub;
        impl DaemonControlClient for Stub {
            fn get_health_snapshot(&self) -> Result<DaemonHealthSnapshot, DaemonControlError> {
                Ok(sample_health())
            }
            fn notify_settings_changed(&self, _revision: u64) -> Result<(), DaemonControlError> {
                Err(DaemonControlError::UnsupportedOperation)
            }
            fn begin_capture_pause(
                &self,
                _client_pid: u32,
                _lease_id: NonZeroU64,
                ttl_ms: u32,
            ) -> Result<CapturePauseMode, DaemonControlError> {
                validate_capture_pause_ttl(ttl_ms)?;
                Ok(CapturePauseMode::Relayed)
            }
            fn renew_capture_pause(
                &self,
                _lease_id: NonZeroU64,
                ttl_ms: u32,
            ) -> Result<(), DaemonControlError> {
                validate_capture_pause_ttl(ttl_ms)
            }
            fn end_capture_pause(&self, _lease_id: NonZeroU64) -> Result<(), DaemonControlError> {
                Ok(())
            }
            fn set_log_level(
                &self,
                level: ActiveLogLevel,
            ) -> Result<ActiveLogLevel, DaemonControlError> {
                Ok(level)
            }
            fn get_sanitized_world_summary(&self) -> Result<String, DaemonControlError> {
                Ok("{}".to_string())
            }
            fn restore_shortcut_preimage(&self) -> Result<(), DaemonControlError> {
                Err(DaemonControlError::UnsupportedOperation)
            }
        }
        let client: Box<dyn DaemonControlClient> = Box::new(Stub);
        assert_eq!(
            client
                .begin_capture_pause(1, nz64(7), 5_000)
                .expect("stub begin"),
            CapturePauseMode::Relayed
        );
        assert_eq!(
            client.begin_capture_pause(1, nz64(7), 0),
            Err(DaemonControlError::InvalidArgument)
        );
        assert_eq!(
            client.notify_settings_changed(1),
            Err(DaemonControlError::UnsupportedOperation)
        );
    }
}
