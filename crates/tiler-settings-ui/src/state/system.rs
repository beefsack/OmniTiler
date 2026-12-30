//! System page lane: health summary, the host toggle fields
//! (debug logging plus the GNOME top-bar pager toggles), and the
//! diagnostics export. The toggles are platform fields, so their
//! writes are serialised against ordinary saves by the parent
//! reducer (the fields participate in the GNOME revision digest);
//! health and export reads are side-effect free apart from the
//! explicit archive write.

use std::path::PathBuf;
use std::sync::Arc;

use tiler_settings::diagnostics::{ArchivedFile, BuiltArchive};
use tiler_settings::host_backend::{HealthCheckItem, PlatformSettingsSection};

/// Facts read with an initial/manual load; carried through
/// `LoadOutcome` so the runner, not the reducer, touches the backend.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SystemFacts {
    pub(crate) health: Vec<HealthCheckItem>,
    /// Default destination suggestion computed on the load worker
    /// (directory probes stay off the Iced thread); seeds the export
    /// destination only while the user has not typed one.
    pub(crate) destination_suggestion: String,
    /// `Ok(Some(v))` verified, `Ok(None)` unsupported here, `Err` the
    /// read failed (shown as unavailable, never as off).
    pub(crate) debug: Result<Option<bool>, String>,
    /// Same three-state read for the GNOME top-bar pager toggle.
    pub(crate) top_bar_pager: Result<Option<bool>, String>,
    /// Same three-state read for the replace-Activities toggle.
    pub(crate) replace_activities_button: Result<Option<bool>, String>,
}

/// Platform field id for the host debug-logging toggle.
pub(crate) const DEBUG_LOGGING_FIELD_ID: &str = "debug-logging";
/// Platform field id for the GNOME top-bar pager toggle.
pub(crate) const TOP_BAR_PAGER_FIELD_ID: &str = "desktop.top-bar-pager";
/// Platform field id for the replace-Activities-button toggle.
pub(crate) const REPLACE_ACTIVITIES_BUTTON_FIELD_ID: &str = "desktop.replace-activities-button";
/// Platform field id for the GNOME 50+ Workspaces-per-display toggle
/// (rendered on the Workspaces page, written through this lane).
pub(crate) const PER_DISPLAY_WORKSPACES_FIELD_ID: &str = "workspaces.per-display";

/// Result of one host toggle write sequence. `value` is the verified
/// readback of the written field (`Ok(Some(v))` verified, `Ok(None)`
/// unsupported, `Err` the read failed - never a fabricated off).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum HostOutcome {
    /// Write landed and the settings were reread; adopt the snapshot.
    /// `workspace_sections` carries the fresh Workspaces descriptors
    /// fetched by the per-display readback (the only field whose
    /// read comes from that page), so sibling statuses rendered
    /// from them never stay stale after the write.
    Adopted {
        loaded: Box<tiler_settings::storage::LoadedSettings>,
        field_id: &'static str,
        value: Result<Option<bool>, String>,
        workspace_sections: Option<Vec<PlatformSettingsSection>>,
    },
    /// Setter rejected, or write landed but settings reread failed
    /// (`written`).
    Failed {
        field_id: &'static str,
        message: String,
        written: bool,
        value: Result<Option<bool>, String>,
    },
}

/// System-lane message, forwarded from `Message::System`.
#[derive(Debug, Clone)]
pub(crate) enum Message {
    HostToggle(&'static str, bool),
    HostFinished(HostOutcome),
    RedactToggle(bool),
    DestinationEdited(String),
    BuildExport,
    /// A built archive plus a destination suggestion computed on the
    /// build worker; seeds the destination only while empty, so a
    /// user-typed path is never overwritten.
    ExportBuilt(Arc<BuiltArchive>, Option<String>),
    ExportBuildFailed(String),
    SaveExport,
    ExportSaved {
        path: PathBuf,
        size: u64,
    },
    ExportSaveFailed(String),
    TogglePreview,
    OpenLogs,
    RevealSaved,
    CopySavedPath,
    OpenFinished(Result<(), String>),
}

impl PartialEq for Effect {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Effect::WriteHostField(fa, a), Effect::WriteHostField(fb, b)) => fa == fb && a == b,
            (Effect::BuildExport { redact: a }, Effect::BuildExport { redact: b }) => a == b,
            (
                Effect::WriteExport {
                    built: a,
                    destination: da,
                },
                Effect::WriteExport {
                    built: b,
                    destination: db,
                },
            ) => da == db && a.bytes == b.bytes && a.files == b.files,
            (Effect::OpenPath(a), Effect::OpenPath(b)) => a == b,
            (Effect::CopyPath(a), Effect::CopyPath(b)) => a == b,
            _ => false,
        }
    }
}

