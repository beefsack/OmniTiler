#![forbid(unsafe_code)]
//! Read-only Windows inputs for `omnitiler diagnostics`. Local logs remain
//! exportable without an owner, a valid settings file, or a configured UI.

use std::io::{self, Write as _};

use tiler_settings::daemon_control::DaemonControlClient;
use tiler_settings::diagnostics::{
    self as export, BuildProfile, DisplayInfo, ExportMetadata, ExportRequest, Platform,
    ScrubIdentity,
    cli::{Options, Report, destination},
};

pub fn run(options: Options) -> Result<(), String> {
    let client = crate::daemon_control_pipe::PipeDaemonControlClient::connect_default().ok();
    let health = client
        .as_ref()
        .and_then(|client| client.get_health_snapshot().ok());
    let world = client
        .as_ref()
        .and_then(|client| client.get_sanitized_world_summary().ok())
        .and_then(|summary| serde_json::from_str(&summary).ok());
    let exported_at = time::OffsetDateTime::now_utc();
    let path = destination(
        options.out.as_deref(),
        &export::archive_file_name(exported_at),
    )?;
    let request = ExportRequest {
        exported_at,
        metadata: ExportMetadata {
            omnitiler_version: env!("CARGO_PKG_VERSION").to_owned(),
            git_commit: option_env!("OMNITILER_SOURCE_REV")
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            build_profile: if cfg!(debug_assertions) {
                BuildProfile::Debug
            } else {
                BuildProfile::Release
            },
            platform: Platform::Windows,
            os_version: crate::ffi::diagnostics::windows_release(),
            compositor: "DWM".to_owned(),
            displays: displays(),
            daemon_reachable: health.is_some() || world.is_some(),
            active_log_level: health.as_ref().map(|health| health.active_log_level),
            redact_apps: options.redact_apps,
        },
        identity: ScrubIdentity {
            home: std::env::var("USERPROFILE").ok(),
            hostname: std::env::var("COMPUTERNAME").ok(),
            username: std::env::var("USERNAME").ok(),
        },
        log_dir: crate::native::settings_directory()
            .ok()
            .map(|dir| dir.join("logs")),
        health_snapshot: health.and_then(|health| serde_json::to_value(health).ok()),
        // Saved legacy v1 settings are not the owner's effective PortableSettingsV2.
        settings_effective: None,
        world_state_summary: world,
        compositor_journal: None,
        app_names: Vec::new(),
    };
    let report = export::write_archive(&request, &path).map_err(|error| error.to_string())?;
    let _ = writeln!(io::stdout().lock(), "{}", Report(&report));
    Ok(())
}

fn displays() -> Vec<DisplayInfo> {
    let Some(Some(monitors)) = crate::ffi::with_pm_v2(crate::ffi::enumerate_monitors) else {
        return Vec::new();
    };
    monitors
        .iter()
        .enumerate()
        .filter_map(|(index, monitor)| {
            let width = u32::try_from(monitor.full.right.checked_sub(monitor.full.left)?).ok()?;
            let height = u32::try_from(monitor.full.bottom.checked_sub(monitor.full.top)?).ok()?;
            if width == 0 || height == 0 || monitor.dpi == 0 {
                return None;
            }
            let to_logical = |px: u32| {
                // Windows uses 96 DPI at 100% scaling. Use nearest whole DIPs.
                u32::try_from(
                    (u64::from(px) * 96 + u64::from(monitor.dpi / 2)) / u64::from(monitor.dpi),
                )
                .ok()
            };
            Some(DisplayInfo {
                output_id: format!("out-{index}"),
                logical_w: to_logical(width)?,
                logical_h: to_logical(height)?,
                scale_pct: monitor.dpi.checked_mul(100)?.checked_add(48)? / 96,
                refresh_hz: crate::ffi::diagnostics::display_refresh_hz(&monitor.device),
                primary: monitor.primary,
            })
        })
        .collect()
}
