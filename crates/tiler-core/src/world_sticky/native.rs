//! Native sticky commands: authorized state-target minting for sticky on/off,
//! exact prior-save capture, and restart reacquirement of restored bindings.
//! Same inherent `impl` ownership as the parent module; method paths unchanged.

use std::collections::BTreeSet;

use super::{StickyRoute, refused};
use crate::directional::WindowId;
use crate::intent_data::IntentData;
use crate::session::DomainKey;
use crate::world_commands::CommandApplied;
use crate::world_engine::{KIND_OPERATION, MSG_OPERATION};
use crate::world_report::{AttemptOutcome, CommandRejectKind, CommandResult, StateProperty};
use crate::world_state::{MAX_RETAINED_STATE_BINDINGS, NativeStickyMeta};
use crate::world_transaction::WorldTransaction;

impl WorldTransaction<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn execute_native_sticky_command(
        &mut self,
        command_seq: u64,
        window: &WindowId,
        desired_some: Option<bool>,
        src: &DomainKey,
        dest: &DomainKey,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        let desired = match desired_some {
            Some(value) => value,
            None => match self.sticky_current(window) {
                Some(current) => !current,
                None => {
                    self.world.command_result = Some(CommandResult::Rejected {
                        kind: CommandRejectKind::StateUnknown,
                    });
                    self.note_command(command_seq);
                    return CommandApplied::NoEffect;
                }
            },
        };
        match self.sticky_current(window) {
            None => {
                self.world.command_result = Some(CommandResult::Rejected {
                    kind: CommandRejectKind::StateUnknown,
                });
                self.note_command(command_seq);
                return CommandApplied::NoEffect;
            }
            Some(current)
                if current == desired && !self.native_sticky_needs_reauthorize(window) =>
            {
                self.note_command(command_seq);
                return CommandApplied::NoEffect;
            }
            _ => {}
        }
        if desired {
            self.run_native_sticky_on(command_seq, window, src, dest, held_scopes)
        } else {
            self.run_native_sticky_off(command_seq, window, src, dest, false)
        }
    }

    fn native_sticky_needs_reauthorize(&self, window: &WindowId) -> bool {
        match self
            .world
            .settlement
            .retained_states
            .get(&(window.clone(), StateProperty::Sticky))
        {
            Some(binding) => {
                binding.spent
                    && !matches!(
                        binding.disposition,
                        AttemptOutcome::Applied | AttemptOutcome::Unattempted
                    )
            }
            None => false,
        }
    }

    fn native_prior_exact(&self, window: &WindowId) -> (Option<IntentData>, bool) {
        let prior_saved = self
            .world
            .intent
            .intent_desired
            .get(window)
            .and_then(|entry| *entry);
        let mut unknown = false;
        if self.world.intent.intent_conflicts.contains(window) {
            unknown = true;
        }
        if self.world.intent.intent_sticky_saturated {
            unknown = true;
        }
        if self.world.intent.sticky_saved_incomplete {
            unknown = true;
        }
        if prior_saved.is_none()
            && self.world.intent.intent_desired.len() >= crate::world_report::MAX_INTENT_DESIRED
        {
            unknown = true;
        }
        (prior_saved, unknown)
    }

    fn native_check_binding_cap(&self, window: &WindowId) -> bool {
        self.world
            .settlement
            .retained_states
            .contains_key(&(window.clone(), StateProperty::Sticky))
            || self.world.settlement.retained_states.len() < MAX_RETAINED_STATE_BINDINGS
    }

    /// Shared native sticky-on binding mint: one unspent `Sticky=true`
    /// target with the exact pre-command runtime snapshot. Live commands
    /// and restart reacquirement both establish through here so
    /// publication, settlement, and rollback stay uniform.
    #[allow(clippy::too_many_arguments)]
    fn mint_native_sticky_on_binding(
        &mut self,
        window: &WindowId,
        home: DomainKey,
        dest: DomainKey,
        command_seq: Option<u64>,
        requested_save: Option<IntentData>,
        prior_saved: Option<IntentData>,
        prior_restored_sticky: Option<bool>,
        prior_restored_floats: bool,
        prior_live_rule_only_sticky: bool,
        prior_float: bool,
    ) {
        let revision = self.world.state_revision + 1;
        let meta = NativeStickyMeta {
            command_seq,
            prior_saved,
            prior_restored_sticky,
            prior_restored_floats,
            prior_live_rule_only_sticky,
            prior_float,
            home,
            dest: dest.clone(),
            requested: true,
            requested_save,
            is_toggle_float_clear: false,
            followup_done: false,
        };
        self.world.settlement.retained_states.insert(
            (window.clone(), StateProperty::Sticky),
            crate::world_state::RetainedStateBinding {
                target: crate::world_state::RetainedStateTarget {
                    window: window.clone(),
                    property: StateProperty::Sticky,
                    value: true,
                    revision,
                },
                pending: None,
                spent: false,
                disposition: AttemptOutcome::Unattempted,
                issued_obs: self.world.staged.observation.observation_seq,
                meta: crate::world_state::StateBindingMeta::Sticky(meta),
            },
        );
    }

    /// Restart reacquirement for one committed sticky restore: absent-only
    /// native `Sticky=true` binding through the shared live establishment
    /// so the ordinary authorized target reacquires all-desktop membership.
    /// Native-only; composed keeps visibility provenance without a state
    /// target. No save is queued here (import mints none) and existing
    /// bindings are never replaced, so repeat observations cannot mint
    /// over spent/Applied proof. An already-true native fact still mints:
    /// the write is idempotent and settlement stays uniform with live
    /// sticky-on, which likewise mints when already sticky.
    pub(crate) fn ensure_restored_sticky_binding(&mut self, window: &WindowId, prior: bool) {
        if self.sticky_route() != StickyRoute::Native {
            return;
        }
        if self
            .world
            .settlement
            .retained_states
            .contains_key(&(window.clone(), StateProperty::Sticky))
        {
            return;
        }
        if !self.native_check_binding_cap(window) {
            return;
        }
        // Fail-closed knowledge gates mirror live sticky-on: a latched
        // incomplete prior, conflict, saturation, or full saved map never
        // mints a target. This keeps the null/null-coherence refusals
        // binding-free while healthy restores still reacquire.
        if self.native_prior_exact(window).1 {
            return;
        }
        let Some(home) = self.staged_homing(window) else {
            return;
        };
        let Some(dest) = self.sticky_dest(&home, window) else {
            return;
        };
        let prior_saved = self
            .world
            .intent
            .intent_desired
            .get(window)
            .and_then(|entry| *entry);
        let prior_restored_floats = self.world.intent.restored_floats.contains(window);
        let prior_live_rule_only_sticky = self.world.intent.live_rule_only_sticky.contains(window);
        let prior_float = self.world.is_exception_window_any(window);
        let requested_save = Some(IntentData::new(Some(true), Some(prior)));
        // Rollback preserve: the snapshot keeps the just-committed import,
        // so a proven refusal restores (not erases) sticky provenance.
        self.mint_native_sticky_on_binding(
            window,
            home,
            dest,
            None,
            requested_save,
            prior_saved,
            Some(prior),
            prior_restored_floats,
            prior_live_rule_only_sticky,
            prior_float,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn run_native_sticky_on(
        &mut self,
        command_seq: u64,
        window: &WindowId,
        src: &DomainKey,
        dest: &DomainKey,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        if !self.native_check_binding_cap(window) {
            return refused(KIND_OPERATION, MSG_OPERATION);
        }
        let (prior_saved, prior_unknown) = self.native_prior_exact(window);
        if prior_unknown {
            return refused(KIND_OPERATION, MSG_OPERATION);
        }
        let home = src.clone();
        let dest_key = dest.clone();
        // Pre-mutation snapshot for settlement/rollback: capture before
        // any transition or write-cache mutation.
        let snap_restored = self.world.intent.restored_sticky.get(window).copied();
        let snap_floats = self.world.intent.restored_floats.contains(window);
        let snap_marker = self.world.intent.live_rule_only_sticky.contains(window);
        let snap_float = self.world.is_exception_window_any(window);
        // Spent-ambiguous retry on the same semantic: the composed
        // transition would no-op with no queued save, yet a new target is
        // minted. Re-emit the canonical save preserving the original
        // sticky prior instead of recomputing the now-float runtime.
        if self.sticky_current(window) == Some(true) && self.native_sticky_needs_reauthorize(window)
        {
            let prior = match snap_restored {
                Some(prior) => prior,
                None => return refused(KIND_OPERATION, MSG_OPERATION),
            };
            let requested_save = Some(IntentData::new(Some(true), Some(prior)));
            if !self.world.intent.intent_desired.contains_key(window)
                && (self.world.intent.intent_desired.len()
                    >= crate::world_report::MAX_INTENT_DESIRED
                    || (self.intent_ledger_used() >= crate::world_report::MAX_INTENT_RECORDS
                        && !self.world.intent.restored_sticky.contains_key(window)))
            {
                return refused(KIND_OPERATION, MSG_OPERATION);
            }
            // Reauthorize preserves the live rule-only marker untouched:
            // the classifier reports no rule origin while sticky
            // dominates, so recapturing here would lose it (S3 D3).
            self.upsert_retained_intent_desire(window, requested_save);
            self.mint_native_sticky_on_binding(
                window,
                home,
                dest_key,
                Some(command_seq),
                requested_save,
                prior_saved,
                snap_restored,
                snap_floats,
                snap_marker,
                snap_float,
            );
            self.note_command(command_seq);
            return CommandApplied::NoEffect;
        }
        let applied = self.run_sticky_transition(command_seq, window, src, dest, true, held_scopes);
        match (&applied, &self.world.command_result) {
            (CommandApplied::NoEffect, None) => {}
            _ => return applied,
        }
        let requested_save = self
            .world
            .intent
            .intent_desired
            .get(window)
            .and_then(|entry| *entry)
            .or(Some(IntentData::new(Some(true), Some(snap_float))));
        self.mint_native_sticky_on_binding(
            window,
            home,
            dest_key,
            Some(command_seq),
            requested_save,
            prior_saved,
            snap_restored,
            snap_floats,
            snap_marker,
            snap_float,
        );
        CommandApplied::NoEffect
    }

    pub(super) fn run_native_sticky_off(
        &mut self,
        command_seq: u64,
        window: &WindowId,
        src: &DomainKey,
        dest: &DomainKey,
        is_toggle_float_clear: bool,
    ) -> CommandApplied {
        if !self.native_check_binding_cap(window) {
            return refused(KIND_OPERATION, MSG_OPERATION);
        }
        let (prior_saved, prior_unknown) = self.native_prior_exact(window);
        if prior_unknown {
            return refused(KIND_OPERATION, MSG_OPERATION);
        }
        // Pre-mutation snapshot for settlement/rollback.
        let snap_restored = self.world.intent.restored_sticky.get(window).copied();
        let snap_floats = self.world.intent.restored_floats.contains(window);
        let snap_marker = self.world.intent.live_rule_only_sticky.contains(window);
        let snap_float = self.world.is_exception_window_any(window);
        // Live rule-only sticky-off (S3 D3): the marker captured at
        // sticky-on (or latched for adopted native sticky) clears the
        // intent slot instead of saving the prior, so the Applied
        // followup re-evaluates current rules with no manual
        // provenance. An adopted window with no marker yet is judged by
        // its current classification: no semantic sticky dominates it,
        // so a rule-only float still reads `app_rule_float` here.
        // `ToggleFloat` clearing keeps its explicit tile authority and
        // never takes this lane.
        let adopted_rule_only = !is_toggle_float_clear
            && snap_restored.is_none()
            && self
                .world
                .staged
                .facts
                .get(window)
                .and_then(|fact| fact.sticky)
                == Some(true)
            && self.derived_for(window).app_rule_float;
        let rule_only_off = !is_toggle_float_clear && (snap_marker || adopted_rule_only);
        let requested_save = if is_toggle_float_clear {
            Some(IntentData::new(Some(false), None))
        } else if rule_only_off {
            None
        } else {
            let prior_bool = match self.sticky_prior_for_off(window) {
                Some(prior) => prior,
                None => return refused(KIND_OPERATION, MSG_OPERATION),
            };
            Some(IntentData::new(Some(prior_bool), None))
        };
        if !self.world.intent.intent_desired.contains_key(window)
            && (self.world.intent.intent_desired.len() >= crate::world_report::MAX_INTENT_DESIRED
                || (self.intent_ledger_used() >= crate::world_report::MAX_INTENT_RECORDS
                    && !self.world.intent.restored_sticky.contains_key(window)))
        {
            return refused(KIND_OPERATION, MSG_OPERATION);
        }
        let home = src.clone();
        let dest_key = dest.clone();
        let revision = self.world.state_revision + 1;
        // Adopted native sticky (raw true with no restored provenance) would
        // otherwise lose its sticky-float hold if raw flips false before the
        // correlated clear proof arrives: the ordinary sweep would tile it
        // prematurely. Retain semantic provenance (adopted prior true) while
        // the binding awaits proof. Joint-ledger bound plus runtime preimage
        // (captured above) gate the insert; raw facts are never rewritten.
        if snap_restored.is_none()
            && self
                .world
                .staged
                .facts
                .get(window)
                .and_then(|fact| fact.sticky)
                == Some(true)
        {
            if self.intent_ledger_used() >= crate::world_report::MAX_INTENT_RECORDS {
                return refused(KIND_OPERATION, MSG_OPERATION);
            }
            self.world
                .intent
                .restored_sticky
                .insert(window.clone(), true);
            if rule_only_off {
                self.world
                    .intent
                    .live_rule_only_sticky
                    .insert(window.clone());
            }
        }
        self.upsert_retained_intent_desire(window, requested_save);
        let meta = NativeStickyMeta {
            command_seq: Some(command_seq),
            prior_saved,
            prior_restored_sticky: snap_restored,
            prior_restored_floats: snap_floats,
            prior_live_rule_only_sticky: snap_marker,
            prior_float: snap_float,
            home,
            dest: dest_key.clone(),
            requested: false,
            requested_save,
            is_toggle_float_clear,
            followup_done: false,
        };
        self.world.settlement.retained_states.insert(
            (window.clone(), StateProperty::Sticky),
            crate::world_state::RetainedStateBinding {
                target: crate::world_state::RetainedStateTarget {
                    window: window.clone(),
                    property: StateProperty::Sticky,
                    value: false,
                    revision,
                },
                pending: None,
                spent: false,
                disposition: AttemptOutcome::Unattempted,
                issued_obs: self.world.staged.observation.observation_seq,
                meta: crate::world_state::StateBindingMeta::Sticky(meta),
            },
        );
        self.note_command(command_seq);
        CommandApplied::NoEffect
    }
}
