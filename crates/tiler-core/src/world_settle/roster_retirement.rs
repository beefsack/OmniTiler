//! GN4 dynamic-roster transfer retirement: a retained flight whose
//! *target* logical lost native backing on complete non-empty
//! evidence retires without settlement proof, together with its
//! dependent retained selection/focus bindings. Runs before view
//! settlement so a retired flight never republishes; incomplete
//! evidence never retires anything (fail closed). Migration flights
//! retire only on a vanished target; a vanished migration source
//! never retires the flight.

use crate::world_transaction::WorldTransaction;
use std::collections::BTreeSet;

use crate::directional::OutputId;

impl WorldTransaction<'_> {
    /// Retire retained flights whose target `(output, logical)` is in
    /// the pre-prune captured vanished set, plus dependent retained
    /// selections, scopes, targets, and view predecessors naming a
    /// retired pair. Fence is the same complete-non-empty predicate
    /// convergence used to capture and prune; the scratch set is
    /// empty whenever that fence failed, so retirement is a no-op
    /// on partial evidence.
    pub(crate) fn retire_dynamic_roster_transfers(&mut self) {
        if !self.connection.native_dynamic_roster() || self.scratch.gn4_vanished.is_empty() {
            return;
        }
        if !self.gn4_complete_nonempty() {
            return;
        }
        let mut gone: BTreeSet<(String, String)> = std::mem::take(&mut self.scratch.gn4_vanished);
        let pruned: BTreeSet<(String, String)> = std::mem::take(&mut self.scratch.gn4_pruned);
        // Incoherent-but-occupied pairs hold: a fact still places a
        // window on the vanished native, so its row and flights
        // survive this report (prune already fenced the row).
        let occupied: BTreeSet<(String, String)> = std::mem::take(&mut self.scratch.gn4_occupied);
        gone.retain(|pair| !occupied.contains(pair));
        let mut retired_pairs: BTreeSet<(String, String)> = BTreeSet::new();
        self.world.settlement.retained.retain(|retained| {
            let pair = (
                retained.target.target_output.0.clone(),
                retained.target.target_workspace.clone(),
            );
            if gone.contains(&pair) {
                retired_pairs.insert(pair);
                return false;
            }
            true
        });
        // Pending focus scoped to a retired target pair (or to any
        // row the prune actually removed) retires like normal
        // validation loss: clear it and restore the logical cursor
        // from observed focus. Explicit-cause pendings otherwise
        // survive validation by design and would publish a focus
        // naming the pruned workspace.
        let pending_retires = self
            .world
            .focus
            .pending_focus
            .as_ref()
            .is_some_and(|pending| {
                let pair = (pending.output.0.clone(), pending.workspace.clone());
                retired_pairs.contains(&pair) || pruned.contains(&pair)
            });
        if pending_retires {
            self.world.focus.pending_focus = None;
            self.world.focus.logical_focus_cursor = self.observed_focus_subject();
        }
        if retired_pairs.is_empty() {
            return;
        }
        let hit = |home: &crate::session::DomainKey| {
            retired_pairs.contains(&(home.output.0.clone(), home.workspace.0.clone()))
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
        for (output, id) in &retired_pairs {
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
    }
}
