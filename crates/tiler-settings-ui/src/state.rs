//! Ordinary-settings view model: a pure reducer plus its effect runner.
//!
//! The reducer (`State::apply`) owns every ordinary-settings transition and
//! is pure: it consumes `Message`s and returns `Effect` data describing the
//! I/O the runner must perform. `State::update` translates effects into
//! `iced::Task`s; backend calls run inside those tasks (off the UI thread on
//! iced's thread-pool executor) and timer waits use `async_io::Timer`, never
//! a blocking sleep. Persistence goes only through
//! `SettingsHostBackend::load_portable` / `save_ordinary`; platform error
//! typing (GNOME stale revision, JSON stale revision) is classified in the
//! runner, outside the pure reducer. No host mutation happens here.
//!
//! Save policy (D6.2): ordinary edits save immediately under the optimistic
//! token from the last load; slider `Slide`s are coalesced by a 120 ms
//! trailing debounce and `Release` saves at once. A successful save is not
//! trusted on its own: the GNOME backend compares one snapshot, writes, then
//! returns the token of a fresh final snapshot, and that compare/write/read
//! is not atomic against independent writers (`save_draft` can therefore
//! return a token whose snapshot already contains an external sibling
//! change). So after every successful save the runner reloads, and the
//! reducer reconciles fail-closed before any further write: only a reread
//! whose token equals the save token and whose ordinary draft equals the
//! saved draft is a matching receipt (queued edits then already lie over
//! that same draft). Any mismatch adopts the actual values, discards all
//! queued edits, cancels any pending close, and shows conflict guidance;
//! the returned save token is never adopted blindly and nothing is ever
//! replayed across an external change. On conflict or failure the edits
//! are discarded, the authoritative state is reread before further
//! writes, and the write is never retried.
//!
//! Values shown are the loaded snapshot plus optimistic edits. In
//! particular nothing here claims a running owner adopted a saved value:
//! per-field adoption wording (including `Timing::Restart` fields) is the
//! catalog's `FieldDef::timing_help`, rendered by the view.
//!
//! GNOME exclusions: the GNOME backend stores every catalog field, but
//! the current GNOME runtime never adopts `workspace.mode` (the extension
//! ignores the freeform key; the effective scope derives from the Mutter
//! gate, which is exactly what the read-only Workspaces platform section
//! reports) and never adopts `output.cursor-warp` (omitted from the v4
//! snapshot always; see `gnome/src/runtime-state.ts`): the reducer hides
//! those fields in `value()` and rejects edits to them, so the UI cannot
//! present a save the runtime will ignore. For the same
//! reason there is no workspace restart callout on GNOME: `workspace.mode`
//! is not exposed at all there, and the live scope shown comes from the
//! Mutter read in `workspace_sections()`, not from a stored restart field.
//!
//! Shortcut (Keybindings) work runs on a disjoint staged lane
//! ([`keybindings`]): the parent serialises its effects against the
//! ordinary save+readback lane so shortcut writes can never race an
//! ordinary save, a pending close waits for an explicit shortcut
//! execute to settle, and queued ordinary edits flush once shortcut
//! work completes. Snapshot adoption/discard on the ordinary lane
//! resets `edit_origin_page` so stale edit origins never bind
//! feedback.
//!
//! Composition pairs each concrete backend with its support facts (see
//! `ComposedBackend`): the GNOME backend carries `GNOME_EXCLUDED_FIELDS`
//! from the moment it is composed, so loads inject the static slice
//! directly and support is never rediscovered from a display name.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tiler_core::settings_catalog::{self, SettingsPageId};
use tiler_settings::host_backend::{
    PlatformSettingsSection, SettingsBackendError, SettingsHostBackend,
};
use tiler_settings::schema_v2::{OrdinarySettingsDraft, PortableValue, RevisionToken};
use tiler_settings::storage::{LoadedSettings, SettingsStoreError};

mod capture;
pub(crate) mod keybindings;
mod keybindings_lane;
pub(crate) mod system;
mod system_lane;

pub(crate) use capture::RecorderView;

#[cfg(target_os = "linux")]
use tiler_settings::linux_gnome::GnomeSettingsError;

/// Trailing debounce for slider `Slide`s before they save. 120 ms is
/// long enough to coalesce a continuous drag into one trailing write
/// (no backend/subprocess burst per tick) and short enough that the
/// save still lands promptly after the drag settles.
pub(crate) const SLIDE_DEBOUNCE: Duration = Duration::from_millis(120);
/// How long the quiet inline "Saved" indicator stays visible. 2 s is
/// long enough to notice the confirmation and short enough that a
/// stale indicator does not linger over later edits.
pub(crate) const SAVED_TTL: Duration = Duration::from_secs(2);

/// Catalog fields the GNOME backend stores but the current GNOME runtime
/// never adopts, so the settings UI must not expose or edit them on
/// GNOME (see the module docs). Injected alongside the GNOME backend at
/// composition time; the reducer treats the list as data.
pub(crate) const GNOME_EXCLUDED_FIELDS: &[&str] = &[
    settings_catalog::FIELD_WORKSPACE_MODE,
    settings_catalog::FIELD_CURSOR_WARP,
];

/// A composed backend plus the support facts its concrete type supplies:
/// fields this host stores but never adopts. The pair is fixed at
/// composition time, so loads inject the static slice directly instead
/// of rediscovering support from a display name (and without a
/// per-load allocation to build the list).
#[derive(Clone)]
struct ComposedBackend {
    backend: Arc<dyn SettingsHostBackend>,
    excluded_fields: &'static [&'static str],
}

type BackendSlot = Arc<Mutex<Option<ComposedBackend>>>;

fn lock_backend(slot: &BackendSlot) -> std::sync::MutexGuard<'_, Option<ComposedBackend>> {
    slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Messages the view and the effect runner send to the reducer.
