//! Connection-lifetime configuration, capabilities, and effective settings
//! owned by [`crate::world_engine::WorldEngine`] outside transactional world
//! candidates.

use crate::connection::{ApplicationIdentity, HostCapabilities};
use crate::ids::OwnerId;
use crate::settings_state::SettingsState;

/// Connection-bound identity, capabilities, and effective policy owned by
/// [`crate::world_engine::WorldEngine`]. Immutable during a report transaction.
#[derive(Debug, Clone)]
pub(crate) struct WorldConnectionState {
    pub(crate) core_generation_str: String,
    pub(crate) generation_seed: String,
    pub(crate) connection_number: u64,
    pub(crate) adapter: Option<String>,
    pub(crate) connection_owner: Option<OwnerId>,
    pub(crate) application_identity: Option<ApplicationIdentity>,
    pub(crate) capabilities: Option<HostCapabilities>,
    pub(crate) settings: SettingsState,
    pub(crate) initial_settings_accepted: bool,
}

impl WorldConnectionState {
    #[must_use]
    pub(crate) fn new_with_settings(core_generation: &str, settings: SettingsState) -> Self {
        Self {
            core_generation_str: core_generation.to_owned(),
            generation_seed: core_generation.to_owned(),
            connection_number: 0,
            adapter: None,
            connection_owner: None,
            application_identity: None,
            capabilities: None,
            settings,
            initial_settings_accepted: false,
        }
    }

    #[must_use]
    pub(crate) fn capabilities(&self) -> Option<&HostCapabilities> {
        self.capabilities.as_ref()
    }

    #[must_use]
    pub(crate) fn application_identity(&self) -> Option<&ApplicationIdentity> {
        self.application_identity.as_ref()
    }

    #[must_use]
    pub(crate) fn settings(&self) -> &SettingsState {
        &self.settings
    }

    #[must_use]
    pub(crate) fn host_owned_workspace_domains(&self) -> bool {
        self.capabilities
            .as_ref()
            .is_some_and(|caps| caps.host_owned)
    }

    #[must_use]
    pub(crate) fn attached_modal_dialogs(&self) -> bool {
        self.capabilities
            .as_ref()
            .is_some_and(|caps| caps.attached_modal_dialogs)
    }

    #[must_use]
    pub(crate) fn detached_fullscreen_view(&self) -> bool {
        self.capabilities
            .as_ref()
            .is_some_and(|caps| caps.detached_fullscreen_view)
    }

    #[must_use]
    pub(crate) fn state_neutral_suppression(&self) -> bool {
        self.capabilities
            .as_ref()
            .is_some_and(|caps| caps.state_neutral_suppression)
    }

    #[must_use]
    pub(crate) fn level_triggered_visibility(&self) -> bool {
        self.capabilities
            .as_ref()
            .is_some_and(|caps| caps.level_triggered_visibility)
    }

    #[must_use]
    pub(crate) fn native_dynamic_roster(&self) -> bool {
        self.capabilities
            .as_ref()
            .is_some_and(|caps| caps.native_dynamic_roster)
    }

    #[must_use]
    pub(crate) fn detached_selection_enabled(&self) -> bool {
        self.detached_fullscreen_view()
            && self.workspace_mode_setting() != crate::workspace_scope::WorkspaceMode::Shared
    }

    #[must_use]
    pub(crate) fn non_overlay_pager(&self) -> bool {
        self.capabilities
            .as_ref()
            .is_some_and(|caps| caps.non_overlay_pager)
    }

    #[must_use]
    pub(crate) fn equal_workspace_count(&self) -> bool {
        self.capabilities
            .as_ref()
            .is_some_and(|caps| caps.equal_count)
    }

    /// KDE route gate for pinned-home predecessor retention: a
    /// host-owned equal-count shared native roster with no native
    /// dynamic roster. KDE declares exactly this combination under
    /// both selector scopes (`per-output` on 6.7+, `all-outputs` on
    /// the 6.6 floor; see `defaultKwinCapabilities`), so this covers
    /// both modes without naming a platform. It excludes GNOME's
    /// native route (same host-owned shared roster, but
    /// `equal_count: false`) and every dynamic-roster host, where the
    /// host is sole pruner and no synthetic or eager prune may keep
    /// positional predecessors alive. On this route removing a
    /// predecessor renumbers the positional native backing a pinned
    /// window's home, so ordinary empty predecessors of a pinned home
    /// stay retained until the pin leaves or homes earlier.
    #[must_use]
    pub(crate) fn pinned_predecessor_retention(&self) -> bool {
        self.shared_native_roster() && self.equal_workspace_count() && !self.native_dynamic_roster()
    }

