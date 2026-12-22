//! Host-supplied controls and health for the shared Settings pages.

use std::error::Error;
use std::sync::mpsc::Receiver;

use crate::daemon_control::DaemonControlClient;
use crate::schema_v2::{OrdinarySettingsDraft, RevisionToken, ShortcutSettings};
use crate::storage::{LoadedSettings, SettingsLoadError};
use tiler_core::settings_catalog::SettingsPageId;
use tiler_core::shortcuts::{
    ConflictReport, HostConflict, ResolvedKeymap, ShortcutHostCapabilities,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformFieldKind {
    Toggle {
        value: bool,
    },
    Select {
        selected: String,
        options: Vec<(String, String)>,
    },
    ReadOnlyStatus {
        badge: String,
        severity: HealthSeverity,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformFieldValue {
    Toggle(bool),
    Select(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformFieldDescriptor {
    pub id: String,
    pub label: String,
    pub description: String,
    pub kind: PlatformFieldKind,
    /// True for controls that require explicit host Apply/Restore preview.
    pub mutates_host_os: bool,
    pub advanced: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionStyle {
    Primary,
    Secondary,
    Destructive,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformActionDescriptor {
    pub id: String,
    pub label: String,
    pub style: ActionStyle,
    pub enabled: bool,
    pub confirmation_preview: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformSettingsSection {
    pub id: String,
    pub page: SettingsPageId,
    pub title: String,
    pub subtitle: Option<String>,
    pub fields: Vec<PlatformFieldDescriptor>,
    pub actions: Vec<PlatformActionDescriptor>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HealthSeverity {
    Healthy,
    Advisory,
    ActionRequired,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HealthRemediation {
    None,
    OpenUri {
        label: String,
        uri: String,
    },
    OpenSettingsPage {
        label: String,
        page: SettingsPageId,
    },
    RunHostAction {
        label: String,
        action_id: String,
        confirm: bool,
    },
    BackupAndResetConfig {
        label: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HealthCheckItem {
    pub id: String,
    pub title: String,
    pub detail: String,
    pub severity: HealthSeverity,
    pub mandatory: bool,
    pub remediation: HealthRemediation,
}

/// A read-only preview of one host field operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformMutationPlan {
    pub token: SnapshotToken,
    pub field_id: String,
    pub value: PlatformFieldValue,
    pub changes: Vec<PlatformMutationPreview>,
}

/// One native change that the user will review before authorizing a write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformMutationPreview {
    pub label: String,
    pub before: String,
    pub after: String,
}

/// Invalidation hints, not snapshots or acknowledgements. Receivers reread the
/// relevant source; neither notification ordering nor delivery proves adoption.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalChange {
    SettingsChanged,
    DaemonHealthChanged,
}

pub type ExternalChangeWatch = Receiver<ExternalChange>;
pub type SettingsBackendError = Box<dyn Error + Send + Sync>;

pub trait SettingsHostBackend: Send + Sync {
    fn platform_name(&self) -> &'static str;
    fn load_portable(&self) -> Result<LoadedSettings, SettingsLoadError>;
    /// Save only ordinary settings against the observed revision. JSON-backed
    /// implementations preserve the persisted `shortcuts` section verbatim.
    /// Native KDE/GNOME stores compare immediately before writing but do not
    /// provide atomic compare-and-write across independent host writers.
    fn save_ordinary(
        &self,
        expected: &RevisionToken,
        draft: &OrdinarySettingsDraft,
    ) -> Result<RevisionToken, SettingsBackendError>;
    /// Preserve the original config before resetting; a valid JSON v2 reset
    /// advances the revision rather than reusing earlier tokens.
    fn backup_and_reset(&self) -> Result<LoadedSettings, SettingsBackendError>;
    fn platform_sections(&self, page: SettingsPageId) -> Vec<PlatformSettingsSection>;
    /// Updates ordinary platform fields only; host mutations require explicit preview and Apply.
    fn set_platform_field(
        &self,
        id: &str,
        value: PlatformFieldValue,
    ) -> Result<(), SettingsBackendError>;
    /// Observe native state and produce a preview without writing. Bind the
    /// token to both the observed native state and the exact proposed field
    /// and value.
    fn plan_platform_field(
        &self,
        id: &str,
        value: PlatformFieldValue,
    ) -> Result<PlatformMutationPlan, SettingsBackendError>;
    /// After explicit confirmation, revalidate the preview before the first
    /// write and durably record the host preimage. A stale or modified plan
    /// writes nothing.
    fn execute_platform_field(
        &self,
        plan: &PlatformMutationPlan,
    ) -> Result<String, SettingsBackendError>;
    fn run_platform_action(&self, action_id: &str) -> Result<String, SettingsBackendError>;
    fn health_items(&self) -> Vec<HealthCheckItem>;
    /// Honest read of the host debug-logging state: `Ok(Some(v))` is the
    /// verified stored value, `Ok(None)` means this host has no such
    /// setting, and `Err` means the read failed. Callers must never
    /// collapse an error into `false`.
    fn debug_logging_enabled(&self) -> Result<Option<bool>, SettingsBackendError> {
        Err("debug logging state is not available on this host".into())
    }
    fn shortcuts(&self) -> &dyn ShortcutHostBackend;
    fn control(&self) -> &dyn DaemonControlClient;
    fn first_run_completed(&self) -> Result<bool, SettingsBackendError>;
    fn set_first_run_completed(&self, completed: bool) -> Result<(), SettingsBackendError>;
    fn update_check_supported(&self) -> bool;
    fn update_check_enabled(&self) -> Result<bool, SettingsBackendError>;
    fn set_update_check_enabled(&self, enabled: bool) -> Result<(), SettingsBackendError>;
    fn subscribe_external_changes(&self) -> Option<ExternalChangeWatch>;
}

/// Opaque proof of the host state observed during a read-only preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotToken(pub String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostMutationKind {
    ClearForeign {
        holder_id: String,
        holder_label: String,
        removed_chords: Vec<String>,
        remaining_chords: Vec<String>,
    },
    RelocateForeign {
        holder_id: String,
        holder_label: String,
        from_chords: Vec<String>,
        to_chords: Vec<String>,
        displaced_authorized_label: Option<String>,
    },
    EnableNativeHolder {
        holder_id: String,
        holder_label: String,
        chord_display: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyPlan {
    pub token: SnapshotToken,
    pub target: ResolvedKeymap,
    pub host_mutations: Vec<HostMutationKind>,
    pub blockers: Vec<HostConflict>,
    /// True whenever `host_mutations` is nonempty.
    pub requires_confirmation: bool,
}

impl ApplyPlan {
    /// True when at least one blocker offers the Restore path, so the
    /// apply preview should show Preview Restore for this plan.
    #[must_use]
    pub fn offers_restore(&self) -> bool {
        self.blockers.iter().any(|blocker| blocker.offers_restore())
    }
}

/// Human-readable row describing precisely what will be restored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreEntryPreview(pub String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestorePlan {
    pub token: SnapshotToken,
    pub entries: Vec<RestoreEntryPreview>,
    pub preserved_external_edits: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyOutcome {
    pub applied_actions: usize,
    pub host_writes: usize,
    pub summary: String,
}

#[derive(Debug)]
pub enum ShortcutBackendError {
    StaleSnapshot,
    Backend(SettingsBackendError),
}

impl std::fmt::Display for ShortcutBackendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::StaleSnapshot => f.write_str("host settings changed after preview"),
            Self::Backend(error) => error.fmt(f),
        }
    }
}

impl Error for ShortcutBackendError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::StaleSnapshot => None,
            Self::Backend(error) => Some(error.as_ref()),
        }
    }
}

pub trait ShortcutHostBackend: Send + Sync {
    fn capabilities(&self) -> ShortcutHostCapabilities;
    fn load_current(&self) -> Result<ShortcutSettings, ShortcutBackendError>;
    fn probe_conflicts(
        &self,
        resolved: &ResolvedKeymap,
    ) -> Result<ConflictReport, ShortcutBackendError>;
    /// Read-only preflight; no host writes.
    fn plan_apply(&self, state: &ShortcutSettings) -> Result<ApplyPlan, ShortcutBackendError>;
    /// Refuses stale snapshots before any writes and durably records the preimage before mutation.
    fn execute_apply(&self, plan: &ApplyPlan) -> Result<ApplyOutcome, ShortcutBackendError>;
    /// Read-only preflight from durable preimages; no host writes.
    fn plan_restore(&self) -> Result<RestorePlan, ShortcutBackendError>;
    /// Restores owned preimages, preserving external edits.
    fn execute_restore(&self, plan: &RestorePlan) -> Result<ApplyOutcome, ShortcutBackendError>;
    /// Idempotent restore of owned OS changes for uninstall.
    fn restore_all_for_uninstall(&self) -> Result<ApplyOutcome, ShortcutBackendError>;
}
