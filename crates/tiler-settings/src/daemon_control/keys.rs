//! Relayed recorded-key shapes and their map-only modifier deserializer.

use super::*;

/// The four typed modifier booleans carried by every relayed key press.
/// Raw OS event flags never leave their transport adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
// Deserialize is hand-written below (map-only, rejects unknown/duplicate fields).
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