///
/// The first seven variants plus `Keybindings` are the view contract.
/// The rest are internal: widgets must not construct them.
#[derive(Debug, Clone)]
pub(crate) enum Message {
    /// Show another canonical page. Carries no feedback of its own.
    Navigate(SettingsPageId),
    /// A discrete edit (toggle, select, stepper): applies optimistically
    /// and saves immediately.
    Edit(&'static str, PortableValue),
    /// A live slider position: applies optimistically, saves after the
    /// trailing debounce.
    Slide(&'static str, PortableValue),
    /// The slider was released: save any pending slide immediately.
    Release(&'static str),
    /// Reread the authoritative settings once ordinary edits have settled.
    Reload,
    /// Keyboard focus traversal from the shell's global Tab handling:
    /// `true` means backwards (Shift+Tab), `false` forwards. The shell
    /// intercepts this before `State::update`; the pure reducer keeps no
    /// focus state and treats it as a no-op.
    TraverseFocus(bool),
    /// The user asked to close the window (the shell wires
    /// `window::close_requests` here with `exit_on_close_request(false)`).
    /// The reducer flushes any pending debounce, waits for the in-flight
    /// save and its reconcile plus any queued follow-up save, and only
    /// then emits `Effect::CloseWindow`, so made edits are never silently
    /// dropped. Unsubmitted hex text is not committed by closing. If the
    /// save or its reconciliation fails, the pending close is cancelled
    /// and the inline error stays visible; a fresh close afterwards
    /// closes normally without retrying the failed write.
    CloseRequested,
    /// Colour hex text being typed; retained verbatim, not yet validated.
    HexDraft(&'static str, String),
    /// Commit the hex text for one colour field (Enter in the view).
    CommitHex(&'static str),
    /// Internal: a load/reload finished.
    LoadFinished {
        purpose: LoadPurpose,
        outcome: LoadOutcome,
    },
    /// Internal: a save finished. `save_id` must match the save currently
    /// in flight or the completion is stale and ignored.
    SaveFinished {
        save_id: u64,
        outcome: SaveOutcome,
    },
    /// Internal: a debounce timer elapsed for this generation.
    DebounceElapsed(u64),
    /// Internal: the saved-indicator timer elapsed for this generation.
    SavedElapsed(u64),
    /// Keybindings-page message, forwarded to the staged shortcut
    /// reducer in [`keybindings`]. Its effects are serialised against
    /// the ordinary lane (see `apply_keybindings`).
    Keybindings(Box<keybindings::Message>),
    /// System-page message, forwarded to the System reducer in
    /// [`system`]. Its host toggle writes are serialised against the
    /// ordinary lane (see `apply_system`).
    System(Box<system::Message>),
    StartCapture(tiler_core::shortcuts::ActionId, Option<usize>),
    CaptureKey(u64, iced::keyboard::Event, Instant),
    CancelCapture(u64),
    CaptureManual(u64),
    WindowFocus(bool),
    CaptureLease(crate::capture_lease::Message),
}

/// Why a load was started; determines how its result is adopted.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum LoadPurpose {
    /// The boot load.
    Initial,
    /// User-requested `Reload`.
    Manual,
    /// Reread after a failed/conflicting save discarded its edits.
    AfterSaveFailure,
    /// Reread after a successful save to reconcile before further writes.
    ReconcileAfterSave {
        saved_draft: OrdinarySettingsDraft,
        saved_token: RevisionToken,
        origin_page: SettingsPageId,
    },
}

/// Load result as classified by the runner (plain data for the reducer).
/// `Ready` also carries the composition availability facts for this load:
/// fields to hide/reject on this host, and the host's current Workspaces
/// platform sections (read asynchronously with the load; read-only).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum LoadOutcome {
    Ready {
        loaded: Box<LoadedSettings>,
        excluded_fields: &'static [&'static str],
        /// Workspaces sections read with this load, only on initial/manual
        /// loads. `None` keeps the existing list (reconcile/after-failure
        /// readbacks must not re-read Mutter status on every save).
        workspace_sections: Option<Vec<PlatformSettingsSection>>,
        /// System facts read with this load, only on initial/manual
        /// loads. `None` keeps the existing System state.
        system_facts: Option<system::SystemFacts>,
    },
    Failed(String),
}

/// Save result as classified by the runner. `Saved` carries the backend's
/// returned token for reporting only; the reducer reconciles by reloading
/// rather than adopting it (see the module docs).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum SaveOutcome {
    Saved { token: RevisionToken },
    Conflict { message: String },
    Failed { message: String },
}

/// I/O the reducer asks the runner to perform. Pure data, so reducer tests
/// can assert the exact transition without an iced runtime or a backend.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Effect {
    Load(LoadPurpose),
    Save {
        save_id: u64,
        expected: RevisionToken,
        draft: OrdinarySettingsDraft,
    },
    Debounce {
        generation: u64,
    },
    SavedExpiry {
        generation: u64,
    },
    /// Close finished (all requested saves settled).
    CloseWindow,
    /// Run one staged-shortcut operation through the keybindings
    /// runner; the outcome returns as `Message::Keybindings`.
    Keybindings(keybindings::Effect),
    /// Run one System-lane operation through the system runner; the
    /// outcome returns as `Message::System`.
    System(system::Effect),
    CaptureLease(crate::capture_lease::Effect),
}

/// Why the header lock notice currently shows (see
/// [`State::edit_notice`]); `NotLoaded` reads "aren't available yet",
/// `Blocked` reads "can't be changed right now".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditNotice {
    NotLoaded,
    Blocked,
}

/// Inline error. `page: None` is global (load/unsupported) and shows on
/// every page; a page-bound error only shows while that page is current,
/// so feedback never appears on the wrong page.
#[derive(Debug, Clone)]
struct ErrorState {
    text: String,
    page: Option<SettingsPageId>,
    field: Option<&'static str>,
}

/// The one save currently in flight, with the exact draft snapshot it is
/// writing. Later edits diverge from this snapshot and are the queue the
/// post-save reconcile saves (matching receipt) or discards (mismatch).
#[derive(Debug, Clone)]
struct InFlight {
    save_id: u64,
    draft: OrdinarySettingsDraft,
    origin_page: SettingsPageId,
}

/// Ordinary-settings view model. The view reads `page`/`value` and the
/// feedback getters; all changes arrive as `Message`s through `update`.
pub(crate) struct State {
    page: SettingsPageId,
    loading: bool,
    /// Purpose of the load currently in flight, if any. Gates edits
    /// while a read-only manual/after-failure load runs.
    loading_purpose: Option<LoadPurpose>,
    loaded: bool,
    /// Authoritative state must be reread before any further write.
    awaiting_reload: bool,
    /// A close was requested; finish pending saves, then close.
    close_pending: bool,
    /// Optimistic values: authoritative base plus unconfirmed edits.
    draft: OrdinarySettingsDraft,
    /// Last authoritative snapshot (from a load or a post-save reconcile).
    persisted: Option<OrdinarySettingsDraft>,
    token: Option<RevisionToken>,
    error: Option<ErrorState>,
    saved: bool,
    saved_generation: u64,
    saved_page: Option<SettingsPageId>,
    /// Page the latest unconfirmed edit was made on, recorded at edit
    /// time. A save started later (debounce expiry, release, or the
    /// post-reconcile follow-up for queued edits) binds its "Saved"
    /// and save-originated errors to this page, not to whichever page
    /// is current when the save happens to start.
    edit_origin_page: Option<SettingsPageId>,
    slide_generation: u64,
    debounce_pending: bool,
    save_generation: u64,
    in_flight: Option<InFlight>,
    hex_drafts: BTreeMap<&'static str, String>,
    hex_errors: BTreeMap<&'static str, String>,
    /// Fields stored but never adopted on this host; hidden and refused.
    excluded_fields: &'static [&'static str],
    /// Current read-only Workspaces platform sections from the last load.
    workspace_sections: Vec<PlatformSettingsSection>,
    backend: BackendSlot,
    /// Staged shortcut state for the Keybindings page (disjoint lane).
    keybindings: keybindings::State,
    recorder: capture::Recorder,
    /// The one shortcut effect waiting for the ordinary lane to
    /// settle (the child reducer allows a single operation in
    /// flight, so one slot is the whole queue).
    pending_kb_effect: Option<keybindings::Effect>,
    /// System-page state (health, host toggles, diagnostics export).
    /// A host toggle write is never queued: it is admitted only from
    /// a settled clean state and nothing waits behind it.
    system: system::State,
}

