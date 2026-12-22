//! Staged GNOME keybindings view model: a pure reducer plus its effect
//! runner ([`runner`]).
//!
//! Shortcut edits live in a staged [`Draft`] and never persist on their
//! own. Host-mutating work follows the explicit lane: `PreviewApply`
//! plans read-only against the host, the view shows the resulting
//! [`ApplyPlan`] (host mutations and every blocker), and only
//! `ConfirmApply` executes that exact plan. Restores mirror this with
//! [`RestorePlan`]. Nothing here auto-executes: a plan is only ever
//! executed after an explicit confirm message, and any draft change
//! clears a showing apply plan so a stale preview cannot be confirmed.
//!
//! Backend operations are correlated by a state generation: every
//! emitted effect carries the generation that started it, and a
//! completion is adopted only while that exact operation is still in
//! flight. While an operation is active, further operations and draft
//! mutations are refused. Execution outcomes are typed here, never
//! parsed from backend strings: `Stale` means the host changed after
//! the preview (retry preview only, the staged draft is kept), and a
//! plan is consumed by any execution attempt, success or failure.
//! After a successful execute the runner rereads the current settings
//! and the reducer adopts them; a successful restore instead keeps the
//! staged draft, refreshes only the persisted baseline, and - when the
//! restore was started from a blocked apply preview - re-previews
//! Apply (preview only, never execution) against the restored host.
//!
//! Live [`crate::state::Message::Keybindings`] messages are forwarded
//! by the parent reducer, which serialises the effects returned here
//! against the ordinary save lane. Recorded and manually composed chords
//! both enter the same staged edit and duplicate-confirmation path.

pub(crate) mod draft;
pub(crate) mod runner;

pub(crate) use draft::{Draft, Swap};

use tiler_core::shortcuts::{
    ActionCategory, ActionId, Chord, ConflictMode, KeyCode, LogicalModifier, ModifierMask,
    ResolvedKeymap, ShortcutHostCapabilities, ShortcutProfile,
};
use tiler_settings::host_backend::{ApplyPlan, RestorePlan};
use tiler_settings::schema_v2::ShortcutSettings;

#[cfg(test)]
mod tests;

/// Why a backend operation was started; correlated with its generation
/// so a completion can only land for the operation still in flight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpKind {
    Load,
    PlanApply,
    ExecuteApply,
    PlanRestore,
    ExecuteRestore,
}

/// How a completion matched the operation still in flight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpDisposition {
    /// The live operation; adopt its outcome.
    Active,
    /// No matching operation; ignore the completion entirely.
    Stale,
    /// The live operation, but the user canceled its preview while
    /// in flight; settle without adopting its outcome.
    Canceled,
}

/// Messages the view and the effect runner send to the keybindings
/// reducer. The view variants are the view contract; the `Finished`
/// variants are internal and widgets must not construct them.
#[derive(Debug, Clone)]
pub(crate) enum Message {
    /// Reread the current shortcut settings, discarding staged edits.
    Reload,
    /// Filter text for the action list.
    Search(String),
    /// Category filter for the action list (`None` shows all).
    Category(Option<ActionCategory>),
    /// Switch the staged profile.
    Profile(ShortcutProfile),
    /// Switch the staged conflict mode.
    ConflictMode(ConflictMode),
    /// Open the manual chord drawer for one action slot (`None` slot
    /// appends a new chord).
    OpenManual(ActionId, Option<usize>),
    /// Ask the shell to focus the search box. The reducer is a no-op;
    /// the shell intercepts this before `State::apply`.
    FocusSearch,
    /// Toggle one modifier in the manual drawer.
    ToggleModifier(LogicalModifier),
    /// Key-picker filter text in the manual drawer.
    KeySearch(String),
    /// Select the key for the manual drawer chord.
    SelectKey(KeyCode),
    /// Offer the drawer chord to the draft. A collision leaves the
    /// draft unchanged and stores the proposed move for the `Swap`
    /// prompt instead.
    AcceptChord,
    /// Confirm the proposed move stored in the drawer.
    Swap,
    /// Close the manual drawer, or - with no drawer open - cancel any
    /// showing preview (the shell's Escape on this page).
    CancelDrawer,
    /// Remove one staged chord.
    Remove(ActionId, usize),
    /// Drop one action's overrides so it inherits the profile again.
    Inherit(ActionId),
    /// Plan the staged draft against the host (read-only).
    PreviewApply,
    /// Execute the showing apply plan exactly as previewed. Carries
    /// the `confirmation_generation` captured when the button was
    /// rendered; a stale id against a superseded preview is declined.
    /// Refused while the plan has blockers or another operation is
    /// active.
    ConfirmApply(u64),
    /// Plan a host restore from durable preimages (read-only).
    PreviewRestore,
    /// Execute the showing restore plan exactly as previewed.
    /// Carries the preview identity like `ConfirmApply`.
    ConfirmRestore(u64),
    /// Dismiss any showing apply/restore preview without executing.
    CancelPreview,
    /// Internal: a load finished for this generation.
    LoadFinished {
        generation: u64,
        outcome: LoadOutcome,
    },
    /// Internal: an apply preview finished for this generation.
    PlanApplyFinished {
        generation: u64,
        outcome: PlanApplyOutcome,
    },
    /// Internal: an apply execution finished for this generation.
    ExecuteApplyFinished {
        generation: u64,
        outcome: ExecuteOutcome,
    },
    /// Internal: a restore preview finished for this generation.
    PlanRestoreFinished {
        generation: u64,
        outcome: PlanRestoreOutcome,
    },
    /// Internal: a restore execution finished for this generation.
    ExecuteRestoreFinished {
        generation: u64,
        outcome: ExecuteOutcome,
    },
}

