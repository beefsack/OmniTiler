//! Composed sticky execution: `SetSticky`/`ToggleSticky`, plus `ToggleFloat`
//! clearing sticky on the composed route. Native sticky commands produce
//! retained `Sticky` state targets with exact prior-save metadata.
//!
//! Both-host-absent consumes with a typed `StateUnsupported` rejection;
//! native unknown sticky consumes with typed `StateUnknown`. Transitions
//! never rewrite raw facts: composed mutates provenance maps plus core
//! membership on a clone, then restages (`stage_facts`/
//! `build_staged_domains`) and sweeps the affected domains there. Native
//! off/`ToggleFloat` clears hold runtime (no premature tile/home
//! transition) until correlated clear proof settles through
//! `run_native_sticky_followups`.
//! The live engine adopts the clone only after every affected sweep and
//! homing check succeeds, so envelope rejections leak no map, session,
//! or record mutation. Accepted mutations update the retained
//! `intent_desired` owner in execution order; proven-refusal rollback
//! replaces the target with the exact prior. Publication projects the
//! entire map and never drains it; visibility decoration lives in
//! `decorate_sticky_visibility` and native state publication in
//! `decorate_native_sticky_state` below.

use crate::world_transaction::WorldTransaction;
use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{WindowId, WorkspaceId};
use crate::geometry::Rect;
use crate::intent_data::IntentData;
use crate::session::{DomainKey, OutputDomain};
use crate::world_commands::CommandApplied;
use crate::world_diagnostics::reborrow_sink;
use crate::world_engine::{
    KIND_IN_FLIGHT, KIND_OPERATION, KIND_SCOPE_HELD, MSG_IN_FLIGHT, MSG_OPERATION, MSG_SCOPE_HELD,
};
use crate::world_layout::centered_float_rect;
use crate::world_members::MemberState;
use crate::world_report::{
    AttemptOutcome, CommandRejectKind, CommandResult, HoldReason, ScopeAuthority, StateProperty,
    StateTarget, TransferKind, VisibilityTarget, WindowDesire,
};
use crate::world_state::{MAX_RETAINED_STATE_BINDINGS, NativeStickyMeta};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StickyRoute {
    Native,
    Composed,
    Unsupported,
}

fn refused(kind: &'static str, message: &'static str) -> CommandApplied {
    CommandApplied::Rejected { kind, message }
}

