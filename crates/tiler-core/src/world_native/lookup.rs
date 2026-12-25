use crate::world_transaction::WorldTransaction;
use std::collections::BTreeSet;

use crate::directional::OutputId;
use crate::world_report::WindowFact;

use super::shared_order_conflict;

impl WorldTransaction<'_> {
    /// Logical id bound to one `(output, native id)` pair, if any.
    pub(crate) fn native_logical(&self, output: &OutputId, native_id: &str) -> Option<String> {
        if self.connection.shared_roster_slots() {
            return self.settled_slot_logical(output, native_id);
        }
        self.world
            .settlement
            .native_map
            .get(&(output.0.clone(), native_id.to_owned()))
            .cloned()
    }

    /// Publish-time native binding for one workspace row: the native id
    /// observed for `(output, logical)` pair, else `None` (trailing spare,
    /// native-free row, or a logical present on an output that never
    /// observed its native id, e.g. after migration or shared mirroring).
    /// Only the exact observed pair publishes; never fabricated from
    /// another output's observation.
    pub(crate) fn native_binding_for(&self, output: &str, logical: &str) -> Option<String> {
        if self.connection.shared_roster_slots() {
            return self.settled_slot_binding(output, logical);
        }
        self.world
            .settlement
            .native_map
            .iter()
            .find(|((out, _), id)| out == output && id.as_str() == logical)
            .map(|((_, native), _)| native.clone())
    }

    /// Whether one logical id is native-bound on any output (retained
    /// against trailing-lifecycle removal even when empty, except via the
    /// locally-retired path which prunes the ring while the native
    /// survives elsewhere).
    pub(crate) fn is_native_bound(&self, logical: &str) -> bool {
        if self.connection.shared_roster_slots() {
            return self.is_shared_slot_bound(logical);
        }
        self.world
            .settlement
            .native_map
            .values()
            .any(|id| id == logical)
    }

    /// Whether one `(output, native)` pair is locally retired: its logical
    /// row was pruned while the native desktop survives. Ordinary outside
    /// adoption suppresses these pairs; positive output-local evidence
    /// clears them for fresh adoption.
    pub(crate) fn is_locally_retired(&self, output: &str, native: &str) -> bool {
        self.world
            .settlement
            .retired_natives
            .contains_key(&(output.to_owned(), native.to_owned()))
    }

    /// Whether one native desktop is still live-bound on another live
    /// output: a `(sibling, native)` pair exists in the binding map and the
    /// sibling output is still staged. Output-local retirement fences its
    /// tombstone intent while this holds (see `plan_workspaces`); the
    /// sibling's live binding keeps the desktop alive. Pure read of
    /// native_map over live outputs; no ring, binding, or wire change.
    pub(crate) fn native_bound_elsewhere(&self, output: &str, native: &str) -> bool {
        self.world
            .settlement
            .native_map
            .iter()
            .any(|((sibling, bound), _)| {
                sibling != output
                    && bound == native
                    && self
                        .world
                        .staged
                        .screens
                        .iter()
                        .any(|screen| screen.output.0 == *sibling)
            })
    }

    /// Whether the native desktop's occupancy is KNOWN on every observing
    /// live output (complete list, present row, exact coverage, `Some`
    /// count). Unknown (`None`, missing, incomplete) fails closed: bound
    /// logical rows are retained, never locally retired. This preserves
    /// settled host behavior under unknown occupancy while allowing real
    /// pipeline prune when counts prove empty or occupied.
    pub(crate) fn native_occupancy_known(&self, native: &str) -> bool {
        let mut live: Vec<String> = self
            .world
            .staged
            .screens
            .iter()
            .map(|screen| screen.output.0.clone())
            .collect();
        live.sort();
        if live.is_empty() || !self.world.staged.observation.inventory_complete {
            return false;
        }
        let mut observed = false;
        for output in &live {
            if !self.native_list_complete(output) {
                return false;
            }
            let Some(entry) = self
                .world
                .staged
                .observation
                .native
                .iter()
                .find(|entry| entry.output.0 == *output)
            else {
                return false;
            };
            if entry.occupancy.len() != entry.native_order.len() {
                return false;
            }
            if !entry.native_order.iter().any(|id| id == native) {
                continue;
            }
            observed = true;
            match entry.occupancy.iter().find(|row| row.native == native) {
                Some(row) if row.count.is_some() => {}
                _ => return false,
            }
        }
        observed
    }

    /// Clear retired markers by positive output-local evidence and by
    /// native deletion. Runs before adoption in native intake (same
    /// report): current-native equality or observed window presence for
    /// `(output, native)` clears it so ordinary adoption mints a fresh
    /// logical id; a native vanished from its output's complete order
    /// clears it as deleted. Only the output's own current-native surface
    /// and its own window facts count: the producer repeats global
    /// occupant counts on every output, so a repeated occupancy count is
    /// never positive output-local evidence. Shared mode clears globally:
    /// evidence on any output clears every retired pair naming that native
    /// so the unified ring re-adopts coherently. Pure marker mutation; no
    /// ring, binding, or wire change.
    pub(crate) fn clear_retired_by_evidence(&mut self) {
        if !self.connection.host_owned_workspace_domains()
            || self.world.settlement.retired_natives.is_empty()
        {
            return;
        }
        let shared = self.connection.workspace_mode_setting()
            == crate::workspace_scope::WorkspaceMode::Shared;
        // Native deletion: vanished from its output's complete order.
        // Partial or absent rows never clear (unknown, never deletion).
        let mut vanished: Vec<(String, String)> = Vec::new();
        for (output, native) in self.world.settlement.retired_natives.keys() {
            let order = self
                .world
                .staged
                .observation
                .native
                .iter()
                .find(|entry| entry.output.0 == *output)
                .map(|entry| entry.native_order.clone());
            let Some(order) = order else { continue };
            if !self.native_list_complete(output) {
                continue;
            }
            if !order.iter().any(|id| id == native) {
                vanished.push((output.clone(), native.clone()));
            }
        }
        for entry in vanished {
            self.world.settlement.retired_natives.remove(&entry);
        }
        if self.world.settlement.retired_natives.is_empty() {
            return;
        }
        // Positive output-local evidence: current-native selection or an
        // observed window fact naming the native on that same output.
        // Occupancy counts never clear: they repeat global totals.
        let mut clear: BTreeSet<(String, String)> = BTreeSet::new();
        for entry in &self.world.staged.observation.native {
            let output = entry.output.0.clone();
            if let Some(current) = entry.current_native.as_deref() {
                let key = (output.clone(), current.to_owned());
                if self.world.settlement.retired_natives.contains_key(&key) {
                    clear.insert(key);
                }
            }
        }
        for fact in self.world.staged.facts.values() {
            let Some(native) = fact.native_workspace.as_deref() else {
                continue;
            };
            let Some(output) = fact.output.as_ref() else {
                continue;
            };
            let key = (output.0.clone(), native.to_owned());
            if self.world.settlement.retired_natives.contains_key(&key) {
                clear.insert(key);
            }
        }
        if shared {
            // Shared unified ring: evidence for a native anywhere clears
            // every retired pair naming it.
            let natives: BTreeSet<String> =
                clear.iter().map(|(_, native)| native.clone()).collect();
            for ((output, native), _) in self.world.settlement.retired_natives.clone() {
                if natives.contains(&native) {
                    clear.insert((output, native));
                }
            }
        }
        for entry in clear {
            self.world.settlement.retired_natives.remove(&entry);
        }
    }

    /// Whether native evidence is authoritative: the capability is on.
    /// Host-owned mode is native-only: the core derives
    /// every logical receipt from per-window `native_workspace` plus the
    /// per-output `native[]` order/current, and never reads the adapter
    /// logical receipt (`observed_workspace`) on any output. Tiler-owned
    /// Windows never sets the capability and keeps the logical route
    /// unchanged.
    /// Capability-named note: native-only evidence, core-derived receipts.
    pub(crate) fn native_authoritative(&self) -> bool {
        self.connection.host_owned_workspace_domains()
    }

    /// Effective logical receipt for one fact: the native-derived logical
    /// id when the capability is on (native-only, the adapter logical
    /// receipt is never consulted), else `None` (native-free: no logical
    /// receipt vocabulary exists, unknown never collapses into the view).
    ///
    /// Host-owned rules (native-only; unknown/unmapped holds, never invent
    /// or collapse):
    /// - `native_workspace: Value(nid)` mapped to `L` yields `Some(L)`, but
    ///   only when the output's native list reads complete (complete screen
    ///   plus complete inventory). During inventory or per-screen gaps the
    ///   mapping may be stale, so even a mapped id yields `None`: callers
    ///   keep retained homing; write authority for that scope is fenced at
    ///   publish, it is not held by returning `None` here.
    /// - `Omitted`/`Null`/`Value("")` or unmapped native yields `None`: unknown membership never
    ///   collapses into the current view and never proves arrival. Callers
    ///   keep retained homing; write authority for that scope is fenced at
    ///   publish, it is not held by returning `None` here.
    ///
    /// Capability-named note: no fallback dual receipt route for host-owned.
    pub(crate) fn effective_logical_receipt(&self, fact: &WindowFact) -> Option<String> {
        if !self.connection.host_owned_workspace_domains() {
            return None;
        }
        let output = fact.output.as_ref()?;
        if !self.native_list_complete(&output.0) {
            return None;
        }
        if self.shared_member_intermediate(fact) {
            return None;
        }
        let native = fact.native_workspace.as_deref()?;
        self.native_logical(output, native)
    }

    /// Whether the fresh shared projection is order-ambiguous: the report
    /// carries a complete snapshot, no binding exists yet, and the
    /// first-appearance union across sorted outputs would reverse some
    /// output's reported native order. Identical lists and disjoint lists
    /// are consistent. While ambiguous the core adopts nothing (no merge
    /// policy selected) and holds the affected rows through the existing
    /// fences instead.
    pub(crate) fn native_order_conflict(&self) -> bool {
        self.connection.host_owned_workspace_domains()
            && self.world.staged.observation.inventory_complete
            && self.connection.workspace_mode_setting()
                == crate::workspace_scope::WorkspaceMode::Shared
            && self.world.settlement.native_map.is_empty()
            && shared_order_conflict(
                &self.world.staged.screens,
                &self.world.staged.observation.native,
            )
    }

    /// Native-derived view echo for one output: the mapped logical for
    /// `current_native` when present and known, else `None` (a `None`
    /// current surface is not an ordered desktop: retains the logical view
    /// while still using the order; unknown holds).
    /// Capability-named note: `None` current never adopts, never moves.
    pub(crate) fn native_echo_for(&self, output: &OutputId) -> Option<String> {
        if !self.connection.host_owned_workspace_domains() {
            return None;
        }
        if !self.native_list_complete(&output.0) {
            return None;
        }
        let native = self
            .world
            .staged
            .observation
            .native
            .iter()
            .find(|entry| entry.output == *output)?;
        let current = native.current_native.as_deref()?;
        if self.shared_view_intermediate(output, current) {
            return None;
        }
        let mapped = self.native_logical(output, current)?;
        if self.known_workspace(output, &mapped) {
            Some(mapped)
        } else {
            None
        }
    }

    /// Whether a view/migration flight owns one output's selection.
    /// Idle echo adoption skips these; `settle_views_pre` reconciles them.
    pub(crate) fn view_flight_owns(&self, output: &str) -> bool {
        self.world.settlement.retained.iter().any(|retained| {
            retained.target.target_output.0 == output
                && matches!(
                    retained.target.kind,
                    crate::world_report::TransferKind::View
                        | crate::world_report::TransferKind::Migration
                )
        })
    }

    /// The workspace an output showed immediately before `departed`,
    /// for return-time restoration: when a policy view flight to
    /// `departed` is still unproved (no echo has settled it yet, as
    /// on a rapid disconnect/return), the observed baseline still
    /// names that pre-switch workspace and wins over the older
    /// observed previous; otherwise the observed previous stands.
    /// The candidate must still be ringed on this output.
    pub(crate) fn history_restore_candidate(&self, output: &str, departed: &str) -> Option<String> {
        let ring = self.world.workspace.mapping.get(output)?;
        let flight_to_departed = self.world.settlement.retained.iter().any(|retained| {
            matches!(
                retained.target.kind,
                crate::world_report::TransferKind::View
            ) && retained.target.target_output.0 == output
                && retained.target.target_workspace == departed
        });
        if flight_to_departed
            && let Some(baseline) = self.world.workspace.history.baseline(output)
            && baseline != departed
            && ring.contains(&baseline)
        {
            return Some(baseline);
        }
        self.world
            .workspace
            .history
            .previous(output)
            .filter(|previous| ring.contains(previous))
    }

    /// Fallback when the retained view left the ring: the known native
    /// echo if it names a ringed logical and no flight owns the output,
    /// else the pre-departure workspace from
    /// [`Self::history_restore_candidate`] when the departed view
    /// still lives on another output (a reclaim on return), else the
    /// ring head. Deletion and prune leave the
    /// departed id in no ring and keep the head fallback. Without an
    /// owning flight, the head path needs an unknown echo (legacy
    /// behavior); a known echo matches the shown view. Shared mode
    /// keeps the ring head.
    pub(crate) fn preferred_view_fallback(&self, output: &str) -> Option<String> {
        if self.connection.workspace_mode_setting() == crate::workspace_scope::WorkspaceMode::Shared
        {
            return self
                .world
                .workspace
                .mapping
                .get(output)
                .and_then(|ring| ring.first().cloned());
        }
        if !self.view_flight_owns(output) {
            let out = OutputId(output.to_owned());
            if !self.predecessor_shadows_idle_view(&out)
                && let Some(echo) = self.native_echo_for(&out)
            {
                return Some(echo);
            }
        }
        if let Some(departed) = self.world.workspace.views.get(output).cloned()
            && self
                .world
                .workspace
                .mapping
                .iter()
                .any(|(other, ring)| other != output && ring.contains(&departed))
            && let Some(previous) = self.history_restore_candidate(output, &departed)
        {
            return Some(previous);
        }
        self.world
            .workspace
            .mapping
            .get(output)
            .and_then(|ring| ring.first().cloned())
    }

    /// Sole bootstrap mint on a returning handle's ring, if any: the
    /// per-output bootstrap mints a fresh trailing workspace (shown at
    /// once) for a handle whose ring was removed at displacement,
    /// before the reclaim pushes its owned units. That sole row is a
    /// trailing spare, not a returning unit; left at the head it
    /// survives view sanity as the shown workspace ahead of every
    /// owned unit when no policy flight supersedes it (gone
    /// disconnect-time active workspace). Shared-roster-slots hosts
    /// keep their settlement-owned mint untouched.
    pub(crate) fn return_bootstrap_mint(
        &self,
        live_handle: &str,
        owned: &[String],
    ) -> Option<String> {
        if owned.is_empty() || self.connection.shared_roster_slots() {
            return None;
        }
        let slot = self.world.workspace.mapping.get(live_handle)?;
        if slot.len() != 1 || owned.contains(&slot[0]) {
            return None;
        }
        let sole = slot[0].clone();
        let homed = self
            .world
            .workspace
            .members
            .values()
            .any(|state| state.home.output.0 == live_handle && state.home.workspace.0 == sole)
            || self
                .world
                .staged
                .homing
                .values()
                .any(|key| key.output.0 == live_handle && key.workspace.0 == sole);
        (!homed).then_some(sole)
    }

    /// Drop return bootstrap mints from their rings at view sanity,
    /// before trailing lifecycle: policy flights this report already
    /// minted against the mint as departing view, and keeping the
    /// spare would demote the owned trailing spare to dissolvable
    /// padding. A mint still shown (no flight superseded it) loses
    /// its view too, so sanity falls back to the returning ring's
    /// first unit.
    pub(crate) fn drop_return_bootstrap_mints(&mut self, mints: &[(String, String)]) {
        for (output, mint) in mints {
            if let Some(ring) = self.world.workspace.mapping.get_mut(output) {
                ring.retain(|id| id != mint);
            }
            if self.world.workspace.views.get(output) == Some(mint) {
                self.world.workspace.views.remove(output);
            }
        }
    }

    /// Returning-display active view: a returning display shows the
    /// workspace it showed when unplugged, unless the focused policy
    /// owns its view (the workspace holding the focused window wins,
    /// whether or not a flight was minted) or a command view flight
    /// in this report already targets the output. The remembered
    /// workspace was collected at matched return only when still
    /// among the origin's owned units, so a gone or rider active
    /// view falls through to the ordinary view-sanity fallback
    /// instead.
    pub(crate) fn apply_return_active_views(
        &mut self,
        fresh_active_views: Vec<(crate::directional::OutputId, String)>,
        focused_hit_outputs: &[crate::directional::OutputId],
        epoch: u64,
    ) {
        for (index, (output, workspace)) in fresh_active_views.into_iter().enumerate() {
            if focused_hit_outputs.contains(&output) {
                continue;
            }
            // A command selection dispatched in this report owns
            // the output's view. (A retained View flight from an
            // earlier report must not block the mint: the policy
            // retention supersedes it, exactly like the focused
            // pass.)
            let command_owns = self
                .scratch
                .pending_selection
                .as_ref()
                .is_some_and(|pending| pending.affected_outputs.contains(&output));
            if command_owns {
                continue;
            }
            if self.effective_view(&output).as_deref() != Some(workspace.as_str()) {
                let operation_id = format!("op-dpv-{epoch}-a{index}");
                self.retain_policy_view(&output, &workspace, operation_id.clone());
                self.scratch.return_policy_view_ops.push(operation_id);
            }
        }
    }

    // Idle adoption runs before the view settlement pass. A fresh exact
    // receipt already owns this observation even before it is retained.
    fn predecessor_shadows_idle_view(&self, output: &OutputId) -> bool {
        let settlement = &self.world.settlement;
        let attempts = &self.world.staged.observation.property_attempts;
        settlement
            .view_predecessors
            .get(output)
            .is_some_and(|entries| {
                entries.iter().any(|entry| {
                    entry.attempt.is_some()
                        || attempts
                            .iter()
                            .any(|attempt| entry.matches(output, attempt))
                })
            })
    }

    /// Idle adoption: an idle output's coherent physical current is observed
    /// into the retained view when no flight owns the output. Separate view:
    /// a native current naming a ringed logical, or a detached current whose
    /// members name one unique retained home logical. Shared: only when
    /// every live output coherently reads the same known logical (merge).
    /// Observation only: no transfer, no reassertion, no deletion.
    /// Unknown/incomplete/ambiguous evidence adopts nothing. Existing holds
    /// gate writes/deletion, not the observed idle view, so adoption stays
    /// ungated on the gesture barrier.
    pub(super) fn adopt_idle_native_echoes(&mut self) {
        if !self.connection.host_owned_workspace_domains() {
            return;
        }
        if !self.world.staged.observation.inventory_complete {
            return;
        }
        let outputs: Vec<String> = self
            .world
            .staged
            .screens
            .iter()
            .map(|screen| screen.output.0.clone())
            .collect();
        if self.connection.workspace_mode_setting() == crate::workspace_scope::WorkspaceMode::Shared
        {
            self.adopt_idle_shared_logical(&outputs);
            return;
        }
        for output in &outputs {
            if self.view_flight_owns(output) {
                continue;
            }
            let out = OutputId(output.clone());
            if self.predecessor_shadows_idle_view(&out) {
                continue;
            }
            let Some(current) = self.physical_current_ref(&out) else {
                continue;
            };
            // A follow owns its frozen view obligation, even after its
            // Window transfer retires. Its unchanged departing echo isn't
            // an idle switch; a different physical view remains newer input.
            if self
                .world
                .settlement
                .retained_selection
                .values()
                .any(|binding| {
                    binding.view_targets.get(&out).is_some_and(|target| {
                        target.is_pending()
                            && target.follow_departing_view.as_ref() == Some(&current)
                            && self.world.workspace.views.get(output)
                                == Some(&target.home.workspace.0)
                    })
                })
            {
                continue;
            }
            let candidate = match current {
                crate::world_report::ViewRef::Native { workspace, .. } => {
                    self.native_logical(&out, workspace.as_str())
                }
                crate::world_report::ViewRef::Detached(surface) => {
                    self.unique_detached_member_home(&surface)
                }
            };
            let Some(candidate) = candidate else {
                continue;
            };
            if !self.known_workspace(&out, &candidate) {
                continue;
            }
            if self.world.workspace.views.get(output) == Some(&candidate) {
                continue;
            }
            self.world
                .workspace
                .views
                .insert(output.clone(), candidate.clone());
            let ring = self
                .world
                .workspace
                .mapping
                .get(output)
                .cloned()
                .unwrap_or_default();
            self.world
                .workspace
                .history
                .observe(output, &candidate, &ring);
            // Idle adoption is proved external selection (no flight owns
            // the output, coherent inventory): discard any unconfirmed
            // logical toggle and reconcile it from the observed pair the
            // adoption just recorded, before the next command resolves.
            self.world
                .workspace
                .history
                .reconcile_logical_from_observed(output, &ring);
        }
    }

    /// Unique retained home logical among the live members grounded on one
    /// detached surface at the same output. Members without a retained
    /// home or homed on another output are skipped; zero or several
    /// distinct homes yield `None` (never a guess).
    pub(crate) fn unique_detached_member_home(
        &self,
        surface: &crate::world_report::DetachedRef,
    ) -> Option<String> {
        let mut found: Option<String> = None;
        for (window, fact) in &self.world.staged.facts {
            if fact.detached_surface.as_ref() != Some(surface) {
                continue;
            }
            if self.world.staged.observation.closed.contains(window) {
                continue;
            }
            let Some(home) = self.core_homing(window) else {
                continue;
            };
            if home.output != surface.output {
                continue;
            }
            let workspace = home.workspace.0;
            if found
                .as_deref()
                .is_some_and(|existing| existing != workspace.as_str())
            {
                return None;
            }
            found = Some(workspace);
        }
        found
    }

    /// Shared idle adoption for a complete coherent merge: every live output
    /// reads the same logical workspace from the native arm, no flight owns
    /// any live output, and that logical is ringed. Detached or divergent
    /// readbacks adopt nothing (per-output detached ownership needs a
    /// standalone selection).
    fn adopt_idle_shared_logical(&mut self, outputs: &[String]) {
        if outputs.is_empty() {
            return;
        }
        let mut common: Option<String> = None;
        for output in outputs {
            if self.view_flight_owns(output) {
                return;
            }
            if !self.native_list_complete(output) {
                return;
            }
            let out = OutputId(output.clone());
            if self.predecessor_shadows_idle_view(&out) {
                return;
            }
            let Some(crate::world_report::ViewRef::Native { workspace, .. }) =
                self.physical_current_ref(&out)
            else {
                return;
            };
            let Some(logical) = self.native_logical(&out, workspace.as_str()) else {
                return;
            };
            match &common {
                None => common = Some(logical),
                Some(expected) if *expected == logical => {}
                Some(_) => return,
            }
        }
        let Some(candidate) = common else {
            return;
        };
        let ring = self
            .world
            .workspace
            .mapping
            .get(&outputs[0])
            .cloned()
            .unwrap_or_default();
        if !ring.iter().any(|id| id == &candidate) {
            return;
        }
        let mut changed = false;
        for output in outputs {
            if self.world.workspace.views.get(output) != Some(&candidate) {
                self.world
                    .workspace
                    .views
                    .insert(output.clone(), candidate.clone());
                changed = true;
            }
        }
        if changed {
            self.world
                .workspace
                .history
                .observe_shared(&ring, &candidate);
            // Canonical proved external selection: reconcile the one
            // shared logical toggle from observed history, once.
            self.world
                .workspace
                .history
                .reconcile_shared_logical_from_observed(&ring);
        }
    }

    /// Whether any staged held row (native or attempt) names this output, so
    /// its physical view evidence is incomplete and never a fresh read.
    fn output_view_held(&self, output: &OutputId) -> bool {
        if self
            .world
            .staged
            .held_native
            .iter()
            .any(|row| &row.output == output)
        {
            return true;
        }
        self.world.staged.held_attempts.iter().any(|row| {
            row.diagnostic
                .as_ref()
                .is_some_and(|diagnostic| match &diagnostic.scope {
                    crate::world_report::AuthorityScope::Output(scope) => scope == output,
                    crate::world_report::AuthorityScope::Workspace { output: scope, .. } => {
                        scope == output
                    }
                })
        })
    }

    /// Fresh coherent physical view reading for one output: host-owned
    /// capability, complete native/screen inventory, no held native or
    /// attempt row naming the output, and the staged native row's current
    /// read known. `Some(Detached)` when the detached surface is current,
    /// `Some(Native)` when a readable native workspace id is current, and
    /// `None` for a read gap, unknown, or conflicting reading (never a
    /// guess, never a Desktop fallback).
    pub(crate) fn physical_current_ref(
        &self,
        output: &OutputId,
    ) -> Option<crate::world_report::ViewRef> {
        if !self.native_list_complete(&output.0) {
            return None;
        }
        if self.output_view_held(output) {
            return None;
        }
        let row = self
            .world
            .staged
            .observation
            .native
            .iter()
            .find(|entry| entry.output == *output)?;
        if !row.current_known {
            return None;
        }
        let Some(current) = row.current_native.as_deref() else {
            return row.detached_current.as_ref().and_then(|surface| {
                (&surface.output == output)
                    .then(|| crate::world_report::ViewRef::Detached(surface.clone()))
            });
        };
        if self.shared_view_intermediate(output, current) {
            return None;
        }
        Some(crate::world_report::ViewRef::Native {
            output: output.clone(),
            workspace: crate::ids::NativeWorkspaceId::parse(current)?,
        })
    }

    /// Whether `output` already shows exactly the frozen detached
    /// destination: fresh coherent current reads that surface, no flight
    /// owns the output, the staged grounded fact for the intended member
    /// reports the same detached surface on this output, fullscreen, and
    /// the same output affinity. Anything unknown or conflicting is not
    /// proof.
    pub(crate) fn detached_current_proves(
        &self,
        output: &OutputId,
        destination: &crate::world_report::DetachedDestination,
    ) -> bool {
        if !self.native_list_complete(&output.0) {
            return false;
        }
        if !matches!(
            &self.physical_current_ref(output),
            Some(crate::world_report::ViewRef::Detached(current))
                if current == &destination.surface
        ) {
            return false;
        }
        let Some(fact) = self.world.staged.facts.get(&destination.member) else {
            return false;
        };
        if fact.output.as_ref() != Some(output) || fact.fullscreen != Some(true) {
            return false;
        }
        fact.detached_surface.as_ref() == Some(&destination.surface)
    }

    /// Logical workspace named by a retained last view: the native desktop
    /// translated through the current map. A detached surface names no
    /// logical workspace; an unmapped native read is unknown.
    pub(crate) fn last_view_logical(&self, output: &OutputId) -> Option<String> {
        match self.world.settlement.last_views.get(output) {
            Some(crate::world_report::ViewRef::Native { workspace, .. }) => {
                self.native_logical(output, workspace.as_str())
            }
            Some(crate::world_report::ViewRef::Detached(_)) | None => None,
        }
    }

    /// Stage-only native last-view retention: the host-owned branch of
    /// `finish` proof retention over staged screens only (no source
    /// report read). Unknown proof removes; an unresolved correlated
    /// predecessor preserves the prior baseline until it or the latest
    /// View settles. Native-free outputs retain no last views: their
    /// views ride the frozen selection binding, never echo comparison.
    pub(crate) fn retain_native_last_views(&mut self) {
        for screen in &self.world.staged.screens {
            let output = &screen.output;
            if self.view_predecessors_block(output) {
                continue;
            }
            match self.physical_current_ref(output) {
                Some(current) => {
                    self.world
                        .settlement
                        .last_views
                        .insert(output.clone(), current);
                }
                None => {
                    self.world.settlement.last_views.remove(output);
                }
            }
        }
    }

    /// Whether a complete native list is available for one output: the
    /// capability is on, the staged inventory is complete, and the staged
    /// screen is complete. Partial observations never create mappings.
    pub(crate) fn native_list_complete(&self, output: &str) -> bool {
        self.connection.host_owned_workspace_domains()
            && self.world.staged.observation.inventory_complete
            && self
                .world
                .staged
                .screens
                .iter()
                .find(|screen| screen.output.0 == output)
                .is_some_and(|screen| screen.complete)
    }

    /// Shared native roster fast path: every live output shares one
    /// identical native list. Returns that common order when the
    /// `shared_native_roster` capability is on, the inventory is
    /// complete, every live screen is complete, no held screens linger,
    /// and every live output's native order is nonempty and exactly
    /// equal. Anything else yields `None`: divergent readbacks (active
    /// but unordered) must hold via `shared_roster_divergent`, never
    /// falling back to independent per-output behavior; truly inactive
    /// setups fall back. Unknown fails closed.
    pub(crate) fn shared_identical_roster_order(&self) -> Option<Vec<String>> {
        if !self.connection.shared_native_roster() {
            return None;
        }
        if !self.world.staged.observation.inventory_complete {
            return None;
        }
        if !self.world.staged.held_screens.is_empty() {
            return None;
        }
        let mut live: Vec<String> = self
            .world
            .staged
            .screens
            .iter()
            .map(|screen| screen.output.0.clone())
            .collect();
        live.sort();
        if live.is_empty() {
            return None;
        }
        if live.iter().any(|output| !self.native_list_complete(output)) {
            return None;
        }
        let mut first: Option<Vec<String>> = None;
        for output in &live {
            let order = self
                .world
                .staged
                .observation
                .native
                .iter()
                .find(|entry| entry.output.0 == *output)
                .map(|entry| entry.native_order.clone())?;
            if order.is_empty() {
                return None;
            }
            match &first {
                None => first = Some(order),
                Some(expected) if *expected == order => {}
                _ => return None,
            }
        }
        first
    }

    /// Sorted live outputs for shared-roster coordination.
    pub(crate) fn shared_roster_live_sorted(&self) -> Vec<String> {
        let mut live: Vec<String> = self
            .world
            .staged
            .screens
            .iter()
            .map(|screen| screen.output.0.clone())
            .collect();
        live.sort();
        live
    }

    /// Shared roster active: the capability is on with a complete
    /// inventory, no held screens, at least one live output, and every
    /// live screen complete. True for both identical and divergent
    /// (split/partial) readbacks; identical adds exact native-order
    /// equality on top.
    pub(crate) fn shared_roster_active(&self) -> bool {
        if !self.connection.shared_native_roster() {
            return false;
        }
        if !self.world.staged.observation.inventory_complete {
            return false;
        }
        if !self.world.staged.held_screens.is_empty() {
            return false;
        }
        let live = self.shared_roster_live_sorted();
        if live.is_empty() {
            return false;
        }
        live.iter().all(|output| {
            self.world
                .staged
                .screens
                .iter()
                .find(|screen| screen.output.0 == *output)
                .is_some_and(|screen| screen.complete)
        })
    }

    /// GN4: whether the trailing path on `output` needs backing the host
    /// never observed. True only under a native dynamic roster when the
    /// resolved trailing selection is
    /// [`crate::workspace_scope::TrailingSelection::Create`] (the ring's
    /// last row is occupied or the ring is empty: minting would invent a
    /// row) or a `Reuse` whose target has no native binding on this
    /// output (the non-shared bootstrap fallback singleton minted on an
    /// incomplete/empty initial report is reusable-shaped but unbacked).
    /// A static primary-only secondary never qualifies: its
    /// view-output-unknown / send-target refusal keeps precedence at the
    /// call site. Shared with trailing selection resolution, dispatch,
    /// and numbered sends so preview and execution cannot disagree.
    pub(crate) fn native_dynamic_trailing_unbacked(
        &self,
        ring: &[String],
        occupied: &BTreeSet<String>,
        output: &str,
    ) -> bool {
        if !self.connection.native_dynamic_roster() || self.primary_only_static_output(output) {
            return false;
        }
        match crate::workspace_scope::resolve_trailing(ring, occupied) {
            crate::workspace_scope::TrailingSelection::Create => true,
            crate::workspace_scope::TrailingSelection::Reuse(workspace) => {
                self.native_binding_for(output, &workspace).is_none()
            }
        }
    }

    /// Shared roster divergent: active but without one identical native
    /// order (split async readbacks, partial rows, or genuinely different
    /// rosters). Callers must fail closed here: never fall back to the
    /// independent per-output identity pruning or duplicate spare mints
    /// that the identical fast path was built to replace.
    pub(crate) fn shared_roster_divergent(&self) -> bool {
        self.shared_roster_active() && self.shared_identical_roster_order().is_none()
    }
}