/// Load result as classified by the runner (plain data for the reducer).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum LoadOutcome {
    Ready {
        settings: ShortcutSettings,
        capabilities: ShortcutHostCapabilities,
    },
    Failed(String),
}

/// Apply-preview result as classified by the runner. `BaselineChanged`
/// means the persisted settings moved since this stage last adopted
/// them, so planning from the stale baseline was refused and `settings`
/// is the fresh current state to adopt instead.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PlanApplyOutcome {
    Ready(ApplyPlan),
    BaselineChanged {
        settings: ShortcutSettings,
        capabilities: ShortcutHostCapabilities,
    },
    Failed(String),
}

/// Restore-preview result as classified by the runner.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PlanRestoreOutcome {
    Ready(RestorePlan),
    Failed(String),
}

/// Execution result as classified by the runner. `Applied` carries the
/// current settings reread after the successful execute. `Stale` means
/// the host changed after the preview: zero writes landed, the plan is
/// consumed, and only a fresh preview may be confirmed.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum ExecuteOutcome {
    Applied {
        settings: ShortcutSettings,
        capabilities: ShortcutHostCapabilities,
        summary: String,
    },
    Stale,
    Failed(String),
}

/// I/O the reducer asks the runner to perform. Pure data, so reducer
/// tests can assert the exact transition without an iced runtime or a
/// backend.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Effect {
    Load {
        generation: u64,
    },
    PlanApply {
        generation: u64,
        baseline: ShortcutSettings,
        settings: ShortcutSettings,
    },
    ExecuteApply {
        generation: u64,
        plan: ApplyPlan,
    },
    PlanRestore {
        generation: u64,
    },
    ExecuteRestore {
        generation: u64,
        plan: RestorePlan,
    },
}

/// Manual chord-composition drawer state. `swap` holds a proposed move
/// waiting for explicit confirmation; changing the chord being
/// composed clears it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Manual {
    pub action: ActionId,
    pub slot: Option<usize>,
    pub modifiers: ModifierMask,
    pub key_query: String,
    pub key: Option<KeyCode>,
    pub swap: Option<Swap>,
}