impl Default for State {
    fn default() -> Self {
        Self {
            page: SettingsPageId::Tiling,
            loading: false,
            loading_purpose: None,
            loaded: false,
            awaiting_reload: false,
            close_pending: false,
            draft: OrdinarySettingsDraft::default(),
            persisted: None,
            token: None,
            error: None,
            saved: false,
            saved_generation: 0,
            saved_page: None,
            edit_origin_page: None,
            slide_generation: 0,
            debounce_pending: false,
            save_generation: 0,
            in_flight: None,
            hex_drafts: BTreeMap::new(),
            hex_errors: BTreeMap::new(),
            excluded_fields: &[],
            workspace_sections: Vec::new(),
            backend: Arc::new(Mutex::new(None)),
            keybindings: keybindings::State::default(),
            recorder: capture::Recorder::default(),
            pending_kb_effect: None,
            system: system::State::new(),
        }
    }
}

impl State {
    /// Boot the iced application: a loading state plus the task that
    /// composes the platform backend on a worker thread and loads.
    pub(crate) fn boot() -> (State, iced::Task<Message>) {
        let mut state = State {
            loading: true,
            loading_purpose: Some(LoadPurpose::Initial),
            ..State::default()
        };
        let task = state.effect_task(Effect::Load(LoadPurpose::Initial));
        (state, task)
    }

    /// Reducer entry point for the shell: apply the message, then run the
    /// resulting effects as iced tasks.
    pub(crate) fn update(&mut self, mut message: Message) -> iced::Task<Message> {
        // The event stream can queue keys or timer ticks while the UI
        // thread is stalled. Evaluate lease validity when handling them.
        if let Message::CaptureKey(_, _, now)
        | Message::CaptureLease(crate::capture_lease::Message::RenewTimerElapsed {
            now, ..
        }) = &mut message
        {
            *now = Instant::now();
        }
        // `TraverseFocus` never reaches here in production: the shell
        // intercepts it to chain focus traversal with revealing the
        // focused widget. If forwarded anyway, `apply` no-ops it.
        let effects = self.apply(message);
        if effects.is_empty() {
            return iced::Task::none();
        }
        iced::Task::batch(
            effects
                .into_iter()
                .map(|effect| self.effect_task(effect))
                .collect::<Vec<_>>(),
        )
    }

    /// Current canonical page.
    #[must_use]
    pub(crate) fn page(&self) -> SettingsPageId {
        self.page
    }

    /// Optimistic value for one field (authoritative base plus edits not
    /// yet confirmed). `None` before the first successful load, for
    /// unknown field IDs, and for fields this host stores but never
    /// adopts (see `GNOME_EXCLUDED_FIELDS` on GNOME).
    #[must_use]
    pub(crate) fn value(&self, field_id: &str) -> Option<PortableValue> {
        if !self.loaded || self.is_excluded(field_id) {
            return None;
        }
        self.draft.get(field_id)
    }

    /// Current Workspaces platform sections (on GNOME: the read-only
    /// Mutter scope status plus, on GNOME 50+, the per-display toggle),
    /// as read with the last successful load. Empty before the first
    /// load. The view renders statuses read-only; the per-display
    /// toggle is the one writable field and goes through the System
    /// host-write lane.
    #[must_use]
    pub(crate) fn workspace_sections(&self) -> &[PlatformSettingsSection] {
        &self.workspace_sections
    }

    /// Staged shortcut state for the Keybindings page.
    #[must_use]
    pub(crate) fn keybindings(&self) -> &keybindings::State {
        &self.keybindings
    }

    /// Whether an authoritative ordinary snapshot is currently held
    /// (false before the first successful load and after a failed
    /// initial load).
    #[must_use]
    pub(crate) fn has_loaded_settings(&self) -> bool {
        self.loaded
    }

    /// Only confirm on Keybindings while both lanes are idle and no close
    /// is pending, so a host write cannot queue behind ordinary activity.
    /// A loaded, editable state is required too: a confirm delivered
    /// while awaiting reload (or before any snapshot) must not start a
    /// host write the view would no longer show as available.
    #[must_use]
    pub(crate) fn shortcut_confirmation_available(&self) -> bool {
        self.page == SettingsPageId::Keybindings
            && self.loaded
            && !self.awaiting_reload
            && !self.loading
            && self.in_flight.is_none()
            && !self.close_pending
            && !self.keybindings.busy()
            && self.pending_kb_effect.is_none()
            && !self.system_write_busy()
            && self.recorder.settled()
    }

    /// System-page state for the view.
    #[must_use]
    pub(crate) fn system(&self) -> &system::State {
        &self.system
    }

    fn is_excluded(&self, field_id: &str) -> bool {
        self.excluded_fields.contains(&field_id)
    }

    /// True only until the first authoritative snapshot arrives. Later
    /// background loads (reloads, post-save readbacks) do not replace the
    /// page or disturb focus/preview.
    #[must_use]
    pub(crate) fn is_loading(&self) -> bool {
        self.loading && !self.loaded
    }

    /// True while edits cannot be accepted: authoritative state must be
    /// reread (`awaiting_reload`), a read-only manual/after-failure load
    /// is in flight, or a close is pending. Rejected edits change nothing
    /// and leave any existing error untouched. Edits during a save flight
    /// or its reconcile readback are accepted and queued, so those states
    /// are not unavailable.
    fn saving_unavailable(&self) -> bool {
        self.awaiting_reload
            || self.close_pending
            || self.system.host_busy()
            || matches!(
                self.loading_purpose,
                Some(LoadPurpose::Manual | LoadPurpose::AfterSaveFailure)
            )
    }

