use std::collections::{BTreeMap, BTreeSet};

use crate::directional::{OutputId, WindowId};
use crate::session::DomainKey;
use crate::world_attempts::VisibilityAttemptEvidence;
use crate::world_engine::WorldState;
use crate::world_focus::{FocusVerdict, classify_focus_feedback};
use crate::world_report::{FocusFeedback, SwitchEvent, SwitchFocus, SwitchOutcome, WorldCommand};

use super::types::{
    FrozenArrivalMember, RetainedSelection, SwitchMember, SwitchMemberVerdict, ViewTargetVerdict,
};

impl WorldState {
    /// Count of `(output_count, total_failed_rows)` for retained and
    /// simultaneous switch outcomes across `switch_settled` and
    /// `retained_selection`.
    pub(crate) fn switch_settle_counts(&self) -> (usize, usize) {
        if self.settlement.retained_selection.is_empty()
            && self.settlement.switch_settled.is_empty()
        {
            return (0, 0);
        }
        let mut count = 0usize;
        let mut failed = 0usize;
        for (output, binding) in &self.settlement.retained_selection {
            count += 1;
            let existing = self
                .settlement
                .switch_settled
                .get(output)
                .map_or(0, |event| event.failed.len());
            failed = failed.saturating_add(binding.switch_members.len().max(existing));
        }
        for (output, event) in &self.settlement.switch_settled {
            if !self.settlement.retained_selection.contains_key(output) {
                count += 1;
                failed = failed.saturating_add(event.failed.len());
            }
        }
        (count, failed)
    }

    /// Count of zero-obligation issuing terminals (`0` or `1`) a
    /// select-family or whole-workspace migration command can mint while old
    /// bindings settle.
    pub(crate) fn switch_issuing_count(&self, command: Option<&WorldCommand>) -> usize {
        let selects = matches!(
            command,
            Some(
                WorldCommand::SelectWorkspace { .. }
                    | WorldCommand::SelectDetached { .. }
                    | WorldCommand::SelectNumbered { .. }
                    | WorldCommand::SelectRelative { .. }
                    | WorldCommand::SelectPrevious { .. }
                    | WorldCommand::SelectTrailing { .. }
                    | WorldCommand::MigrateWorkspace { .. }
                    | WorldCommand::MigrateDirectional { .. }
            )
        );
        usize::from(selects)
    }

    /// Count of policy-view terminal switch events knowable before
    /// convergence over one v4 report's screen lane.
    pub(crate) fn policy_terminal_count_v4(
        &self,
        report: &crate::world_report::WorldReportV4,
        workspace_mode: crate::workspace_scope::WorkspaceMode,
    ) -> usize {
        let live: BTreeSet<&str> = report
            .screens
            .iter()
            .map(|screen| screen.output.0.as_str())
            .collect();
        self.policy_terminal_count_for_live(&live, workspace_mode)
    }

    fn policy_terminal_count_for_live(
        &self,
        live: &BTreeSet<&str>,
        workspace_mode: crate::workspace_scope::WorkspaceMode,
    ) -> usize {
        if workspace_mode == crate::workspace_scope::WorkspaceMode::Shared {
            return 0;
        }
        let mut bound: usize = 0;
        for (origin, entry) in &self.workspace.displaced {
            if live.contains(origin.as_str()) {
                bound = bound.saturating_add(entry.workspaces.len());
            }
        }
        for (output, ring) in &self.workspace.mapping {
            if !live.contains(output.as_str()) {
                bound = bound.saturating_add(ring.len());
            }
        }
        bound
    }
}

/// Shared switch terminal predicate for both optional-focus states (the
/// one event construction): returns the terminal [`SwitchEvent`] once
/// every frozen switch member and every frozen per-output view obligation
/// has a latched verdict, `None` while any of them is still pending. Zero
/// obligations are vacuously terminal. The feedback gate applies only when
/// an effect was minted; without one the focus reports
/// [`SwitchFocus::Unproven`]. A focus-bearing binding without correlated
/// feedback terminates only on observed foreground convergence, which a
/// scoped pick may have latched earlier. Otherwise it holds. One output's
/// refusal or settled verdict never retires a sibling's pending obligation:
/// the terminal waits for every planned output.
/// Outcome is [`SwitchOutcome::Complete`] iff nothing
/// failed, no focus proof was required-or-missing, and no native refusal
/// latched.
pub(super) fn selection_terminal(
    output: &OutputId,
    binding: &RetainedSelection,
    observed_focus: bool,
) -> Option<SwitchEvent> {
    if binding
        .switch_members
        .iter()
        .any(|member| !binding.switch_evidence.contains_key(&member.window))
    {
        return None;
    }
    let mut failed: Vec<WindowId> = Vec::new();
    for member in &binding.switch_members {
        let verdict = binding.switch_evidence.get(&member.window)?;
        if *verdict != SwitchMemberVerdict::Confirmed {
            failed.push(member.window.clone());
        }
    }
    let focus = match binding.effect.as_ref() {
        None => SwitchFocus::Unproven,
        Some(effect) => {
            if let Some(feedback) = binding.feedback.as_ref() {
                match classify_focus_feedback(
                    &crate::world_report::FocusTarget::Window(effect.target.clone()),
                    feedback,
                ) {
                    FocusVerdict::Proven if binding.arrival_ready => SwitchFocus::Proven,
                    FocusVerdict::Proven => SwitchFocus::Unproven,
                    FocusVerdict::Refused => SwitchFocus::Refused,
                    FocusVerdict::Unproven => SwitchFocus::Unproven,
                }
            } else if observed_focus || binding.observed_focus {
                SwitchFocus::Proven
            } else {
                return None;
            }
        }
    };
    let mut view_refused = false;
    for target in binding.view_targets.values() {
        match target.verdict {
            ViewTargetVerdict::Pending => return None,
            ViewTargetVerdict::Settled => {}
            ViewTargetVerdict::Refused(_) => view_refused = true,
        }
    }
    let complete = failed.is_empty()
        && (binding.effect.is_none() || focus == SwitchFocus::Proven)
        && !view_refused;
    let outcome = if complete {
        SwitchOutcome::Complete
    } else {
        SwitchOutcome::CompletedWithFailures
    };
    Some(SwitchEvent {
        output: output.clone(),
        operation_id: binding.parent_op.clone(),
        outcome,
        failed,
        focus,
        fallback: false,
    })
}

