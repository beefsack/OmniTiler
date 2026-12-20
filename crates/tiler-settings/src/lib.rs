#![forbid(unsafe_code)]
//! Portable settings storage, host interfaces, and local diagnostics export.

pub mod app_rules;
pub mod daemon_control;
pub mod diagnostics;
pub mod host_backend;
#[cfg(target_os = "linux")]
pub mod linux_gnome;
pub mod preimage_ledger;
pub mod schema_v2;
pub mod shortcuts;
pub mod storage;