impl WorldTransaction<'_> {
    pub(crate) fn sticky_route(&self) -> StickyRoute {
        let caps = self.connection.capabilities();
        if caps.is_some_and(|c| c.native_sticky) {
            return StickyRoute::Native;
        }
        if caps.is_some_and(|c| c.window_suppression) {
            return StickyRoute::Composed;
        }
        StickyRoute::Unsupported
    }

    fn usable_pending_sticky(&self, window: &WindowId) -> Option<IntentData> {
        self.world
            .intent
            .pending_intent
            .get(window)
            .copied()
            .filter(|_| !self.world.intent.intent_conflicts.contains(window))
            .filter(|data| data.sticky_prior.is_some())
    }

    /// Current semantic sticky state: `Some(true)` means sticky (restored
    /// provenance or a usable pending whole record), `Some(false)` means
    /// proven non-sticky, `None` means unknown (native route with an
    /// unreadable `sticky:null`, never inferred).
    pub(crate) fn sticky_current(&self, window: &WindowId) -> Option<bool> {
        // Native observations are authoritative for command decisions: an
        // unreadable `sticky:null` is unknown even when semantic maps
        // (restored provenance, usable pending) claim a value. Composed
        // keeps the semantic fallback.
        if self.sticky_route() == StickyRoute::Native
            && self
                .world
                .staged
                .facts
                .get(window)
                .and_then(|fact| fact.sticky)
                .is_none()
        {
            return None;
        }
        if self.world.intent.restored_sticky.contains_key(window) {
            return Some(true);
        }
        if self.usable_pending_sticky(window).is_some() {
            return Some(true);
        }
        match self.sticky_route() {
            StickyRoute::Composed | StickyRoute::Unsupported => Some(false),
            StickyRoute::Native => self
                .world
                .staged
                .facts
                .get(window)
                .and_then(|fact| fact.sticky),
        }
    }

    fn sticky_prior_for_off(&self, window: &WindowId) -> Option<bool> {
        if let Some(prior) = self.world.intent.restored_sticky.get(window).copied() {
            return Some(prior);
        }
        if let Some(data) = self.usable_pending_sticky(window) {
            return data.sticky_prior;
        }
        // Adopted native sticky with no same-runtime origin: prior-float.
        if self
            .world
            .staged
            .facts
            .get(window)
            .and_then(|fact| fact.sticky)
            == Some(true)
        {
            return Some(true);
        }
        None
    }

    /// Current-workspace destination on the fact's output: the adapter echo
    /// wins through `effective_view`, else the retained view, else the ring
    /// head. `None` when the output names no known workspace.
    fn sticky_dest(&self, src: &DomainKey, window: &WindowId) -> Option<DomainKey> {
        let output = self
            .world
            .staged
            .facts
            .get(window)?
            .output
            .clone()
            .unwrap_or_else(|| src.output.clone());
        let view = self.effective_view(&output)?;
        if !self.known_workspace(&output, &view) {
            return None;
        }
        Some(DomainKey {
            output,
            workspace: WorkspaceId(view),
        })
    }

    fn native_unknown_safety_refusal(&self, window: &WindowId) -> Option<CommandApplied> {
        if self
            .world
            .settlement
            .retained
            .iter()
            .any(|transfer| matches!(&transfer.target.kind, TransferKind::Window(w) if w == window))
        {
            return Some(refused(KIND_IN_FLIGHT, MSG_IN_FLIGHT));
        }
        if self.is_held_window(window) || self.is_excluded_window(window) {
            return Some(refused(KIND_OPERATION, MSG_OPERATION));
        }
        if self
            .world
            .staged
            .facts
            .get(window)
            .is_some_and(|fact| fact.minimized == Some(true))
        {
            return Some(refused(KIND_OPERATION, MSG_OPERATION));
        }
        let derived = self.derived_for(window);
        if derived.own_excluded
            || derived.excluded
            || derived.hidden
            || derived.overlay_fullscreen
            || derived.overlay_maximized
        {
            return Some(refused(KIND_OPERATION, MSG_OPERATION));
        }
        None
    }

    /// Read-only pre-gates: staged homing, held scopes, readability,
    /// in-flight transfers, and the preexisting held/minimized/excluded/
    /// overlay safety gates. Returns `(source, current-workspace dest)`.
    fn sticky_pregates(
        &self,
        window: &WindowId,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> Result<(DomainKey, DomainKey), CommandApplied> {
        let Some(src) = self.staged_homing(window) else {
            return Err(refused(KIND_OPERATION, MSG_OPERATION));
        };
        if held_scopes.contains(&src) {
            return Err(refused(KIND_SCOPE_HELD, MSG_SCOPE_HELD));
        }
        if !self
            .world
            .staged
            .domains
            .iter()
            .any(|domain| domain.readable && domain.key == src)
        {
            return Err(refused(KIND_OPERATION, MSG_OPERATION));
        }
        let Some(fact) = self.world.staged.facts.get(window) else {
            return Err(refused(KIND_OPERATION, MSG_OPERATION));
        };
        if self
            .world
            .settlement
            .retained
            .iter()
            .any(|transfer| matches!(&transfer.target.kind, TransferKind::Window(w) if w == window))
        {
            return Err(refused(KIND_IN_FLIGHT, MSG_IN_FLIGHT));
        }
        if self.is_held_window(window) {
            return Err(refused(KIND_OPERATION, MSG_OPERATION));
        }
        if fact.minimized == Some(true) {
            return Err(refused(KIND_OPERATION, MSG_OPERATION));
        }
        if self.is_excluded_window(window) {
            return Err(refused(KIND_OPERATION, MSG_OPERATION));
        }
        let derived = self.derived_for(window);
        if derived.own_excluded
            || derived.excluded
            || derived.hidden
            || derived.overlay_fullscreen
            || derived.overlay_maximized
        {
            return Err(refused(KIND_OPERATION, MSG_OPERATION));
        }
        let Some(dest) = self.sticky_dest(&src, window) else {
            return Err(refused(KIND_OPERATION, MSG_OPERATION));
        };
        if held_scopes.contains(&dest) {
            return Err(refused(KIND_SCOPE_HELD, MSG_SCOPE_HELD));
        }
        if !self
            .world
            .staged
            .domains
            .iter()
            .any(|domain| domain.readable && domain.key == dest)
        {
            return Err(refused(KIND_OPERATION, MSG_OPERATION));
        }
        Ok((src, dest))
    }

    /// `SetSticky`/`ToggleSticky`: `Some(value)` sets, `None` toggles.
    pub(crate) fn execute_sticky_command(
        &mut self,
        command_seq: u64,
        window: &WindowId,
        desired_some: Option<bool>,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        if self.sticky_route() == StickyRoute::Native && self.sticky_current(window).is_none() {
            if self.native_unknown_safety_refusal(window).is_some() {
                let (src, dest) = match self.sticky_pregates(window, held_scopes) {
                    Ok(found) => found,
                    Err(rejected) => return rejected,
                };
                let _ = (src, dest);
            } else {
                self.world.command_result = Some(CommandResult::Rejected {
                    kind: CommandRejectKind::StateUnknown,
                });
                self.note_command(command_seq);
                return CommandApplied::NoEffect;
            }
        }
        let (src, dest) = match self.sticky_pregates(window, held_scopes) {
            Ok(found) => found,
            Err(rejected) => return rejected,
        };
        match self.sticky_route() {
            StickyRoute::Native => {}
            StickyRoute::Unsupported => {
                self.world.command_result = Some(CommandResult::Rejected {
                    kind: CommandRejectKind::StateUnsupported,
                });
                self.note_command(command_seq);
                return CommandApplied::NoEffect;
            }
            StickyRoute::Composed => {}
        }
        if self.sticky_route() == StickyRoute::Native {
            return self.execute_native_sticky_command(
                command_seq,
                window,
                desired_some,
                &src,
                &dest,
                held_scopes,
            );
        }
        let desired = match desired_some {
            Some(value) => value,
            None => !self.sticky_current(window).unwrap_or(false),
        };
        self.run_sticky_transition(command_seq, window, &src, &dest, desired, held_scopes)
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_native_sticky_command(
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

    fn run_native_sticky_off(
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

    /// Native `ToggleFloat` against a sticky subject: clears sticky but holds
    /// sticky-float runtime (no premature tile/home transition) until
    /// correlated clear proof. Queues the tile-base requested record before
    /// the actual native write. Unsupported route keeps StateUnsupported.
    pub(crate) fn execute_sticky_toggle_float(
        &mut self,
        command_seq: u64,
        window: &WindowId,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        if self.sticky_route() == StickyRoute::Unsupported {
            self.world.command_result = Some(CommandResult::Rejected {
                kind: CommandRejectKind::StateUnsupported,
            });
            self.note_command(command_seq);
            return CommandApplied::NoEffect;
        }
        if self.sticky_route() == StickyRoute::Native {
            if self.sticky_current(window) != Some(true) {
                match self.sticky_current(window) {
                    None => {
                        self.world.command_result = Some(CommandResult::Rejected {
                            kind: CommandRejectKind::StateUnknown,
                        });
                        self.note_command(command_seq);
                        return CommandApplied::NoEffect;
                    }
                    _ => return refused(KIND_OPERATION, MSG_OPERATION),
                }
            }
            let (src, dest) = match self.sticky_pregates(window, held_scopes) {
                Ok(found) => found,
                Err(rejected) => return rejected,
            };
            return self.run_native_sticky_off(command_seq, window, &src, &dest, true);
        }
        if !self.world.intent.restored_sticky.contains_key(window)
            && self.usable_pending_sticky(window).is_none()
        {
            return refused(KIND_OPERATION, MSG_OPERATION);
        }
        let (src, dest) = match self.sticky_pregates(window, held_scopes) {
            Ok(found) => found,
            Err(rejected) => return rejected,
        };
        self.run_sticky_toggle_float(command_seq, window, &src, &dest, held_scopes)
    }

    /// Composed sticky clear-and-tile on the current workspace. Classification
    /// convergence cannot tile a window whose facts still prove a float
    /// origin (transient and friends keep classifying float after sticky
    /// clears), so this runs the established explicit `ToggleFloat` event
    /// on a clone instead of inventing a new tile path: same capacity
    /// policy, same refusal vocabulary. A genuine no-space re-float refuses
    /// with no false tile save. The tile lands at the current-workspace
    /// destination on the owning output, never in place at the source; the
    /// source scope still sweeps for survivor reflow and its minimized slot
    /// is forgotten on a cross-workspace move. A floating destination
    /// cannot host a tile: the clear lands floated there with its base tile
    /// intent saved and no session forced. Adopting the clone commits
    /// provenance, membership, and the staged save together.
    #[allow(clippy::too_many_arguments)]
    fn run_sticky_toggle_float(
        &mut self,
        command_seq: u64,
        window: &WindowId,
        src: &DomainKey,
        dest: &DomainKey,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        let mut staged_world = self.world.clone();
        let mut staged = WorldTransaction::new_with_diagnostics(
            self.connection,
            self.prev_reply_transfers,
            &mut staged_world,
            reborrow_sink(&mut self.diagnostics),
        );
        let dest_floating = staged.world.floating_scopes.contains(dest);
        staged.world.intent.restored_sticky.remove(window);
        // Explicit `ToggleFloat` keeps tile authority over any rule
        // (S3 D3): the live rule-only origin ends here, never clears
        // the slot for rule re-evaluation.
        staged.world.intent.live_rule_only_sticky.remove(window);
        staged.world.intent.pending_intent.remove(window);
        staged.world.intent.intent_conflicts.remove(window);
        staged.world.intent.intent_sticky_blocks.remove(window);
        staged.world.intent.sticky_visible_rev.remove(window);
        // The clear intends a tile: a floating destination lands floated
        // for workspace reasons only, with no explicit-float mark, so a
        // later retiling restores the saved tile base.
        staged.world.intent.restored_floats.remove(window);
        if staged.intent_ledger_used() > crate::world_report::MAX_INTENT_RECORDS {
            return refused(KIND_OPERATION, MSG_OPERATION);
        }
        let save = IntentData::new(Some(false), None);
        if staged.world.intent.intent_desired.contains_key(window)
            || staged.world.intent.intent_desired.len() < crate::world_report::MAX_INTENT_DESIRED
        {
            staged.upsert_retained_intent_desire(window, Some(save));
        } else {
            return refused(KIND_OPERATION, MSG_OPERATION);
        }
        let rect = staged
            .world
            .staged
            .facts
            .get(window)
            .and_then(|fact| fact.rect);
        match staged.world.workspace.members.get_mut(window) {
            Some(state) => {
                state.home = dest.clone();
                state.floating = dest_floating;
                state.minimized = false;
                state.geometry = rect;
            }
            None => {
                staged.world.workspace.members.insert(
                    window.clone(),
                    MemberState {
                        home: dest.clone(),
                        floating: dest_floating,
                        minimized: false,
                        geometry: rect,
                    },
                );
            }
        }
        staged.restage_classification_for_unfloat(Some(window));
        staged.build_staged_domains();
        if staged.staged_homing(window).as_ref() != Some(dest) {
            return refused(KIND_OPERATION, MSG_OPERATION);
        }
        if dest_floating {
            let mut held = held_scopes.clone();
            let mut affected = vec![src.clone()];
            if dest != src {
                affected.push(dest.clone());
            }
            let domains = staged.world.staged.domains.clone();
            for key in &affected {
                if staged.world.floating_scopes.contains(key) {
                    continue;
                }
                let Some(domain) = domains.iter().find(|domain| domain.key == *key) else {
                    return refused(KIND_OPERATION, MSG_OPERATION);
                };
                staged.sweep_domain(domain, &mut held);
            }
            if affected.iter().any(|key| held.contains(key)) {
                return refused(KIND_OPERATION, MSG_OPERATION);
            }
            if dest != src && !staged.world.floating_scopes.contains(src) {
                staged.world.layout.forget_minimized_slot(src, window);
            }
            staged.world.command_result = Some(CommandResult::Float {
                window: window.clone(),
                rect: None,
                no_space: false,
            });
            // Workspace-driven float landing carries no explicit-float
            // mark: spend any outstanding sticky-on placement token so a
            // later retiling restores the saved tile base.
            staged
                .world
                .settlement
                .retained_floats
                .retain(|held| held.window != *window);
            staged.note_command(command_seq);
            *self.world = staged_world;
            return CommandApplied::NoEffect;
        }
        // The explicit unfloat binds observed flags to the retained
        // exception (both floating), while convergence tiles a carrier
        // that already reads tiled: pick the established path the
        // restaged carrier supports. A transient-style origin still
        // classifies float after the clear, so it rides the explicit
        // event; an ordinary carrier converges through the sweep.
        let floated_carrier = staged
            .world
            .staged
            .domains
            .iter()
            .find(|domain| domain.key == *dest)
            .map(|domain| {
                domain
                    .windows
                    .iter()
                    .any(|entry| entry.window == *window && entry.floating)
            })
            .unwrap_or(false);
        if !floated_carrier {
            // Ordinary carrier: converge the current-workspace re-tile
            // through sweeps over both affected scopes.
            let domains = staged.world.staged.domains.clone();
            let mut affected = vec![src.clone()];
            if dest != src {
                affected.push(dest.clone());
            }
            let mut held = held_scopes.clone();
            for key in &affected {
                if staged.world.floating_scopes.contains(key) {
                    continue;
                }
                let Some(domain) = domains.iter().find(|domain| domain.key == *key) else {
                    return refused(KIND_OPERATION, MSG_OPERATION);
                };
                staged.sweep_domain(domain, &mut held);
            }
            if affected.iter().any(|key| held.contains(key)) {
                return refused(KIND_OPERATION, MSG_OPERATION);
            }
            if dest != src && !staged.world.floating_scopes.contains(src) {
                staged.world.layout.forget_minimized_slot(src, window);
            }
            let tiled = staged.world.layout.is_tiled_window(dest, window);
            if !tiled {
                return refused(KIND_OPERATION, MSG_OPERATION);
            }
            staged.world.layout.commit_fixed_tile_override(window);
            staged.world.command_result = Some(CommandResult::Float {
                window: window.clone(),
                rect: None,
                no_space: false,
            });
            // The direct clear bypasses `finish_operation_event`, so spend
            // any outstanding sticky-on placement token here.
            staged
                .world
                .settlement
                .retained_floats
                .retain(|held| held.window != *window);
            staged.reset_frame_burst(window);
            staged.note_command(command_seq);
            *self.world = staged_world;
            return CommandApplied::NoEffect;
        }
        let domain_report = match staged
            .world
            .staged
            .domains
            .iter()
            .find(|domain| domain.readable && domain.key == *dest)
        {
            Some(found) => found.clone(),
            None => return refused(KIND_OPERATION, MSG_OPERATION),
        };
        if held_scopes.contains(dest) {
            return refused(KIND_OPERATION, MSG_OPERATION);
        }
        // Sweep the tiled source for survivor reflow before the explicit
        // tile lands at the destination; a held source refuses atomically.
        if dest != src && !staged.world.floating_scopes.contains(src) {
            let domains = staged.world.staged.domains.clone();
            if let Some(source_domain) = domains.iter().find(|domain| domain.key == *src) {
                let mut held = held_scopes.clone();
                staged.sweep_domain(source_domain, &mut held);
                if held.contains(src) || held.contains(dest) {
                    return refused(KIND_OPERATION, MSG_OPERATION);
                }
            }
        }
        let staged_output = OutputDomain {
            id: dest.output.clone(),
            workspace: dest.workspace.clone(),
            bounds: domain_report.bounds,
            gap: domain_report.gap,
            adjacent: BTreeMap::new(),
        };
        let Some(inset) =
            crate::world_engine::inset_world_domain(&staged_output, domain_report.outer_gap)
        else {
            return refused(KIND_SCOPE_HELD, MSG_SCOPE_HELD);
        };
        let applied =
            staged.run_sticky_unfloat_typed(command_seq, dest, &domain_report, &inset, window);
        match (&applied, &staged.world.command_result) {
            (
                CommandApplied::NoEffect,
                Some(CommandResult::Float {
                    rect: None,
                    no_space: false,
                    ..
                }),
            ) => {
                staged.world.layout.commit_fixed_tile_override(window);
                if dest != src && !staged.world.floating_scopes.contains(src) {
                    staged.world.layout.forget_minimized_slot(src, window);
                }
                *self.world = staged_world;
                CommandApplied::NoEffect
            }
            (CommandApplied::Rejected { .. }, _) => applied,
            _ => refused(KIND_OPERATION, MSG_OPERATION),
        }
    }

    /// Shared composed transition. Same-state consumes without staging a
    /// save. Anything else runs on a clone and adopts only after restage,
    /// affected sweeps, and convergence checks all succeed; dropping the
    /// clone on refusal leaks no mutation.
    #[allow(clippy::too_many_arguments)]
    fn run_sticky_transition(
        &mut self,
        command_seq: u64,
        window: &WindowId,
        src: &DomainKey,
        dest: &DomainKey,
        desired: bool,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> CommandApplied {
        if self.sticky_current(window) == Some(desired) {
            self.note_command(command_seq);
            return CommandApplied::NoEffect;
        }
        // Off needs the exact prior; on records whether the source was
        // already floated (tiled prior `false`, any float prior `true`).
        let off_prior = if desired {
            None
        } else {
            match self.sticky_prior_for_off(window) {
                Some(prior) => Some(prior),
                None => return refused(KIND_OPERATION, MSG_OPERATION),
            }
        };
        let was_float = self.world.is_exception_window_any(window);
        // Live rule-only origins (S3 D3), judged on the pre-transition
        // classification: sticky-on captures whether the rule alone
        // floated the window (`app_rule_float` is set only where the
        // rule changed an otherwise tiled outcome); sticky-off reads
        // the marker that capture (or the adopted-native latch) left.
        // Same-state returns above never recapture, so reauthorize
        // preserves the marker. Imported sticky carries no marker.
        let rule_only_on = desired && self.derived_for(window).app_rule_float;
        let rule_only_off = !desired && self.world.intent.live_rule_only_sticky.contains(window);
        let mut staged_world = self.world.clone();
        let mut staged = WorldTransaction::new_with_diagnostics(
            self.connection,
            self.prev_reply_transfers,
            &mut staged_world,
            reborrow_sink(&mut self.diagnostics),
        );
        // A sticky clear spends any outstanding sticky-on placement
        // token up front: the sweep below must stage exactly as if no
        // token existed (a kept float holds its frame under ordinary
        // rules; a tile lands with no frame write). Withdrawing late
        // would leave the token visible to classification and to the
        // unfloat fallback's early return.
        if !desired {
            staged
                .world
                .settlement
                .retained_floats
                .retain(|held| held.window != *window);
        }
        // Tiled-origin sticky-on takes intentional-float placement (user
        // 2026-11-10): durable retained geometry else the centered 60%
        // work-area fallback, matching the ordinary float toggle.
        // Float-origin preserves the observed frame.
        let tile_origin_on = desired && !was_float;
        let float_placement: Option<Rect> = if tile_origin_on {
            if let Some(retained) = staged.world.layout.retained_float_geometry(dest, window) {
                Some(retained)
            } else {
                staged
                    .world
                    .staged
                    .domains
                    .iter()
                    .find(|domain| domain.key == *dest)
                    .and_then(|report| {
                        let staged_output = OutputDomain {
                            id: dest.output.clone(),
                            workspace: dest.workspace.clone(),
                            bounds: report.bounds,
                            gap: report.gap,
                            adjacent: BTreeMap::new(),
                        };
                        crate::world_engine::inset_world_domain(&staged_output, report.outer_gap)
                    })
                    .map(|inset| centered_float_rect(inset.bounds))
            }
        } else {
            None
        };
        // A floating destination cannot host a tile: an off-to-tile
        // intent lands floated there with its base tile intent saved, and
        // no session is forced until a retiling. Every other path lands
        // exactly as desired.
        let dest_floating = staged.world.floating_scopes.contains(dest);
        // Rule-only off lands wherever the current rules put the window
        // (recomputed from the restaged classification below), never
        // where the saved prior points; a floating destination still
        // cannot host a tile.
        let mut landing_float = if rule_only_off {
            dest_floating
        } else {
            desired || off_prior == Some(true) || (off_prior.is_some() && dest_floating)
        };
        let save: Option<IntentData> = if desired {
            staged
                .world
                .intent
                .restored_sticky
                .insert(window.clone(), was_float);
            if rule_only_on {
                staged
                    .world
                    .intent
                    .live_rule_only_sticky
                    .insert(window.clone());
            } else {
                staged.world.intent.live_rule_only_sticky.remove(window);
            }
            staged.world.intent.pending_intent.remove(window);
            staged.world.intent.intent_conflicts.remove(window);
            staged.world.intent.intent_sticky_blocks.remove(window);
            staged.world.intent.restored_floats.remove(window);
            staged
                .world
                .intent
                .sticky_visible_rev
                .insert(window.clone(), staged.world.state_revision + 1);
            // Rule-only sticky-on saves the existing float prior
            // (`stickyPrior:true`): the v1 record shape is unchanged.
            Some(IntentData::new(Some(true), Some(was_float)))
        } else if rule_only_off {
            off_prior.expect("off always resolves a prior");
            staged.world.intent.restored_sticky.remove(window);
            staged.world.intent.live_rule_only_sticky.remove(window);
            staged.world.intent.pending_intent.remove(window);
            staged.world.intent.intent_conflicts.remove(window);
            staged.world.intent.intent_sticky_blocks.remove(window);
            staged.world.intent.sticky_visible_rev.remove(window);
            // No manual float/tile provenance: the cleared slot lets
            // current rules (and later rule changes) classify freely.
            staged.world.intent.restored_floats.remove(window);
            None
        } else {
            let prior = off_prior.expect("off always resolves a prior");
            staged.world.intent.restored_sticky.remove(window);
            staged.world.intent.live_rule_only_sticky.remove(window);
            staged.world.intent.pending_intent.remove(window);
            staged.world.intent.intent_conflicts.remove(window);
            staged.world.intent.intent_sticky_blocks.remove(window);
            staged.world.intent.sticky_visible_rev.remove(window);
            // Genuine float intent keeps explicit provenance; a
            // workspace-forced float over a tile base carries no
            // explicit-float mark, so a later retiling restores the
            // saved tile instead of pinning the float.
            if prior {
                staged.world.intent.restored_floats.insert(window.clone());
            } else {
                staged.world.intent.restored_floats.remove(window);
            }
            Some(IntentData::new(Some(prior), None))
        };
        if staged.intent_ledger_used() > crate::world_report::MAX_INTENT_RECORDS {
            return refused(KIND_OPERATION, MSG_OPERATION);
        }
        if staged.world.intent.intent_desired.contains_key(window)
            || staged.world.intent.intent_desired.len() < crate::world_report::MAX_INTENT_DESIRED
        {
            staged.upsert_retained_intent_desire(window, save);
        } else {
            return refused(KIND_OPERATION, MSG_OPERATION);
        }
        let rect = staged
            .world
            .staged
            .facts
            .get(window)
            .and_then(|fact| fact.rect);
        // A tiled-origin sticky-on carries the intentional-float placement
        // as its member geometry (falling back to the observed frame only
        // when no placement resolved); every other path keeps the frame.
        let geometry = if tile_origin_on {
            float_placement.or(rect)
        } else {
            rect
        };
        match staged.world.workspace.members.get_mut(window) {
            Some(state) => {
                state.home = dest.clone();
                state.floating = landing_float;
                state.minimized = false;
                state.geometry = geometry;
            }
            None => {
                staged.world.workspace.members.insert(
                    window.clone(),
                    MemberState {
                        home: dest.clone(),
                        floating: landing_float,
                        minimized: false,
                        geometry,
                    },
                );
            }
        }
        staged.restage_classification();
        staged.build_staged_domains();
        // Exact single homing: the window must stage at the destination,
        // never under two homings in one sweep.
        if staged.staged_homing(window).as_ref() != Some(dest) {
            return refused(KIND_OPERATION, MSG_OPERATION);
        }
        if rule_only_off {
            // Re-evaluate current rules on the restaged classification:
            // a still-matching `Float` rule keeps the window floated
            // (no restored-float mark was saved), a removed rule lets
            // it tile. Align membership with that landing before the
            // sweep converges it.
            landing_float = dest_floating || staged.derived_for(window).floating;
            if let Some(state) = staged.world.workspace.members.get_mut(window) {
                state.floating = landing_float;
            }
        }
        let mut held = held_scopes.clone();
        let mut affected = vec![src.clone()];
        if dest != src {
            affected.push(dest.clone());
        }
        let domains = staged.world.staged.domains.clone();
        for key in &affected {
            if staged.world.floating_scopes.contains(key) {
                continue;
            }
            let Some(domain) = domains.iter().find(|domain| domain.key == *key) else {
                return refused(KIND_OPERATION, MSG_OPERATION);
            };
            staged.sweep_domain(domain, &mut held);
        }
        if affected.iter().any(|key| held.contains(key)) {
            return refused(KIND_OPERATION, MSG_OPERATION);
        }
        if dest != src && !staged.world.floating_scopes.contains(src) {
            // A moved tiled leaf minimizes at the source; forget the slot
            // so no stale minimized lifetime survives the move. A moved
            // exception drops cleanly and the forget is a no-op.
            staged.world.layout.forget_minimized_slot(src, window);
        }
        // Genuine capacity fallback never commits a false tile save: a
        // tile outcome that did not land tiled refuses with no mutation
        // instead of recording tile intent over a still-float window. A
        // surviving float-classifying raw origin (transient and friends)
        // still reads floated after the clear, so it rides the established
        // explicit `ToggleFloat` event at the destination where an
        // ordinary carrier converges through the sweep above.
        let converged = if landing_float {
            staged.world.floating_scopes.contains(dest)
                || staged.world.layout.is_exception(dest, window)
        } else {
            staged.world.layout.is_tiled_window(dest, window)
        };
        if !converged {
            if landing_float || rule_only_off {
                // Rule-only off never rides the explicit-unfloat
                // fallback: forcing a tile there would mint the manual
                // tile provenance this lane exists to avoid. Refuse
                // atomically (the clone drops) for a later retry.
                return refused(KIND_OPERATION, MSG_OPERATION);
            }
            let floated_carrier = staged
                .world
                .staged
                .domains
                .iter()
                .find(|domain| domain.key == *dest)
                .map(|domain| {
                    domain
                        .windows
                        .iter()
                        .any(|entry| entry.window == *window && entry.floating)
                })
                .unwrap_or(false);
            if !floated_carrier {
                return refused(KIND_OPERATION, MSG_OPERATION);
            }
            let domain_report = match staged
                .world
                .staged
                .domains
                .iter()
                .find(|domain| domain.readable && domain.key == *dest)
            {
                Some(found) => found.clone(),
                None => return refused(KIND_OPERATION, MSG_OPERATION),
            };
            if held_scopes.contains(dest) {
                return refused(KIND_OPERATION, MSG_OPERATION);
            }
            let staged_output = OutputDomain {
                id: dest.output.clone(),
                workspace: dest.workspace.clone(),
                bounds: domain_report.bounds,
                gap: domain_report.gap,
                adjacent: BTreeMap::new(),
            };
            let Some(inset) =
                crate::world_engine::inset_world_domain(&staged_output, domain_report.outer_gap)
            else {
                return refused(KIND_SCOPE_HELD, MSG_SCOPE_HELD);
            };
            let applied =
                staged.run_sticky_unfloat_typed(command_seq, dest, &domain_report, &inset, window);
            match (&applied, &staged.world.command_result) {
                (
                    CommandApplied::NoEffect,
                    Some(CommandResult::Float {
                        rect: None,
                        no_space: false,
                        ..
                    }),
                ) => {
                    staged.world.layout.commit_fixed_tile_override(window);
                    staged.world.command_result = None;
                    staged.note_command(command_seq);
                    *self.world = staged_world;
                    return CommandApplied::NoEffect;
                }
                (CommandApplied::Rejected { .. }, _) => return applied,
                _ => return refused(KIND_OPERATION, MSG_OPERATION),
            }
        }
        if !landing_float && !rule_only_off {
            staged.world.layout.commit_fixed_tile_override(window);
        }
        if tile_origin_on && let Some(target) = float_placement {
            // Seed the layout exception plus durable retained placement,
            // then retain the one-shot frame token so the row carries the
            // placement exactly once (mirrors the ordinary ToggleFloat
            // commit). A floating-scope landing has no layout exception,
            // so a failed adopt keeps the membership-only outcome with no
            // token.
            if staged
                .world
                .layout
                .adopt_float_placement(dest, window, target)
            {
                staged
                    .world
                    .settlement
                    .retained_floats
                    .retain(|held| held.window != *window);
                staged.reset_frame_burst(window);
                staged
                    .world
                    .settlement
                    .retained_floats
                    .push(crate::world_engine::RetainedFloat {
                        operation_id: format!("op-{command_seq}"),
                        command_seq,
                        window: window.clone(),
                        target,
                        source: rect,
                        output: dest.output.clone(),
                        workspace: dest.workspace.0.clone(),
                        pending: None,
                    });
            }
        }
        staged.reset_frame_burst(window);
        staged.note_command(command_seq);
        *self.world = staged_world;
        CommandApplied::NoEffect
    }

    /// Proven-refusal rollback for one exact-tuple `RefusedProven` native
    /// sticky binding. Restores the exact pre-command runtime from the
    /// minted metadata on a clone: sticky provenance, restored-float
    /// membership, home, and the prior float base (ON refusal returns the
    /// original tile/float, OFF/`ToggleFloat` refusal keeps prior sticky),
    /// then converges through fresh restage plus source/dest sweep, never
    /// a snapshot tree or raw-fact rewrite. Restores the exact prior saved
    /// record (cap-safe: update in place, insert with room, else latch
    /// incomplete instead of a silent drop) and queues exactly one
    /// latest-wins rollback write (prior canonical bytes, or null-clear
    /// when there was none). Knowledge changes only on commit: any
    /// unhealthy gate (unreadable home/dest, held scopes, minimized,
    /// excluded, in-flight, overlay, unknown window, restage mismatch,
    /// held sweep, missing owner/correlation) retains proof untouched for
    /// a healthy record-free retry. Never stages a command save and never
    /// touches the current command result or focus.
    fn run_native_sticky_rollback_for(
        &mut self,
        key: &(WindowId, crate::world_report::StateProperty),
        meta: &NativeStickyMeta,
        held_scopes: &BTreeSet<DomainKey>,
    ) {
        if !self.world.staged.observation.inventory_complete || self.world.staged.gesture_barrier {
            return;
        }
        let window = key.0.clone();
        let Some(fact) = self.world.staged.facts.get(&window) else {
            return;
        };
        if fact.minimized == Some(true) {
            return;
        }
        if self.is_held_window(&window) || self.is_excluded_window(&window) {
            return;
        }
        if self.world.settlement.retained.iter().any(
            |transfer| matches!(&transfer.target.kind, TransferKind::Window(w) if *w == window),
        ) {
            return;
        }
        let derived = self.derived_for(&window);
        if derived.own_excluded
            || derived.excluded
            || derived.hidden
            || derived.overlay_fullscreen
            || derived.overlay_maximized
        {
            return;
        }
        let home_readable = self
            .world
            .staged
            .domains
            .iter()
            .any(|domain| domain.key == meta.home && domain.readable);
        let dest_readable = self
            .world
            .staged
            .domains
            .iter()
            .any(|domain| domain.key == meta.dest && domain.readable);
        if !home_readable || !dest_readable {
            return;
        }
        if held_scopes.contains(&meta.home) || held_scopes.contains(&meta.dest) {
            return;
        }
        if !(self.world.engine_knows_window_any(&window)
            || self.world.workspace.members.contains_key(&window))
        {
            return;
        }
        let mut staged_world = self.world.clone();
        let mut staged = WorldTransaction::new_with_diagnostics(
            self.connection,
            self.prev_reply_transfers,
            &mut staged_world,
            reborrow_sink(&mut self.diagnostics),
        );
        match meta.prior_restored_sticky {
            Some(prior) => {
                staged
                    .world
                    .intent
                    .restored_sticky
                    .insert(window.clone(), prior);
            }
            None => {
                staged.world.intent.restored_sticky.remove(&window);
            }
        }
        if meta.prior_restored_floats {
            staged.world.intent.restored_floats.insert(window.clone());
        } else {
            staged.world.intent.restored_floats.remove(&window);
        }
        // Exact prior live rule-only origin (S3 D3): an ON refusal drops
        // the marker its transition inserted, an OFF/`ToggleFloat`
        // refusal keeps it, and an adopted provisional insert (prior
        // marker absent) is undone with the provisional provenance.
        if meta.prior_live_rule_only_sticky {
            staged
                .world
                .intent
                .live_rule_only_sticky
                .insert(window.clone());
        } else {
            staged.world.intent.live_rule_only_sticky.remove(&window);
        }
        // A fresh ON inserted the stable visibility revision; a reauth ON
        // (already sticky) and every OFF/clear never touched it.
        if meta.requested && meta.prior_restored_sticky.is_none() {
            staged.world.intent.sticky_visible_rev.remove(&window);
        }
        // A refused ON spends the placement token its transition retained;
        // OFF/clear rollbacks never minted one.
        if meta.requested {
            staged
                .world
                .settlement
                .retained_floats
                .retain(|held| held.window != window);
        }
        let home = meta.home.clone();
        let floating = if meta.requested {
            meta.prior_float
        } else {
            true
        };
        let rect = staged
            .world
            .staged
            .facts
            .get(&window)
            .and_then(|fact| fact.rect);
        match staged.world.workspace.members.get_mut(&window) {
            Some(state) => {
                state.home = home.clone();
                state.floating = floating;
                state.minimized = false;
                state.geometry = rect;
            }
            None => {
                staged.world.workspace.members.insert(
                    window.clone(),
                    MemberState {
                        home: home.clone(),
                        floating,
                        minimized: false,
                        geometry: rect,
                    },
                );
            }
        }
        // Retained rollback: restore the exact prior target (or an explicit
        // null clear when there was none) in the single retained owner.
        // Cap-safe: a full map holds proof for retry (same-key replacement
        // stays allowed) instead of silently dropping the desire.
        if !staged.world.intent.intent_desired.contains_key(&window)
            && staged.world.intent.intent_desired.len() >= crate::world_report::MAX_INTENT_DESIRED
        {
            staged.world.intent.sticky_saved_incomplete = true;
            return;
        }
        staged.upsert_retained_intent_desire(&window, meta.prior_saved);
        staged.restage_classification();
        staged.build_staged_domains();
        if staged.staged_homing(&window).as_ref() != Some(&home) {
            return;
        }
        let mut held = held_scopes.clone();
        let mut affected = vec![home.clone()];
        if meta.dest != home {
            affected.push(meta.dest.clone());
        }
        let domains = staged.world.staged.domains.clone();
        for key in &affected {
            if staged.world.floating_scopes.contains(key) {
                continue;
            }
            let Some(domain) = domains.iter().find(|domain| domain.key == *key) else {
                return;
            };
            staged.sweep_domain(domain, &mut held);
        }
        if affected.iter().any(|key| held.contains(key)) {
            return;
        }
        // An ON moved home-to-dest; the rollback moves back, so the stale
        // minimized slot at the dest is forgotten exactly like the
        // producer forgot the source slot on the way out.
        if meta.requested && meta.dest != home {
            staged
                .world
                .layout
                .forget_minimized_slot(&meta.dest, &window);
        }
        // Joint-ledger cap after restoring the exact prior runtime: the
        // restored sticky provenance shares the single MAX_INTENT_RECORDS
        // bound, so an over-cap restore holds proof for a healthy retry
        // instead of adopting a ledger breach or silently dropping it.
        if staged.intent_ledger_used() > crate::world_report::MAX_INTENT_RECORDS {
            return;
        }
        if let Some(binding) = staged.world.settlement.retained_states.get_mut(key)
            && let Some(meta_mut) = binding.sticky_meta_mut()
        {
            meta_mut.followup_done = true;
        }
        *self.world = staged_world;
    }

    /// One-time native dependent followup after generic `settle_property_attempts`.
    /// Runs before the ordinary sweep with fresh `floating_scopes` and the
    /// staged held scopes. Only exact-tuple `Applied`/`RefusedProven`
    /// bindings with retained proof run; ambiguous
    /// `PossiblyExecuted`/`Unattempted` never unlock dependent membership,
    /// keep the requested record, and never retry: later native
    /// observation reconciles per existing fact-authority rules.
    /// `Applied` ON marks done with no extra save and no new target,
    /// preserving prior. `Applied` OFF/`ToggleFloat` performs the safe
    /// readable clear on a clone via the composed helpers (OFF honors the
    /// requested prior float/tile, `ToggleFloat` always lands the tile
    /// base), then suppresses the helper's staged save/result so the
    /// producer's prewrite stays the single save. `RefusedProven` rolls
    /// back the exact pre-command runtime (sticky/restored-float/home and
    /// the prior float base) through fresh restage plus source/dest sweep
    /// convergence, never a snapshot tree or raw-fact rewrite, restores
    /// the exact prior saved record (or null-clears when there was none),
    /// and queues exactly one rollback write; native-ON refusal returns
    /// the original tile/float, native-OFF refusal keeps prior sticky.
    /// Unreadable home/dest, minimized, excluded, incomplete inventory, or
    /// gesture hold retains proof with no native write for a healthy
    /// record-free retry. Original typed `command_seq`/revision stay for
    /// the publisher; spent bindings never reauthorize as `Controlled`.
    /// Newer same-window replacements own the new intent; no global
    /// highwater gate blocks unrelated newer commands. Non-state ordinary
    /// same-window overrides supersede a pending rollback only where the
    /// fresh save actually wins at publisher merge.
    pub(crate) fn run_native_sticky_followups(&mut self, held_scopes: &BTreeSet<DomainKey>) {
        if self.sticky_route() != StickyRoute::Native {
            return;
        }
        let keys: Vec<(WindowId, crate::world_report::StateProperty)> = self
            .world
            .settlement
            .retained_states
            .keys()
            .filter(|(_, property)| *property == crate::world_report::StateProperty::Sticky)
            .cloned()
            .collect();
        for key in keys {
            let (meta, disposition, spent) = match self.world.settlement.retained_states.get(&key) {
                Some(binding) => match binding.sticky_meta() {
                    Some(meta) => (meta.clone(), binding.disposition, binding.spent),
                    None => continue,
                },
                None => continue,
            };
            if meta.followup_done {
                continue;
            }
            if !spent {
                continue;
            }
            if disposition == AttemptOutcome::RefusedProven {
                self.run_native_sticky_rollback_for(&key, &meta, held_scopes);
                continue;
            }
            if disposition != AttemptOutcome::Applied {
                // Ambiguous/unproven: keep the requested record and let
                // later native observation reconcile per existing
                // fact-authority rules; never retry here.
                continue;
            }
            if meta.requested {
                if let Some(binding) = self.world.settlement.retained_states.get_mut(&key)
                    && let Some(meta_mut) = binding.sticky_meta_mut()
                {
                    meta_mut.followup_done = true;
                }
                continue;
            }
            if !self.world.staged.observation.inventory_complete
                || self.world.staged.gesture_barrier
            {
                continue;
            }
            let window = key.0.clone();
            let Some(fact) = self.world.staged.facts.get(&window) else {
                continue;
            };
            if fact.minimized == Some(true) {
                continue;
            }
            if self.is_held_window(&window) || self.is_excluded_window(&window) {
                continue;
            }
            if self.world.settlement.retained.iter().any(
                |transfer| matches!(&transfer.target.kind, TransferKind::Window(w) if *w == window),
            ) {
                continue;
            }
            let derived = self.derived_for(&window);
            if derived.own_excluded
                || derived.excluded
                || derived.hidden
                || derived.overlay_fullscreen
                || derived.overlay_maximized
            {
                continue;
            }
            let home_readable = self
                .world
                .staged
                .domains
                .iter()
                .any(|domain| domain.key == meta.home && domain.readable);
            let dest_readable = self
                .world
                .staged
                .domains
                .iter()
                .any(|domain| domain.key == meta.dest && domain.readable);
            if !home_readable || !dest_readable {
                continue;
            }
            if held_scopes.contains(&meta.home) || held_scopes.contains(&meta.dest) {
                continue;
            }
            if !(self.world.engine_knows_window_any(&window)
                || self.world.workspace.members.contains_key(&window))
            {
                continue;
            }
            // Stale-proof guard: an Applied off/clear proof only unlocks
            // the dependent transition while the current raw fact still
            // reads non-sticky. The generic settlement ignores overlays
            // (readability only gates minimized/held/domain), so a proof
            // taken under a fullscreen/maximized overlay turns Applied
            // while this followup waits; a later external restick
            // (`Some(true)`) or unknown (`None`) raw must retain proof
            // with no landing, no save, and no completion. A later
            // record-free fresh `Some(false)` reuses the retained proof
            // and recovers. The original attempt stays spent with
            // no new target; only ON marks done without this recheck.
            if fact.sticky != Some(false) {
                continue;
            }
            // OFF followups replay the originating command: commandless
            // restore bindings (requested ON) never reach here, and a
            // missing sequence must never invent one.
            let Some(cmd_seq) = meta.command_seq else {
                continue;
            };
            let pre_desire = self.world.intent.intent_desired.get(&window).cloned();
            let pre_result = self.world.command_result.clone();
            let applied = if meta.is_toggle_float_clear {
                self.run_sticky_toggle_float(cmd_seq, &window, &meta.home, &meta.dest, held_scopes)
            } else {
                self.run_sticky_transition(
                    cmd_seq,
                    &window,
                    &meta.home,
                    &meta.dest,
                    false,
                    held_scopes,
                )
            };
            match applied {
                CommandApplied::NoEffect => {}
                CommandApplied::Rejected { .. } | CommandApplied::Effect(_) => continue,
            }
            match pre_desire {
                Some(desire) => {
                    self.world
                        .intent
                        .intent_desired
                        .insert(window.clone(), desire);
                }
                None => {
                    self.world.intent.intent_desired.remove(&window);
                }
            }
            self.world.command_result = pre_result;
            if let Some(binding) = self.world.settlement.retained_states.get_mut(&key)
                && let Some(meta_mut) = binding.sticky_meta_mut()
            {
                meta_mut.followup_done = true;
            }
        }
    }

    /// Central composed sticky visibility decoration over the assembled
    /// publish rows. Only composed semantic sticky (committed
    /// `restored_sticky` provenance with a retained `sticky_visible_rev`)
    /// is touched, with `VisibilityTarget { shown: true, revision:
    /// retained, fallback: false }`; every other row keeps its assembled
    /// visibility lane untouched. The decorated row is the owning-output
    /// row only, across any managed workspace on that output; window home
    /// never moves here. Visibility authority is independent of the
    /// frame/member lanes: `Controlled` only for a fresh known safe
    /// window, otherwise the stable target is retained with an existing
    /// `HoldReason` (or `Untouched` when excluded). No new holds, no
    /// frame writes, no state writes.
    pub(crate) fn decorate_sticky_visibility(
        &self,
        held_scopes: &BTreeSet<DomainKey>,
        windows: &mut [WindowDesire],
    ) {
        if self.sticky_route() != StickyRoute::Composed {
            return;
        }
        let caps_ok = self
            .connection
            .capabilities()
            .is_some_and(|caps| caps.window_suppression && !caps.native_sticky);
        for desire in windows.iter_mut() {
            let window = desire.lifetime.clone();
            if !self.world.intent.restored_sticky.contains_key(&window) {
                continue;
            }
            let Some(rev) = self.world.intent.sticky_visible_rev.get(&window).copied() else {
                continue;
            };
            // Native sticky facts never take a composed target: raw truth
            // stays authoritative and no composed desire is fabricated.
            if self
                .world
                .staged
                .facts
                .get(&window)
                .and_then(|fact| fact.sticky)
                == Some(true)
            {
                continue;
            }
            let Some(home) = self.staged_homing(&window) else {
                continue;
            };
            if desire.output != home.output {
                continue;
            }
            let target = VisibilityTarget {
                shown: true,
                revision: rev,
                fallback: false,
            };
            let derived = self.derived_for(&window);
            let excluded_lane =
                self.is_excluded_window(&window) || derived.excluded || derived.own_excluded;
            let domain_readable = self
                .world
                .staged
                .domains
                .iter()
                .any(|domain| domain.key == home && domain.readable);
            let mut controlled = caps_ok
                && self.world.staged.observation.inventory_complete
                && !self.world.staged.gesture_barrier
                && !held_scopes.contains(&home)
                && !self.is_held_window(&window)
                && !excluded_lane
                && domain_readable
                && (self.world.engine_knows_window_any(&window)
                    || self.world.workspace.members.contains_key(&window));
            match self.world.staged.facts.get(&window) {
                Some(fact) => {
                    if fact.suppression_available != Some(true) {
                        controlled = false;
                    }
                    if fact.visibility.visible.is_none()
                        || fact.visibility.suppression_owned.is_none()
                    {
                        controlled = false;
                    }
                    let owned_supported = self.connection.capabilities().is_none_or(|caps| {
                        !caps
                            .unavailable_facts
                            .contains(&crate::connection::FactName::Owned)
                    });
                    if owned_supported && fact.owned.is_none() {
                        controlled = false;
                    }
                    // Unknown never defaults false: each nullable safety
                    // input must read an explicit known-safe value.
                    // `host_hidden`/`minimized`/`fullscreen` carry no
                    // unavailable-fact name, so their gates stay
                    // unconditional. `maximized` is capability-gated:
                    // unsupported `null` is the contract-valid absent
                    // value and must not hold the composed show;
                    // `Some(true)` still holds via the overlay gate above.
                    if fact.minimized != Some(false)
                        || fact.host_hidden != Some(false)
                        || fact.fullscreen != Some(false)
                    {
                        controlled = false;
                    }
                    let maximize_supported = self
                        .connection
                        .capabilities()
                        .is_some_and(|caps| caps.maximize);
                    if maximize_supported && fact.maximized != Some(false) {
                        controlled = false;
                    }
                }
                None => controlled = false,
            }
            if derived.hold
                || derived.hidden
                || derived.overlay_fullscreen
                || derived.overlay_maximized
            {
                controlled = false;
            }
            if controlled {
                desire.visibility = Some(target);
                desire.visibility_authority = ScopeAuthority::Controlled;
                continue;
            }
            desire.visibility = Some(target);
            if excluded_lane {
                desire.visibility_authority = ScopeAuthority::Untouched;
            } else if self.world.staged.gesture_barrier {
                desire.visibility_authority = ScopeAuthority::Hold(HoldReason::GestureBarrier);
            } else if !self.world.staged.observation.inventory_complete {
                desire.visibility_authority = ScopeAuthority::Hold(HoldReason::IncompleteInventory);
            } else if self
                .world
                .staged
                .facts
                .get(&window)
                .is_some_and(|fact| fact.minimized == Some(true))
            {
                desire.visibility_authority = ScopeAuthority::Hold(HoldReason::Minimized);
            } else if let Some(reason) = self.world.hold_reasons.get(&home).copied() {
                desire.visibility_authority = ScopeAuthority::Hold(reason);
            } else {
                desire.visibility_authority = ScopeAuthority::Hold(HoldReason::Unreadable);
            }
        }
    }

    /// Central native sticky state publication over the assembled rows.
    /// Only native-capable sticky bindings with exact metadata publish a
    /// `StateTarget { property: Sticky, value, authority, command_seq }`.
    /// The command sequence is the original typed command, or `None` for
    /// a commandless restart reacquirement; the retained
    /// authorizing revision (`target.revision`, `state_revision + 1` at
    /// issue) stays internal and never mints from raw facts or revision
    /// changes. Targets retain across observations; observation-only
    /// replies never renew. `Controlled` only for unspent readable
    /// no-held/no-excluded/no-min/no-overlay/no-safety-barrier complete
    /// windows with no pending same-window transfer; spent bindings never
    /// reauthorize automatically and stay `Untouched`/`Hold`. Property
    /// authority is independent of the row frame; the row `command_seq`
    /// lane is untouched.
    pub(crate) fn decorate_native_sticky_state(
        &self,
        held_scopes: &BTreeSet<DomainKey>,
        windows: &mut [WindowDesire],
    ) {
        if self.sticky_route() != StickyRoute::Native {
            return;
        }
        if !self
            .connection
            .capabilities()
            .is_some_and(|caps| caps.native_sticky)
        {
            return;
        }
        for desire in windows.iter_mut() {
            let window = desire.lifetime.clone();
            let Some(binding) = self
                .world
                .settlement
                .retained_states
                .get(&(window.clone(), StateProperty::Sticky))
            else {
                continue;
            };
            let Some(meta) = binding.sticky_meta() else {
                continue;
            };
            if desire
                .state
                .iter()
                .any(|row| row.property == StateProperty::Sticky)
            {
                continue;
            }
            let home = self.staged_homing(&window).unwrap_or(meta.home.clone());
            let derived = self.derived_for(&window);
            let excluded_lane =
                self.is_excluded_window(&window) || derived.excluded || derived.own_excluded;
            let domain_readable = self
                .world
                .staged
                .domains
                .iter()
                .any(|domain| domain.key == home && domain.readable);
            let mut controlled = !binding.spent
                && self.world.staged.observation.inventory_complete
                && !self.world.staged.gesture_barrier
                && !held_scopes.contains(&home)
                && !self.is_held_window(&window)
                && !excluded_lane
                && domain_readable
                && !self.world.settlement.retained.iter().any(
                    |transfer| matches!(&transfer.target.kind, TransferKind::Window(w) if *w == window),
                )
                && (self.world.engine_knows_window_any(&window) || self.world.workspace.members.contains_key(&window));
            match self.world.staged.facts.get(&window) {
                Some(fact) => {
                    if fact.minimized == Some(true)
                        || fact.host_hidden != Some(false)
                        || fact.fullscreen == Some(true)
                    {
                        controlled = false;
                    }
                    if fact.maximized == Some(true) {
                        controlled = false;
                    }
                }
                None => controlled = false,
            }
            if derived.hold
                || derived.hidden
                || derived.overlay_fullscreen
                || derived.overlay_maximized
            {
                controlled = false;
            }
            if binding.spent {
                controlled = false;
            }
            let authority = if controlled {
                ScopeAuthority::Controlled
            } else if excluded_lane {
                ScopeAuthority::Untouched
            } else if self.world.staged.gesture_barrier {
                ScopeAuthority::Hold(HoldReason::GestureBarrier)
            } else if !self.world.staged.observation.inventory_complete {
                ScopeAuthority::Hold(HoldReason::IncompleteInventory)
            } else if self
                .world
                .staged
                .facts
                .get(&window)
                .is_some_and(|fact| fact.minimized == Some(true))
            {
                ScopeAuthority::Hold(HoldReason::Minimized)
            } else if let Some(reason) = self.world.hold_reasons.get(&home).copied() {
                ScopeAuthority::Hold(reason)
            } else {
                ScopeAuthority::Hold(HoldReason::Unreadable)
            };
            desire.state.push(StateTarget {
                property: StateProperty::Sticky,
                value: binding.target.value,
                authority,
                command_seq: meta.command_seq,
                automatic_clear: false,
            });
        }
    }
}
