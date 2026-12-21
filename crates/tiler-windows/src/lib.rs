#![deny(unsafe_code)]

pub mod active_border;
#[cfg(windows)]
pub mod active_border_sys;
pub mod autostart;
#[cfg(windows)]
pub mod daemon_control_pipe;
#[cfg(windows)]
pub mod diagnostics_cli;
#[cfg(windows)]
pub mod ffi;
pub mod gaming;
pub mod gaming_settings;
pub mod group_underlay;
pub mod input_handoff;
pub mod input_health;
pub mod input_pump;
pub mod lifecycle;
pub mod model;
pub mod mouse_snap;
#[cfg(windows)]
pub mod native;
pub mod native_guards;
#[cfg(any(windows, test))]
pub(crate) mod owner_log;
pub mod pager;
pub mod pager_highlight;
pub mod pager_icons;
#[cfg(windows)]
pub mod pager_icons_sys;
#[cfg(windows)]
pub mod pager_sys;
#[cfg(windows)]
pub mod pager_trace;
pub mod panic_diag;
pub mod product_hide;
pub mod render_handoff;
pub mod render_pump;
pub mod settings;
#[cfg(windows)]
pub mod settings_ui;
pub mod snapkey;
pub mod storage;
pub mod tiling;
#[cfg(windows)]
pub mod tiling_sys;
pub mod tray;
pub mod tray_pager;
#[cfg(windows)]
pub mod tray_sys;