    /// Whether a mutable control may accept edits right now: the same
    /// eligibility the reducer enforces (edits queue during save flights
    /// and reconcile readbacks; none are accepted in blocked
    /// reload/recovery or closing states). Per-field host exclusions are
    /// separate: excluded fields already read as `None` from `value()`.
    #[must_use]
    pub(crate) fn can_edit(&self) -> bool {
        self.loaded && !self.saving_unavailable()
    }

    /// Why the page header shows the "can't be changed right now"
    /// notice, when it does. `None` means no notice: a short write of
    /// our own in flight (a host-toggle write) disables editing
    /// without the notice, so toggling a System host field never
    /// inserts the notice at the top and shifts every field down and
    /// back. Real blocks (not loaded yet, authoritative state must
    /// be reread, a read-only reload in flight, or a close pending)
    /// still show it.
    #[must_use]
    pub(crate) fn edit_notice(&self) -> Option<EditNotice> {
        if !self.loaded {
            return Some(EditNotice::NotLoaded);
        }
        if self.awaiting_reload
            || self.close_pending
            || matches!(
                self.loading_purpose,
                Some(LoadPurpose::Manual | LoadPurpose::AfterSaveFailure)
            )
        {
            return Some(EditNotice::Blocked);
        }
        None
    }

    /// Inline error for the current page, if any. Save-originated errors
    /// are bound to the page the saved edit was made on; load and
    /// unsupported errors are global. A retained hex correction for a
    /// field on this page shows when no other error is present.
    #[must_use]
    pub(crate) fn error(&self) -> Option<&str> {
        if let Some(error) = &self.error {
            match error.page {
                None => return Some(&error.text),
                Some(page) if page == self.page => return Some(&error.text),
                Some(_) => {}
            }
        }
        self.hex_errors
            .iter()
            .find(|(field, _)| field_page(field) == Some(self.page))
            .map(|(_, text)| text.as_str())
    }

    /// The quiet "Saved" indicator: visible only on the page the saved
    /// edit was made on, and only until its TTL elapses.
    #[must_use]
    pub(crate) fn saved_visible(&self) -> bool {
        self.saved && self.saved_page == Some(self.page)
    }

    /// Uncommitted hex text retained for one field, if any.
    #[must_use]
    pub(crate) fn hex_draft(&self, field_id: &str) -> Option<&str> {
        self.hex_drafts.get(field_id).map(String::as_str)
    }

    /// Retained correction for a refused hex commit on one field.
    #[must_use]
    pub(crate) fn hex_error(&self, field_id: &str) -> Option<&str> {
        self.hex_errors.get(field_id).map(String::as_str)
    }

    /// Pure reducer: apply one message, return the effects to run. No I/O,
    /// no clock, no backend access - timer completions arrive as messages.
    pub(crate) fn apply(&mut self, message: Message) -> Vec<Effect> {
        let mut effects = match message {
            Message::Navigate(page) => {
                let mut effects = if page != self.page {
                    self.dismiss_recorder()
                } else {
                    Vec::new()
                };
                self.page = page;
                if page == SettingsPageId::Keybindings && !self.close_pending {
                    // Lazy-load shortcuts on first entry. Before the
                    // initial load composes the backend this only
                    // records the want; `on_load_finished` flushes it.
                    let kb_effects = self.keybindings.on_enter(self.loaded);
                    for effect in kb_effects {
                        self.dispatch_kb_effect(effect, &mut effects);
                    }
                }
                effects
            }
            Message::Edit(field, value) => {
                let mut effects = Vec::new();
                if self.edit_now(field, value) {
                    self.cancel_debounce();
                    self.try_start_save(&mut effects);
                }
                effects
            }
            Message::Slide(field, value) => {
                let mut effects = Vec::new();
                if self.edit_now(field, value) {
                    self.slide_generation = self.slide_generation.wrapping_add(1);
                    self.debounce_pending = true;
                    effects.push(Effect::Debounce {
                        generation: self.slide_generation,
                    });
                }
                effects
            }
            Message::Release(field) => {
                let mut effects = Vec::new();
                if self.loaded
                    && !self.saving_unavailable()
                    && !self.is_excluded(field)
                    && settings_catalog::find_field(field).is_some()
                {
                    self.cancel_debounce();
                    self.try_start_save(&mut effects);
                }
                effects
            }
            Message::TraverseFocus(_) => {
                // The shell handles focus traversal (chained with widget
                // reveal) before delegating to `State::update`. No
                // reducer state changes for focus traversal.
                Vec::new()
            }
            Message::CloseRequested => {
                if self.close_pending {
                    return Vec::new();
                }
                self.close_pending = true;
                if !self.loaded {
                    // Nothing could have been edited yet; abandon the
                    // startup load and close now.
                    return vec![Effect::CloseWindow];
                }
                // Retire any queued read-only preview now, before the
                // save flush below and before the post-save reconcile
                // runs: settling it later (e.g. in drain, after
                // reconcile) would leave the reconcile's save blocked
                // behind the still-busy preview and strand queued
                // ordinary edits with no save or close to follow.
                self.settle_droppable_pending_preview();
                // Flush a pending debounce now. Unsubmitted hex text is
                // deliberately not committed: it never entered the draft.
                self.cancel_debounce();
                let mut effects = self.dismiss_recorder();
                self.try_start_save(&mut effects);
                if !effects.is_empty()
                    || self.in_flight.is_some()
                    || self.loading
                    || self.keybindings.busy()
                    || self.pending_kb_effect.is_some()
                    || self.system_write_busy()
                {
                    // A save/reconcile/reload or an explicit shortcut
                    // execute is already running; its completion
                    // handler finishes the close.
                    return effects;
                }
                // An awaiting-reload state here is clean (queued edits are
                // discarded when that state is entered), so falling
                // through to close retries no write.
                vec![Effect::CloseWindow]
            }
            Message::Reload => {
                // Only from a settled, clean state: never strand a
                // pending debounce drag or unsaved edits across the
                // reread that would silently discard them. The
                // awaiting-reload state is clean by construction, so
                // this remains the recovery path out of it.
                let dirty = self
                    .persisted
                    .as_ref()
                    .is_some_and(|persisted| self.draft != *persisted);
                if self.loading
                    || self.in_flight.is_some()
                    || self.keybindings.busy()
                    || self.pending_kb_effect.is_some()
                    || self.system_write_busy()
                    || self.close_pending
                    || self.debounce_pending
                    || dirty
                {
                    return Vec::new();
                }
                self.loading_purpose = Some(LoadPurpose::Manual);
                self.loading = true;
                vec![Effect::Load(LoadPurpose::Manual)]
            }
            Message::HexDraft(field, text) => {
                if self.is_excluded(field) || self.saving_unavailable() {
                    return Vec::new();
                }
                self.hex_errors.remove(field);
                if self
                    .error
                    .as_ref()
                    .is_some_and(|error| error.field == Some(field))
                {
                    self.error = None;
                }
                self.hex_drafts.insert(field, text);
                Vec::new()
            }
            Message::CommitHex(field) => {
                let mut effects = Vec::new();
                let Some(text) = self.hex_drafts.get(field).cloned() else {
                    return effects;
                };
                if !self.loaded || self.is_excluded(field) || self.saving_unavailable() {
                    return effects;
                }
                let normalized = normalize_hex(&text);
                match self.draft.set(field, PortableValue::Text(normalized)) {
                    Ok(()) => {
                        self.edit_origin_page = Some(self.page);
                        self.hex_drafts.remove(field);
                        self.hex_errors.remove(field);
                        if self
                            .error
                            .as_ref()
                            .is_some_and(|error| error.field == Some(field))
                        {
                            self.error = None;
                        }
                        self.clear_saved();
                        self.cancel_debounce();
                        self.try_start_save(&mut effects);
                    }
                    Err(refusal) => {
                        // Draft unchanged (validation refuses before any
                        // mutation); retain the text and the correction.
                        let text = refusal.to_string();
                        self.hex_errors.insert(field, text.clone());
                        self.error = Some(ErrorState {
                            text,
                            page: field_page(field).or(Some(self.page)),
                            field: Some(field),
                        });
                    }
                }
                effects
            }
            Message::LoadFinished { purpose, outcome } => self.on_load_finished(purpose, outcome),
            Message::SaveFinished { save_id, outcome } => self.on_save_finished(save_id, outcome),
            Message::Keybindings(message) => self.apply_keybindings(*message),
            Message::System(message) => self.apply_system(*message),
            Message::StartCapture(action, slot) => self.start_capture(action, slot),
            Message::CaptureKey(generation, event, now) => {
                self.capture_key(generation, &event, now)
            }
            Message::CancelCapture(generation) => self.cancel_capture(generation),
            Message::CaptureManual(generation) => self.capture_manual(generation),
            Message::WindowFocus(focused) => self.capture_window_focus(focused),
            Message::CaptureLease(message) => self.capture_lease_finished(message),
            Message::DebounceElapsed(generation) => {
                let mut effects = Vec::new();
                if generation == self.slide_generation && self.debounce_pending {
                    self.debounce_pending = false;
                    self.try_start_save(&mut effects);
                }
                effects
            }
            Message::SavedElapsed(generation) => {
                if generation == self.saved_generation {
                    self.saved = false;
                }
                Vec::new()
            }
        };
        // Never close over a shortcut operation in flight or queued,
        // or a host toggle write in flight: its completion
        // handler emits the close once it settles.
        if self.keybindings.busy()
            || self.pending_kb_effect.is_some()
            || self.system_write_busy()
            || !self.recorder.settled()
        {
            effects.retain(|effect| !matches!(effect, Effect::CloseWindow));
        }
        effects
    }

