//! System page lane: health summary, host debug-logging toggle, and
//! the diagnostics export. The debug toggle is a platform field, so
//! its write is serialised against ordinary saves by the parent
//! reducer (the field participates in the GNOME revision digest);
//! health and export reads are side-effect free apart from the
//! explicit archive write.

use std::path::PathBuf;
use std::sync::Arc;

use tiler_settings::diagnostics::{ArchivedFile, BuiltArchive};
use tiler_settings::host_backend::HealthCheckItem;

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
}

/// Result of one debug-logging write sequence.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum DebugOutcome {
    /// Write landed and the settings were reread; adopt the snapshot.
    Adopted {
        loaded: Box<tiler_settings::storage::LoadedSettings>,
        debug: Result<Option<bool>, String>,
    },
    /// Setter rejected, or write landed but settings reread failed
    /// (`written`). `debug` is the verified readback when available.
    Failed {
        message: String,
        written: bool,
        debug: Result<Option<bool>, String>,
    },
}

/// System-lane message, forwarded from `Message::System`.
#[derive(Debug, Clone)]
pub(crate) enum Message {
    DebugToggle(bool),
    DebugFinished(DebugOutcome),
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
            (Effect::WriteDebug(a), Effect::WriteDebug(b)) => a == b,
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
    WriteDebug(bool),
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
    debug_busy: bool,
    error: Option<String>,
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

    pub(crate) fn debug_busy(&self) -> bool {
        self.debug_busy
    }

    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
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
            Message::DebugToggle(value) => {
                if self.debug_busy || self.export_busy {
                    return Vec::new();
                }
                self.debug_busy = true;
                self.error = None;
                vec![Effect::WriteDebug(value)]
            }
            Message::DebugFinished(DebugOutcome::Adopted { debug, .. }) => {
                self.debug_busy = false;
                self.debug = Some(debug);
                self.error = None;
                Vec::new()
            }
            Message::DebugFinished(DebugOutcome::Failed {
                message,
                written,
                debug,
            }) => {
                self.debug_busy = false;
                self.debug = Some(debug);
                // Landed writes are shown globally by the parent lane;
                // recording them here too would duplicate the text.
                if written {
                    self.error = None;
                } else {
                    self.error = Some(message);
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
        self.error = None;
        if self.destination.trim().is_empty() && !facts.destination_suggestion.trim().is_empty() {
            self.destination = facts.destination_suggestion;
        }
    }
}
