//! GN4 dynamic-roster transfer retirement: a retained flight whose
//! *target* pair the dynamic-roster prune actually removed on
//! complete non-empty evidence retires without settlement proof,
//! together with its dependent retained selection/focus bindings.
//! Runs before view settlement so a retired flight never
//! republishes; incomplete evidence and prune-fenced pairs never
//! retire anything (fail closed). Migration flights retire only on
//! a vanished target; a vanished migration source never retires
//! the flight.

use crate::world_transaction::WorldTransaction;
use std::collections::BTreeSet;

use crate::directional::OutputId;

impl WorldTransaction<'_> {
    /// Retire retained flights whose target `(output, logical)` was
    /// actually pruned this report, plus dependent retained
    /// selections, scopes, targets, and view predecessors naming a
    /// retired pair. Pairs kept by the prune fences (still bound
    /// in the shared union, held, occupied, or otherwise fenced)
    /// never retire anything here. Fence is the same
    /// complete-non-empty predicate convergence used to prune; the
    /// scratch set is empty whenever that fence failed, so
    /// retirement is a no-op on partial evidence.
    pub(crate) fn retire_dynamic_roster_transfers(&mut self) {
        if !self.connection.native_dynamic_roster() || self.scratch.gn4_pruned.is_empty() {
            return;
        }
        if !self.gn4_complete_nonempty() {
            return;
        }
        // Only pairs the prune actually removed after every fence
        // retire work: a locally vanished pair kept by a surviving
        // union binding or a hold fence stays live with its
        // flights. Occupied pairs never reach this set (the prune
        // fences them), so no occupancy filter is needed here.
        let pruned: BTreeSet<(String, String)> = std::mem::take(&mut self.scratch.gn4_pruned);
        self.world.settlement.retained.retain(|retained| {
            let pair = (
                retained.target.target_output.0.clone(),
                retained.target.target_workspace.clone(),
            );
            !pruned.contains(&pair)
        });
        // Pending focus scoped to any row the prune actually removed
        // retires like normal validation loss: clear it and restore
        // the logical cursor from observed focus. Explicit-cause
        // pendings otherwise survive validation by design and would
        // publish a focus naming the pruned workspace. A fenced or
        // still-bound row never prunes, so its pending focus holds.
        let pending_retires = self
            .world
            .focus
            .pending_focus
            .as_ref()
            .is_some_and(|pending| {
                let pair = (pending.output.0.clone(), pending.workspace.clone());
                pruned.contains(&pair)
            });
        if pending_retires {
            self.world.focus.pending_focus = None;
            self.world.focus.logical_focus_cursor = self.observed_focus_subject();
        }
        // Secondary relations scrub against the pruned set directly, not
        // only pairs a retained flight targeted: a workspace superseded
        // into view predecessors (or a view follow) while the retained
        // flight moved on to another target still wedges the output when
        // its pair prunes, so an empty retired set must not skip this.
        let hit = |home: &crate::session::DomainKey| {
            pruned.contains(&(home.output.0.clone(), home.workspace.0.clone()))
        };
        self.world
            .settlement
            .retained_selection
            .retain(|_, binding| {
                !(hit(&binding.home)
                    || binding.members.iter().any(|m| hit(&m.home))
                    || binding.switch_members.iter().any(|m| hit(&m.home))
                    || binding.view_targets.values().any(|t| hit(&t.home))
                    || binding.selected.iter().any(&hit))
            });
        self.world.settlement.selection_scopes.retain(|_, scope| {
            !(scope.selected.iter().any(&hit) || scope.departing.iter().any(&hit))
        });
        self.world
            .settlement
            .selection_targets
            .retain(|_, target| !hit(&target.home));
        for (output, id) in &pruned {
            let out = OutputId(output.clone());
            if self
                .world
                .settlement
                .view_predecessors
                .get(&out)
                .is_some_and(|entries| entries.iter().any(|entry| &entry.target_workspace == id))
            {
                self.world.settlement.clear_view_predecessors(&out);
            }
        }
        self.world.settlement.view_follows.retain(|output, follow| {
            !pruned.contains(&(output.0.clone(), follow.target_workspace.clone()))
        });
    }
}
