//! System lane integration for the parent reducer: forwards
//! messages to the System child reducer, admits the debug-logging
//! host write only from a fully settled, clean state (the debug
//! field participates in the GNOME revision digest, so no ordinary
//! save may be in flight or queued behind it - and nothing queues:
//! a toggle offered while busy is simply refused), and adopts the
//! reread snapshot after a landed write. Read-only export work is
//! not serialised against ordinary editing. A child `impl State`
//! module like `keybindings_lane`.

use tiler_core::settings_catalog::SettingsPageId;

use super::system;
use super::{Effect, ErrorState, Message, State};

/// Platform field id for the host debug-logging toggle (the GNOME
/// backend's System-section field; participates in its revision
/// digest, which is why the write is serialised here).
pub(crate) const DEBUG_LOGGING_FIELD_ID: &str = "debug-logging";

impl State {
    /// Whether the debug-logging toggle may start a host write right
    /// now: loaded, ordinary draft clean, and every other lane
    /// settled (no load/readback, save, shortcut operation, recorder,
    /// debounce, recovery reread, export flight, or pending close).
    /// A toggle offered outside this state is refused outright -
    /// nothing queues, so Reload and CloseRequested can never be
    /// stranded behind a queued write and no draft is ever lost to
    /// one. The view renders the control from the same predicate.
    #[must_use]
    pub(crate) fn debug_toggle_admissible(&self) -> bool {
        self.loaded
            && !self.awaiting_reload
            && !self.loading
            && self.in_flight.is_none()
            && !self.close_pending
            && !self.debounce_pending
            && !self.system.debug_busy()
            && !self.system.export_busy()
            && !self.keybindings.busy()
            && self.pending_kb_effect.is_none()
            && self.recorder.settled()
            && matches!((&self.persisted, &self.draft), (Some(persisted), draft) if draft == persisted)
    }

    /// Forward one message to the System child reducer. The debug
    /// toggle is admitted only from a settled clean state (see
    /// `debug_toggle_admissible`); read-only export actions are
    /// honoured on the System page regardless of ordinary-lane state
    /// (the runner decides host support). Internal completions are
    /// never gated.
    pub(super) fn apply_system(&mut self, message: system::Message) -> Vec<Effect> {
        match &message {
            system::Message::DebugToggle(_) => {
                if self.page != SettingsPageId::System || !self.debug_toggle_admissible() {
                    return Vec::new();
                }
            }
            system::Message::BuildExport
            | system::Message::SaveExport
            | system::Message::OpenLogs
                if self.page != SettingsPageId::System =>
            {
                return Vec::new();
            }
            _ => {}
        }
        // A landed debug write carries the reread snapshot: adopt it
        // as the authoritative pair before anything else runs, the
        // same way a manual load adopts its snapshot. A write that
        // landed but could not be reread blocks further writes until
        // a manual reload re-establishes the pair, and cancels any
        // pending close.
        match &message {
            system::Message::DebugFinished(system::DebugOutcome::Adopted { loaded, .. }) => {
                let authoritative = loaded.settings.ordinary_draft();
                self.token = Some(loaded.token.clone());
                self.draft = authoritative.clone();
                self.persisted = Some(authoritative);
                self.loaded = true;
                self.awaiting_reload = false;
                self.edit_origin_page = None;
                self.hex_drafts.clear();
                self.hex_errors.clear();
                self.cancel_debounce();
                self.clear_saved();
            }
            system::Message::DebugFinished(system::DebugOutcome::Failed {
                message,
                written: true,
                ..
            }) => {
                if let Some(persisted) = self.persisted.clone() {
                    self.draft = persisted;
                }
                self.awaiting_reload = true;
                self.edit_origin_page = None;
                self.close_pending = false;
                // Global: `awaiting_reload` locks every page, so the
                // reason shows everywhere; manual reload clears it.
                self.error = Some(ErrorState {
                    text: message.clone(),
                    page: None,
                    field: None,
                });
                self.clear_saved();
            }
            _ => {}
        }
        let system_effects = self.system.apply(message);
        let mut effects: Vec<Effect> = system_effects.into_iter().map(Effect::System).collect();
        if !self.system.debug_busy() && !self.debounce_pending {
            self.try_start_save(&mut effects);
            if self.close_pending
                && self.in_flight.is_none()
                && !self.loading
                && !self.keybindings.busy()
                && self.pending_kb_effect.is_none()
            {
                effects.push(Effect::CloseWindow);
            }
        }
        effects
    }

    /// True only while a debug write is actually in flight. Nothing
    /// queues behind it, so ordinary saves simply wait for the
    /// completion (which re-runs `try_start_save` via `apply_system`).
    pub(super) fn system_write_busy(&self) -> bool {
        self.system.debug_busy()
    }

    /// Translate one System effect into an iced task. Backend work
    /// runs on the task's worker through the composed backend in the
    /// shared slot; with no backend composed the outcome is an honest
    /// failure and no host call happens.
    pub(super) fn system_task(&self, effect: system::Effect) -> iced::Task<Message> {
        let slot = self.backend.clone();
        match effect {
            system::Effect::WriteDebug(value) => {
                iced::Task::perform(async move { run_debug_write(&slot, value) }, |outcome| {
                    Message::System(Box::new(system::Message::DebugFinished(outcome)))
                })
            }
            system::Effect::BuildExport { redact } => {
                iced::Task::perform(async move { run_build_export(&slot, redact) }, |outcome| {
                    match outcome {
                        Ok((built, suggestion)) => Message::System(Box::new(
                            system::Message::ExportBuilt(built, Some(suggestion)),
                        )),
                        Err(message) => {
                            Message::System(Box::new(system::Message::ExportBuildFailed(message)))
                        }
                    }
                })
            }
            system::Effect::WriteExport { built, destination } => iced::Task::perform(
                async move {
                    // Report the actual written ZIP size from the
                    // write result, never a recomputed estimate.
                    tiler_settings::diagnostics::write_built_archive(&built, &destination)
                        .map(|report| (report.path, report.bytes))
                        .map_err(|error| error.to_string())
                },
                |outcome| match outcome {
                    Ok((path, size)) => {
                        Message::System(Box::new(system::Message::ExportSaved { path, size }))
                    }
                    Err(message) => {
                        Message::System(Box::new(system::Message::ExportSaveFailed(message)))
                    }
                },
            ),
            system::Effect::OpenPath(path) => {
                iced::Task::perform(async move { run_open_path(path) }, |outcome| {
                    Message::System(Box::new(system::Message::OpenFinished(outcome)))
                })
            }
            system::Effect::CopyPath(text) => iced::clipboard::write(text),
        }
    }
}

