//! Keybindings lane integration for the parent reducer: forwards
//! messages to the staged shortcut reducer, serialises its effects
//! against the ordinary save+readback lane, and translates shortcut
//! effects into iced tasks. A child `impl State` module so the root
//! `state.rs` keeps the ordinary lane plus the integration match
//! arms; methods are `pub(super)` for those root call sites.

use tiler_core::settings_catalog::SettingsPageId;

use super::keybindings;
use super::{Effect, Message, State};

impl State {
    /// Forward one message to the staged shortcut reducer and
    /// serialise its effects against the ordinary lane: shortcut
    /// backend work only starts while no ordinary save/readback is in
    /// flight (queued effects dispatch when the lane settles), and
    /// ordinary saves only start while no shortcut operation is
    /// active. A failed shortcut execution cancels a pending close,
    /// mirroring a failed ordinary save; a settled shortcut lane
    /// flushes queued ordinary edits and finishes a pending close.
    pub(super) fn apply_keybindings(&mut self, message: keybindings::Message) -> Vec<Effect> {
        if matches!(message, keybindings::Message::CancelDrawer) && self.recorder_view().is_some() {
            return self.dismiss_recorder();
        }
        if self.capture_input_generation().is_some()
            && !matches!(
                message,
                keybindings::Message::LoadFinished { .. }
                    | keybindings::Message::PlanApplyFinished { .. }
                    | keybindings::Message::PlanRestoreFinished { .. }
                    | keybindings::Message::ExecuteApplyFinished { .. }
                    | keybindings::Message::ExecuteRestoreFinished { .. }
            )
        {
            return Vec::new();
        }
        // A confirm is only forwarded while a snapshot is loaded
        // and not awaiting reload, the ordinary lane is free, no
        // close is pending, and no shortcut operation is active.
        // Queuing an execution behind ordinary activity (or
        // a closing window) could let the write outlive the preview
        // the user confirmed - e.g. an Escape that hides the preview
        // while the write still runs. A declined confirm leaves the
        // preview untouched for a later explicit confirm.
        if matches!(
            &message,
            keybindings::Message::ConfirmApply(_) | keybindings::Message::ConfirmRestore(_)
        ) && !self.shortcut_confirmation_available()
        {
            return Vec::new();
        }
        // User-initiated shortcut backend work only starts from an
        // editable state (the same eligibility the view renders):
        // not before the first snapshot, not while awaiting reload,
        // and not once a close is pending. A stale delivered UI
        // event must not start new work in those states - e.g. a
        // preview queued behind a closing window, or a reload
        // racing the recovery reread. Internal completions are not
        // gated: they settle operations already started. Ordinary
        // save flights and their reconcile readbacks stay editable
        // (`can_edit`), so previews still queue behind them.
        if matches!(
            &message,
            keybindings::Message::Reload
                | keybindings::Message::PreviewApply
                | keybindings::Message::PreviewRestore
        ) && !self.can_edit()
        {
            return Vec::new();
        }
        // In-memory draft/drawer/filter mutations follow the same
        // eligibility the view renders (`editable`): refused while
        // not loaded, awaiting reload, or closing. They cannot
        // trigger backend I/O, but forwarding them would leave the
        // reducer state diverged from what the locked view shows.
        // Cancel and `*Finished` completions are never gated: they
        // settle work already started.
        if matches!(
            &message,
            keybindings::Message::Search(_)
                | keybindings::Message::Category(_)
                | keybindings::Message::Profile(_)
                | keybindings::Message::ConflictMode(_)
                | keybindings::Message::OpenManual(..)
                | keybindings::Message::ToggleModifier(_)
                | keybindings::Message::KeySearch(_)
                | keybindings::Message::SelectKey(_)
                | keybindings::Message::AcceptChord
                | keybindings::Message::Swap
                | keybindings::Message::Remove(..)
                | keybindings::Message::Inherit(_)
        ) && !self.can_edit()
        {
            return Vec::new();
        }
        if matches!(message, keybindings::Message::OpenManual(..)) {
            self.leave_unavailable_recorder();
        }
        let failed = self.keybindings.active_execution_failed(&message);
        let kb_effects = self.keybindings.apply(message);
        let mut effects = Vec::new();
        for effect in kb_effects {
            self.dispatch_kb_effect(effect, &mut effects);
        }
        // A preview canceled while its effect sat queued behind the
        // ordinary lane never needs dispatching: drop the queued
        // effect and settle the child operation (its completion
        // would only have been dropped as canceled anyway).
        self.settle_droppable_pending_preview();
        if failed && self.close_pending {
            self.close_pending = false;
            // Route to the Keybindings page so the explanation (kept
            // in shortcut status) is visible, instead of stranding
            // the user on whichever page they navigated to while the
            // confirmed execute was running.
            self.page = SettingsPageId::Keybindings;
        }
        if !self.keybindings.busy() {
            self.drain_kb_effects(&mut effects);
        }
        if !self.keybindings.busy() && !self.debounce_pending {
            // Never flush a slider drag early just because shortcut
            // work settled; the debounce timer (or a release) starts
            // that save.
            self.try_start_save(&mut effects);
            if self.close_pending && self.in_flight.is_none() && !self.loading {
                effects.push(Effect::CloseWindow);
            }
        }
        effects
    }