    /// Validate and apply one optimistic edit to the draft. On refusal the
    /// draft is untouched and an inline error is set; returns whether the
    /// edit applied. Successful application clears any hex draft/error for
    /// the same field and hides the "Saved" indicator.
    fn edit_now(&mut self, field: &'static str, value: PortableValue) -> bool {
        if !self.loaded {
            return false;
        }
        if self.saving_unavailable() {
            // Doomed edit: change nothing, preserve any existing error.
            return false;
        }
        if self.is_excluded(field) {
            self.error = Some(ErrorState {
                text: format!("{field} cannot be changed on this desktop."),
                page: field_page(field).or(Some(self.page)),
                field: Some(field),
            });
            return false;
        }
        match self.draft.set(field, value) {
            Ok(()) => {
                self.edit_origin_page = Some(self.page);
                self.hex_drafts.remove(field);
                self.hex_errors.remove(field);
                if self
                    .error
                    .as_ref()
                    .is_some_and(|error| error.field == Some(field))
                {
                    self.error = None;
                }
                self.clear_saved();
                true
            }
            Err(refusal) => {
                self.error = Some(ErrorState {
                    text: refusal.to_string(),
                    page: field_page(field).or(Some(self.page)),
                    field: Some(field),
                });
                false
            }
        }
    }

    fn cancel_debounce(&mut self) {
        self.debounce_pending = false;
        self.slide_generation = self.slide_generation.wrapping_add(1);
    }

    fn clear_saved(&mut self) {
        self.saved = false;
        self.saved_generation = self.saved_generation.wrapping_add(1);
    }

    /// Start the single in-flight save if there is anything unconfirmed to
    /// write. Blocked while loading, while a save is in flight (the
    /// completion handler saves the queue), and while authoritative state
    /// must be reread first.
    fn try_start_save(&mut self, effects: &mut Vec<Effect>) {
        if !self.loaded
            || self.loading
            || self.awaiting_reload
            || self.in_flight.is_some()
            || self.keybindings.busy()
            || self.pending_kb_effect.is_some()
            || self.system_write_busy()
        {
            return;
        }
        let (Some(persisted), Some(token)) = (&self.persisted, &self.token) else {
            return;
        };
        if self.draft == *persisted {
            return;
        }
        let expected = token.clone();
        self.save_generation = self.save_generation.wrapping_add(1);
        let save_id = self.save_generation;
        self.clear_saved();
        self.in_flight = Some(InFlight {
            save_id,
            draft: self.draft.clone(),
            origin_page: self.edit_origin_page.unwrap_or(self.page),
        });
        effects.push(Effect::Save {
            save_id,
            expected,
            draft: self.draft.clone(),
        });
    }

    fn on_load_finished(&mut self, purpose: LoadPurpose, outcome: LoadOutcome) -> Vec<Effect> {
        let was_ready = matches!(outcome, LoadOutcome::Ready { .. });
        let mut effects = match outcome {
            LoadOutcome::Ready {
                loaded,
                excluded_fields,
                workspace_sections,
                system_facts,
            } => self.on_load_ready(
                purpose,
                *loaded,
                excluded_fields,
                workspace_sections,
                system_facts,
            ),
            LoadOutcome::Failed(message) => self.on_load_failed(purpose, message),
        };
        // A completed ordinary load may have composed the backend the
        // Keybindings page was waiting on, and settling the ordinary
        // lane frees the serialisation lane for queued shortcut work.
        // Once a close is pending no lazy load starts: the close
        // completes from the reconcile above instead.
        if was_ready && !self.close_pending && self.page == SettingsPageId::Keybindings {
            let kb_effects = self.keybindings.on_backend_ready();
            for effect in kb_effects {
                self.dispatch_kb_effect(effect, &mut effects);
            }
        }
        self.drain_kb_effects(&mut effects);
        effects
    }

