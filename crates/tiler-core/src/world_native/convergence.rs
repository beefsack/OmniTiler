use crate::world_transaction::WorldTransaction;
use std::collections::BTreeSet;

use crate::directional::{OutputId, WorkspaceId};
use crate::session::DomainKey;
use crate::world_engine::WorldState;
use crate::world_state::{ClearProvenance, StateBindingMeta};

use super::shared_order_conflict;

/// Positive cleanliness evidence for a demoted primary's trailing
/// spare `[used, spare]` (D5.2(i)): the used row is the shown view,
/// the spare has no homes, no prepared homes, no pending focus,
/// creation, selection, transfer (member predecessors included),
/// send or state work, no gesture or displacement, and no
/// saved layout content (suppressed exceptions and retained float
/// geometry included). Tiling mode is deliberately excluded:
/// callers compare the frozen/live mode against the current
/// default themselves, which subsumes any floating-scope marker.
/// History entries naming the spare are not a fence; the collapse
/// drops them. Unhomed held windows are not a fence either: with
/// no core home they can lose nothing when the spare row drops.
pub(crate) fn demoted_spare_clean(
    world: &WorldState,
    output: &str,
    used: &str,
    spare: &str,
) -> bool {
    let key = DomainKey {
        output: OutputId(output.to_owned()),
        workspace: WorkspaceId(spare.to_owned()),
    };
    if world.workspace.views.get(output).map(String::as_str) != Some(used) {
        return false;
    }
    if world
        .workspace
        .members
        .keys()
        .any(|window| world.workspace.core_homing(window) == Some(key.clone()))
    {
        return false;
    }
    if world
        .intent
        .prepared_homes
        .values()
        .any(|home| home == &key)
    {
        return false;
    }
    if world
        .focus
        .pending_focus
        .as_ref()
        .is_some_and(|pending| pending.output.0 == output && pending.workspace == spare)
    {
        return false;
    }
    let layout = &world.layout;
    if layout.tiled_count(&key) > 0
        || layout.exception_count(&key) > 0
        || layout.suppressed_exception_windows(&key).next().is_some()
        || layout.has_retained_float_geometry(&key)
        || layout.minimized_count(&key) > 0
    {
        return false;
    }
    // No `hold_reasons` fence: holds are recomputed only after
    // converge_logical_pre (world_run_v4.rs), so at collapse time
    // this map holds the preceding capture's holds. Every state a
    // previous hold can name (unreadable/held homed window,
    // incomplete-inventory migration, sweep failure, gesture
    // barrier) is already fenced above or by fresh evidence.
    if world
        .gesture
        .retained
        .as_ref()
        .is_some_and(|gesture| gesture.home == key)
    {
        return false;
    }
    // Scan every displaced entry, not only the one keyed by this
    // output: an origin's units hosted on this output carry the
    // spare in workspaces/owned/active_view under the origin key.
    if world.workspace.displaced.values().any(|entry| {
        entry.workspaces.iter().any(|id| id == spare)
            || entry.owned.iter().any(|id| id == spare)
            || entry.active_view.as_deref() == Some(spare)
    }) {
        return false;
    }
    let settlement = &world.settlement;
    if settlement
        .above_policy
        .values()
        .any(|policy| policy.home == key)
    {
        return false;
    }
    if settlement
        .retained_creations
        .iter()
        .any(|creation| creation.target_output.0 == output && creation.logical_workspace == spare)
        || settlement
            .pending_source_releases
            .iter()
            .any(|(out, workspace)| out == output && workspace == spare)
    {
        return false;
    }
    if settlement.retained.iter().any(|transfer| {
        (transfer.source_output.0 == output && transfer.source_workspace == spare)
            || (transfer.target.target_output.0 == output
                && transfer.target.target_workspace == spare)
            || (transfer.source_output.0 == output
                && transfer.migration_refill.as_deref() == Some(spare))
            || transfer.member_predecessors.iter().any(|(target, _)| {
                target.target_output.0 == output && target.target_workspace == spare
            })
    }) {
        return false;
    }
    if settlement
        .retained_floats
        .iter()
        .any(|float| float.output.0 == output && float.workspace == spare)
    {
        return false;
    }
    if settlement
        .retained_states
        .values()
        .any(|binding| match &binding.meta {
            StateBindingMeta::Sticky(meta) => meta.home == key || meta.dest == key,
            StateBindingMeta::Fullscreen(meta) => meta.home == key,
            StateBindingMeta::Maximize(meta) => meta.home == key,
            StateBindingMeta::Above(meta) => meta.home == key,
            StateBindingMeta::Clear(ClearProvenance::Directional(meta)) => {
                meta.home == key
                    || (meta.home.output.0 == output && meta.view.as_deref() == Some(spare))
            }
            StateBindingMeta::Clear(ClearProvenance::Born(meta)) => meta.home == key,
            StateBindingMeta::Unattributed => false,
        })
    {
        return false;
    }
    if settlement.retained_selection.values().any(|selection| {
        selection.home == key
            || selection.selected.contains(&key)
            || selection
                .switch_members
                .iter()
                .any(|member| member.home == key)
            || selection
                .view_targets
                .values()
                .any(|target| target.home == key)
            || selection.members.iter().any(|member| member.home == key)
    }) {
        return false;
    }
    // `selection_scopes` is settled per-output policy that outlives
    // its grant, not pending selection work: a scope naming the
    // spare no longer fences the collapse. Likewise `last_views`
    // and `switch_settled` are historical records of what was
    // shown/settled, not pending work; the logical-view fence
    // above (view must be the used row) is the shown evidence.
    if settlement
        .selection_targets
        .values()
        .chain(settlement.level_targets.values())
        .any(|target| target.home == key)
    {
        return false;
    }
    let out_id = OutputId(output.to_owned());
    if settlement
        .view_predecessors
        .get(&out_id)
        .is_some_and(|entries| entries.iter().any(|entry| entry.target_workspace == spare))
        || settlement
            .view_follows
            .get(&out_id)
            .is_some_and(|follow| follow.target_workspace == spare)
    {
        return false;
    }
    if settlement
        .retired_natives
        .iter()
        .any(|((retired_out, _), logical)| retired_out == output && logical == spare)
    {
        return false;
    }
    true
}

