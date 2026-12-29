use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{OutputId, WindowId, WorkspaceId};
use crate::session::DomainKey;
use crate::world_attempts::{
    PropertyAttempt, RetentionPolicy, retain_candidate, retain_matching_attempt,
    view_evidence_matches, visibility_evidence_matches,
};
use crate::world_diagnostics::{DiagnosticSink, reborrow_sink};
use crate::world_report::{OneShotEffect, TransferKind, WorldReportV4};
use crate::world_transaction::WorldTransaction;

use super::terminal::{prove_selection_arrival, selection_terminal, switch_confirms_target};
use super::types::{RetainedSelection, SwitchMember, SwitchMemberVerdict, ViewTargetVerdict};

impl WorldTransaction<'_> {
    /// Consume accepted-report focus feedback against the retained
    /// selection bindings, before the command-only rollback boundary and
    /// independent of sweep readability holds. First exact opaque
    /// `(id, target, issuing revision)` match wins per binding, within one
    /// report and across later ones; raw feedback is preserved and later
    /// contradictory rows never upgrade the original attempt. Fresh facts
    /// never upgrade the first row. Focusless bindings mint no effect and
    /// latch no feedback.
    pub(crate) fn settle_selection_feedback(&mut self) {
        let homing = &self.world.staged.homing;
        let report_obs = self.world.staged.observation.observation_seq;
        // The bracket is an independently observed native home. Translate
        // it only through the proved epoch on the shared slot route.
        let host_owned = self.connection.host_owned_workspace_domains();
        let settlement = &mut self.world.settlement;
        let matches_native = |output: &OutputId, native: &str, logical: &str| {
            if self.connection.shared_roster_slots() {
                settlement.shared_roster.settled_logical(output, native) == Some(logical)
            } else {
                settlement
                    .native_map
                    .get(&(output.0.clone(), native.to_owned()))
                    .is_some_and(|mapped| mapped == logical)
            }
        };
        let attempts = &self.world.staged.observation.property_attempts;
        // Scoped bindings only: a held, closed or excluded frozen
        // member cannot prove arrival on a bracket alone. Borrowed
        // staged rows (no per-report allocation); legacy and
        // host-owned bindings keep their existing feedback policy.
        let held_windows = &self.world.staged.held_windows;
        let closes = &self.world.staged.closes;
        let excluded = &self.world.staged.excluded;
        for binding in settlement.retained_selection.values_mut() {
            // First exact-correlated canonical view evidence per obligated
            // output latches here (same pre-rollback position as feedback and
            // LastWrite): the sequencer pending map forgets acknowledged
            // receipts, and a held Refused receipt consumed on one report
            // must still prove on a later recovery that omits it.
            // Wrong-tuple rows never correlate and never latch.
            for (output, target) in &binding.view_targets {
                if binding.view_raw.contains_key(output) {
                    continue;
                }
                let mut slot: Option<PropertyAttempt> = None;
                retain_matching_attempt(
                    attempts,
                    |attempt| {
                        attempt.as_view().is_some_and(|evidence| {
                            view_evidence_matches(
                                evidence,
                                &binding.parent_op,
                                output,
                                &target.home.workspace.0,
                            )
                        })
                    },
                    &mut slot,
                    RetentionPolicy::FirstMatch,
                );
                if let Some(attempt) = slot {
                    binding.view_raw.insert(output.clone(), attempt);
                }
            }
            let Some(effect) = binding.effect.as_ref() else {
                continue;
            };
            if binding.feedback.is_some() {
                continue;
            }
            for row in &self.world.staged.observation.focus_feedback {
                if row.id == effect.id
                    && row.target.as_ref() == Some(&effect.target)
                    && row.revision == effect.issued_revision
                {
                    binding.arrival_ready = prove_selection_arrival(
                        &binding.members,
                        row,
                        homing,
                        binding.obs,
                        report_obs,
                        host_owned,
                        matches_native,
                    );
                    // Host-owned invariant: the minted focus target always
                    // freezes with its actual staged home, so a binding that
                    // omits its own effect target never reads arrival-ready;
                    // unfrozen focus simply holds, never completes. The
                    // producer route always freezes the target, so this
                    // omission is not proven reachable (artificial invariant,
                    // not a product path).
                    if host_owned
                        && !binding
                            .members
                            .iter()
                            .any(|member| member.window == effect.target)
                    {
                        binding.arrival_ready = false;
                    }
                    if binding.scoped_pick
                        && binding.members.iter().any(|member| {
                            held_windows.iter().any(|row| row.window == member.window)
                                || closes.contains(&member.window)
                                || excluded.contains(&member.window)
                        })
                    {
                        binding.arrival_ready = false;
                    }
                    binding.feedback = Some(row.clone());
                    break;
                }
            }
        }
    }

    /// Correlate canonical visibility evidence for all bindings in one pass.
    /// A temporary per-window reference index preserves the old keyed
    /// complexity: one traversal of the canonical attempt lane builds a
    /// `window -> first staged row` map (`or_insert`, so healthy-first and the
    /// first decodable held row keep precedence), and each member then does a
    /// keyed lookup plus exact revision/target check. This is a borrowed
    /// internal index, not a second evidence store; only matched candidates
    /// are cloned into the returned pending rows.
    fn index_visibility_switches(&self) -> BTreeMap<&WindowId, &PropertyAttempt> {
        let mut index: BTreeMap<&WindowId, &PropertyAttempt> = BTreeMap::new();
        for attempt in &self.world.staged.observation.property_attempts {
            if let Some(evidence) = attempt.as_visibility() {
                index.entry(&evidence.window).or_insert(attempt);
            }
        }
        index
    }

    /// Exact (window, revision, target) correlation for one binding's
    /// unresolved members over the borrowed index, latching each candidate
    /// once through the shared `retain_candidate` FirstMatch primitive. A
    /// wrong-kind or wrong-tuple row reads as absent and never shadows a later
    /// exact row; the first retained receipt wins and later reports cannot
    /// upgrade it.
    fn correlate_visibility_switches(
        index: &BTreeMap<&WindowId, &PropertyAttempt>,
        binding: &RetainedSelection,
    ) -> Vec<(WindowId, PropertyAttempt)> {
        let mut pending: Vec<(WindowId, PropertyAttempt)> = Vec::new();
        for member in &binding.switch_members {
            if binding.switch_evidence.contains_key(&member.window) {
                continue;
            }
            let Some(attempt) = index.get(&member.window) else {
                continue;
            };
            if !attempt.as_visibility().is_some_and(|evidence| {
                visibility_evidence_matches(evidence, &member.window, member.shown, member.rev)
            }) {
                continue;
            }
            let mut slot: Option<PropertyAttempt> = None;
            if retain_candidate(attempt, &mut slot, RetentionPolicy::FirstMatch)
                && let Some(attempt) = slot
            {
                pending.push((member.window.clone(), attempt));
            }
        }
        pending
    }

    /// Settle the frozen switch before the command rollback boundary.
    /// Exact-correlated visibility attempts latch a verdict first and never
    /// upgrade. Without a receipt, a fresh complete capture can confirm a
    /// member's desired visibility at its frozen home. Missing proof holds;
    /// a proven refusal reports failure without retry.
    ///
    /// Focusless bindings need only view and visibility verdicts. A
    /// focus-bearing binding first uses correlated feedback and its arrival
    /// brackets; otherwise it needs same-report proof of arrival and target
    /// foreground with no newer intent.
    ///
    /// Completion mints one [`SwitchEvent`](crate::world_report::SwitchEvent) on the existing parent
    /// operation into the take-once store, releases the finite feedback
    /// binding, and retires the actual retained view parent flight as well
    /// (selection completes with no logical view attempt or echo beyond the
    /// host-owned native readback gate: views advance at retain time and
    /// history converges later in `converge_logical_post`, and neither is
    /// adopted here). Scopes and per-window
    /// targets survive the terminal. An explicit close of the focus target
    /// (focus-bearing) or any frozen member drops the binding without an
    /// event, like the existing grant prune. Empty native-free focusless
    /// bindings already complete at the issuing reply; they never reach
    /// this settle.
    pub(crate) fn settle_selection_switch(
        &mut self,
        report: Option<&WorldReportV4>,
        predecessor: Option<u64>,
    ) {
        if self.world.settlement.retained_selection.is_empty() {
            return;
        }
        let held_scopes = self.selection_held_scopes();
        let report_obs = self.world.staged.observation.observation_seq;
        let closed: BTreeSet<WindowId> = self.world.staged.closes.iter().cloned().collect();
        let outputs: Vec<OutputId> = self
            .world
            .settlement
            .retained_selection
            .keys()
            .cloned()
            .collect();
        // Keyed intake for the whole phase: build the borrowed window index
        // once, prepare each binding's pending rows, then drop the borrow before
        // any per-output mutable policy work. Per-output policy order below is
        // unchanged.
        let index = self.index_visibility_switches();
        let mut pending_by_output: BTreeMap<usize, Vec<(WindowId, PropertyAttempt)>> =
            BTreeMap::new();
        for (position, output) in outputs.iter().enumerate() {
            if let Some(binding) = self.world.settlement.retained_selection.get(output) {
                let pending = Self::correlate_visibility_switches(&index, binding);
                if !pending.is_empty() {
                    pending_by_output.insert(position, pending);
                }
            }
        }
        drop(index);
        for (position, output) in outputs.into_iter().enumerate() {
            let issuing_obs = match self.world.settlement.retained_selection.get(&output) {
                Some(binding) => binding.obs,
                None => continue,
            };
            // Latch first-correlated canonical evidence before the terminal
            // below. Staging already ordered healthy facts before held rows
            // (malformed held raw skipped), so FirstMatch preserves the exact
            // graded/held precedence and latches once at this receipt.
            let pending = pending_by_output.remove(&position).unwrap_or_default();
            // Latch every still-pending per-output view verdict before any
            // flight removal or terminal staging: the latched verdict is the
            // only record that survives sibling/refusal reconciliation.
            self.latch_selection_view_verdicts(&output);
            let Some(binding) = self.world.settlement.retained_selection.get_mut(&output) else {
                continue;
            };
            let focus_closed = binding
                .effect
                .as_ref()
                .is_some_and(|effect| closed.contains(&effect.target));
            if focus_closed
                || binding
                    .switch_members
                    .iter()
                    .any(|member| closed.contains(&member.window))
            {
                continue;
            }
            for (window, attempt) in pending {
                // Verdict latches once at receipt: the historical post bound
                // is checked against this report only, never re-evaluated
                // against a later watermark. Property proof policy sits above
                // the common retention; it reads only canonical raw facts.
                let confirmed = {
                    let Some(member) = binding
                        .switch_members
                        .iter()
                        .find(|member| member.window == window)
                    else {
                        continue;
                    };
                    attempt.as_visibility().is_some_and(|evidence| {
                        switch_confirms_target(
                            member,
                            evidence,
                            issuing_obs,
                            report_obs,
                            self.connection.state_neutral_suppression(),
                        )
                    })
                };
                binding.switch_evidence.insert(
                    window,
                    if confirmed {
                        SwitchMemberVerdict::Confirmed
                    } else {
                        SwitchMemberVerdict::Failed
                    },
                );
            }
            // Observed-state convergence (Rule 1): only members with no
            // correlated attempt verdict latch from this fresh, complete,
            // unbarred capture. A latched correlated failure above is never
            // upgraded here.
            let Some(current) = self.world.settlement.retained_selection.get(&output) else {
                continue;
            };
            let fresh = self.selection_obs_fresh_and_complete(current, &held_scopes);
            let observed_members: Vec<WindowId> = if fresh {
                current
                    .switch_members
                    .iter()
                    .filter(|member| !current.switch_evidence.contains_key(&member.window))
                    .filter(|member| self.observed_member_confirms(member, &closed))
                    .map(|member| member.window.clone())
                    .collect()
            } else {
                Vec::new()
            };
            if !observed_members.is_empty()
                && let Some(current) = self.world.settlement.retained_selection.get_mut(&output)
            {
                for window in observed_members {
                    current
                        .switch_evidence
                        .entry(window)
                        .or_insert(SwitchMemberVerdict::Confirmed);
                }
            }
            // Snapshot proof lives only on this report. Correlated focus
            // feedback keeps precedence and its own retained arrival.
            let (observed_focus, latch_effect) = {
                let Some(current) = self.world.settlement.retained_selection.get(&output) else {
                    continue;
                };
                let mut diagnostics = self.diagnostics.take();
                let ready = fresh
                    && current.feedback.is_none()
                    && report.is_some_and(|report| {
                        self.observed_selection_focus_ready(
                            current,
                            report,
                            predecessor,
                            reborrow_sink(&mut diagnostics),
                        )
                    });
                self.diagnostics = diagnostics;
                let latch = ready && current.scoped_pick;
                (ready, latch.then(|| current.effect.clone()).flatten())
            };
            // Actual observed proof latches and retires the pending
            // request now, before the all-member terminal gate below:
            // a still-pending unrelated member must not leave the
            // proof to be re-proven on a later report, where a user
            // foreground move elsewhere would erase it.
            if let Some(effect) = latch_effect {
                if let Some(binding) = self.world.settlement.retained_selection.get_mut(&output) {
                    binding.observed_focus = true;
                }
                if let Some(report) = report {
                    self.retire_observed_selection_focus(&effect, report);
                }
            }
            let Some(current) = self.world.settlement.retained_selection.get(&output) else {
                continue;
            };
            let Some(event) = selection_terminal(&output, current, observed_focus) else {
                continue;
            };
            // A latched static-follow verdict is historical: stage no
            // terminal on the latch alone. This report must still prove
            // the target shown by a fresh echo or by the bound landed
            // shape with the mover's own arrival; a primary or role
            // loss holds the binding for fresh re-proof or retirement
            // instead of completing past them.
            let static_unproven = current.view_targets.iter().any(|(out, target)| {
                target.static_follow
                    && target.verdict == ViewTargetVerdict::Settled
                    && self.native_echo_for(out).as_deref()
                        != Some(target.home.workspace.0.as_str())
                    && !current
                        .effect
                        .as_ref()
                        .is_some_and(|effect| self.static_follow_landed(&effect.target, target))
            });
            if static_unproven {
                continue;
            }
            let binding = self.stage_selection_terminal(&output, event);
            if observed_focus
                && let (Some(effect), Some(report)) =
                    (binding.and_then(|binding| binding.effect), report)
            {
                // Consume the exact grant, preserving pending warp.
                self.retire_observed_selection_focus(&effect, report);
            }
        }
    }

    /// Report-local held scopes available at the visibility phase: unreadable
    /// or held staged domains, held-window homes and held visibility rows,
    /// the host-owned unproved-affinity fence, native-order ambiguity, and
    /// incomplete-inventory migration scopes. Mirrors the publish-time hold
    /// sources that are knowable before the sweep runs.
    fn selection_held_scopes(&self) -> BTreeSet<DomainKey> {
        let mut held: BTreeSet<DomainKey> = self
            .world
            .staged
            .domains
            .iter()
            .filter(|domain| !domain.readable || domain.hold.is_some())
            .map(|domain| domain.key.clone())
            .collect();
        if self.connection.host_owned_workspace_domains() {
            for (window, fact) in &self.world.staged.facts {
                let authoritative = match fact.output.as_ref() {
                    Some(_) => self.native_authoritative(),
                    None => self.connection.host_owned_workspace_domains(),
                };
                if !authoritative || self.effective_logical_receipt(fact).is_some() {
                    continue;
                }
                if let Some(key) = self.world.staged.homing.get(window) {
                    let all_desktop = fact.sticky == Some(true)
                        && fact.native_workspace.as_deref().is_none()
                        && self.core_homing(window).is_some();
                    let retained_detached = self.retained_detached_home(window) == Some(key);
                    if !all_desktop && !retained_detached {
                        held.insert(key.clone());
                    }
                }
            }
            if self.native_order_conflict() {
                held.extend(
                    self.world
                        .staged
                        .domains
                        .iter()
                        .map(|domain| domain.key.clone()),
                );
            }
        }
        for row in &self.world.staged.held_windows {
            if let Some(key) = self
                .core_homing(&row.window)
                .or_else(|| self.staged_homing(&row.window))
            {
                held.insert(key);
            }
        }
        for row in &self.world.staged.held_attempts {
            if row.lane == crate::world_report::AttemptLaneV4::Visibility
                && let Some(win) = row.identity.first().map(|id| WindowId(id.clone()))
                && let Some(key) = self.core_homing(&win).or_else(|| self.staged_homing(&win))
            {
                held.insert(key);
            }
        }
        if !self.world.staged.observation.inventory_complete {
            for retained in &self.world.settlement.retained {
                if matches!(retained.target.kind, TransferKind::Migration) {
                    held.insert(DomainKey {
                        output: retained.source_output.clone(),
                        workspace: WorkspaceId(retained.source_workspace.clone()),
                    });
                    held.insert(DomainKey {
                        output: retained.target.target_output.clone(),
                        workspace: WorkspaceId(retained.target.target_workspace.clone()),
                    });
                }
            }
        }
        held
    }

    /// Shared fresh, complete observation gate for observed-state
    /// convergence: strictly newer than the issuing report, complete
    /// inventory with no gesture barrier, every affected screen complete,
    /// no selected home held, and no unsettled window/migration transfer or
    /// shared-roster plan covering the parent operation or a frozen member.
    fn selection_obs_fresh_and_complete(
        &self,
        binding: &RetainedSelection,
        held_scopes: &BTreeSet<DomainKey>,
    ) -> bool {
        let observation = &self.world.staged.observation;
        if observation.observation_seq <= binding.obs
            || !observation.inventory_complete
            || self.world.staged.gesture_barrier
        {
            return false;
        }
        if binding
            .affected
            .iter()
            .any(|output| self.screen_complete(output) != Some(true))
        {
            return false;
        }
        // Scoped picks: a held frozen member, a held visibility
        // attempt for a member, or a held/unreadable domain or held
        // screen at a member home blocks. A held unrelated sibling
        // alone (none of those at a member home) does not.
        if binding.scoped_pick {
            let staged = &self.world.staged;
            if binding.members.iter().any(|member| {
                staged
                    .held_windows
                    .iter()
                    .any(|row| row.window == member.window)
                    || staged.held_attempts.iter().any(|row| {
                        row.lane == crate::world_report::AttemptLaneV4::Visibility
                            && row
                                .identity
                                .first()
                                .is_some_and(|id| id == &member.window.0)
                    })
                    || staged
                        .held_screens
                        .iter()
                        .any(|screen| screen.output == member.home.output)
                    || staged.domains.iter().any(|domain| {
                        domain.key == member.home && (!domain.readable || domain.hold.is_some())
                    })
            }) {
                return false;
            }
        } else if binding
            .selected
            .iter()
            .any(|home| held_scopes.contains(home))
        {
            return false;
        }
        let staged = &self.world.staged;
        if binding.selected.iter().any(|home| {
            !staged
                .screens
                .iter()
                .any(|screen| screen.output == home.output)
                && !staged
                    .held_screens
                    .iter()
                    .any(|screen| screen.output == home.output)
        }) {
            return false;
        }
        let owns_window = |window: &WindowId| {
            binding
                .members
                .iter()
                .any(|member| &member.window == window)
                || binding
                    .switch_members
                    .iter()
                    .any(|member| &member.window == window)
        };
        let blocked_by_transfer = self.world.settlement.retained.iter().any(|transfer| {
            if transfer.target.operation_id == binding.parent_op {
                return matches!(
                    transfer.target.kind,
                    TransferKind::Window(_) | TransferKind::Migration
                );
            }
            match &transfer.target.kind {
                TransferKind::Window(window) => owns_window(window),
                TransferKind::Migration => transfer.members.iter().any(owns_window),
                TransferKind::View => false,
            }
        });
        if blocked_by_transfer {
            return false;
        }
        if self.connection.shared_roster_slots()
            && let Some(plan) = self.world.settlement.shared_roster.pending_plan()
            && (plan.operation_id == binding.parent_op
                || plan.members.iter().any(|step| {
                    binding
                        .members
                        .iter()
                        .any(|member| member.window == step.window)
                }))
        {
            return false;
        }
        true
    }

    /// One frozen switch member's observed convergence: still at its frozen
    /// home this capture, readable and non-minimized/non-hidden, shown with
    /// native visibility for a show, or hidden with project-owned
    /// suppression for a hide. The caller applies this only to members with
    /// no correlated attempt verdict.
    fn observed_member_confirms(&self, member: &SwitchMember, closed: &BTreeSet<WindowId>) -> bool {
        if closed.contains(&member.window)
            || self.is_held_window(&member.window)
            || self.is_excluded_window(&member.window)
        {
            return false;
        }
        let Some(fact) = self.world.staged.facts.get(&member.window) else {
            return false;
        };
        if self.staged_homing(&member.window).as_ref() != Some(&member.home) {
            return false;
        }
        // State-neutral hide confirmation (contract amendment
        // 2026-12-24): a hide confirms on hidden with owned
        // suppression whatever the minimised/host-hidden state on that
        // owned hide. Shows keep both fact gates; excluded, held and
        // closed still cannot supply proof (checked above).
        let hide_confirmed = self.connection.state_neutral_suppression() && !member.shown;
        if !hide_confirmed && (fact.minimized != Some(false) || fact.host_hidden != Some(false)) {
            return false;
        }
        if member.shown {
            fact.visibility.visible == Some(true)
        } else {
            fact.visibility.visible == Some(false)
                && fact.visibility.suppression_owned == Some(true)
        }
    }

    /// Rule 3 Path B: every frozen obligation and the same-report foreground
    /// must prove on one fresh complete capture, with no superseding focus
    /// interval or selector change and no wrong-destination landing.
    fn observed_selection_focus_ready(
        &self,
        binding: &RetainedSelection,
        report: &WorldReportV4,
        predecessor: Option<u64>,
        mut sink: Option<&mut dyn DiagnosticSink>,
    ) -> bool {
        let Some(effect) = binding.effect.as_ref() else {
            return false;
        };
        if binding
            .view_targets
            .values()
            .any(|target| target.verdict != ViewTargetVerdict::Settled)
        {
            return false;
        }
        // Scoped picks prove focus over the frozen family only; switch
        // settlement still waits every frozen switch member.
        let switch_ready = if binding.scoped_pick {
            binding.members.iter().all(|member| {
                !binding
                    .switch_members
                    .iter()
                    .any(|switch| switch.window == member.window)
                    || binding.switch_evidence.get(&member.window)
                        == Some(&SwitchMemberVerdict::Confirmed)
            })
        } else {
            binding.switch_members.iter().all(|member| {
                binding.switch_evidence.get(&member.window) == Some(&SwitchMemberVerdict::Confirmed)
            })
        };
        if !switch_ready {
            return false;
        }
        if !report.foreground_known
            || report.focused_global != effect.target.0
            || self.observed_selection_focus_superseded(
                report,
                predecessor,
                binding,
                reborrow_sink(&mut sink),
            )
        {
            return false;
        }
        self.observed_selection_arrival_ready(binding, effect)
    }

    /// DC.1 observed arrival: every frozen focus-output member is readably
    /// visible at its frozen home with the frozen frame exact, or with the
    /// recorded clamp pair when the final desired frame was clamped.
    fn observed_selection_arrival_ready(
        &self,
        binding: &RetainedSelection,
        effect: &OneShotEffect,
    ) -> bool {
        if binding.members.is_empty() {
            return false;
        }
        let host_owned = self.connection.host_owned_workspace_domains();
        if host_owned
            && !binding
                .members
                .iter()
                .any(|member| member.window == effect.target)
        {
            return false;
        }
        binding.members.iter().all(|member| {
            if self.world.staged.closes.contains(&member.window)
                || self.is_held_window(&member.window)
                || self.is_excluded_window(&member.window)
            {
                return false;
            }
            let Some(fact) = self.world.staged.facts.get(&member.window) else {
                return false;
            };
            if self.staged_homing(&member.window).as_ref() != Some(&member.home) {
                return false;
            }
            if fact.minimized != Some(false)
                || fact.host_hidden != Some(false)
                || fact.visibility.visible != Some(true)
                || fact.visibility.suppression_owned == Some(true)
            {
                return false;
            }
            if fact.output.as_ref() != Some(&member.home.output) {
                return false;
            }
            if host_owned
                && self.effective_logical_receipt(fact).as_deref()
                    != Some(member.home.workspace.0.as_str())
            {
                return false;
            }
            let Some(live) = fact.rect else {
                return false;
            };
            let Some(desired) = member.frame else {
                return true;
            };
            if live == desired {
                return true;
            }
            self.world
                .settlement
                .frames
                .get(&member.window)
                .is_some_and(|memory| {
                    memory.clamped && memory.desired == desired && memory.observed == live
                })
        })
    }
}
