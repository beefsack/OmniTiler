//! Strict optional-field and log-level deserialization helpers.

use super::*;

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
pub(super) fn deserialize_optional_strict<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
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
pub(super) struct StrictOption<T>(pub(super) Option<T>);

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

pub(super) fn deserialize_optional_workspace_mode<'de, D>(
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
pub(super) struct StrictWorkspaceOption(pub(super) Option<WorkspaceMode>);

impl<'de> Deserialize<'de> for StrictWorkspaceOption {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserialize_optional_workspace_mode(deserializer).map(StrictWorkspaceOption)
    }
}

pub(super) fn serialize_optional_workspace_mode<S>(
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
