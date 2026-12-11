//! Sticky publication decoration: composed visibility targets and native
//! sticky state targets projected onto the assembled publish rows.
//! Same inherent `impl` ownership as the parent module; method paths unchanged.

use std::collections::BTreeSet;

use super::StickyRoute;
use crate::session::DomainKey;
use crate::world_report::{
    HoldReason, ScopeAuthority, StateProperty, StateTarget, TransferKind, VisibilityTarget,
    WindowDesire,
};
use crate::world_transaction::WorldTransaction;

impl WorldTransaction<'_> {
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