/// Staged keybindings view model. The view reads the getters; all
/// changes arrive as `Message`s through `apply`.
#[derive(Default)]
pub(crate) struct State {
    /// Staged edits, or `None` before the first successful load.
    draft: Option<Draft>,
    /// Persisted shortcut settings as last adopted. The staged draft
    /// is dirty exactly when it differs from this baseline.
    persisted: Option<ShortcutSettings>,
    query: String,
    category: Option<ActionCategory>,
    manual: Option<Manual>,
    /// Single inline feedback line (errors and applied summaries).
    status: Option<String>,
    apply_plan: Option<ApplyPlan>,
    restore_plan: Option<RestorePlan>,
    /// Operation generation counter; every started operation takes the
    /// next generation and its completion must match it exactly.
    generation: u64,
    in_flight: Option<(u64, OpKind)>,
    /// The page was entered before the backend was composed; load as
    /// soon as the parent reports readiness.
    wants_load: bool,
    /// A restore was previewed from a blocked apply preview; refresh
    /// the apply preview after that restore succeeds.
    refresh_apply_after_restore: bool,
    /// Restore outcome summary held across the auto-refreshed apply
    /// preview it triggered, so the refreshed preview landing does
    /// not wipe the restore result from the feedback line.
    retained_restore_summary: Option<String>,
    /// Generation of a read-only preview the user canceled while it
    /// was in flight. The operation stays tracked (lane serialisation
    /// keeps other work out) but its completion result is dropped.
    canceled_generation: Option<u64>,
}

impl State {
    /// The staged draft, once the first load has landed.
    #[must_use]
    pub(crate) fn draft(&self) -> Option<&Draft> {
        self.draft.as_ref()
    }

    /// Inline feedback for the page (errors, stale-preview guidance,
    /// applied summaries), if any.
    #[must_use]
    pub(crate) fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    /// True while a load/plan/execute operation is in flight.
    #[must_use]
    pub(crate) fn busy(&self) -> bool {
        self.in_flight.is_some()
    }

    /// The operation currently in flight, if any. The view uses
    /// this to tell a control disabled by its own operation (focus
    /// retained) from one disabled by another operation.
    #[must_use]
    pub(crate) fn active_op(&self) -> Option<OpKind> {
        self.in_flight.map(|(_, op)| op)
    }

    pub(super) fn active_execution_failed(&self, message: &Message) -> bool {
        let (generation, kind, outcome) = match message {
            Message::ExecuteApplyFinished {
                generation,
                outcome,
            } => (*generation, OpKind::ExecuteApply, outcome),
            Message::ExecuteRestoreFinished {
                generation,
                outcome,
            } => (*generation, OpKind::ExecuteRestore, outcome),
            _ => return false,
        };
        self.in_flight == Some((generation, kind))
            && matches!(outcome, ExecuteOutcome::Failed(_) | ExecuteOutcome::Stale)
    }

    /// True when the staged draft differs from the persisted baseline.
    #[must_use]
    pub(crate) fn dirty(&self) -> bool {
        match (&self.draft, &self.persisted) {
            (Some(draft), Some(persisted)) => draft.settings() != persisted,
            _ => false,
        }
    }

    /// Action-list filter text.
    #[must_use]
    pub(crate) fn query(&self) -> &str {
        &self.query
    }

    /// Action-list category filter (`None` shows all categories).
    #[must_use]
    pub(crate) fn category(&self) -> Option<ActionCategory> {
        self.category
    }

    /// The open manual chord drawer, if any.
    #[must_use]
    pub(crate) fn manual(&self) -> Option<&Manual> {
        self.manual.as_ref()
    }

    pub(super) fn accept_recorded_chord(&mut self, chord: Chord) {
        if let Some(drawer) = self.manual.as_mut() {
            drawer.modifiers = chord.modifiers;
            drawer.key = Some(chord.key);
            self.accept_chord();
        }
    }

    /// The showing apply preview, if one has been planned and not yet
    /// executed, dismissed, or invalidated by a draft change.
    #[must_use]
    pub(crate) fn apply_plan(&self) -> Option<&ApplyPlan> {
        self.apply_plan.as_ref()
    }

    /// The showing restore preview, if one has been planned and not
    /// yet executed or dismissed.
    #[must_use]
    pub(crate) fn restore_plan(&self) -> Option<&RestorePlan> {
        self.restore_plan.as_ref()
    }

    /// Identity of the most recently begun operation (the generation
    /// counter). A showing preview was produced under the generation
    /// current at its completion, and every operation that could
    /// replace it begins a new generation, so confirm buttons carry
    /// this value captured at render time: a late click carrying an
    /// older id cannot confirm a newer preview.
    #[must_use]
    pub(crate) fn confirmation_generation(&self) -> u64 {
        self.generation
    }