    #[must_use]
    pub(crate) fn shared_native_roster(&self) -> bool {
        self.capabilities
            .as_ref()
            .is_some_and(|caps| caps.host_owned && caps.shared_native_roster)
    }

    #[must_use]
    pub(crate) fn birth_clear(&self) -> bool {
        self.capabilities
            .as_ref()
            .is_some_and(|caps| caps.birth_clear)
    }

    #[must_use]
    pub(crate) fn switch_target_setting(&self) -> crate::cursor_targeting::SwitchTarget {
        self.settings.switch_target
    }

    #[must_use]
    pub(crate) fn fresh_placement_setting(&self) -> crate::cursor_targeting::FreshPlacement {
        self.settings.fresh_placement
    }

    #[must_use]
    pub(crate) fn app_rules_setting(&self) -> &crate::app_rules::AppRules {
        &self.settings.app_rules
    }

    #[must_use]
    pub(crate) fn focus_follows_cursor_setting(&self) -> bool {
        matches!(
            self.settings
                .effective
                .get(crate::settings_catalog::FIELD_FOCUS_FOLLOWS_CURSOR),
            Some(crate::settings_state::EffectiveSetting::Bool(true))
        )
    }

    #[must_use]
    pub(crate) fn cursor_warp_setting(&self) -> bool {
        matches!(
            self.settings
                .effective
                .get(crate::settings_catalog::FIELD_CURSOR_WARP),
            Some(crate::settings_state::EffectiveSetting::Bool(true))
        ) && self.capabilities.as_ref().is_some_and(|caps| caps.warp)
    }

    #[must_use]
    pub(crate) fn gap_setting(&self) -> i32 {
        match self
            .settings
            .effective
            .get(crate::settings_catalog::FIELD_INNER_GAP)
        {
            Some(crate::settings_state::EffectiveSetting::Int(value)) => *value,
            _ => 8,
        }
    }

    #[must_use]
    pub(crate) fn outer_gap_setting(&self) -> i32 {
        match self
            .settings
            .effective
            .get(crate::settings_catalog::FIELD_OUTER_GAP)
        {
            Some(crate::settings_state::EffectiveSetting::Int(value)) => *value,
            _ => 8,
        }
    }

    #[must_use]
    pub(crate) fn scaled_gaps(&self, scale: f64) -> Option<(i32, i32)> {
        Some((
            crate::world_engine::WorldEngine::scale_once(self.gap_setting(), scale)?,
            crate::world_engine::WorldEngine::scale_once(self.outer_gap_setting(), scale)?,
        ))
    }

    #[must_use]
    pub(crate) fn workspace_mode_setting(&self) -> crate::workspace_scope::WorkspaceMode {
        self.settings.workspace_mode
    }

    pub(crate) fn shared_roster_slots(&self) -> bool {
        use crate::connection::NativeSelectorScope;
        use crate::workspace_scope::WorkspaceMode;

        self.capabilities().is_some_and(|caps| {
            caps.host_owned
                && caps.shared_native_roster
                && caps.native_selector_scope == NativeSelectorScope::PerOutput
        }) && matches!(
            self.workspace_mode_setting(),
            WorkspaceMode::PerOutputLocal | WorkspaceMode::GlobalUnique
        )
    }

    /// Whether the effective host-owned selector can switch only the
    /// designated primary output. Secondary outputs are static: one
    /// logical workspace with no native create/delete/view authority
    /// ([D5.2](../../../docs/decisions/workspaces.md#workspace-scope-vocabulary)).
    #[must_use]
    pub(crate) fn primary_only_native_selector(&self) -> bool {
        self.capabilities()
            .and_then(HostCapabilities::host_owned_selector_scope)
            == Some(crate::connection::NativeSelectorScope::PrimaryOnly)
    }

    #[must_use]
    pub(crate) fn fixed_size_predicate_setting(&self) -> crate::size_hints::FixedSizePredicate {
        self.settings.fixed_size_predicate
    }

    #[must_use]
    pub(crate) fn born_maximized_setting(&self) -> crate::born_maximized::BornMaximized {
        self.settings.born_maximized
    }

    #[must_use]
    pub(crate) fn default_tiled(&self) -> bool {
        matches!(
            self.settings
                .effective
                .get(crate::settings_catalog::FIELD_WORKSPACE_DEFAULT_TILED),
            Some(crate::settings_state::EffectiveSetting::Bool(true))
        )
    }
}
