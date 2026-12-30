//! System lane integration for the parent reducer: forwards
//! messages to the System child reducer, admits a host toggle write
//! (debug logging or a GNOME top-bar pager toggle) only from a fully
//! settled, clean state (the host fields participate in the GNOME
//! revision digest, so no ordinary save may be in flight or queued
//! behind one - and nothing queues: a toggle offered while busy is
//! simply refused), and adopts the reread snapshot after a landed
//! write. Read-only export work is not serialised against ordinary
//! editing. A child `impl State` module like `keybindings_lane`.

use tiler_core::settings_catalog::SettingsPageId;
use tiler_settings::host_backend::{
    PlatformFieldKind, PlatformSettingsSection, SettingsHostBackend,
};

use super::system;
use super::system::{
    DEBUG_LOGGING_FIELD_ID, PER_DISPLAY_WORKSPACES_FIELD_ID, REPLACE_ACTIVITIES_BUTTON_FIELD_ID,
    TOP_BAR_PAGER_FIELD_ID,
};
use super::{Effect, ErrorState, Message, State};

impl State {
    /// Whether a host toggle may start a host write right now:
    /// loaded, ordinary draft clean, and every other lane settled
    /// (no load/readback, save, shortcut operation, recorder,
    /// debounce, recovery reread, export flight, or pending close).
    /// A toggle offered outside this state is refused outright -
    /// nothing queues, so Reload and CloseRequested can never be
    /// stranded behind a queued write and no draft is ever lost to
    /// one. The view renders the controls from the same predicate.
    #[must_use]
    pub(crate) fn host_toggle_admissible(&self) -> bool {
        self.loaded
            && !self.awaiting_reload
            && !self.loading
            && self.in_flight.is_none()
            && !self.close_pending
            && !self.debounce_pending
            && !self.system.host_busy()
            && !self.system.export_busy()
            && !self.keybindings.busy()
            && self.pending_kb_effect.is_none()
            && self.recorder.settled()
            && matches!((&self.persisted, &self.draft), (Some(persisted), draft) if draft == persisted)
    }