    /// Effective keymap resolved from the persisted snapshot (the
    /// last adopted baseline) under the staged draft's host policy:
    /// the "saved keymap" an apply preview is compared against.
    /// Computed on demand; `None` before the first load or when the
    /// persisted snapshot no longer resolves.
    #[must_use]
    pub(crate) fn saved_keymap(&self) -> Option<ResolvedKeymap> {
        let draft = self.draft.as_ref()?;
        let persisted = self.persisted.as_ref()?;
        draft.resolve_snapshot(persisted).ok()
    }

    /// The Keybindings page was entered. Load lazily when no draft
    /// exists and no operation is running: immediately when the
    /// backend is already composed, otherwise once the parent reports
    /// readiness through [`State::on_backend_ready`].
    pub(crate) fn on_enter(&mut self, backend_ready: bool) -> Vec<Effect> {
        if self.draft.is_some() || self.busy() {
            return Vec::new();
        }
        if backend_ready {
            self.wants_load = false;
            vec![Effect::Load {
                generation: self.begin(OpKind::Load),
            }]
        } else {
            self.wants_load = true;
            Vec::new()
        }
    }

    /// The parent's initial load composed the backend. Flush a lazy
    /// load deferred by [`State::on_enter`], if still wanted.
    pub(crate) fn on_backend_ready(&mut self) -> Vec<Effect> {
        if self.wants_load && self.draft.is_none() && !self.busy() {
            self.wants_load = false;
            return vec![Effect::Load {
                generation: self.begin(OpKind::Load),
            }];
        }
        Vec::new()
    }