    /// The ordinary lane is free to run one shortcut operation: no
    /// load/readback and no save in flight.
    fn kb_lane_free(&self) -> bool {
        !self.loading && self.in_flight.is_none()
    }

    /// Generation of a read-only preview effect.
    fn preview_generation(effect: &keybindings::Effect) -> Option<u64> {
        match effect {
            keybindings::Effect::PlanApply { generation, .. }
            | keybindings::Effect::PlanRestore { generation } => Some(*generation),
            _ => None,
        }
    }

    /// Drop the queued preview effect when it must not be dispatched:
    /// it was canceled while queued, or any read-only preview queued
    /// behind the ordinary lane when a close is pending (the window
    /// is closing; planning would only delay it). The parent retires
    /// queued previews eagerly at `CloseRequested` - before the
    /// ordinary save flush and the post-save reconcile - and
    /// `apply_keybindings` retires a just-canceled preview, so this
    /// never has to run as part of drain settlement. Settling the
    /// child operation is part of the drop, otherwise it stays
    /// `busy()` with no effect ever to complete it.
    pub(super) fn settle_droppable_pending_preview(&mut self) -> bool {
        let Some(generation) = self
            .pending_kb_effect
            .as_ref()
            .and_then(Self::preview_generation)
        else {
            return false;
        };
        let droppable = self.keybindings.settle_canceled_preview(generation)
            || (self.close_pending && self.keybindings.settle_dropped_preview(generation));
        if droppable {
            self.pending_kb_effect = None;
        }
        droppable
    }

    /// Start a shortcut effect now when the ordinary lane is free,
    /// otherwise queue it for the next settle point.
    pub(super) fn dispatch_kb_effect(
        &mut self,
        effect: keybindings::Effect,
        effects: &mut Vec<Effect>,
    ) {
        // The only `PlanApply` reaching dispatch while a close is
        // pending is the automatic post-Restore refresh (user
        // previews are gated in `apply_keybindings` above): settle
        // it undispatched instead of delaying the close for a
        // read-only preview nobody will confirm.
        if self.close_pending
            && let keybindings::Effect::PlanApply { generation, .. } = &effect
            && self.keybindings.settle_dropped_preview(*generation)
        {
            return;
        }
        if self.kb_lane_free() {
            effects.push(Effect::Keybindings(effect));
        } else {
            // The child reducer allows one operation in flight, and
            // the pending slot holds exactly that operation's effect,
            // so a second queued effect cannot exist.
            debug_assert!(
                self.pending_kb_effect.is_none(),
                "one shortcut operation in flight at a time"
            );
            self.pending_kb_effect = Some(effect);
        }
    }