/// System-lane effect for the parent runner.
#[derive(Debug, Clone)]
pub(crate) enum Effect {
    WriteHostField(&'static str, bool),
    BuildExport {
        redact: bool,
    },
    WriteExport {
        built: Arc<BuiltArchive>,
        destination: PathBuf,
    },
    OpenPath(PathBuf),
    CopyPath(String),
}

/// What the System page shows. Cheap to clone for the view.
#[derive(Debug, Clone, Default)]
pub(crate) struct State {
    health: Vec<HealthCheckItem>,
    debug: Option<Result<Option<bool>, String>>,
    top_bar_pager: Option<Result<Option<bool>, String>>,
    replace_activities_button: Option<Result<Option<bool>, String>>,
    per_display_workspaces: Option<Result<Option<bool>, String>>,
    host_busy: bool,
    error: Option<String>,
    error_field: Option<&'static str>,
    redact: bool,
    destination: String,
    built: Option<Arc<BuiltArchive>>,
    built_redact: bool,
    show_text: bool,
    saved: Option<(PathBuf, u64)>,
    export_busy: bool,
    export_error: Option<String>,
}

impl State {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn health_items(&self) -> &[HealthCheckItem] {
        &self.health
    }

    /// Verified debug state: `None` before the first load facts.
    pub(crate) fn debug(&self) -> Option<&Result<Option<bool>, String>> {
        self.debug.as_ref()
    }

    /// Verified top-bar pager state: `None` before the first load facts.
    pub(crate) fn top_bar_pager(&self) -> Option<&Result<Option<bool>, String>> {
        self.top_bar_pager.as_ref()
    }

    /// Verified replace-Activities state: `None` before the first load facts.
    pub(crate) fn replace_activities_button(&self) -> Option<&Result<Option<bool>, String>> {
        self.replace_activities_button.as_ref()
    }

    /// Verified per-display-workspaces state, read from the Workspaces
    /// descriptors at load: `None` before the first load that carried
    /// Workspaces sections.
    pub(crate) fn per_display_workspaces(&self) -> Option<&Result<Option<bool>, String>> {
        self.per_display_workspaces.as_ref()
    }

    /// Adopt the per-display read from a fresh Workspaces-section
    /// snapshot (initial/manual loads only, like the sections).
    pub(crate) fn set_per_display_workspaces(&mut self, value: Result<Option<bool>, String>) {
        self.per_display_workspaces = Some(value);
    }

    pub(crate) fn host_busy(&self) -> bool {
        self.host_busy
    }

    /// Whether this host reported pager descriptors at all. A verified
    /// value or a failed read both prove support (the descriptor was
    /// present - a failed GNOME read stays visible as Unavailable);
    /// `Ok(None)` (no such setting here) or not-yet-loaded means
    /// unsupported, and the pager card must not render.
    pub(crate) fn pager_supported(&self) -> bool {
        fn supported(value: &Option<Result<Option<bool>, String>>) -> bool {
            matches!(value, Some(Ok(Some(_))) | Some(Err(_)))
        }
        supported(&self.top_bar_pager) || supported(&self.replace_activities_button)
    }