    /// Pure reducer: apply one message, return the effects to run.
    pub(crate) fn apply(&mut self, message: Message) -> Vec<Effect> {
        match message {
            Message::Reload => {
                if self.busy() {
                    return Vec::new();
                }
                // A fresh reread supersedes any showing preview, even
                // if the reread itself then fails.
                self.apply_plan = None;
                self.restore_plan = None;
                self.refresh_apply_after_restore = false;
                self.wants_load = false;
                vec![Effect::Load {
                    generation: self.begin(OpKind::Load),
                }]
            }
            Message::Search(query) => {
                self.query = query;
                Vec::new()
            }
            Message::Category(category) => {
                self.category = category;
                Vec::new()
            }
            Message::FocusSearch => {
                // The shell intercepts this to focus the search box;
                // the reducer keeps no focus state.
                Vec::new()
            }
            Message::Profile(profile) => {
                if self.busy() {
                    return Vec::new();
                }
                match self.draft.as_mut().map(|draft| draft.set_profile(profile)) {
                    Some(Ok(())) => self.after_draft_change(),
                    Some(Err(message)) => self.status = Some(message),
                    None => {}
                }
                Vec::new()
            }
            Message::ConflictMode(mode) => {
                if self.busy() {
                    return Vec::new();
                }
                match self
                    .draft
                    .as_mut()
                    .map(|draft| draft.set_conflict_mode(mode))
                {
                    Some(Ok(())) => self.after_draft_change(),
                    Some(Err(message)) => self.status = Some(message),
                    None => {}
                }
                Vec::new()
            }
            Message::OpenManual(action, slot) => {
                let Some(draft) = self.draft.as_ref() else {
                    return Vec::new();
                };
                let existing = slot.and_then(|index| draft.resolved().chords(action).get(index));
                let (modifiers, key) = match existing {
                    Some(chord) => (chord.modifiers, Some(chord.key)),
                    None => (ModifierMask::EMPTY, None),
                };
                self.manual = Some(Manual {
                    action,
                    slot,
                    modifiers,
                    key_query: String::new(),
                    key,
                    swap: None,
                });
                Vec::new()
            }
            Message::ToggleModifier(modifier) => {
                if let Some(manual) = self.manual.as_mut() {
                    if manual.modifiers.contains(modifier) {
                        manual.modifiers.remove(modifier);
                    } else {
                        manual.modifiers.insert(modifier);
                    }
                    // The chord being composed changed; any proposed
                    // move for the old chord no longer matches it.
                    manual.swap = None;
                }
                Vec::new()
            }
            Message::KeySearch(query) => {
                if let Some(manual) = self.manual.as_mut() {
                    manual.key_query = query;
                }
                Vec::new()
            }
            Message::SelectKey(key) => {
                if let Some(manual) = self.manual.as_mut() {
                    manual.key = Some(key);
                    manual.swap = None;
                }
                Vec::new()
            }
            Message::AcceptChord => {
                self.accept_chord();
                Vec::new()
            }
            Message::Swap => {
                self.confirm_swap();
                Vec::new()
            }
            Message::CancelDrawer => {
                if self.executing() {
                    // A dispatched write cannot be canceled; Escape
                    // does nothing until execution settles.
                    return Vec::new();
                }
                if self.manual.is_some() {
                    self.manual = None;
                } else {
                    self.cancel_in_flight_preview();
                    self.apply_plan = None;
                    self.restore_plan = None;
                    self.refresh_apply_after_restore = false;
                }
                Vec::new()
            }
            Message::Remove(action, slot) => {
                if self.busy() {
                    return Vec::new();
                }
                match self.draft.as_mut().map(|draft| draft.remove(action, slot)) {
                    Some(Ok(())) => self.after_draft_change(),
                    Some(Err(message)) => self.status = Some(message),
                    None => {}
                }
                Vec::new()
            }
            Message::Inherit(action) => {
                if self.busy() {
                    return Vec::new();
                }
                match self.draft.as_mut().map(|draft| draft.inherit(action)) {
                    Some(Ok(())) => self.after_draft_change(),
                    Some(Err(message)) => self.status = Some(message),
                    None => {}
                }
                Vec::new()
            }
            Message::PreviewApply => {
                let (Some(draft), Some(baseline)) = (self.draft.as_ref(), self.persisted.as_ref())
                else {
                    return Vec::new();
                };
                if self.busy() {
                    return Vec::new();
                }
                let settings = draft.settings().clone();
                let baseline = baseline.clone();
                // A fresh preview supersedes any older plan, even if
                // this planning then fails.
                self.apply_plan = None;
                self.status = None;
                self.retained_restore_summary = None;
                vec![Effect::PlanApply {
                    generation: self.begin(OpKind::PlanApply),
                    baseline,
                    settings,
                }]
            }
            Message::ConfirmApply(confirmation) => {
                if self.busy() || confirmation != self.generation {
                    return Vec::new();
                }
                let Some(plan) = self.apply_plan.as_ref() else {
                    return Vec::new();
                };
                if !plan.blockers.is_empty() {
                    // Blocked previews stay visible (with the restore
                    // path out) but can never execute.
                    return Vec::new();
                }
                let plan = plan.clone();
                vec![Effect::ExecuteApply {
                    generation: self.begin(OpKind::ExecuteApply),
                    plan,
                }]
            }
            Message::PreviewRestore => {
                if self.busy() {
                    return Vec::new();
                }
                self.refresh_apply_after_restore = self
                    .apply_plan
                    .as_ref()
                    .is_some_and(|plan| plan.offers_restore());
                // A fresh restore preview supersedes any older one,
                // even if this planning then fails. (A showing apply
                // plan survives until the restore preview lands.)
                self.restore_plan = None;
                self.status = None;
                vec![Effect::PlanRestore {
                    generation: self.begin(OpKind::PlanRestore),
                }]
            }
            Message::ConfirmRestore(confirmation) => {
                if self.busy() || confirmation != self.generation {
                    return Vec::new();
                }
                let Some(plan) = self.restore_plan.as_ref() else {
                    return Vec::new();
                };
                if plan.entries.is_empty() {
                    // Nothing would be restored; an empty preview must
                    // never be confirmable.
                    return Vec::new();
                }
                let plan = plan.clone();
                vec![Effect::ExecuteRestore {
                    generation: self.begin(OpKind::ExecuteRestore),
                    plan,
                }]
            }
            Message::CancelPreview => {
                if self.executing() {
                    // A dispatched write cannot be canceled; cancel
                    // gestures are ignored until execution settles.
                    return Vec::new();
                }
                self.cancel_in_flight_preview();
                self.apply_plan = None;
                self.restore_plan = None;
                self.refresh_apply_after_restore = false;
                Vec::new()
            }
            Message::LoadFinished {
                generation,
                outcome,
            } => {
                match self.take_op(generation, OpKind::Load) {
                    OpDisposition::Active => {}
                    OpDisposition::Stale | OpDisposition::Canceled => return Vec::new(),
                }
                match outcome {
                    LoadOutcome::Ready {
                        settings,
                        capabilities,
                    } => {
                        if let Err(message) = self.adopt(settings, capabilities) {
                            self.status = Some(message);
                        }
                    }
                    LoadOutcome::Failed(message) => {
                        self.wants_load = false;
                        self.status = Some(message);
                    }
                }
                Vec::new()
            }
            Message::PlanApplyFinished {
                generation,
                outcome,
            } => {
                match self.take_op(generation, OpKind::PlanApply) {
                    OpDisposition::Active => {}
                    OpDisposition::Stale | OpDisposition::Canceled => return Vec::new(),
                }
                match outcome {
                    PlanApplyOutcome::Ready(plan) => {
                        self.restore_plan = None;
                        self.apply_plan = Some(plan);
                        // Land the restore summary retained across an
                        // auto-refresh, if this preview was one.
                        self.status = self.retained_restore_summary.take();
                    }
                    PlanApplyOutcome::BaselineChanged {
                        settings,
                        capabilities,
                    } => {
                        self.retained_restore_summary = None;
                        // Planning refused to run from a stale baseline
                        // rather than revert a concurrent change. Adopt
                        // the fresh current settings; nothing is
                        // planned or executed automatically.
                        match self.adopt(settings, capabilities) {
                            Ok(()) => {
                                self.status = Some(
                                    "Shortcuts changed elsewhere; the latest \
                                     saved shortcuts were loaded."
                                        .to_owned(),
                                );
                            }
                            Err(message) => self.status = Some(message),
                        }
                    }
                    PlanApplyOutcome::Failed(message) => {
                        self.retained_restore_summary = None;
                        self.status = Some(message);
                    }
                }
                Vec::new()
            }
            Message::ExecuteApplyFinished {
                generation,
                outcome,
            } => {
                match self.take_op(generation, OpKind::ExecuteApply) {
                    OpDisposition::Active => {}
                    OpDisposition::Stale | OpDisposition::Canceled => return Vec::new(),
                }
                match outcome {
                    ExecuteOutcome::Applied {
                        settings,
                        capabilities,
                        summary,
                    } => {
                        // The plan is consumed either way (even if
                        // adopting the reread settings then fails);
                        // adopt the current settings the runner
                        // reread, never trust the staged draft as
                        // proof of what persisted.
                        self.apply_plan = None;
                        match self.adopt(settings, capabilities) {
                            Ok(()) => self.status = summary_status(summary),
                            Err(message) => self.status = Some(message),
                        }
                    }
                    ExecuteOutcome::Stale => {
                        self.apply_plan = None;
                        self.status = Some(
                            "Host shortcuts changed after the preview; \
                             preview again before applying."
                                .to_owned(),
                        );
                    }
                    ExecuteOutcome::Failed(message) => {
                        self.apply_plan = None;
                        self.status = Some(message);
                    }
                }
                Vec::new()
            }
            Message::PlanRestoreFinished {
                generation,
                outcome,
            } => {
                match self.take_op(generation, OpKind::PlanRestore) {
                    OpDisposition::Active => {}
                    OpDisposition::Canceled => {
                        self.refresh_apply_after_restore = false;
                        return Vec::new();
                    }
                    OpDisposition::Stale => return Vec::new(),
                }
                match outcome {
                    PlanRestoreOutcome::Ready(plan) => {
                        self.apply_plan = None;
                        self.restore_plan = Some(plan);
                        self.status = None;
                    }
                    PlanRestoreOutcome::Failed(message) => {
                        self.refresh_apply_after_restore = false;
                        self.status = Some(message);
                    }
                }
                Vec::new()
            }
            Message::ExecuteRestoreFinished {
                generation,
                outcome,
            } => {
                match self.take_op(generation, OpKind::ExecuteRestore) {
                    OpDisposition::Active => {}
                    OpDisposition::Stale | OpDisposition::Canceled => return Vec::new(),
                }
                match outcome {
                    ExecuteOutcome::Applied {
                        settings,
                        capabilities,
                        summary,
                    } => {
                        self.restore_plan = None;
                        self.apply_plan = None;
                        // GNOME restore only reverts host preimages and
                        // preserves the persisted intent, so the staged
                        // draft survives a restore only while the reread
                        // baseline is unchanged. If the readback moved
                        // (an external change before, during, or after
                        // the restore), adopt the actual settings
                        // instead of replaying the old draft under the
                        // new baseline, and refuse the preview refresh.
                        // With no prior baseline (a restore previewed
                        // after a failed load) nothing has drifted, so
                        // adoption carries no drift message.
                        let had_baseline = self.persisted.is_some();
                        let baseline_unchanged = self.persisted.as_ref() == Some(&settings);
                        if baseline_unchanged && self.draft.is_some() {
                            self.status = summary_status(summary.clone());
                            // Re-preview the staged apply when this
                            // restore was started from a blocked apply
                            // preview. Preview only - execution still
                            // needs an explicit confirm.
                            if self.refresh_apply_after_restore {
                                self.refresh_apply_after_restore = false;
                                self.retained_restore_summary = summary_status(summary);
                                if let (Some(draft), Some(baseline)) =
                                    (self.draft.as_ref(), self.persisted.as_ref())
                                {
                                    let settings = draft.settings().clone();
                                    let baseline = baseline.clone();
                                    return vec![Effect::PlanApply {
                                        generation: self.begin(OpKind::PlanApply),
                                        baseline,
                                        settings,
                                    }];
                                }
                            }
                        } else {
                            self.refresh_apply_after_restore = false;
                            match self.adopt(settings, capabilities) {
                                Ok(()) => {
                                    let changed = "Shortcuts changed elsewhere; the latest \
                                         saved shortcuts were loaded.";
                                    self.status = match (summary_status(summary), had_baseline) {
                                        (Some(summary), true) => {
                                            Some(format!("{summary} {changed}"))
                                        }
                                        (Some(summary), false) => Some(summary),
                                        (None, true) => Some(changed.to_owned()),
                                        (None, false) => None,
                                    };
                                }
                                Err(message) => self.status = Some(message),
                            }
                        }
                    }
                    ExecuteOutcome::Stale => {
                        self.restore_plan = None;
                        self.refresh_apply_after_restore = false;
                        self.status = Some(
                            "Host shortcuts changed after the preview; \
                             preview the restore again before confirming."
                                .to_owned(),
                        );
                    }
                    ExecuteOutcome::Failed(message) => {
                        self.restore_plan = None;
                        self.refresh_apply_after_restore = false;
                        self.status = Some(message);
                    }
                }
                Vec::new()
            }
        }
    }