    /// Dispatch the queued shortcut effect while the ordinary lane is free.
    /// Dispatch only: droppable previews are retired eagerly where
    /// they become droppable (cancel in `apply_keybindings`, close
    /// at `CloseRequested`, post-Restore refresh in
    /// `dispatch_kb_effect`), never here - settling here would run
    /// after the ordinary reconcile has already tried (and failed)
    /// to flush queued edits behind the still-busy preview.
    pub(super) fn drain_kb_effects(&mut self, effects: &mut Vec<Effect>) {
        if self.kb_lane_free()
            && let Some(effect) = self.pending_kb_effect.take()
        {
            effects.push(Effect::Keybindings(effect));
        }
    }

    /// Translate one shortcut effect into an iced task. Backend work
    /// runs inside the task future through the composed backend in
    /// the shared slot; with no backend composed yet the outcome is
    /// an honest failure and no shortcut call happens.
    pub(super) fn keybindings_task(
        &self,
        keybindings_effect: keybindings::Effect,
    ) -> iced::Task<Message> {
        let slot = self.backend.clone();
        match keybindings_effect {
            keybindings::Effect::Load { generation } => iced::Task::perform(
                async move {
                    match super::lock_backend(&slot).clone() {
                        Some(composed) => {
                            keybindings::runner::run_load(composed.backend.shortcuts())
                        }
                        None => keybindings::LoadOutcome::Failed(
                            "settings backend is unavailable".to_owned(),
                        ),
                    }
                },
                move |outcome| {
                    Message::Keybindings(Box::new(keybindings::Message::LoadFinished {
                        generation,
                        outcome,
                    }))
                },
            ),
            keybindings::Effect::PlanApply {
                generation,
                baseline,
                settings,
            } => iced::Task::perform(
                async move {
                    match super::lock_backend(&slot).clone() {
                        Some(composed) => keybindings::runner::run_plan_apply(
                            composed.backend.shortcuts(),
                            &baseline,
                            &settings,
                        ),
                        None => keybindings::PlanApplyOutcome::Failed(
                            "settings backend is unavailable".to_owned(),
                        ),
                    }
                },
                move |outcome| {
                    Message::Keybindings(Box::new(keybindings::Message::PlanApplyFinished {
                        generation,
                        outcome,
                    }))
                },
            ),
            keybindings::Effect::ExecuteApply { generation, plan } => iced::Task::perform(
                async move {
                    match super::lock_backend(&slot).clone() {
                        Some(composed) => keybindings::runner::run_execute_apply(
                            composed.backend.shortcuts(),
                            &plan,
                        ),
                        None => keybindings::ExecuteOutcome::Failed(
                            "settings backend is unavailable".to_owned(),
                        ),
                    }
                },
                move |outcome| {
                    Message::Keybindings(Box::new(keybindings::Message::ExecuteApplyFinished {
                        generation,
                        outcome,
                    }))
                },
            ),
            keybindings::Effect::PlanRestore { generation } => iced::Task::perform(
                async move {
                    match super::lock_backend(&slot).clone() {
                        Some(composed) => {
                            keybindings::runner::run_plan_restore(composed.backend.shortcuts())
                        }
                        None => keybindings::PlanRestoreOutcome::Failed(
                            "settings backend is unavailable".to_owned(),
                        ),
                    }
                },
                move |outcome| {
                    Message::Keybindings(Box::new(keybindings::Message::PlanRestoreFinished {
                        generation,
                        outcome,
                    }))
                },
            ),
            keybindings::Effect::ExecuteRestore { generation, plan } => iced::Task::perform(
                async move {
                    match super::lock_backend(&slot).clone() {
                        Some(composed) => keybindings::runner::run_execute_restore(
                            composed.backend.shortcuts(),
                            &plan,
                        ),
                        None => keybindings::ExecuteOutcome::Failed(
                            "settings backend is unavailable".to_owned(),
                        ),
                    }
                },
                move |outcome| {
                    Message::Keybindings(Box::new(keybindings::Message::ExecuteRestoreFinished {
                        generation,
                        outcome,
                    }))
                },
            ),
        }
    }
}