    /// Forward one message to the System child reducer. A host toggle
    /// is admitted only from a settled clean state (see
    /// `host_toggle_admissible`); read-only export actions are
    /// honoured on the System page regardless of ordinary-lane state
    /// (the runner decides host support). Internal completions are
    /// never gated.
    pub(super) fn apply_system(&mut self, mut message: system::Message) -> Vec<Effect> {
        match &message {
            system::Message::HostToggle(field_id, _) => {
                // Each host toggle is admitted only from its one
                // owning page: per-display from Workspaces, every
                // other host toggle from System.
                let page_ok = if *field_id == PER_DISPLAY_WORKSPACES_FIELD_ID {
                    self.page == SettingsPageId::Workspaces
                } else {
                    self.page == SettingsPageId::System
                };
                if !page_ok || !self.host_toggle_admissible() {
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
        // A landed host write carries the reread snapshot: adopt it
        // as the authoritative pair before anything else runs, the
        // same way a manual load adopts its snapshot. A write that
        // landed but could not be reread blocks further writes until
        // a manual reload re-establishes the pair, and cancels any
        // pending close.
        match &mut message {
            system::Message::HostFinished(system::HostOutcome::Adopted {
                loaded,
                workspace_sections,
                ..
            }) => {
                if let Some(sections) = workspace_sections.take() {
                    self.workspace_sections = sections;
                }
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
            system::Message::HostFinished(system::HostOutcome::Failed {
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
        if !self.system.host_busy() && !self.debounce_pending {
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

    /// True only while a host write is actually in flight. Nothing
    /// queues behind it, so ordinary saves simply wait for the
    /// completion (which re-runs `try_start_save` via `apply_system`).
    pub(super) fn system_write_busy(&self) -> bool {
        self.system.host_busy()
    }

    /// Translate one System effect into an iced task. Backend work
    /// runs on the task's worker through the composed backend in the
    /// shared slot; with no backend composed the outcome is an honest
    /// failure and no host call happens.
    pub(super) fn system_task(&self, effect: system::Effect) -> iced::Task<Message> {
        let slot = self.backend.clone();
        match effect {
            system::Effect::WriteHostField(field_id, value) => iced::Task::perform(
                async move { run_host_write(&slot, field_id, value) },
                |outcome| Message::System(Box::new(system::Message::HostFinished(outcome))),
            ),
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
pub(crate) fn host_outcome_after_failed_set(
    field_id: &'static str,
    requested: bool,
    message: String,
    reread: Result<Option<bool>, String>,
) -> Option<system::HostOutcome> {
    if matches!(reread, Ok(Some(value)) if value == requested) {
        return None;
    }
    Some(system::HostOutcome::Failed {
        field_id,
        message,
        written: false,
        value: reread,
    })
}

/// Display label for one host toggle field, for write-outcome text.
fn host_field_label(field_id: &str) -> &str {
    match field_id {
        DEBUG_LOGGING_FIELD_ID => "Debug logging",
        TOP_BAR_PAGER_FIELD_ID => "Top-bar pager",
        REPLACE_ACTIVITIES_BUTTON_FIELD_ID => "Replace Activities button",
        PER_DISPLAY_WORKSPACES_FIELD_ID => "Workspaces per display",
        other => other,
    }
}

/// One toggle's honest read from its System descriptors: a toggle
/// descriptor is the verified value, an unavailable status is a
/// failed read (never a fabricated off), and an absent descriptor
/// means this host has no such setting.
fn descriptor_toggle(
    sections: &[PlatformSettingsSection],
    field_id: &str,
) -> Result<Option<bool>, String> {
    for field in sections.iter().flat_map(|section| section.fields.iter()) {
        if field.id == field_id {
            return match &field.kind {
                PlatformFieldKind::Toggle { value } => Ok(Some(*value)),
                PlatformFieldKind::ReadOnlyStatus { .. } => {
                    Err(format!("{field_id} state could not be read"))
                }
                PlatformFieldKind::Select { .. } => Ok(None),
            };
        }
    }
    Ok(None)
}

/// The two pager toggle reads for load facts, from one System
/// descriptor snapshot. Debug logging keeps its dedicated read in
/// `run_load`/`read_host_field`; these fields have no dedicated
/// backend read, so their descriptors are the honest source.
pub(crate) fn pager_toggles_from_sections(
    sections: &[PlatformSettingsSection],
) -> (Result<Option<bool>, String>, Result<Option<bool>, String>) {
    (
        descriptor_toggle(sections, TOP_BAR_PAGER_FIELD_ID),
        descriptor_toggle(sections, REPLACE_ACTIVITIES_BUTTON_FIELD_ID),
    )
}

/// The per-display toggle read for load facts, from one Workspaces
/// descriptor snapshot (its only honest read, like the pager toggles).
pub(crate) fn per_display_toggle_from_sections(
    sections: &[PlatformSettingsSection],
) -> Result<Option<bool>, String> {
    descriptor_toggle(sections, PER_DISPLAY_WORKSPACES_FIELD_ID)
}

/// Verified readback of one host toggle field, with the descriptor
/// snapshot it came from when those descriptors are the read (the
/// per-display toggle's Workspaces sections, adopted alongside the
/// write so sibling statuses refresh too; `None` for the dedicated
/// debug read and the System-page pager reads). Debug logging uses
/// its dedicated backend read (preserving the read error); the pager
/// toggles read from their System descriptors and the per-display
/// toggle from its Workspaces descriptors.
fn read_host_field(
    backend: &dyn SettingsHostBackend,
    field_id: &str,
) -> (
    Result<Option<bool>, String>,
    Option<Vec<PlatformSettingsSection>>,
) {
    if field_id == DEBUG_LOGGING_FIELD_ID {
        return (
            backend
                .debug_logging_enabled()
                .map_err(|error| error.to_string()),
            None,
        );
    }
    let per_display = field_id == PER_DISPLAY_WORKSPACES_FIELD_ID;
    let page = if per_display {
        SettingsPageId::Workspaces
    } else {
        SettingsPageId::System
    };
    let sections = backend.platform_sections(page);
    let value = descriptor_toggle(&sections, field_id);
    (value, per_display.then_some(sections))
}

/// Write one host toggle field, then reread settings and the field
/// to adopt a verified snapshot. Failures after a landed write
/// report `written: true`; a setter failure is classified by its
/// reread.
fn run_host_write(
    slot: &super::BackendSlot,
    field_id: &'static str,
    value: bool,
) -> system::HostOutcome {
    let Some(composed) = super::lock_backend(slot).clone() else {
        let message = "settings backend is unavailable".to_owned();
        return system::HostOutcome::Failed {
            field_id,
            value: Err(message.clone()),
            message,
            written: false,
        };
    };
    let backend = composed.backend.as_ref();
    let field_value = tiler_settings::host_backend::PlatformFieldValue::Toggle(value);
    if let Err(error) = backend.set_platform_field(field_id, field_value) {
        let message = error.to_string();
        let (reread, _) = read_host_field(backend, field_id);
        if let Some(outcome) = host_outcome_after_failed_set(field_id, value, message, reread) {
            return outcome;
        }
        // Requested value landed despite the setter error: adopt below.
    }
    let loaded = backend.load_portable();
    let (readback, workspace_sections) = read_host_field(backend, field_id);
    match loaded {
        Ok(loaded) => system::HostOutcome::Adopted {
            loaded: Box::new(loaded),
            field_id,
            value: readback,
            workspace_sections,
        },
        Err(error) => system::HostOutcome::Failed {
            field_id,
            message: format!(
                "{} was changed but the settings could not be reread ({error}); \
                 use Reload before making more changes.",
                host_field_label(field_id)
            ),
            written: true,
            value: readback,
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