    /// Offer the drawer chord to the draft. A plain accept closes the
    /// drawer; a collision keeps it open with the proposed move stored
    /// for the inline swap prompt, leaving the draft unchanged.
    fn accept_chord(&mut self) {
        if self.busy() {
            return;
        }
        let Some(manual) = self.manual.clone() else {
            return;
        };
        let Some(key) = manual.key else {
            self.status = Some("Choose a key first.".to_owned());
            return;
        };
        let chord = match Chord::new(manual.modifiers, key) {
            Ok(chord) => chord,
            Err(error) => {
                self.status = Some(error.to_string());
                return;
            }
        };
        let Some(draft) = self.draft.as_mut() else {
            return;
        };
        match draft.change(manual.action, manual.slot, chord) {
            Ok(None) => self.after_draft_change(),
            Ok(Some(swap)) => {
                if let Some(open) = self.manual.as_mut() {
                    open.swap = Some(swap);
                }
            }
            Err(message) => self.status = Some(message),
        }
    }

    /// Confirm the proposed move stored in the drawer. The draft
    /// revalidates the move against its current state and applies both
    /// sides atomically or not at all.
    fn confirm_swap(&mut self) {
        if self.busy() {
            return;
        }
        let Some(swap) = self.manual.as_ref().and_then(|manual| manual.swap.clone()) else {
            return;
        };
        let Some(draft) = self.draft.as_mut() else {
            return;
        };
        match draft.apply_swap(swap) {
            Ok(()) => self.after_draft_change(),
            Err(message) => {
                self.status = Some(message);
                if let Some(open) = self.manual.as_mut() {
                    open.swap = None;
                }
            }
        }
    }

