use crate::world_transaction::WorldTransaction;
use std::collections::BTreeSet;

use crate::directional::OutputId;
use crate::world_attempts::{AttemptDisposition, PropertyAttempt};
use crate::world_engine::RetainedTransfer;
use crate::world_report::{FocusRequestCause, TransferKind, ViewRef};
use crate::world_selection::RetainedSelection;

impl WorldTransaction<'_> {
    /// Frozen grant-time physical preimage for one selection view obligation.
    /// `None` when no matching binding/target exists or the target carried no
    /// readable preimage: a supersession never guesses an absent baseline.
    fn selection_view_preimage(
        &self,
        parent_op: &str,
        output: &OutputId,
    ) -> Option<crate::world_report::ViewRef> {
        let binding = self
            .world
            .settlement
            .retained_selection
            .values()
            .find(|binding| {
                binding.parent_op == parent_op && binding.view_targets.contains_key(output)
            })?;
        let target = binding.view_targets.get(output)?;
        target.preimage.clone()
    }

    /// The producer serializes calls and masks current while an issued
    /// select owes its receipt. A coherent current corroborating a receipt
    /// proves the baseline, not a new external selection.
    fn settle_view_predecessors(&mut self) {
        let mut lists = std::mem::take(&mut self.world.settlement.view_predecessors);
        lists.retain(|output, entries| {
            if self.primary_only_static_live_output(output)
                || (self.world.staged.observation.inventory_complete
                    && self.screen_complete(output).is_none()
                    && !self.world.staged.held_screens.iter().any(|held| &held.output == output))
            {
                return false;
            }
            if self.world.staged.gesture_barrier {
                return true;
            }
            let Some(current) = self.physical_current_ref(output) else {
                return true;
            };
            let last_proved = entries.iter().rposition(|entry| {
                let Some(evidence) = entry.attempt.as_ref().and_then(PropertyAttempt::as_view) else {
                    return false;
                };
                if evidence.post.as_ref() != Some(&current) {
                    return false;
                }
                match evidence.disposition {
                    AttemptDisposition::Accepted => match &entry.detached_destination {
                        Some(dest) => matches!(&current, ViewRef::Detached(surface) if surface == &dest.surface)
                            && evidence.post_member.as_ref() == Some(&dest.member),
                        // A post short of the target is unverified: the
                        // switch may still land.
                        None => {
                            matches!(&current, ViewRef::Native { .. })
                                && self
                                    .effective_view_post(
                                        evidence,
                                        self.connection.host_owned_workspace_domains(),
                                    )
                                    .as_deref()
                                    == Some(entry.target_workspace.as_str())
                        }
                    },
                    AttemptDisposition::Refused => evidence.pre.as_ref() == Some(&current),
                    _ => false,
                }
            });
            let Some(last_proved) = last_proved else {
                return !self.follow_view_arrived(output, &current);
            };
            // FIFO proof retires earlier calls, not later unresolved calls.
            entries.drain(..=last_proved);
            // A follow already proved by membership arrival retires the
            // later unresolved entries in this same evaluation instead
            // of delaying the proved latest by a report.
            let follow_arrived = self.follow_view_arrived(output, &current);
            for binding in self.world.settlement.retained_selection.values_mut() {
                if let Some(target) = binding.view_targets.get_mut(output)
                    && target.is_pending()
                {
                    target.preimage = Some(current.clone());
                }
            }
            self.world.settlement.last_views.insert(output.clone(), current);
            !entries.is_empty() && !follow_arrived
        });
        self.world
            .settlement
            .view_follows
            .retain(|output, _| lists.contains_key(output));
        self.world.settlement.view_predecessors = lists;
    }

    /// Register a freshly minted follow `Window` flight as the latest
    /// follow for every affected output that carries a predecessor list.
    /// Called at each real mint (send, gesture pair drop, directional
    /// move) after that route's existing View supersession, if any:
    /// routes that mint no View supersession keep that distinction, and
    /// a newer View or Migration later removes the record through its
    /// existing supersession. Settlement never derives or recreates a
    /// record, so an older follow can never revive.
    pub(crate) fn register_view_follow(&mut self, retained: &RetainedTransfer) {
        if !retained.target.follow || !matches!(retained.target.kind, TransferKind::Window(_)) {
            return;
        }
        let shared = self.connection.workspace_mode_setting()
            == crate::workspace_scope::WorkspaceMode::Shared;
        let outputs: Vec<OutputId> = self
            .world
            .settlement
            .view_predecessors
            .keys()
            .filter(|output| shared || **output == retained.target.target_output)
            .cloned()
            .collect();
        for output in outputs {
            self.world.settlement.view_follows.insert(
                output.clone(),
                crate::world_settlement_state::ViewFollow {
                    operation_id: retained.target.operation_id.clone(),
                    target_workspace: retained.target.target_workspace.clone(),
                    arrived: false,
                },
            );
        }
    }

    /// Membership-settlement handoff: the follow's own `Window` flight
    /// is retiring on proven arrival in this report, with the member
    /// predecessor fence already applied by the membership engine. This
    /// is the only latch: it sets `arrived` on the record registered at
    /// the follow's mint (never recreates one, so a follow removed by a
    /// newer View or Migration cannot revive), latches on the raw
    /// arrival proof (short-circuit) or a fresh receipt explicitly,
    /// and clears a ready predecessor list in this same report only
    /// when the coherent Desktop current already matches the follow
    /// target. Refusal, close and external-supersession drops never
    /// reach this handoff.
    pub(crate) fn latch_follow_from_member_arrival(
        &mut self,
        retained: &RetainedTransfer,
        raw_arrival_proves: bool,
    ) {
        if !retained.target.follow {
            return;
        }
        let TransferKind::Window(window) = &retained.target.kind else {
            return;
        };
        if self.world.staged.closes.contains(window) {
            return;
        }
        let proved = raw_arrival_proves
            || self.world.staged.facts.get(window).is_some_and(|fact| {
                fact.output.as_ref() == Some(&retained.target.target_output)
                    && self.effective_logical_receipt(fact).as_deref()
                        == Some(retained.target.target_workspace.as_str())
            });
        if !proved {
            return;
        }
        let shared = self.connection.workspace_mode_setting()
            == crate::workspace_scope::WorkspaceMode::Shared;
        let outputs: Vec<OutputId> = self
            .world
            .settlement
            .view_predecessors
            .keys()
            .filter(|output| {
                (shared || *output == &retained.target.target_output)
                    && self
                        .world
                        .settlement
                        .view_follows
                        .get(*output)
                        .is_some_and(|record| record.operation_id == retained.target.operation_id)
            })
            .cloned()
            .collect();
        for output in outputs {
            if let Some(record) = self.world.settlement.view_follows.get_mut(&output) {
                record.arrived = true;
            }
            // Same-report clearing defers across a gesture barrier
            // (the settle_views_pre guard); the latched arrival still
            // clears at the first post-barrier evaluation.
            let ready = !self.world.staged.gesture_barrier
                && matches!(
                    self.physical_current_ref(&output),
                    Some(ViewRef::Native { ref workspace, .. })
                        if self.native_logical(&output, workspace.as_str()).as_deref()
                            == Some(retained.target.target_workspace.as_str())
                );
            if ready {
                self.world.settlement.clear_view_predecessors(&output);
            }
        }
    }

    /// A follow that needs no selector call can still prove the new view:
    /// its own member arrived and the coherent Desktop matches its target,
    /// in either order across reports. A newer View, follow or migration
    /// on the output removes the follow first. Never a bare echo.
    fn follow_view_arrived(&self, output: &OutputId, current: &ViewRef) -> bool {
        let ViewRef::Native { workspace, .. } = current else {
            return false;
        };
        self.world
            .settlement
            .view_follows
            .get(output)
            .is_some_and(|follow| {
                follow.arrived
                    && self.native_logical(output, workspace.as_str()).as_deref()
                        == Some(follow.target_workspace.as_str())
            })
    }

    pub(crate) fn view_predecessors_block(&self, output: &OutputId) -> bool {
        self.world
            .settlement
            .view_predecessors
            .get(output)
            .is_some_and(|entries| entries.iter().any(|entry| entry.attempt.is_some()))
    }

    /// Whether the staged native echo is backed by a fresh coherent
    /// physical current for the output. `physical_current_ref` already
    /// fails closed on any held native/attempt row naming the output, an
    /// unknown current, or an incomplete inventory/screen, so a cached
    /// or held-row-shadowed echo can never prove external departure.
    fn echo_physically_coherent(&self, output: &OutputId, echo: &str) -> bool {
        matches!(
            self.physical_current_ref(output),
            Some(ViewRef::Native { ref workspace, .. })
                if self.native_logical(output, workspace.as_str()).as_deref() == Some(echo)
        )
    }

    /// A pending view flight is externally superseded before any attempt
    /// when the output now reads a coherent known Desktop different from its
    /// frozen grant-time preimage. Read gaps, gesture-barrier reports,
    /// unchanged preimages, correlated attempts, and any non-Desktop read
    /// hold for the ordinary settlement lanes.
    fn pre_attempt_desktop_departure(&self, retained: &RetainedTransfer) -> Option<String> {
        if retained.pending_view.is_some() || self.world.staged.gesture_barrier {
            return None;
        }
        let output = &retained.target.target_output;
        let current = self.physical_current_ref(output)?;
        let crate::world_report::ViewRef::Native { workspace, .. } = &current else {
            return None;
        };
        let preimage = self.selection_view_preimage(&retained.target.operation_id, output)?;
        if current == preimage {
            return None;
        }
        let logical = self.native_logical(output, workspace.as_str())?;
        self.known_workspace(output, &logical).then_some(logical)
    }

    /// Record one proved observed Desktop logical for one output and
    /// reconcile its logical toggle from the observed pair. This is the
    /// settlement seam for proved external selection and genuine latest
    /// refusal ONLY: the caller has already proved the transition and set
    /// the retained view here, so the logical pair is replaced from
    /// observed history (`reconcile_logical_from_observed`) instead of
    /// confirming the executed logical change. Predecessor arrival/
    /// refusal and latest confirmation never call this — they record
    /// observed history only and the logical pair stands as executed.
    /// Shared mode is excluded: the canonical shared pair reconciles at
    /// the shared adoption sites (`adopt_shared_logical_view`), never
    /// once per sibling output. Sibling histories are untouched.
    ///
    /// `proved_external` must be true only when the caller proved a
    /// user (external native) selection: it bumps the output's
    /// selection revision so a later swap rollback knows a newer
    /// selection owns the output. Genuine refusal callers pass
    /// false: a refused core selection settling back to its
    /// preimage is not a user selection.
    pub(crate) fn record_proved_observed_view_and_reconcile_logical(
        &mut self,
        output: &OutputId,
        logical: &str,
        proved_external: bool,
    ) {
        if proved_external {
            *self
                .world
                .workspace
                .select_revisions
                .entry(output.0.clone())
                .or_default() += 1;
        }
        if self.connection.workspace_mode_setting() == crate::workspace_scope::WorkspaceMode::Shared
        {
            // Shared canonical pair rotates only on one coherent
            // all-output proof (every live sibling physically shows
            // this logical): adopt canonically across outputs and
            // reconcile the shared pair once — never per-sibling
            // observe rotation. An incoherent single-output proof
            // still moves this output's retained view (the exit's own
            // settlement) but leaves the canonical pair for the
            // coherent adoption lane.
            if self.shared_common_desktop_logical().as_deref() == Some(logical) {
                self.adopt_shared_logical_view(logical);
                self.reconcile_shared_canonical(logical);
            } else {
                self.world
                    .workspace
                    .views
                    .insert(output.0.clone(), logical.to_owned());
            }
            return;
        }
        self.world
            .workspace
            .views
            .insert(output.0.clone(), logical.to_owned());
        let ring = self
            .world
            .workspace
            .mapping
            .get(&output.0)
            .cloned()
            .unwrap_or_default();
        self.world
            .workspace
            .history
            .observe(&output.0, logical, &ring);
        self.world
            .workspace
            .history
            .reconcile_logical_from_observed(&output.0, &ring);
    }

    /// Record + reconcile the one shared pair from a coherent canonical
    /// logical. `observe_shared` on an unchanged current rotates
    /// nothing, so repeat calls from sibling exits in the same report
    /// are idempotent; the reconcile then follows the shared observed
    /// pair exactly once per proof.
    pub(crate) fn reconcile_shared_canonical(&mut self, logical: &str) {
        let ring = self
            .world
            .staged
            .screens
            .first()
            .and_then(|screen| self.world.workspace.mapping.get(&screen.output.0))
            .cloned()
            .unwrap_or_default();
        self.world.workspace.history.observe_shared(&ring, logical);
        self.world
            .workspace
            .history
            .reconcile_shared_logical_from_observed(&ring);
    }

    /// Reconcile one output's logical toggle from its observed pair only.
    /// Used at proved-external settlement exits that set
    /// `workspace.views` without recording the observed transition here
    /// (migration), so the toggle follows the already-recorded observed
    /// pair and sibling histories are untouched. In Shared mode the
    /// canonical pair reconciles only on the coherent all-output proof
    /// (every live sibling physically shows this output's just-inserted
    /// logical), once — never per-sibling rotation.
    pub(crate) fn reconcile_logical_for_output(&mut self, output: &OutputId) {
        if self.connection.workspace_mode_setting() == crate::workspace_scope::WorkspaceMode::Shared
        {
            if let Some(logical) = self.world.workspace.views.get(&output.0).cloned()
                && self.shared_common_desktop_logical().as_deref() == Some(logical.as_str())
            {
                self.reconcile_shared_canonical(&logical);
            }
            return;
        }
        let ring = self
            .world
            .workspace
            .mapping
            .get(&output.0)
            .cloned()
            .unwrap_or_default();
        self.world
            .workspace
            .history
            .reconcile_logical_from_observed(&output.0, &ring);
    }

    /// Adopt one externally observed Desktop logical for one output, recording
    /// physical history exactly like the ordinary external echo lane.
    pub(crate) fn adopt_observed_logical_view(&mut self, output: &OutputId, logical: &str) {
        self.world
            .workspace
            .views
            .insert(output.0.clone(), logical.to_owned());
        let ring = self
            .world
            .workspace
            .mapping
            .get(&output.0)
            .cloned()
            .unwrap_or_default();
        self.world
            .workspace
            .history
            .observe(&output.0, logical, &ring);
    }

    /// The common known logical Desktop across every live output, or `None`
    /// for any gap, non-Desktop, unknown, or divergent sibling. Shared-mode
    /// external adoption requires exactly this coherent common view.
    pub(crate) fn shared_common_desktop_logical(&self) -> Option<String> {
        let mut common: Option<String> = None;
        for screen in &self.world.staged.screens {
            let output = &screen.output;
            let Some(crate::world_report::ViewRef::Native { workspace, .. }) =
                self.physical_current_ref(output)
            else {
                return None;
            };
            let logical = self.native_logical(output, workspace.as_str())?;
            if !self.known_workspace(output, &logical) {
                return None;
            }
            match &common {
                None => common = Some(logical),
                Some(existing) if *existing == logical => {}
                Some(_) => return None,
            }
        }
        common
    }

    /// Adopt one coherent common Desktop logical across every live output.
    /// Shared mode only; the ring and single shared history stay canonical.
    pub(crate) fn adopt_shared_logical_view(&mut self, logical: &str) {
        let live: Vec<String> = self
            .world
            .staged
            .screens
            .iter()
            .map(|screen| screen.output.0.clone())
            .collect();
        let mut changed = false;
        for output in &live {
            if !self
                .world
                .workspace
                .views
                .get(output)
                .is_some_and(|view| view == logical)
            {
                self.world
                    .workspace
                    .views
                    .insert(output.clone(), logical.to_owned());
                changed = true;
            }
        }
        if changed {
            let ring = live
                .first()
                .and_then(|output| self.world.workspace.mapping.get(output))
                .cloned()
                .unwrap_or_default();
            self.world.workspace.history.observe_shared(&ring, logical);
            // Canonical shared adoption is a proved-external (or terminal
            // detached) exit: reconcile the one shared logical toggle
            // from the shared observed pair, once — never per sibling.
            self.world
                .workspace
                .history
                .reconcile_shared_logical_from_observed(&ring);
        }
    }

    /// Live (not held) non-primary output under the primary-only selector
    /// with a known primary elsewhere. A held/disconnected output or a
    /// report without a resolved primary is an authority gap, not a role
    /// edge, and keeps its retained intent.
    fn primary_only_static_live_output(&self, output: &OutputId) -> bool {
        self.connection.primary_only_native_selector()
            && self
                .world
                .staged
                .screens
                .iter()
                .any(|screen| screen.output == *output)
            && Self::primary_only_authority_in(&self.world.staged)
                .is_some_and(|primary| primary != output)
    }

    /// Retire the operation-correlated selection and frozen focus when a
    /// primary-only role edge makes that operation's view target impossible
    /// on a now-static output. The member transfer (when present) stays
    /// retained and settles on membership alone; no other operation's
    /// binding, focus, or warp is touched.
    ///
    /// A fresh exact echo already proving the target is not an impossible
    /// flight: the operation's focus/selection stays valid and only its
    /// retained transfer retires. When the target is unproven, reconcile the
    /// retained view to the readable host current or the last known host
    /// logical. If neither exists, drop the abandoned target from `views`
    /// (only while it still names this operation's target) so a later
    /// capture cannot treat the retired desire as a host-backed view.
    fn retire_primary_only_static_selection_intent(
        &mut self,
        output: &OutputId,
        parent: &str,
        target_workspace: &str,
    ) {
        let echo = self.native_echo_for(output);
        if echo.as_deref() == Some(target_workspace) {
            self.adopt_observed_logical_view(output, target_workspace);
            return;
        }
        // A stamped static-follow destination with fresh static proof
        // is equally proven shown: its binding and focus stay valid
        // exactly like the fresh-echo case above. Unstamped targets
        // (role edges onto an output that was mutable at freeze) and
        // any fresh-proof failure retire as before.
        let static_proven = self
            .world
            .settlement
            .retained_selection
            .values()
            .any(|binding| {
                binding.parent_op == parent
                    && binding.view_targets.get(output).is_some_and(|target| {
                        target.static_follow && target.home.workspace.0 == target_workspace
                    })
            })
            && self.static_follow_view_shown(output, target_workspace);
        if static_proven {
            return;
        }
        let host = echo.or_else(|| self.last_view_logical(output));
        if let Some(host) = host.as_deref() {
            self.adopt_observed_logical_view(output, host);
        } else if self
            .world
            .workspace
            .views
            .get(&output.0)
            .is_some_and(|view| view == target_workspace)
        {
            // No host-backed replacement exists. Keeping the retired desire
            // here would let a later role return authorize backing for a
            // workspace the host never showed; clearing it does not invent
            // an observed current.
            self.world.workspace.views.remove(&output.0);
        }
        self.retire_selection_binding(parent, None);
    }

    /// Retire stale primary-only static selection/focus intents whose only
    /// transfer already settled. The transfer loop sees a role edge only
    /// while a retained flight exists; a Window membership that settles
    /// before the output becomes static leaves the binding behind with no
    /// later flight to observe. Such a binding is stale precisely when its
    /// view target is unproven on a live static output; a fresh exact echo
    /// keeps an already-satisfied operation's focus. `migration_parents`
    /// protects paired refill lanes whose parent flight the transfer loop
    /// deliberately retained.
    fn retire_stale_primary_only_static_binding_intents(
        &mut self,
        migration_parents: &std::collections::BTreeSet<String>,
    ) {
        if !self.connection.primary_only_native_selector() {
            return;
        }
        let mut stale: Vec<(OutputId, String, String)> = Vec::new();
        for binding in self.world.settlement.retained_selection.values() {
            if migration_parents.contains(&binding.parent_op) {
                // Paired refill lanes settle with their retained migration
                // parent, never from the binding sweep.
                continue;
            }
            for (output, target) in &binding.view_targets {
                if !self.primary_only_static_live_output(output) {
                    continue;
                }
                let echo = self.native_echo_for(output);
                if echo.as_deref() == Some(target.home.workspace.0.as_str()) {
                    // Fresh exact proof: this binding's focus remains valid.
                    continue;
                }
                if target.static_follow
                    && self.static_follow_view_shown(output, &target.home.workspace.0)
                {
                    // Fresh static proof for a stamped follow: equally
                    // exact, for this binding only.
                    continue;
                }
                stale.push((
                    output.clone(),
                    binding.parent_op.clone(),
                    target.home.workspace.0.clone(),
                ));
                break;
            }
        }
        for (output, parent, target_workspace) in stale {
            self.retire_primary_only_static_selection_intent(&output, &parent, &target_workspace);
        }
    }

    /// Settle retained view targets with staged native proof before
    /// staging. Host-owned only: native-free views ride the frozen
    /// selection binding (ordinary, follow, migration, and policy routes
    /// all freeze one), so their flights are kept here for the binding to
    /// retire at its common terminal and never settle from echoes.
    /// Confirms move core views to the proven logical id and record
    /// history; externally moved echoes (differing from both the
    /// expectation and the last echo) are newer input and win: the flight
    /// drops and the echo is adopted as the view. Stale echoes hold.
    /// Raw refusal (explicit refusal with an unchanged readable preimage)
    /// or raw third-location proof settles to observed; any other raw
    /// attempt latches ambiguity without re-actuation (the adapter's spent
    /// view-phase fence blocks repeats). Paired migration refill children
    /// (carrying `migration_parent_op` matching a live migration parent)
    /// are skipped here and settled with their parent in
    /// [`WorldEngine::settle_migration`].
    /// Runs before [`WorldEngine::build_staged`] so homing assigns against
    /// adapter truth, never a stale desire.
    pub(crate) fn settle_views_pre(&mut self) {
        // GN4: flights whose target lost native backing on complete
        // evidence retire (with dependent selections) before any view
        // settlement republishes them; incomplete evidence holds.
        self.retire_dynamic_roster_transfers();
        // Reclaimed views: a retained view (policy or explicit
        // command) whose target workspace is no longer ringed on
        // its target output can never land there (the workspace now
        // rings on its origin output instead), and republishing it
        // stalls shared-roster planning, which bails when a desired
        // view is not ringed on its output. Drop the flight, its
        // pending policy carrier if any, and its whole frozen
        // selection binding (with correlated pending focus/warp)
        // here, where this report's ring is final. Only on complete
        // evidence: an incomplete inventory or a held screen can
        // transiently misstate the ring, and dropping a still-valid
        // view on such evidence is unrecoverable.
        let parent_ops: BTreeSet<String> = self
            .world
            .settlement
            .retained
            .iter()
            .filter(|retained| matches!(retained.target.kind, TransferKind::Migration))
            .map(|retained| retained.target.operation_id.clone())
            .collect();
        if self.world.staged.observation.inventory_complete
            && self.world.staged.held_screens.is_empty()
        {
            // Reclamation is per operation: outside Shared mode a
            // command retains at most one View flight, and the only
            // fan-out (a Shared per-output select) shares one unified
            // ring, so a workspace unknown on one display is unknown
            // on every sibling. Paired migration refill children stay
            // with their live parent, and an unhomed detached switch
            // stays while its display is live: its target workspace
            // is only the correlation anchor, not a membership.
            let mut operations: Vec<(String, Option<u64>)> = Vec::new();
            // Shared roster hosts settle refill children with the plan,
            // never through settle_migration (which the shared branch
            // skips), so a child whose workspace was reclaimed off its
            // output can never land and only bails every later plan on
            // its unringed view. Drop it directly: the child owns no
            // selection binding or pending focus (the parent does), so
            // no binding retirement rides along. Non-shared hosts keep
            // the paired child with its parent; settle_migration drops
            // it there once the target proves reclaimed on a complete
            // live source screen.
            let mut refill_children: Vec<String> = Vec::new();
            let mut refill_parents: Vec<String> = Vec::new();
            for retained in &self.world.settlement.retained {
                if matches!(retained.target.kind, TransferKind::View)
                    && !self.known_workspace(
                        &retained.target.target_output,
                        &retained.target.target_workspace,
                    )
                    && !retained
                        .migration_parent_op
                        .as_ref()
                        .is_some_and(|parent| parent_ops.contains(parent))
                    && !(retained.detached_destination.as_ref().is_some_and(|dest| {
                        // Keep an unringed detached flight only while
                        // its member is genuinely a live (or transiently
                        // held) unhomed detached surface still on the
                        // target output. A closed, homed, departed, or
                        // surface-moved member drops with its anchor
                        // instead of stranding the switch forever.
                        self.core_homing(&dest.member).is_none()
                            && !self.world.staged.closes.contains(&dest.member)
                            && self
                                .world
                                .workspace
                                .mapping
                                .contains_key(&retained.target.target_output.0)
                            && (match self.world.staged.facts.get(&dest.member) {
                                Some(fact) => {
                                    (fact.output.is_none()
                                        || fact.output.as_ref()
                                            == Some(&retained.target.target_output))
                                        && fact.fullscreen != Some(false)
                                        && fact.native_workspace.as_deref().is_none()
                                        && fact
                                            .detached_surface
                                            .as_ref()
                                            .is_none_or(|surface| surface == &dest.surface)
                                }
                                // No fact this report: only a narrowly
                                // held member (unreadable inventory) is
                                // not proven gone.
                                None => self.is_narrowly_held_window(&dest.member),
                            })
                    }))
                {
                    let key = (retained.target.operation_id.clone(), retained.command_seq);
                    if !operations.contains(&key) {
                        operations.push(key);
                    }
                } else if self.connection.shared_roster_slots()
                    && matches!(retained.target.kind, TransferKind::View)
                    && !self.known_workspace(
                        &retained.target.target_output,
                        &retained.target.target_workspace,
                    )
                    && retained
                        .migration_parent_op
                        .as_ref()
                        .is_some_and(|parent| parent_ops.contains(parent))
                    && !refill_children.contains(&retained.target.operation_id)
                {
                    refill_children.push(retained.target.operation_id.clone());
                    if let Some(parent) = &retained.migration_parent_op
                        && !refill_parents.contains(parent)
                    {
                        refill_parents.push(parent.clone());
                    }
                }
            }
            if !refill_children.is_empty() {
                let dropped: BTreeSet<&str> = refill_children.iter().map(String::as_str).collect();
                self.world.settlement.retained.retain(|retained| {
                    !(matches!(retained.target.kind, TransferKind::View)
                        && dropped.contains(retained.target.operation_id.as_str()))
                });
                // Parity with the non-shared reclaim in settle_migration:
                // a dropped refill child leaves the parent with no refill
                // to wait or pin on.
                for retained in &mut self.world.settlement.retained {
                    if refill_parents.contains(&retained.target.operation_id) {
                        retained.migration_refill = None;
                    }
                }
            }
            if !operations.is_empty() {
                let reclaimed: BTreeSet<&str> = operations
                    .iter()
                    .map(|(operation_id, _)| operation_id.as_str())
                    .collect();
                self.world.settlement.retained.retain(|retained| {
                    !(matches!(retained.target.kind, TransferKind::View)
                        && reclaimed.contains(retained.target.operation_id.as_str()))
                });
                for (parent, command_seq) in operations {
                    self.scratch
                        .pending_policy_selections
                        .retain(|pending| pending.parent_op != parent);
                    self.retire_selection_binding(&parent, command_seq);
                }
            }
        }
        if self.connection.shared_roster_slots() {
            return;
        }
        // Canonical view correlation/retention: exact (op, output, workspace)
        // evidence stages into every retained view slot before any hold.
        self.settle_property_attempts(crate::world_attempts::PropertyAttemptPhase::Views);
        self.settle_view_predecessors();
        // Migration parents live in the same vec: refill children with a
        // live parent settle with the parent, never alone.
        let native_free = !self.connection.host_owned_workspace_domains();
        let mut superseded: Vec<(OutputId, String)> = Vec::new();
        let mut ordinary_superseded: Vec<(OutputId, String)> = Vec::new();
        let mut keep: Vec<RetainedTransfer> = Vec::new();
        for mut retained in std::mem::take(&mut self.world.settlement.retained) {
            if !matches!(&retained.target.kind, TransferKind::View) {
                if retained.target.follow
                    && self.primary_only_static_live_output(&retained.target.target_output)
                {
                    // A role edge can turn a follow target static while the
                    // member transfer is still midflight: keep the member
                    // transfer and its arrival settlement, but drop the
                    // native view authority the static output cannot use.
                    retained.target.follow = false;
                    // If a fresh exact echo already proves the target, the
                    // operation's selection/focus stays valid; only an
                    // unproven target retires them, leaving the member to
                    // arrive as a plain Window transfer with no waiting view
                    // and no show/focus feedback.
                    self.retire_primary_only_static_selection_intent(
                        &retained.target.target_output,
                        &retained.target.operation_id,
                        &retained.target.target_workspace,
                    );
                }
                keep.push(retained);
                continue;
            }
            if native_free {
                // Native-free view proof is the frozen selection binding:
                // keep the flight for its terminal and never settle from
                // logical echoes here.
                keep.push(retained);
                continue;
            }
            if retained
                .migration_parent_op
                .as_ref()
                .is_some_and(|parent| parent_ops.contains(parent))
            {
                keep.push(retained);
                continue;
            }
            if self.primary_only_static_live_output(&retained.target.target_output) {
                // A role edge can strand a view intent on an output that is
                // now static: the transfer is impossible from here on and
                // retires. Its operation-correlated selection and frozen
                // focus retire too unless a fresh exact echo already proves
                // the target; leaving them would either hide a valid focus
                // behind a dropped transfer or revive an impossible one on a
                // later role return.
                self.retire_primary_only_static_selection_intent(
                    &retained.target.target_output,
                    &retained.target.operation_id,
                    &retained.target.target_workspace,
                );
                continue;
            }
            let exact_blocked = self.view_predecessors_block(&retained.target.target_output);
            retained.target.held = false;
            if retained.detached_destination.is_some() {
                // Detached view proof is the frozen selection binding's
                // typed current-ref check (`settle_selection_switch`), never
                // a logical Desktop echo. Before any correlated attempt, a
                // newer coherent Desktop current different from the frozen
                // preimage is external supersession: adopt it once and retire
                // only this output's flight/obligation, and never replay the
                // command. Gaps, barrier reports, unchanged preimages,
                // attempts hold for the proof lanes.
                if let Some(logical) = self.pre_attempt_desktop_departure(&retained) {
                    if exact_blocked {
                        keep.push(retained);
                        continue;
                    }
                    self.record_proved_observed_view_and_reconcile_logical(
                        &retained.target.target_output,
                        &logical,
                        true,
                    );
                    self.world
                        .settlement
                        .clear_view_predecessors(&retained.target.target_output);
                    superseded.push((
                        retained.target.target_output.clone(),
                        retained.target.operation_id.clone(),
                    ));
                    continue;
                }
                // Detached keep: a live call stays spent and a read gap
                // withholds writes, independently of the predecessors.
                retained.target.held = retained.pending_view.is_some()
                    || self
                        .physical_current_ref(&retained.target.target_output)
                        .is_none();
                keep.push(retained);
                continue;
            }
            let raw = retained.pending_view.clone();
            let raw_view = raw
                .as_ref()
                .and_then(crate::world_attempts::PropertyAttempt::as_view);
            // Proof echo: the staged native-derived echo under the
            // host-owned capability. Unknown holds.
            let echo = self.native_echo_for(&retained.target.target_output);
            let echo = echo.as_deref();
            if echo == Some(retained.target.target_workspace.as_str()) {
                if exact_blocked
                    && !raw_view.is_some_and(|attempt| {
                        self.view_post_proves_target(
                            attempt,
                            self.connection.host_owned_workspace_domains(),
                        )
                    })
                {
                    // Exact current cannot shortcut past unresolved
                    // positive predecessor evidence (a throw, an
                    // unverified called post, an incomplete refusal).
                    // A merely published predecessor
                    // never blocks, and the survivor's own proved post
                    // still settles. An unissued latest flight stays
                    // pending without holding the output; its own
                    // unresolved call, if any, still cannot replay.
                    retained.target.held = raw_view.is_some();
                    keep.push(retained);
                    continue;
                }
                // Confirmed by echo: adopt as the core view. Latest
                // confirmation records observed history only; the logical
                // pair stands as executed (no reconcile here).
                self.world.workspace.views.insert(
                    retained.target.target_output.0.clone(),
                    retained.target.target_workspace.clone(),
                );
                let ring = self
                    .world
                    .workspace
                    .mapping
                    .get(&retained.target.target_output.0)
                    .cloned()
                    .unwrap_or_default();
                self.world.workspace.history.observe(
                    &retained.target.target_output.0,
                    &retained.target.target_workspace,
                    &ring,
                );
            } else if raw_view.is_some_and(|attempt| {
                self.view_refused(
                    attempt,
                    &retained.target.target_workspace,
                    self.connection.host_owned_workspace_domains(),
                )
            }) {
                // Proven refusal reconciled against readable evidence, never
                // from raw alone across missing facts: target exact proof
                // already won above; missing/gapped echoes hold with the raw
                // staged for later reconciliation; only a readable echo
                // naming the refused preimage settles to observed. Gaps
                // (incomplete inventory, incomplete screen, gesture) hold
                // persistently with identities preserved and no retry. The
                // screen bar reads the current staged screens (populated
                // from the current report at `stage_captured_v4`): an incomplete
                // current screen holds even after a complete prior.
                let current_complete = self
                    .world
                    .staged
                    .screens
                    .iter()
                    .find(|screen| screen.output == retained.target.target_output)
                    .map(|screen| screen.complete);
                if !self.world.staged.observation.inventory_complete
                    || current_complete != Some(true)
                    || self.world.staged.gesture_barrier
                {
                    // Real scope gap over the latest View's own ambiguous
                    // refusal call: held against replay (never from
                    // predecessors).
                    retained.target.held = true;
                    keep.push(retained);
                    continue;
                }
                // A genuine refusal corroborates through its own readable
                // preimage, which the fresh echo must still name.
                let pre_matches = raw_view.and_then(|attempt| {
                    self.effective_view_pre(attempt, self.connection.host_owned_workspace_domains())
                });
                if echo.is_some() && echo == pre_matches.as_deref() {
                    // Genuine latest refusal: the refused preimage
                    // survived, so the retained view settles back to the
                    // observed source and the logical toggle reconciles
                    // from observed history (predecessor refusals never
                    // do this — they only rebase the baseline above).
                    if let Some(source) = echo {
                        self.record_proved_observed_view_and_reconcile_logical(
                            &retained.target.target_output,
                            source,
                            false,
                        );
                    }
                } else if echo.is_some_and(|current| {
                    // Independent proved-external evidence: a fresh
                    // coherent echo naming a known logical other than
                    // the retained physical baseline supersedes the
                    // spent refusal (external input moved after our
                    // refused call). Same gates as the ordinary
                    // adoption lane below; anything weaker keeps the
                    // held fence.
                    let last = self.last_view_logical(&retained.target.target_output);
                    last.is_some()
                        && Some(current) != last.as_deref()
                        && !exact_blocked
                        && self.echo_physically_coherent(&retained.target.target_output, current)
                        && self
                            .world
                            .workspace
                            .mapping
                            .get(&retained.target.target_output.0)
                            .is_some_and(|ring| ring.iter().any(|id| id == current))
                }) {
                    if let Some(current) = echo {
                        self.record_proved_observed_view_and_reconcile_logical(
                            &retained.target.target_output,
                            current,
                            true,
                        );
                    }
                    ordinary_superseded.push((
                        retained.target.target_output.clone(),
                        retained.target.operation_id.clone(),
                    ));
                } else {
                    // Latest View's own refusal call is spent/ambiguous
                    // (echo does not corroborate the preimage): held
                    // against replay until independent evidence arrives.
                    retained.target.held = true;
                    keep.push(retained);
                    continue;
                }
            } else if raw_view.is_some_and(|attempt| {
                self.view_proven_then_abandoned(
                    attempt,
                    &retained.target.target_workspace,
                    echo,
                    self.connection.host_owned_workspace_domains(),
                )
            }) {
                // Proven write then newer external input: the translated
                // post proves the target was reached, but the current echo
                // names a different known workspace. The user moved after
                // our proven write (even back to the previously seen
                // view): adopt the echo and retire the flight forever
                // instead of holding or re-actuating a settled write.
                // Proved external input after our proven write: adopt the
                // echo as observed and reconcile the logical toggle.
                if let Some(current) = echo {
                    self.record_proved_observed_view_and_reconcile_logical(
                        &retained.target.target_output,
                        current,
                        true,
                    );
                }
                ordinary_superseded.push((
                    retained.target.target_output.clone(),
                    retained.target.operation_id.clone(),
                ));
            } else if raw_view.is_some_and(|attempt| {
                self.view_third_location(
                    attempt,
                    &retained.target.target_workspace,
                    self.connection.host_owned_workspace_domains(),
                ) && self
                    .effective_view_post(attempt, self.connection.host_owned_workspace_domains())
                    .as_deref()
                    .is_some_and(|post| {
                        self.world
                            .workspace
                            .mapping
                            .get(&retained.target.target_output.0)
                            .is_some_and(|ring| ring.iter().any(|id| id == post))
                    })
            }) {
                if exact_blocked {
                    // This latest View itself already called. The
                    // deferred verdict must not let it replay.
                    retained.target.held = true;
                    keep.push(retained);
                    continue;
                }
                // Newer external input proven by the raw post: settle to
                // observed instead of fighting the user.
                ordinary_superseded.push((
                    retained.target.target_output.clone(),
                    retained.target.operation_id.clone(),
                ));
            } else {
                let last = self.last_view_logical(&retained.target.target_output);
                let last = last.as_deref();
                let Some(echo) = echo else {
                    // Missing/empty echo is a gap, never external
                    // supersession and never a ring-head revert: keep the
                    // flight with the retained view intact. Raw evidence
                    // stays staged above for later reconciliation. Only a
                    // genuine read gap holds the latest View (no coherent
                    // typed current, or a native current with no readable
                    // logical); a coherent detached current is known, and
                    // predecessors never hold.
                    retained.target.held = raw_view.is_some()
                        || match self.physical_current_ref(&retained.target.target_output) {
                            None => true,
                            Some(crate::world_report::ViewRef::Detached(_)) => false,
                            Some(crate::world_report::ViewRef::Native { workspace, .. }) => self
                                .native_logical(&retained.target.target_output, workspace.as_str())
                                .is_none(),
                        };
                    keep.push(retained);
                    continue;
                };
                // A retention-widened RETURN flight minted this report
                // still rides its pending carrier (the freeze drains it
                // at publish, after this settlement): its echo
                // difference from the last proved view predates the
                // flight, so it cannot be external supersession of it.
                // Hold it issuable this report only; adoption resumes
                // next report, so a persisted bindingless flight
                // (binding pruned) still supersedes under a real user
                // view change. Displacement flights are not held: a
                // user switch in the disconnect report itself still
                // supersedes a just-minted displacement view at once,
                // exactly as before the widening.
                if retained.target.operation_id.starts_with("op-dpv-")
                    && self
                        .scratch
                        .return_policy_view_ops
                        .contains(&retained.target.operation_id)
                    && self
                        .scratch
                        .pending_policy_selections
                        .iter()
                        .any(|pending| pending.parent_op == retained.target.operation_id)
                {
                    retained.target.held = false;
                    keep.push(retained);
                    continue;
                }
                // An absent prior baseline never counts as a change: the
                // first readable echo after a gap holds (it may seed the
                // next comparison, never retroactive departure proof).
                // An unresolved called predecessor, a held row or an
                // unknown current likewise fences external adoption.
                // Adoption in this branch is the proved-external exit:
                // it records the observed transition and reconciles the
                // logical toggle from it.
                if last.is_some()
                    && Some(echo) != last
                    && !exact_blocked
                    && self.echo_physically_coherent(&retained.target.target_output, echo)
                {
                    // External view input supersedes: adopt it when it
                    // names a known logical workspace. Unknown ids hold
                    // (gap, never external proof); stale echoes hold.
                    if self
                        .world
                        .workspace
                        .mapping
                        .get(&retained.target.target_output.0)
                        .is_some_and(|ring| ring.iter().any(|id| id == echo))
                    {
                        self.record_proved_observed_view_and_reconcile_logical(
                            &retained.target.target_output,
                            echo,
                            true,
                        );
                        ordinary_superseded.push((
                            retained.target.target_output.clone(),
                            retained.target.operation_id.clone(),
                        ));
                    } else {
                        // Unknown logical id is a genuine read gap: held
                        // (never predecessor-derived).
                        retained.target.held = true;
                        keep.push(retained);
                        continue;
                    }
                } else {
                    // Settlement holds without adoption. Published held
                    // comes only from the latest View's own ambiguous
                    // call or a genuine read gap (incoherent echo);
                    // predecessor fences and absent baselines with a
                    // coherent echo stay unheld and issuable.
                    retained.target.held = raw_view.is_some()
                        || !self.echo_physically_coherent(&retained.target.target_output, echo);
                    keep.push(retained);
                    continue;
                }
            }
            self.world
                .settlement
                .clear_view_predecessors(&retained.target.target_output);
        }
        self.world.settlement.retained = keep;
        // External supersession retires only the output whose own flight was
        // dropped. Sibling flights, their frozen binding targets, and their
        // scopes stay for normal per-output settlement; a sibling may carry a
        // pending/latched attempt proof that must not be erased by one
        // output's departure. Scope and target cleanup is revision-matched:
        // a newer command on the same output owns its own state.
        for (output, parent) in superseded {
            self.retire_superseded_view(&output, &parent, false);
        }
        // An ordinary Desktop echo supersedes the stale binding: with no
        // sibling target left the whole binding drops, as it did before the
        // detached per-output lanes existed.
        for (output, parent) in ordinary_superseded {
            self.retire_superseded_view(&output, &parent, true);
        }
        // A member transfer that settled before the role edge leaves its
        // binding with no retained flight for the loop above to observe.
        self.retire_stale_primary_only_static_binding_intents(&parent_ops);
    }

    /// Retire one output's frozen view obligation after its flight was
    /// superseded (external input or an exact-current return). For a
    /// detached departure only this output's target retires and siblings
    /// keep normal settlement; an ordinary Desktop supersession is stale
    /// as a whole and drops the covering binding, matching the legacy
    /// shared binding lane.
    pub(crate) fn retire_superseded_view(
        &mut self,
        output: &OutputId,
        parent: &str,
        drop_whole_binding: bool,
    ) {
        let removed = self
            .world
            .settlement
            .retained_selection
            .iter_mut()
            .find_map(|(key, binding)| {
                if binding.parent_op != parent {
                    return None;
                }
                let target = binding.view_targets.remove(output)?;
                binding.view_raw.remove(output);
                let empty = binding.view_targets.is_empty()
                    && binding.effect.is_none()
                    && binding.members.is_empty()
                    && binding.switch_members.is_empty()
                    && binding.switch_evidence.is_empty()
                    && binding.feedback.is_none();
                Some((
                    target.home,
                    binding.rev,
                    (drop_whole_binding || empty).then(|| key.clone()),
                ))
            });
        let Some((home, rev, remove_key)) = removed else {
            return;
        };
        if self
            .world
            .settlement
            .selection_scopes
            .get(output)
            .is_some_and(|scope| scope.rev == rev)
        {
            self.world.settlement.selection_scopes.remove(output);
        }
        self.world
            .settlement
            .selection_targets
            .retain(|_, entry| !(entry.home == home && entry.rev == rev));
        if let Some(key) = remove_key {
            self.world.settlement.retained_selection.remove(&key);
        }
    }

    /// Retire every frozen selection binding issued by one parent
    /// operation, whole: the bindings, every scope and per-window
    /// target stamped with a retired binding's revision, and any
    /// pending focus/warp correlated with the retired effect (exact
    /// id/target/revision, the shown-operation stamp, or the command
    /// sequence when given). Matching is exact on the parent
    /// operation; with a command sequence, a binding whose effect
    /// carries a different sequence survives, while a focusless
    /// binding matches on the parent alone. Returns whether a
    /// pending focus retired. This is for retiring a whole binding:
    /// a caller that keeps the view switch and only settles its
    /// focus effect must not use it.
    pub(crate) fn retire_selection_binding(
        &mut self,
        parent_op: &str,
        command_seq: Option<u64>,
    ) -> bool {
        // Capture exact focus/warp correlation before the bindings
        // drop. A floating-scope follow mints its explicit focus
        // directly with no retained-selection entry, so retirement
        // cannot depend on a retired binding revision existing: the
        // pending request also matches on its shown-operation stamp
        // or its command sequence. A newer selection carries its own
        // sequence and stamp, so it is never matched here.
        let (focus_matches, warp_matches) = {
            let pending = self.world.focus.pending_focus.as_ref();
            let focus_matches = pending.is_some_and(|pending| {
                pending.cause == FocusRequestCause::ExplicitCommand
                    && (self
                        .world
                        .settlement
                        .retained_selection
                        .values()
                        .filter(|binding| binding.parent_op == parent_op)
                        .filter_map(|binding| binding.effect.as_ref())
                        .any(|effect| {
                            pending.id == effect.id
                                && pending.target == effect.target
                                && pending.issued_revision == effect.issued_revision
                        })
                        || pending
                            .after_shown
                            .as_ref()
                            .is_some_and(|after| after.op == parent_op)
                        || command_seq.is_some_and(|seq| pending.cmd_seq == Some(seq)))
            });
            // Without a matching focus retirement the pending warp
            // belongs to an unrelated live focus; only the correlated
            // focus's warp may retire here.
            let warp_matches = focus_matches
                && pending.is_some_and(|pending| {
                    self.world.focus.pending_warp.as_ref().is_some_and(|warp| {
                        warp.target == pending.target && warp.revision == pending.issued_revision
                    })
                });
            (focus_matches, warp_matches)
        };
        let mut revs: BTreeSet<u64> = BTreeSet::new();
        self.world
            .settlement
            .retained_selection
            .retain(|_, binding| {
                let matched = binding.parent_op == parent_op
                    && binding.effect.as_ref().is_none_or(|effect| {
                        command_seq.is_none_or(|seq| effect.command_seq == Some(seq))
                    });
                if matched {
                    revs.insert(binding.rev);
                }
                !matched
            });
        if focus_matches {
            self.world.focus.pending_focus = None;
        }
        if warp_matches {
            self.world.focus.pending_warp = None;
        }
        if !revs.is_empty() {
            self.world
                .settlement
                .selection_scopes
                .retain(|_, scope| !revs.contains(&scope.rev));
            self.world
                .settlement
                .selection_targets
                .retain(|_, target| !revs.contains(&target.rev));
        }
        focus_matches
    }

    /// Retire the follow selection binding issued by one refused member
    /// transfer. Matching is exact on the issuing parent operation and its
    /// command sequence; a focusless binding (`effect == None`) or one whose
    /// effect already retired matches on the parent alone. Every scope and
    /// per-window target stamped with a retired binding's revision retires
    /// with it. Newer selections carry their own parent/revision and are
    /// never revoked, and a mismatched parent leaves all bindings untouched.
    pub(crate) fn retire_refused_follow(&mut self, parent_op: &str, command_seq: Option<u64>) {
        let matches_refused_follow = |binding: &RetainedSelection| {
            binding.parent_op == parent_op
                && binding.effect.as_ref().is_none_or(|effect| {
                    command_seq.is_none_or(|seq| effect.command_seq == Some(seq))
                })
        };
        // Idle adoption withheld this exact departing echo while the
        // follow still owned the logical view. A proved member refusal
        // releases it now, without overwriting a different or newer view.
        if let Some((output, logical)) = self
            .world
            .settlement
            .retained_selection
            .values()
            .filter(|binding| matches_refused_follow(binding))
            .flat_map(|binding| &binding.view_targets)
            .find_map(|(output, target)| {
                let departing = target.follow_departing_view.as_ref()?;
                if self.world.workspace.views.get(&output.0) != Some(&target.home.workspace.0)
                    || self.physical_current_ref(output).as_ref() != Some(departing)
                {
                    return None;
                }
                let logical = match departing {
                    ViewRef::Native { workspace, .. } => {
                        self.native_logical(output, workspace.as_str())
                    }
                    ViewRef::Detached(surface) => self.unique_detached_member_home(surface),
                }?;
                self.known_workspace(output, &logical)
                    .then(|| (output.clone(), logical))
            })
        {
            self.record_proved_observed_view_and_reconcile_logical(&output, &logical, false);
        }
        if self.retire_selection_binding(parent_op, command_seq) {
            // With no pending request left, seeding refreshes the logical
            // cursor from the observed foreground subject.
            self.seed_focus_cursor();
        }
    }
}