/// Target postcondition proof for one frozen switch member against its
/// first-correlated canonical visibility attempt: the identity-bound post
/// sample names the same live lifetime, shows the granted state with clean
/// native facts, and sits inside the frozen issuing-to-receipt observation
/// bracket. Acceptance alone never confirms; an unreadable or mismatched post
/// is a correlated failure, never a confirmation. Only the enclosing row
/// (exact target/revision, latched by the caller) reaches this proof. The
/// caller latches the verdict once at receipt; later watermarks never
/// re-evaluate it. This is the property proof policy above the shared
/// visibility retention, reading only canonical raw facts.
pub(super) fn switch_confirms_target(
    member: &SwitchMember,
    evidence: &VisibilityAttemptEvidence,
    issuing_obs: u64,
    receipt_obs: u64,
    state_neutral: bool,
) -> bool {
    let Some(post) = evidence.post else {
        return false;
    };
    if post.obs < issuing_obs || post.obs > receipt_obs {
        return false;
    }
    if post.lifetime_matched != Some(true) {
        return false;
    }
    if post.visibility.visible != Some(member.shown) {
        return false;
    }
    // State-neutral hide confirmation (contract amendment 2026-12-24):
    // a hide confirms on the owned hidden post whatever its minimised
    // or host-hidden state on that owned hide.
    if !(state_neutral && !member.shown)
        && (post.minimized != Some(false) || post.host_hidden != Some(false))
    {
        return false;
    }
    true
}

/// Arrival proof over one frozen snapshot against one feedback row: every
/// frozen required shown member needs a coherent bracket matching its
/// retained logical home and output plus its frozen frame. The location
/// arm is capability-exclusive: host-owned bindings demand the Native
/// arm with the observed native home translated through this engine's
/// own bindings on the carried output and compared to the frozen core
/// target (never a logical echo); native-free bindings demand the
/// Output arm naming the frozen output. Mixed, wrong-host, wrong-home,
/// or null arms never prove. Both reads must show a matched lifetime
/// with visible, non-minimized, non-hidden state; the bracket watermark
/// must equal its own before/after watermarks (never the later report
/// watermark), must not predate the frozen issuing observation, and must
/// not postdate the feedback report watermark. A null desired frame
/// waives equality only, never the need for a readable live frame.
/// Unknown facts, wrong homes/outputs/frames, mismatched watermarks,
/// lifetime tags, and reused lifetimes never prove readiness.
pub(super) fn prove_selection_arrival(
    members: &[FrozenArrivalMember],
    row: &FocusFeedback,
    homing: &BTreeMap<WindowId, DomainKey>,
    issuing_obs: u64,
    report_obs: u64,
    host_owned: bool,
    matches_native: impl Fn(&OutputId, &str, &str) -> bool,
) -> bool {
    if members.is_empty() {
        return false;
    }
    members.iter().all(|member| {
        if homing.get(&member.window) != Some(&member.home) {
            return false;
        }
        row.arrival.iter().any(|bracket| {
            if bracket.window != member.window {
                return false;
            }
            if bracket.obs < issuing_obs || bracket.obs > report_obs {
                return false;
            }
            if bracket.obs != bracket.before.obs || bracket.after.obs != bracket.obs {
                return false;
            }
            if host_owned {
                let crate::world_report::ArrivalLocation::Native { home } = &bracket.location
                else {
                    return false;
                };
                let Some(home) = home.as_ref() else {
                    return false;
                };
                let crate::world_report::WorkspaceRef::Native { output, workspace } = home else {
                    return false;
                };
                if output != &member.home.output {
                    return false;
                }
                if !matches_native(output, workspace.as_str(), &member.home.workspace.0) {
                    return false;
                }
            } else {
                let crate::world_report::ArrivalLocation::Output { out } = &bracket.location else {
                    return false;
                };
                if out.as_ref() != Some(&member.home.output) {
                    return false;
                }
            }
            for sample in [&bracket.before, &bracket.after] {
                if sample.lifetime_matched != Some(true) {
                    return false;
                }
                if sample.visibility.visible != Some(true) {
                    return false;
                }
                if sample.minimized != Some(false) || sample.host_hidden != Some(false) {
                    return false;
                }
            }
            let Some(live) = bracket.frame else {
                return false;
            };
            if let Some(desired) = member.frame
                && live != desired
            {
                return false;
            }
            true
        })
    })
}