impl WorldTransaction<'_> {
    /// Adopt native bindings before ring/view settlement.
    ///
    /// Capability-named notes: late desktops belong to pending creations,
    /// not outside adoption; one execution authorization per op; logical
    /// order follows observed native order (no insertion-ordinal
    /// assumption); a complete snapshot prunes vanished ids (removal, not
    /// rename; partial/absent rows never remove). Native current views are
    /// staged into echoes before desires mint, so a pruned-away stale view
    /// never recreates.
    /// GN4 evidence fence shared by prune, retirement, and the
    /// binding prune: host-owned, inventory complete, every live
    /// screen complete, every live output carries a present
    /// non-empty native order, and divergent shared readbacks are
    /// non-authoritative (any relative-order conflict fences, before
    /// or after adoption). Partial, absent, empty, or divergent
    /// evidence never prunes or retires anything.
    pub(crate) fn gn4_complete_nonempty(&self) -> bool {
        if !self.connection.native_dynamic_roster()
            || !self.connection.host_owned_workspace_domains()
            || !self.world.staged.observation.inventory_complete
        {
            return false;
        }
        let shared = self.connection.workspace_mode_setting()
            == crate::workspace_scope::WorkspaceMode::Shared;
        if shared
            && shared_order_conflict(
                &self.world.staged.screens,
                &self.world.staged.observation.native,
            )
        {
            return false;
        }
        let live: Vec<String> = self
            .world
            .staged
            .screens
            .iter()
            .map(|screen| screen.output.0.clone())
            .collect();
        if live.is_empty() {
            return false;
        }
        live.iter().all(|output| {
            self.native_list_complete(output)
                && self
                    .world
                    .staged
                    .observation
                    .native
                    .iter()
                    .find(|entry| entry.output.0 == *output)
                    .is_some_and(|entry| !entry.native_order.is_empty())
        })
    }

    /// GN4: capture `(output, logical)` pairs a non-sticky fact
    /// places a window on, before any prune deletes the binding
    /// evidence. Runs once at the top of native convergence; the
    /// dynamic-roster prune consumes the set as an occupancy fence.
    pub(crate) fn capture_gn4_occupied(&mut self) {
        if !self.gn4_complete_nonempty() {
            return;
        }
        // Occupied pairs captured pre-prune: a non-sticky fact naming
        // a bound native fences its logical even when the binding
        // prune below deletes that binding (incoherent-but-occupied
        // evidence holds the row and its flights this report).
        for fact in self.world.staged.facts.values() {
            if fact.sticky == Some(true) {
                continue;
            }
            let (Some(output), Some(native)) = (&fact.output, fact.native_workspace.as_deref())
            else {
                continue;
            };
            if let Some(logical) = self
                .world
                .settlement
                .native_map
                .get(&(output.0.clone(), native.to_owned()))
            {
                self.scratch
                    .gn4_occupied
                    .insert((output.0.clone(), logical.clone()));
            }
        }
    }

    pub(crate) fn converge_native_pre(&mut self) {
        use crate::workspace_scope::WorkspaceMode;
        if !self.connection.host_owned_workspace_domains() {
            return;
        }
        // Capture occupied pairs before any prune below destroys
        // the binding evidence the occupancy fence needs.
        self.capture_gn4_occupied();
        let shared = self.connection.workspace_mode_setting() == WorkspaceMode::Shared;
        let slots = self.connection.shared_roster_slots();
        if slots {
            self.observe_shared_slots();
        } else {
            self.prune_retained_creations();
            self.clear_retired_by_evidence();
            // Consume raw creation attempts once per report, before any
            // mode or inventory-completeness branch: the adapter drains
            // its pending attempt lane in the report that carries the
            // receipt even when the topology readback is partial, so a
            // later complete observation with no repeated receipt still
            // settles the first exact evidence.
            self.stage_native_creation_attempts();
        }
        if shared {
            self.converge_native_shared();
        } else if !slots {
            // Static primary-only secondaries never adopt outside desktops,
            // settle creations, prune vanished bindings, or reorder rings:
            // their one logical workspace binds only a complete singleton
            // native row and authorizes no native create/delete/view.
            let live: Vec<String> = self
                .world
                .staged
                .screens
                .iter()
                .map(|screen| screen.output.0.clone())
                .collect();
            for output in &live {
                if self.primary_only_static_output(output) {
                    continue;
                }
                self.prune_vanished_output(output);
                self.settle_native_creations(output);
            }
            for output in &live {
                if self.primary_only_static_output(output) {
                    continue;
                }
                self.reorder_ring_to_native(output);
            }
            // Physical-return binding carry before adoption: a renamed
            // live handle carrying a displaced origin's physical identity
            // reclaims that origin's native bindings for its owned units,
            // so the adoption below reuses the reclaimed logicals instead
            // of minting fresh ids. Only reclaimed owned units, only
            // staged-ordered valid natives; collision/held conservative
            // (never steals a live binding, never double-binds).
            self.carry_return_bindings();
            for output in &live {
                if self.primary_only_static_output(output) {
                    // Demotion collapse (D5.2(i)) runs before static
                    // adoption: dropping the clean trailing spare first
                    // lets adoption rebind the singleton even when the
                    // new primary already shows the spare's native row.
                    self.collapse_demoted_primary_spare(output);
                    self.adopt_static_secondary_output(output);
                } else {
                    self.adopt_native_output(output);
                }
            }
        }
        if !slots {
            self.retry_pending_source_releases();
        }
        let outputs: Vec<OutputId> = self
            .world
            .staged
            .screens
            .iter()
            .map(|screen| screen.output.clone())
            .collect();
        for output in &outputs {
            // Native-only view receipts (this function returns early
            // without the capability): the explicit logical echo is
            // never evidence and never conflicts. The staged echo
            // derives solely from the native current; an unknown
            // current stages nothing so the retained view holds.
            match self.native_echo_for(output) {
                Some(native) => {
                    self.world.staged.echoes.insert(output.0.clone(), native);
                }
                None => {
                    self.world.staged.echoes.remove(&output.0);
                }
            }
        }
        // Idle external-selection adoption: a complete known native
        // current with no owning core view transfer is adopted into the
        // retained view, never reasserted against. Runs before lifecycle
        // so pruning sees the adopted (shown) row as viewed.
        self.adopt_idle_native_echoes();
        // GN4 dynamic roster: prune rows whose backing vanished (or
        // never existed) once, after adoption so the shown row fences
        // correctly; complete non-empty evidence only.
        if self.connection.native_dynamic_roster() {
            self.prune_dynamic_roster_unbound();
        }
        if !shared && !slots {
            let live: Vec<String> = self
                .world
                .staged
                .screens
                .iter()
                .map(|screen| screen.output.0.clone())
                .collect();
            for output in &live {
                if self.primary_only_static_output(output) {
                    continue;
                }
                self.ensure_native_creations(output);
            }
        }
    }

    /// GN4 dynamic-roster prune: on complete non-empty evidence
    /// (see [`Self::gn4_complete_nonempty`]; divergent shared
    /// readbacks fence), remove ring rows that are unbound on every
    /// output and whose backing vanished or never existed,
    /// preserving held/occupied/incomplete fences. Bound rows prune
    /// through [`Self::prune_vanished_output`] on complete evidence;
    /// an unbound row left behind when its native vanished (no
    /// binding survives anywhere) prunes here. A stranded bootstrap
    /// fallback (one unbound row left by a held conflicted capture)
    /// prunes on the first aligned complete readback.
    /// Static primary-only outputs never prune. Views naming a pruned
    /// row fall back to an eligible surviving row in the canonical
    /// post-lifecycle tail ([`Self::preferred_view_fallback`]); no
    /// tombstone is recorded and no native removal is authorized.
    pub(crate) fn prune_dynamic_roster_unbound(&mut self) {
        if !self.gn4_complete_nonempty() {
            return;
        }
        let live: BTreeSet<String> = self
            .world
            .staged
            .screens
            .iter()
            .map(|screen| screen.output.0.clone())
            .collect();
        // Precomputed fences (one pass each, no per-row scans).
        // Occupancy comes from the pre-prune capture (`gn4_occupied`):
        // staged homing still holds the previous report at this
        // phase, and the binding prune has already deleted vanished
        // bindings, so neither sees the incoherent-but-occupied case.
        // Held homes, retained members without a proven surviving
        // rehome, creation/release/displaced logicals, and refill
        // targets fence as before.
        let mut fenced_ids: BTreeSet<String> = self
            .scratch
            .gn4_occupied
            .iter()
            .map(|(_, logical)| logical.clone())
            .collect();
        for held in &self.world.staged.held_windows {
            if let Some(key) = self.core_homing(&held.window) {
                fenced_ids.insert(key.workspace.0.clone());
            }
        }
        for (window, state) in &self.world.workspace.members {
            // A retained member fences its old home unless its live
            // fact proves a surviving rehome: non-sticky, both
            // coordinates known, and the (output, native) pair still
            // bound to a native in that output's staged order.
            // Sticky, unknown-coordinate, absent, and unresolved
            // facts fence fail-closed: core cannot guess the new
            // workspace, and pruning the home would orphan the
            // lifetime from every staged domain.
            let rehoused = self.world.staged.facts.get(window).is_some_and(|fact| {
                if fact.sticky == Some(true) {
                    return false;
                }
                let (Some(output), Some(native)) = (&fact.output, fact.native_workspace.as_deref())
                else {
                    return false;
                };
                // Bounded scan of the live staged order (orders are
                // capped per output): no cloned sets per prune.
                live.contains(&output.0)
                    && self
                        .world
                        .staged
                        .observation
                        .native
                        .iter()
                        .find(|entry| entry.output.0 == output.0)
                        .is_some_and(|entry| entry.native_order.iter().any(|n| n == native))
                    && self
                        .world
                        .settlement
                        .native_map
                        .contains_key(&(output.0.clone(), native.to_owned()))
            });
            if rehoused {
                continue;
            }
            fenced_ids.insert(state.home.workspace.0.clone());
        }
        for retained in &self.world.settlement.retained_creations {
            fenced_ids.insert(retained.logical_workspace.clone());
        }
        for (_, workspace) in &self.world.settlement.pending_source_releases {
            fenced_ids.insert(workspace.clone());
        }
        for entry in self.world.workspace.displaced.values() {
            fenced_ids.extend(entry.workspaces.iter().cloned());
        }
        for retained in &self.world.settlement.retained {
            if let Some(refill) = &retained.migration_refill {
                fenced_ids.insert(refill.clone());
            }
        }
        let outputs: Vec<String> = self.world.workspace.mapping.keys().cloned().collect();
        for output in &outputs {
            if !live.contains(output) || self.primary_only_static_output(output) {
                continue;
            }
            let Some(ring) = self.world.workspace.mapping.get(output).cloned() else {
                continue;
            };
            // Bound on this output (live native still observed) keeps
            // the row; bound elsewhere keeps local identity. Unbound
            // rows prune below (their binding was already deleted by
            // the vanished prune).
            let mut bound_here: BTreeSet<String> = BTreeSet::new();
            for ((out, _), logical) in &self.world.settlement.native_map {
                if out == output {
                    bound_here.insert(logical.clone());
                }
            }
            // Pass 1: decide keep/prune per row without mutating.
            // Note: the effective view deliberately does not fence
            // here. A viewed row whose backing vanished prunes this
            // report; the canonical post-lifecycle tail later in the
            // same run falls the view back to a survivor and
            // retirement drops the flight. A shown *bound* row is
            // kept regardless.
            let mut keep_row: Vec<bool> = Vec::with_capacity(ring.len());
            for id in &ring {
                // Bound wins over a locally missing native: in
                // shared mode a non-reversing subset readback (one
                // output omitting a native the union still carries)
                // deletes the local binding, but the settled union
                // binding keeps the row in every shared ring.
                // Prune only unbound rows; a truly vanished row lost
                // its binding on the binding prune above, so it is
                // unbound here and still prunes.
                let bound = self.is_native_bound(id) || bound_here.contains(id.as_str());
                // Fences are id-wide, matching the union binding:
                // the canonical tail copies the sorted-first
                // output's ring everywhere after retirement, so a
                // per-pair fence would let that copy resurrect a
                // row whose flight retired or erase a fenced row
                // under its member on the sibling output.
                keep_row.push(bound || fenced_ids.contains(id.as_str()));
            }
            // A live output never loses its last row: when every row
            // would prune, the first row survives (sole-ring case
            // included) and is neither recorded nor dropped.
            if !ring.is_empty() && keep_row.iter().all(|keep| !keep) {
                keep_row[0] = true;
            }
            // Pass 2: apply. Pruned pairs join the actually-pruned
            // set retirement keys transfers, selections, and
            // pending focus off.
            let mut kept: Vec<String> = Vec::with_capacity(ring.len());
            for (id, keep) in ring.iter().zip(&keep_row) {
                if *keep {
                    kept.push(id.clone());
                    continue;
                }
                let pair = (output.clone(), id.clone());
                self.scratch.gn4_pruned.insert(pair);
                let key = crate::session::DomainKey {
                    output: OutputId(output.clone()),
                    workspace: crate::directional::WorkspaceId(id.clone()),
                };
                self.world.layout.drop_domain(&key);
                self.world.workspace.tiling.remove(&key);
            }
            self.world.workspace.mapping.insert(output.clone(), kept);
        }
    }

    /// Physical-return native binding carry (host-owned, separate-view
    /// only): for each displaced origin whose disconnect-time panel
    /// identity matches exactly one live handle, copy that origin's
    /// `(origin, native) -> owned logical` bindings onto the live handle
    /// so adoption reuses the reclaimed logicals. Mirrors the return
    /// matching in [`WorldEngine::converge_logical_pre`] (same unique
    /// physical match, same ambiguous-hold); runs before adoption mints
    /// fresh ids. Conservative: only owned units, only natives in the
    /// live handle's staged order, never steals an existing live binding
    /// and never binds a logical that already has one there.
    fn carry_return_bindings(&mut self) {
        let live_panels: Vec<(String, crate::world_report::OutputIdentity)> = self
            .world
            .staged
            .screens
            .iter()
            .map(|screen| (screen.output.0.clone(), screen.identity.clone()))
            .collect();
        let live_refs: Vec<(&str, &crate::world_report::OutputIdentity)> = live_panels
            .iter()
            .map(|(handle, identity)| (handle.as_str(), identity))
            .collect();
        let origins: Vec<String> = self.world.workspace.displaced.keys().cloned().collect();
        let matched = self.matched_physical_returns(&live_refs, &origins);
        let live_set: BTreeSet<String> = self
            .world
            .staged
            .screens
            .iter()
            .map(|screen| screen.output.0.clone())
            .collect();
        for (origin, live_handle) in matched {
            let Some(entry) = self.world.workspace.displaced.get(&origin) else {
                continue;
            };
            let owned = entry.owned.clone();
            let order: BTreeSet<String> = self
                .world
                .staged
                .observation
                .native
                .iter()
                .find(|row| row.output.0 == live_handle)
                .map(|row| row.native_order.iter().cloned().collect())
                .unwrap_or_default();
            if order.is_empty() {
                if !live_set.contains(&origin) {
                    self.world
                        .settlement
                        .native_map
                        .retain(|(out, _), logical| out != &origin || !owned.contains(logical));
                }
                continue;
            }
            let out = OutputId(live_handle.clone());
            for id in &owned {
                if self.native_binding_for(&live_handle, id).is_some() {
                    continue;
                }
                let natives: Vec<String> = self
                    .world
                    .settlement
                    .native_map
                    .iter()
                    .filter(|((out, _), logical)| out == &origin && *logical == id)
                    .map(|((_, native), _)| native.clone())
                    .collect();
                for native in natives {
                    if !order.contains(&native) {
                        continue;
                    }
                    if self.native_logical(&out, &native).is_some() {
                        continue;
                    }
                    self.world
                        .settlement
                        .native_map
                        .insert((live_handle.clone(), native), id.clone());
                }
            }
            // Dead-origin cleanup (verified dead): pending policy SOURCE
            // lookups home live post-return; non-policy flights may still
            // reference the dead handle but never read these rows.
            if !live_set.contains(&origin) {
                self.world
                    .settlement
                    .native_map
                    .retain(|(out, _), logical| out != &origin || !owned.contains(logical));
            }
        }
    }

    /// Discard a creation only when its ring or output disappeared. An
    /// identifiable but unreadable screen is still present.
    fn prune_retained_creations(&mut self) {
        let staged = &self.world.staged;
        let mapping = &self.world.workspace.mapping;
        self.world.settlement.retained_creations.retain(|retained| {
            mapping
                .get(&retained.target_output.0)
                .is_some_and(|ring| ring.iter().any(|id| id == &retained.logical_workspace))
                && (staged
                    .screens
                    .iter()
                    .any(|screen| screen.output == retained.target_output)
                    || staged
                        .held_screens
                        .iter()
                        .any(|screen| screen.output == retained.target_output))
        });
    }

    /// Prune vanished native ids for one output on a complete snapshot:
    /// the row is present, the screen is complete, and the inventory is
    /// complete. Vanished pairs delete; a logical left unbound everywhere
    /// is lifecycle removal, never a rename. Partial or absent rows never
    /// prune.
    fn prune_vanished_output(&mut self, output: &str) {
        if !self.native_list_complete(output) {
            return;
        }
        let Some(order) = self
            .world
            .staged
            .observation
            .native
            .iter()
            .find(|entry| entry.output.0 == output)
            .map(|entry| entry.native_order.clone())
        else {
            return;
        };
        // GN4: an empty complete order is not vanish-all evidence;
        // the complete-non-empty fence protects bindings too.
        if self.connection.native_dynamic_roster() && order.is_empty() {
            return;
        }
        let live: BTreeSet<String> = order.into_iter().collect();
        self.world
            .settlement
            .native_map
            .retain(|(out, native), _| out != output || live.contains(native));
    }

    /// Release a static output's obsolete native projection only after
    /// membership settlement has translated this report's move receipts.
    /// A monitor leg leaving the last window on the primary can still need
    /// its old source bind to continue the workspace leg.
    pub(crate) fn release_empty_static_bindings(&mut self) {
        if !self.connection.primary_only_native_selector()
            || self.connection.workspace_mode_setting()
                == crate::workspace_scope::WorkspaceMode::Shared
            || self.scratch.primary_only_role_changed
        {
            return;
        }
        let staged = &self.world.staged;
        let Some(primary) = Self::primary_only_authority_in(staged) else {
            return;
        };
        for row in &staged.observation.native {
            let output = &row.output;
            if output == primary
                || !row.native_order.is_empty()
                || !row.occupancy.is_empty()
                || row.current_known
                || row.current_native.is_some()
                || row.detached_current.is_some()
                || !self.native_list_complete(&output.0)
                || staged
                    .held_screens
                    .iter()
                    .any(|held| &held.output == output)
                || self.world.settlement.retained.iter().any(|flight| {
                    &flight.source_output == output || &flight.target.target_output == output
                })
            {
                continue;
            }
            let Some([logical]) = self
                .world
                .workspace
                .mapping
                .get(&output.0)
                .map(Vec::as_slice)
            else {
                continue;
            };
            let Some(native) = self.native_binding_for(&output.0, logical) else {
                continue;
            };
            self.world
                .settlement
                .native_map
                .remove(&(output.0.clone(), native));
        }
    }

    /// Drop a demoted primary's clean trailing spare (D5.2(i)): when
    /// a former primary is now a static secondary whose ring is
    /// exactly `[used, spare]` and the spare is positively clean
    /// (see [`demoted_spare_clean`], default tiling mode only, used
    /// bound exactly once, spare unbound or bound exactly once to a
    /// distinct native row), pop the spare row, its tiling
    /// entry, its binding on this output and history entries naming
    /// it. Emits no native writes and records no retirement: under a
    /// dynamic roster the spare's native row now belongs to the new
    /// primary. Any other shape is kept verbatim.
    fn collapse_demoted_primary_spare(&mut self, output: &str) {
        // Proved-authority constraint, stateless: collapse fires
        // on any valid static secondary whenever the incoming
        // capture proves a primary elsewhere. No proved primary
        // (None authority, held designation, ambiguity) means no
        // collapse on this capture; a later proved capture retries,
        // so authority gaps, held-then-valid returns, pending work
        // that then settles, and stale holds only delay the
        // collapse instead of missing it for good. A static
        // secondary's ring is a single logical row in production,
        // so an exact clean [used, spare] ring here is a demoted
        // primary's leftover, never a legitimate static shape.
        let Some(primary) = Self::primary_only_authority_in(&self.world.staged) else {
            return;
        };
        if primary.0 == output {
            return;
        }
        let Some([used, spare]) = self.world.workspace.mapping.get(output).map(Vec::as_slice)
        else {
            return;
        };
        let (used, spare) = (used.clone(), spare.clone());
        if used == spare {
            return;
        }
        let default_mode = if self.connection.default_tiled() {
            crate::world_report::TilingMode::Tiled
        } else {
            crate::world_report::TilingMode::Floating
        };
        let key = DomainKey {
            output: OutputId(output.to_owned()),
            workspace: WorkspaceId(spare.clone()),
        };
        if !self
            .world
            .workspace
            .tiling
            .get(&key)
            .is_none_or(|mode| *mode == default_mode)
        {
            return;
        }
        if !demoted_spare_clean(self.world, output, &used, &spare) {
            return;
        }
        let bound_native = |logical: &str| -> Vec<String> {
            self.world
                .settlement
                .native_map
                .iter()
                .filter(|((out, _), bound)| out == output && bound.as_str() == logical)
                .map(|((_, native), _)| native.clone())
                .collect()
        };
        let used_bound = bound_native(&used);
        if used_bound.len() != 1 {
            return;
        }
        let spare_bound = bound_native(&spare);
        // The spare is either unbound (its creation never
        // materialised) or bound exactly once to a distinct native
        // row; that row belongs to the new primary after demotion.
        let spare_native = match spare_bound.as_slice() {
            [] => None,
            [spare_native] if spare_native != &used_bound[0] => Some(spare_native.clone()),
            _ => return,
        };
        if let Some(ring) = self.world.workspace.mapping.get_mut(output) {
            ring.pop();
        }
        self.world.workspace.tiling.remove(&key);
        self.world.focus.last_active_window.remove(&key);
        if let Some(native) = spare_native {
            self.world
                .settlement
                .native_map
                .remove(&(output.to_owned(), native));
        }
        self.world
            .workspace
            .history
            .drop_output_workspace(output, &spare);
    }

    /// Adopt a complete singleton native order onto the static output's
    /// logical workspace, bootstrapping its logical row if needed. No
    /// native create, delete or view write is authorised.
    fn adopt_static_secondary_output(&mut self, output: &str) {
        if self
            .world
            .workspace
            .mapping
            .get(output)
            .is_none_or(Vec::is_empty)
        {
            let out = OutputId(output.to_owned());
            let _ = self.create_trailing_workspace(&out, self.connection.default_tiled());
        }
        if !self.native_list_complete(output) {
            return;
        }
        let Some([native]) = self
            .world
            .staged
            .observation
            .native
            .iter()
            .find(|entry| entry.output.0 == output)
            .map(|entry| entry.native_order.as_slice())
        else {
            return;
        };
        if self.is_locally_retired(output, native) {
            return;
        }
        let Some(logical) = self
            .world
            .workspace
            .mapping
            .get(output)
            .filter(|ring| ring.len() == 1)
            .map(|ring| &ring[0])
        else {
            return;
        };
        let out = OutputId(output.to_owned());
        if self
            .native_logical(&out, native)
            .is_some_and(|existing| existing != *logical)
        {
            return;
        }
        let bound = self.native_binding_for(output, logical);
        if bound.as_deref() == Some(native.as_str()) {
            return;
        }
        let native = native.clone();
        let logical = logical.clone();
        // A complete singleton readback is positive proof of this output's
        // only native surface: drop a stale pair for the logical that is
        // absent from it, then bind the proven pair.
        if let Some(stale) = bound {
            self.world
                .settlement
                .native_map
                .remove(&(output.to_owned(), stale));
        }
        self.world
            .settlement
            .native_map
            .insert((output.to_owned(), native), logical);
        self.scratch.static_bindings_changed.push(out);
    }

    /// Adopt one output's native list (separate-view modes): initial
    /// adoption builds the ring in native order; later reports bind
    /// outside-created desktops to fresh logical ids at native-order
    /// position, never by renaming another logical (a vanished id within
    /// the generation is removal, never rename). While a pending creation
    /// is unresolved, unmapped desktops are never adopted as outside
    /// creations (late desktops belong to the pending creation); a
    /// multi-candidate collision holds with `AmbiguousCreation`.
    fn adopt_native_output(&mut self, output: &str) {
        let Some(order) = self
            .world
            .staged
            .observation
            .native
            .iter()
            .find(|entry| entry.output.0 == output)
            .map(|entry| entry.native_order.clone())
        else {
            return;
        };
        if order.is_empty() || !self.native_list_complete(output) {
            return;
        }
        let out = OutputId(output.to_owned());
        let ring_empty = self
            .world
            .workspace
            .mapping
            .get(output)
            .is_some_and(Vec::is_empty);
        if ring_empty {
            let mut ids = Vec::with_capacity(order.len());
            for native in &order {
                if let Some(existing) = self.native_logical(&out, native) {
                    if !ids.contains(&existing) {
                        ids.push(existing);
                    }
                    continue;
                }
                // Locally retired natives never re-adopt without positive
                // output-local evidence (cleared before adoption above).
                if self.is_locally_retired(output, native) {
                    continue;
                }
                let Some(id) =
                    self.create_trailing_workspace(&out, self.connection.default_tiled())
                else {
                    break;
                };
                self.world
                    .settlement
                    .native_map
                    .insert((output.to_owned(), native.clone()), id.clone());
                ids.push(id);
            }
            self.world
                .workspace
                .mapping
                .insert(output.to_owned(), ids.clone());
            let current = self
                .world
                .staged
                .observation
                .native
                .iter()
                .find(|entry| entry.output.0 == output)
                .and_then(|entry| entry.current_native.clone());
            let view = current
                .and_then(|current| self.native_logical(&out, &current))
                .filter(|logical| ids.iter().any(|id| id == logical))
                .or_else(|| ids.first().cloned());
            if let Some(view) = view {
                self.world.workspace.views.insert(output.to_owned(), view);
            }
            return;
        }
        let pending_here = self
            .world
            .settlement
            .retained_creations
            .iter()
            .any(|retained| retained.target_output.0 == output);
        let unmapped: Vec<String> = order
            .iter()
            .filter(|native| self.native_logical(&out, native).is_none())
            .cloned()
            .collect();
        if unmapped.is_empty() {
            return;
        }
        if pending_here {
            return;
        }
        // Outside creation always mints a fresh logical id: reusing a
        // retired or unbound logical for a new native desktop would rename
        // a vanished id within the generation, which is forbidden. The
        // retired logical is lifecycle removal; the newcomer is adoption.
        // Locally retired natives suppress here until cleared by positive
        // output-local evidence.
        for (index, native) in order.iter().enumerate() {
            if self.native_logical(&out, native).is_some() {
                continue;
            }
            if self.is_locally_retired(output, native) {
                continue;
            }
            let predecessors = order[..index]
                .iter()
                .filter(|id| self.native_logical(&out, id).is_some())
                .count();
            let Some(id) = self.create_trailing_workspace(&out, self.connection.default_tiled())
            else {
                break;
            };
            self.world
                .settlement
                .native_map
                .insert((output.to_owned(), native.clone()), id.clone());
            if let Some(ring) = self.world.workspace.mapping.get_mut(output)
                && ring.last().is_some_and(|tail| tail == &id)
            {
                ring.pop();
            }
            let tail_unbound = self
                .world
                .workspace
                .mapping
                .get(output)
                .and_then(|ring| ring.last())
                .is_some_and(|tail| !self.is_native_bound(tail));
            let ring = self
                .world
                .workspace
                .mapping
                .entry(output.to_owned())
                .or_default();
            let at = predecessors.min(ring.len());
            let at = if tail_unbound && at >= ring.len() && !ring.is_empty() {
                ring.len() - 1
            } else {
                at
            };
            ring.insert(at, id);
        }
    }

    /// Adopt native lists in shared (linked-view) mode: one unified ring
    /// over the union of native ids in first-appearance order across
    /// sorted outputs. Same id strings across outputs bind to the same
    /// logical (linked views span displays); differing lists union without
    /// dropping members. Pending creations settle first (late desktops
    /// belong to them); multi-candidate collisions hold.
    fn converge_native_shared(&mut self) {
        let mut ordered: Vec<String> = self
            .world
            .staged
            .screens
            .iter()
            .map(|screen| screen.output.0.clone())
            .collect();
        ordered.sort();
        if self.world.settlement.native_map.is_empty()
            && shared_order_conflict(
                &self.world.staged.screens,
                &self.world.staged.observation.native,
            )
        {
            return;
        }
        let mut union: Vec<String> = Vec::new();
        let mut seen = BTreeSet::new();
        for output in &ordered {
            let Some(order) = self
                .world
                .staged
                .observation
                .native
                .iter()
                .find(|entry| entry.output.0 == *output)
                .map(|entry| entry.native_order.clone())
            else {
                continue;
            };
            for native in order {
                if seen.insert(native.clone()) {
                    union.push(native);
                }
            }
        }
        if union.is_empty() {
            return;
        }
        if !self.world.staged.observation.inventory_complete {
            return;
        }
        let all_complete = ordered.iter().all(|output| {
            self.world
                .staged
                .screens
                .iter()
                .find(|screen| screen.output.0 == *output)
                .is_some_and(|screen| screen.complete)
        });
        if !all_complete {
            return;
        }
        if self.world.settlement.native_map.is_empty() {
            let homed_live = self
                .world
                .workspace
                .members
                .values()
                .any(|state| ordered.contains(&state.home.output.0));
            if !homed_live {
                for output in &ordered {
                    self.world.workspace.mapping.remove(output);
                    self.world.workspace.views.remove(output);
                }
            }
        }
        for output in &ordered {
            self.prune_vanished_output(output);
        }
        let inhabited = ordered.iter().any(|output| {
            self.world
                .workspace
                .mapping
                .get(output)
                .is_some_and(|ring| !ring.is_empty())
        });
        if !inhabited {
            let first = ordered.first().cloned().unwrap_or_default();
            let out = OutputId(first.clone());
            let mut ids = Vec::with_capacity(union.len());
            for native in &union {
                let Some(id) =
                    self.create_trailing_workspace(&out, self.connection.default_tiled())
                else {
                    break;
                };
                ids.push((native.clone(), id));
            }
            for output in &ordered {
                let ring: Vec<String> = ids.iter().map(|(_, id)| id.clone()).collect();
                self.world.workspace.mapping.insert(output.clone(), ring);
            }
            for output in &ordered {
                for (native, id) in &ids {
                    let observed = self.world.staged.observation.native.iter().any(|entry| {
                        entry.output.0 == *output
                            && entry.native_order.iter().any(|id| id == native)
                    });
                    if observed {
                        self.world
                            .settlement
                            .native_map
                            .insert((output.clone(), native.clone()), id.clone());
                    }
                }
            }
            let current = self
                .world
                .staged
                .observation
                .native
                .iter()
                .find(|entry| entry.output.0 == first)
                .and_then(|entry| entry.current_native.clone());
            let head = ids.first().map(|(_, id)| id.clone());
            let view = current
                .and_then(|current| {
                    self.world
                        .settlement
                        .native_map
                        .iter()
                        .find(|((out, native), _)| out == &first && native == &current)
                        .map(|(_, id)| id.clone())
                })
                .or(head);
            if let Some(view) = view {
                for output in &ordered {
                    self.world
                        .workspace
                        .views
                        .insert(output.clone(), view.clone());
                }
                self.world.workspace.history.prime_shared(&view);
            }
            return;
        }
        let mut blocked: BTreeSet<String> = BTreeSet::new();
        for output in &ordered {
            if self.settle_native_creations(output) {
                // Scoped hold: only outputs with an outstanding creation
                // facing fresh candidates suppress adoption. Unrelated
                // outputs keep adopting their own outside desktops.
                blocked.insert(output.clone());
            }
        }
        self.adopt_native_shared_union(&ordered, &union, &blocked);
        self.reorder_shared_rings(&ordered, &union);
        self.ensure_native_creations_shared(&ordered);
    }

    /// Outside-adoption over the shared union: binds missing pairs and
    /// allocates genuinely new ids once at union-order position on every
    /// ring (spare stays last). Natives unmapped on a blocked output (an
    /// outstanding creation faces fresh candidates there) are skipped
    /// everywhere: hold, no guessing, no partial adoption of a race.
    fn adopt_native_shared_union(
        &mut self,
        ordered: &[String],
        union: &[String],
        blocked: &BTreeSet<String>,
    ) {
        let first = ordered.first().cloned().unwrap_or_default();
        let out = OutputId(first.clone());
        for (index, native) in union.iter().enumerate() {
            // A race on any blocked output poisons the whole native: an
            // outstanding creation faces this candidate somewhere, so no
            // output adopts or pairs it until the race resolves.
            let raced = ordered.iter().any(|output| {
                blocked.contains(output)
                    && self.world.staged.observation.native.iter().any(|entry| {
                        entry.output.0 == *output && entry.native_order.iter().any(|n| n == native)
                    })
                    && self
                        .native_logical(&OutputId(output.clone()), native)
                        .is_none()
            });
            if raced {
                continue;
            }
            // Locally retired natives suppress ordinary re-adoption until
            // cleared by positive evidence (cleared before adoption above).
            // A retired pair on any observing output suppresses the whole
            // native so the unified ring never partially adopts a race.
            let retired = ordered.iter().any(|output| {
                self.is_locally_retired(output, native)
                    && self.world.staged.observation.native.iter().any(|entry| {
                        entry.output.0 == *output && entry.native_order.iter().any(|n| n == native)
                    })
            });
            if retired {
                continue;
            }
            let at = union[..index]
                .iter()
                .filter(|predecessor| {
                    self.world
                        .settlement
                        .native_map
                        .iter()
                        .any(|((_, bound), _)| bound == *predecessor)
                })
                .count();
            if let Some(existing) = self
                .world
                .settlement
                .native_map
                .iter()
                .find(|((_, bound), _)| bound == native)
                .map(|(_, id)| id.clone())
            {
                for output in ordered {
                    let observed = self.world.staged.observation.native.iter().any(|entry| {
                        entry.output.0 == *output && entry.native_order.iter().any(|n| n == native)
                    });
                    if observed
                        && !blocked.contains(output)
                        && !self.is_locally_retired(output, native)
                        && self
                            .native_logical(&OutputId(output.clone()), native)
                            .is_none()
                    {
                        self.world
                            .settlement
                            .native_map
                            .insert((output.clone(), native.clone()), existing.clone());
                    }
                }
                for output in ordered {
                    let tail_unbound = self
                        .world
                        .workspace
                        .mapping
                        .get(output)
                        .and_then(|ring| ring.last())
                        .is_some_and(|tail| tail != &existing && !self.is_native_bound(tail));
                    let ring = self
                        .world
                        .workspace
                        .mapping
                        .entry(output.clone())
                        .or_default();
                    if !ring.iter().any(|kept| kept == &existing) {
                        let at = at.min(ring.len());
                        if tail_unbound && at >= ring.len() && !ring.is_empty() {
                            let back = ring.len() - 1;
                            ring.insert(back, existing.clone());
                        } else {
                            ring.insert(at, existing.clone());
                        }
                    }
                }
                continue;
            }
            let Some(id) = self.create_trailing_workspace(&out, self.connection.default_tiled())
            else {
                break;
            };
            if let Some(ring) = self.world.workspace.mapping.get_mut(&first)
                && ring.last().is_some_and(|tail| tail == &id)
            {
                ring.pop();
            }
            for output in ordered {
                let observed = self.world.staged.observation.native.iter().any(|entry| {
                    entry.output.0 == *output && entry.native_order.iter().any(|n| n == native)
                });
                if observed {
                    self.world
                        .settlement
                        .native_map
                        .insert((output.clone(), native.clone()), id.clone());
                }
                let tail_unbound = self
                    .world
                    .workspace
                    .mapping
                    .get(output)
                    .and_then(|ring| ring.last())
                    .is_some_and(|tail| tail != &id && !self.is_native_bound(tail));
                let ring = self
                    .world
                    .workspace
                    .mapping
                    .entry(output.clone())
                    .or_default();
                if !ring.iter().any(|kept| kept == &id) {
                    let at = at.min(ring.len());
                    if tail_unbound && at >= ring.len() && !ring.is_empty() {
                        let back = ring.len() - 1;
                        ring.insert(back, id.clone());
                    } else {
                        ring.insert(at, id.clone());
                    }
                }
            }
        }
    }

    /// Normalize shared rings so globally bound rows follow the union
    /// order; unbound rows keep their existing relative order after the
    /// bound prefix. Rings stay coherent across outputs while host
    /// reorders propagate instead of sticking at insertion positions.
    fn reorder_shared_rings(&mut self, ordered: &[String], union: &[String]) {
        let mut bound_in_union: Vec<String> = Vec::new();
        let mut seen = BTreeSet::new();
        for native in union {
            let Some(logical) = self
                .world
                .settlement
                .native_map
                .iter()
                .find(|((_, bound), _)| bound == native)
                .map(|(_, id)| id.clone())
            else {
                continue;
            };
            if seen.insert(logical.clone()) {
                bound_in_union.push(logical);
            }
        }
        if bound_in_union.is_empty() {
            return;
        }
        for output in ordered {
            let Some(ring) = self.world.workspace.mapping.get(output).cloned() else {
                continue;
            };
            if !bound_in_union
                .iter()
                .all(|id| ring.iter().any(|kept| kept == id))
            {
                continue;
            }
            let bound_set: BTreeSet<&str> = bound_in_union.iter().map(String::as_str).collect();
            let mut next: Vec<String> = bound_in_union.clone();
            for id in &ring {
                if !bound_set.contains(id.as_str()) {
                    next.push(id.clone());
                }
            }
            if next != ring {
                self.world.workspace.mapping.insert(output.clone(), next);
            }
        }
    }
}