    fn on_load_ready(
        &mut self,
        purpose: LoadPurpose,
        loaded: LoadedSettings,
        excluded_fields: &'static [&'static str],
        workspace_sections: Option<Vec<PlatformSettingsSection>>,
        system_facts: Option<system::SystemFacts>,
    ) -> Vec<Effect> {
        self.excluded_fields = excluded_fields;
        if let Some(sections) = workspace_sections {
            self.workspace_sections = sections;
            // The per-display toggle's verified read rides these
            // descriptors; keep the host-write lane's copy in step.
            let per_display =
                system_lane::per_display_toggle_from_sections(&self.workspace_sections);
            self.system.set_per_display_workspaces(per_display);
        }
        if let Some(facts) = system_facts {
            self.system.on_facts(facts);
        }
        let authoritative = loaded.settings.ordinary_draft();
        let new_token = loaded.token.clone();
        let refusal_note = loaded.refusals.first().map(|refusal| refusal.to_string());
        self.loading = false;
        self.loading_purpose = None;
        match purpose {
            LoadPurpose::Initial | LoadPurpose::Manual => {
                self.in_flight = None;
                self.hex_drafts.clear();
                self.hex_errors.clear();
                self.error = refusal_note.map(|text| ErrorState {
                    text,
                    page: None,
                    field: None,
                });
                self.loaded = true;
                self.awaiting_reload = false;
                self.edit_origin_page = None;
                self.token = Some(new_token);
                self.cancel_debounce();
                self.clear_saved();
                // Manual/initial loads read only: adopt the authoritative
                // snapshot (discarding any edits, including any made
                // while this load was in flight). A pending close then
                // simply completes - it never rebases edits across a
                // reread or writes on the strength of one.
                self.draft = authoritative.clone();
                self.persisted = Some(authoritative);
                if self.close_pending {
                    vec![Effect::CloseWindow]
                } else {
                    Vec::new()
                }
            }
            LoadPurpose::AfterSaveFailure => {
                // Edits were already discarded when the save failed; adopt
                // the reread snapshot, dropping hex text whose field's
                // authoritative value moved.
                self.clear_hex_for_changed_fields(&authoritative);
                self.draft = authoritative.clone();
                self.persisted = Some(authoritative);
                self.token = Some(new_token);
                self.loaded = true;
                self.awaiting_reload = false;
                self.edit_origin_page = None;
                // Keep the save guidance visible after the reread lands.
                if self.error.is_none() {
                    self.error = refusal_note.map(|text| ErrorState {
                        text,
                        page: None,
                        field: None,
                    });
                }
                if self.close_pending {
                    vec![Effect::CloseWindow]
                } else {
                    Vec::new()
                }
            }
            LoadPurpose::ReconcileAfterSave {
                saved_draft,
                saved_token,
                origin_page,
            } => self.reconcile(
                authoritative,
                new_token,
                &saved_draft,
                saved_token,
                origin_page,
                refusal_note,
            ),
        }
    }

    fn on_load_failed(&mut self, purpose: LoadPurpose, message: String) -> Vec<Effect> {
        self.loading = false;
        self.loading_purpose = None;
        match purpose {
            LoadPurpose::Initial => {
                self.loaded = false;
                self.error = Some(ErrorState {
                    text: message,
                    page: None,
                    field: None,
                });
            }
            LoadPurpose::Manual => {
                // Keep the current draft; only the reload failed. Clear
                // any "Saved" so it cannot show alongside the error.
                self.clear_saved();
                self.error = Some(ErrorState {
                    text: format!("Could not reload settings: {message}"),
                    page: None,
                    field: None,
                });
            }
            LoadPurpose::AfterSaveFailure => {
                self.awaiting_reload = true;
                // Global, not bound to the save's origin page: this state
                // locks editing on every page, so the explanation and the
                // Reload recovery must be visible on every page too.
                self.error = Some(ErrorState {
                    text: format!(
                        "The latest saved settings could not be reloaded ({message}); \
                         use Reload before making more changes."
                    ),
                    page: None,
                    field: None,
                });
            }
            LoadPurpose::ReconcileAfterSave { saved_draft, .. } => {
                // Verification itself failed, so nothing about the write
                // is adopted: the last verified token/ordinary pair stays
                // intact (the returned save token and the proposed draft
                // are not fabricated into an authoritative pair). Queued
                // edits are discarded and further writes block until a
                // manual reload (read-only) re-establishes the pair.
                let verified = self.persisted.clone();
                self.clear_hex_for_changed_fields(verified.as_ref().unwrap_or(&saved_draft));
                self.cancel_debounce();
                self.draft = verified.unwrap_or_default();
                self.awaiting_reload = true;
                self.edit_origin_page = None;
                self.clear_saved();
                self.error = Some(ErrorState {
                    text: "Your change may have been saved, but the latest \
                           settings could not be reread to verify it. \
                           Reload before making more changes."
                        .to_owned(),
                    // Global like the after-failure arm above: this state
                    // locks editing everywhere until a manual reload.
                    page: None,
                    field: None,
                });
            }
        }
        // A load failure during a pending close cancels the close (the
        // error above stays visible) instead of closing over an
        // unverified state or looping reloads. A fresh close afterwards
        // restarts the close flow from settled state.
        self.close_pending = false;
        if self.awaiting_reload {
            self.dismiss_recorder()
        } else {
            Vec::new()
        }
    }

    fn on_save_finished(&mut self, save_id: u64, outcome: SaveOutcome) -> Vec<Effect> {
        let Some(in_flight) = self.in_flight.clone() else {
            return Vec::new();
        };
        if in_flight.save_id != save_id {
            return Vec::new();
        }
        self.in_flight = None;
        match outcome {
            SaveOutcome::Saved { token } => {
                // Do not adopt the returned token yet: reload and reconcile
                // first (see module docs), then save any queued edits.
                let purpose = LoadPurpose::ReconcileAfterSave {
                    saved_draft: in_flight.draft,
                    saved_token: token,
                    origin_page: in_flight.origin_page,
                };
                self.loading_purpose = Some(purpose.clone());
                self.loading = true;
                vec![Effect::Load(purpose)]
            }
            SaveOutcome::Conflict { message } => self.discard_edits_and_reload(
                in_flight.origin_page,
                format!(
                    "{message} Your change was not saved and was discarded; \
                         the latest saved settings are being reloaded."
                ),
            ),
            SaveOutcome::Failed { message } => self.discard_edits_and_reload(
                in_flight.origin_page,
                format!(
                    "This change could not be saved completely ({message}). \
                         Part of it may already be saved, so your unsaved \
                         changes were discarded and the latest saved \
                         settings are being reloaded."
                ),
            ),
        }
    }

    /// Conflict/failure path: drop every unconfirmed edit, show guidance on
    /// the save's origin page, and reread authoritative state. The failed
    /// write is never retried.
    fn discard_edits_and_reload(
        &mut self,
        origin_page: SettingsPageId,
        message: String,
    ) -> Vec<Effect> {
        // A failed save cancels any pending close: the window must not
        // disappear on a refused save and silently lose the intent. The
        // error stays visible on the origin page; a fresh close after
        // the reread lands closes normally (the draft is clean by then,
        // so nothing is retried).
        self.close_pending = false;
        self.cancel_debounce();
        if let Some(persisted) = self.persisted.clone() {
            self.clear_hex_for_changed_fields(&persisted);
            self.draft = persisted;
        }
        self.awaiting_reload = true;
        self.edit_origin_page = None;
        self.loading_purpose = Some(LoadPurpose::AfterSaveFailure);
        self.loading = true;
        self.clear_saved();
        self.error = Some(ErrorState {
            text: message,
            page: Some(origin_page),
            field: None,
        });
        let mut effects = self.dismiss_recorder();
        effects.push(Effect::Load(LoadPurpose::AfterSaveFailure));
        effects
    }

    /// Remove hex draft/error entries for fields whose draft value differs
    /// from `authoritative` (their edits are being discarded/replaced).
    fn clear_hex_for_changed_fields(&mut self, authoritative: &OrdinarySettingsDraft) {
        let changed: Vec<&'static str> = catalog_fields()
            .filter(|field| self.draft.get(field) != authoritative.get(field))
            .collect();
        for field in changed {
            self.hex_drafts.remove(field);
            self.hex_errors.remove(field);
        }
    }

    /// Post-save reconcile, fail closed. Receipt matches only when the
    /// reread token equals the save token and the reread ordinary draft
    /// equals the draft that was saved; queued edits then already lie
    /// over that same draft and need no rebasing. Any mismatch means an
    /// external writer changed settings during the save window (or the
    /// write landed differently than its receipt claims): adopt the
    /// actual values, discard every unconfirmed queued edit, cancel any
    /// pending close, and show conflict feedback - never "Saved", never
    /// a close, never a replay under the fresh token.
    fn reconcile(
        &mut self,
        authoritative: OrdinarySettingsDraft,
        new_token: RevisionToken,
        saved_draft: &OrdinarySettingsDraft,
        saved_token: RevisionToken,
        origin_page: SettingsPageId,
        refusal_note: Option<String>,
    ) -> Vec<Effect> {
        if new_token != saved_token || authoritative != *saved_draft {
            self.clear_hex_for_changed_fields(&authoritative);
            self.cancel_debounce();
            self.draft = authoritative.clone();
            self.persisted = Some(authoritative);
            self.token = Some(new_token);
            self.loaded = true;
            self.awaiting_reload = false;
            self.edit_origin_page = None;
            self.close_pending = false;
            self.clear_saved();
            self.error = Some(ErrorState {
                text: "Settings changed elsewhere while saving; the latest \
                       saved settings were reloaded and unsaved changes \
                       were discarded."
                    .to_owned(),
                page: Some(origin_page),
                field: None,
            });
            return Vec::new();
        }

        self.persisted = Some(authoritative);
        self.token = Some(new_token);
        self.loaded = true;
        self.awaiting_reload = false;
        self.error = refusal_note.map(|text| ErrorState {
            text,
            page: Some(origin_page),
            field: None,
        });

        let mut effects = Vec::new();
        let dirty = self.draft != *self.persisted.as_ref().expect("just set");
        if !dirty {
            self.edit_origin_page = None;
        }
        // A still-pending slider debounce defers the follow-up save: the
        // readback must not fire a write mid-drag. The pending timer (or
        // a release/edit/hex commit, which cancel the debounce) starts
        // the save; "Saved" stays suppressed while the draft is dirty.
        if dirty && !self.debounce_pending {
            self.try_start_save(&mut effects);
        } else if !dirty && self.close_pending {
            effects.push(Effect::CloseWindow);
        } else if !dirty {
            self.saved_generation = self.saved_generation.wrapping_add(1);
            self.saved = true;
            self.saved_page = Some(origin_page);
            effects.push(Effect::SavedExpiry {
                generation: self.saved_generation,
            });
        }
        effects
    }

    /// Translate one effect into an iced task. Backend work runs inside the
    /// task future on iced's executor threads; timer waits are
    /// `async_io::Timer` futures, which never block the executor.
    fn effect_task(&mut self, effect: Effect) -> iced::Task<Message> {
        match effect {
            Effect::Load(purpose) => {
                let slot = self.backend.clone();
                // Workspaces platform sections (Mutter status) refresh only
                // on initial/manual loads; reconcile/after-failure
                // readbacks keep the existing list and skip that read.
                let read_sections = matches!(purpose, LoadPurpose::Initial | LoadPurpose::Manual);
                iced::Task::perform(
                    async move { run_load_effect(&slot, read_sections) },
                    move |outcome| Message::LoadFinished {
                        purpose: purpose.clone(),
                        outcome,
                    },
                )
            }
            Effect::Save {
                save_id,
                expected,
                draft,
            } => {
                let slot = self.backend.clone();
                iced::Task::perform(
                    async move {
                        let composed = lock_backend(&slot).clone();
                        match composed {
                            Some(composed) => {
                                run_save(composed.backend.as_ref(), &expected, &draft)
                            }
                            None => SaveOutcome::Failed {
                                message: "settings backend is unavailable".to_owned(),
                            },
                        }
                    },
                    move |outcome| Message::SaveFinished { save_id, outcome },
                )
            }
            Effect::Debounce { generation } => iced::Task::perform(
                async move {
                    async_io::Timer::after(SLIDE_DEBOUNCE).await;
                },
                move |()| Message::DebounceElapsed(generation),
            ),
            Effect::SavedExpiry { generation } => iced::Task::perform(
                async move {
                    async_io::Timer::after(SAVED_TTL).await;
                },
                move |()| Message::SavedElapsed(generation),
            ),
            Effect::CloseWindow => iced::window::oldest().then(|id| match id {
                Some(id) => iced::window::close(id),
                None => iced::Task::none(),
            }),
            Effect::Keybindings(keybindings_effect) => self.keybindings_task(keybindings_effect),
            Effect::System(system_effect) => self.system_task(system_effect),
            Effect::CaptureLease(effect) => {
                self.recorder.effect_task(effect).map(Message::CaptureLease)
            }
        }
    }
}

