//! Host-supplied controls and health for the shared Settings pages.

use std::error::Error;

use crate::schema_v2::{PortableSettingsV2, ShortcutSettings};
use crate::storage::{LoadedSettings, SettingsLoadError};
use tiler_core::shortcuts::{
    ConflictReport, HostConflict, ResolvedKeymap, ShortcutHostCapabilities,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsPageId {
    Tiling,
    Workspaces,
    Appearance,
    Keybindings,
    AppsAndGaming,
    System,
}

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

pub type SettingsBackendError = Box<dyn Error + Send + Sync>;

pub trait SettingsHostBackend: Send + Sync {
    fn platform_name(&self) -> &'static str;
    fn load_portable(&self) -> Result<LoadedSettings, SettingsLoadError>;
    /// Saves ordinary OmniTiler settings only; does not mutate external OS settings.
    fn save_portable(&self, draft: &PortableSettingsV2) -> Result<u64, SettingsBackendError>;
    fn backup_and_reset_corrupt(&self) -> Result<LoadedSettings, SettingsBackendError>;
    fn platform_sections(&self, page: SettingsPageId) -> Vec<PlatformSettingsSection>;
    /// Updates ordinary platform fields only; host mutations require explicit preview and Apply.
    fn set_platform_field(
        &self,
        id: &str,
        value: PlatformFieldValue,
    ) -> Result<(), SettingsBackendError>;
    fn run_platform_action(&self, action_id: &str) -> Result<String, SettingsBackendError>;
    fn health_items(&self) -> Vec<HealthCheckItem>;
    fn shortcuts(&self) -> &dyn ShortcutHostBackend;
    fn capture_pause(&self) -> &dyn CapturePauseClient;
    fn update_check_supported(&self) -> bool;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapturePauseAck {
    Direct,
    Relayed,
}

/// Fail-open pause control; closing the peer or expiry must release a lease.
/// Recorded-key delivery is separate from these request/reply operations.
pub trait CapturePauseClient: Send + Sync {
    fn begin_capture_pause(
        &self,
        client_pid: u32,
        lease_id: u64,
        ttl_ms: u32,
    ) -> Result<CapturePauseAck, SettingsBackendError>;
    fn end_capture_pause(&self, lease_id: u64) -> Result<(), SettingsBackendError>;
}
