use crate::directional::{OutputId, WindowId};
use crate::world_attempts::PropertyAttempt;
use crate::world_report::{DetachedDestination, SwitchEvent, TransferKind, ViewRef};
use crate::world_transaction::WorldTransaction;

use super::types::{RetainedSelection, SelectionViewTarget, ViewTargetVerdict};

impl WorldTransaction<'_> {
    /// Latch every still-pending per-output view verdict on one binding from
    /// this report's coherent facts and correlated evidence. Runs before any
    /// flight removal or terminal staging, and for both effect-bearing and
    /// focusless bindings (the no-effect path reconciles exactly the same
    /// way). A malformed, missing, or wrong-tuple row never proves, never
    /// retries, and never replaces a latched verdict.
    pub(super) fn latch_selection_view_verdicts(&mut self, output: &OutputId) {
        let Some(binding) = self.world.settlement.retained_selection.get(output) else {
            return;
        };
        let verdicts: Vec<_> = binding
            .view_targets
            .iter()
            .filter(|(_, target)| target.is_pending())
            .filter_map(|(out, target)| {
                let attempt = binding
                    .view_raw
                    .get(out)
                    .and_then(PropertyAttempt::as_view)
                    .or_else(|| {
                        self.fresh_view_attempt(&binding.parent_op, out, &target.home.workspace.0)
                    });
                let verdict = self.selection_view_verdict(
                    out,
                    target,
                    attempt,
                    self.view_predecessors_block(out),
                );
                if verdict == ViewTargetVerdict::Pending {
                    return None;
                }
                // A same-home select can keep an older focus binding while
                // replacing its View flight. Its verdict cannot retire
                // correlation owned by the newer flight.
                let clear = self.world.settlement.view_predecessors.contains_key(out)
                    && !self.world.settlement.retained.iter().any(|flight| {
                        flight.target.kind == TransferKind::View
                            && &flight.target.target_output == out
                            && flight.target.operation_id != binding.parent_op
                    });
                Some((out.clone(), verdict, clear))
            })
            .collect();
        if verdicts.is_empty() {
            return;
        }
        for (out, _, clear) in &verdicts {
            if *clear {
                self.world.settlement.clear_view_predecessors(out);
            }
        }
        let mut refusals: Vec<(OutputId, crate::world_report::ViewRef)> = Vec::new();
        if let Some(binding) = self.world.settlement.retained_selection.get_mut(output) {
            for (out, verdict, _) in verdicts {
                if let Some(target) = binding.view_targets.get_mut(&out)
                    && target.is_pending()
                {
                    if let ViewTargetVerdict::Refused(pre) = &verdict {
                        refusals.push((out.clone(), pre.clone()));
                    }
                    target.verdict = verdict;
                }
            }
        }
        for (out, pre) in &refusals {
            self.note_detached_cursor_refusal(out, pre);
        }
        // Genuine latest called refusal with a readable unchanged pair:
        // the retained view settles to the observed source and the
        // logical toggle reconciles from observed history. A homed
        // detached-surface preimage settles the same way, to the
        // surface's unique retained logical home. An unhomed (or
        // ambiguously homed) surface names no logical source: it creates
        // no history entry and leaves the view untouched. Idempotent with
        // the ordinary refusal exit in settle_views_pre, which runs
        // earlier in the same report when a flight survives.
        for (out, pre) in &refusals {
            if let crate::world_report::ViewRef::Native { workspace, .. } = pre
                && let Some(logical) = self.native_logical(out, workspace.as_str())
                && self.known_workspace(out, &logical)
            {
                self.record_proved_observed_view_and_reconcile_logical(out, &logical, false);
            } else if let crate::world_report::ViewRef::Detached(surface) = pre
                && let Some(logical) = self.unique_detached_member_home(surface)
                && self.known_workspace(out, &logical)
            {
                self.record_proved_observed_view_and_reconcile_logical(out, &logical, false);
            }
        }
    }

    /// First exact-tuple fresh correlated view evidence for one frozen
    /// obligation (never a substitute for the latched first-match row when
    /// that exists; the caller prefers the latched row).
    fn fresh_view_attempt(
        &self,
        parent_op: &str,
        output: &OutputId,
        target_workspace: &str,
    ) -> Option<&crate::world_attempts::ViewAttemptEvidence> {
        self.world
            .staged
            .observation
            .property_attempts
            .iter()
            .filter_map(PropertyAttempt::as_view)
            .find(|evidence| {
                evidence.operation_id == parent_op
                    && evidence.target_output == *output
                    && evidence.target_workspace == target_workspace
            })
    }

    /// Verdict for one frozen obligation: detached destinations prove only
    /// through Branch A (exact fresh physical current plus grounded member)
    /// or Branch B (accepted exact detached post with the frozen intended
    /// member), while ordinary Desktop obligations keep the native selector
    /// readback. A refusal latches only the exact unchanged readable typed
    /// preimage; everything else holds.
    fn selection_view_verdict(
        &self,
        output: &OutputId,
        target: &SelectionViewTarget,
        attempt: Option<&crate::world_attempts::ViewAttemptEvidence>,
        exact_blocked: bool,
    ) -> ViewTargetVerdict {
        match target.detached_destination.as_ref() {
            Some(destination) => self.detached_view_verdict(
                output,
                destination,
                target.preimage.as_ref(),
                attempt,
                exact_blocked,
            ),
            None => self.native_view_verdict(output, target, attempt, exact_blocked),
        }
    }

    /// Detached Branch A/B proof. Branch B is historical: once the exact
    /// accepted post and frozen member latch, no current membership recheck
    /// ever runs, so a later non-target read never unproves it.
    fn detached_view_verdict(
        &self,
        output: &OutputId,
        destination: &DetachedDestination,
        preimage: Option<&ViewRef>,
        attempt: Option<&crate::world_attempts::ViewAttemptEvidence>,
        exact_blocked: bool,
    ) -> ViewTargetVerdict {
        if !exact_blocked && self.detached_current_proves(output, destination) {
            return ViewTargetVerdict::Settled;
        }
        let Some(evidence) = attempt else {
            return ViewTargetVerdict::Pending;
        };
        let is_frozen = |view: Option<&ViewRef>| matches!(view, Some(ViewRef::Detached(surface)) if surface == &destination.surface);
        if evidence.disposition == crate::world_attempts::AttemptDisposition::Accepted
            && is_frozen(evidence.post.as_ref())
            && evidence.post_member.as_ref() == Some(&destination.member)
        {
            return ViewTargetVerdict::Settled;
        }
        if evidence.disposition == crate::world_attempts::AttemptDisposition::Refused
            && let Some(pre) = evidence.pre.as_ref()
            && pre.output() == output
            && evidence.post.as_ref() == Some(pre)
            && !is_frozen(Some(pre))
            && preimage == Some(pre)
            && self.physical_current_ref(output).as_ref() == Some(pre)
            && !self.world.staged.gesture_barrier
        {
            return ViewTargetVerdict::Refused(pre.clone());
        }
        // A refused row with an unreadable post never latches here: it
        // cannot distinguish a never-issued select from a called switch
        // the native side refused with an unreadable readback.
        ViewTargetVerdict::Pending
    }

    /// Ordinary Desktop obligation: the exact fresh native echo proves, an
    /// accepted translated post proves, and a proven refusal (unchanged
    /// readable preimage that still echoes on a complete readable report)
    /// latches `Refused`. Anything else holds.
    fn native_view_verdict(
        &self,
        output: &OutputId,
        target: &SelectionViewTarget,
        attempt: Option<&crate::world_attempts::ViewAttemptEvidence>,
        exact_blocked: bool,
    ) -> ViewTargetVerdict {
        let host_owned = self.connection.host_owned_workspace_domains();
        let workspace = target.home.workspace.0.as_str();
        // Production view_targets freeze host-owned only: native proof
        // only, never logical echoes.
        let echo = self.native_echo_for(output);
        // Unresolved predecessor evidence blocks bare echoes, not a
        // genuine accepted post for this obligation.
        if !exact_blocked && echo.as_deref() == Some(workspace) {
            return ViewTargetVerdict::Settled;
        }
        // Static-follow obligations carry no echo/attempt lane (no
        // native view write is authorized on a static output): settle
        // only on the bound landed shape with the mover's own arrival
        // this report. The empty unbound shape is a dispatch-time
        // admission shape only; before arrival it is mere absence,
        // and a destination bound before arrival proves nothing
        // about the mover. Never a general relaxation.
        if !exact_blocked
            && target.static_follow
            && self
                .world
                .settlement
                .retained_selection
                .get(output)
                .and_then(|binding| binding.effect.as_ref())
                .is_some_and(|effect| self.static_follow_landed(&effect.target, target))
        {
            return ViewTargetVerdict::Settled;
        }
        let Some(evidence) = attempt else {
            return ViewTargetVerdict::Pending;
        };
        if self.view_post_proves_target(evidence, host_owned) {
            return ViewTargetVerdict::Settled;
        }
        // Only a genuine refusal proves the target was not reached: the
        // unchanged readable preimage must match the frozen preimage. A
        // refused row with an unreadable post (`post: None`) holds here:
        // it cannot distinguish a never-issued select from a called
        // switch the native side refused with an unreadable readback.
        if let Some(frozen_preimage) = target.preimage.as_ref() {
            let genuine = evidence.pre.as_ref() == Some(frozen_preimage)
                && evidence.post.as_ref() == Some(frozen_preimage);
            if !genuine {
                return ViewTargetVerdict::Pending;
            }
            // A refused Desktop selection can leave a detached source
            // current. It has no Desktop receipt to translate below.
            if matches!(frozen_preimage, ViewRef::Detached(_)) {
                return if evidence.disposition == crate::world_attempts::AttemptDisposition::Refused
                    && self.physical_current_ref(output).as_ref() == Some(frozen_preimage)
                    && !self.world.staged.gesture_barrier
                {
                    ViewTargetVerdict::Refused(frozen_preimage.clone())
                } else {
                    ViewTargetVerdict::Pending
                };
            }
        }
        if !self.view_refused(evidence, workspace, host_owned) {
            return ViewTargetVerdict::Pending;
        }
        let Some(pre) = evidence.pre.as_ref() else {
            return ViewTargetVerdict::Pending;
        };
        if pre.output() != output || evidence.post.as_ref() != Some(pre) {
            return ViewTargetVerdict::Pending;
        }
        let pre_logical = self.effective_view_pre(evidence, host_owned);
        let complete_screen = self
            .world
            .staged
            .screens
            .iter()
            .find(|screen| screen.output == *output)
            .map(|screen| screen.complete);
        if pre_logical.is_some()
            && echo.as_deref() == pre_logical.as_deref()
            && self.world.staged.observation.inventory_complete
            && complete_screen == Some(true)
            && !self.world.staged.gesture_barrier
        {
            ViewTargetVerdict::Refused(pre.clone())
        } else {
            ViewTargetVerdict::Pending
        }
    }

    /// Require the mover's own fresh native home: an empty output or an
    /// already-landed bystander cannot prove this transfer arrived. Leave
    /// frame, visibility and focus proof to the selection terminal.
    pub(super) fn static_follow_landed(
        &self,
        mover: &WindowId,
        target: &SelectionViewTarget,
    ) -> bool {
        let staged = &self.world.staged;
        let output = &target.home.output;
        let workspace = target.home.workspace.0.as_str();
        !staged.closes.contains(mover)
            && !self.is_held_window(mover)
            && staged.homing.get(mover) == Some(&target.home)
            && staged.facts.get(mover).is_some_and(|fact| {
                fact.output.as_ref() == Some(output)
                    && self.effective_logical_receipt(fact).as_deref() == Some(workspace)
            })
            && self.static_follow_view_shown(output, workspace)
    }

    /// Same-reply physical adoption when a detached obligation terminates.
    /// Branch B (proven then abandoned) and a true refusal both leave a newer
    /// known Desktop current: adopt it as external input so the reply never
    /// echoes the stale detached target for a turn. Shared mode adopts only a
    /// coherent common logical across every live sibling; a non-Desktop or
    /// gapped read keeps the existing later observation lane and focus stays
    /// whatever the terminal already decided.
    fn adopt_terminal_detached_desktop_views(&mut self, binding: &RetainedSelection) {
        let shared = self.connection.workspace_mode_setting()
            == crate::workspace_scope::WorkspaceMode::Shared;
        if shared {
            let terminal_desktop = binding.view_targets.iter().any(|(out, target)| {
                target.detached_destination.is_some()
                    && target.verdict != ViewTargetVerdict::Pending
                    && matches!(
                        self.physical_current_ref(out),
                        Some(crate::world_report::ViewRef::Native { .. })
                    )
            });
            if !terminal_desktop {
                return;
            }
            if let Some(common) = self.shared_common_desktop_logical() {
                self.adopt_shared_logical_view(&common);
            }
            return;
        }
        for (out, target) in &binding.view_targets {
            if target.detached_destination.is_none() || target.verdict == ViewTargetVerdict::Pending
            {
                continue;
            }
            let Some(crate::world_report::ViewRef::Native { workspace, .. }) =
                self.physical_current_ref(out)
            else {
                continue;
            };
            let Some(logical) = self.native_logical(out, workspace.as_str()) else {
                continue;
            };
            if self.known_workspace(out, &logical) {
                self.adopt_observed_logical_view(out, &logical);
            }
        }
    }

    /// Stage one settled switch terminal: release the finite feedback
    /// binding, retire the actual retained view parent flight, and update
    /// the output's retained `switch_settled` slot latest-wins. The single
    /// stager for both the normal settle path and the zero-obligation
    /// issuing point.
    pub(super) fn stage_selection_terminal(
        &mut self,
        output: &OutputId,
        event: SwitchEvent,
    ) -> Option<RetainedSelection> {
        let parent = event.operation_id.clone();
        let binding = self.world.settlement.retained_selection.remove(output);
        if let Some(binding) = &binding {
            self.adopt_terminal_detached_desktop_views(binding);
        }
        self.world.settlement.retained.retain(|retained| {
            !(retained.target.operation_id == parent
                && matches!(retained.target.kind, TransferKind::View))
        });
        self.world
            .settlement
            .switch_settled
            .insert(output.clone(), event);
        binding
    }
}