    fn field_value(&self, field_id: &str) -> Option<&Result<Option<bool>, String>> {
        match field_id {
            DEBUG_LOGGING_FIELD_ID => self.debug.as_ref(),
            TOP_BAR_PAGER_FIELD_ID => self.top_bar_pager.as_ref(),
            REPLACE_ACTIVITIES_BUTTON_FIELD_ID => self.replace_activities_button.as_ref(),
            PER_DISPLAY_WORKSPACES_FIELD_ID => self.per_display_workspaces.as_ref(),
            _ => None,
        }
    }

    /// A host toggle write may start only for a field this host
    /// verified as a toggle. Unknown fields, fields this host does
    /// not have (`Ok(None)`), failed reads (`Err`, value unknown)
    /// and not-yet-loaded fields never become a host write.
    fn toggle_field_verified(&self, field_id: &str) -> bool {
        matches!(self.field_value(field_id), Some(Ok(Some(_))))
    }

    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The lane error when it belongs to `field_id` (each toggle card
    /// shows only its own field's failure, never another field's).
    pub(crate) fn error_for(&self, field_id: &str) -> Option<&str> {
        (self.error_field == Some(field_id))
            .then(|| self.error())
            .flatten()
    }

    fn set_field_value(&mut self, field_id: &str, value: Result<Option<bool>, String>) {
        match field_id {
            DEBUG_LOGGING_FIELD_ID => self.debug = Some(value),
            TOP_BAR_PAGER_FIELD_ID => self.top_bar_pager = Some(value),
            REPLACE_ACTIVITIES_BUTTON_FIELD_ID => {
                self.replace_activities_button = Some(value);
            }
            PER_DISPLAY_WORKSPACES_FIELD_ID => {
                self.per_display_workspaces = Some(value);
            }
            _ => {}
        }
    }

    pub(crate) fn redact(&self) -> bool {
        self.redact
    }

    pub(crate) fn destination(&self) -> &str {
        &self.destination
    }

    pub(crate) fn built(&self) -> Option<&BuiltArchive> {
        self.built.as_deref()
    }

    pub(crate) fn built_files(&self) -> &[ArchivedFile] {
        self.built
            .as_ref()
            .map_or(&[], |built| built.files.as_slice())
    }

    pub(crate) fn show_text(&self) -> bool {
        self.show_text
    }

    pub(crate) fn saved(&self) -> Option<&(PathBuf, u64)> {
        self.saved.as_ref()
    }

    pub(crate) fn export_busy(&self) -> bool {
        self.export_busy
    }

    pub(crate) fn export_error(&self) -> Option<&str> {
        self.export_error.as_deref()
    }

    pub(crate) fn apply(&mut self, message: Message) -> Vec<Effect> {
        match message {
            Message::HostToggle(field_id, value) => {
                if self.host_busy || self.export_busy || !self.toggle_field_verified(field_id) {
                    return Vec::new();
                }
                self.host_busy = true;
                self.error = None;
                self.error_field = None;
                vec![Effect::WriteHostField(field_id, value)]
            }
            Message::HostFinished(HostOutcome::Adopted {
                field_id, value, ..
            }) => {
                self.host_busy = false;
                self.set_field_value(field_id, value);
                self.error = None;
                self.error_field = None;
                Vec::new()
            }
            Message::HostFinished(HostOutcome::Failed {
                field_id,
                message,
                written,
                value,
            }) => {
                self.host_busy = false;
                self.set_field_value(field_id, value);
                // Landed writes are shown globally by the parent lane;
                // recording them here too would duplicate the text.
                if written {
                    self.error = None;
                    self.error_field = None;
                } else {
                    self.error = Some(message);
                    self.error_field = Some(field_id);
                }
                Vec::new()
            }
            Message::RedactToggle(redact) => {
                // Refused during build/save so the captured choice
                // behind a built or in-flight archive stays accurate.
                if self.export_busy {
                    return Vec::new();
                }
                self.redact = redact;
                // A built archive embeds the redact choice; changing
                // it invalidates the preview and any saved claim.
                if redact != self.built_redact {
                    self.built = None;
                    self.saved = None;
                }
                self.export_error = None;
                Vec::new()
            }
            Message::DestinationEdited(text) => {
                // Refused while an export flight (build or save) is in
                // progress: the destination captured for the save must
                // stay the one the saved marker reports.
                if self.export_busy {
                    return Vec::new();
                }
                self.destination = text;
                self.export_error = None;
                // The saved marker names the previous destination;
                // editing the path makes it untrue.
                self.saved = None;
                Vec::new()
            }
            Message::BuildExport => {
                if self.export_busy {
                    return Vec::new();
                }
                self.export_busy = true;
                self.export_error = None;
                self.saved = None;
                vec![Effect::BuildExport {
                    redact: self.redact,
                }]
            }
            Message::ExportBuilt(built, suggestion) => {
                self.export_busy = false;
                self.built_redact = self.redact;
                self.built = Some(built);
                // Seed from the worker-computed suggestion only while
                // the user has typed nothing (covers the load-failed
                // path where no load facts ever arrived).
                if self.destination.trim().is_empty()
                    && let Some(suggestion) = suggestion.filter(|s| !s.trim().is_empty())
                {
                    self.destination = suggestion;
                }
                Vec::new()
            }
            Message::ExportBuildFailed(message) => {
                self.export_busy = false;
                self.export_error = Some(message);
                Vec::new()
            }
            Message::SaveExport => {
                let (Some(built), false) = (self.built.clone(), self.export_busy) else {
                    return Vec::new();
                };
                let destination = self.destination.trim();
                if destination.is_empty() {
                    self.export_error = Some("Choose a destination first.".to_owned());
                    return Vec::new();
                }
                self.export_busy = true;
                self.export_error = None;
                vec![Effect::WriteExport {
                    built,
                    destination: PathBuf::from(destination),
                }]
            }
            Message::ExportSaved { path, size } => {
                self.export_busy = false;
                self.saved = Some((path, size));
                Vec::new()
            }
            Message::ExportSaveFailed(message) => {
                self.export_busy = false;
                self.export_error = Some(message);
                Vec::new()
            }
            Message::TogglePreview => {
                self.show_text = !self.show_text;
                Vec::new()
            }
            Message::RevealSaved => match &self.saved {
                Some((path, _)) => {
                    // A bare relative file has an empty parent: reveal
                    // the current directory instead of nothing.
                    let dir = path
                        .parent()
                        .filter(|parent| !parent.as_os_str().is_empty())
                        .map_or_else(|| PathBuf::from("."), std::path::Path::to_path_buf);
                    vec![Effect::OpenPath(dir)]
                }
                None => Vec::new(),
            },
            Message::CopySavedPath => match &self.saved {
                Some((path, _)) => {
                    vec![Effect::CopyPath(path.to_string_lossy().into_owned())]
                }
                None => Vec::new(),
            },
            Message::OpenFinished(Err(message)) => {
                self.export_error = Some(format!("Could not open the folder: {message}"));
                Vec::new()
            }
            Message::OpenFinished(Ok(())) => Vec::new(),
            Message::OpenLogs => match tiler_settings::diagnostics::collector::default_log_dir() {
                Some(dir) => vec![Effect::OpenPath(dir)],
                None => {
                    self.export_error = Some("Log folder is not available.".to_owned());
                    Vec::new()
                }
            },
        }
    }

    /// Adopt facts read with an initial/manual load. The destination
    /// suggestion arrives precomputed from the load worker; it seeds
    /// the field only while empty, never overwriting typed input.
    /// Fresh facts supersede any stale debug error left by an earlier
    /// failed write, so a successful reload never keeps showing it.
    pub(crate) fn on_facts(&mut self, facts: SystemFacts) {
        self.health = facts.health;
        self.debug = Some(facts.debug);
        self.top_bar_pager = Some(facts.top_bar_pager);
        self.replace_activities_button = Some(facts.replace_activities_button);
        self.error = None;
        self.error_field = None;
        if self.destination.trim().is_empty() && !facts.destination_suggestion.trim().is_empty() {
            self.destination = facts.destination_suggestion;
        }
    }
}