/// Boot the application: loading state plus the compose-and-load task.
/// Free-function form of `State::boot` for the shell's iced builder.
pub(crate) fn boot() -> (State, iced::Task<Message>) {
    State::boot()
}

fn catalog_fields() -> impl Iterator<Item = &'static str> {
    settings_catalog::ALL_FIELDS.iter().map(|field| field.id)
}

/// Canonical page owning one field, via its catalog section.
fn field_page(field_id: &str) -> Option<SettingsPageId> {
    let field = settings_catalog::find_field(field_id)?;
    settings_catalog::find_section(field.section).map(|section| section.page)
}

/// Normalise typed hex text for catalog validation: trim, lowercase, and
/// accept a missing leading `#`. Length/digit strictness stays with the
/// catalog validation in `OrdinarySettingsDraft::set`.
fn normalize_hex(text: &str) -> String {
    let lowered = text.trim().to_ascii_lowercase();
    if lowered.starts_with('#') {
        lowered
    } else {
        format!("#{lowered}")
    }
}

// ---------------------------------------------------------------------------
// Effect runner (outside the pure reducer)
// ---------------------------------------------------------------------------

/// Load through the shared slot, composing the platform backend first when
/// the slot is still empty (boot, or a user Reload after composition
/// failed). Composition itself probes the host, so it happens here on the
/// task's worker thread rather than in `boot` on the UI thread.
fn run_load_effect(slot: &BackendSlot, read_sections: bool) -> LoadOutcome {
    if let Some(composed) = lock_backend(slot).clone() {
        return run_load(&composed, read_sections);
    }
    match compose_backend() {
        Ok(composed) => {
            let outcome = run_load(&composed, read_sections);
            *lock_backend(slot) = Some(composed);
            outcome
        }
        Err(message) => LoadOutcome::Failed(message),
    }
}

