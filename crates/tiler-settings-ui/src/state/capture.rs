use std::time::Instant;

use iced::keyboard;
use tiler_core::shortcuts::ActionId;

use crate::capture_key::{self, CaptureKey};
use crate::capture_lease::{self, CapturePauseLease, Status};

use super::{Effect, State, keybindings};

#[derive(Default)]
pub(super) struct Recorder {
    lease: CapturePauseLease,
    focused: bool,
    generation: u64,
    open: bool,
    hint: Option<&'static str>,
    /// The button that started the current capture. Kept on the
    /// recorder (not derived from the manual drawer or the open
    /// recorder view, both of which close at completion/cancel)
    /// so the initiator keeps its exact retain target while the
    /// lease is still settling; retired by `capture_target` once
    /// the lease settles.
    target: Option<(ActionId, Option<usize>)>,
}

pub(crate) enum RecorderView {
    Starting,
    Recording(Option<&'static str>),
    Unavailable,
}

impl Recorder {
    pub(super) fn settled(&self) -> bool {
        self.lease.settled()
    }

    pub(super) fn effect_task(
        &mut self,
        effect: capture_lease::Effect,
    ) -> iced::Task<capture_lease::Message> {
        self.lease.effect_task(effect)
    }
}

impl State {
    pub(crate) fn capture_start_available(&self) -> bool {
        self.recorder.focused && self.shortcut_confirmation_available()
    }

    pub(crate) fn recorder_view(&self) -> Option<(u64, RecorderView)> {
        if !self.recorder.open || self.keybindings.manual().is_none() {
            return None;
        }
        let view = match self.recorder.lease.status() {
            Status::Starting => RecorderView::Starting,
            Status::Recording(_) => RecorderView::Recording(self.recorder.hint),
            _ => RecorderView::Unavailable,
        };
        Some((self.recorder.generation, view))
    }

    pub(crate) fn capture_input_generation(&self) -> Option<u64> {
        match self.recorder_view()? {
            (generation, RecorderView::Starting | RecorderView::Recording(_)) => Some(generation),
            (_, RecorderView::Unavailable) => None,
        }
    }

    /// The exact button to retain focus for: the capture initiator,
    /// for exactly as long as its lease is unsettled. Completion,
    /// cancel, window-loss dismiss and lease expiry all close the
    /// recorder view synchronously while chips stay disabled until
    /// the lease settles (End acknowledgement, or a cancelled Begin
    /// playing out), so the target outlives the view and retires
    /// with settlement.
    pub(crate) fn capture_target(&self) -> Option<(ActionId, Option<usize>)> {
        if self.recorder.settled() {
            None
        } else {
            self.recorder.target
        }
    }

    pub(super) fn start_capture(&mut self, action: ActionId, slot: Option<usize>) -> Vec<Effect> {
        if !self.capture_start_available()
            || !self.keybindings.draft().is_some_and(|draft| {
                draft.resolved().bindings.contains_key(&action)
                    && slot.is_none_or(|index| index < draft.resolved().chords(action).len())
            })
        {
            return Vec::new();
        }
        self.keybindings
            .apply(keybindings::Message::OpenManual(action, slot));
        self.recorder.generation = self.recorder.generation.wrapping_add(1);
        self.recorder.open = true;
        self.recorder.hint = None;
        self.recorder.target = Some((action, slot));
        capture_effect(self.recorder.lease.start(true))
    }

    pub(super) fn capture_key(
        &mut self,
        generation: u64,
        event: &keyboard::Event,
        now: Instant,
    ) -> Vec<Effect> {
        if Some(generation) != self.capture_input_generation() {
            return Vec::new();
        }
        if !self.can_edit() {
            return self.dismiss_recorder();
        }
        let Some(draft) = self.keybindings.draft() else {
            return Vec::new();
        };
        let key = capture_key::map(event, draft.settings().primary_modifier);
        if key == CaptureKey::Cancel {
            return self.dismiss_recorder();
        }
        if !self.recorder.lease.is_recording() {
            return Vec::new();
        }
        if !self.recorder.lease.is_recording_at(now) {
            return capture_effect(self.recorder.lease.cancel());
        }
        match key {
            CaptureKey::Invalid(hint) => {
                self.recorder.hint = Some(hint);
                Vec::new()
            }
            CaptureKey::Chord(chord) => {
                let effects = self.capture_manual(generation);
                self.keybindings.accept_recorded_chord(chord);
                effects
            }
            _ => Vec::new(),
        }
    }

    pub(super) fn cancel_capture(&mut self, generation: u64) -> Vec<Effect> {
        if self.recorder.open && self.recorder.generation == generation {
            self.dismiss_recorder()
        } else {
            Vec::new()
        }
    }

    pub(super) fn capture_manual(&mut self, generation: u64) -> Vec<Effect> {
        if !self.recorder.open || self.recorder.generation != generation {
            return Vec::new();
        }
        self.recorder.open = false;
        capture_effect(self.recorder.lease.cancel())
    }

    pub(super) fn leave_unavailable_recorder(&mut self) {
        self.recorder.open = false;
    }

    pub(super) fn dismiss_recorder(&mut self) -> Vec<Effect> {
        if self.recorder.open {
            self.recorder.open = false;
            if self.keybindings.manual().is_some() {
                self.keybindings.apply(keybindings::Message::CancelDrawer);
            }
        }
        capture_effect(self.recorder.lease.cancel())
    }

    pub(super) fn capture_window_focus(&mut self, focused: bool) -> Vec<Effect> {
        self.recorder.focused = focused;
        if !focused && self.capture_input_generation().is_some() {
            self.dismiss_recorder()
        } else {
            Vec::new()
        }
    }

    pub(super) fn capture_lease_finished(
        &mut self,
        message: capture_lease::Message,
    ) -> Vec<Effect> {
        let was_settled = self.recorder.settled();
        let mut effects = capture_effect(self.recorder.lease.apply(message));
        if !was_settled
            && self.recorder.settled()
            && self.close_pending
            && !self.loading
            && self.in_flight.is_none()
            && !self.keybindings.busy()
            && self.pending_kb_effect.is_none()
        {
            effects.push(Effect::CloseWindow);
        }
        effects
    }
}

fn capture_effect(effect: Option<capture_lease::Effect>) -> Vec<Effect> {
    effect.map(Effect::CaptureLease).into_iter().collect()
}
