use crate::world_transaction::WorldTransaction;
use std::collections::{BTreeMap, BTreeSet};

use crate::directional::OutputId;

impl WorldTransaction<'_> {
    /// Exact-correlated raw creation attempt for one retained op (op plus
    /// logical plus output; forged rows read as absent). Reads the staged
    /// raw creation lane; first-raw latching stays with the caller.
    fn creation_attempt_for(
        &self,
        operation_id: &str,
        logical: &str,
        output: &OutputId,
    ) -> Option<crate::world_report::NativeCreationAttempt> {
        self.world
            .staged
            .observation
            .creation_attempts
            .iter()
            .find(|attempt| {
                attempt.operation_id == operation_id
                    && attempt.logical_workspace == logical
                    && attempt.target_output == *output
            })
            .cloned()
    }

    /// Unmapped native ids for one output in staged order.
    fn unmapped_natives(&self, output: &str) -> Vec<String> {
        let out = OutputId(output.to_owned());
        self.world
            .staged
            .observation
            .native
            .iter()
            .find(|entry| entry.output.0 == output)
            .map(|entry| entry.native_order.clone())
            .unwrap_or_default()
            .into_iter()
            .filter(|native| self.native_logical(&out, native).is_none())
            .collect()
    }

    /// Whether a logical workspace on `output` needs a native backing
    /// desktop: unbound and effectively needed. Needed means viewed (the
    /// retained core view, e.g. a fresh trailing selection or a migrated
    /// target), targeted by a retained transfer or view flight (e.g. an
    /// occupied spare committed by a send), the trailing empty spare
    /// itself (every output's trailing logical spare immediately requests
    /// native backing so the pager shows it), or effectively occupied: a
    /// retained member homed here that is neither explicitly closed nor
    /// proven homed elsewhere by the staged observation (a vanished
    /// desktop's departed member does not justify a recreation). A
    /// vanished desktop's emptied logical is lifecycle removal, never a
    /// recreation.
    fn logical_needs_backing(&self, output: &str, logical: &str) -> bool {
        if self.primary_only_static_output(output) {
            return false;
        }
        if self.native_binding_for(output, logical).is_some() {
            return false;
        }
        if self.effective_view(&OutputId(output.to_owned())).as_deref() == Some(logical) {
            return true;
        }
        if self.world.settlement.retained.iter().any(|retained| {
            retained.target.target_output.0 == output && retained.target.target_workspace == logical
        }) {
            return true;
        }
        // Portable dynamic-workspace policy: the trailing logical spare
        // always requests backing, even when empty, unviewed, untargeted
        // and unoccupied. An occupied final row is already needed via the
        // occupancy scan below; an empty trailing spare would otherwise
        // never mint.
        if self
            .world
            .workspace
            .mapping
            .get(output)
            .and_then(|ring| ring.last())
            .is_some_and(|tail| tail == logical)
        {
            return true;
        }
        for (window, state) in &self.world.workspace.members {
            if state.home.output.0 != output || state.home.workspace.0 != logical {
                continue;
            }
            if !self.world.staged.facts.contains_key(window) {
                continue;
            }
            if self.world.staged.closes.contains(window) {
                continue;
            }
            if let Some(homed) = self.world.staged.homing.get(window)
                && (homed.output.0 != output || homed.workspace.0 != logical)
            {
                continue;
            }
            return true;
        }
        false
    }

    /// Stage the first exact raw creation attempt per retained op and
    /// latch its delivery-time validity.
    ///
    /// Runs once per report before any mode, inventory-completeness, or
    /// output-order branch: the adapter drains its pending attempt lane in
    /// the report that carries the receipt, so dropping it on an
    /// incomplete report would leave the authorization republished for a
    /// blind re-execution the adapter no longer holds. A later complete
    /// observation with no repeated receipt still settles the latched
    /// attempt.
    ///
    /// Rules, strict in the attempt's favor only when exact:
    /// - Only the first exact-correlated attempt is consumed; a changed
    ///   replay for the same op (different after-image or different
    ///   correlated id) latches ambiguity instead of overwriting the
    ///   consumed evidence.
    /// - Refused/threw, future stamp, pre-mint stamp, a stale mint-time
    ///   baseline on an uncorrelated receipt, or a correlated id that is
    ///   not new (already in `before`) latch ambiguity (no blind recreate,
    ///   never a new op). A future stamp is judged against this report's
    ///   receipt clock, the clock that was current when the attempt was
    ///   delivered; a later caught-up clock never clears that hold. A
    ///   correlated receipt's `before` may truthfully include outside
    ///   desktops that arrived after mint (never a baseline refusal); only
    ///   its named desktop settles it.
    ///
    /// The claimed order delta is validated later, against a complete
    /// nonempty readback, by [`Self::settle_native_creations`].
    ///
    /// Capability-named note: core owns consumption; one authorization per
    /// op.
    pub(super) fn stage_native_creation_attempts(&mut self) {
        let clock = self.world.staged.observation.monotonic_ms;
        for index in 0..self.world.settlement.retained_creations.len() {
            let attempt = {
                let retained = &self.world.settlement.retained_creations[index];
                self.creation_attempt_for(
                    &retained.operation_id,
                    &retained.logical_workspace,
                    &retained.target_output,
                )
            };
            if let Some(attempt) = attempt {
                let slot = &mut self.world.settlement.retained_creations[index];
                match slot.pending.as_ref() {
                    None => slot.pending = Some(attempt),
                    Some(staged) if *staged == attempt => {}
                    Some(_) => slot.ambiguous = true,
                }
            }
            let retained = &self.world.settlement.retained_creations[index];
            let inconsistent = match retained.pending.as_ref() {
                None => false,
                Some(attempt) => {
                    !matches!(attempt.setter, crate::world_report::FrameSetter::Accepted)
                        || (attempt.created_native.is_none()
                            && attempt.order_before != retained.order_before)
                        || (clock != 0 && attempt.attempt_ms > clock)
                        || (retained.minted_ms != 0 && attempt.attempt_ms < retained.minted_ms)
                        || attempt.created_native.as_ref().is_some_and(|created| {
                            attempt.order_before.iter().any(|id| id == created)
                        })
                }
            };
            if inconsistent {
                self.world.settlement.retained_creations[index].ambiguous = true;
            }
        }
    }

    /// Settle retained creations for one output against the fresh readback.
    ///
    /// Returns true when the output is blocked: an outstanding creation
    /// still needs correlation against fresh candidates there, so nothing
    /// binds and nothing is adopted as outside on this output. Receipts
    /// are consumed and their delivery-time validity latched by
    /// [`Self::stage_native_creation_attempts`] before this runs; only a
    /// complete nonempty order validates and binds here. Rules, strict in
    /// the attempt's favor only when exact:
    /// - A claimed delta must equal the fresh readback; a no-delta
    ///   Accepted attempt stays pending (a later unique readback delta may
    ///   still settle it) instead of latching a permanent order mismatch.
    ///   A correlated receipt whose named desktop is not visible yet stays
    ///   pending the same way, and its after-image is never compared
    ///   against a raced readback.
    /// - A clean host-correlated receipt binds exactly its named desktop
    ///   causally at most once, even with racing outside additions. A
    ///   receipt naming a desktop already bound elsewhere, or two
    ///   outstanding operations naming the same desktop, latches ambiguity
    ///   instead of stealing or double-binding. A correlated pending never
    ///   resolves by unique delta: only its named desktop proves it.
    /// - Without a correlated id, binding needs exactly one addition in
    ///   the fresh readback for a single outstanding creation (accepted
    ///   uncorrelated inference); anything else holds with
    ///   `AmbiguousCreation`. A race of several candidates latches
    ///   permanently until a new generation or intent, never recreates.
    /// - Candidates with no attempt at all hold transiently without
    ///   adopting; absence never binds.
    ///
    /// Capability-named note: core owns binding; one authorization per op.
    pub(super) fn settle_native_creations(&mut self, output: &str) -> bool {
        if !self.native_list_complete(output) {
            return false;
        }
        let out = OutputId(output.to_owned());
        let order: Vec<String> = self
            .world
            .staged
            .observation
            .native
            .iter()
            .find(|entry| entry.output.0 == output)
            .map(|entry| entry.native_order.clone())
            .unwrap_or_default();
        if order.is_empty() {
            return false;
        }
        let pending_here: Vec<usize> = self
            .world
            .settlement
            .retained_creations
            .iter()
            .enumerate()
            .filter(|(_, retained)| retained.target_output.0 == output)
            .map(|(index, _)| index)
            .collect();
        if pending_here.is_empty() {
            return false;
        }
        // Delivery-time validity was consumed when the receipt was staged
        // ([`Self::stage_native_creation_attempts`]); only the claimed
        // order delta needs this fresh complete readback. An uncorrelated
        // attempt that claims a delta must match it exactly, and a
        // no-delta Accepted attempt stays pending (the desktop may simply
        // not be visible yet). A correlated receipt skips the after-image
        // comparison (a raced readback never invalidates causal proof):
        // only its named desktop settles it.
        for index in &pending_here {
            let inconsistent = {
                let retained = &self.world.settlement.retained_creations[*index];
                retained.pending.as_ref().is_some_and(|attempt| {
                    attempt.created_native.is_none()
                        && attempt.order_after != attempt.order_before
                        && attempt.order_after != order
                })
            };
            if inconsistent {
                self.world.settlement.retained_creations[*index].ambiguous = true;
            }
        }
        let unmapped: Vec<String> = order
            .iter()
            .filter(|native| self.native_logical(&out, native).is_none())
            .cloned()
            .collect();
        if unmapped.is_empty() {
            return false;
        }
        // Causal resolution first: a clean host-correlated receipt binds
        // exactly its named desktop at most once, even with racing outside
        // additions. A receipt naming a desktop already bound elsewhere, or
        // two outstanding operations naming the same desktop, latches
        // ambiguity instead of stealing or double-binding. A named desktop
        // that is not visible yet stays pending (never a guess).
        let mut claims: BTreeMap<String, usize> = BTreeMap::new();
        for index in &pending_here {
            let retained = &self.world.settlement.retained_creations[*index];
            if retained.ambiguous {
                continue;
            }
            if let Some(attempt) = retained.pending.as_ref()
                && let Some(created) = attempt.created_native.as_deref()
                && matches!(attempt.setter, crate::world_report::FrameSetter::Accepted)
            {
                *claims.entry(created.to_owned()).or_default() += 1;
            }
        }
        let mut bindable: Vec<(usize, String)> = Vec::new();
        for index in &pending_here {
            let (created, logical) = {
                let retained = &self.world.settlement.retained_creations[*index];
                if retained.ambiguous {
                    continue;
                }
                let Some(attempt) = retained.pending.as_ref() else {
                    continue;
                };
                let Some(created) = attempt.created_native.clone() else {
                    continue;
                };
                if !matches!(attempt.setter, crate::world_report::FrameSetter::Accepted) {
                    continue;
                }
                (created, retained.logical_workspace.clone())
            };
            let reused = self.native_logical(&out, &created).is_some()
                || claims.get(&created).is_some_and(|count| *count > 1);
            if reused {
                self.world.settlement.retained_creations[*index].ambiguous = true;
                continue;
            }
            if unmapped.iter().any(|id| id == &created)
                && self
                    .world
                    .workspace
                    .mapping
                    .get(output)
                    .is_some_and(|ring| ring.iter().any(|id| id == &logical))
            {
                bindable.push((*index, created));
            }
        }
        // Bindable receipts are unique by construction (a desktop claimed
        // twice latched above), so descending removal keeps indices valid.
        bindable.sort_by_key(|left| std::cmp::Reverse(left.0));
        for (index, created) in bindable {
            let logical = self.world.settlement.retained_creations[index]
                .logical_workspace
                .clone();
            self.bind_native_at_order(output, &created, &logical, &order);
            self.world.settlement.retained_creations.remove(index);
        }
        let pending_here: Vec<usize> = self
            .world
            .settlement
            .retained_creations
            .iter()
            .enumerate()
            .filter(|(_, retained)| retained.target_output.0 == output)
            .map(|(index, _)| index)
            .collect();
        if pending_here.is_empty() {
            return false;
        }
        let unmapped: Vec<String> = order
            .iter()
            .filter(|native| self.native_logical(&out, native).is_none())
            .cloned()
            .collect();
        if unmapped.is_empty() {
            return false;
        }
        // Fresh candidates with no attempt at all hold transiently without
        // adopting (a concurrent outside desktop must never be fabricated
        // onto the pending logical). Not latched: a later attempt may still
        // correlate a single candidate.
        if pending_here.iter().all(|index| {
            self.world.settlement.retained_creations[*index]
                .pending
                .is_none()
        }) {
            return true;
        }
        // Any latched ambiguity holds; a multi-candidate race or several
        // outstanding creations never resolve by guessing.
        if pending_here
            .iter()
            .any(|index| self.world.settlement.retained_creations[*index].ambiguous)
        {
            return true;
        }
        if pending_here.len() == 1 {
            let index = pending_here[0];
            // A correlated pending never resolves by unique delta: only its
            // named desktop proves it, and an unnamed singleton may be an
            // outside race. Hold transiently until the receipt arrives.
            if self.world.settlement.retained_creations[index]
                .pending
                .as_ref()
                .is_some_and(|attempt| attempt.created_native.is_some())
            {
                return true;
            }
            let baseline: BTreeSet<&str> = self.world.settlement.retained_creations[index]
                .order_before
                .iter()
                .map(String::as_str)
                .collect();
            let added: Vec<String> = order
                .iter()
                .filter(|id| !baseline.contains(id.as_str()))
                .cloned()
                .collect();
            if added.len() == 1 && self.native_logical(&out, &added[0]).is_none() {
                let logical = self.world.settlement.retained_creations[index]
                    .logical_workspace
                    .clone();
                if self
                    .world
                    .workspace
                    .mapping
                    .get(output)
                    .is_some_and(|ring| ring.iter().any(|id| id == &logical))
                {
                    self.bind_native_at_order(output, &added[0], &logical, &order);
                    self.world.settlement.retained_creations.remove(index);
                    return false;
                }
            }
            // Zero additions with candidates present, or several additions:
            // hold without guessing. A >1 race latches permanently (until
            // a new generation or intent); the single case stays transient.
            if added.len() != 1 {
                for index in &pending_here {
                    self.world.settlement.retained_creations[*index].ambiguous = true;
                }
            }
            return true;
        }
        for index in &pending_here {
            self.world.settlement.retained_creations[*index].ambiguous = true;
        }
        true
    }

    /// Adopt one unmapped native desktop as a fresh empty logical row at
    /// its native-order position (the outside-created rule per desktop,
    /// selected or not): mints a
    /// fresh logical id (never reusing a retired or unbound row, which
    /// would rename a vanished id), binds the pair, and inserts at the
    /// bound-predecessor position keeping the ordinary trailing spare
    /// last. A desktop missing from the reported order lands at the end
    /// by the same count. Returns the fresh logical id, or `None` when
    /// already bound or minting fails. Callers gate on the complete list
    /// and pending creations.
    pub(crate) fn adopt_single_native(&mut self, output: &str, native: &str) -> Option<String> {
        let out = OutputId(output.to_owned());
        if self.native_logical(&out, native).is_some() {
            return None;
        }
        // Locally retired natives suppress ordinary adoption; migration
        // source release clears the marker before calling so settled
        // arrival-gated adoption is preserved.
        if self.is_locally_retired(output, native) {
            return None;
        }
        let order: Vec<String> = self
            .world
            .staged
            .observation
            .native
            .iter()
            .find(|entry| entry.output.0 == output)
            .map(|entry| entry.native_order.clone())
            .unwrap_or_default();
        let predecessors = order
            .iter()
            .take_while(|id| id.as_str() != native)
            .filter(|id| self.native_logical(&out, id).is_some())
            .count();
        let id = self.create_trailing_workspace(&out, self.connection.default_tiled())?;
        self.world
            .settlement
            .native_map
            .insert((output.to_owned(), native.to_owned()), id.clone());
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
        ring.insert(at, id.clone());
        Some(id)
    }

    fn bind_native_at_order(
        &mut self,
        output: &str,
        native: &str,
        logical: &str,
        order: &[String],
    ) {
        self.world
            .settlement
            .native_map
            .insert((output.to_owned(), native.to_owned()), logical.to_owned());
        let position = order
            .iter()
            .take_while(|id| id.as_str() != native)
            .filter(|id| {
                let out = OutputId(output.to_owned());
                self.native_logical(&out, id).is_some()
            })
            .count();
        let tail_unbound = self
            .world
            .workspace
            .mapping
            .get(output)
            .and_then(|ring| ring.last())
            .is_some_and(|tail| tail != logical && !self.is_native_bound(tail));
        if let Some(ring) = self.world.workspace.mapping.get_mut(output) {
            ring.retain(|id| id != logical);
        }
        let ring = self
            .world
            .workspace
            .mapping
            .entry(output.to_owned())
            .or_default();
        let at = position.min(ring.len());
        if tail_unbound && at >= ring.len() && !ring.is_empty() {
            ring.insert(ring.len() - 1, logical.to_owned());
        } else {
            ring.insert(at, logical.to_owned());
        }
    }

    /// Normalize one output's ring so bound rows follow the observed
    /// native order; unbound rows (spare, pending, migrated-awaiting)
    /// keep their existing relative order after the bound prefix. A host
    /// reorder with no new ids reorders logical rows instead of keeping a
    /// stale insertion order. No-op on partial snapshots.
    pub(super) fn reorder_ring_to_native(&mut self, output: &str) {
        if !self.native_list_complete(output) {
            return;
        }
        let out = OutputId(output.to_owned());
        let order: Vec<String> = self
            .world
            .staged
            .observation
            .native
            .iter()
            .find(|entry| entry.output.0 == output)
            .map(|entry| entry.native_order.clone())
            .unwrap_or_default();
        if order.is_empty() {
            return;
        }
        let Some(ring) = self.world.workspace.mapping.get(output).cloned() else {
            return;
        };
        let mut bound: Vec<String> = Vec::new();
        let mut seen = BTreeSet::new();
        for native in &order {
            if let Some(logical) = self.native_logical(&out, native)
                && seen.insert(logical.clone())
                && ring.iter().any(|id| id == &logical)
            {
                bound.push(logical);
            }
        }
        if bound.is_empty() {
            return;
        }
        let bound_set: BTreeSet<String> = bound.iter().cloned().collect();
        let mut next: Vec<String> = bound;
        for id in &ring {
            if !bound_set.contains(id) {
                next.push(id.clone());
            }
        }
        if next != ring {
            self.world.workspace.mapping.insert(output.to_owned(), next);
        }
    }

    /// Mint creation desires for unbound logicals that need backing
    /// (including the ordinary trailing spare, which requests native
    /// backing immediately). One stable `op-native-<serial>` per logical;
    /// replay idempotent; the adapter never treats an unbound row without a
    /// desire as permission.
    pub(crate) fn ensure_native_creations(&mut self, output: &str) {
        // GN4: the host owns native creation; core never mints an
        // append desire for an unbound logical under a dynamic roster.
        if self.connection.native_dynamic_roster()
            || !self.connection.host_owned_workspace_domains()
            || self.scratch.primary_only_role_changed
        {
            return;
        }
        if !self.native_list_complete(output) {
            return;
        }
        let order: Vec<String> = self
            .world
            .staged
            .observation
            .native
            .iter()
            .find(|entry| entry.output.0 == output)
            .map(|entry| entry.native_order.clone())
            .unwrap_or_default();
        if order.is_empty() {
            return;
        }
        let ring: Vec<String> = self
            .world
            .workspace
            .mapping
            .get(output)
            .cloned()
            .unwrap_or_default();
        for logical in ring {
            if !self.logical_needs_backing(output, &logical) {
                continue;
            }
            let exists = self
                .world
                .settlement
                .retained_creations
                .iter()
                .any(|retained| {
                    retained.target_output.0 == output && retained.logical_workspace == logical
                });
            if exists {
                continue;
            }
            let Some(next_seq) = self.world.settlement.native_creation_seq.checked_add(1) else {
                continue;
            };
            self.world.settlement.native_creation_seq = next_seq;
            let operation_id = format!("op-native-{next_seq}");
            self.world.settlement.retained_creations.push(
                crate::world_engine::RetainedNativeCreation {
                    operation_id,
                    logical_workspace: logical,
                    target_output: OutputId(output.to_owned()),
                    order_before: order.clone(),
                    minted_ms: self.world.staged.observation.monotonic_ms,
                    pending: None,
                    ambiguous: false,
                },
            );
        }
    }

    /// Retry deferred option-1 source releases: arrival-gated release
    /// that deferred (partial list or pending creation) must still
    /// complete even after its flight settled — settling the flight must
    /// never orphan a dormant binding. Entries whose workspace rejoined
    /// the ring go stale and drop; still-gated entries re-queue through
    /// the release routine itself. Runs in native intake so fresh
    /// bindings stage into echoes on the same report.
    pub(super) fn retry_pending_source_releases(&mut self) {
        for (output, workspace) in
            std::mem::take(&mut self.world.settlement.pending_source_releases)
        {
            let out = OutputId(output.clone());
            self.release_migrated_source_backing(&out, &workspace);
        }
    }

    /// Drop retained creations that no longer need backing and never
    /// latched ambiguity (e.g. minted against a stale retained view that
    /// later proves elsewhere): they must not recreate from stale state.
    /// Ambiguous rows persist for their visible hold until the mapping
    /// drops them or a new generation starts.
    pub(crate) fn prune_unneeded_creations(&mut self) {
        let mut drop: Vec<usize> = Vec::new();
        for (index, retained) in self.world.settlement.retained_creations.iter().enumerate() {
            // A static primary-only secondary can never need or act on a
            // native creation: drop any stale authorization, latched or
            // not, instead of publishing a secondary create.
            if self.primary_only_static_output(&retained.target_output.0) {
                drop.push(index);
                continue;
            }
            if retained.ambiguous {
                continue;
            }
            if !self.logical_needs_backing(&retained.target_output.0, &retained.logical_workspace) {
                drop.push(index);
            }
        }
        for index in drop.into_iter().rev() {
            self.world.settlement.retained_creations.remove(index);
        }
    }

    /// Mint shared creation desires for globally unbound logicals (no
    /// binding on any output) that are effectively needed (viewed anywhere,
    /// targeted by a retained flight, effectively occupied on any ordered
    /// output and observed live, or the unified trailing spare). The desire
    /// targets the first ordered output with an observed native row
    /// (independent orders may not list the sorted-first output at all);
    /// binding fans out on proof.
    pub(crate) fn ensure_native_creations_shared(&mut self, ordered: &[String]) {
        if self.connection.native_dynamic_roster()
            || !self.connection.host_owned_workspace_domains()
            || ordered.is_empty()
        {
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
        let first = ordered
            .iter()
            .find(|output| {
                self.world
                    .staged
                    .observation
                    .native
                    .iter()
                    .any(|entry| entry.output.0 == **output)
            })
            .or_else(|| ordered.first());
        let Some(first) = first else {
            return;
        };
        let order_non_empty = self
            .world
            .staged
            .observation
            .native
            .iter()
            .find(|entry| entry.output.0 == *first)
            .is_some_and(|entry| !entry.native_order.is_empty());
        if !order_non_empty {
            return;
        }
        let ring: Vec<String> = self
            .world
            .workspace
            .mapping
            .get(first)
            .cloned()
            .unwrap_or_default();
        let trailing = ring.last().cloned();
        for logical in ring {
            if self.is_native_bound(&logical) {
                continue;
            }
            let viewed = self
                .world
                .workspace
                .views
                .values()
                .any(|view| view == &logical);
            let targeted = self
                .world
                .settlement
                .retained
                .iter()
                .any(|retained| retained.target.target_workspace == logical);
            let mut occupied = false;
            for (window, state) in &self.world.workspace.members {
                if state.home.workspace.0 != logical || !ordered.contains(&state.home.output.0) {
                    continue;
                }
                if !self.world.staged.facts.contains_key(window) {
                    continue;
                }
                if self.world.staged.closes.contains(window) {
                    continue;
                }
                if let Some(homed) = self.world.staged.homing.get(window)
                    && (homed.workspace.0 != logical || !ordered.contains(&homed.output.0))
                {
                    continue;
                }
                occupied = true;
                break;
            }
            if !(viewed || targeted || occupied) && Some(&logical) != trailing.as_ref() {
                continue;
            }
            let exists = self
                .world
                .settlement
                .retained_creations
                .iter()
                .any(|retained| retained.logical_workspace == logical);
            if exists {
                continue;
            }
            let order: Vec<String> = self
                .world
                .staged
                .observation
                .native
                .iter()
                .find(|entry| entry.output.0 == *first)
                .map(|entry| entry.native_order.clone())
                .unwrap_or_default();
            let Some(next_seq) = self.world.settlement.native_creation_seq.checked_add(1) else {
                continue;
            };
            self.world.settlement.native_creation_seq = next_seq;
            let operation_id = format!("op-native-{next_seq}");
            self.world.settlement.retained_creations.push(
                crate::world_engine::RetainedNativeCreation {
                    operation_id,
                    logical_workspace: logical,
                    target_output: OutputId(first.clone()),
                    order_before: order,
                    minted_ms: self.world.staged.observation.monotonic_ms,
                    pending: None,
                    ambiguous: false,
                },
            );
        }
    }

    /// Outstanding native creation desires for the reply: one stable op per
    /// unconsumed authorization. Once an attempt is consumed (pending) or
    /// ambiguity latches, the authorization is spent: no republication, and
    /// ambiguous rows carry no execution work (the workspace hold alone
    /// signals). Replay idempotent by op id.
    pub(crate) fn native_creation_desires(&self) -> Vec<crate::world_report::NativeCreationDesire> {
        if self.connection.native_dynamic_roster()
            || !self.connection.host_owned_workspace_domains()
            || self.scratch.primary_only_role_changed
        {
            return Vec::new();
        }
        if !self.world.staged.observation.inventory_complete {
            return Vec::new();
        }
        if self.connection.workspace_mode_setting() == crate::workspace_scope::WorkspaceMode::Shared
            && !self
                .world
                .staged
                .screens
                .iter()
                .all(|screen| screen.complete)
        {
            return Vec::new();
        }
        self.world
            .settlement
            .retained_creations
            .iter()
            .filter(|retained| !self.primary_only_static_output(&retained.target_output.0))
            .filter(|retained| retained.pending.is_none() && !retained.ambiguous)
            .filter(|retained| {
                self.world
                    .staged
                    .screens
                    .iter()
                    .find(|screen| screen.output == retained.target_output)
                    .is_some_and(|screen| screen.complete)
            })
            .filter(|retained| {
                self.world
                    .staged
                    .observation
                    .native
                    .iter()
                    .find(|entry| entry.output == retained.target_output)
                    .is_some_and(|entry| !entry.native_order.is_empty())
            })
            .map(|retained| crate::world_report::NativeCreationDesire {
                operation_id: retained.operation_id.clone(),
                logical_workspace: retained.logical_workspace.clone(),
                target_output: retained.target_output.clone(),
            })
            .collect()
    }

    /// Whether one workspace row holds ambiguous creation (producer of
    /// `HoldReason::AmbiguousCreation`): a retained creation for this pair
    /// latched ambiguity (refused/threw/mismatch/race), or an outstanding
    /// unconsumed creation still faces fresh unmapped candidates on its
    /// output (transient correlation hold: not latched, clears when the
    /// late readback binds or the candidates resolve).
    pub(crate) fn creation_hold_for(&self, output: &str, logical: &str) -> bool {
        if self
            .world
            .settlement
            .retained_creations
            .iter()
            .any(|retained| {
                retained.target_output.0 == output
                    && retained.logical_workspace == logical
                    && retained.ambiguous
            })
        {
            return true;
        }
        if !self.connection.host_owned_workspace_domains() {
            return false;
        }
        let pending = self
            .world
            .settlement
            .retained_creations
            .iter()
            .any(|retained| {
                retained.target_output.0 == output
                    && retained.logical_workspace == logical
                    && retained.pending.is_none()
                    && !retained.ambiguous
            });
        if !pending {
            return false;
        }
        !self.unmapped_natives(output).is_empty()
    }
}
