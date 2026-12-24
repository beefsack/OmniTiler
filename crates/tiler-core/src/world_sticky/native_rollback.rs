//! Native sticky dependent followups: proven-refusal rollback restoring the
//! exact pre-command runtime, and the one-time `Applied` clear landing.
//! Same inherent `impl` ownership as the parent module; method paths unchanged.

use std::collections::BTreeSet;

use super::StickyRoute;
use crate::directional::WindowId;
use crate::session::DomainKey;
use crate::world_commands::CommandApplied;
use crate::world_diagnostics::reborrow_sink;
use crate::world_members::MemberState;
use crate::world_report::{AttemptOutcome, TransferKind};
use crate::world_state::NativeStickyMeta;
use crate::world_transaction::WorldTransaction;

impl WorldTransaction<'_> {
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
        staged.upsert_retained_intent_desire(&window, meta.prior_saved.clone());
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
                CommandApplied::NoEffect | CommandApplied::RedundantDetached(_) => {}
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
}