    /// Adopt freshly read persisted settings as draft and baseline,
    /// dropping previews and the drawer. On a resolution refusal
    /// nothing is replaced.
    fn adopt(
        &mut self,
        settings: ShortcutSettings,
        capabilities: ShortcutHostCapabilities,
    ) -> Result<(), String> {
        let draft = Draft::new(settings.clone(), capabilities)?;
        self.draft = Some(draft);
        self.persisted = Some(settings);
        self.apply_plan = None;
        self.restore_plan = None;
        self.manual = None;
        self.wants_load = false;
        self.status = None;
        Ok(())
    }

    /// A staged edit landed: a showing apply preview no longer
    /// describes the draft and must not be confirmable, any prior
    /// feedback is spent, and the manual drawer closes - its slot
    /// indices and any pending swap were computed against the
    /// pre-edit draft and could silently retarget or replay. (A
    /// showing restore preview is about host preimages, not the
    /// draft, so it survives draft edits.)
    fn after_draft_change(&mut self) {
        self.manual = None;
        self.apply_plan = None;
        self.status = None;
    }

    /// Start an operation and return its generation.
    fn begin(&mut self, op: OpKind) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.in_flight = Some((self.generation, op));
        self.generation
    }

    /// Accept a completion only for the operation still in flight.
    /// A completion matching the canceled generation is `Canceled`:
    /// the operation settles (clearing `in_flight`) but its result is
    /// dropped, never resurrecting a canceled preview.
    fn take_op(&mut self, generation: u64, op: OpKind) -> OpDisposition {
        if self.in_flight != Some((generation, op)) {
            return OpDisposition::Stale;
        }
        self.in_flight = None;
        if self.canceled_generation == Some(generation) {
            self.canceled_generation = None;
            OpDisposition::Canceled
        } else {
            OpDisposition::Active
        }
    }

    /// True while a confirmed execute is in flight (dispatched):
    /// cancel gestures are ignored until it settles.
    fn executing(&self) -> bool {
        matches!(
            self.in_flight,
            Some((_, OpKind::ExecuteApply | OpKind::ExecuteRestore))
        )
    }

    /// Mark an in-flight read-only preview canceled. Execution
    /// operations are never cancelable this way: a confirmed execute
    /// always lands.
    fn cancel_in_flight_preview(&mut self) {
        if let Some((generation, OpKind::PlanApply | OpKind::PlanRestore)) = self.in_flight {
            self.canceled_generation = Some(generation);
        }
    }

    /// Settle a canceled in-flight preview whose effect the lane
    /// dropped instead of dispatching (it was still queued behind
    /// the ordinary lane when canceled). Only the canceled preview
    /// itself settles; its completion will never arrive, so leaving
    /// it tracked would strand `busy` forever.
    pub(super) fn settle_canceled_preview(&mut self, generation: u64) -> bool {
        self.canceled_generation == Some(generation) && self.settle_preview(generation)
    }

    /// Settle an in-flight preview whose effect the lane suppressed
    /// rather than dispatched (for example the automatic post-restore
    /// apply refresh while a close is pending). Plan operations
    /// only; a confirmed execute is never settled this way.
    pub(super) fn settle_dropped_preview(&mut self, generation: u64) -> bool {
        self.settle_preview(generation)
    }

    /// Clear a matching in-flight plan operation the way its
    /// canceled completion would (`take_op` plus the preview
    /// bookkeeping), for effects that will never be dispatched and
    /// therefore never complete.
    fn settle_preview(&mut self, generation: u64) -> bool {
        let Some((in_flight, op)) = self.in_flight else {
            return false;
        };
        if in_flight != generation || !matches!(op, OpKind::PlanApply | OpKind::PlanRestore) {
            return false;
        }
        self.in_flight = None;
        if self.canceled_generation == Some(generation) {
            self.canceled_generation = None;
        }
        if op == OpKind::PlanRestore {
            self.refresh_apply_after_restore = false;
        }
        self.retained_restore_summary = None;
        true
    }
}

fn summary_status(summary: String) -> Option<String> {
    if summary.is_empty() {
        None
    } else {
        Some(summary)
    }
}
