#![deny(unsafe_code)]

//! macOS Phase 0 capability probes and offline Phase 1 threading skeleton
//! (TIER 2, SIP left enabled). [`runtime`] owns the shared-core lifecycle;
//! existing probe entry points retain their bounded capability contracts.
//!
//! Threading contract (see `engine`):
//! - Main thread: AppKit/UI only (`probe_target` window runs here).
//! - Dedicated input thread: minimal event-tap callback, forwards via
//!   channel, never blocks.
//! - Per-app AX threads: one bounded worker per observed PID so a hung app
//!   isolates; every wait has a finite timeout.
//! - Engine thread: owns all mutable probe state; others send messages over
//!   channels.
//!
//! Safety contract: `unsafe` exists ONLY in [`ffi`]. Every other module
//! carries `#![forbid(unsafe_code)]` and uses trusted `objc2` /
//! `core-foundation` / `core-graphics` wrappers or the safe [`ffi`]
//! wrappers. No custom bindings outside [`ffi`].
//!
//! Default (`preflight`/`check`) and `help` never launch UI, taps, AX control,
//! or Space moves. Explicit
//! bounded modes (`ax-*`, `input-*`, `spaces-diagnose`, `probe-spawn`) require
//! flags, enforce finite durations, validate owned-probe identity, and fail
//! closed. Mutating Space operations report explicit unsupported status
//! (proven recovery not demonstrated); no guessed SLS writes or injection.

pub mod active_border;
pub mod ax;
pub mod ax_session;
pub mod border_runtime;
pub mod border_session;
pub mod cg;
pub mod cg_diff;
pub mod classifier;
pub mod cli;
#[cfg(test)]
mod cli_tests;
mod composite_readback;
pub mod config;
mod controller_notifications;
mod cursor_observer;
pub mod cursor_probe;
pub mod desktop_shortcuts;
#[cfg(test)]
mod desktop_shortcuts_tests;
mod detached_membership;
pub mod dev_selection;
pub mod diag_cause;
pub mod dock_swipe_select;
#[cfg(test)]
mod dock_swipe_select_tests;
pub mod drag_drop;
pub mod drag_fixture;
pub mod drag_native;
pub mod drag_session;
pub mod engine;
pub mod ffi;
mod fixture_burst;
#[cfg(target_os = "macos")]
mod fixture_composite;
#[cfg(target_os = "macos")]
mod fixture_corrupt_store;
#[cfg(target_os = "macos")]
mod fixture_detached_away;
#[cfg(target_os = "macos")]
mod fixture_float;
pub mod fixture_frame;
pub mod fixture_gate;
mod fixture_hover;
pub mod fixture_leg;
#[cfg(target_os = "macos")]
mod fixture_maximize;
pub mod fixture_menu;
mod fixture_owned_space;
#[cfg(target_os = "macos")]
mod fixture_pager;
pub mod fixture_post;
mod fixture_presentation;
mod fixture_rapid;
pub mod fixture_restart;
pub mod fixture_sample;
#[cfg(target_os = "macos")]
mod fixture_shared;
#[cfg(target_os = "macos")]
mod fixture_socket_burst;
pub mod fixture_zoom;
pub mod focus;
pub mod focus_diagnose;
pub mod focus_route;
pub mod frontmost_restore;
pub mod group_underlay;
pub mod group_underlay_session;
pub mod host_recovery_grid;
pub mod input;
pub mod input_eligibility;
pub mod input_match;
pub mod input_policy;
pub mod input_session;
pub mod input_session_legs;
pub mod input_session_physical;
#[cfg(unix)]
pub(crate) mod intent_store;
pub mod live_baseline;
pub mod live_leg;
pub mod mc_lifecycle;
pub mod mc_members;
pub mod mc_observe;
// macOS-only presentation trace; unused by the non-macOS lifecycle stubs.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod mc_presentation_trace;
pub mod mc_probe;
#[cfg(test)]
mod mc_probe_tests;
pub mod mc_recover;
pub mod mc_tree;
pub mod native_facts;
pub mod native_input;
#[cfg(test)]
mod native_input_tests;
#[cfg(test)]
mod native_lifetime_tests;
pub mod native_tile_backend;
#[cfg(test)]
mod native_tile_backend_tests;
pub mod owned_control;
pub mod owned_recovery;
pub mod ownership;
pub mod pager;
pub mod pager_highlight;
pub mod probe_target;
pub mod runtime;
pub mod runtime_apps;
pub mod runtime_backend;
mod runtime_core;
mod runtime_input;
pub mod runtime_lifecycle;
pub mod runtime_log;
mod runtime_native;
mod runtime_observe;
mod runtime_shared;
mod runtime_thread;
pub mod runtime_types;
mod runtime_worker;
pub mod scope;
pub mod scope_inspect;
pub mod select_actuator;
mod select_feedback;
#[cfg(target_os = "macos")]
mod select_main_context;
#[cfg(any(target_os = "macos", test))]
mod select_main_request;
pub mod select_owner;
#[cfg(test)]
mod select_owner_tests;
pub mod session;
pub mod space_direct_probe;
pub mod space_drag_diag;
pub mod space_drag_diag_live;
#[cfg(test)]
mod space_drag_diag_tests;
pub mod space_drag_live;
pub mod space_drag_transfer;
#[cfg(test)]
mod space_drag_transfer_tests;
pub mod space_grab_diagnose;
pub mod space_join;
pub mod space_probe;
pub mod space_recovery;
pub(crate) mod space_switch_candidate_27;
pub mod space_switch_edges;
pub mod space_switch_probe;
#[cfg(test)]
mod space_switch_probe_tests;
pub(crate) mod space_synthetic_gate;
pub mod spaces;
pub mod stage_timing;
pub mod symbolic_hotkeys;
pub mod synth;
pub mod textedit_post;
pub mod tile;
pub mod topology;
pub mod watchdog;
pub mod workspace_indicator;
pub mod workspace_indicator_proof;
pub mod workspace_input;
#[cfg(test)]
mod workspace_input_tests;
pub mod workspace_select;
#[cfg(test)]
mod workspace_select_tests;
pub mod workspace_send;
pub mod workspace_send_effect;
#[cfg(test)]
mod workspace_send_live_tests;
pub mod workspace_send_managed;
mod workspace_send_managed_tests;
pub mod workspace_send_native;
#[cfg(test)]
mod workspace_send_native_tests;
#[cfg(test)]
mod workspace_send_tests;
pub(crate) mod world_builder;
pub(crate) mod world_command_map;
pub(crate) mod world_connection;
pub(crate) mod world_dispatch;
pub(crate) mod world_runtime;
#[cfg(test)]
mod world_runtime_tests;
pub(crate) mod world_sequencer;

/// Stable probe bundle identity. Fixed across runs for TCC stability.
pub const BUNDLE_ID: &str = "io.github.omnitiler.macos.probe";
/// Stable bundled-helper identity: the signed helper `.app` packaged by
/// `scripts/macos-app.sh` alongside the probe. Distinct from [`BUNDLE_ID`]
/// so an explicit helper-bundle scope admits the bundled helper (which
/// carries a LaunchServices entry plus launch date) without ever admitting
/// the probe itself. Direct-spawned (unbundled) helpers carry no bundle and
/// never match any allowlist entry.
pub const HELPER_BUNDLE_ID: &str = "io.github.omnitiler.macos.probe.helper";
/// Apple Silicon only for Phase 0.
pub const SUPPORTED_ARCH: &str = "aarch64";
/// Adopted minimum macOS release.
pub const MIN_MACOS_MAJOR: u32 = 15;