fn run_load(composed: &ComposedBackend, read_sections: bool) -> LoadOutcome {
    let backend = composed.backend.as_ref();
    match backend.load_portable() {
        Ok(loaded) => LoadOutcome::Ready {
            loaded: Box::new(loaded),
            excluded_fields: composed.excluded_fields,
            workspace_sections: read_sections
                .then(|| backend.platform_sections(SettingsPageId::Workspaces)),
            system_facts: read_sections.then(|| {
                // Pager toggles ride the System descriptors (their only
                // honest read); debug logging keeps its dedicated read.
                let (top_bar_pager, replace_activities_button) =
                    system_lane::pager_toggles_from_sections(
                        &backend.platform_sections(SettingsPageId::System),
                    );
                system::SystemFacts {
                    health: backend.health_items(),
                    // Computed here, on the load worker, so the directory
                    // probes never run on the Iced thread.
                    destination_suggestion:
                        tiler_settings::diagnostics::collector::default_diagnostics_destination()
                            .to_string_lossy()
                            .into_owned(),
                    debug: backend
                        .debug_logging_enabled()
                        .map_err(|error| error.to_string()),
                    top_bar_pager,
                    replace_activities_button,
                }
            }),
        },
        Err(error) => LoadOutcome::Failed(error.to_string()),
    }
}

fn run_save(
    backend: &dyn SettingsHostBackend,
    expected: &RevisionToken,
    draft: &OrdinarySettingsDraft,
) -> SaveOutcome {
    match backend.save_ordinary(expected, draft) {
        Ok(token) => SaveOutcome::Saved { token },
        Err(error) => classify_save_error(error),
    }
}

/// Classify a boxed backend save error. Typed stale revisions (GNOME and
/// JSON storage) become `Conflict`; everything else is a plain failure.
/// The message is the backend's own display text either way.
pub(crate) fn classify_save_error(error: SettingsBackendError) -> SaveOutcome {
    let message = error.to_string();
    if error_chain_has_stale(&*error) {
        return SaveOutcome::Conflict { message };
    }
    SaveOutcome::Failed { message }
}

fn error_chain_has_stale(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut current: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(err) = current {
        if is_stale_revision(err) {
            return true;
        }
        current = err.source();
    }
    false
}

fn is_stale_revision(error: &(dyn std::error::Error + 'static)) -> bool {
    #[cfg(target_os = "linux")]
    if matches!(
        error.downcast_ref::<GnomeSettingsError>(),
        Some(GnomeSettingsError::StaleRevision)
    ) {
        return true;
    }
    matches!(
        error.downcast_ref::<SettingsStoreError>(),
        Some(SettingsStoreError::StaleRevision { .. })
    )
}

/// Compose the platform backend at startup. On Linux this selects the
/// existing GNOME backend only for a GNOME session (see `gnome_selected`);
/// an explicit schemadir override is usable for isolation. Everywhere else
/// the host is unsupported: an informative error and no backend, so no
/// writes can happen.
fn compose_backend() -> Result<ComposedBackend, String> {
    #[cfg(target_os = "linux")]
    {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
        let schemadir_override = std::env::var_os(tiler_settings::linux_gnome::SCHEMADIR_ENV)
            .is_some_and(|value| !value.is_empty());
        if gnome_selected(desktop.as_deref(), schemadir_override) {
            return tiler_settings::linux_gnome::GnomeSettingsBackend::new()
                .map(|backend| ComposedBackend {
                    backend: Arc::new(backend),
                    excluded_fields: GNOME_EXCLUDED_FIELDS,
                })
                .map_err(|error| error.to_string());
        }
        Err(
            "OmniTiler Settings needs a GNOME session on Linux. This desktop \
             session is not GNOME, so settings are read-only here."
                .to_owned(),
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err("OmniTiler Settings is not available on this platform yet.".to_owned())
    }
}

/// GNOME session selection, consistent with the broker convention
/// (`tiler-broker` host selection): `XDG_CURRENT_DESKTOP` split on `:`,
/// ASCII case-insensitive, and KDE/Plasma wins over GNOME regardless of
/// component order. An explicit schemadir override selects GNOME on its
/// own so isolated fixtures can run under any desktop.
pub(crate) fn gnome_selected(xdg_current_desktop: Option<&str>, schemadir_override: bool) -> bool {
    if schemadir_override {
        return true;
    }
    let Some(desktop) = xdg_current_desktop else {
        return false;
    };
    let mut saw_gnome = false;
    for component in desktop.split(':') {
        if component.eq_ignore_ascii_case("kde") || component.eq_ignore_ascii_case("plasma") {
            return false;
        }
        if component.eq_ignore_ascii_case("gnome") {
            saw_gnome = true;
        }
    }
    saw_gnome
}

#[cfg(test)]
mod tests;
