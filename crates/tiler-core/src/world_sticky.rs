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
//! `decorate_native_sticky_state` in the `decoration` submodule.

mod composed;
mod decoration;
mod native;
mod native_rollback;

use crate::world_transaction::WorldTransaction;
use std::collections::BTreeSet;

use crate::directional::{WindowId, WorkspaceId};
use crate::intent_data::IntentData;
use crate::session::DomainKey;
use crate::world_commands::CommandApplied;
use crate::world_engine::{
    KIND_IN_FLIGHT, KIND_OPERATION, KIND_SCOPE_HELD, MSG_IN_FLIGHT, MSG_OPERATION, MSG_SCOPE_HELD,
};
use crate::world_report::{CommandRejectKind, CommandResult, TransferKind};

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
}
