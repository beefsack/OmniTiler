//! Trailing logical lifecycle, equal-count padding, and live-view
//! fallback over homed occupancy, gap-free of the canonical
//! post-lifecycle tail (history observation, shared mirroring, and
//! stale-domain cleanup).
//!
//! Split from [`crate::world_model`]: same `impl WorldTransaction`
//! ownership, only relocated for source size. No behavior change.
//! The owning gate in `world_model::converge_logical_post` skips
//! this entirely under a native dynamic roster (GN4): the host is
//! the sole creator and pruner there, so trailing append/prune and
//! equal-count padding never run, while the canonical tail still
//! executes.

use crate::world_transaction::WorldTransaction;
use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{OutputId, WorkspaceId};
use crate::session::DomainKey;
use crate::world_report::{TilingMode, TransferKind};

impl WorldTransaction<'_> {
    /// Whether an outstanding flight keeps this row alive: the
    /// flight names the row as its source or target (by workspace
    /// id, whose keys may still name a hosting survivor handle
    /// after a display return rekeyed the member home here) and
    /// the flight's own window is homed on the row. Landing or a
    /// refusal settles the flight from later observed evidence;
    /// pruning the row meanwhile would evict the member first.
    pub(crate) fn flight_retains_row(&self, output: &str, id: &str) -> bool {
        let homed_here = |window: &crate::directional::WindowId| {
            self.world
                .workspace
                .members
                .get(window)
                .is_some_and(|state| state.home.output.0 == output && state.home.workspace.0 == id)
        };
        self.world.settlement.retained.iter().any(|r| {
            (r.source_workspace == id || r.target.target_workspace == id)
                && match &r.target.kind {
                    TransferKind::Window(window) => homed_here(window),
                    TransferKind::Migration => r.members.iter().any(&homed_here),
                    TransferKind::View => false,
                }
        })
    }

    /// Synthetic trailing lifecycle: per-screen prune/append over
    /// homed occupancy plus equal-count padding, then the live-view
    /// fallback. Caller owns the GN4 gate (see module docs); this
    /// never runs under a native dynamic roster.
    pub(crate) fn converge_synthetic_lifecycle(&mut self) {
        use crate::workspace::{WorkspaceFacts, plan_trailing, retain_pinned_predecessors};
        let inventory_complete = self.world.staged.observation.inventory_complete;
        let live: Vec<String> =
            Self::live_output_order(&self.world.staged.screens, &self.world.staged.held_screens);
        // Narrow derived presence (output ids plus flags only, never whole
        // rows): screen completeness and non-empty native orders.
        let complete_map: BTreeMap<String, bool> = self
            .world
            .staged
            .screens
            .iter()
            .map(|screen| (screen.output.0.clone(), screen.complete))
            .collect();
        let native_nonempty: BTreeSet<String> = self
            .world
            .staged
            .observation
            .native
            .iter()
            .filter(|entry| !entry.native_order.is_empty())
            .map(|entry| entry.output.0.clone())
            .collect();
        // Homed occupancy per logical id: non-sticky facts only. Sticky
        // homing and displaced hosting retain against removal without
        // occupying.
        let mut occupied: BTreeSet<String> = BTreeSet::new();
        let mut sticky_homed: BTreeSet<String> = BTreeSet::new();
        for (window, key) in &self.world.staged.homing {
            let Some(fact) = self.world.staged.facts.get(window) else {
                continue;
            };
            let _ = fact;
            let id = format!("{}/{}", key.output.0, key.workspace.0);
            if self.derived_for(window).sticky {
                sticky_homed.insert(id);
            } else {
                occupied.insert(id);
            }
        }
        // Narrowly held rows are live presence with no usable facts: their
        // retained homes occupy, never an empty workspace. Held rows carry
        // no sticky facts, so the retained home keeps plain occupancy (the
        // safe direction: never delete a live workspace).
        for held in &self.world.staged.held_windows {
            if let Some(key) = self.core_homing(&held.window) {
                occupied.insert(format!("{}/{}", key.output.0, key.workspace.0));
            }
        }
        let mut hosted: BTreeSet<String> = BTreeSet::new();
        for entry in self.world.workspace.displaced.values() {
            for id in &entry.workspaces {
                hosted.insert(format!("{}/{}", entry.dest, id));
            }
        }
        let shared = self.connection.workspace_mode_setting()
            == crate::workspace_scope::WorkspaceMode::Shared;
        let shared_native_roster = self.connection.shared_native_roster();
        if shared {
            // Union occupancy over logical ids across all live outputs.
            let mut occupied_ids: BTreeSet<String> = BTreeSet::new();
            let mut retained_ids: BTreeSet<String> = BTreeSet::new();
            let mut sticky_ids: BTreeSet<String> = BTreeSet::new();
            for (window, key) in &self.world.staged.homing {
                let Some(fact) = self.world.staged.facts.get(window) else {
                    continue;
                };
                let _ = fact;
                if self.derived_for(window).sticky {
                    retained_ids.insert(key.workspace.0.clone());
                    sticky_ids.insert(key.workspace.0.clone());
                } else {
                    occupied_ids.insert(key.workspace.0.clone());
                }
            }
            // Narrowly held rows are live presence: their retained homes
            // occupy under union semantics too.
            for held in &self.world.staged.held_windows {
                if let Some(key) = self.core_homing(&held.window) {
                    occupied_ids.insert(key.workspace.0.clone());
                }
            }
            for entry in self.world.workspace.displaced.values() {
                for id in &entry.workspaces {
                    retained_ids.insert(id.clone());
                }
            }
            let mut ordered = live.clone();
            ordered.sort();
            let first = ordered.first().cloned();
            let ring = first
                .as_ref()
                .and_then(|first| self.world.workspace.mapping.get(first).cloned());
            let complete_all = live
                .iter()
                .all(|output| complete_map.get(output.as_str()).copied().unwrap_or(false));
            if let (Some(first), Some(ring)) = (first, ring)
                && complete_all
                && inventory_complete
            {
                let visible = self
                    .effective_view(&OutputId(first.clone()))
                    .unwrap_or_default();
                let mut facts: Vec<WorkspaceFacts> = ring
                    .iter()
                    .map(|id| WorkspaceFacts {
                        empty: !occupied_ids.contains(id),
                        visible: visible == *id,
                        occupied: occupied_ids.contains(id),
                        retained: retained_ids.contains(id)
                            || self.world.settlement.retained.iter().any(|r| {
                                r.target.target_workspace == *id
                                    || r.source_workspace == *id
                                    || r.migration_refill.as_deref() == Some(id.as_str())
                            })
                            || self
                                .world
                                .settlement
                                .pending_source_releases
                                .iter()
                                .any(|(_, workspace)| workspace == id)
                            || self
                                .world
                                .settlement
                                .retained_creations
                                .iter()
                                .any(|retained| retained.logical_workspace == *id),
                    })
                    .collect();
                if self.connection.pinned_predecessor_retention() {
                    let latest_pinned = ring.iter().rposition(|id| sticky_ids.contains(id));
                    retain_pinned_predecessors(&mut facts, latest_pinned);
                }
                let plan = plan_trailing(&facts);
                let remove: BTreeSet<usize> = plan.remove.into_iter().collect();
                if !remove.is_empty() {
                    // Absence-intent tombstone path: prune the ring row now
                    // and publish an `existence:false` row from the marker
                    // (see `plan_workspaces`). The old native-first
                    // keep-the-ring behavior is removed: no ring row is
                    // retained pending native deletion.
                    let mut kept: Vec<String> = Vec::new();
                    for (index, id) in ring.iter().enumerate() {
                        if remove.contains(&index) {
                            // Locally retire: prune the ring row while the
                            // native desktop survives. Record every live
                            // `(output, native)` pair for this logical so
                            // ordinary re-adoption suppresses until
                            // positive evidence clears it. No binding is
                            // retained outside rings. Unknown native
                            // occupancy fails closed: retain the row, never
                            // retire on unreadable counts.
                            let pairs: Vec<(String, String)> = self
                                .world
                                .settlement
                                .native_map
                                .iter()
                                .filter(|(_, logical)| *logical == id)
                                .map(|((output, native), _)| (output.clone(), native.clone()))
                                .collect();
                            if !pairs.is_empty()
                                && pairs
                                    .iter()
                                    .any(|(_, native)| !self.native_occupancy_known(native))
                            {
                                kept.push(id.clone());
                                continue;
                            }
                            for pair in pairs {
                                self.world.settlement.native_map.remove(&pair);
                                self.world
                                    .settlement
                                    .retired_natives
                                    .insert(pair, id.clone());
                            }
                            for output in &live {
                                let key = DomainKey {
                                    output: OutputId(output.clone()),
                                    workspace: WorkspaceId(id.clone()),
                                };
                                self.world.layout.drop_domain(&key);
                                self.world.workspace.tiling.remove(&key);
                            }
                        } else {
                            kept.push(id.clone());
                        }
                    }
                    for output in &live {
                        self.world
                            .workspace
                            .mapping
                            .insert(output.clone(), kept.clone());
                    }
                }
                if plan.need_append {
                    let default_tiled = self.connection.default_tiled();
                    let out = OutputId(first.clone());
                    if let Some(id) = self.create_trailing_workspace(&out, default_tiled) {
                        for output in &live {
                            if output == &first {
                                continue;
                            }
                            let slot = self
                                .world
                                .workspace
                                .mapping
                                .entry(output.clone())
                                .or_default();
                            if !slot.iter().any(|kept| kept == &id) {
                                slot.push(id.clone());
                            }
                            self.world
                                .workspace
                                .tiling
                                .entry(DomainKey {
                                    output: OutputId(output.clone()),
                                    workspace: WorkspaceId(id.clone()),
                                })
                                .or_insert(if default_tiled {
                                    TilingMode::Tiled
                                } else {
                                    TilingMode::Floating
                                });
                        }
                    }
                }
            }
        } else {
            let mut plans = BTreeMap::new();
            for output in &live {
                // Static primary-only secondaries keep one logical
                // workspace: no trailing lifecycle append/remove at all.
                if self.scratch.primary_only_role_changed || self.primary_only_static_output(output)
                {
                    continue;
                }
                let complete = complete_map.get(output.as_str()).copied().unwrap_or(false);
                if !complete || !inventory_complete {
                    continue;
                }
                let Some(ring) = self.world.workspace.mapping.get(output).cloned() else {
                    continue;
                };
                let mut facts: Vec<WorkspaceFacts> = ring
                    .iter()
                    .map(|id| {
                        let scoped = format!("{output}/{id}");
                        let visible = self.effective_view(&OutputId(output.clone())).as_deref()
                            == Some(id.as_str());
                        WorkspaceFacts {
                            empty: !occupied.contains(&scoped),
                            visible,
                            occupied: occupied.contains(&scoped),
                            retained: sticky_homed.contains(&scoped)
                                || hosted.contains(&scoped)
                                || self.flight_retains_row(output, id)
                                || self.world.settlement.retained.iter().any(|r| {
                                    (r.target.target_output.0 == *output
                                        && r.target.target_workspace == *id)
                                        || (r.source_output.0 == *output
                                            && r.source_workspace == *id)
                                        || r.migration_refill.as_deref() == Some(id.as_str())
                                })
                                || self
                                    .world
                                    .settlement
                                    .pending_source_releases
                                    .iter()
                                    .any(|(out, workspace)| out == output && workspace == id)
                                || self.world.settlement.retained_creations.iter().any(
                                    |retained| {
                                        retained.target_output.0 == *output
                                            && retained.logical_workspace == *id
                                    },
                                ),
                        }
                    })
                    .collect();
                if self.connection.pinned_predecessor_retention() {
                    let latest_pinned = ring
                        .iter()
                        .rposition(|id| sticky_homed.contains(&format!("{output}/{id}")));
                    retain_pinned_predecessors(&mut facts, latest_pinned);
                }
                let plan = plan_trailing(&facts);
                plans.insert(output.clone(), (ring, plan));
            }
            if self.connection.host_owned_workspace_domains()
                && self.connection.equal_workspace_count()
            {
                // Partial native retirement readback must not replace an old
                // logical identity with freshly minted equal-count padding.
                let floor = live
                    .iter()
                    .filter_map(|output| {
                        let ring = self.world.workspace.mapping.get(output)?;
                        Some(plans.get(output).map_or(ring.len(), |(_, plan)| {
                            ring.len() - plan.remove.len() + usize::from(plan.need_append)
                        }))
                    })
                    .max()
                    .unwrap_or(0);
                for (ring, plan) in plans.values_mut() {
                    let budget = (ring.len() + usize::from(plan.need_append)).saturating_sub(floor);
                    if plan.remove.len() > budget {
                        plan.remove.drain(..plan.remove.len() - budget);
                    }
                }
            }
            for (output, (ring, plan)) in plans {
                let remove: BTreeSet<usize> = plan.remove.into_iter().collect();
                if !remove.is_empty() {
                    // Absence-intent tombstone path (see shared branch):
                    // prune now, publish `existence:false` from the marker.
                    let mut kept: Vec<String> = Vec::new();
                    for (index, id) in ring.iter().enumerate() {
                        if remove.contains(&index) {
                            // Locally retire bound rows while the native
                            // survives; unbound rows prune directly. Unknown
                            // native occupancy fails closed: retain the row.
                            if let Some(native) = self.native_binding_for(&output, id) {
                                if !self.native_occupancy_known(&native) {
                                    kept.push(id.clone());
                                    continue;
                                }
                                self.world
                                    .settlement
                                    .retired_natives
                                    .insert((output.clone(), native.clone()), id.clone());
                                self.world
                                    .settlement
                                    .native_map
                                    .remove(&(output.clone(), native));
                            }
                            let key = DomainKey {
                                output: OutputId(output.clone()),
                                workspace: WorkspaceId(id.clone()),
                            };
                            self.world.layout.drop_domain(&key);
                            self.world.workspace.tiling.remove(&key);
                        } else {
                            kept.push(id.clone());
                        }
                    }
                    self.world.workspace.mapping.insert(output.clone(), kept);
                }
                if plan.need_append {
                    let out = OutputId(output.clone());
                    self.create_trailing_workspace(&out, self.connection.default_tiled());
                }
            }
        }
        // Legacy equal-count parity pads only; never remove for parity.
        // Host-owned padding needs readable inventories, screens, and
        // native orders: an incomplete list or a missing/empty native row
        // proves no count, so padding waits for a complete re-read.
        let inventories_readable = inventory_complete
            && live
                .iter()
                .all(|output| complete_map.get(output.as_str()).copied().unwrap_or(false));
        let native_orders_known = !self.connection.host_owned_workspace_domains()
            || live
                .iter()
                .all(|output| native_nonempty.contains(output.as_str()));
        // Primary-only means one dynamic ring: equal-count padding would
        // only try to widen a static secondary, so it never runs.
        let pad_equal_count = !self.connection.primary_only_native_selector()
            && (!shared_native_roster || shared)
            && self.connection.equal_workspace_count();
        if pad_equal_count && inventories_readable && native_orders_known {
            let max_len = live
                .iter()
                .filter_map(|output| self.world.workspace.mapping.get(output).map(Vec::len))
                .max()
                .unwrap_or(0);
            for output in &live {
                while self
                    .world
                    .workspace
                    .mapping
                    .get(output)
                    .is_some_and(|ring| ring.len() < max_len)
                {
                    let out = OutputId(output.clone());
                    if self
                        .create_trailing_workspace(&out, self.connection.default_tiled())
                        .is_none()
                    {
                        break;
                    }
                }
            }
        }
    }
}
