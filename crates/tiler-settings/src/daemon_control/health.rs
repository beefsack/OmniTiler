//! Health snapshot shapes and their map-only deserializer.

use super::*;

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
// Deserialize is hand-written below (map-only, rejects unknown/duplicate fields).
pub struct DaemonHealthSnapshot {
    pub daemon_version: String,
    pub active_log_level: ActiveLogLevel,
    pub active_host_preimages: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compositor_version: Option<String>,
    /// Active startup workspace scope, mirroring the daemon-side
    /// `tiler_core::workspace_scope::WorkspaceMode` tokens.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_optional_workspace_mode"
    )]
    pub workspace_mode: Option<WorkspaceMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compositor_connected: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capture_armed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
