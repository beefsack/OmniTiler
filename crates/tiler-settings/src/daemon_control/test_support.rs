//! Shared fixtures for daemon control unit tests.

use super::*;

pub(super) fn nz32(value: u32) -> NonZeroU32 {
    NonZeroU32::new(value).expect("test id is nonzero")
}

pub(super) fn nz64(value: u64) -> NonZeroU64 {
    NonZeroU64::new(value).expect("test lease is nonzero")
}

pub(super) fn terminated(golden: &str) -> Vec<u8> {
    format!("{golden}\n").into_bytes()
}

pub(super) fn invalid(id: u32) -> ControlDecodeError {
    ControlDecodeError::InvalidArgument(Some(nz32(id)))
}

pub(super) fn modifiers() -> KeyModifiersV1 {
    KeyModifiersV1 {
        super_or_cmd: true,
        ctrl: false,
        alt_or_opt: false,
        shift: false,
    }
}

pub(super) fn sample_health() -> DaemonHealthSnapshot {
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