/// After a failed set, `None` means the reread shows the requested
/// value landed, so continue to adopt. Otherwise `Failed` with the
/// readback: differing stays usable, `None`/`Err` stays unavailable.
pub(crate) fn debug_outcome_after_failed_set(
    requested: bool,
    message: String,
    reread: Result<Option<bool>, String>,
) -> Option<system::DebugOutcome> {
    if matches!(reread, Ok(Some(value)) if value == requested) {
        return None;
    }
    Some(system::DebugOutcome::Failed {
        message,
        written: false,
        debug: reread,
    })
}

/// Write the debug field, then reread settings and debug state to
/// adopt a verified snapshot. Failures after a landed write report
/// `written: true`; a setter failure is classified by its reread.
fn run_debug_write(slot: &super::BackendSlot, value: bool) -> system::DebugOutcome {
    let Some(composed) = super::lock_backend(slot).clone() else {
        let message = "settings backend is unavailable".to_owned();
        return system::DebugOutcome::Failed {
            debug: Err(message.clone()),
            message,
            written: false,
        };
    };
    let backend = composed.backend.as_ref();
    let field_value = tiler_settings::host_backend::PlatformFieldValue::Toggle(value);
    if let Err(error) = backend.set_platform_field(DEBUG_LOGGING_FIELD_ID, field_value) {
        let message = error.to_string();
        let reread = backend
            .debug_logging_enabled()
            .map_err(|error| error.to_string());
        if let Some(outcome) = debug_outcome_after_failed_set(value, message, reread) {
            return outcome;
        }
        // Requested value landed despite the setter error: adopt below.
    }
    let loaded = backend.load_portable();
    let debug = backend
        .debug_logging_enabled()
        .map_err(|error| error.to_string());
    match loaded {
        Ok(loaded) => system::DebugOutcome::Adopted {
            loaded: Box::new(loaded),
            debug,
        },
        Err(error) => system::DebugOutcome::Failed {
            message: format!(
                "Debug logging was changed but the settings could not be reread ({error}); \
                 use Reload before making more changes."
            ),
            written: true,
            debug,
        },
    }
}

/// Build the diagnostics archive. With a composed backend the healthy
/// path runs (its control client supplies the daemon snapshot; a
/// failed settings load simply omits that entry). With no backend
/// composed, a GNOME-selected host falls back to the backend-less
/// offline export (logs, journal, daemon snapshot when reachable);
/// any other host is refused honestly.
fn run_build_export(
    slot: &super::BackendSlot,
    redact: bool,
) -> Result<
    (
        std::sync::Arc<tiler_settings::diagnostics::BuiltArchive>,
        String,
    ),
    String,
> {
    let version = env!("CARGO_PKG_VERSION");
    // Same source-revision filtering as the CLI export.
    let git_commit = option_env!("OMNITILER_SOURCE_REV").filter(|value| !value.is_empty());
    // Destination suggestion computed on this worker (its directory
    // probes stay off the Iced thread); the reducer seeds the field
    // with it only while the user has typed nothing - this is also
    // the seeding path when the settings load itself failed.
    let suggestion = tiler_settings::diagnostics::collector::default_diagnostics_destination()
        .to_string_lossy()
        .into_owned();
    let built = match super::lock_backend(slot).clone() {
        Some(composed) => tiler_settings::diagnostics::collector::build_gnome_export(
            composed.backend.as_ref(),
            redact,
            version,
            git_commit,
        ),
        None if tiler_settings::diagnostics::collector::gnome_host_selected() => {
            tiler_settings::diagnostics::collector::build_gnome_export_offline(
                redact, version, git_commit,
            )
        }
        None => {
            return Err("diagnostics export is not available on this host".to_owned());
        }
    }
    .map_err(|error| error.to_string())?;
    Ok((std::sync::Arc::new(built), suggestion))
}

/// Reveal a path with the desktop opener, off the UI thread: the
/// path is passed as one argument (no shell), so no quoting or
/// injection surface exists. A detached reaper thread waits on the
/// child so it never lingers as a zombie; spawn failure is reported
/// as the outcome.
fn run_open_path(path: std::path::PathBuf) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        // Hand xdg-open an absolute path: a relative one could be
        // read as an option when it starts with a dash, and the
        // bare "." reveal fallback needs a concrete directory.
        let absolute = absolute_for_open(&path);
        let mut child = std::process::Command::new("xdg-open")
            .arg(&absolute)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|error| error.to_string())?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = &path;
        Err("opening folders is not available on this platform".to_owned())
    }
}

/// Absolute form of `path` for the desktop opener: canonicalised
/// when it exists, else joined onto the current directory.
#[cfg(target_os = "linux")]
fn absolute_for_open(path: &std::path::Path) -> std::path::PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(path))
        .unwrap_or_else(|_| path.to_path_buf())
}
