#![forbid(unsafe_code)]

use tiler_settings::daemon_control::{DaemonControlError, DaemonHealthSnapshot, HostHealth};
use tiler_settings::diagnostics::ActiveLogLevel;

use super::TileLoop;
use crate::gaming::{GameBarPackage, GamingMonitor, XboxConfig};
use crate::storage::LedgerStore;

pub(super) fn keyboard_armed(state: &TileLoop) -> bool {
    state.keyboard.takeover
        && state
            .input_bridge
            .as_ref()
            .is_some_and(|bridge| bridge.handle.hook_ready())
}

pub(super) fn health_snapshot(
    state: &TileLoop,
    store: &LedgerStore,
    gaming: Option<&GamingMonitor>,
    active_log_level: ActiveLogLevel,
) -> Result<DaemonHealthSnapshot, DaemonControlError> {
    // Count outstanding system-setting restore authority, not per-window
    // actuation journals or the user's preferred startup configuration.
    let ledger = store
        .committed()
        .map_err(|_| DaemonControlError::Unavailable)?;
    let active_host_preimages =
        u32::from(ledger.is_some_and(|ledger| crate::model::mouse_snap_owned(ledger.mouse_snap)));
    let host = gaming
        .map(GamingMonitor::snapshot)
        .map(|facts| HostHealth::Windows {
            game_bar_registered: match facts.gamebar {
                GameBarPackage::Registered => Some(true),
                GameBarPackage::Absent => Some(false),
                GameBarPackage::Unknown => None,
            },
            gaming_home_app_enabled: match facts.xbox {
                XboxConfig::Enabled => Some(true),
                XboxConfig::Disabled => Some(false),
                XboxConfig::Unknown => None,
            },
        });
    Ok(DaemonHealthSnapshot {
        daemon_version: env!("CARGO_PKG_VERSION").to_owned(),
        active_log_level,
        active_host_preimages,
        compositor_version: None,
        workspace_mode: Some(state.scope_adopted),
        compositor_connected: None,
        capture_armed: Some(keyboard_armed(state)),
        host,
    })
}
