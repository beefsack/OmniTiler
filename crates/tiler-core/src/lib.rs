#![forbid(unsafe_code)]
//! Portable tiling model over adapter-normalized integer geometry units.
//! Adapters convert host coordinates into these units and keep frame insets
//! outside the core; a core rectangle never encodes host-specific frame insets.
//!
//! `tiler-core` is strictly platform-neutral (`docs/principles.md#layering`):
//! zero OS-specific strings, runtime host-OS enums, hardcoded per-OS tables,
//! or build-target platform checks. Host differences enter only as
//! platform-neutral capabilities, flags, or options.

pub mod active_group;
pub(crate) mod admission;
pub mod app_menu;
pub mod app_rules;
pub mod born_maximized;
pub mod boundary;
pub mod bounds;
pub mod connection;
pub mod contract;
pub mod cosmic_v1;
pub mod cursor_targeting;
pub mod directional;
pub(crate) mod fresh_focus;
pub mod geometry;
pub mod gesture;
pub mod ids;
pub mod intent_data;
pub mod output_selection;
pub mod policy;
pub(crate) mod seed;
pub mod session;
pub mod settings_catalog;
pub mod settings_state;
pub mod shortcuts;
pub mod size_hints;
pub mod visual;
pub(crate) mod window_classify;
pub mod window_policy;
pub mod workspace;
pub mod workspace_scope;
pub(crate) mod world_above;
pub(crate) mod world_admit_v4;
mod world_attempts;
pub(crate) mod world_born;
pub(crate) mod world_classification;
pub(crate) mod world_clear;
pub(crate) mod world_close_focus;
pub(crate) mod world_commands;
pub(crate) mod world_connection_state;
pub(crate) mod world_cursor;
pub(crate) mod world_diagnostics;
pub use world_diagnostics::{DiagnosticKind, DiagnosticLevel, DiagnosticRecord, DiagnosticSink};
pub mod world_directional;
pub mod world_engine;
pub(crate) mod world_focus;
pub(crate) mod world_focus_state;
mod world_frames;
pub(crate) mod world_fullscreen;
mod world_gesture;
pub(crate) mod world_gesture_state;
pub(crate) mod world_intent_lifecycle;
pub(crate) mod world_intent_state;
pub(crate) mod world_layout;
pub(crate) mod world_lifetime;
pub(crate) mod world_maximize;
pub(crate) mod world_members;
pub(crate) mod world_model;
pub(crate) mod world_native;
pub(crate) mod world_observe;
pub(crate) mod world_operations;
pub mod world_presentation;
pub(crate) mod world_presentation_state;
pub(crate) mod world_presentation_v4;
pub(crate) mod world_publish;
pub(crate) mod world_publish_v4;
pub mod world_reply_validation;
pub mod world_report;
pub mod world_report_v4_checks;
pub mod world_retention;
pub mod world_roster;
pub(crate) mod world_run_v4;
pub(crate) mod world_runtime_state;
pub(crate) mod world_selection;
pub(crate) mod world_sends;
pub(crate) mod world_settle;
pub(crate) mod world_settlement_state;
pub(crate) mod world_stage_capture;
#[cfg(any(test, feature = "test-support"))]
pub mod world_stage_v4;
pub(crate) mod world_staged;
pub(crate) mod world_state;
pub(crate) mod world_sticky;
pub(crate) mod world_tiling_views;
pub(crate) mod world_transaction;
pub(crate) mod world_unhomed_fullscreen;
pub(crate) mod world_workspace_state;

#[cfg(test)]
mod world_connection_tests;

