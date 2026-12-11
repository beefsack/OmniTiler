//! Composed sticky transitions: clear-and-tile on `ToggleFloat` and the
//! shared clone-and-restage transition behind composed `SetSticky`/`ToggleSticky`.
//! Same inherent `impl` ownership as the parent module; method paths unchanged.

use std::collections::{BTreeMap, BTreeSet};

use super::refused;
use crate::directional::WindowId;
use crate::geometry::Rect;
use crate::intent_data::IntentData;
use crate::session::{DomainKey, OutputDomain};
use crate::world_commands::CommandApplied;
use crate::world_diagnostics::reborrow_sink;
use crate::world_engine::{KIND_OPERATION, KIND_SCOPE_HELD, MSG_OPERATION, MSG_SCOPE_HELD};
use crate::world_layout::centered_float_rect;
use crate::world_members::MemberState;
use crate::world_report::CommandResult;
use crate::world_transaction::WorldTransaction;

impl WorldTransaction<'_> {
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
    pub(super) fn run_sticky_toggle_float(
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
    pub(super) fn run_sticky_transition(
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
}