#[cfg(test)]
mod capacity_admission_tests;
#[cfg(test)]
mod cross_output_edge_tests;
#[cfg(test)]
mod fixed_size_admission_tests;
#[cfg(test)]
mod focused_fullscreen_presentation_tests;
#[cfg(test)]
mod fullscreen_focus_cross_tests;
#[cfg(test)]
mod gap_repair_replay_tests;
#[cfg(test)]
mod maximized_focus_send_tests;
#[cfg(test)]
mod minimize_restore_tests;
#[cfg(test)]
mod observation_send_r4_tests;
#[cfg(test)]
mod per_domain_drag_preview_tests;
#[cfg(test)]
pub(crate) mod per_domain_fixture;
#[cfg(test)]
mod per_domain_reconcile_tests;
#[cfg(test)]
mod per_domain_resize_tests;
#[cfg(test)]
mod release_domain_tests;
#[cfg(test)]
mod restart_disjoint_adoption_tests;
#[cfg(test)]
mod session_float_focus_admission_tests;
#[cfg(test)]
mod session_observation_convergence_tests;
#[cfg(test)]
mod size_hints_tests;
#[cfg(test)]
mod world_above_tests;
#[cfg(test)]
mod world_admission_close_stay_tests;
#[cfg(test)]
mod world_admit_v4_tests;
#[cfg(test)]
mod world_app_rules_tests;
#[cfg(test)]
mod world_automatic_focus_identity_tests;
#[cfg(test)]
mod world_born_bystander_tests;
#[cfg(test)]
mod world_born_tests;
#[cfg(test)]
mod world_capacity_diagnostic_tests;
#[cfg(test)]
mod world_capacity_float_fullscreen_tests;
#[cfg(test)]
mod world_clear_tests;
#[cfg(test)]
mod world_close_focus_tests;
#[cfg(test)]
mod world_command_issue_tests;
#[cfg(test)]
mod world_composed_maximize_tests;
#[cfg(test)]
mod world_coverage_gaps_tests;
#[cfg(test)]
mod world_cursor_tests;
#[cfg(test)]
mod world_detached_selection_tests;
#[cfg(test)]
mod world_dialog_lifecycle_tests;
#[cfg(test)]
mod world_dynamic_lifecycle_tests;
#[cfg(test)]
mod world_float_boundary_tests;
#[cfg(test)]
mod world_float_membership_tests;
#[cfg(test)]
mod world_float_rehome_tests;
#[cfg(test)]
mod world_focus_cursor_tests;
#[cfg(test)]
mod world_focus_feedback_tests;
#[cfg(test)]
mod world_focus_settlement_tests;
#[cfg(test)]
mod world_frame_fixture_tests;
#[cfg(test)]
mod world_frame_policy_tests;
#[cfg(test)]
mod world_freeze_v4_tests;
#[cfg(test)]
mod world_fullscreen_tests;
#[cfg(test)]
mod world_gesture_tests;
#[cfg(test)]
mod world_global_swap_tests;
#[cfg(test)]
mod world_held_presence_tests;
#[cfg(test)]
mod world_home_restore_tests;
#[cfg(test)]
mod world_intent_restore_tests;
#[cfg(test)]
mod world_intent_save_tests;
#[cfg(test)]
mod world_level_visibility_tests;
#[cfg(test)]
mod world_linked_focus_memory_tests;
#[cfg(test)]
mod world_logical_contract_tests;
#[cfg(test)]
mod world_maximize_tests;
#[cfg(test)]
mod world_migration_refusal_tests;
#[cfg(test)]
mod world_native_dynamic_roster_tests;
#[cfg(test)]
mod world_no_focus_tests;
#[cfg(test)]
mod world_observe_capture_tests;
#[cfg(test)]
mod world_offworkspace_hidden_regression_tests;
#[cfg(test)]
mod world_pager_presentation_tests;
#[cfg(test)]
mod world_presentation_v4_tests;
#[cfg(test)]
mod world_prior_context_tests;
#[cfg(test)]
mod world_publish_v4_tests;
#[cfg(test)]
mod world_rapid_input_tests;
#[cfg(test)]
mod world_rejected_accepted_tests;
#[cfg(test)]
mod world_renderer_input_v4_tests;
#[cfg(test)]
mod world_restored_routing_tests;
#[cfg(test)]
mod world_retention_tests;
#[cfg(test)]
mod world_run_v4_tests;
#[cfg(test)]
mod world_selection_await_tests;
#[cfg(test)]
mod world_sessionless_migration_tests;
#[cfg(test)]
mod world_stage_v4_tests;
#[cfg(test)]
mod world_state_attempt_tests;
#[cfg(test)]
mod world_sticky_composed_tests;
#[cfg(test)]
mod world_sticky_fact_authority_tests;
#[cfg(test)]
mod world_sticky_native_tests;
#[cfg(test)]
mod world_sticky_restore_tests;
#[cfg(test)]
mod world_toggle_tests;
#[cfg(test)]
mod world_trailing_marker_tests;
#[cfg(test)]
mod world_unfloat_move_parity_tests;
#[cfg(test)]
mod world_unhomed_fullscreen_tests;
#[cfg(test)]
mod world_v4_support_tests;
